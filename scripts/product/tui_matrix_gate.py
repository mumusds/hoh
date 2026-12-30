#!/usr/bin/env python3
"""Fail unless every AC-015-02, last-column, corpus and clause path test passed and finished against the platform manifest.

The four path ids are the manifest's. The libtest name for `ssh-tmux` is
`test_015_02_ssh_tmux`. Each path test appends one record per finished variant
to the record file (`HOH_TUI_MATRIX_RECORD`): the path, whether tmux's mouse was
on, the cases that reached their end, and the clauses that were not applicable
there with the reason and the delivery row. This gate requires a record for
every variant (tmux and SSH in tmux twice: tmux mouse off and on), every case
that variant requires, and not-applicable clauses that equal the manifest's for
that path; it prints those clauses. The last-column tests (`test_015_01_<path>`,
CR-048 decision 2 proof 2 and CR048-001) append one record per terminal width to
the same file: the manifest names the widths and cases of every path, this gate
lists them again, and both must agree with what was recorded. The corpus tests
(`test_015_01_corpus_<path>`, DC-T07S4B2-STEP2 Amendment 3) append one record a
path: every item of the terminal-width corpus drawn and judged, once, and none
found wrong. The report tests (`test_015_01_reports_<path>`, its Amendment 5), on
the tmux paths, append one record per terminal width: tmux's own report behind
the cluster of every last-column case. The table tests (`test_015_01_tables_<path>`) require one record per
path with every synthetic disagreement and its control. The S3 clauses (`test_015_01_<clause>_<path>`,
keyboard/clauses.rs) append one record per clause: path, clause, and that clause as its
only case, with no width and no tmux mouse; the manifest names the same clauses on every
path. The log's one summary has every test of the matrix passed, none ignored and none
filtered out. A missing path, test, variant, width, case or clause, a smaller count, an
item judged twice, a skipped clause or a second record for the same path and clause is a
non-zero exit, and so is a record that is not one of the six kinds (`parts`).
This is a diagnostic for the tui-pty check, not an acceptance seal.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

# Manifest path id -> libtest function. A hyphen is not a Rust identifier.
REQUIRED = (
    ("direct", "test_015_02_direct"),
    ("ssh", "test_015_02_ssh"),
    ("tmux", "test_015_02_tmux"),
    ("ssh-tmux", "test_015_02_ssh_tmux"),
)

# The last column and the exact fit, on the same four paths (crates/hoh-app/tests/keyboard/width.rs).
WIDTH_REQUIRED = (
    ("direct", "test_015_01_direct"),
    ("ssh", "test_015_01_ssh"),
    ("tmux", "test_015_01_tmux"),
    ("ssh-tmux", "test_015_01_ssh_tmux"),
)
WIDTH_COLUMNS = (80, 120, 180)
WIDTH_CASES = (
    "last-column",
    "last-column-end",
    "exact-fit-eligible-2",
    "exact-fit-safe-2",
    "exact-fit-safe-4",
    "one-over-safe-2",
    "one-over-safe-4",
    "last-column-ruler",
    "last-column-end-ruler",
    "exact-fit-eligible-2-ruler",
    "exact-fit-safe-2-ruler",
    "exact-fit-safe-4-ruler",
    "one-over-safe-2-ruler",
    "one-over-safe-4-ruler",
    "cursor-eligible-2",
    "cursor-safe-2",
    "cursor-safe-4",
    "narrow-safe-4",
)

# The whole terminal-width corpus, on the same four paths (crates/hoh-app/tests/keyboard/corpus.rs). The count is
# tests/fixtures/terminal-width/corpus.json's, listed here independently.
CORPUS_REQUIRED = (
    ("direct", "test_015_01_corpus_direct"),
    ("ssh", "test_015_01_corpus_ssh"),
    ("tmux", "test_015_01_corpus_tmux"),
    ("ssh-tmux", "test_015_01_corpus_ssh_tmux"),
)
CORPUS_ITEMS = 158821
# The items of it drawn as themselves and two or four columns wide (122,757 and 275 of the four committed tables): each is
# drawn a second time to end at the screen's last column, its ruler in a slot of its own (CR048-001).
EXACT_FIT_ITEMS = 123032

# tmux's own report behind the cluster of the same cases, on the paths that have a tmux
# (crates/hoh-app/tests/keyboard/pane_report.rs); the composer's cases have none.
REPORTS_REQUIRED = (
    ("tmux", "test_015_01_reports_tmux"),
    ("ssh-tmux", "test_015_01_reports_ssh_tmux"),
)
REPORT_CASES = tuple(case for case in WIDTH_CASES if not case.startswith(("cursor-", "narrow-")))

# AC-015-01 clauses outside the last column (keyboard/clauses.rs). The libtest suffix
# replaces a hyphen: ssh-tmux is test_015_01_<clause>_ssh_tmux.
CLAUSES = (
    "docs03",
    "paste_two_crlf",
    "backspace_wide",
    "submit_bytes",
    "move_resize",
    "panic_exit",
    "stty_while_alive",
)
CLAUSE_PATHS = (
    ("direct", "direct"),
    ("ssh", "ssh"),
    ("tmux", "tmux"),
    ("ssh-tmux", "ssh_tmux"),
)

TABLE_CASES = ("tables-missing", "tables-path-span", "tables-platform-span", "tables-unsafe-layer")

# A record belongs to exactly one part (see `parts`).
KINDS = (("tables", "table_cases"), ("keyboard", "tmux_mouse"), ("width", "width_columns"), ("corpus", "corpus"), ("reports", "pane_reports"),
         ("clause", "clause"))

# (path, tmux mouse on) for every variant the matrix must finish.
VARIANTS = (
    ("direct", False),
    ("ssh", False),
    ("tmux", False),
    ("tmux", True),
    ("ssh-tmux", False),
    ("ssh-tmux", True),
)

# The keyboard set (crates/hoh-app/tests/keyboard/transport.rs CASES), listed here independently.
KEYBOARD = (
    "multiline",
    "shift-enter",
    "escape-timing",
    "layers",
    "history",
    "noops",
    "rearm",
    "palette-cancel",
    "detach-cancel",
    "ctrl-c",
    "armed-list",
    "rejected-paste",
    "rejected-history",
    "bounded-paste",
)
# The raw SGR clauses, written into the application PTY: the direct path.
SGR = (
    "sgr-coordinate-300",
    "sgr-truncated-x10",
    "sgr-bounded",
    "sgr-split-after-csi",
    "sgr-winch-stream",
)
# tmux capturing the mouse: the tmux paths with tmux's mouse on.
MOUSE_CAPTURE = "mouse-capture-exit-pairing"


def required_cases(path_id: str, mouse: bool) -> tuple[str, ...]:
    cases = KEYBOARD
    if path_id == "direct":
        cases += SGR
    if mouse:
        cases += (MOUSE_CAPTURE,)
    return cases


def na_key(mouse: bool) -> str:
    return "mouse_on_not_applicable" if mouse else "not_applicable"


def missing(log: str, manifest: dict, records: list[dict] | None = None) -> list[str]:
    """Paths, tests, variants or cases that were not shown to run. Empty only when all did."""
    problems: list[str] = []
    paths = manifest.get("paths")
    if not isinstance(paths, dict):
        return ["platform manifest has no paths object"]
    for path_id, test_name in REQUIRED:
        entry = paths.get(path_id)
        if not isinstance(entry, dict):
            problems.append(f"manifest missing path {path_id}")
            continue
        delivery = entry.get("delivery")
        if not isinstance(delivery, list) or not delivery:
            problems.append(f"path {path_id} has no delivery table")
        passed = re.search(rf"^test {re.escape(test_name)} \.\.\. ok\b", log, re.MULTILINE)
        if passed is None:
            problems.append(f"{test_name} did not pass")
    for path_id, mouse in VARIANTS:
        label = f"{path_id} (tmux mouse {'on' if mouse else 'off'})"
        found = [r for r in records or [] if r.get("path") == path_id and r.get("tmux_mouse") is mouse]
        if not found:
            problems.append(f"{label}: no finished-variant record")
            continue
        record = found[-1]
        cases = record.get("cases")
        if not isinstance(cases, list):
            problems.append(f"{label}: record has no case list")
            continue
        absent = [c for c in required_cases(path_id, mouse) if c not in cases]
        if absent:
            problems.append(f"{label}: cases not finished {absent}")
        entry = paths.get(path_id) if isinstance(paths.get(path_id), dict) else {}
        want = entry.get(na_key(mouse), [])
        if record.get("not_applicable") != want:
            problems.append(
                f"{label}: not applicable {record.get('not_applicable')!r}, manifest {na_key(mouse)} {want!r}"
            )
    return problems


def missing_widths(log: str, manifest: dict, records: list[dict] | None = None) -> list[str]:
    """Paths, widths or last-column cases that were not shown to run."""
    problems: list[str] = []
    paths = manifest.get("paths")
    if not isinstance(paths, dict):
        return ["platform manifest has no paths object"]
    want = {"columns": list(WIDTH_COLUMNS), "cases": list(WIDTH_CASES)}
    for path_id, test_name in WIDTH_REQUIRED:
        entry = paths.get(path_id) if isinstance(paths.get(path_id), dict) else {}
        if entry.get("last_column") != want:
            problems.append(f"path {path_id}: manifest last_column {entry.get('last_column')!r}, required {want!r}")
        if re.search(rf"^test {re.escape(test_name)} \.\.\. ok\b", log, re.MULTILINE) is None:
            problems.append(f"{test_name} did not pass")
        for columns in WIDTH_COLUMNS:
            label = f"{path_id} at {columns} columns"
            found = [r for r in records or [] if r.get("path") == path_id and r.get("width_columns") == columns]
            if not found:
                problems.append(f"{label}: no last-column record")
                continue
            cases = found[-1].get("cases")
            absent = [c for c in WIDTH_CASES if not isinstance(cases, list) or c not in cases]
            if absent:
                problems.append(f"{label}: cases not finished {absent}")
    return problems


def missing_corpus(log: str, manifest: dict, records: list[dict] | None = None) -> list[str]:
    """Paths on which the corpus was not shown to be drawn and judged whole, each item once and none found wrong."""
    problems: list[str] = []
    paths = manifest.get("paths")
    if not isinstance(paths, dict):
        return ["platform manifest has no paths object"]
    want = {"items": CORPUS_ITEMS}
    for path_id, test_name in CORPUS_REQUIRED:
        entry = paths.get(path_id) if isinstance(paths.get(path_id), dict) else {}
        if entry.get("corpus") != want:
            problems.append(f"path {path_id}: manifest corpus {entry.get('corpus')!r}, required {want!r}")
        if re.search(rf"^test {re.escape(test_name)} \.\.\. ok\b", log, re.MULTILINE) is None:
            problems.append(f"{test_name} did not pass")
        found = [r["corpus"] for r in records or [] if r.get("path") == path_id and isinstance(r.get("corpus"), dict)]
        if len(found) != 1:
            problems.append(f"{path_id}: {len(found)} corpus records, exactly one required")
            continue
        for name in ("items", "drawn", "judged", "unique"):
            if type(found[0].get(name)) is not int or found[0][name] != CORPUS_ITEMS:
                problems.append(f"{path_id}: corpus {name} {found[0].get(name)!r}, required {CORPUS_ITEMS}")
        fit = [r["exact_fit"] for r in records or [] if r.get("path") == path_id and isinstance(r.get("exact_fit"), dict)]
        for name in ("planned", "drawn", "rulers", "judged"):
            seen = fit[0].get(name) if len(fit) == 1 else None
            if type(seen) is not int or seen != EXACT_FIT_ITEMS:
                problems.append(f"{path_id}: exact fit {name} {seen!r}, required {EXACT_FIT_ITEMS}")
        findings, seconds = found[0].get("findings"), found[0].get("seconds")
        if type(findings) is not int or findings != 0:
            problems.append(f"{path_id}: corpus findings {findings!r}, required 0")
        if type(seconds) not in (int, float) or not seconds > 0:
            problems.append(f"{path_id}: corpus seconds {seconds!r}, a time required")
    return problems


def incomplete(log: str) -> list[str]:
    """Why the run is not whole: most of the matrix's tests have no line of their own above, the summary counts them all."""
    summaries = re.findall(r"^test result: .*$", log, re.MULTILINE)
    whole = r"test result: ok\. [1-9]\d* passed; 0 failed; 0 ignored; \d+ measured; 0 filtered out(; finished in .*)?"
    if len(summaries) == 1 and re.fullmatch(whole, summaries[0]):
        return []
    return [f"one summary with every test passed, none ignored or filtered out is required: {summaries!r}"]


