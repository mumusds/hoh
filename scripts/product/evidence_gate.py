#!/usr/bin/env python3
"""The gate of the records that the cases of TEST-015-01..04 and TEST-016-01..04 leave (T07AU-R-015, T08AU-R-005).

A case writes `<evidence>/<test-015-01 ...>/<path or view>/<case>/record.json` when it reached its end, with its raw files
beside it and the record's own digest in `record.sha256` (crates/hoh-app/tests/keyboard/evidence.rs). The check that owns a
TEST in contracts/acceptance-scenarios.json calls this after its tests:

    evidence_gate.py --check tui-pty --evidence "$HOH_EVIDENCE_DIR" --log <cargo stdout> [--log ...]

Refused: a record that is missing, empty, cut, incomplete or changed after its digest was made, a file of it that is, an
assertion that is not ok, a case that failed or was left half written. The list (tests/fixtures/tui-evidence/required.json)
names each case with the test function that writes it and the least it holds, and is held against the run both ways: a case or
a function the list does not know is refused, and so is a listed one that did not run. `not_recorded` names the functions
that leave no record, each with its reason. No file may hold what looks like a token's header.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LIST = ROOT / "tests/fixtures/tui-evidence/required.json"
SCENARIOS = ROOT / "contracts/acceptance-scenarios.json"
TESTS = tuple(f"TEST-{req}-{n:02}" for req in ("015", "016") for n in range(1, 5))
KEYS = {"test", "path", "case", "source", "inputs", "actions", "assertions", "files"}
SOURCES = {"product", "fixture", "stub", "live"}
RAN = re.compile(r"^test (?P<name>\S+) \.\.\. (?P<result>ok|FAILED|ignored)")
NAMED = re.compile(r"(?:^|_)test_(015|016)_(0[1-4])_")
SECRETS = re.compile(rb"x-hoh-token|authorization\s*:|bearer\s+[a-z0-9]", re.IGNORECASE)
# What the records of one check may take together.
MOST_BYTES = 150 << 20


def owners(path: Path = SCENARIOS) -> dict[str, str]:
    """Each TEST of these with the check the contract gives it."""
    found: dict[str, str] = {}

    def walk(node: object) -> None:
        if isinstance(node, dict):
            if node.get("id") in TESTS and isinstance(node.get("check_id"), str):
                found[node["id"]] = node["check_id"]
            node = list(node.values())
        if isinstance(node, list):
            for one in node:
                walk(one)

    walk(json.loads(path.read_text(encoding="utf-8")))
    if set(found) != set(TESTS):
        raise ValueError(f"{path.name} names no check for {sorted(set(TESTS) - set(found))}")
    return found


def results(logs: list[str]) -> dict[str, set[str]]:
    """The test functions of these TESTs that the logs name, without their modules, each with what became of it."""
    seen: dict[str, set[str]] = {}
    for line in "\n".join(logs).splitlines():
        ran = RAN.match(line)
        if ran and NAMED.search(name := ran["name"].rsplit("::", 1)[-1]):
            seen.setdefault(name, set()).add(ran["result"])
    return seen


def test_of(function: str) -> str:
    named = NAMED.search(function)
    return f"TEST-{named[1]}-{named[2]}" if named else ""


def told(what: str) -> str:
    """An assertion's text without the number of the action it came after."""
    return re.sub(r"^#\d+ ", "", what)


def judge_record(place: Path, name: str, least: dict) -> list[str]:
    """What is wrong with the record of case `name` in the directory `place`."""
    if (place / "failed.json").exists():
        return ["the case failed: it left failed.json"]
    at = place / "record.json"
    if not at.is_file():
        return ["there is no record.json"]
    raw = at.read_bytes()
    if not raw:
        return ["record.json is empty"]
    sidecar = place / "record.sha256"
    noted = sidecar.read_text(encoding="utf-8", errors="replace").strip() if sidecar.is_file() else ""
    if noted != hashlib.sha256(raw).hexdigest():
        reason = "" if sidecar.is_file() else "there is no record.sha256: "
        return [reason + "record.json is not the one its record.sha256 was made of"]
    try:
        record = json.loads(raw)
    except ValueError as error:
        return [f"record.json is not whole: {error}"]
    if not isinstance(record, dict) or set(record) != KEYS:
        return [f"record.json does not have exactly the keys {sorted(KEYS)}"]
    test, path, case = name.split("/")
    problems = []
    if [str(record["test"]).lower(), record["path"], record["case"]] != [test, path, case]:
        problems.append("the record names another case")
    if record["source"] not in SOURCES or record["source"] != least["source"]:
        problems.append(f"its source is {record['source']!r}, not {least['source']!r}")
    for key in ("inputs", "actions", "assertions", "files"):
        if not isinstance(record[key], list):
            return [*problems, f"{key} is no list"]
    for key in ("inputs", "actions"):
        if len(record[key]) < least[key]:
            problems.append(f"{len(record[key])} {key}, the list has {least[key]}")
        if record["source"] == "product" and not record[key]:
            problems.append(f"a case of the product without {key}")
    if not record["inputs"] and not record["actions"]:
        problems.append("neither an input nor an action")
    kinds = set()
    for one in record["assertions"]:
        if not isinstance(one, dict) or set(one) != {"what", "expected", "seen", "ok"} or not one["what"]:
            problems.append(f"an assertion is not whole: {str(one)[:120]}")
        elif one["ok"] is not True:
            problems.append(f"an assertion is not ok: {one['what'][:120]}")
        else:
            kinds.add(told(one["what"]))
    if not kinds or len(kinds) < least["assertions"]:
        problems.append(f"{len(kinds)} different assertions, the list has {least['assertions']}")
    return problems + judge_files(place, record["files"], least["files"])


