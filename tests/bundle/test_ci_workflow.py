"""Structural contract tests for .github/workflows/bundle-ci.yml (CI-SPLIT, REQ-062).

Parses the workflow YAML structurally using pure Python stdlib (PyYAML is not in
requirements-dev.txt, so the bundle CI job runs without it on Python 3.11-3.14)
and verifies:
  1. No API verifier script or elevated token permissions exist; `product` uses
     GitHub job dependencies (`needs:`) with default `contents: read`.
  2. `product` is a light final aggregator with `needs:` on every `product-*`
     shard, `if: always()`, and one step that names and enforces exact `success`
     on every `needs.<shard>.result` (verified both structurally and by executing
     the bash step across success and non-success shard outcomes).
  3. Every shard's essential steps (`cargo test`, `static`, `cargo deny`, fault
     matrix, and `ui_glyph_inventory`) have no `if:`, no `continue-on-error`, no
     error suppression, and actually execute tests (not `--no-run`/`--list`/`--skip`).
  4. `product-app` and `product-app-listed` share one `--exclude` set equal to
     the union of the other shards' `-p` sets. The listed shard runs one written
     target list; the complement shard runs every other target of that command
     (lib, bin, integration, `test = true` example, and doctests). Every
     workspace test target runs exactly once.
  5. Timeouts are bounded and consistent, and the workflow comment documents
     GitHub's dependent-job rerun guarantee with the official docs URL.
  6. A step that installs packages with apt has a short step timeout of its own
     (CI-APT-HANG).
  7. A `cargo test` that runs more than one test target passes `--no-fail-fast`
     (PREPRNFF-R-100).
"""

from __future__ import annotations

import copy
import hashlib
import os
import re
import shlex
import subprocess
import sys
import tomllib
import unittest
from collections import Counter
from pathlib import Path
from typing import Any

from helpers import ROOT

WORKFLOW = ROOT / '.github/workflows/bundle-ci.yml'
# Pinned digest of WORKFLOW (test_workflow_is_pinned_by_digest): any edit updates it in the same commit.
WORKFLOW_SHA256 = '0c22149602ce79b7e995fe75a4c8c62e1bb8a9a1d3fdfada217cf0988bb69233'
OLD_VERIFIER = ROOT / 'scripts/dev/verify_ci_jobs.py'
RERUN_DOCS_URL = 'https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs'
EXPECTED_SHARDS = frozenset({
    'product-static', 'product-app', 'product-app-listed', 'product-client', 'product-core', 'product-agents',
})
SELFTEST_EXACT = 'persistence::selftest::tests::a_file_system_that_fills_before_the_probes_commit_is_db_full'
# CI-APP-SHARD: the cargo line stays a top-level `cargo test`. Selectors come from one of these two
# files, written by scripts/dev/ci_app_shard.py. No other command substitution is accepted.
_CI_APP_LISTED_ARGS = '$(< "$RUNNER_TEMP/ci-app-listed-args")'
_CI_APP_REST_ARGS = '$(< "$RUNNER_TEMP/ci-app-rest-args")'
_CI_APP_SHARD_SCRIPT = 'scripts/dev/ci_app_shard.py'
_SHARD_ARG_CACHE: dict[tuple[str, tuple[str, ...], str], str] = {}
_APP_SHARD_PREREQS = (
    ('strace install (TEST-006-02)', 'apt-get install -y -q strace'),
    ('tmux install (tui_pty tmux mouse-on probe, M4-T07 S3a)', 'apt-get install -y -q strace tmux'),
    ('user systemd manager (linger)', 'loginctl enable-linger'),
    ('M4 measurement facility (TEST-064-04)', 'bash scripts/dev/test-infra.sh --m4-only'),
    ('unpacked test sshd (AC-015-02)', 'scripts/dev/extract-test-sshd.sh'),
    ('UTF-8 locale for the TUI smoke', 'LC_ALL=C.UTF-8'),
)
_CORE_AGENTS_SHARD_PREREQS = (
    ('rustup toolchain install', 'rustup toolchain install'),
    ('Python requirements-dev.txt', 'pip install -r requirements-dev.txt'),
    ('user systemd manager (linger)', 'loginctl enable-linger'),
)


class YamlParseError(ValueError):
    """Raised when the structural YAML parser rejects invalid or duplicate YAML."""


class ContractViolation(AssertionError):
    """Raised when a workflow violates a CI-SPLIT contract invariant."""


# ---------------------------------------------------------------------------
# Pure-stdlib fail-closed YAML 1.2 subset parser (GitHub Actions workflows)
# ---------------------------------------------------------------------------

# Exact YAML 1.2 Section 5.7 single-character double-quoted escapes.
# Numeric escapes (\xXX, \uXXXX, \UXXXXXXXX) are decoded separately; any other
# escape raises YamlParseError (fail closed).
_DOUBLE_QUOTED_SIMPLE_ESCAPES: dict[str, str] = {
    '0': '\0',
    'a': '\a',
    'b': '\b',
    't': '\t',
    'n': '\n',
    'v': '\v',
    'f': '\f',
    'r': '\r',
    'e': '\x1b',
    ' ': ' ',
    '"': '"',
    '/': '/',
    '\\': '\\',
    'N': '\u0085',
    '_': '\u00a0',
    'L': '\u2028',
    'P': '\u2029',
}
_HEX_DIGITS = frozenset('0123456789abcdefABCDEF')


def _split_yaml_lines(text: str) -> list[str]:
    """Split on YAML 1.2 line breaks (CRLF, LF, CR) without splitting on NEL/LS/PS."""
    if not text:
        return []
    if text.endswith('\r\n'):
        text = text[:-2]
    elif text.endswith(('\n', '\r')):
        text = text[:-1]
    return re.split(r'\r\n|\n|\r', text)


def _scan_double_quoted_end(text: str, start: int) -> int:
    """Return index of closing `"` matching `text[start] == '"'`, else raise."""
    i = start + 1
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == '\\':
            if i + 1 >= n:
                raise YamlParseError(f'Trailing backslash in double-quoted scalar: {text!r}')
            i += 2
            continue
        if ch == '"':
            return i
        i += 1
    raise YamlParseError(f'Unclosed double-quoted scalar: {text!r}')


def _scan_single_quoted_end(text: str, start: int) -> int:
    """Return index of closing `'` matching `text[start] == "'"`, else raise."""
    i = start + 1
    n = len(text)
    while i < n:
        if text[i] == "'":
            if i + 1 < n and text[i + 1] == "'":
                i += 2
                continue
            return i
        i += 1
    raise YamlParseError(f'Unclosed single-quoted scalar: {text!r}')


def _scan_flow_end(text: str, start: int) -> int:
    """Return index of closing `]` or `}` matching `text[start]`, else raise."""
    stack: list[str] = [']' if text[start] == '[' else '}']
    i = start + 1
    n = len(text)
    at_token_start = True
    while i < n:
        ch = text[i]
        if ch == '"' and at_token_start:
            i = _scan_double_quoted_end(text, i) + 1
            at_token_start = False
            continue
        if ch == "'" and at_token_start:
            i = _scan_single_quoted_end(text, i) + 1
            at_token_start = False
            continue
        if ch == '#' and i > start and text[i - 1].isspace():
            break
        if ch in '[{':
            if not at_token_start:
                raise YamlParseError(f'Unexpected flow opener {ch!r} inside plain scalar in {text!r}')
            stack.append(']' if ch == '[' else '}')
            at_token_start = True
        elif ch in ']}':
            if not stack or stack[-1] != ch:
                raise YamlParseError(f'Mismatched closing bracket {ch!r} in {text!r}')
            stack.pop()
            if not stack:
                return i
            at_token_start = False
        elif ch in ',:':
            at_token_start = True
        elif ch in ' \t':
            pass
        else:
            at_token_start = False
        i += 1
    raise YamlParseError(f'Unclosed flow collection: {text!r}')


def _strip_comment(text: str) -> str:
    """Remove an unquoted `# ...` comment from a single YAML value fragment, failing closed."""
    lead = text.lstrip(' \t')
    if not lead or lead[0] == '#':
        return ''
    if lead[0] == '"':
        end = _scan_double_quoted_end(lead, 0)
        tail = lead[end + 1:].lstrip(' \t')
        if tail and not tail.startswith('#'):
            raise YamlParseError(f'Unexpected trailing content after double-quoted scalar: {text!r}')
        return lead[:end + 1]
    if lead[0] == "'":
        end = _scan_single_quoted_end(lead, 0)
        tail = lead[end + 1:].lstrip(' \t')
        if tail and not tail.startswith('#'):
            raise YamlParseError(f'Unexpected trailing content after single-quoted scalar: {text!r}')
        return lead[:end + 1]
    if lead[0] in '[{':
        end = _scan_flow_end(lead, 0)
        tail = lead[end + 1:].lstrip(' \t')
        if tail and not tail.startswith('#'):
            raise YamlParseError(f'Unexpected trailing content after flow collection: {text!r}')
        return lead[:end + 1]
    for idx, ch in enumerate(lead):
        if ch == '#' and (idx == 0 or lead[idx - 1].isspace()):
            return lead[:idx].rstrip(' \t')
    return lead.rstrip(' \t')


def _find_mapping_colon(text: str) -> int:
    """Return index of the top-level mapping `:`, else -1; fail closed on malformed tokens."""
    n = len(text)
    start = 0
    while start < n and text[start] in ' \t':
        start += 1
    if start >= n or text[start] == '#':
        return -1

    if text[start] == '"':
        end = _scan_double_quoted_end(text, start)
        j = end + 1
        while j < n and text[j] in ' \t':
            j += 1
        if j == n or text[j] == '#':
            return -1
        if text[j] == ':':
            return j
        raise YamlParseError(f'Unexpected token after double-quoted scalar: {text!r}')

    if text[start] == "'":
        end = _scan_single_quoted_end(text, start)
        j = end + 1
        while j < n and text[j] in ' \t':
            j += 1
        if j == n or text[j] == '#':
            return -1
        if text[j] == ':':
            return j
        raise YamlParseError(f'Unexpected token after single-quoted scalar: {text!r}')

    if text[start] in '[{':
        end = _scan_flow_end(text, start)
        j = end + 1
        while j < n and text[j] in ' \t':
            j += 1
        if j == n or text[j] == '#':
            return -1
        if text[j] == ':':
            return j
        raise YamlParseError(f'Unexpected token after flow collection: {text!r}')

    for idx in range(start, n):
        ch = text[idx]
        if ch == '#' and idx > start and text[idx - 1].isspace():
            return -1
        if ch == ':' and (idx + 1 == n or text[idx + 1].isspace()):
            return idx
    return -1


def _split_flow_items(inner: str) -> list[str]:
    """Split comma-separated items inside `[...]` or `{...}`, respecting quotes and nesting."""
    items: list[str] = []
    cur: list[str] = []
    stack: list[str] = []
    at_token_start = True
    i = 0
    n = len(inner)
    while i < n:
        ch = inner[i]
        if ch == '"' and at_token_start:
            end = _scan_double_quoted_end(inner, i)
            cur.append(inner[i:end + 1])
            i = end + 1
            at_token_start = False
            continue
        if ch == "'" and at_token_start:
            end = _scan_single_quoted_end(inner, i)
            cur.append(inner[i:end + 1])
            i = end + 1
            at_token_start = False
            continue
        if ch == '#' and i > 0 and inner[i - 1].isspace():
            raise YamlParseError(f'Comment inside single-line flow collection is not allowed: {inner!r}')
        if ch in '[{':
            if not at_token_start:
                raise YamlParseError(f'Unexpected flow opener {ch!r} inside plain scalar in {inner!r}')
            stack.append(']' if ch == '[' else '}')
            cur.append(ch)
            at_token_start = True
        elif ch in ']}':
            if not stack or stack[-1] != ch:
                raise YamlParseError(f'Mismatched closing bracket {ch!r} in flow collection: {inner!r}')
            stack.pop()
            cur.append(ch)
            at_token_start = False
        elif ch == ',' and not stack:
            item = ''.join(cur).strip()
            if not item:
                raise YamlParseError(f'Empty item in flow collection: {inner!r}')
            items.append(item)
            cur = []
            at_token_start = True
        elif ch == ':' and not stack:
            cur.append(ch)
            at_token_start = True
        elif ch in ' \t':
            cur.append(ch)
        else:
            cur.append(ch)
            at_token_start = False
        i += 1
    if stack:
        raise YamlParseError(f'Unclosed flow collection in {inner!r}')
    tail = ''.join(cur).strip()
    if tail:
        items.append(tail)
    return items


def _parse_double_quoted_inner(inner: str) -> tuple[str, bool]:
    """Read a double-quoted scalar; return (text, had_escape).

    CISPLIT-400 root-cause correction: the contract accepts NO escape in a double-quoted scalar. A plain-ASCII escape
    decodes to characters (U+0085, U+2028, U+2029, controls, Unicode spaces) that bash, GitHub's parser and this
    contract read differently, so any backslash fails closed; the workflow writes such values plainly.
    """
    if '\\' in inner:
        raise YamlParseError(f'Escapes are not accepted in a double-quoted scalar (write it plainly): {inner!r}')
    out: list[str] = []
    had_escape = False
    i = 0
    n = len(inner)
    while i < n:
        ch = inner[i]
        if ch == '"':
            raise YamlParseError(f'Unescaped double quote inside double-quoted scalar: {inner!r}')
        if ch == '\\':
            had_escape = True
            if i + 1 >= n:
                raise YamlParseError(f'Trailing backslash in double-quoted scalar: {inner!r}')
            nxt = inner[i + 1]
            if nxt in _DOUBLE_QUOTED_SIMPLE_ESCAPES:
                out.append(_DOUBLE_QUOTED_SIMPLE_ESCAPES[nxt])
                i += 2
            elif nxt in ('x', 'u', 'U'):
                width = {'x': 2, 'u': 4, 'U': 8}[nxt]
                hex_part = inner[i + 2 : i + 2 + width]
                if len(hex_part) != width or not all(c in _HEX_DIGITS for c in hex_part):
                    raise YamlParseError(
                        f'Invalid \\{nxt} escape in double-quoted scalar (expected {width} hex digits): {inner!r}'
                    )
                cp = int(hex_part, 16)
                if cp > 0x10FFFF or 0xD800 <= cp <= 0xDFFF:
                    raise YamlParseError(
                        f'Invalid Unicode code point U+{cp:04X} in double-quoted scalar: {inner!r}'
                    )
                out.append(chr(cp))
                i += 2 + width
            else:
                raise YamlParseError(
                    f'Unsupported YAML double-quoted escape sequence \\{nxt} in {inner!r}'
                )
        else:
            out.append(ch)
            i += 1
    return ''.join(out), had_escape


def _parse_double_quoted(raw: str) -> tuple[str, bool]:
    if len(raw) < 2 or raw[0] != '"' or raw[-1] != '"':
        raise YamlParseError(f'Malformed double-quoted scalar: {raw!r}')
    return _parse_double_quoted_inner(raw[1:-1])


def _unescape_double_quoted(raw: str) -> str:
    return _parse_double_quoted_inner(raw)[0]


def _parse_single_quoted(raw: str) -> tuple[str, bool]:
    if len(raw) < 2 or raw[0] != "'" or raw[-1] != "'":
        raise YamlParseError(f'Malformed single-quoted scalar: {raw!r}')
    inner = raw[1:-1]
    out: list[str] = []
    had_escape = False
    i = 0
    n = len(inner)
    while i < n:
        if inner[i] == "'":
            if i + 1 < n and inner[i + 1] == "'":
                had_escape = True
                out.append("'")
                i += 2
                continue
            raise YamlParseError(f'Unescaped single quote inside single-quoted scalar: {raw!r}')
        out.append(inner[i])
        i += 1
    return ''.join(out), had_escape


def _reject_unsupported_leading_indicator(s: str, context: str) -> None:
    """Fail closed on YAML 1.2 constructs outside our supported subset."""
    first = s[0]
    if first == '&':
        raise YamlParseError(f'YAML anchor (`&`) in {context} is outside the supported subset: {s!r}')
    if first == '*':
        raise YamlParseError(f'YAML alias (`*`) in {context} is outside the supported subset: {s!r}')
    if first == '!':
        raise YamlParseError(f'YAML tag (`!`) in {context} is outside the supported subset: {s!r}')
    if s == '?' or s.startswith(('? ', '?\t')):
        raise YamlParseError(f'Complex YAML mapping key (`?`) in {context} is outside the supported subset: {s!r}')
    if s == '-' or s.startswith(('- ', '-\t')):
        raise YamlParseError(f'Block sequence indicator (`-`) in {context} is outside the supported subset: {s!r}')
    if s == ':' or s.startswith((': ', ':\t')):
        raise YamlParseError(f'Explicit mapping value indicator (`:`) in {context} is outside the supported subset: {s!r}')
    if first in '|>,%@`#]}':
        raise YamlParseError(f'Unsupported YAML indicator {first!r} in {context}: {s!r}')


