"""The gate of the records of TEST-015-01..04 and TEST-016-01..04 (T07AU-R-015, T08AU-R-005; ruling E7)."""

from __future__ import annotations

import contextlib
import copy
import hashlib
import importlib.util
import io
import json
import re
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CLIENT = ROOT / "crates/hoh-client/src/tui"
TREE = ROOT / "crates/hoh-app/tests"


def load_gate():
    path = ROOT / "scripts/product/evidence_gate.py"
    spec = importlib.util.spec_from_file_location("evidence_gate", path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


GATE = load_gate()
OWNED = {test: ("unit" if test in ("TEST-016-02", "TEST-016-04") else "tui-pty") for test in GATE.TESTS} | {
    "TEST-015-03": "integration"
}
MADE = "test-016-01/views/team"
WRITER = "test_016_01_walk"
RULE = "test-016-01/rule/ticks"


def required() -> dict:
    return {
        "cases": {
            MADE: {"by": WRITER, "source": "product", "inputs": 1, "actions": 1, "assertions": 2, "files": ["action.json", "a.pty.bin"]},
            RULE: {"by": "test_016_01_ticks", "source": "fixture", "inputs": 1, "actions": 0, "assertions": 1, "files": []},
        },
        "not_recorded": {},
    }


def action() -> dict:
    return {"id": "team", "screen_before": ["a"], "screen_after": ["b"], "posts": [], "commands": []}


class EvidenceGateTest(unittest.TestCase):
    def setUp(self) -> None:
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.root = Path(held.name)
        self.required = required()
        self.log = f"running 2 tests\ntest {WRITER} ... ok\ntest keyboard::s3b::test_016_01_ticks ... ok\n"
        assertion = {"what": "#1 draft", "expected": '"a"', "seen": '"a"', "ok": True}
        self.record = {
            "test": "TEST-016-01", "path": "views", "case": "team", "source": "product", "inputs": ["state"],
            "actions": ["keys"], "assertions": [assertion, assertion | {"what": "#1 posts"}],
        }
        self.files = {"action.json": json.dumps(action()).encode(), "a.pty.bin": b"\x1b[2J"}
        self.put(MADE, self.record, self.files)
        rule = self.record | {"path": "rule", "case": "ticks", "source": "fixture", "actions": []}
        self.put(RULE, rule, {})

    def put(self, name: str, record: dict, files: dict[str, bytes]) -> Path:
        """A record as the recorder writes it."""
        at = self.root / name
        at.mkdir(parents=True, exist_ok=True)
        entries = [{"name": n, "sha256": hashlib.sha256(b).hexdigest(), "bytes": len(b)} for n, b in files.items()]
        for file, raw in files.items():
            (at / file).write_bytes(raw)
        raw = json.dumps({**record, "files": entries}).encode()
        (at / "record.json").write_bytes(raw)
        (at / "record.sha256").write_text(hashlib.sha256(raw).hexdigest() + "\n", encoding="utf-8")
        return at

    def gate(self) -> list[str]:
        owned = OWNED | {test: "other" for test in GATE.TESTS if test not in ("TEST-016-01",) and OWNED[test] == "tui-pty"}
        with contextlib.redirect_stderr(io.StringIO()):
            return GATE.gate("tui-pty", self.root, [self.log], self.required, owned)

    def refused(self, why: str) -> None:
        problems = self.gate()
        self.assertTrue(any(why in one for one in problems), f"{why!r} is not in {problems}")

    def test_the_records_as_written_pass(self) -> None:
        self.assertEqual(self.gate(), [])

    def test_a_removed_record_is_refused(self) -> None:
        (self.root / MADE / "record.json").unlink()
        self.refused("there is no record.json")

    def test_a_missing_record_digest_is_named(self) -> None:
        (self.root / MADE / "record.sha256").unlink()
        self.refused("there is no record.sha256")

    def test_a_removed_case_is_refused(self) -> None:
        at = self.root / MADE
        for one in at.iterdir():
            one.unlink()
        at.rmdir()
        self.refused(f"{MADE}: no record")

    def test_no_evidence_at_all_is_refused(self) -> None:
        self.root = self.root / "none"
        self.refused(f"{MADE}: no record")
        self.refused(f"{RULE}: no record")

    def test_an_emptied_record_is_refused(self) -> None:
        (self.root / MADE / "record.json").write_bytes(b"")
        self.refused("record.json is empty")

    def test_a_cut_record_is_refused_also_with_a_digest_of_its_own(self) -> None:
        at = self.root / MADE
        raw = (at / "record.json").read_bytes()[:-20]
        (at / "record.json").write_bytes(raw)
        self.refused("not the one its record.sha256 was made of")
        (at / "record.sha256").write_text(hashlib.sha256(raw).hexdigest(), encoding="utf-8")
        self.refused("record.json is not whole")

    def test_a_record_changed_after_its_digest_is_refused(self) -> None:
        at = self.root / MADE / "record.json"
        at.write_text(at.read_text(encoding="utf-8").replace("keys", "kEys"), encoding="utf-8")
        self.refused("not the one its record.sha256 was made of")
        (at.parent / "record.sha256").unlink()
        self.refused("not the one its record.sha256 was made of")

    def test_a_raw_file_removed_emptied_cut_or_changed_is_refused(self) -> None:
        at = self.root / MADE / "a.pty.bin"
        for raw in (b"", b"\x1b[2", b"\x1b[3J"):
            at.write_bytes(raw)
            self.refused("a.pty.bin was changed after its digest was made")
        at.unlink()
        self.refused("a.pty.bin is missing")

    def test_an_empty_or_unrecorded_file_is_refused(self) -> None:
        self.put(MADE, self.record, self.files | {"a.pty.bin": b""})
        self.refused("a.pty.bin is empty")
        self.put(MADE, self.record, {"action.json": self.files["action.json"]})
        self.refused("a.pty.bin is not in the record")
        self.refused("a.pty.bin is there, but not in the record")

    def test_an_incomplete_record_is_refused(self) -> None:
        for key in ("inputs", "actions", "assertions", "source"):
            with self.subTest(key=key):
                self.put(MADE, {k: v for k, v in self.record.items() if k != key}, self.files)
                self.refused("does not have exactly the keys")
        self.put(MADE, self.record | {"actions": []}, self.files)
        self.refused("0 actions, the list has 1")
        self.required["cases"][MADE]["actions"] = 0
        self.refused("a case of the product without actions")
        self.put(MADE, self.record | {"inputs": [], "actions": []}, self.files)
        self.refused("0 inputs, the list has 1")
        self.refused("neither an input nor an action")
        self.put(MADE, self.record | {"assertions": self.record["assertions"][:1] * 5}, self.files)
        self.refused("1 different assertions, the list has 2")
        self.put(MADE, self.record | {"assertions": []}, self.files)
        self.refused("0 different assertions")
        self.put(MADE, self.record | {"assertions": [{"what": "x", "ok": True}]}, self.files)
        self.refused("an assertion is not whole")

    def test_an_assertion_that_is_not_ok_is_refused(self) -> None:
        for ok in (False, None, "true", 1):
            wrong = copy.deepcopy(self.record)
            wrong["assertions"][1]["ok"] = ok
            self.put(MADE, wrong, self.files)
            self.refused("an assertion is not ok: #1 posts")

    def test_another_cases_record_or_source_is_refused(self) -> None:
        self.put(MADE, self.record | {"case": "split"}, self.files)
        self.refused("the record names another case")
        for source in ("stub", "fixture", "real"):
            self.put(MADE, self.record | {"source": source}, self.files)
            self.refused(f"its source is '{source}'")

    def test_an_action_without_its_screens_or_its_commands_is_refused(self) -> None:
        for key, why in (("screen_before", "no screen_before"), ("screen_after", "no screen_after"),
                         ("posts", "which commands"), ("commands", "which commands")):
            with self.subTest(key=key):
                less = {k: v for k, v in action().items() if k != key}
                self.put(MADE, self.record, self.files | {"action.json": json.dumps(less).encode()})
                self.refused(why)
        blank = action() | {"screen_after": ["", "  "]}
        self.put(MADE, self.record, self.files | {"action.json": json.dumps(blank).encode()})
        self.refused("no screen_after")

    def test_a_case_the_list_does_not_know_is_refused(self) -> None:
        self.put("test-016-01/views/more", self.record | {"case": "more"}, self.files)
        self.refused("test-016-01/views/more: a case the list does not know")

    def test_a_function_the_list_does_not_know_is_refused(self) -> None:
        self.log += "test keyboard::test_016_01_new ... ok\n"
        self.refused("test_016_01_new: ran, but the list does not know it")

    def test_a_listed_function_that_did_not_run_or_pass_is_refused(self) -> None:
        ran = self.log
        for line in ("", f"test {WRITER} ... FAILED\n", f"test {WRITER} ... ignored\n"):
            self.log = ran.replace(f"test {WRITER} ... ok\n", line)
            self.refused(f"{WRITER}: listed, but it did not run and pass")

    def test_a_failed_or_half_written_case_is_refused(self) -> None:
        (self.root / MADE / "failed.json").write_text("{}", encoding="utf-8")
        self.refused("the case failed")
        (self.root / "test-016-01/views/.split.7.new").mkdir()
        self.refused(".split.7.new: a case the list does not know")
        (self.root / "test-016-01/loose.json").write_text("{}", encoding="utf-8")
        self.refused("loose.json: nothing of the records' layout")

    def test_an_excuse_needs_its_reason_and_its_run(self) -> None:
        self.log += "test test_016_01_new ... ok\n"
        self.required["not_recorded"] = {"test_016_01_new": "another package's"}
        self.assertEqual(self.gate(), [])
        self.required["not_recorded"] = {"test_016_01_new": " "}
        self.refused("without a reason")
        self.required["not_recorded"] = {WRITER: "why"}
        self.refused("both listed and excused")
        self.required["not_recorded"] = {"test_016_01_gone": "why"}
        self.refused("test_016_01_gone: listed, but it did not run and pass")

    def test_what_looks_like_a_tokens_header_is_refused(self) -> None:
        for raw in (b"X-HoH-Token: 1", b"\x1bauthorization: x", b"Bearer abc"):
            self.put(MADE, self.record, self.files | {"a.pty.bin": raw})
            self.refused("a token's header")

    def test_the_command_says_what_is_wrong_and_fails(self) -> None:
        log = self.root.parent / f"{self.root.name}.log"
        self.addCleanup(log.unlink)
        log.write_text("running 0 tests\n", encoding="utf-8")
        said = io.StringIO()
        with contextlib.redirect_stderr(said):
            code = GATE.main(["--check", "unit", "--evidence", str(self.root), "--log", str(log)])
            self.assertEqual(GATE.main(["--check", "unit", "--evidence", str(self.root), "--log", str(log / "no")]), 1)
        self.assertEqual(code, 1)
        self.assertIn("no record", said.getvalue())
        self.assertIn("cannot judge", said.getvalue())


class RequiredListTest(unittest.TestCase):
    """The committed list against the sources, and each check's call of the gate."""

    def setUp(self) -> None:
        self.required = json.loads(GATE.LIST.read_text(encoding="utf-8"))

    def test_the_list_has_the_functions_of_these_tests_and_no_other(self) -> None:
        owned = GATE.owners()
        sources = {
            "tui-pty": [TREE / "tui_pty.rs", TREE / "tui_matrix.rs", *sorted(TREE.glob("keyboard/**/*.rs")),
                        *sorted(TREE.glob("lifecycle/*.rs"))],
            "integration": sorted(TREE.glob("*.rs")),
            "unit": sorted((ROOT / "crates").glob("*/src/**/*.rs")),
        }
        named = set()
        for check, files in sources.items():
            text = "\n".join(path.read_text(encoding="utf-8") for path in files)
            for name in re.findall(r"(?:\bfn |clause_test!\(\s*)([a-z]\w*)", text):
                if owned.get(GATE.test_of(name)) == check:
                    named.add(name)
        listed = {one["by"] for one in self.required["cases"].values()} | set(self.required["not_recorded"])
        self.assertEqual(listed, named)

    def test_each_listed_case_asks_for_something(self) -> None:
        for name, one in self.required["cases"].items():
            with self.subTest(case=name):
                self.assertEqual(set(one), {"by", "source", "inputs", "actions", "assertions", "files"})
                self.assertEqual(name.split("/")[0], GATE.test_of(one["by"]).lower())
                self.assertGreater(one["assertions"], 0)
                self.assertIn(one["source"], GATE.SOURCES)

    def test_every_action_of_the_traversal_has_a_case_of_its_own(self) -> None:
        text = (TREE / "keyboard/s3a/s3b.rs").read_text(encoding="utf-8")
        registry = re.findall(r'^    \("([\w.]+)", "[^"]+", Part::(\w+)\),$', text, re.M)
        self.assertGreater(len(registry), 30)
        for action, part in registry:
            one = self.required["cases"].get(f"test-016-01/{part.lower()}/{action}")
            self.assertIsNotNone(one, action)
            self.assertIn("action.json", one["files"])
        keys = re.search(r"TIMELINE_KEYS: .*?= &\[\n(.*?)\n\];", text, re.S)
        entries = re.findall(r"^    \(", keys[1], re.M) if keys else []
        ours = [name for name in self.required["cases"] if name.startswith("test-016-01/timeline/key-")]
        # The range's two keys have a scene of their own behind the table (AC-013-01).
        own = re.findall(r'walk\.entry\("(key-[^"]+)"\)', text)
        self.assertEqual(own, ["key-g", "key-G"])
        self.assertLess({f"test-016-01/timeline/{key}" for key in own}, set(ours))
        self.assertEqual(len(ours), len(entries) + len(own))

    def test_a_wait_tells_its_limit_on_every_look(self) -> None:
        """T07AU-R-200: the list's counts hold a wait's limit; told only when the first look came too early, a quick
        answer would leave a record one short."""
        for path in sorted((TREE / "keyboard").rglob("*.rs")):
            text = path.read_text(encoding="utf-8")
            only_late = re.findall(r"\bassert!\(\s*(?:std::time::)?Instant::now\(\) < .*", text)
            self.assertEqual(only_late, [], path.name)

    def test_the_two_copies_of_the_recorder_are_one(self) -> None:
        ours = (TREE / "keyboard/evidence.rs").read_bytes()
        self.assertEqual(ours, (CLIENT / "style_tests/evidence.rs").read_bytes())
        named = re.findall(r'\("(TEST-\d{3}-\d{2})", "([\w-]+)", "\w+"\)', ours.decode())
        self.assertEqual(dict(named), GATE.owners())

    def test_the_old_switches_are_gone(self) -> None:
        for path in sorted((ROOT / "crates").rglob("*.rs")):
            text = path.read_text(encoding="utf-8")
            for old in ("HOH_S1_EVIDENCE", "HOH_S3B_EVIDENCE"):
                self.assertNotIn(old, text, path)

    def test_each_owning_check_calls_the_gate_after_its_tests(self) -> None:
        # The guard's only way out: no evidence directory, or a tree without the tests that leave the records.
        self.assertTrue((TREE / "keyboard/evidence.rs").is_file())
        call = (
            'if [[ -n "${HOH_EVIDENCE_DIR:-}" && -d crates/hoh-app/tests ]]; then\n'
            "  python3 scripts/product/evidence_gate.py --check "
        )
        pty = (ROOT / "scripts/product/tui-pty.sh").read_text(encoding="utf-8")
        pty_call = call.replace(" && -d crates/hoh-app/tests", "")
        self.assertEqual(pty.count(pty_call + "tui-pty "), 1)
        self.assertIn('--log "$log" --log "$matrix_log"', pty[pty.index(pty_call):])
        self.assertGreater(pty.index(pty_call), pty.rindex("cargo test "))
        cargo = (ROOT / "scripts/product/cargo-tests.sh").read_text(encoding="utf-8")
        self.assertEqual(cargo.count(call + '"$1" '), 1)
        self.assertGreater(cargo.index(call), cargo.rindex("cargo test "))
        self.assertLess(cargo.index(call), cargo.index("for phase in release_build"))


if __name__ == "__main__":
    unittest.main()