def missing_reports(log: str, manifest: dict, records: list[dict] | None = None) -> list[str]:
    """tmux paths, widths or cases for which tmux's own report behind the cluster was not shown to be judged."""
    problems: list[str] = []
    paths = manifest.get("paths")
    if not isinstance(paths, dict):
        return ["platform manifest has no paths object"]
    want = {"columns": list(WIDTH_COLUMNS), "cases": list(REPORT_CASES)}
    for path_id, test_name in REPORTS_REQUIRED:
        entry = paths.get(path_id) if isinstance(paths.get(path_id), dict) else {}
        if entry.get("pane_reports") != want:
            problems.append(f"path {path_id}: manifest pane_reports {entry.get('pane_reports')!r}, required {want!r}")
        if re.search(rf"^test {re.escape(test_name)} \.\.\. ok\b", log, re.MULTILINE) is None:
            problems.append(f"{test_name} did not pass")
        own = [r["pane_reports"] for r in records or [] if r.get("path") == path_id and isinstance(r.get("pane_reports"), dict)]
        for columns in WIDTH_COLUMNS:
            label = f"{path_id} at {columns} columns"
            found = [r for r in own if r.get("columns") == columns]
            if len(found) != 1:
                problems.append(f"{label}: {len(found)} records of tmux's reports, exactly one required")
                continue
            cases = found[0].get("cases")
            absent = [c for c in REPORT_CASES if not isinstance(cases, list) or c not in cases]
            if absent:
                problems.append(f"{label}: tmux's reports not finished {absent}")
    return problems


