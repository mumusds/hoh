#!/usr/bin/env python3
"""Turn libtest output into per-test evidence lines (contracts/test-result.schema.json).

A test covers TEST-NNN-MM when its name contains a `test_NNN_MM` segment, e.g.
`cli::tests::test_004_01_exit_code_table` -> TEST-004-01. Tests without such a
segment are ordinary tests: they still run and count, but are not AC evidence. In the failure report of a block (its
captured output of failing tests) an ok or ignored line gives no row; a FAILED line gives its row wherever it stands
(M4L3-203, LOW6-R-100, CR-059).
Writes nothing but the output file; the exit code is 0 unless the log is unreadable.
"""
from __future__ import annotations
import argparse, json, re, sys
from pathlib import Path

LINE = re.compile(r'^test (?P<name>.+?) \.\.\. (?P<result>ok|FAILED|ignored)\b')
STRICT_LINE = re.compile(r'^test (?P<name>.+?) \.\.\. (?P<result>ok|FAILED|ignored)(?P<tail>, .*)?$')
RUNNING = re.compile(r'^running (?P<count>\d+) tests?$')
RUNNING_LONG = re.compile(r'^test .+? has been running for over \d+ seconds$')
DOCTEST_MERGED = re.compile(
    r'^all doctests ran in \d+(?:\.\d+)?s; merged doctests compilation took \d+(?:\.\d+)?s$'
)
SUMMARY = re.compile(
    r'^test result: (?P<status>ok|FAILED)\. (?P<passed>\d+) passed; (?P<failed>\d+) failed; '
    r'(?P<ignored>\d+) ignored; (?P<measured>\d+) measured; \d+ filtered out(?:; finished in .*)?$'
)
SECTION_HDR = re.compile(r'^---- .+ std(?:out|err) ----$')
TEST_ID = re.compile(r'(?:^|[^0-9A-Za-z])test_(\d{3})_(\d{2})(?![0-9])')
STATUS = {'ok': 'PASS', 'FAILED': 'FAIL', 'ignored': 'SKIPPED'}


def check_stdout(log: str) -> list[str]:
    """M3R-1001 / M4L3-001 / M4L3-101: verify libtest stdout contains only recognized libtest lines and no leaked child fd 1 output."""
    problems: list[str] = []
    seen = {'ok': 0, 'FAILED': 0, 'ignored': 0}
    summarized = {'ok': 0, 'FAILED': 0, 'ignored': 0}
    in_block = False
    expected_count = 0
    block_start_line = 0
    block_seen = {'ok': 0, 'FAILED': 0, 'ignored': 0}
    in_failures_phase = False
    in_captured = False
    in_failure_list = False
    saw_any_summary = False
    for lineno, raw in enumerate(log.splitlines(), 1):
        line = raw.rstrip('\r')
        m = SUMMARY.match(line)
        if m:
            passed = int(m['passed'])
            failed = int(m['failed'])
            ignored = int(m['ignored'])
            measured = int(m['measured'])
            summarized['ok'] += passed
            summarized['FAILED'] += failed
            summarized['ignored'] += ignored
            if not in_block:
                problems.append(
                    f'line {lineno}: unexpected test result summary without preceding running header '
                    f'(possible leaked child fd 1 output): {line[:200]!r}'
                )
            else:
                status_ok = (m['status'] == 'ok' and failed == 0) or (m['status'] == 'FAILED' and failed > 0)
                if (
                    not status_ok
                    or passed != block_seen['ok']
                    or failed != block_seen['FAILED']
                    or ignored != block_seen['ignored']
                    or (passed + failed + ignored + measured) != expected_count
                ):
                    problems.append(
                        f'line {lineno}: libtest block count mismatch (possible leaked child fd 1 output): '
                        f'expected {expected_count} tests, saw {block_seen}, summary {line[:200]!r}'
                    )
                in_block = False
                expected_count = 0
                block_seen = {'ok': 0, 'FAILED': 0, 'ignored': 0}
                in_failures_phase = False
                in_captured = False
                in_failure_list = False
                saw_any_summary = True
            continue
        if line == 'failures:' and in_block and block_seen['FAILED'] > 0:
            in_failures_phase = True
            in_captured = False
            in_failure_list = True
            continue
        if SECTION_HDR.match(line) and in_block and block_seen['FAILED'] > 0 and in_failures_phase:
            in_captured = True
            in_failure_list = False
            continue
        if in_captured:
            continue
        if in_failure_list:
            if line == '':
                in_failure_list = False
                continue
            if line.startswith('    '):
                continue
            in_failure_list = False
        if line == '':
            continue
        m = RUNNING.match(line)
        if m:
            if in_block:
                problems.append(
                    f'line {lineno}: unexpected running header inside open libtest block '
                    f'(possible leaked child fd 1 output): {line[:200]!r}'
                )
            else:
                in_block = True
                expected_count = int(m['count'])
                block_start_line = lineno
                block_seen = {'ok': 0, 'FAILED': 0, 'ignored': 0}
                in_failures_phase = False
                in_captured = False
                in_failure_list = False
            continue
        if DOCTEST_MERGED.match(line) and not in_block and saw_any_summary:
            continue
        if RUNNING_LONG.match(line) and in_block and not in_failures_phase:
            continue
        m = STRICT_LINE.match(line)
        if m and (m['result'] == 'ignored' or not m['tail']) and in_block and not in_failures_phase:
            seen[m['result']] += 1
            block_seen[m['result']] += 1
            continue
        problems.append(
            f'line {lineno}: unexpected libtest stdout (possible leaked child fd 1 output): {line[:200]!r}'
        )
    if in_block:
        problems.append(
            f'line {block_start_line}: unclosed libtest running block (expected {expected_count} tests) '
            f'without matching test result summary (possible leaked child fd 1 output)'
        )
    if seen != summarized:
        problems.append(
            f'result-line count mismatch on libtest stdout (possible leaked child fd 1 output): '
            f'seen {seen} vs test result summaries {summarized}'
        )
    return problems