def judge_files(place: Path, files: list, wanted: list[str]) -> list[str]:
    problems = []
    names = set()
    for one in files:
        if not isinstance(one, dict) or set(one) != {"name", "sha256", "bytes"}:
            problems.append(f"a file's entry is not whole: {str(one)[:120]}")
            continue
        name = str(one["name"])
        names.add(name)
        at = place / name
        if Path(name).name != name or not at.is_file() or at.is_symlink():
            problems.append(f"{name} is missing")
            continue
        raw = at.read_bytes()
        if len(raw) != one["bytes"] or hashlib.sha256(raw).hexdigest() != one["sha256"]:
            problems.append(f"{name} was changed after its digest was made")
        elif not raw and name in wanted:
            problems.append(f"{name} is empty")
        elif name.endswith(".json"):
            problems += judge_json(name, raw)
    problems += [f"{name} is not in the record" for name in sorted(set(wanted) - names)]
    there = {one.name for one in place.iterdir()} - {"record.json", "record.sha256"}
    problems += [f"{name} is there, but not in the record" for name in sorted(there - names)]
    return problems


def judge_json(name: str, raw: bytes) -> list[str]:
    try:
        value = json.loads(raw)
    except ValueError as error:
        return [f"{name} is no JSON: {error}"]
    if name != "action.json":
        return []
    # AC-016-01: each action with the screens before and after it and the exact commands it made, also when none.
    for key in ("screen_before", "screen_after"):
        rows = value.get(key)
        if not isinstance(rows, list) or not any(isinstance(row, str) and row.strip() for row in rows):
            return [f"{name} has no {key}"]
    if not all(isinstance(value.get(key), list) for key in ("posts", "commands")):
        return [f"{name} does not say which commands the action made"]
    return []


def gate(check: str, evidence: Path, logs: list[str], required: dict, owned: dict[str, str]) -> list[str]:
    """Everything that is wrong; empty when the check's records are all there and as they were written."""
    mine = {test for test, owner in owned.items() if owner == check}
    if not mine:
        return [f"no TEST of these belongs to the check {check}"]
    cases = {name: one for name, one in required["cases"].items() if test_of(one["by"]) in mine}
    excused = {name: why for name, why in required["not_recorded"].items() if test_of(name) in mine}
    problems = [f"{name}: listed as not recorded without a reason" for name, why in excused.items() if not why.strip()]
    ran = {name: got for name, got in results(logs).items() if test_of(name) in mine}
    writers = {one["by"] for one in cases.values()}
    problems += [f"{name}: both listed and excused" for name in sorted(writers & set(excused))]
    problems += [f"{name}: ran, but the list does not know it" for name in sorted(set(ran) - writers - set(excused))]
    for name in sorted(writers | set(excused)):
        if ran.get(name) != {"ok"}:
            problems.append(f"{name}: listed, but it did not run and pass: {sorted(ran.get(name, {'not run'}))}")
    for test in mine - {test_of(name) for name in writers}:
        problems.append(f"{test}: the list has no case of it")
    found: set[str] = set()
    total = 0
    for test in sorted(mine):
        top = evidence / test.lower()
        for at in sorted(top.rglob("*")) if top.is_dir() else []:
            deep = at.relative_to(evidence).as_posix()
            level = deep.count("/")
            if level == 2 and at.is_dir():
                found.add(deep)
            elif level < 2 and not at.is_dir() or level > 3 or at.is_symlink():
                problems.append(f"{deep}: nothing of the records' layout")
            if at.is_file():
                raw = at.read_bytes()
                total += len(raw)
                if SECRETS.search(raw):
                    problems.append(f"{deep}: holds what looks like a token's header")
    problems += [f"{name}: a case the list does not know" for name in sorted(found - set(cases))]
    for name, least in sorted(cases.items()):
        wrong = judge_record(evidence / name, name, least) if name in found else ["no record"]
        problems += [f"{name}: {one}" for one in wrong]
    if total > MOST_BYTES:
        problems.append(f"the records take {total} bytes, over {MOST_BYTES}")
    if not problems:
        print(f"evidence gate: {check}: {len(cases)} records of {len(writers)} tests, {total} bytes", file=sys.stderr)
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", required=True)
    parser.add_argument("--evidence", required=True, type=Path)
    parser.add_argument("--log", required=True, action="append", type=Path)
    parser.add_argument("--list", default=LIST, type=Path)
    args = parser.parse_args(argv)
    try:
        logs = [log.read_text(encoding="utf-8", errors="replace") for log in args.log]
        problems = gate(args.check, args.evidence, logs, json.loads(args.list.read_text(encoding="utf-8")), owners())
    except (OSError, ValueError, KeyError, TypeError) as error:
        problems = [f"cannot judge: {type(error).__name__}: {error}"]
    for one in problems:
        print(f"evidence gate: {args.check}: {one}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