def clause_test_name(clause: str, suffix: str) -> str:
    return f"test_015_01_{clause}_{suffix}"


def result_lines(log: str, name: str) -> list[str]:
    return re.findall(rf"^test {re.escape(name)} \.\.\. .*$", log, re.MULTILINE)


def missing_tables(log: str, manifest: dict, records: list[dict]) -> list[str]:
    """One successful test and exactly the complete set of comparisons per path."""
    problems = []
    paths = manifest.get("paths")
    if not isinstance(paths, dict):
        return ["platform manifest has no paths object"]
    for path, suffix in CLAUSE_PATHS:
        name = f"test_015_01_tables_{suffix}"
        if result_lines(log, name) != [f"test {name} ... ok"]:
            problems.append(f"{name} must pass exactly once")
        entry = paths.get(path)
        if not isinstance(entry, dict) or entry.get("table_cases") != list(TABLE_CASES):
            problems.append(f"{path}: manifest table cases must equal {TABLE_CASES}")
        found = [r for r in records if r.get("path") == path]
        if found != [{"path": path, "table_cases": list(TABLE_CASES)}]:
            problems.append(f"{path}: table cases must finish exactly once in order {TABLE_CASES}")
    return problems


def parts(records: list) -> tuple[dict[str, list[dict]], list[str]]:
    """The records of each part, and a problem for each record that is of no part, of several, or of no path of the matrix.
    The only place where a record is told to belong to a part."""
    sorted_: dict[str, list[dict]] = {part: [] for part, _key in KINDS}
    problems: list[str] = []
    known = [path_id for path_id, _suffix in CLAUSE_PATHS]
    for record in records:
        kinds = [part for part, key in KINDS if isinstance(record, dict) and key in record]
        if len(kinds) != 1:
            problems.append(f"a record of {' and '.join(kinds) or 'no part'}: {record!r}"[:300])
        elif record.get("path") not in known:
            problems.append(f"a {kinds[0]} record of path {record.get('path')!r}, not of the matrix")
        else:
            sorted_[kinds[0]].append(record)
    return sorted_, problems


