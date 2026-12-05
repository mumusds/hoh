#!/usr/bin/env python3
"""Fail unless every AC-015-02 path test actually ran against the platform manifest.

The four path ids are the manifest's. The libtest name for `ssh-tmux` is
`test_015_02_ssh_tmux`. A missing path or a test that did not execute is a
non-zero exit. This is a diagnostic for the tui-pty check, not an acceptance seal.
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


def missing(log: str, manifest: dict) -> list[str]:
    """Paths or tests that were not actually executed. Empty only when all four ran."""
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
        executed = re.search(
            rf"^test {re.escape(test_name)} \.\.\. (?:ok|FAILED)\b",
            log,
            re.MULTILINE,
        )
        if executed is None:
            problems.append(f"{test_name} did not execute")
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, required=True)
    args = parser.parse_args(argv)
    log = args.log.read_text(encoding="utf-8", errors="replace")
    manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    problems = missing(log, manifest)
    if problems:
        for problem in problems:
            print(f"tui_matrix: {problem}", file=sys.stderr)
        return 1
    print(f"tui_matrix: {len(REQUIRED)} path tests executed", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