def _parse_scalar_or_flow(raw: str) -> Any:
    """Parse a YAML scalar, flow sequence `[...]`, or flow mapping `{...}`."""
    s = raw.strip()
    if not s:
        return None
    if s[0] == '[':
        if s[-1] != ']':
            raise YamlParseError(f'Unclosed or multi-line flow sequence: {s!r}')
        seq: list[Any] = []
        for item in _split_flow_items(s[1:-1]):
            if not item.startswith('{') and _find_mapping_colon(item) >= 0:
                raise YamlParseError(
                    f'Implicit single-pair mapping inside flow sequence is outside the supported subset: {item!r}'
                )
            seq.append(_parse_scalar_or_flow(item))
        return seq
    if s[0] == '{':
        if s[-1] != '}':
            raise YamlParseError(f'Unclosed or multi-line flow mapping: {s!r}')
        result: dict[str, Any] = {}
        for item in _split_flow_items(s[1:-1]):
            cpos = _find_mapping_colon(item)
            if cpos < 0:
                raise YamlParseError(f'Invalid flow mapping entry: {item!r}')
            k = _parse_key(item[:cpos])
            if k in result:
                raise YamlParseError(f'Duplicate mapping key {k!r} in flow mapping')
            result[k] = _parse_scalar_or_flow(item[cpos + 1:])
        return result
    if s[0] == "'":
        return _parse_single_quoted(s)[0]
    if s[0] == '"':
        return _parse_double_quoted(s)[0]
    _reject_unsupported_leading_indicator(s, 'scalar')
    if re.search(r':(?:\s|$)', s):
        raise YamlParseError(f'Mapping colon inside plain scalar is outside the supported subset: {s!r}')
    if s in ('null', 'Null', 'NULL', '~'):
        return None
    if s in ('true', 'True', 'TRUE'):
        return True
    if s in ('false', 'False', 'FALSE'):
        return False
    if re.fullmatch(r'-?(?:0|[1-9][0-9]*)', s):
        return int(s)
    return s


def _parse_key(raw: str) -> str:
    s = raw.strip()
    if not s:
        raise YamlParseError('Empty YAML mapping key is outside the supported subset')
    if s[0] == "'":
        decoded, had_escape = _parse_single_quoted(s)
        if had_escape:
            raise YamlParseError(
                f'Escaped YAML mapping key {s!r} (decodes to {decoded!r}) is not allowed; write keys plainly'
            )
        return decoded
    if s[0] == '"':
        decoded, had_escape = _parse_double_quoted(s)
        if had_escape:
            raise YamlParseError(
                f'Escaped YAML mapping key {s!r} (decodes to {decoded!r}) is not allowed; write keys plainly'
            )
        return decoded
    if s == '<<':
        raise YamlParseError('YAML merge key (`<<`) is outside the supported subset')
    if s[0] in '[{':
        raise YamlParseError(f'Complex collection mapping key {s!r} is outside the supported subset')
    _reject_unsupported_leading_indicator(s, 'mapping key')
    return s


def _is_document_marker(line: str) -> bool:
    return (
        line == '---'
        or line.startswith(('--- ', '---\t'))
        or line == '...'
        or line.startswith(('... ', '...\t'))
    )


class _YamlParser:
    def __init__(self, text: str) -> None:
        if text.startswith('\ufeff'):
            raise YamlParseError('UTF-8 BOM is outside the supported subset')
        self.lines = _split_yaml_lines(text)
        self.n = len(self.lines)
        self.pos = 0

    def _skip_blank_and_comments(self) -> None:
        while self.pos < self.n:
            stripped = self.lines[self.pos].strip()
            if not stripped or stripped.startswith('#'):
                self.pos += 1
            else:
                break

    def _check_structural_line(self, line: str, lineno: int) -> None:
        lead_ws = line[: len(line) - len(line.lstrip(' \t'))]
        if '\t' in lead_ws:
            raise YamlParseError(f'Tab indentation on line {lineno} is outside the supported subset: {line!r}')
        if line.startswith('%'):
            raise YamlParseError(f'YAML directive on line {lineno} is outside the supported subset: {line!r}')
        if _is_document_marker(line):
            raise YamlParseError(
                f'Multi-document / document marker on line {lineno} is outside the supported subset: {line!r}'
            )

    def _peek_indent(self) -> int | None:
        self._skip_blank_and_comments()
        if self.pos >= self.n:
            return None
        line = self.lines[self.pos]
        self._check_structural_line(line, self.pos + 1)
        return len(line) - len(line.lstrip(' '))

    def parse(self) -> Any:
        indent = self._peek_indent()
        if indent is None:
            return None
        doc = self._parse_block(indent)
        if self._peek_indent() is not None:
            raise YamlParseError(
                f'Unexpected trailing content on line {self.pos + 1}: {self.lines[self.pos]!r}'
            )
        return doc

    def _parse_block(self, indent: int) -> Any:
        line = self.lines[self.pos]
        content = line[indent:]
        if content.startswith('-\t'):
            raise YamlParseError(
                f'Tab after sequence indicator `-` on line {self.pos + 1} is outside the supported subset'
            )
        if content == '?' or content.startswith(('? ', '?\t')):
            raise YamlParseError(
                f'Complex YAML mapping key (`?`) on line {self.pos + 1} is outside the supported subset'
            )
        if content == '-' or content.startswith('- '):
            return self._parse_sequence(indent)
        return self._parse_mapping(indent)

    def _parse_block_scalar(self, header: str, parent_indent: int) -> str:
        style = header[0]  # '|' or '>'
        chomp = 'clip'
        if len(header) > 1:
            if header[1] == '-':
                chomp = 'strip'
            elif header[1] == '+':
                chomp = 'keep'
            else:
                raise YamlParseError(f'Unsupported block scalar header: {header!r}')
        raw_lines: list[str] = []
        block_indent: int | None = None
        while self.pos < self.n:
            line = self.lines[self.pos]
            if _is_document_marker(line):
                break
            if not line.strip():
                if line:
                    # CISPLIT-500: spaces beyond the block indent are content for YAML and bash; refuse them
                    # instead of reading the line as empty (write a truly empty line).
                    raise YamlParseError(f'Whitespace-only line in a block scalar on line {self.pos + 1}: {line!r}')
                raw_lines.append('')
                self.pos += 1
                continue
            lead_ws = line[: len(line) - len(line.lstrip(' \t'))]
            indent_prefix = lead_ws if block_indent is None else line[: min(block_indent, len(line))]
            if '\t' in indent_prefix:
                raise YamlParseError(
                    f'Tab indentation in block scalar on line {self.pos + 1}: {line!r}'
                )
            cur_indent = len(line) - len(line.lstrip(' '))
            if cur_indent <= parent_indent:
                break
            if block_indent is None:
                block_indent = cur_indent
            if cur_indent < block_indent:
                raise YamlParseError(f'Under-indented block scalar line {self.pos + 1}: {line!r}')
            raw_lines.append(line[block_indent:])
            self.pos += 1

        trailing_empty = 0
        while raw_lines and raw_lines[-1] == '':
            raw_lines.pop()
            trailing_empty += 1

        if style == '|':
            body = '\n'.join(raw_lines)
        else:
            # YAML folded scalar: single newline between regular lines becomes a space;
            # empty lines and more-indented lines preserve newlines.
            parts: list[str] = []
            for idx, ln in enumerate(raw_lines):
                if idx == 0:
                    parts.append(ln)
                    continue
                prev = raw_lines[idx - 1]
                if ln == '':
                    parts.append('\n')
                elif prev == '':
                    parts.append(ln)
                elif prev.startswith(' ') or ln.startswith(' '):
                    parts.append('\n' + ln)
                else:
                    parts.append(' ' + ln)
            body = ''.join(parts)

        if not raw_lines:
            return '\n' * trailing_empty if chomp == 'keep' else ''
        if chomp == 'strip':
            return body
        if chomp == 'keep':
            return body + '\n' * (1 + trailing_empty)
        return body + '\n'

    def _parse_value_after_colon(self, val_str: str, parent_indent: int) -> Any:
        val_clean = _strip_comment(val_str).strip()
        if val_clean in ('|', '|-', '|+', '>', '>-', '>+'):
            return self._parse_block_scalar(val_clean, parent_indent)
        if val_clean:
            return _parse_scalar_or_flow(val_clean)
        next_indent = self._peek_indent()
        if next_indent is None or next_indent < parent_indent:
            return None
        if next_indent == parent_indent:
            # YAML allows sequence items at the same indentation as their mapping key.
            next_content = self.lines[self.pos][next_indent:]
            if next_content.startswith('-\t'):
                raise YamlParseError(
                    f'Tab after sequence indicator `-` on line {self.pos + 1} is outside the supported subset'
                )
            if next_content == '-' or next_content.startswith('- '):
                return self._parse_sequence(next_indent)
            return None
        return self._parse_block(next_indent)

    def _parse_mapping(self, indent: int, initial: dict[str, Any] | None = None) -> dict[str, Any]:
        mapping: dict[str, Any] = {} if initial is None else initial
        while True:
            cur_indent = self._peek_indent()
            if cur_indent is None or cur_indent < indent:
                break
            if cur_indent > indent:
                raise YamlParseError(
                    f'Unexpected indentation on line {self.pos + 1}: got {cur_indent}, expected {indent}'
                )
            line = self.lines[self.pos]
            content = line[indent:]
            if content.startswith('-\t'):
                raise YamlParseError(
                    f'Tab after sequence indicator `-` on line {self.pos + 1} is outside the supported subset'
                )
            if content == '-' or content.startswith('- '):
                break
            if content == '?' or content.startswith(('? ', '?\t')):
                raise YamlParseError(
                    f'Complex YAML mapping key (`?`) on line {self.pos + 1} is outside the supported subset'
                )
            cpos = _find_mapping_colon(content)
            if cpos < 0:
                raise YamlParseError(f'Expected mapping entry on line {self.pos + 1}: {line!r}')
            key = _parse_key(content[:cpos])
            if key in mapping:
                raise YamlParseError(f'Duplicate YAML mapping key {key!r} on line {self.pos + 1}')
            rest = content[cpos + 1:]
            self.pos += 1
            mapping[key] = self._parse_value_after_colon(rest, indent)
        return mapping

    def _parse_sequence(self, indent: int) -> list[Any]:
        items: list[Any] = []
        while True:
            cur_indent = self._peek_indent()
            if cur_indent is None or cur_indent < indent:
                break
            if cur_indent > indent:
                raise YamlParseError(
                    f'Unexpected sequence indentation on line {self.pos + 1}: got {cur_indent}, expected {indent}'
                )
            line = self.lines[self.pos]
            content = line[indent:]
            if content.startswith('-\t'):
                raise YamlParseError(
                    f'Tab after sequence indicator `-` on line {self.pos + 1} is outside the supported subset'
                )
            if not (content == '-' or content.startswith('- ')):
                break
            after_dash = content[1:]
            self.pos += 1
            if not after_dash.strip() or after_dash.lstrip().startswith('#'):
                nxt = self._peek_indent()
                if nxt is None or nxt <= indent:
                    items.append(None)
                else:
                    items.append(self._parse_block(nxt))
                continue
            lead_ws = after_dash[: len(after_dash) - len(after_dash.lstrip(' \t'))]
            if '\t' in lead_ws:
                raise YamlParseError(
                    f'Tab indentation after `-` on line {self.pos} is outside the supported subset'
                )
            lead_spaces = len(lead_ws)
            item_indent = indent + 1 + lead_spaces
            item_text = after_dash[lead_spaces:]
            if item_text == '?' or item_text.startswith(('? ', '?\t')):
                raise YamlParseError(
                    f'Complex YAML mapping key (`?`) on line {self.pos} is outside the supported subset'
                )
            if item_text == '-' or item_text.startswith(('- ', '-\t')):
                raise YamlParseError(
                    f'Compact nested sequence on line {self.pos} is outside the supported subset'
                )
            cpos = _find_mapping_colon(item_text)
            if cpos >= 0:
                key = _parse_key(item_text[:cpos])
                rest = item_text[cpos + 1:]
                first_val = self._parse_value_after_colon(rest, item_indent)
                entry = self._parse_mapping(item_indent, initial={key: first_val})
                items.append(entry)
            else:
                items.append(_parse_scalar_or_flow(_strip_comment(item_text)))
        return items


def _refuse_outside_plain_ascii(text: str) -> None:
    """CISPLIT-300/301/302: fail closed on any character other than printable ASCII (0x20-0x7E) and LF.

    Python's whitespace and line-break rules differ from YAML's, GitHub's parser's and bash's for non-ASCII spaces
    (U+00A0, U+3000), the YAML line breaks U+0085/U+2028/U+2029, tabs and CR; the workflow is plain ASCII, so the
    contract refuses everything else instead of trying to read it the way GitHub would.
    """
    for offset, ch in enumerate(text):
        if ch != '\n' and not (0x20 <= ord(ch) <= 0x7E):
            line = text.count('\n', 0, offset) + 1
            raise YamlParseError(f'line {line}: character U+{ord(ch):04X} is outside plain printable ASCII and LF')


def _refuse_parsed_strings_outside_plain_ascii(node: Any) -> None:
    """Every parsed key and string value satisfies the same plain-ASCII/LF invariant as the raw text (CISPLIT-400)."""
    if isinstance(node, str):
        _refuse_outside_plain_ascii(node)
    elif isinstance(node, dict):
        for key, value in node.items():
            _refuse_parsed_strings_outside_plain_ascii(key)
            _refuse_parsed_strings_outside_plain_ascii(value)
    elif isinstance(node, list):
        for item in node:
            _refuse_parsed_strings_outside_plain_ascii(item)


def parse_yaml(text: str) -> Any:
    _refuse_outside_plain_ascii(text)
    doc = _YamlParser(text).parse()
    _refuse_parsed_strings_outside_plain_ascii(doc)
    return doc


# ---------------------------------------------------------------------------
# Workspace package & Cargo test-target discovery (pure tomllib, no cargo)
# ---------------------------------------------------------------------------

def discover_workspace_targets(root: Path = ROOT) -> dict[str, set[str]]:
    """Return {package_name: {target_id, ...}} for every workspace member.

    Target IDs match Cargo's test target model:
      - 'lib'       (unit tests in the library crate)
      - 'doc'       (doc tests on the library crate, when doctest != false)
      - 'bin:<n>'   (binary crate unit tests)
      - 'test:<n>'  (integration test binary under tests/)
      - 'example:<n>' (example whose Cargo `test` flag is true; auto-examples
        default to test=false and are compiled, not executed, by `cargo test`)
    """
    ws_toml = tomllib.loads((root / 'Cargo.toml').read_text(encoding='utf-8'))
    members = ws_toml['workspace']['members']
    result: dict[str, set[str]] = {}
    for member in members:
        mdir = root / member
        cfg = tomllib.loads((mdir / 'Cargo.toml').read_text(encoding='utf-8'))
        pkg = cfg['package']['name']
        targets: set[str] = set()

        lib_cfg = cfg.get('lib', {})
        has_lib = 'lib' in cfg or (mdir / 'src/lib.rs').exists()
        if has_lib and lib_cfg.get('test', True):
            targets.add('lib')
        if has_lib and lib_cfg.get('doctest', True):
            targets.add('doc')

        bins: set[str] = set()
        for b in cfg.get('bin', []):
            if b.get('test', True):
                bins.add(b['name'])
        if not cfg.get('bin') and (mdir / 'src/main.rs').exists():
            bins.add(pkg)
        if cfg['package'].get('autobins', True) and (mdir / 'src/bin').is_dir():
            for p in sorted((mdir / 'src/bin').iterdir()):
                if p.is_file() and p.suffix == '.rs':
                    bins.add(p.stem)
                elif p.is_dir() and (p / 'main.rs').exists():
                    bins.add(p.name)
        for b in bins:
            targets.add(f'bin:{b}')

        tests: set[str] = set()
        for t in cfg.get('test', []):
            if t.get('test', True):
                tests.add(t['name'])
        if cfg['package'].get('autotests', True) and (mdir / 'tests').is_dir():
            for p in sorted((mdir / 'tests').iterdir()):
                if p.is_file() and p.suffix == '.rs':
                    tests.add(p.stem)
                elif p.is_dir() and (p / 'main.rs').exists():
                    tests.add(p.name)
        for t in tests:
            targets.add(f'test:{t}')

        # Cargo's default for an example is test=false: `cargo test` compiles it and does not run it.
        # Only an explicit `test = true` (today: hoh-app's m4_measure, hoh-terminal-width's terminal-width)
        # is part of the executed set. Do not scan examples/ — an auto example is not executed.
        for ex in cfg.get('example', []):
            if ex.get('test', False) is True:
                targets.add(f'example:{ex["name"]}')

        result[pkg] = targets
    return result