def missing_clauses(log: str, manifest: dict, records: list[dict] | None = None) -> list[str]:
    """Clauses that did not pass, were skipped, or were recorded twice or not at all, and records of none."""
    problems: list[str] = []
    paths = manifest.get("paths")
    if not isinstance(paths, dict):
        return ["platform manifest has no paths object"]
    seen: dict[tuple[str, str], int] = {}
    for record in records or []:
        path_id, clause = record.get("path"), record.get("clause")
        if clause not in CLAUSES or path_id not in [known for known, _suffix in CLAUSE_PATHS]:
            problems.append(f"{path_id!r} {clause!r}: a record of no clause of the matrix")
            continue
        seen[(path_id, clause)] = seen.get((path_id, clause), 0) + 1
        if record.get("skipped", False) is not False:
            problems.append(f"{path_id} {clause}: skipped record")
        if record.get("cases") != [clause]:
            problems.append(f"{path_id} {clause}: record cases {record.get('cases')!r}, required {[clause]!r}")
        other = sorted(set(record) - {"path", "clause", "cases", "skipped"})
        if other:
            problems.append(f"{path_id} {clause}: record with {other}, no part of a clause record")
    want = list(CLAUSES)
    for path_id, suffix in CLAUSE_PATHS:
        entry = paths.get(path_id) if isinstance(paths.get(path_id), dict) else {}
        if entry.get("clauses") != want:
            problems.append(f"path {path_id}: manifest clauses {entry.get('clauses')!r}, required {want!r}")
        for clause in CLAUSES:
            name = clause_test_name(clause, suffix)
            hits = result_lines(log, name)
            if len(hits) == 0:
                problems.append(f"{name} did not pass")
            elif len(hits) > 1:
                problems.append(f"{name} duplicate result")
            elif "ignored" in hits[0]:
                problems.append(f"{name} was skipped")
            elif hits[0] != f"test {name} ... ok":
                problems.append(f"{name} did not pass")
            count = seen.get((path_id, clause), 0)
            if count == 0:
                problems.append(f"{path_id} {clause}: no clause record")
            elif count > 1:
                problems.append(f"{path_id} {clause}: duplicate clause record")
    return problems


