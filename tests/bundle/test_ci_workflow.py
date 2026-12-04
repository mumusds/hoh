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
  4. `product-app`'s `--exclude` set equals the union of the other shards' `-p`
     sets, and every workspace package and test target runs exactly once.
  5. Timeouts are bounded and consistent, and the workflow comment documents
     GitHub's dependent-job rerun guarantee with the official docs URL.
"""

from __future__ import annotations

import copy
import os
import re
import shlex
import subprocess
import tomllib
import unittest
from collections import Counter
from pathlib import Path
from typing import Any

from helpers import ROOT

WORKFLOW = ROOT / '.github/workflows/bundle-ci.yml'
OLD_VERIFIER = ROOT / 'scripts/dev/verify_ci_jobs.py'
RERUN_DOCS_URL = 'https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs'
EXPECTED_SHARDS = frozenset({'product-static', 'product-app', 'product-client', 'product-core-agents'})
SELFTEST_EXACT = 'persistence::selftest::tests::a_file_system_that_fills_before_the_probes_commit_is_db_full'


class YamlParseError(ValueError):
    """Raised when the structural YAML parser rejects invalid or duplicate YAML."""


class ContractViolation(AssertionError):
    """Raised when a workflow violates a CI-SPLIT contract invariant."""


# ---------------------------------------------------------------------------
# Pure-stdlib structural YAML 1.2 subset parser (GitHub Actions workflows)
# ---------------------------------------------------------------------------

def _strip_comment(text: str) -> str:
    """Remove an unquoted `# ...` comment from a single YAML line fragment."""
    in_single = False
    in_double = False
    escaped = False
    for idx, ch in enumerate(text):
        if in_double:
            if escaped:
                escaped = False
            elif ch == '\\':
                escaped = True
            elif ch == '"':
                in_double = False
        elif in_single:
            if ch == "'":
                in_single = False
        else:
            if ch == "'":
                in_single = True
            elif ch == '"':
                in_double = True
            elif ch == '#' and (idx == 0 or text[idx - 1].isspace()):
                return text[:idx].rstrip()
    return text.rstrip()


def _find_mapping_colon(text: str) -> int:
    """Return index of the first top-level mapping `:` (followed by space or EOL), else -1."""
    in_single = False
    in_double = False
    escaped = False
    depth = 0
    for idx, ch in enumerate(text):
        if in_double:
            if escaped:
                escaped = False
            elif ch == '\\':
                escaped = True
            elif ch == '"':
                in_double = False
            continue
        if in_single:
            if ch == "'":
                in_single = False
            continue
        if ch == "'":
            in_single = True
        elif ch == '"':
            in_double = True
        elif ch in '[{':
            depth += 1
        elif ch in ']}':
            depth -= 1
            if depth < 0:
                raise YamlParseError(f'Unmatched closing bracket in {text!r}')
        elif ch == ':' and depth == 0:
            if idx + 1 == len(text) or text[idx + 1].isspace():
                return idx
    return -1


def _split_flow_items(inner: str) -> list[str]:
    """Split comma-separated items inside `[...]` or `{...}`, respecting quotes and nesting."""
    items: list[str] = []
    cur: list[str] = []
    in_single = False
    in_double = False
    escaped = False
    depth = 0
    for ch in inner:
        if in_double:
            cur.append(ch)
            if escaped:
                escaped = False
            elif ch == '\\':
                escaped = True
            elif ch == '"':
                in_double = False
            continue
        if in_single:
            cur.append(ch)
            if ch == "'":
                in_single = False
            continue
        if ch == "'":
            in_single = True
            cur.append(ch)
        elif ch == '"':
            in_double = True
            cur.append(ch)
        elif ch in '[{':
            depth += 1
            cur.append(ch)
        elif ch in ']}':
            depth -= 1
            cur.append(ch)
        elif ch == ',' and depth == 0:
            item = ''.join(cur).strip()
            if item:
                items.append(item)
            cur = []
        else:
            cur.append(ch)
    if depth != 0 or in_single or in_double:
        raise YamlParseError(f'Unclosed flow collection or quote in {inner!r}')
    tail = ''.join(cur).strip()
    if tail:
        items.append(tail)
    return items


def _unescape_double_quoted(raw: str) -> str:
    escapes = {'\\': '\\', '"': '"', 'n': '\n', 'r': '\r', 't': '\t', '0': '\0'}
    out: list[str] = []
    i = 0
    while i < len(raw):
        if raw[i] == '\\' and i + 1 < len(raw):
            nxt = raw[i + 1]
            out.append(escapes.get(nxt, nxt))
            i += 2
        else:
            out.append(raw[i])
            i += 1
    return ''.join(out)


def _parse_scalar_or_flow(raw: str) -> Any:
    """Parse a YAML scalar, flow sequence `[...]`, or flow mapping `{...}`."""
    s = raw.strip()
    if not s:
        return None
    if s[0] == '[' and s[-1] == ']':
        return [_parse_scalar_or_flow(item) for item in _split_flow_items(s[1:-1])]
    if s[0] == '{' and s[-1] == '}':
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
    if s[0] == "'" and s[-1] == "'" and len(s) >= 2:
        return s[1:-1].replace("''", "'")
    if s[0] == '"' and s[-1] == '"' and len(s) >= 2:
        return _unescape_double_quoted(s[1:-1])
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
    if len(s) >= 2 and s[0] == "'" and s[-1] == "'":
        return s[1:-1].replace("''", "'")
    if len(s) >= 2 and s[0] == '"' and s[-1] == '"':
        return _unescape_double_quoted(s[1:-1])
    return s


class _YamlParser:
    def __init__(self, text: str) -> None:
        self.lines = text.splitlines()
        self.n = len(self.lines)
        self.pos = 0

    def _skip_blank_and_comments(self) -> None:
        while self.pos < self.n:
            stripped = self.lines[self.pos].strip()
            if not stripped or stripped.startswith('#'):
                self.pos += 1
            else:
                break

    def _peek_indent(self) -> int | None:
        self._skip_blank_and_comments()
        if self.pos >= self.n:
            return None
        line = self.lines[self.pos]
        return len(line) - len(line.lstrip(' '))

    def parse(self) -> Any:
        indent = self._peek_indent()
        if indent is None:
            return None
        return self._parse_block(indent)

    def _parse_block(self, indent: int) -> Any:
        line = self.lines[self.pos]
        content = line[indent:]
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
            if not line.strip():
                raw_lines.append('')
                self.pos += 1
                continue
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
            if content == '-' or content.startswith('- '):
                break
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
            lead_spaces = len(after_dash) - len(after_dash.lstrip(' '))
            item_indent = indent + 1 + lead_spaces
            item_text = after_dash[lead_spaces:]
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


def parse_yaml(text: str) -> Any:
    return _YamlParser(text).parse()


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
    for raw in script.splitlines():
        stripped = raw.strip()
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


def _parse_cargo_test_line(line: str, label: str) -> dict[str, Any]:
    """Parse a top-level `cargo test ...` command into structured options."""
    # Reject shell control structures or pipelines around cargo test.
    if re.search(r'[|;&`]', line):
        raise ContractViolation(f'{label}: unexpected shell operator in cargo test command: {line!r}')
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
        'no_run': False,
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
        elif arg == '--lib':
            info['lib'] = True
        elif arg == '--doc':
            info['doc'] = True
        elif arg == '--bins':
            info['bins'] = True
        elif arg == '--tests':
            info['tests'] = True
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
    found_core_agents_tests = 0
    found_app_tests = 0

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
                            if shard != 'product-core-agents':
                                raise ContractViolation(
                                    f'{label}: hoh-core selftest --ignored must run in `product-core-agents`'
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
                            if shard != 'product-app':
                                raise ContractViolation(f'{label}: `cargo test --workspace` must live in `product-app`')
                            found_app_tests += 1
                        elif shard == 'product-client':
                            found_client_tests += 1
                        elif shard == 'product-core-agents':
                            found_core_agents_tests += 1
                        else:
                            raise ContractViolation(f'{label}: unexpected cargo test in shard {shard!r}: {line!r}')

    required_counts = {
        'static.sh': found_static,
        'cargo deny --locked check': found_deny,
        'product-app workspace tests': found_app_tests,
        'product-client tests (incl. ui_glyph_inventory)': found_client_tests,
        'product-core-agents tests': found_core_agents_tests,
        'fault matrix db_faults --ignored': found_db_faults,
        'fault matrix hoh-core selftest --ignored': found_selftest,
    }
    for desc, count in required_counts.items():
        if count != 1:
            raise ContractViolation(f'Essential check {desc!r} must run exactly once, found {count}')

    # Verify product-app retains all prerequisites the old single `product` job ran that are not in another shard.
    app_runs = '\n'.join(
        step.get('run', '') for step in (jobs['product-app'].get('steps') or []) if isinstance(step.get('run'), str)
    )
    for prereq_name, marker in (
        ('strace install (TEST-006-02)', 'apt-get install -y -q strace'),
        ('user systemd manager (linger)', 'loginctl enable-linger'),
        ('M4 measurement facility (TEST-064-04)', 'bash scripts/dev/test-infra.sh --m4-only'),
    ):
        if marker not in app_runs:
            raise ContractViolation(f'`product-app` is missing prerequisite {prereq_name!r} ({marker!r})')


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
        parsed['all_targets'],
        parsed['bin_names'],
        parsed['test_names'],
    ])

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
            # Cargo `--tests` runs lib, bins, and integration tests, NOT doc-tests.
            chosen.update(t for t in avail if t != 'doc')
        if parsed['all_targets']:
            # Cargo `--all-targets` runs lib, bins, integration tests, examples, benches, NOT doc-tests.
            chosen.update(t for t in avail if t != 'doc')
        for b in parsed['bin_names']:
            key = f'bin:{b}'
            if key not in avail:
                raise ContractViolation(f'{label}: unknown bin target {key!r} in {pkg!r}')
            chosen.add(key)
        for t in parsed['test_names']:
            key = f'test:{t}'
            if key not in avail:
                raise ContractViolation(f'{label}: unknown test target {key!r} in {pkg!r}')
            chosen.add(key)
        for t in sorted(chosen):
            selected.append((pkg, t))

    return pkgs, selected


def check_package_and_test_target_partition(workflow: dict[str, Any], root: Path = ROOT) -> None:
    """Verify `--exclude` == union of other shards' `-p`, and every package & target runs once."""
    workspace_targets = discover_workspace_targets(root)
    if ('hoh-client', 'test:ui_glyph_inventory') not in {
        (p, t) for p, ts in workspace_targets.items() for t in ts
    }:
        raise ContractViolation('Expected workspace test target hoh-client/test:ui_glyph_inventory not discovered')

    jobs = workflow['jobs']
    shards = _product_shards(jobs)

    app_excludes: list[str] | None = None
    other_shard_pkgs: list[str] = []
    pkg_counts: Counter[str] = Counter()
    target_counts: Counter[tuple[str, str]] = Counter()

    for shard in shards:
        for idx, step in enumerate(jobs[shard].get('steps') or []):
            run_script = step.get('run')
            if not isinstance(run_script, str):
                continue
            label = f'{shard}.steps[{idx}]'
            for line in _logical_shell_lines(run_script):
                if not re.match(r'^cargo\s+test\b', line):
                    continue
                parsed = _parse_cargo_test_line(line, label)
                if parsed['ignored']:
                    continue
                pkgs, targets = _targets_run_by_command(parsed, workspace_targets, label)
                if parsed['workspace']:
                    if shard != 'product-app':
                        raise ContractViolation(f'{label}: `--workspace` command must be in `product-app`')
                    if app_excludes is not None:
                        raise ContractViolation('Multiple `cargo test --workspace` commands found')
                    app_excludes = list(parsed['excludes'])
                else:
                    other_shard_pkgs.extend(pkgs)
                pkg_counts.update(pkgs)
                target_counts.update(targets)

    if app_excludes is None:
        raise ContractViolation('`product-app` must run `cargo test --workspace --exclude ... --locked`')

    if len(other_shard_pkgs) != len(set(other_shard_pkgs)):
        dups = sorted(p for p, c in Counter(other_shard_pkgs).items() if c > 1)
        raise ContractViolation(f'Workspace package(s) assigned to multiple `-p` shards: {dups}')

    if set(app_excludes) != set(other_shard_pkgs):
        raise ContractViolation(
            f'`product-app` --exclude set {sorted(app_excludes)} != '
            f'other shards -p set {sorted(set(other_shard_pkgs))}'
        )

    for pkg in sorted(workspace_targets):
        if pkg_counts[pkg] != 1:
            raise ContractViolation(f'Workspace package {pkg!r} runs {pkg_counts[pkg]} times (expected 1)')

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

    app_timeout = jobs['product-app'].get('timeout-minutes')
    if not isinstance(app_timeout, int) or app_timeout < 100:
        raise ContractViolation(
            f'`product-app` job timeout-minutes must stay >= 100 (old single-job limit), got {app_timeout!r}'
        )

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


class BundleCiWorkflowContractTest(unittest.TestCase):
    """Positive contract tests against the real .github/workflows/bundle-ci.yml."""

    @classmethod
    def setUpClass(cls):
        cls.raw_text = WORKFLOW.read_text(encoding='utf-8')
        cls.doc = parse_yaml(cls.raw_text)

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
        doc = self._clone()
        for step in doc['jobs']['product-core-agents']['steps']:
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


if __name__ == '__main__':
    unittest.main()