# ---------------------------------------------------------------------------
# Shell command inspection helpers for workflow `run:` scripts
# ---------------------------------------------------------------------------

_ERROR_SUPPRESSION_PATTERNS = (
    re.compile(r'\|\|\s*(?:true|:|exit\s+0)\b'),
    re.compile(r'(?:^|[;&|]\s*)set\s+\+e\b'),
    re.compile(r'(?:^|[;&]\s*)(?:false|!)\s*&&'),
    re.compile(r'(?:^|\s)if\s+false\b'),
)

_ESSENTIAL_STEP_CONTROL_FLOW_PATTERNS = (
    re.compile(r'(?:^|[;&]\s*)(?:if|elif|case)\b'),
    re.compile(r'(?:^|[;&]\s*)(?:exit|return)\s+0\b'),
)


def _logical_shell_lines(script: str) -> list[str]:
    """Join backslash continuations and drop empty/comment-only lines."""
    joined: list[str] = []
    buf = ''
    for raw in script.split('\n'):
        stripped = raw.strip(' ')
        if not buf and (not stripped or stripped.startswith('#')):
            continue
        if stripped.endswith('\\') and not stripped.endswith('\\\\'):
            buf += stripped[:-1] + ' '
        else:
            line = (buf + stripped).strip()
            buf = ''
            if line and not line.startswith('#'):
                joined.append(line)
    if buf.strip():
        joined.append(buf.strip())
    return joined


def _check_no_shell_suppression(script: str, label: str, *, allow_conditionals: bool = True) -> None:
    for line in _logical_shell_lines(script):
        for pat in _ERROR_SUPPRESSION_PATTERNS:
            if pat.search(line):
                raise ContractViolation(f'{label}: shell error suppression or dead-code guard found in {line!r}')
        if not allow_conditionals:
            for pat in _ESSENTIAL_STEP_CONTROL_FLOW_PATTERNS:
                if pat.search(line):
                    raise ContractViolation(f'{label}: conditional/early-exit wrapper forbidden in essential step: {line!r}')


def _non_doc_target_selectors(parsed: dict[str, Any]) -> bool:
    return any((
        parsed['lib'], parsed['bins'], parsed['tests'], parsed['examples'], parsed['all_targets'],
        parsed['bin_names'], parsed['test_names'], parsed['example_names'],
    ))


def _ci_app_shard_stdout(mode: str, excludes: tuple[str, ...], root: Path, label: str) -> str:
    """One selector line from scripts/dev/ci_app_shard.py. Cached per process; plants call the script themselves."""
    key = (mode, excludes, str(root.resolve()))
    cached = _SHARD_ARG_CACHE.get(key)
    if cached is not None:
        return cached
    script = root / _CI_APP_SHARD_SCRIPT
    if not script.is_file():
        raise ContractViolation(f'{label}: scripts/dev/ci_app_shard.py is missing')
    cmd = [sys.executable, str(script), mode]
    for name in excludes:
        cmd.extend(['--exclude', name])
    proc = subprocess.run(cmd, cwd=root, capture_output=True, text=True, timeout=180)
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout or '').strip().splitlines()
        tail = detail[-1] if detail else ''
        raise ContractViolation(f'{label}: ci_app_shard.py {mode} exited {proc.returncode}: {tail}')
    text = proc.stdout.strip('\n')
    if not text or '\n' in text or text != text.strip():
        raise ContractViolation(f'{label}: ci_app_shard.py {mode} must print one selector line')
    if re.search(r'[|;&`$<>]', text):
        raise ContractViolation(f'{label}: ci_app_shard.py {mode} printed a shell metacharacter')
    _SHARD_ARG_CACHE[key] = text
    return text


def _expand_ci_app_shard_args(line: str, label: str, root: Path) -> str:
    """Replace only the two pinned `$(< "$RUNNER_TEMP/...")` suffixes with the script's selector line."""
    mode: str | None = None
    suffix = ''
    if line.endswith(_CI_APP_LISTED_ARGS):
        mode, suffix = 'listed', _CI_APP_LISTED_ARGS
    elif line.endswith(_CI_APP_REST_ARGS):
        mode, suffix = 'rest', _CI_APP_REST_ARGS
    elif '$(' in line:
        raise ContractViolation(
            f'{label}: cargo test may only substitute {_CI_APP_LISTED_ARGS!r} or {_CI_APP_REST_ARGS!r}'
        )
    if mode is None:
        return line
    prefix = line[: -len(suffix)].rstrip()
    if '$(' in prefix:
        raise ContractViolation(f'{label}: cargo test command substitution is not the pinned shard arg file')
    parsed = _parse_cargo_test_line(prefix, label, root)
    if not parsed['workspace']:
        raise ContractViolation(f'{label}: shard arg file is only valid on `cargo test --workspace`')
    args = _ci_app_shard_stdout(mode, tuple(parsed['excludes']), root, label)
    return prefix + ' ' + args


def _excludes_on_shard_script_line(line: str, label: str) -> list[str]:
    head, sep, _tail = line.partition('>')
    if not sep:
        raise ContractViolation(f'{label}: shard script line must redirect to the arg file')
    tokens = shlex.split(head.strip())
    excludes: list[str] = []
    i = 0
    while i < len(tokens):
        if tokens[i] == '--exclude':
            if i + 1 >= len(tokens):
                raise ContractViolation(f'{label}: missing value after --exclude on the shard script line')
            excludes.append(tokens[i + 1])
            i += 2
            continue
        i += 1
    return excludes


def _require_shard_arg_guard(lines: list[str], mode: str, label: str) -> list[str]:
    """The step must write the arg file, refuse an empty file, then run cargo. Otherwise an empty
    substitution becomes `cargo test --workspace` and repeats the other shard."""
    fname = 'ci-app-listed-args' if mode == 'listed' else 'ci-app-rest-args'
    suffix = _CI_APP_LISTED_ARGS if mode == 'listed' else _CI_APP_REST_ARGS
    script_mark = f'python3 {_CI_APP_SHARD_SCRIPT} {mode} '
    redirect = f'> "$RUNNER_TEMP/{fname}"'
    guard = f'test -s "$RUNNER_TEMP/{fname}"'
    py = [
        i for i, line in enumerate(lines)
        if line.startswith(script_mark) and line.rstrip().endswith(redirect)
    ]
    guards = [i for i, line in enumerate(lines) if line == guard]
    cargos = [
        i for i, line in enumerate(lines)
        if line.startswith('cargo test ') and line.endswith(suffix)
    ]
    if len(py) != 1 or len(guards) != 1 or len(cargos) != 1 or not (py[0] < guards[0] < cargos[0]):
        raise ContractViolation(
            f'{label}: `test -s "$RUNNER_TEMP/{fname}"` must sit between '
            f'`ci_app_shard.py {mode}` and `cargo test`'
        )
    known = {py[0], guards[0]} | {i for i, line in enumerate(lines) if line.startswith('cargo test ')}
    other = [line for i, line in enumerate(lines) if i not in known and line != 'export LC_ALL=C.UTF-8']
    if other:
        raise ContractViolation(f'{label}: no other line may stand in a shard step: {other[0]!r}')
    return _excludes_on_shard_script_line(lines[py[0]], label)


def _parse_cargo_test_line(line: str, label: str, root: Path = ROOT) -> dict[str, Any]:
    """Parse a top-level `cargo test ...` command into structured options."""
    # Reject shell control structures or pipelines around cargo test.
    if re.search(r'[|;&`]', line):
        raise ContractViolation(f'{label}: unexpected shell operator in cargo test command: {line!r}')
    line = _expand_ci_app_shard_args(line, label, root)
    tokens = shlex.split(line)
    if len(tokens) < 2 or tokens[0] != 'cargo' or tokens[1] != 'test':
        raise ContractViolation(f'{label}: expected top-level `cargo test`, got {line!r}')

    if '--' in tokens:
        sep = tokens.index('--')
        cargo_args = tokens[2:sep]
        harness_args = tokens[sep + 1:]
    else:
        cargo_args = tokens[2:]
        harness_args = []

    info: dict[str, Any] = {
        'raw': line,
        'workspace': False,
        'locked': False,
        'packages': [],
        'excludes': [],
        'lib': False,
        'doc': False,
        'bins': False,
        'tests': False,
        'all_targets': False,
        'bin_names': [],
        'test_names': [],
        'examples': False,
        'example_names': [],
        'no_run': False,
        'no_fail_fast': False,
        'ignored': False,
        'exact': False,
        'skip': [],
        'list': False,
        'harness_filters': [],
    }

    i = 0
    while i < len(cargo_args):
        arg = cargo_args[i]
        if arg == '--workspace':
            info['workspace'] = True
        elif arg == '--locked':
            info['locked'] = True
        elif arg == '--no-run':
            info['no_run'] = True
        elif arg == '--no-fail-fast':
            info['no_fail_fast'] = True
        elif arg == '--lib':
            info['lib'] = True
        elif arg == '--doc':
            info['doc'] = True
        elif arg == '--bins':
            info['bins'] = True
        elif arg == '--tests':
            info['tests'] = True
        elif arg == '--examples':
            info['examples'] = True
        elif arg == '--all-targets':
            info['all_targets'] = True
        elif arg in ('-p', '--package'):
            if i + 1 >= len(cargo_args):
                raise ContractViolation(f'{label}: missing value after {arg}')
            info['packages'].append(cargo_args[i + 1])
            i += 1
        elif arg.startswith('--package='):
            info['packages'].append(arg.split('=', 1)[1])
        elif arg == '--exclude':
            if i + 1 >= len(cargo_args):
                raise ContractViolation(f'{label}: missing value after --exclude')
            info['excludes'].append(cargo_args[i + 1])
            i += 1
        elif arg.startswith('--exclude='):
            info['excludes'].append(arg.split('=', 1)[1])
        elif arg == '--test':
            if i + 1 >= len(cargo_args):
                raise ContractViolation(f'{label}: missing value after --test')
            info['test_names'].append(cargo_args[i + 1])
            i += 1
        elif arg.startswith('--test='):
            info['test_names'].append(arg.split('=', 1)[1])
        elif arg == '--bin':
            if i + 1 >= len(cargo_args):
                raise ContractViolation(f'{label}: missing value after --bin')
            info['bin_names'].append(cargo_args[i + 1])
            i += 1
        elif arg.startswith('--bin='):
            info['bin_names'].append(arg.split('=', 1)[1])
        elif arg == '--example':
            if i + 1 >= len(cargo_args):
                raise ContractViolation(f'{label}: missing value after --example')
            info['example_names'].append(cargo_args[i + 1])
            i += 1
        elif arg.startswith('--example='):
            info['example_names'].append(arg.split('=', 1)[1])
        else:
            raise ContractViolation(f'{label}: unexpected cargo test argument {arg!r} in {line!r}')
        i += 1

    j = 0
    while j < len(harness_args):
        arg = harness_args[j]
        if arg == '--ignored':
            info['ignored'] = True
        elif arg == '--exact':
            info['exact'] = True
        elif arg == '--list':
            info['list'] = True
        elif arg == '--skip':
            if j + 1 >= len(harness_args):
                raise ContractViolation(f'{label}: missing value after --skip')
            info['skip'].append(harness_args[j + 1])
            j += 1
        elif arg.startswith('--skip='):
            info['skip'].append(arg.split('=', 1)[1])
        elif arg.startswith('-'):
            raise ContractViolation(f'{label}: unexpected test harness flag {arg!r} in {line!r}')
        else:
            info['harness_filters'].append(arg)
        j += 1

    return info


# ---------------------------------------------------------------------------
# Workflow contract checks (each independently callable for mutant testing)
# ---------------------------------------------------------------------------

def _normalize_needs(needs_val: Any) -> list[str]:
    if isinstance(needs_val, str):
        return [needs_val]
    if isinstance(needs_val, list) and all(isinstance(x, str) for x in needs_val):
        return list(needs_val)
    raise ContractViolation(f'Invalid `needs:` value: {needs_val!r}')


def _product_shards(jobs: dict[str, Any]) -> list[str]:
    return sorted(name for name in jobs if name.startswith('product-'))


def check_permissions_and_no_api_verifier(workflow: dict[str, Any], root: Path = ROOT) -> None:
    """Verify default read-only permissions and complete removal of the API verifier."""
    if (root / 'scripts/dev/verify_ci_jobs.py').exists():
        raise ContractViolation('scripts/dev/verify_ci_jobs.py must be removed')

    top_perms = workflow.get('permissions')
    if top_perms != {'contents': 'read'}:
        raise ContractViolation(f'Top-level permissions must be exactly {{"contents": "read"}}, got {top_perms!r}')

    jobs = workflow.get('jobs')
    if not isinstance(jobs, dict):
        raise ContractViolation('Workflow must define a `jobs` mapping')

    for name, job in jobs.items():
        if name != 'product' and not name.startswith('product-'):
            continue
        if not isinstance(job, dict):
            raise ContractViolation(f'Job {name!r} must be a mapping')
        if 'permissions' in job and job['permissions'] != {'contents': 'read'}:
            raise ContractViolation(
                f'Job {name!r} must not elevate token permissions beyond default contents: read '
                f'(got {job["permissions"]!r})'
            )
        for idx, step in enumerate(job.get('steps') or []):
            blob = f"{step.get('run', '')}\n{step.get('env', '')}"
            for forbidden in ('verify_ci_jobs.py', 'api.github.com', 'secrets.GITHUB_TOKEN'):
                if forbidden in blob:
                    raise ContractViolation(
                        f'Job {name!r} step {idx} must not use API verifier or token ({forbidden!r})'
                    )


def _extract_product_shard_env_map(product_step: dict[str, Any]) -> dict[str, str]:
    """Return {shard_name: env_var_name} from `product` step's `env:` mapping."""
    env_map = product_step.get('env')
    if not isinstance(env_map, dict) or not env_map:
        raise ContractViolation('`product` step must bind every `needs.<shard>.result` via `env:`')
    pat = re.compile(r'^\$\{\{\s*needs\.([a-zA-Z0-9_-]+)\.result\s*\}\}$')
    shard_to_var: dict[str, str] = {}
    for var_name, expr in env_map.items():
        if not isinstance(expr, str):
            raise ContractViolation(f'`product` step env {var_name!r} must be a string expression, got {expr!r}')
        m = pat.match(expr.strip())
        if not m:
            raise ContractViolation(
                f'`product` step env {var_name!r} must reference `${{{{ needs.<shard>.result }}}}`, got {expr!r}'
            )
        shard = m.group(1)
        if shard in shard_to_var:
            raise ContractViolation(f'Duplicate needs result binding for shard {shard!r}')
        shard_to_var[shard] = var_name
    return shard_to_var


def check_product_aggregator_structure(workflow: dict[str, Any]) -> None:
    """Verify `product` needs every shard, runs `if: always()`, and names every shard."""
    jobs = workflow.get('jobs')
    if not isinstance(jobs, dict):
        raise ContractViolation('Workflow must define a `jobs` mapping')
    if 'product' not in jobs:
        raise ContractViolation('Required job `product` is missing')

    shards = _product_shards(jobs)
    if not EXPECTED_SHARDS.issubset(set(shards)):
        missing = sorted(EXPECTED_SHARDS - set(shards))
        raise ContractViolation(f'Missing expected product shard job(s): {missing}')
    if 'product-core-agents' in jobs:
        raise ContractViolation(
            'Retired shard `product-core-agents` must be removed (split into `product-core` and `product-agents`)'
        )

    for shard in shards:
        sjob = jobs[shard]
        if 'needs' in sjob:
            raise ContractViolation(f'Parallel shard {shard!r} must not declare `needs:` ({sjob["needs"]!r})')

    product = jobs['product']
    if 'needs' not in product:
        raise ContractViolation('`product` must declare `needs:` on every product shard')
    needs = _normalize_needs(product['needs'])
    if len(needs) != len(set(needs)):
        raise ContractViolation(f'`product.needs` contains duplicates: {needs!r}')
    if set(needs) != set(shards):
        raise ContractViolation(
            f'`product.needs` ({sorted(needs)}) must equal all product-* shards ({shards})'
        )

    raw_if = product.get('if')
    if not isinstance(raw_if, str) or raw_if.strip() not in ('always()', '${{ always() }}'):
        raise ContractViolation(f'`product.if` must be `always()`, got {raw_if!r}')

    steps = product.get('steps')
    if not isinstance(steps, list) or len(steps) != 1:
        raise ContractViolation(f'`product` must be a light job with exactly 1 step, got {len(steps or [])}')

    step = steps[0]
    if not isinstance(step, dict):
        raise ContractViolation('`product` step must be a mapping')
    if 'if' in step:
        raise ContractViolation(f'`product` step must not define `if:` ({step["if"]!r})')
    if 'continue-on-error' in step:
        raise ContractViolation(f'`product` step must not define `continue-on-error` ({step["continue-on-error"]!r})')
    if 'uses' in step:
        raise ContractViolation('`product` step must be a shell `run:` check, not `uses:`')
    run_script = step.get('run')
    if not isinstance(run_script, str) or not run_script.strip():
        raise ContractViolation('`product` step must have a non-empty `run:` script')
    _check_no_shell_suppression(run_script, 'product step')

    shard_to_var = _extract_product_shard_env_map(step)
    if set(shard_to_var.keys()) != set(shards):
        raise ContractViolation(
            f'`product` step env bindings ({sorted(shard_to_var)}) must match all shards ({shards})'
        )
    for shard, var_name in shard_to_var.items():
        if var_name not in run_script:
            raise ContractViolation(f'`product` step `run:` does not reference env var {var_name!r} for {shard!r}')
        if shard not in run_script:
            raise ContractViolation(f'`product` step `run:` does not name shard {shard!r}')