def not_applicable_lines(records: list[dict]) -> list[str]:
    lines = []
    for record in records:
        for item in record.get("not_applicable") or []:
            row = item.get("delivery_row") or {}
            lines.append(
                f"{record.get('path')} (tmux mouse {'on' if record.get('tmux_mouse') else 'off'}): "
                f"not applicable: {item.get('clause')}; {item.get('reason')} "
                f"[delivery {row.get('sent')} -> {row.get('received')}]"
            )
    return lines


def read_records(path: Path | None) -> list:
    if path is None or not path.is_file():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--record", type=Path, required=True)
    args = parser.parse_args(argv)
    log = args.log.read_text(encoding="utf-8", errors="replace")
    manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    records = read_records(args.record)
    of, problems = parts(records)
    for line in not_applicable_lines(of["keyboard"]):
        print(f"tui_matrix: {line}", file=sys.stderr)
    problems += incomplete(log)
    problems += missing(log, manifest, of["keyboard"])
    problems += missing_widths(log, manifest, of["width"])
    problems += missing_tables(log, manifest, of["tables"])
    problems += missing_corpus(log, manifest, of["corpus"])
    problems += missing_reports(log, manifest, of["reports"])
    problems += missing_clauses(log, manifest, of["clause"])
    if problems:
        for problem in problems:
            print(f"tui_matrix: {problem}", file=sys.stderr)
        return 1
    print(
        f"tui_matrix: {len(REQUIRED) + len(WIDTH_REQUIRED) + len(CORPUS_REQUIRED) + len(REPORTS_REQUIRED) + len(CLAUSE_PATHS)} path tests passed, "
        f"{len(VARIANTS)} variants finished, the last column at {len(WIDTH_COLUMNS)} widths on "
        f"{len(WIDTH_REQUIRED)} paths, {CORPUS_ITEMS} corpus items on {len(CORPUS_REQUIRED)} paths, "
        f"tmux's own reports on {len(REPORTS_REQUIRED)}, "
        f"{len(TABLE_CASES)} table comparisons on {len(CLAUSE_PATHS)} paths, "
        f"{len(CLAUSES)} clauses on {len(CLAUSE_PATHS)} paths",
        file=sys.stderr,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
