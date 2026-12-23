#!/usr/bin/env python3
"""Fail unless every AC-015-02 and last-column path test passed and every variant finished against the platform manifest.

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
lists them again, and both must agree with what was recorded. A missing path,
test, variant, width or case is a non-zero exit. This is a diagnostic for the tui-pty check, not an acceptance seal.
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


def read_records(path: Path | None) -> list[dict]:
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
    for line in not_applicable_lines(records):
        print(f"tui_matrix: {line}", file=sys.stderr)
    problems = missing(log, manifest, records) + missing_widths(log, manifest, records)
    if problems:
        for problem in problems:
            print(f"tui_matrix: {problem}", file=sys.stderr)
        return 1
    print(
        f"tui_matrix: {len(REQUIRED) + len(WIDTH_REQUIRED)} path tests passed, {len(VARIANTS)} variants finished, "
        f"the last column at {len(WIDTH_COLUMNS)} widths on {len(WIDTH_REQUIRED)} paths",
        file=sys.stderr,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