def check_product_aggregator_behavior(workflow: dict[str, Any]) -> None:
    """Execute `product`'s `run:` script in bash to prove only all-`success` exits 0."""
    jobs = workflow['jobs']
    product = jobs['product']
    shards = _normalize_needs(product['needs'])
    step = product['steps'][0]
    run_script = step['run']
    shard_to_var = _extract_product_shard_env_map(step)

    base_env = {'PATH': os.environ.get('PATH', '/usr/bin:/bin')}
    all_ok_env = {**base_env, **{shard_to_var[s]: 'success' for s in shards}}
    ok = subprocess.run(['bash', '-e'], input=run_script, env=all_ok_env, capture_output=True, text=True, timeout=10)
    if ok.returncode != 0:
        raise ContractViolation(
            f'`product` check failed when all shards succeeded (rc={ok.returncode}): {ok.stdout}{ok.stderr}'
        )

    for shard in shards:
        for bad in ('failure', 'cancelled', 'skipped', '', 'neutral', 'timed_out', 'success '):
            env = dict(all_ok_env)
            env[shard_to_var[shard]] = bad
            res = subprocess.run(['bash', '-e'], input=run_script, env=env, capture_output=True, text=True, timeout=10)
            if res.returncode == 0:
                raise ContractViolation(
                    f'`product` check exited 0 when {shard}={bad!r} (must fail unless exact `success`)'
                )


def check_shard_steps_unconditional_and_runnable(workflow: dict[str, Any]) -> None:
    """CISPLIT-102: no `if:`, no `continue-on-error`, and every essential check runs."""
    jobs = workflow['jobs']
    shards = _product_shards(jobs)

    found_static = 0
    found_deny = 0
    found_db_faults = 0
    found_selftest = 0
    found_client_tests = 0
    found_core_tests = 0
    found_agents_tests = 0
    found_listed = 0
    found_rest = 0
    found_doc = 0

    for shard in shards:
        job = jobs[shard]
        if 'if' in job:
            raise ContractViolation(f'Shard job {shard!r} must not declare `if:` ({job["if"]!r})')
        if 'continue-on-error' in job:
            raise ContractViolation(
                f'Shard job {shard!r} must not declare `continue-on-error` ({job["continue-on-error"]!r})'
            )
        steps = job.get('steps')
        if not isinstance(steps, list) or not steps:
            raise ContractViolation(f'Shard job {shard!r} must define non-empty `steps`')

        fetched = False
        for idx, step in enumerate(steps):
            label = f'{shard}.steps[{idx}] ({step.get("name", "<unnamed>")})'
            if 'if' in step:
                raise ContractViolation(f'{label}: step must not have `if:` ({step["if"]!r})')
            if 'continue-on-error' in step:
                raise ContractViolation(
                    f'{label}: step must not have `continue-on-error` ({step["continue-on-error"]!r})'
                )
            run_script = step.get('run')
            if not isinstance(run_script, str):
                continue

            lines = _logical_shell_lines(run_script)
            has_sudo_check = any(line == 'sudo -n true' for line in lines)
            if run_script.strip() == 'cargo fetch --locked':
                fetched = True

            for line in lines:
                if re.match(r'^cargo\s+(?:build|check)\b', line):
                    raise ContractViolation(f'{label}: build/check-only command not allowed in shard: {line!r}')

                if line == 'bash scripts/product/static.sh':
                    _check_no_shell_suppression(run_script, label, allow_conditionals=False)
                    if shard != 'product-static':
                        raise ContractViolation(f'{label}: static.sh must run in `product-static`')
                    found_static += 1
                elif line == 'cargo deny --locked check':
                    _check_no_shell_suppression(run_script, label, allow_conditionals=False)
                    if shard != 'product-static':
                        raise ContractViolation(f'{label}: cargo deny check must run in `product-static`')
                    found_deny += 1
                elif re.match(r'^cargo\s+test\b', line):
                    _check_no_shell_suppression(run_script, label, allow_conditionals=False)
                    if shard in ('product-app', 'product-app-listed', 'product-client') and not fetched:
                        raise ContractViolation(f'{label}: a separate `cargo fetch --locked` step must precede tests')
                    parsed = _parse_cargo_test_line(line, label)
                    if parsed['no_run']:
                        raise ContractViolation(f'{label}: cargo test must actually run, not `--no-run`: {line!r}')
                    if parsed['list']:
                        raise ContractViolation(f'{label}: cargo test must actually run, not `--list`: {line!r}')
                    if parsed['skip']:
                        raise ContractViolation(f'{label}: cargo test must not `--skip` tests: {line!r}')
                    if not parsed['locked']:
                        raise ContractViolation(f'{label}: cargo test must pass `--locked`: {line!r}')

                    if parsed['ignored']:
                        if not has_sudo_check:
                            raise ContractViolation(f'{label}: fault-matrix `--ignored` step must assert `sudo -n true`')
                        if parsed['packages'] == ['hoh-app'] and parsed['test_names'] == ['db_faults']:
                            if shard != 'product-app':
                                raise ContractViolation(f'{label}: db_faults --ignored must run in `product-app`')
                            found_db_faults += 1
                        elif (
                            parsed['packages'] == ['hoh-core']
                            and parsed['lib']
                            and parsed['exact']
                            and parsed['harness_filters'] == [SELFTEST_EXACT]
                        ):
                            if shard != 'product-core':
                                raise ContractViolation(
                                    f'{label}: hoh-core selftest --ignored must run in `product-core`'
                                )
                            found_selftest += 1
                        else:
                            raise ContractViolation(f'{label}: unexpected `--ignored` cargo test command: {line!r}')
                    else:
                        if parsed['harness_filters']:
                            raise ContractViolation(
                                f'{label}: normal cargo test must not filter test names ({parsed["harness_filters"]!r})'
                            )
                        if parsed['workspace']:
                            if shard not in ('product-app', 'product-app-listed'):
                                raise ContractViolation(
                                    f'{label}: `cargo test --workspace` must live in '
                                    '`product-app` or `product-app-listed`'
                                )
                            if parsed['doc']:
                                if shard != 'product-app' or _non_doc_target_selectors(parsed):
                                    raise ContractViolation(
                                        f'{label}: `--doc` runs only as its own command in `product-app`'
                                    )
                                found_doc += 1
                            elif shard == 'product-app-listed':
                                if not line.endswith(_CI_APP_LISTED_ARGS):
                                    raise ContractViolation(
                                        f'{label}: product-app-listed must read {_CI_APP_LISTED_ARGS}'
                                    )
                                py_excludes = _require_shard_arg_guard(lines, 'listed', label)
                                if py_excludes != parsed['excludes']:
                                    raise ContractViolation(
                                        f'{label}: ci_app_shard.py --exclude list must equal '
                                        'the cargo test --exclude list'
                                    )
                                found_listed += 1
                            else:
                                if not line.endswith(_CI_APP_REST_ARGS):
                                    raise ContractViolation(
                                        f'{label}: product-app complement must read {_CI_APP_REST_ARGS}'
                                    )
                                py_excludes = _require_shard_arg_guard(lines, 'rest', label)
                                if py_excludes != parsed['excludes']:
                                    raise ContractViolation(
                                        f'{label}: ci_app_shard.py --exclude list must equal '
                                        'the cargo test --exclude list'
                                    )
                                found_rest += 1
                        elif shard == 'product-client':
                            found_client_tests += 1
                        elif shard == 'product-core':
                            if parsed['packages'] != ['hoh-core']:
                                raise ContractViolation(
                                    f'{label}: `product-core` must test only `-p hoh-core`, got {parsed["packages"]!r}'
                                )
                            found_core_tests += 1
                        elif shard == 'product-agents':
                            if (
                                set(parsed['packages']) != {'hoh-agents', 'hoh-terminal-width'}
                                or len(parsed['packages']) != 2
                            ):
                                raise ContractViolation(
                                    f'{label}: `product-agents` must test `-p hoh-agents -p hoh-terminal-width`, '
                                    f'got {parsed["packages"]!r}'
                                )
                            found_agents_tests += 1
                        else:
                            raise ContractViolation(f'{label}: unexpected cargo test in shard {shard!r}: {line!r}')

    required_counts = {
        'static.sh': found_static,
        'cargo deny --locked check': found_deny,
        'product-app-listed tests': found_listed,
        'product-app complement tests': found_rest,
        'product-app doctests': found_doc,
        'product-client tests (incl. ui_glyph_inventory)': found_client_tests,
        'product-core tests': found_core_tests,
        'product-agents tests': found_agents_tests,
        'fault matrix db_faults --ignored': found_db_faults,
        'fault matrix hoh-core selftest --ignored': found_selftest,
    }
    for desc, count in required_counts.items():
        if count != 1:
            raise ContractViolation(f'Essential check {desc!r} must run exactly once, found {count}')

    # Both app shards repeat the prerequisites the old single `product` job ran that are not in another shard.
    # Sharing them would need a third-party action or a new permission, so each job carries its own copy.
    for shard in ('product-app', 'product-app-listed'):
        if shard not in jobs:
            raise ContractViolation(f'`{shard}` shard is missing')
        app_runs = '\n'.join(
            step.get('run', '') for step in (jobs[shard].get('steps') or []) if isinstance(step.get('run'), str)
        )
        for prereq_name, marker in _APP_SHARD_PREREQS:
            if marker not in app_runs:
                raise ContractViolation(f'`{shard}` is missing prerequisite {prereq_name!r} ({marker!r})')

    # CI-CORE-SHARD: both new jobs keep the setup of the old product-core-agents job (checkout with fetch-depth 0,
    # toolchain, Python with requirements-dev, and user systemd manager).
    for shard in ('product-core', 'product-agents'):
        if shard not in jobs:
            raise ContractViolation(f'`{shard}` shard is missing')
        steps = jobs[shard].get('steps') or []
        has_full_checkout = any(
            isinstance(step.get('uses'), str)
            and step['uses'].startswith('actions/checkout@')
            and isinstance(step.get('with'), dict)
            and step['with'].get('fetch-depth') == 0
            for step in steps
        )
        if not has_full_checkout:
            raise ContractViolation(f'`{shard}` is missing actions/checkout with fetch-depth: 0')
        has_setup_python = any(
            isinstance(step.get('uses'), str) and step['uses'].startswith('actions/setup-python@')
            for step in steps
        )
        if not has_setup_python:
            raise ContractViolation(f'`{shard}` is missing actions/setup-python')
        shard_runs = '\n'.join(
            step.get('run', '') for step in steps if isinstance(step.get('run'), str)
        )
        for prereq_name, marker in _CORE_AGENTS_SHARD_PREREQS:
            if marker not in shard_runs:
                raise ContractViolation(f'`{shard}` is missing prerequisite {prereq_name!r} ({marker!r})')


def _targets_run_by_command(
    parsed: dict[str, Any],
    workspace_targets: dict[str, set[str]],
    label: str,
) -> tuple[list[str], list[tuple[str, str]]]:
    """Return (packages_run, [(pkg, target), ...]) for one non-ignored cargo test command."""
    all_pkgs = set(workspace_targets.keys())
    if parsed['workspace']:
        if parsed['packages']:
            raise ContractViolation(f'{label}: do not mix `--workspace` and `-p`')
        excludes = parsed['excludes']
        if len(excludes) != len(set(excludes)):
            raise ContractViolation(f'{label}: duplicate `--exclude` entries: {excludes!r}')
        unknown = set(excludes) - all_pkgs
        if unknown:
            raise ContractViolation(f'{label}: `--exclude` names unknown workspace package(s): {sorted(unknown)}')
        pkgs = sorted(all_pkgs - set(excludes))
    else:
        pkgs = list(parsed['packages'])
        if not pkgs:
            raise ContractViolation(f'{label}: non-workspace cargo test must specify `-p <pkg>`')
        if len(pkgs) != len(set(pkgs)):
            raise ContractViolation(f'{label}: duplicate `-p` entries: {pkgs!r}')
        unknown = set(pkgs) - all_pkgs
        if unknown:
            raise ContractViolation(f'{label}: `-p` names unknown workspace package(s): {sorted(unknown)}')

    has_selector = any([
        parsed['lib'],
        parsed['doc'],
        parsed['bins'],
        parsed['tests'],
        parsed['examples'],
        parsed['all_targets'],
        parsed['bin_names'],
        parsed['test_names'],
        parsed['example_names'],
    ])
    if parsed['doc'] and _non_doc_target_selectors(parsed):
        raise ContractViolation(f'{label}: cannot mix `--doc` with other target selectors')

    selected: list[tuple[str, str]] = []
    for pkg in pkgs:
        avail = workspace_targets[pkg]
        if not has_selector:
            for t in sorted(avail):
                selected.append((pkg, t))
            continue
        chosen: set[str] = set()
        if parsed['lib'] and 'lib' in avail:
            chosen.add('lib')
        if parsed['doc'] and 'doc' in avail:
            chosen.add('doc')
        if parsed['bins']:
            chosen.update(t for t in avail if t.startswith('bin:'))
        if parsed['tests']:
            # Cargo `--tests` runs lib, bins, and integration tests, NOT examples and NOT doc-tests.
            chosen.update(t for t in avail if t != 'doc' and not t.startswith('example:'))
        if parsed['examples']:
            chosen.update(t for t in avail if t.startswith('example:'))
        if parsed['all_targets']:
            # Cargo `--all-targets` runs lib, bins, integration tests, examples, benches, NOT doc-tests.
            chosen.update(t for t in avail if t != 'doc')
        for b in parsed['bin_names']:
            key = f'bin:{b}'
            if key in avail:
                chosen.add(key)
            elif not parsed['workspace']:
                raise ContractViolation(f'{label}: unknown bin target {key!r} in {pkg!r}')
        for tname in parsed['test_names']:
            key = f'test:{tname}'
            if key in avail:
                chosen.add(key)
            elif not parsed['workspace']:
                raise ContractViolation(f'{label}: unknown test target {key!r} in {pkg!r}')
        for ename in parsed['example_names']:
            key = f'example:{ename}'
            if key in avail:
                chosen.add(key)
            elif not parsed['workspace']:
                raise ContractViolation(f'{label}: unknown example target {key!r} in {pkg!r}')
        for t in sorted(chosen):
            selected.append((pkg, t))

    # `--workspace --test NAME` runs that integration test in every package that has it, and fails
    # only when none do. A `-p` command already failed above when its package lacks the target.
    if parsed['workspace']:
        for b in parsed['bin_names']:
            if not any(t == f'bin:{b}' for _, t in selected):
                raise ContractViolation(f'{label}: unknown bin target {b!r}')
        for tname in parsed['test_names']:
            if not any(t == f'test:{tname}' for _, t in selected):
                raise ContractViolation(f'{label}: unknown test target {tname!r}')
        for ename in parsed['example_names']:
            if not any(t == f'example:{ename}' for _, t in selected):
                raise ContractViolation(f'{label}: unknown example target {ename!r}')

    return pkgs, selected