FAILING_LOG_NOTE = ('this log records a failed test or a test binary that ended without its summary; the stdout '
                    'guard is meant for the log of a passing run (the check scripts run it only after a zero exit), so '
                    'the lines below may be the failure\'s own output rather than a leak')


def failing_log(log: str) -> bool:
    """M4L3-204 (CR-059): a FAILED result or summary line, or more running headers than summaries (a binary that
    crashed or was killed mid-block). check_stdout's verdict on such a log stays; main only says what it is."""
    lines = [line.strip() for line in log.splitlines()]
    failed = any((m := STRICT_LINE.match(line)) and m['result'] == 'FAILED' for line in lines) or any(
        (m := SUMMARY.match(line)) and m['status'] == 'FAILED' for line in lines)
    return failed or sum(bool(RUNNING.match(line)) for line in lines) > sum(bool(SUMMARY.match(line)) for line in lines)


CARGO_BINARY = re.compile(r'^(?: {5}Running .+ \([^)]+\)| {3}Doc-tests \S+)$')
TEST_MODE = re.compile(r' - (?:should panic|compile fail|compile)$')


def in_failure_report(lines: list[str]) -> list[bool]:
    """Per line, whether it lies in a block's failure report (M4L3-203, LOW6-R-100, CR-059 rule 7). The report begins at
    a `failures:` line after a FAILED result line of the block and ends at the first of: the block's own summary (a
    `test result:` line whose passed, failed and ignored counts are the block's result lines before the report), the
    end of the block's failure-name list (a `failures:` line whose indented names include every FAILED test of the
    block, its ` - should panic` kind of mode removed), or cargo's header of the next test binary (`Running`,
    `Doc-tests`: only in a log that holds cargo's stderr too). A nested run's summary, running header or failure-name
    list in the captured output ends nothing; the blocks after the report are read as before."""
    flags = []
    counts = {'ok': 0, 'FAILED': 0, 'ignored': 0}
    failed: set[str] = set()
    in_report = False
    listed: set[str] | None = None
    for raw in lines:
        text = raw.strip()
        if listed is not None:
            if raw.startswith('    ') and text:
                listed.add(text)
                flags.append(True)
                continue
            if failed <= listed:
                in_report, counts, failed = False, {'ok': 0, 'FAILED': 0, 'ignored': 0}, set()
            listed = None
        if in_report:
            s = SUMMARY.match(text)
            if (s and (int(s['passed']), int(s['failed']), int(s['ignored'])) == (
                    counts['ok'], counts['FAILED'], counts['ignored'])) or CARGO_BINARY.match(raw):
                in_report, counts, failed = False, {'ok': 0, 'FAILED': 0, 'ignored': 0}, set()
                flags.append(False)
                continue
            if text == 'failures:':
                listed = set()
            flags.append(True)
            continue
        if SUMMARY.match(text) or RUNNING.match(text) or CARGO_BINARY.match(raw):
            counts, failed = {'ok': 0, 'FAILED': 0, 'ignored': 0}, set()
        elif text == 'failures:' and counts['FAILED'] > 0:
            in_report, listed = True, set()
            flags.append(True)
            continue
        elif m := LINE.match(text):
            counts[m['result']] += 1
            if m['result'] == 'FAILED':
                failed.add(TEST_MODE.sub('', m['name']).strip())
        flags.append(False)
    return flags