def check_package_and_test_target_partition(workflow: dict[str, Any], root: Path = ROOT) -> None:
    """Verify the app shards' `--exclude` set equals the other shards' `-p` set, and every target runs once.

    A package in the app set is split across `product-app-listed`, the complement and `--doc`, so a package
    may appear in more than one command. Each test target still runs exactly once.
    """
    workspace_targets = discover_workspace_targets(root)
    if ('hoh-client', 'test:ui_glyph_inventory') not in {
        (p, t) for p, ts in workspace_targets.items() for t in ts
    }:
        raise ContractViolation('Expected workspace test target hoh-client/test:ui_glyph_inventory not discovered')

    jobs = workflow['jobs']
    shards = _product_shards(jobs)

    app_exclude_sets: list[tuple[str, ...]] = []
    other_shard_pkgs: list[str] = []
    target_counts: Counter[tuple[str, str]] = Counter()
    saw_listed = False
    saw_rest = False
    saw_doc = False

    for shard in shards:
        for idx, step in enumerate(jobs[shard].get('steps') or []):
            run_script = step.get('run')
            if not isinstance(run_script, str):
                continue
            label = f'{shard}.steps[{idx}]'
            for line in _logical_shell_lines(run_script):
                if not re.match(r'^cargo\s+test\b', line):
                    continue
                parsed = _parse_cargo_test_line(line, label, root)
                if parsed['ignored']:
                    continue
                _pkgs, targets = _targets_run_by_command(parsed, workspace_targets, label)
                if parsed['workspace']:
                    if shard not in ('product-app', 'product-app-listed'):
                        raise ContractViolation(
                            f'{label}: `--workspace` command must be in `product-app` or `product-app-listed`'
                        )
                    app_exclude_sets.append(tuple(parsed['excludes']))
                    if parsed['doc']:
                        if shard != 'product-app' or _non_doc_target_selectors(parsed):
                            raise ContractViolation(f'{label}: `--doc` runs only as its own command in `product-app`')
                        if saw_doc:
                            raise ContractViolation('multiple `cargo test --doc` commands found')
                        saw_doc = True
                    elif shard == 'product-app-listed':
                        if not line.endswith(_CI_APP_LISTED_ARGS):
                            raise ContractViolation(f'{label}: product-app-listed must read {_CI_APP_LISTED_ARGS}')
                        if saw_listed:
                            raise ContractViolation('multiple listed `cargo test --workspace` commands found')
                        saw_listed = True
                    elif shard == 'product-app':
                        if not line.endswith(_CI_APP_REST_ARGS):
                            raise ContractViolation(f'{label}: product-app complement must read {_CI_APP_REST_ARGS}')
                        if saw_rest:
                            raise ContractViolation('multiple complement `cargo test --workspace` commands found')
                        saw_rest = True
                    else:
                        raise ContractViolation(f'{label}: unexpected workspace test in {shard}')
                else:
                    other_shard_pkgs.extend(_pkgs)
                target_counts.update(targets)

    if not saw_listed or not saw_rest or not saw_doc:
        raise ContractViolation(
            '`product-app-listed` must run the written list, and `product-app` must run the computed '
            f'complement and `--doc` (listed={saw_listed}, rest={saw_rest}, doc={saw_doc})'
        )
    if len(set(app_exclude_sets)) != 1:
        raise ContractViolation(f'app shards disagree on `--exclude`: {app_exclude_sets!r}')
    app_excludes = list(app_exclude_sets[0])

    if len(other_shard_pkgs) != len(set(other_shard_pkgs)):
        dups = sorted(p for p, c in Counter(other_shard_pkgs).items() if c > 1)
        raise ContractViolation(f'Workspace package(s) assigned to multiple `-p` shards: {dups}')

    if set(app_excludes) != set(other_shard_pkgs):
        raise ContractViolation(
            f'`product-app` --exclude set {sorted(app_excludes)} != '
            f'other shards -p set {sorted(set(other_shard_pkgs))}'
        )

    for pkg, targets in sorted(workspace_targets.items()):
        for target in sorted(targets):
            count = target_counts[(pkg, target)]
            if count != 1:
                raise ContractViolation(
                    f'Workspace test target ({pkg!r}, {target!r}) runs {count} times (expected 1)'
                )


def check_timeouts_and_rerun_doc_comment(workflow: dict[str, Any], raw_text: str) -> None:
    """Verify bounded timeouts on shards/steps and the dependent-rerun docs citation."""
    if RERUN_DOCS_URL not in raw_text:
        raise ContractViolation(f'Workflow comment must cite GitHub dependent-rerun docs: {RERUN_DOCS_URL}')

    jobs = workflow['jobs']
    product_timeout = jobs['product'].get('timeout-minutes')
    if not isinstance(product_timeout, int) or not (1 <= product_timeout <= 15):
        raise ContractViolation(f'`product` aggregator timeout-minutes must be 1..15, got {product_timeout!r}')

    # FLAKE-41, FLAKE-90: the job limit is a guard against a hung job, not an acceptance limit, so it keeps headroom
    # over the longest passing job and stays bounded. Passing bundle jobs took 13-24 min (146 jobs of 38 main runs,
    # 2026-12-10..12, cancelled at 20), then 20-30 min (48 jobs of the last 12 main runs to 2026-12-17, cancelled at
    # 30): at least 1.5x and at most 3x the longest passing job.
    bundle_timeout = jobs['bundle'].get('timeout-minutes')
    if type(bundle_timeout) is not int or not (45 <= bundle_timeout <= 90):
        raise ContractViolation(f'`bundle` job timeout-minutes must be 45..90 (FLAKE-90), got {bundle_timeout!r}')

    # FLAKE-111: the same rule for the hoh-client test step. Passing steps took 31.8-44.9 min in the last seven runs
    # (2026-12-23), and one was cancelled at 45 with every finished test green.
    client_steps = [step for step in jobs['product-client'].get('steps') or []
                    if re.match(r'^cargo\s+test\b', str(step.get('run') or ''))]
    client_timeouts = [step.get('timeout-minutes') for step in client_steps]
    if len(client_timeouts) != 1 or type(client_timeouts[0]) is not int or not (70 <= client_timeouts[0] <= 135):
        raise ContractViolation(
            f'`product-client` test step timeout-minutes must be 70..135 (FLAKE-111), got {client_timeouts!r}')

    app_timeout = jobs['product-app'].get('timeout-minutes')
    if not isinstance(app_timeout, int) or app_timeout < 100:
        raise ContractViolation(
            f'`product-app` job timeout-minutes must stay >= 100 (old single-job limit), got {app_timeout!r}'
        )

    # CI-APP-SHARD: both app jobs keep the 100 min job and 80 min workspace-test step as hang guards.
    # The old `>= 100` check stays; this one also refuses raising either limit.
    for shard in ('product-app', 'product-app-listed'):
        if shard not in jobs:
            raise ContractViolation(f'`{shard}` shard is missing')
        exact = jobs[shard].get('timeout-minutes')
        if exact != 100:
            raise ContractViolation(
                f'`{shard}` job timeout-minutes must stay 100 (hang guard; do not raise it), got {exact!r}'
            )
        ws_steps = []
        for idx, step in enumerate(jobs[shard].get('steps') or []):
            run_script = step.get('run')
            if not isinstance(run_script, str):
                continue
            if any(
                re.match(r'^cargo\s+test\b', line) and '--workspace' in line
                for line in _logical_shell_lines(run_script)
            ):
                ws_steps.append((idx, step))
        if len(ws_steps) != 1:
            raise ContractViolation(f'`{shard}` must have exactly one workspace test step, found {len(ws_steps)}')
        sto = ws_steps[0][1].get('timeout-minutes')
        if sto != 80:
            raise ContractViolation(
                f'`{shard}` workspace test step timeout-minutes must stay 80 '
                f'(hang guard; do not raise it), got {sto!r}'
            )

    # CI-CORE-SHARD: both split jobs keep the old product-core-agents timeouts (55 min job, 40 min test step,
    # and 10 min fault-matrix selftest on product-core).
    for shard in ('product-core', 'product-agents'):
        if shard not in jobs:
            raise ContractViolation(f'`{shard}` shard is missing')
        exact = jobs[shard].get('timeout-minutes')
        if type(exact) is not int or exact != 55:
            raise ContractViolation(
                f'`{shard}` job timeout-minutes must stay 55 (hang guard; do not change it), got {exact!r}'
            )
        test_steps = [
            step for step in (jobs[shard].get('steps') or [])
            if isinstance(step.get('run'), str)
            and any(
                re.match(r'^cargo\s+test\b', line) and '--ignored' not in line
                for line in _logical_shell_lines(step['run'])
            )
        ]
        if len(test_steps) != 1:
            raise ContractViolation(f'`{shard}` must have exactly one test step, found {len(test_steps)}')
        sto = test_steps[0].get('timeout-minutes')
        if type(sto) is not int or sto != 40:
            raise ContractViolation(
                f'`{shard}` test step timeout-minutes must stay 40 (hang guard; do not change it), got {sto!r}'
            )
    selftest_steps = [
        step for step in (jobs['product-core'].get('steps') or [])
        if isinstance(step.get('run'), str)
        and any(
            re.match(r'^cargo\s+test\b', line) and '--ignored' in line
            for line in _logical_shell_lines(step['run'])
        )
    ]
    if (
        len(selftest_steps) != 1
        or type(selftest_steps[0].get('timeout-minutes')) is not int
        or selftest_steps[0].get('timeout-minutes') != 10
    ):
        raise ContractViolation('`product-core` fault-matrix selftest step timeout-minutes must stay 10')

    for shard in _product_shards(jobs):
        job = jobs[shard]
        jto = job.get('timeout-minutes')
        if not isinstance(jto, int) or jto <= 0:
            raise ContractViolation(f'Shard {shard!r} must have positive integer timeout-minutes, got {jto!r}')
        for idx, step in enumerate(job.get('steps') or []):
            run_script = step.get('run')
            if not isinstance(run_script, str):
                continue
            is_essential = any(
                line == 'bash scripts/product/static.sh'
                or line == 'cargo deny --locked check'
                or re.match(r'^cargo\s+test\b', line)
                for line in _logical_shell_lines(run_script)
            )
            if is_essential:
                sto = step.get('timeout-minutes')
                if not isinstance(sto, int) or sto <= 0 or sto > jto:
                    raise ContractViolation(
                        f'{shard}.steps[{idx}] essential step timeout-minutes ({sto!r}) '
                        f'must be in 1..{jto}'
                    )


# S2BCI-R-101: only the reviewed product-app sshd preparation (copied verbatim onto product-app-listed) has a here-document.
# Pin the parsed script too, so a different script cannot hide a required command
# even in mutant tests that run without the whole-workflow digest check.
SSH_SETUP_SHA256 = '590f0d6057181422807b4c9134446c1ec9216a1b7aa6787b59d3c7d84c013492'

# CISPLIT-502: GitHub runs a step with its `shell:` (or a `defaults.run.shell`), which can turn a check into a
# syntax-only run; CISPLIT-501: a required command inside a here-document or a function that is never called still
# reads as a top-level line. The contract refuses these forms instead of modelling shell semantics.
_SHARD_SCRIPT_FORBIDDEN = (
    (re.compile(r'<<'), 'here-document'),
    (re.compile(r'(^|[\s;&|])[A-Za-z_][A-Za-z0-9_]*\s*\(\s*\)'), 'function definition'),
    (re.compile(r'(^|[\s;&|])function\s'), 'function definition'),
    (re.compile(r'(^|[\s;&|])(eval|source|exec)\s'), 'eval/source/exec'),
)


def check_no_custom_shell_and_plain_shard_scripts(workflow: dict[str, Any]) -> None:
    if 'defaults' in workflow:
        raise ContractViolation('Workflow-level `defaults` is not accepted (a default shell would change every step)')
    jobs = workflow.get('jobs') or {}
    for job_name, job in jobs.items():
        if not isinstance(job, dict):
            continue
        if 'defaults' in job:
            raise ContractViolation(f'{job_name}: job-level `defaults` is not accepted')
        for idx, step in enumerate(job.get('steps') or []):
            if not isinstance(step, dict):
                continue
            if 'shell' in step:
                raise ContractViolation(f'{job_name} step {idx}: a custom `shell:` is not accepted')
            run = step.get('run')
            if job_name.startswith('product-') and isinstance(run, str):
                for pat, what in _SHARD_SCRIPT_FORBIDDEN:
                    if pat.search(run):
                        if (what == 'here-document'
                                and job_name in ('product-app', 'product-app-listed')
                                and hashlib.sha256(run.encode()).hexdigest() == SSH_SETUP_SHA256):
                            continue
                        raise ContractViolation(f'{job_name} step {idx}: {what} is not accepted in a shard script')


# CI-APT-HANG: `apt-get update` hung on a mirror for the whole 100-minute product-app job (PR #182 push run). A package
# installation step fails on its own short timeout instead.
# LOW8-R-101: scripts/dev/extract-test-sshd.sh runs `apt-get download` against the same apt mirror.
APT_STEP_TIMEOUT_MAX = 15
_APT_STEP_PATTERN = re.compile(r'\bapt(-get)?\s|\bextract-test-sshd\.sh\b')


def check_package_install_steps_time_out_early(workflow: dict[str, Any]) -> None:
    for job_name, job in (workflow.get('jobs') or {}).items():
        if not isinstance(job, dict):
            continue
        for idx, step in enumerate(job.get('steps') or []):
            run = step.get('run') if isinstance(step, dict) else None
            if not isinstance(run, str) or not any(_APT_STEP_PATTERN.search(line) for line in _logical_shell_lines(run)):
                continue
            sto = step.get('timeout-minutes')
            if not isinstance(sto, int) or isinstance(sto, bool) or not 1 <= sto <= APT_STEP_TIMEOUT_MAX:
                raise ContractViolation(
                    f'{job_name}.steps[{idx}]: a package installation step needs its own timeout-minutes in '
                    f'1..{APT_STEP_TIMEOUT_MAX}, got {sto!r}'
                )


def check_bundle_job_installs_the_toolchain_first(workflow: dict[str, Any]) -> None:
    """FLAKE-131: the pinned toolchain is there before the first cargo or rustc call of the bundle job. Else the first test
    that calls one installs it, under that test's own time limit, and two at once meet in rustup's directory."""
    steps = workflow['jobs']['bundle'].get('steps') or []
    runs = [str(step.get('run') or '') for step in steps]
    installs = [i for i, run in enumerate(runs) if run.strip() == 'rustup toolchain install']
    users = [i for i, run in enumerate(runs) if re.search(r'scripts/(check|bootstrap)\.sh|\b(cargo|rustc)\b', run)]
    if len(installs) != 1 or set(steps[installs[0]]) != {'run'}:
        raise ContractViolation('`bundle` needs one unconditional `rustup toolchain install` step of its own (FLAKE-131)')
    if not users or installs[0] > users[0]:
        raise ContractViolation('`bundle` must install the toolchain before the first step that uses it (FLAKE-131)')


def check_multi_target_test_runs_do_not_fail_fast(workflow: dict[str, Any], root: Path = ROOT) -> None:
    """PREPRNFF-R-100: without `--no-fail-fast` cargo stops at the first failing test binary, so one failure hides the
    results of every later binary of the shard until the next CI run."""
    workspace_targets = discover_workspace_targets(root)
    jobs = workflow['jobs']
    for shard in _product_shards(jobs):
        for idx, step in enumerate(jobs[shard].get('steps') or []):
            run_script = step.get('run')
            if not isinstance(run_script, str):
                continue
            label = f'{shard}.steps[{idx}]'
            for line in _logical_shell_lines(run_script):
                if not re.match(r'^cargo\s+test\b', line):
                    continue
                parsed = _parse_cargo_test_line(line, label)
                if parsed['no_run']:
                    continue
                _pkgs, targets = _targets_run_by_command(parsed, workspace_targets, label)
                if len(targets) > 1 and not parsed['no_fail_fast']:
                    raise ContractViolation(
                        f'{label}: a cargo test over {len(targets)} test targets must pass `--no-fail-fast`: {line!r}'
                    )


def validate_workflow_text(raw_text: str, root: Path = ROOT) -> dict[str, Any]:
    """Run all structural & behavioral contract checks on a workflow YAML string."""
    doc = parse_yaml(raw_text)
    if not isinstance(doc, dict):
        raise ContractViolation('Workflow root must be a YAML mapping')
    check_permissions_and_no_api_verifier(doc, root=root)
    check_product_aggregator_structure(doc)
    check_product_aggregator_behavior(doc)
    check_shard_steps_unconditional_and_runnable(doc)
    check_package_and_test_target_partition(doc, root=root)
    check_timeouts_and_rerun_doc_comment(doc, raw_text)
    check_no_custom_shell_and_plain_shard_scripts(doc)
    check_package_install_steps_time_out_early(doc)
    check_bundle_job_installs_the_toolchain_first(doc)
    check_multi_target_test_runs_do_not_fail_fast(doc, root=root)
    return doc


# ---------------------------------------------------------------------------
# Unit tests: parser, live workflow contract, and one mutant per check
# ---------------------------------------------------------------------------