def results(log: str) -> list[dict]:
    """The AC-mapped result rows of a libtest log: one per TEST id in the name of each result line. A FAILED result line
    gives its FAIL rows wherever it stands; an ok or ignored line inside a block's failure report (`in_failure_report`)
    gives no row, as the captured output of a failing test is its own text, a nested run it printed included. So the
    FAIL rows are those of every result line, and the others a subset of them (M4L3-203, LOW6-R-100, CR-059 rule 7)."""
    out = []
    lines = log.splitlines()
    for line, inside in zip(lines, in_failure_report(lines)):
        m = LINE.match(line.strip())
        if not m or (inside and m['result'] != 'FAILED'):
            continue
        name = m['name']
        for req, num in sorted(set(TEST_ID.findall(name))):
            row = {'schema_version': '1.0', 'test_id': f'TEST-{req}-{num}', 'name': name, 'status': STATUS[m['result']]}
            # libtest prints the #[ignore] reason after a comma; retain it so another check's deliberate exclusion
            # (notably TEST-005-06, executed by deployment) is explicit without changing its status or AC binding.
            tail = line.strip()[m.end():].strip()
            if m['result'] == 'ignored' and tail.startswith(',') and tail[1:].strip():
                row['detail'] = tail[1:].strip()[:4096]
            out.append(row)
    return out


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--log', type=Path, required=True)
    p.add_argument('--out', type=Path)
    p.add_argument('--check-stdout', action='store_true',
                   help='Fail if libtest stdout contains non-libtest lines or lost result lines (M3R-1001 fd-1 guard). '
                        'Meant for the log of a passing run; on a failing log its findings may be the failure itself '
                        '(M4L3-204).')
    a = p.parse_args(argv)
    if a.out is None and not a.check_stdout:
        p.error('at least one of --out or --check-stdout is required')
    try:
        text = a.log.read_text(encoding='utf-8', errors='replace')
    except OSError as exc:
        print(f'test_results: cannot read {a.log}: {exc}', file=sys.stderr)
        return 1
    if a.out is not None:
        lines = results(text)
        with a.out.open('a', encoding='utf-8') as f:
            for item in lines:
                f.write(json.dumps(item, ensure_ascii=False) + '\n')
        print(f'test_results: {len(lines)} AC-mapped results -> {a.out}', file=sys.stderr)
    if a.check_stdout:
        problems = check_stdout(text)
        if problems:
            if failing_log(text):
                print(f'test_results: {FAILING_LOG_NOTE}', file=sys.stderr)
            for problem in problems[:20]:
                print(f'test_results: {problem}', file=sys.stderr)
            if len(problems) > 20:
                print(f'test_results: ... and {len(problems) - 20} more stdout issues', file=sys.stderr)
            return 1
    return 0

if __name__ == '__main__':
    sys.exit(main())