class YamlParserUnitTest(unittest.TestCase):
    def test_parses_mappings_sequences_flow_and_block_scalars(self):
        sample = """
name: demo
permissions:
  contents: read # inline comment
jobs:
  a:
    needs: [x, y]
    timeout-minutes: 10
    steps:
      - name: literal
        env:
          FOO: 'bar: baz'
          NUM: 42
        run: |
          # comment inside script stays
          echo "$FOO"
      - name: folded
        run: >
          cargo test
          --workspace
          --locked
"""
        doc = parse_yaml(sample)
        self.assertEqual(doc['name'], 'demo')
        self.assertEqual(doc['permissions'], {'contents': 'read'})
        self.assertEqual(doc['jobs']['a']['needs'], ['x', 'y'])
        self.assertEqual(doc['jobs']['a']['timeout-minutes'], 10)
        steps = doc['jobs']['a']['steps']
        self.assertEqual(steps[0]['env'], {'FOO': 'bar: baz', 'NUM': 42})
        self.assertEqual(steps[0]['run'], '# comment inside script stays\necho "$FOO"\n')
        self.assertEqual(steps[1]['run'], 'cargo test --workspace --locked\n')

    def test_rejects_duplicate_mapping_keys(self):
        with self.assertRaises(YamlParseError):
            parse_yaml('a: 1\na: 2\n')

    def test_refuses_every_double_quoted_escape_in_values(self):
        # CISPLIT-400 root-cause correction: no escape is accepted, even one YAML 1.2 defines; plain double-quoted
        # text without a backslash still parses.
        escaped = [
            'u_shard: "\\u0070roduct-extra"\n',
            'u_if: "i\\u0066"\n',
            'x_if: "\\x69\\x66"\n',
            'U_shard: "\\U00000070roduct-extra"\n',
            'simple: "\\n"\n',
            'nel: "\\N"\n',
            'quote: "\\""\n',
            'backslash: "\\\\"\n',
            'flow_list: ["\\u0070roduct-static", "ab"]\n',
            'flow_map: {k: "i\\u0066"}\n',
        ]
        for doc in escaped:
            with self.subTest(doc):
                with self.assertRaises(YamlParseError):
                    parse_yaml(doc)
        doc = parse_yaml('plain: "product-extra"\nplain_quote_key: {"if": false}\n')
        self.assertEqual(doc['plain'], 'product-extra')
        self.assertEqual(doc['plain_quote_key'], {'if': False})

    def test_rejects_unsupported_and_malformed_double_quoted_escapes(self):
        bad_docs = [
            'v: "\\q"\n',
            'v: "\\z"\n',
            'v: "\\\'"\n',
            'v: "\\1"\n',
            'v: "\\x4"\n',
            'v: "\\xZZ"\n',
            'v: "\\u007"\n',
            'v: "\\u00GG"\n',
            'v: "\\uD800"\n',
            'v: "\\uDFFF"\n',
            'v: "\\U0000007"\n',
            'v: "\\U00110000"\n',
            'v: "a" "b"\n',
            'v: "unclosed\n',
            "v: 'unclosed\n",
        ]
        for raw in bad_docs:
            with self.subTest(raw=raw):
                with self.assertRaises(YamlParseError):
                    parse_yaml(raw)

    def test_rejects_escaped_mapping_keys(self):
        bad_docs = [
            '"\\u0070roduct-extra": 1\n',
            '"i\\u0066": false\n',
            '"i\\x66": false\n',
            '"\\U00000069f": false\n',
            '"foo\\/bar": 1\n',
            '"foo\\ bar": 1\n',
            '"a\\nb": 1\n',
            "'a''b': 1\n",
            'step: {"i\\u0066": false}\n',
            'steps:\n  - "i\\u0066": false\n',
        ]
        for raw in bad_docs:
            with self.subTest(raw=raw):
                with self.assertRaises(YamlParseError):
                    parse_yaml(raw)

    def test_rejects_constructs_outside_yaml_subset(self):
        bad_docs = [
            # Anchors
            'a: &anc 1\n',
            'a: &anc\n  b: 1\n',
            '&anc a: 1\n',
            'items:\n  - &anc x\n',
            'items:\n  - &anc name: x\n',
            'items: [&anc x]\n',
            # Aliases
            'a: *anc\n',
            '*anc: 1\n',
            'items:\n  - *anc\n',
            'items: [*anc]\n',
            # Tags
            'a: !!str 1\n',
            'a: !custom foo\n',
            'a: !<tag:yaml.org,2002:str> foo\n',
            '!!str if: false\n',
            'items:\n  - !!map\n    a: 1\n',
            'items: [!!str a]\n',
            # Merge keys
            'a:\n  <<: *base\n',
            'a:\n  <<: {if: false}\n',
            'a: {<<: {if: false}, run: true}\n',
            # Multi-document & directives
            '---\na: 1\n',
            'a: 1\n---\nb: 2\n',
            'a: 1\n...\n',
            '%YAML 1.2\na: 1\n',
            '%TAG !e! tag:example.com,2000:\na: 1\n',
            # Complex keys
            '? a\n: 1\n',
            'steps:\n  - ? if\n    : false\n',
            'm: {? if: false}\n',
            'm: {[a, b]: 1}\n',
            'm: {{a: 1}: 2}\n',
            '[a, b]: 1\n',
            'steps: [if: false]\n',
            # Other fail-closed subset edges
            'a:\n\tb: 1\n',
            'items:\n  -\ta\n',
            'run: |2\n  echo hi\n',
            'needs: [\n  a\n]\n',
            'needs: [a] [b]\n',
            'needs: [a}\n',
            'needs: [a # ]\n',
            'needs: [product-static, foo{bar}]\n',
            '\ufeffa: 1\n',
        ]
        for raw in bad_docs:
            with self.subTest(raw=raw):
                with self.assertRaises(YamlParseError):
                    parse_yaml(raw)


class BundleCiWorkflowContractTest(unittest.TestCase):
    """Positive contract tests against the real .github/workflows/bundle-ci.yml."""

    @classmethod
    def setUpClass(cls):
        cls.raw_text = WORKFLOW.read_text(encoding='utf-8')
        cls.doc = parse_yaml(cls.raw_text)

    def test_s2bci_r101_the_full_validator_accepts_the_real_workflow(self):
        self.assertEqual(validate_workflow_text(self.raw_text), self.doc)

    def test_permissions_and_no_api_verifier(self):
        check_permissions_and_no_api_verifier(self.doc, root=ROOT)

    def test_product_aggregator_structure(self):
        check_product_aggregator_structure(self.doc)

    def test_product_aggregator_behavior(self):
        check_product_aggregator_behavior(self.doc)

    def test_shard_steps_unconditional_and_runnable(self):
        check_shard_steps_unconditional_and_runnable(self.doc)

    def test_package_and_test_target_partition(self):
        check_package_and_test_target_partition(self.doc, root=ROOT)

    def test_timeouts_and_rerun_doc_comment(self):
        check_timeouts_and_rerun_doc_comment(self.doc, self.raw_text)

    def test_ci_apt_hang_the_package_installation_step_has_a_short_timeout(self):
        check_package_install_steps_time_out_early(self.doc)

    def test_preprnff_r_100_every_multi_target_test_run_passes_no_fail_fast(self):
        check_multi_target_test_runs_do_not_fail_fast(self.doc, root=ROOT)
        # The multi-target runs carry the flag; the single-target fault-matrix runs stay as they are.
        # product-app has two (complement + doctests). db_faults --ignored does not.
        flagged = sorted(
            (shard, idx)
            for shard in _product_shards(self.doc['jobs'])
            for idx, step in enumerate(self.doc['jobs'][shard].get('steps') or [])
            if isinstance(step.get('run'), str)
            for line in _logical_shell_lines(step['run'])
            if re.match(r'^cargo\s+test\b', line) and _parse_cargo_test_line(line, shard)['no_fail_fast']
        )
        self.assertEqual(
            [shard for shard, _ in flagged],
            ['product-agents', 'product-app', 'product-app', 'product-app-listed', 'product-client', 'product-core'],
        )


class CargoTestLineParserTest(unittest.TestCase):
    def test_preprnff_r_100_the_parser_accepts_no_fail_fast_as_a_cargo_option_only(self):
        parsed = _parse_cargo_test_line('cargo test -p hoh-client --locked --no-fail-fast', 'probe')
        self.assertTrue(parsed['no_fail_fast'])
        self.assertFalse(_parse_cargo_test_line('cargo test -p hoh-client --locked', 'probe')['no_fail_fast'])
        # After `--` it is a test harness flag, which libtest does not have.
        with self.assertRaises(ContractViolation):
            _parse_cargo_test_line('cargo test -p hoh-client --locked -- --no-fail-fast', 'probe')

    def test_ci_app_shard_parser_accepts_example_selectors(self):
        parsed = _parse_cargo_test_line(
            'cargo test --workspace --exclude hoh-core --locked --lib --bins --example m4_measure --test host',
            'probe',
        )
        self.assertEqual(parsed['example_names'], ['m4_measure'])
        self.assertTrue(parsed['lib'] and parsed['bins'])
        self.assertEqual(parsed['test_names'], ['host'])
        parsed_examples = _parse_cargo_test_line('cargo test -p hoh-app --locked --examples', 'probe')
        self.assertTrue(parsed_examples['examples'])

    def test_ci_app_shard_parser_rejects_an_unpinned_substitution(self):
        with self.assertRaises(ContractViolation):
            _parse_cargo_test_line('cargo test --workspace --locked $(echo selectors)', 'probe')


class BundleCiWorkflowMutantTest(unittest.TestCase):
    """Negative tests: one mutant per contract check must turn RED."""

    @classmethod
    def setUpClass(cls):
        cls.raw_text = WORKFLOW.read_text(encoding='utf-8')
        cls.base_doc = parse_yaml(cls.raw_text)

    def _clone(self) -> dict[str, Any]:
        return copy.deepcopy(self.base_doc)

    def test_mutant_01_product_missing_shard_in_needs(self):
        doc = self._clone()
        doc['jobs']['product']['needs'] = [s for s in doc['jobs']['product']['needs'] if s != 'product-client']
        with self.assertRaises(ContractViolation):
            check_product_aggregator_structure(doc)

    def test_mutant_02_new_shard_not_in_product_needs(self):
        doc = self._clone()
        doc['jobs']['product-extra'] = {'runs-on': 'ubuntu-24.04', 'timeout-minutes': 10, 'steps': [{'run': 'true'}]}
        with self.assertRaises(ContractViolation):
            check_product_aggregator_structure(doc)

    def test_mutant_03_product_missing_or_weakened_if_always(self):
        for bad_if in (None, 'success()', '${{ !cancelled() }}', 'failure()'):
            with self.subTest(bad_if=bad_if):
                doc = self._clone()
                if bad_if is None:
                    doc['jobs']['product'].pop('if', None)
                else:
                    doc['jobs']['product']['if'] = bad_if
                with self.assertRaises(ContractViolation):
                    check_product_aggregator_structure(doc)

    def test_mutant_04_product_check_omits_one_shard_in_env(self):
        doc = self._clone()
        env = doc['jobs']['product']['steps'][0]['env']
        key = next(k for k, v in env.items() if 'product-static' in v)
        del env[key]
        with self.assertRaises(ContractViolation):
            check_product_aggregator_structure(doc)

    def test_mutant_05_product_script_allows_cancelled_or_skipped(self):
        doc = self._clone()
        # Mutate script to fail only on `failure`, which wrongly lets `cancelled` and `skipped` pass.
        doc['jobs']['product']['steps'][0]['run'] = (
            doc['jobs']['product']['steps'][0]['run'].replace('!= "success"', '== "failure"')
        )
        with self.assertRaises(ContractViolation):
            check_product_aggregator_behavior(doc)

        # Mutate script to comment out one shard's check while leaving its env var intact.
        doc2 = self._clone()
        doc2['jobs']['product']['steps'][0]['run'] = (
            doc2['jobs']['product']['steps'][0]['run'].replace(
                'check "product-client"', '# check "product-client"'
            )
        )
        with self.assertRaises(ContractViolation):
            check_product_aggregator_behavior(doc2)

    def test_mutant_06_product_elevated_permissions_or_api_call(self):
        doc = self._clone()
        doc['jobs']['product']['permissions'] = {'contents': 'read', 'actions': 'read'}
        with self.assertRaises(ContractViolation):
            check_permissions_and_no_api_verifier(doc, root=ROOT)

    def test_mutant_07_shard_has_job_level_if_or_needs(self):
        doc1 = self._clone()
        doc1['jobs']['product-static']['if'] = 'false'
        with self.assertRaises(ContractViolation):
            check_shard_steps_unconditional_and_runnable(doc1)

        doc2 = self._clone()
        doc2['jobs']['product-client']['needs'] = ['product-static']
        with self.assertRaises(ContractViolation):
            check_product_aggregator_structure(doc2)

    def test_s2bci_r100_locked_fetch_precedes_the_first_test_of_each_dependent_shard(self):
        for shard in ('product-app', 'product-app-listed', 'product-client'):
            for change, reason in (
                ('missing', 'cargo fetch --locked'), ('late', 'cargo fetch --locked'),
                ('unlocked', 'cargo fetch --locked'), ('suppressed', 'cargo fetch --locked'),
                ('if', 'step must not have `if:`'), ('continue-on-error', 'step must not have `continue-on-error`'),
            ):
                with self.subTest(shard=shard, change=change):
                    self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
                    doc = self._clone()
                    steps = doc['jobs'][shard]['steps']
                    fetch, = [s for s in steps if s.get('run', '').strip() == 'cargo fetch --locked']
                    if change == 'missing':
                        steps.remove(fetch)
                    elif change == 'late':
                        steps.remove(fetch)
                        steps.append(fetch)
                    elif change == 'unlocked':
                        fetch['run'] = 'cargo fetch'
                    elif change == 'suppressed':
                        fetch['run'] += ' || true'
                    else:
                        fetch[change] = change == 'continue-on-error'
                    with self.assertRaisesRegex(ContractViolation, shard + '.*' + reason):
                        check_shard_steps_unconditional_and_runnable(doc)

    def test_s2bci_r101_an_edit_to_the_ssh_here_document_is_not_exempt(self):
        for shard in ('product-app', 'product-app-listed'):
            with self.subTest(shard=shard):
                self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
                doc = self._clone()
                setup, = [s for s in doc['jobs'][shard]['steps'] if '<<' in s.get('run', '')]
                setup['run'] += '\n:'
                with self.assertRaisesRegex(ContractViolation, shard + ' .*here-document'):
                    check_no_custom_shell_and_plain_shard_scripts(doc)

    def test_mutant_08_cisplit102_static_step_has_if_false(self):
        doc = self._clone()
        for step in doc['jobs']['product-static']['steps']:
            if step.get('run') == 'bash scripts/product/static.sh':
                step['if'] = 'false'
        with self.assertRaises(ContractViolation):
            check_shard_steps_unconditional_and_runnable(doc)

    def test_mutant_09_cisplit102_cargo_deny_has_continue_on_error(self):
        doc = self._clone()
        for step in doc['jobs']['product-static']['steps']:
            if step.get('run') == 'cargo deny --locked check':
                step['continue-on-error'] = True
        with self.assertRaises(ContractViolation):
            check_shard_steps_unconditional_and_runnable(doc)

    def test_mutant_10_cisplit102_cargo_test_no_run_build_only(self):
        doc = self._clone()
        for step in doc['jobs']['product-client']['steps']:
            if 'cargo test' in str(step.get('run', '')):
                step['run'] = 'cargo test -p hoh-client --locked --no-run'
        with self.assertRaises(ContractViolation):
            check_shard_steps_unconditional_and_runnable(doc)

    def test_mutant_11_cisplit102_skip_inventory_or_lib_only(self):
        doc1 = self._clone()
        for step in doc1['jobs']['product-client']['steps']:
            if 'cargo test' in str(step.get('run', '')):
                step['run'] = 'cargo test -p hoh-client --locked -- --skip ui_glyph_inventory'
        with self.assertRaises(ContractViolation):
            check_shard_steps_unconditional_and_runnable(doc1)

        doc2 = self._clone()
        for step in doc2['jobs']['product-client']['steps']:
            if 'cargo test' in str(step.get('run', '')):
                step['run'] = 'cargo test -p hoh-client --lib --locked'
        with self.assertRaises(ContractViolation):
            check_package_and_test_target_partition(doc2, root=ROOT)

    def test_mutant_12_cisplit102_fault_matrix_error_suppressed(self):
        doc = self._clone()
        for step in doc['jobs']['product-app']['steps']:
            if 'db_faults' in str(step.get('run', '')):
                step['run'] = step['run'].replace('--ignored', '--ignored || true')
        with self.assertRaises(ContractViolation):
            check_shard_steps_unconditional_and_runnable(doc)

        # Conditional shell wrapper around an essential test step must also fail.
        doc2 = self._clone()
        for step in doc2['jobs']['product-client']['steps']:
            if 'cargo test -p hoh-client' in str(step.get('run', '')):
                step['run'] = 'if [ -n "${RUN_CLIENT:-}" ]; then\n  cargo test -p hoh-client --locked\nfi\n'
        with self.assertRaises(ContractViolation):
            check_shard_steps_unconditional_and_runnable(doc2)

        # Dropping a product-app prerequisite (e.g. M4 measurement facility) must fail.
        doc3 = self._clone()
        doc3['jobs']['product-app']['steps'] = [
            s for s in doc3['jobs']['product-app']['steps']
            if 'test-infra.sh --m4-only' not in str(s.get('run', ''))
        ]
        with self.assertRaises(ContractViolation):
            check_shard_steps_unconditional_and_runnable(doc3)

    def test_mutant_13_partition_duplicate_package_missing_exclude(self):
        doc = self._clone()
        for step in doc['jobs']['product-app']['steps']:
            if 'cargo test --workspace' in str(step.get('run', '')):
                step['run'] = step['run'].replace('--exclude hoh-client', '')
        with self.assertRaises(ContractViolation):
            check_package_and_test_target_partition(doc, root=ROOT)

    def test_mutant_14_partition_missing_package_in_shard(self):
        self.assertIn('product-agents', self.base_doc['jobs'], 'product-agents shard is missing')
        doc = self._clone()
        for step in doc['jobs']['product-agents']['steps']:
            if '-p hoh-terminal-width' in str(step.get('run', '')):
                step['run'] = step['run'].replace('-p hoh-terminal-width', '')
        with self.assertRaises(ContractViolation):
            check_package_and_test_target_partition(doc, root=ROOT)

    def test_mutant_15_partition_single_test_target_drops_others(self):
        doc = self._clone()
        for step in doc['jobs']['product-client']['steps']:
            if 'cargo test -p hoh-client' in str(step.get('run', '')):
                step['run'] = 'cargo test -p hoh-client --test ui_glyph_inventory --locked'
        with self.assertRaises(ContractViolation):
            check_package_and_test_target_partition(doc, root=ROOT)

    def test_mutant_16_timeout_exceeds_job_and_missing_docs_citation(self):
        doc = self._clone()
        for step in doc['jobs']['product-static']['steps']:
            if step.get('run') == 'bash scripts/product/static.sh':
                step['timeout-minutes'] = doc['jobs']['product-static']['timeout-minutes'] + 10
        with self.assertRaises(ContractViolation):
            check_timeouts_and_rerun_doc_comment(doc, self.raw_text)

        text_without_url = self.raw_text.replace(RERUN_DOCS_URL, 'https://example.invalid/removed')
        with self.assertRaises(ContractViolation):
            check_timeouts_and_rerun_doc_comment(self._clone(), text_without_url)

    def test_mutant_flake90_bundle_job_timeout_outside_45_to_90(self):
        # FLAKE-90 replaces FLAKE-41's 30..45 (lead ruling DC-FLAKE90): 30, the old value, is now refused.
        for timeout in (None, 20, 29, 30, 44, 91, '60', True, 60.0, 45.5):
            doc = self._clone()
            if timeout is None:
                doc['jobs']['bundle'].pop('timeout-minutes', None)
            else:
                doc['jobs']['bundle']['timeout-minutes'] = timeout
            with self.subTest(timeout=timeout), self.assertRaises(ContractViolation):
                check_timeouts_and_rerun_doc_comment(doc, self.raw_text)
        for timeout in (45, 60, 90):  # FLAKE41-R-101: the bounds themselves are accepted
            doc = self._clone()
            doc['jobs']['bundle']['timeout-minutes'] = timeout
            with self.subTest(timeout=timeout):
                check_timeouts_and_rerun_doc_comment(doc, self.raw_text)

    def test_flake131_the_bundle_job_installs_the_toolchain_first(self):
        check_bundle_job_installs_the_toolchain_first(self._clone())

        def without(_steps, _step):
            pass

        def last(steps, step):
            steps.append(step)

        def optional(steps, step):
            steps.insert(0, dict(step, **{'continue-on-error': True}))

        def conditional(steps, step):
            steps.insert(0, dict(step, **{'if': 'false'}))

        def hidden(steps, step):
            steps.insert(0, dict(run=step['run'] + ' || true'))
        for change in (without, last, optional, conditional, hidden):
            doc = self._clone()
            steps = doc['jobs']['bundle']['steps']
            step = next(s for s in steps if s.get('run') == 'rustup toolchain install')
            steps.remove(step)
            change(steps, step)
            with self.subTest(change=change.__name__), self.assertRaises(ContractViolation):
                check_bundle_job_installs_the_toolchain_first(doc)

    def test_mutant_flake111_client_test_step_timeout_outside_70_to_135(self):
        def with_timeout(timeout):
            doc = self._clone()
            job = doc['jobs']['product-client']
            job['timeout-minutes'] = 150
            step = next(s for s in job['steps'] if str(s.get('run') or '').startswith('cargo test'))
            step.pop('timeout-minutes', None)
            if timeout is not None:
                step['timeout-minutes'] = timeout
            return doc
        for timeout in (None, 45, 69, 136, '90', True, 90.0):  # 45, the old value, is refused
            with self.subTest(timeout=timeout), self.assertRaises(ContractViolation):
                check_timeouts_and_rerun_doc_comment(with_timeout(timeout), self.raw_text)
        for timeout in (70, 90, 135):
            with self.subTest(timeout=timeout):
                check_timeouts_and_rerun_doc_comment(with_timeout(timeout), self.raw_text)

    def test_mutant_ci_apt_hang_installation_step_without_or_with_a_long_timeout(self):
        doc = self._clone()
        doc['jobs']['bundle']['steps'].append({'run': 'sudo apt update -q'})
        with self.assertRaises(ContractViolation):
            check_package_install_steps_time_out_early(doc)
        for shard in ('product-app', 'product-app-listed'):
            self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
            for timeout in (None, 0, 16, 100, True, '10'):
                with self.subTest(shard=shard, timeout=timeout):
                    doc = self._clone()
                    steps = [s for s in doc['jobs'][shard]['steps'] if 'apt-get install' in str(s.get('run', ''))]
                    self.assertEqual(len(steps), 1)
                    if timeout is None:
                        steps[0].pop('timeout-minutes', None)
                    else:
                        steps[0]['timeout-minutes'] = timeout
                    with self.assertRaises(ContractViolation):
                        check_package_install_steps_time_out_early(doc)

    def test_mutant_low8_r_101_sshd_download_step_without_or_with_a_long_timeout(self):
        for shard in ('product-app', 'product-app-listed'):
            self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
            for timeout in (None, 0, 16, 100, True, '10'):
                with self.subTest(shard=shard, timeout=timeout):
                    doc = self._clone()
                    matches = [
                        (idx, s)
                        for idx, s in enumerate(doc['jobs'][shard]['steps'])
                        if 'extract-test-sshd.sh' in str(s.get('run', ''))
                    ]
                    self.assertEqual(len(matches), 1)
                    idx, step = matches[0]
                    if timeout is None:
                        step.pop('timeout-minutes', None)
                    else:
                        step['timeout-minutes'] = timeout
                    with self.assertRaises(ContractViolation) as cm:
                        check_package_install_steps_time_out_early(doc)
                    self.assertIn(f'{shard}.steps[{idx}]', str(cm.exception))

    def test_mutant_low8_r_102_multi_target_ignored_run_without_no_fail_fast(self):
        # LOW8-R-102: `--ignored` is not an exemption from `--no-fail-fast`; len(targets) > 1 decides for ignored and
        # non-ignored runs alike, while `--no-run` (build only) stays skipped.
        doc = self._clone()
        steps = doc['jobs']['product-client']['steps']
        idx = len(steps)
        steps.append({'run': 'cargo test -p hoh-client --locked -- --ignored'})
        with self.assertRaises(ContractViolation) as cm:
            check_multi_target_test_runs_do_not_fail_fast(doc, root=ROOT)
        self.assertIn(f'product-client.steps[{idx}]', str(cm.exception))

        doc_with_nff = self._clone()
        doc_with_nff['jobs']['product-client']['steps'].append(
            {'run': 'cargo test -p hoh-client --locked --no-fail-fast -- --ignored'}
        )
        check_multi_target_test_runs_do_not_fail_fast(doc_with_nff, root=ROOT)

        doc_no_run = self._clone()
        doc_no_run['jobs']['product-client']['steps'].append({'run': 'cargo test -p hoh-client --locked --no-run'})
        check_multi_target_test_runs_do_not_fail_fast(doc_no_run, root=ROOT)

    def test_mutant_preprnff_r_100_a_multi_target_run_that_stops_at_the_first_failing_binary(self):
        # product-app's complement and its doctests are two cargo lines; the fault-matrix step is not one of them.
        expected = {
            'product-agents': 1,
            'product-app': 2,
            'product-app-listed': 1,
            'product-client': 1,
            'product-core': 1,
        }
        for shard, want in expected.items():
            with self.subTest(shard=shard):
                self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
                doc = self._clone()
                n = 0
                for step in doc['jobs'][shard]['steps']:
                    run = step.get('run')
                    if not isinstance(run, str) or 'cargo test' not in run or '--ignored' in run:
                        continue
                    n += sum(1 for line in _logical_shell_lines(run) if re.match(r'^cargo\s+test\b', line))
                    step['run'] = run.replace(' --no-fail-fast', '')
                self.assertEqual(n, want, shard)
                with self.assertRaises(ContractViolation):
                    check_multi_target_test_runs_do_not_fail_fast(doc, root=ROOT)

    def test_mutant_17_cisplit200_escaped_shard_key_missing_from_needs(self):
        # Reviewer string 1: "\u0070roduct-extra" decodes to `product-extra` in GitHub/YAML 1.2;
        # on 85f9ae09 the parser dropped the backslash and let this unrequired shard pass.
        for escaped_key in (
            '"\\u0070roduct-extra"',
            '"\\x70roduct-extra"',
            '"\\U00000070roduct-extra"',
        ):
            with self.subTest(escaped_key=escaped_key):
                mutated = self.raw_text.replace(
                    '  product:\n',
                    f'  {escaped_key}:\n'
                    '    runs-on: ubuntu-24.04\n'
                    '    timeout-minutes: 10\n'
                    '    steps:\n'
                    '      - run: exit 1\n'
                    '  product:\n',
                    1,
                )
                with self.assertRaises(YamlParseError):
                    validate_workflow_text(mutated, root=ROOT)

        # Plain quoted key without escaping still decodes to `product-extra` and fails the contract.
        mutated_plain_quoted = self.raw_text.replace(
            '  product:\n',
            '  "product-extra":\n'
            '    runs-on: ubuntu-24.04\n'
            '    timeout-minutes: 10\n'
            '    steps:\n'
            '      - run: exit 1\n'
            '  product:\n',
            1,
        )
        with self.assertRaisesRegex(ContractViolation, 'must equal all product-'):
            validate_workflow_text(mutated_plain_quoted, root=ROOT)

    def test_mutant_18_cisplit200_escaped_step_if_false(self):
        # Reviewer string 2: "i\u0066": false decodes to `if: false` in GitHub/YAML 1.2;
        # on 85f9ae09 the parser dropped the backslash and let the skipped static step pass.
        for escaped_key in ('"i\\u0066"', '"i\\x66"', '"\\U00000069f"'):
            with self.subTest(escaped_key=escaped_key):
                mutated = self.raw_text.replace(
                    '      - name: static check\n',
                    '      - name: static check\n'
                    f'        {escaped_key}: false\n',
                    1,
                )
                with self.assertRaises(YamlParseError):
                    validate_workflow_text(mutated, root=ROOT)

        # Plain quoted `"if": false` without escaping decodes to `if` and fails the contract.
        mutated_plain_quoted = self.raw_text.replace(
            '      - name: static check\n',
            '      - name: static check\n'
            '        "if": false\n',
            1,
        )
        with self.assertRaisesRegex(ContractViolation, 'step must not have `if:`'):
            validate_workflow_text(mutated_plain_quoted, root=ROOT)

    def test_mutant_19_cisplit200_escaped_value_and_unsupported_escape_in_workflow(self):
        # Shell error suppression disguised by an escape is refused before parsing (CISPLIT-400: no escape is
        # accepted); written plainly it still fails the contract.
        mutated_suppression = self.raw_text.replace(
            '        run: bash scripts/product/static.sh\n',
            '        run: "bash scripts/product/static.sh || \\u0074rue"\n',
            1,
        )
        with self.assertRaises(YamlParseError):
            validate_workflow_text(mutated_suppression, root=ROOT)
        mutated_plain = self.raw_text.replace(
            '        run: bash scripts/product/static.sh\n',
            '        run: "bash scripts/product/static.sh || true"\n',
            1,
        )
        with self.assertRaisesRegex(ContractViolation, 'Essential check .*static.sh.*exactly once'):
            validate_workflow_text(mutated_plain, root=ROOT)

        # Unsupported escape in a double-quoted value must fail closed with YamlParseError.
        mutated_bad_escape = self.raw_text.replace(
            '        run: bash scripts/product/static.sh\n',
            '        run: "bash scripts/product/static.sh\\q"\n',
            1,
        )
        with self.assertRaises(YamlParseError):
            validate_workflow_text(mutated_bad_escape, root=ROOT)

    def test_mutant_22_cisplit400_no_escape_can_reintroduce_a_refused_character(self):
        # CISPLIT-400 (round 4): a plain-ASCII double-quoted escape decodes to U+0085, U+2028, U+2029, a control or a
        # Unicode space that bash, GitHub and PyYAML read differently from this contract (for example a NEL after
        # `#` turns the following cargo command into a comment). Root-cause correction: the contract accepts no
        # escape at all in a double-quoted scalar, and every parsed string satisfies the plain-ASCII/LF invariant.
        anchor = 'run: cargo test -p hoh-client --locked --no-fail-fast\n'
        self.assertIn(anchor, self.raw_text)
        for esc in ('\\N', '\\L', '\\P', '\\v', '\\f', '\\r', '\\u00a0', '\\u3000', '\\x85', '\\t'):
            with self.subTest(esc):
                mutated = self.raw_text.replace(
                    anchor, 'run: "echo CI-SPLIT-skipped #' + esc + 'cargo test -p hoh-client --locked --no-fail-fast"\n', 1)
                with self.assertRaises(YamlParseError):
                    validate_workflow_text(mutated, root=ROOT)

    def test_mutant_23_final_round_heredoc_unused_function_whitespace_line_and_custom_shell(self):
        # Final fresh-session review CISPLIT-500/501/502: a whitespace-only block-scalar line ended a here-document
        # differently for bash than for the parser (500); a required command inside a here-document or an unused
        # function counted as run (501); a step shell `bash -n {0}` only checked syntax (502). The contract refuses
        # these constructs outright, and the workflow is pinned by digest (test_workflow_is_pinned_by_digest).
        for shard, cmd in (
            ('product-core', 'cargo test -p hoh-core --locked --no-fail-fast'),
            ('product-agents', 'cargo test -p hoh-agents -p hoh-terminal-width --locked --no-fail-fast'),
        ):
            anchor = f'run: {cmd}\n'
            self.assertIn(anchor, self.raw_text)
            indent = self.raw_text.split(anchor)[0].rsplit('\n', 1)[1]
            body = indent + '  '
            cases = {
                'whitespace-only line in a block scalar': 'run: |\n' + body + ": <<''\n" + body + ' \n' + body + cmd + '\n',
                'here-document': 'run: |\n' + body + ": <<'SKIP'\n" + body + cmd + '\n' + body + 'SKIP\n',
                'unused function': 'run: |\n' + body + 'unused() {\n' + body + '  ' + cmd + '\n' + body + '}\n',
            }
            for label, replacement in cases.items():
                with self.subTest(shard=shard, label=label):
                    mutated = self.raw_text.replace(anchor, replacement, 1)
                    error, reason = {
                        'whitespace-only line in a block scalar': (YamlParseError, 'Whitespace-only line'),
                        'here-document': (ContractViolation, f'{shard} .*here-document'),
                        'unused function': (ContractViolation, f'{shard} .*function definition'),
                    }[label]
                    with self.assertRaisesRegex(error, reason):
                        validate_workflow_text(mutated, root=ROOT)
        verify = '      - name: verify all product shards succeeded\n'
        self.assertIn(verify, self.raw_text)
        for shell in ('bash --noprofile --norc -n {0}', 'bash {0}'):
            with self.subTest('custom shell ' + shell):
                mutated = self.raw_text.replace(verify, verify + '        shell: ' + shell + '\n', 1)
                with self.assertRaisesRegex(ContractViolation, 'custom `shell:`'):
                    validate_workflow_text(mutated, root=ROOT)
        with self.subTest('workflow defaults'):
            mutated = self.raw_text.replace('\njobs:\n', '\ndefaults:\n  run:\n    shell: bash -n {0}\njobs:\n', 1)
            with self.assertRaisesRegex(ContractViolation, 'Workflow-level `defaults`'):
                validate_workflow_text(mutated, root=ROOT)

    def test_workflow_is_pinned_by_digest(self):
        # A text contract over YAML and bash cannot prove every edit equivalent (final review CISPLIT-500..502), so
        # the workflow is pinned: any edit must update WORKFLOW_SHA256 in the same commit, which makes the edit
        # deliberate and puts the whole contract in front of the reviewer again.
        self.assertEqual(hashlib.sha256(self.raw_text.encode('utf-8')).hexdigest(), WORKFLOW_SHA256)

    def test_mutant_21_cisplit300_301_302_any_character_outside_plain_ascii_is_refused(self):
        # CISPLIT-300/301/302: Python's str.strip()/isspace() and line splitting treat U+00A0, U+3000 and U+0085,
        # U+2028, U+2029 differently from YAML, GitHub's parser and bash, and a tab inside a folded block scalar is
        # folded differently; a workflow carrying any of them could read one way here and run another way on GitHub.
        # The contract reads plain printable ASCII and newlines only and refuses everything else outright.
        cases = {
            'NBSP after a run line': ('--locked\n', '--locked \u00a0\n'),
            'ideographic space': ('--locked\n', '--locked\u3000\n'),
            'NEL hiding if: false': ('# ', '# RustSec\u0085        if: false # '),
            'LINE SEPARATOR': ('# ', '#\u2028'),
            'PARAGRAPH SEPARATOR': ('# ', '#\u2029'),
            'tab': ('  ', '\t', ),
            'carriage return': ('\n', '\r\n'),
        }
        for label, (old, new) in cases.items():
            with self.subTest(label):
                self.assertIn(old, self.raw_text)
                mutated = self.raw_text.replace(old, new, 1)
                with self.assertRaises(YamlParseError):
                    validate_workflow_text(mutated, root=ROOT)

    def test_mutant_20_cisplit200_raw_yaml_out_of_subset_constructs(self):
        needs_line = (
            '    needs: [product-static, product-app, product-app-listed, '
            'product-client, product-core, product-agents]\n'
        )
        self.assertIn(needs_line, self.raw_text)
        cases = {
            'anchor_on_value': self.raw_text.replace(
                'name: development-kit-checks\n',
                'name: &wf_name development-kit-checks\n',
                1,
            ),
            'anchor_on_step': self.raw_text.replace(
                '      - name: static check\n',
                '      - &skip_step\n'
                '        name: static check\n',
                1,
            ),
            'alias_in_needs': self.raw_text.replace(
                needs_line,
                '    needs: [*shards]\n',
                1,
            ),
            'tag_on_if_key': self.raw_text.replace(
                '      - name: static check\n',
                '      - name: static check\n'
                '        !!str if: false\n',
                1,
            ),
            'merge_key_injecting_if': self.raw_text.replace(
                '      - name: static check\n',
                '      - name: static check\n'
                '        <<: {if: false}\n',
                1,
            ),
            'multi_document_trailer': (
                self.raw_text
                + '\n---\njobs:\n  product-extra:\n    runs-on: ubuntu-24.04\n'
            ),
            'complex_key_block_if': self.raw_text.replace(
                '      - name: static check\n',
                '      - name: static check\n'
                '        ? if\n'
                '        : false\n',
                1,
            ),
            'complex_key_flow_if': self.raw_text.replace(
                '      - name: static check\n'
                '        timeout-minutes: 30\n'
                '        run: bash scripts/product/static.sh\n',
                '      - {name: static check, timeout-minutes: 30, ? if: false, run: bash scripts/product/static.sh}\n',
                1,
            ),
        }
        for name, mutated in cases.items():
            with self.subTest(case=name):
                with self.assertRaises(YamlParseError):
                    validate_workflow_text(mutated, root=ROOT)

    def test_mutant_ci_app_shard_db_faults_stays_on_the_complement_only(self):
        self.assertIn('product-app-listed', self.base_doc['jobs'], 'product-app-listed shard is missing')
        doc = self._clone()
        src = next(s for s in doc['jobs']['product-app']['steps'] if 'db_faults' in str(s.get('run', '')))
        doc['jobs']['product-app-listed']['steps'].append(copy.deepcopy(src))
        with self.assertRaisesRegex(ContractViolation, 'db_faults'):
            check_shard_steps_unconditional_and_runnable(doc)

    def test_mutant_ci_app_shard_job_and_step_limits_are_not_raised(self):
        for shard in ('product-app', 'product-app-listed'):
            self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
            for job_to, step_to in ((99, 80), (120, 80), (100, 90), (150, 120)):
                with self.subTest(shard=shard, job_to=job_to, step_to=step_to):
                    doc = self._clone()
                    doc['jobs'][shard]['timeout-minutes'] = job_to
                    step = next(
                        s for s in doc['jobs'][shard]['steps']
                        if isinstance(s.get('run'), str) and 'cargo test --workspace' in s['run']
                    )
                    step['timeout-minutes'] = step_to
                    with self.assertRaisesRegex(ContractViolation, 'must stay'):
                        check_timeouts_and_rerun_doc_comment(doc, self.raw_text)

    def test_mutant_ci_app_shard_test_s_guard_is_required(self):
        for fname in ('ci-app-listed-args', 'ci-app-rest-args'):
            with self.subTest(fname=fname):
                needle = f'test -s "$RUNNER_TEMP/{fname}"\n'
                self.assertIn(needle, self.raw_text, 'test -s guard is missing')
                mutated = self.raw_text.replace(needle, '', 1)
                with self.assertRaisesRegex(ContractViolation, 'test -s'):
                    validate_workflow_text(mutated, root=ROOT)

    def test_mutant_ci_app_shard_any_other_line_of_the_step_is_rejected(self):
        # CIAPP-R-101: after the guard one line can shrink the selection, and the shard is green on `--lib` alone.
        for fname in ('ci-app-listed-args', 'ci-app-rest-args'):
            guard = f'          test -s "$RUNNER_TEMP/{fname}"\n'
            self.assertIn(guard, self.raw_text)
            for line in (f'echo --lib > "$RUNNER_TEMP/{fname}"', 'cd "$RUNNER_TEMP"; echo --lib > ci-app*', 'RUNNER_TEMP=/tmp',
                         'export PATH=/tmp:$PATH'):
                with self.subTest(fname=fname, line=line):
                    mutated = self.raw_text.replace(guard, guard + f'          {line}\n', 1)
                    with self.assertRaisesRegex(ContractViolation, 'no other line'):
                        validate_workflow_text(mutated, root=ROOT)

    def test_mutant_ci_app_shard_swapping_listed_and_rest_is_rejected(self):
        self.assertIn('ci_app_shard.py listed', self.raw_text, 'listed mode is missing')
        self.assertIn('ci_app_shard.py rest', self.raw_text, 'rest mode is missing')
        swapped = self.raw_text.replace('ci-app-listed-args', 'ci-app-TMP-args')
        swapped = swapped.replace('ci-app-rest-args', 'ci-app-listed-args')
        swapped = swapped.replace('ci-app-TMP-args', 'ci-app-rest-args')
        swapped = swapped.replace('ci_app_shard.py listed', 'ci_app_shard.py MODETMP')
        swapped = swapped.replace('ci_app_shard.py rest', 'ci_app_shard.py listed')
        swapped = swapped.replace('ci_app_shard.py MODETMP', 'ci_app_shard.py rest')
        with self.assertRaisesRegex(ContractViolation, 'ci-app-listed-args|ci-app-rest-args'):
            validate_workflow_text(swapped, root=ROOT)

    def test_mutant_ci_app_shard_piping_cargo_test_is_rejected(self):
        anchor = (
            'cargo test --workspace --exclude hoh-core --exclude hoh-agents '
            '--exclude hoh-client --exclude hoh-terminal-width --locked --no-fail-fast'
        )
        self.assertIn(anchor, self.raw_text)
        mutated = self.raw_text.replace(anchor, anchor + ' | cat', 1)
        with self.assertRaisesRegex(ContractViolation, 'shell operator'):
            check_shard_steps_unconditional_and_runnable(parse_yaml(mutated))

    def test_mutant_ci_app_shard_dropping_lc_all_is_rejected(self):
        for shard in ('product-app', 'product-app-listed'):
            with self.subTest(shard=shard):
                self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
                doc = self._clone()
                found = False
                for step in doc['jobs'][shard]['steps']:
                    run = step.get('run')
                    if isinstance(run, str) and 'LC_ALL=C.UTF-8' in run:
                        step['run'] = run.replace('export LC_ALL=C.UTF-8\n', '')
                        found = True
                self.assertTrue(found, f'{shard} has no LC_ALL=C.UTF-8 line')
                with self.assertRaisesRegex(ContractViolation, 'LC_ALL=C.UTF-8'):
                    check_shard_steps_unconditional_and_runnable(doc)

    def test_mutant_ci_app_shard_listed_job_dropped_from_product_needs(self):
        self.assertIn('product-app-listed', self.base_doc['jobs'], 'product-app-listed shard is missing')
        doc = self._clone()
        doc['jobs']['product']['needs'] = [
            s for s in doc['jobs']['product']['needs'] if s != 'product-app-listed'
        ]
        with self.assertRaises(ContractViolation):
            check_product_aggregator_structure(doc)

    def test_mutant_ci_core_shard_package_dropped_from_job(self):
        for shard in ('product-core', 'product-agents'):
            self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
        # Drop -p hoh-terminal-width or -p hoh-agents from product-agents.
        for pkg in ('hoh-terminal-width', 'hoh-agents'):
            with self.subTest(dropped=pkg):
                doc = self._clone()
                for step in doc['jobs']['product-agents']['steps']:
                    if f'-p {pkg}' in str(step.get('run', '')):
                        step['run'] = step['run'].replace(f'-p {pkg}', '')
                with self.assertRaises(ContractViolation):
                    check_package_and_test_target_partition(doc, root=ROOT)
                with self.assertRaises(ContractViolation):
                    check_shard_steps_unconditional_and_runnable(doc)
        # Drop product-core's cargo test step (losing hoh-core).
        with self.subTest(dropped='hoh-core'):
            doc = self._clone()
            doc['jobs']['product-core']['steps'] = [
                s for s in doc['jobs']['product-core']['steps']
                if not ('cargo test -p hoh-core' in str(s.get('run', '')) and '--ignored' not in str(s.get('run', '')))
            ]
            with self.assertRaises(ContractViolation):
                check_package_and_test_target_partition(doc, root=ROOT)
            with self.assertRaises(ContractViolation):
                check_shard_steps_unconditional_and_runnable(doc)

    def test_mutant_ci_core_shard_terminal_width_in_both_jobs(self):
        for shard in ('product-core', 'product-agents'):
            self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
        doc = self._clone()
        for step in doc['jobs']['product-core']['steps']:
            run = step.get('run')
            if isinstance(run, str) and run.startswith('cargo test -p hoh-core '):
                step['run'] = run.replace('-p hoh-core ', '-p hoh-core -p hoh-terminal-width ', 1)
        with self.assertRaisesRegex(ContractViolation, 'multiple.*-p.*shards|hoh-terminal-width'):
            check_package_and_test_target_partition(doc, root=ROOT)
        with self.assertRaisesRegex(ContractViolation, 'product-core'):
            check_shard_steps_unconditional_and_runnable(doc)

    def test_mutant_ci_core_shard_job_missing_from_product_needs(self):
        for shard in ('product-core', 'product-agents'):
            with self.subTest(shard=shard):
                self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
                doc = self._clone()
                doc['jobs']['product']['needs'] = [
                    s for s in doc['jobs']['product']['needs'] if s != shard
                ]
                with self.assertRaises(ContractViolation):
                    check_product_aggregator_structure(doc)

    def test_mutant_ci_core_shard_job_missing_from_aggregator_checks(self):
        for shard in ('product-core', 'product-agents'):
            self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
            with self.subTest(shard=shard, kind='env_omitted'):
                doc = self._clone()
                env = doc['jobs']['product']['steps'][0]['env']
                key = next(k for k, v in env.items() if f'needs.{shard}.result' in v)
                del env[key]
                with self.assertRaises(ContractViolation):
                    check_product_aggregator_structure(doc)
            with self.subTest(shard=shard, kind='check_commented'):
                doc = self._clone()
                run = doc['jobs']['product']['steps'][0]['run']
                self.assertIn(f'check "{shard}"', run)
                doc['jobs']['product']['steps'][0]['run'] = run.replace(
                    f'check "{shard}"', f'# check "{shard}"', 1
                )
                with self.assertRaises(ContractViolation):
                    check_product_aggregator_behavior(doc)

    def test_mutant_ci_core_shard_selftest_step_gone_or_moved(self):
        for shard in ('product-core', 'product-agents'):
            self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
        with self.subTest(kind='gone'):
            doc = self._clone()
            doc['jobs']['product-core']['steps'] = [
                s for s in doc['jobs']['product-core']['steps']
                if SELFTEST_EXACT not in str(s.get('run', ''))
            ]
            with self.assertRaisesRegex(ContractViolation, 'selftest'):
                check_shard_steps_unconditional_and_runnable(doc)
        with self.subTest(kind='moved_to_agents'):
            doc = self._clone()
            selftest = next(
                s for s in doc['jobs']['product-core']['steps']
                if SELFTEST_EXACT in str(s.get('run', ''))
            )
            doc['jobs']['product-core']['steps'].remove(selftest)
            doc['jobs']['product-agents']['steps'].append(selftest)
            with self.assertRaisesRegex(ContractViolation, 'must run in `product-core`'):
                check_shard_steps_unconditional_and_runnable(doc)

    def test_mutant_ci_core_shard_continue_on_error_or_if_on_job_or_step(self):
        for shard in ('product-core', 'product-agents'):
            self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
            with self.subTest(shard=shard, kind='job_continue_on_error'):
                doc = self._clone()
                doc['jobs'][shard]['continue-on-error'] = True
                with self.assertRaisesRegex(ContractViolation, 'continue-on-error'):
                    check_shard_steps_unconditional_and_runnable(doc)
            with self.subTest(shard=shard, kind='step_continue_on_error'):
                doc = self._clone()
                step = next(
                    s for s in doc['jobs'][shard]['steps']
                    if isinstance(s.get('run'), str)
                    and 'cargo test' in s['run']
                    and '--ignored' not in s['run']
                )
                step['continue-on-error'] = True
                with self.assertRaisesRegex(ContractViolation, 'continue-on-error'):
                    check_shard_steps_unconditional_and_runnable(doc)
            with self.subTest(shard=shard, kind='job_if'):
                doc = self._clone()
                doc['jobs'][shard]['if'] = 'false'
                with self.assertRaisesRegex(ContractViolation, '`if:`'):
                    check_shard_steps_unconditional_and_runnable(doc)

    def test_mutant_ci_core_shard_timeouts_stay_unchanged(self):
        for shard in ('product-core', 'product-agents'):
            self.assertIn(shard, self.base_doc['jobs'], f'{shard} shard is missing')
            for job_to, step_to in ((54, 40), (60, 40), (55, 39), (55, 45)):
                with self.subTest(shard=shard, job_to=job_to, step_to=step_to):
                    doc = self._clone()
                    doc['jobs'][shard]['timeout-minutes'] = job_to
                    step = next(
                        s for s in doc['jobs'][shard]['steps']
                        if isinstance(s.get('run'), str)
                        and 'cargo test' in s['run']
                        and '--ignored' not in s['run']
                    )
                    step['timeout-minutes'] = step_to
                    with self.assertRaisesRegex(ContractViolation, 'must stay'):
                        check_timeouts_and_rerun_doc_comment(doc, self.raw_text)
        for st_to in (9, 15, None):
            with self.subTest(selftest_timeout=st_to):
                doc = self._clone()
                step = next(
                    s for s in doc['jobs']['product-core']['steps']
                    if SELFTEST_EXACT in str(s.get('run', ''))
                )
                if st_to is None:
                    step.pop('timeout-minutes', None)
                else:
                    step['timeout-minutes'] = st_to
                with self.assertRaisesRegex(ContractViolation, 'selftest step timeout-minutes must stay 10'):
                    check_timeouts_and_rerun_doc_comment(doc, self.raw_text)

    def test_mutant_ci_core_shard_retired_combined_job_rejected(self):
        doc = self._clone()
        doc['jobs']['product-core-agents'] = {'runs-on': 'ubuntu-24.04', 'timeout-minutes': 55, 'steps': [{'run': 'true'}]}
        with self.assertRaisesRegex(ContractViolation, 'Retired shard `product-core-agents`'):
            check_product_aggregator_structure(doc)


if __name__ == '__main__':
    unittest.main()
