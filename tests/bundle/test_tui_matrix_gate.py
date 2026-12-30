"""The tui-pty matrix gate fails closed when a path or its test is missing."""

from __future__ import annotations

import contextlib
import copy
import importlib.util
import io
import json
import re
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def load_gate():
    path = ROOT / "scripts/product/tui_matrix_gate.py"
    spec = importlib.util.spec_from_file_location("tui_matrix_gate", path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


GATE = load_gate()


def manifest() -> dict:
    row = [{"sent": "0d", "received": "0d"}]
    return {
        "platform": "ubuntu-26.04-x86_64",
        "paths": {
            "direct": {"delivery": row},
            "ssh": {"delivery": row},
            "tmux": {"delivery": row},
            "ssh-tmux": {"delivery": row},
        },
    }


def log_for(*names: str) -> str:
    lines = ["running 4 tests"]
    lines.extend(f"test {name} ... ok" for name in names)
    lines.append("test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out")
    return "\n".join(lines) + "\n"


ALL = (
    "test_015_02_direct",
    "test_015_02_ssh",
    "test_015_02_tmux",
    "test_015_02_ssh_tmux",
)


SHIFT_NA = [
    {
        "clause": "AC-015-02 identifiable Shift+Enter",
        "reason": "tmux delivers Shift+Enter as CR (lead ruling Q3)",
        "delivery_row": {"sent": "1b5b31333b3275", "received": "0d"},
    }
]


def manifest_with_na() -> dict:
    doc = manifest()
    for path_id in ("tmux", "ssh-tmux"):
        doc["paths"][path_id]["not_applicable"] = SHIFT_NA
        doc["paths"][path_id]["mouse_on_not_applicable"] = SHIFT_NA
    return doc


def records() -> list[dict]:
    """One finished record per variant, as the matrix writes them."""
    out = []
    for path_id, mouse in GATE.VARIANTS:
        out.append(
            {
                "path": path_id,
                "tmux_mouse": mouse,
                "cases": list(GATE.required_cases(path_id, mouse)),
                "not_applicable": SHIFT_NA if "tmux" in path_id else [],
            }
        )
    return out


class TuiMatrixGateTests(unittest.TestCase):
    def test_complete_log_and_manifest_pass(self) -> None:
        self.assertEqual(GATE.missing(log_for(*ALL), manifest_with_na(), records()), [])

    def test_missing_manifest_path_fails(self) -> None:
        doc = manifest_with_na()
        del doc["paths"]["ssh"]
        problems = GATE.missing(log_for(*ALL), doc, records())
        self.assertTrue(any("ssh" in problem for problem in problems), problems)

    def test_test_that_did_not_execute_fails(self) -> None:
        ran = [name for name in ALL if name != "test_015_02_ssh_tmux"]
        problems = GATE.missing(log_for(*ran), manifest_with_na(), records())
        self.assertTrue(
            any("test_015_02_ssh_tmux" in problem for problem in problems),
            problems,
        )

    def test_a_failed_path_test_is_not_a_pass(self) -> None:
        log = log_for(*ALL).replace("test test_015_02_tmux ... ok", "test test_015_02_tmux ... FAILED")
        problems = GATE.missing(log, manifest_with_na(), records())
        self.assertTrue(any("test_015_02_tmux" in problem for problem in problems), problems)

    def test_empty_delivery_table_fails(self) -> None:
        doc = manifest_with_na()
        doc["paths"]["tmux"]["delivery"] = []
        problems = GATE.missing(log_for(*ALL), doc, records())
        self.assertTrue(any("tmux" in problem and "delivery" in problem for problem in problems), problems)

    def test_missing_mouse_on_variant_fails(self) -> None:
        # T07S3B-R-206: the tmux mouse-on pass is recorded and required.
        recs = [r for r in records() if not (r["path"] == "tmux" and r["tmux_mouse"])]
        problems = GATE.missing(log_for(*ALL), manifest_with_na(), recs)
        self.assertTrue(any("tmux (tmux mouse on)" in problem for problem in problems), problems)

    def test_no_records_fail(self) -> None:
        problems = GATE.missing(log_for(*ALL), manifest_with_na(), [])
        self.assertEqual(len([p for p in problems if "no finished-variant record" in p]), len(GATE.VARIANTS), problems)

    def test_a_case_that_did_not_finish_fails(self) -> None:
        # T07S3B-R-206/R-207: a keyboard case, a raw SGR clause or the mouse-capture clause missing.
        for path_id, mouse, case in (
            ("ssh", False, "ctrl-c"),
            ("direct", False, "sgr-coordinate-300"),
            ("ssh-tmux", True, "mouse-capture-exit-pairing"),
        ):
            recs = records()
            for r in recs:
                if r["path"] == path_id and r["tmux_mouse"] is mouse:
                    r["cases"].remove(case)
            problems = GATE.missing(log_for(*ALL), manifest_with_na(), recs)
            self.assertTrue(any(case in problem for problem in problems), (case, problems))

    def test_not_applicable_must_match_the_manifest(self) -> None:
        # T07S3B-R-204: Q3's clause is recorded per path in the manifest and in the run.
        recs = records()
        for r in recs:
            if r["path"] == "tmux" and not r["tmux_mouse"]:
                r["not_applicable"] = []
        problems = GATE.missing(log_for(*ALL), manifest_with_na(), recs)
        self.assertTrue(any("not applicable" in problem for problem in problems), problems)
        problems = GATE.missing(log_for(*ALL), manifest(), records())
        self.assertTrue(any("ssh-tmux" in problem and "not applicable" in problem for problem in problems), problems)

    def test_not_applicable_is_printed(self) -> None:
        lines = GATE.not_applicable_lines(records())
        self.assertEqual(len(lines), 4, lines)
        self.assertTrue(all("identifiable Shift+Enter" in line and "-> 0d" in line for line in lines), lines)


WIDTH_TESTS = ("test_015_01_direct", "test_015_01_ssh", "test_015_01_tmux", "test_015_01_ssh_tmux")
COMMITTED = json.loads((ROOT / "tests/fixtures/tui-matrix/ubuntu-26.04-x86_64.json").read_text(encoding="utf-8"))


def width_records() -> list[dict]:
    """One record per path and width, with the cases the committed manifest names."""
    return [
        {"path": path_id, "width_columns": columns, "cases": list(entry["last_column"]["cases"])}
        for path_id, entry in COMMITTED["paths"].items()
        for columns in entry["last_column"]["columns"]
    ]


TABLE_TESTS = tuple(f"test_015_01_tables_{path}" for path in ("direct", "ssh", "tmux", "ssh_tmux"))


def table_records() -> list[dict]:
    return [{"path": path, "table_cases": list(entry["table_cases"])} for path, entry in COMMITTED["paths"].items()]


CORPUS_TESTS = tuple(f"test_015_01_corpus_{path}" for path in ("direct", "ssh", "tmux", "ssh_tmux"))
CORPUS_COUNT = json.loads((ROOT / "tests/fixtures/terminal-width/corpus.json").read_text(encoding="utf-8"))["counts"]["items"]


# Counted from the four committed tables by the reviewer of the exact fits (T07AG-R-101), without HoH's code.
EXACT_FIT = {name: 123032 for name in ("planned", "drawn", "rulers", "judged")}


def corpus_records() -> list[dict]:
    """One record per path, every item of the committed corpus drawn and judged once."""
    counts = {name: CORPUS_COUNT for name in ("items", "drawn", "judged", "unique")}
    return [
        {"path": path_id, "corpus": {**counts, "findings": 0, "seconds": 30.5}, "exact_fit": dict(EXACT_FIT)}
        for path_id in COMMITTED["paths"]
    ]


class WidthEvidenceTests(unittest.TestCase):
    def test_every_width_case_has_a_writer_in_the_evidence_gate(self) -> None:
        roster = json.loads((ROOT / "tests/fixtures/tui-evidence/required.json").read_text())
        expected = {}
        for path, suffix in GATE.CLAUSE_PATHS:
            prefix = f"test-015-01/{path}/"
            for clause in (*GATE.CLAUSES, "corpus"):
                expected[prefix + clause] = f"test_015_01_{clause}_{suffix}"
            for width in GATE.WIDTH_COLUMNS:
                expected[prefix + f"last-column-{width}"] = f"test_015_01_{suffix}"
            for case in GATE.TABLE_CASES:
                expected[prefix + case] = f"test_015_01_tables_{suffix}"
        actual = {case: row["by"] for case, row in roster["cases"].items()
                  if case.startswith("test-015-01/") and not row["by"].startswith("test_015_01_reports_")}
        self.assertFalse(set(expected.values()) & roster["not_recorded"].keys())
        self.assertEqual(actual, expected)


class CorpusGateTests(unittest.TestCase):
    """M4-T07 S4b-2 2b-2 S2 (AC-015-01): the whole corpus is drawn and judged on every path."""

    def problems(self, log=None, doc=None, recs=None) -> list[str]:
        return GATE.missing_corpus(
            log or log_for(*CORPUS_TESTS), doc or COMMITTED, corpus_records() if recs is None else recs
        )

    def test_t07s4b2c_the_committed_manifest_and_a_complete_run_pass(self) -> None:
        self.assertEqual(self.problems(), [])
        self.assertEqual(GATE.CORPUS_ITEMS, CORPUS_COUNT)
        self.assertEqual(len(corpus_records()), 4)

    def test_t07s4b2c_a_missing_path_fails(self) -> None:
        for name, gone in zip(CORPUS_TESTS, ("direct", "ssh", "tmux", "ssh-tmux"), strict=True):
            log = log_for(*[n for n in CORPUS_TESTS if n != name])
            self.assertEqual(self.problems(log=log), [f"{name} did not pass"])
            failed = log_for(*CORPUS_TESTS).replace(f"test {name} ... ok", f"test {name} ... FAILED")
            self.assertEqual(self.problems(log=failed), [f"{name} did not pass"])
            recs = [r for r in corpus_records() if r["path"] != gone]
            self.assertEqual(self.problems(recs=recs), [f"{gone}: 0 corpus records, exactly one required"])
            doc = copy.deepcopy(COMMITTED)
            del doc["paths"][gone]["corpus"]
            self.assertEqual(len(self.problems(doc=doc)), 1)
            doc = copy.deepcopy(COMMITTED)
            doc["paths"][gone]["corpus"]["items"] -= 1
            self.assertEqual(len(self.problems(doc=doc)), 1)

    def test_t07s4b2c_a_smaller_count_or_a_duplicate_fails(self) -> None:
        for at, record in enumerate(corpus_records()):
            for name in ("items", "drawn", "judged", "unique"):
                for wrong in (CORPUS_COUNT - 1, CORPUS_COUNT + 1, None, str(CORPUS_COUNT)):
                    recs = corpus_records()
                    recs[at]["corpus"][name] = wrong
                    self.assertEqual(
                        self.problems(recs=recs), [f"{record['path']}: corpus {name} {wrong!r}, required {CORPUS_COUNT}"]
                    )
            recs = corpus_records() + [record]
            self.assertEqual(self.problems(recs=recs), [f"{record['path']}: 2 corpus records, exactly one required"])

    def test_t07s4b2c_a_finding_or_a_run_without_its_time_fails(self) -> None:
        for name, wrong in (("findings", 1), ("findings", None), ("seconds", None), ("seconds", 0)):
            recs = corpus_records()
            recs[2]["corpus"][name] = wrong
            problems = self.problems(recs=recs)
            self.assertEqual(len(problems), 1, (name, wrong, problems))
            self.assertIn(f"tmux: corpus {name} {wrong!r}", problems[0])

    def test_t07ag_101_every_wide_item_is_judged_at_the_last_column(self) -> None:
        # The test's own plan and what it judged come from one predicate: 275 items left out of both passed.
        for name, wrong in [(name, wrong) for name in EXACT_FIT for wrong in (123032 - 275, None, "123032", 123032.0)]:
            recs = corpus_records()
            recs[1]["exact_fit"][name] = wrong
            self.assertEqual(self.problems(recs=recs), [f"ssh: exact fit {name} {wrong!r}, required 123032"])
        recs = corpus_records()
        del recs[3]["exact_fit"]
        self.assertEqual(len(self.problems(recs=recs)), 4)
        self.assertEqual(self.problems(), [])

    def test_t07s4b2c_a_run_without_the_corpus_is_refused(self) -> None:
        # main() joins the three parts: the log passes them all, the record file has no corpus.
        doc = copy.deepcopy(COMMITTED)
        for entry in doc["paths"].values():
            entry["not_applicable"] = entry["mouse_on_not_applicable"] = []
        plain = [dict(r, not_applicable=[]) for r in records()] + width_records() + table_records() + report_records() + clause_records()
        with tempfile.TemporaryDirectory(prefix="t07b2-gate-") as at:
            files = {name: Path(at) / name for name in ("log", "manifest", "record")}
            files["log"].write_text(log_for(*ALL, *WIDTH_TESTS, *TABLE_TESTS, *CORPUS_TESTS, *REPORT_TESTS, *clause_names()), encoding="utf-8")
            files["manifest"].write_text(json.dumps(doc), encoding="utf-8")
            argv = [word for name, path in files.items() for word in (f"--{name}", str(path))]
            for recs, code in ((plain, 1), (plain + corpus_records(), 0)):
                files["record"].write_text("".join(json.dumps(r) + "\n" for r in recs), encoding="utf-8")
                with contextlib.redirect_stderr(io.StringIO()) as said:
                    self.assertEqual(GATE.main(argv), code, said.getvalue())
                self.assertEqual(said.getvalue().count("0 corpus records"), 4 * code)
            files["log"].write_text(files["log"].read_text().replace("0 ignored", "1 ignored"), encoding="utf-8")
            with contextlib.redirect_stderr(io.StringIO()) as said:
                self.assertEqual(GATE.main(argv), 1)
            self.assertIn("1 ignored", said.getvalue())

    def test_t07s2_r151_a_test_that_was_not_run_or_did_not_pass_is_refused(self) -> None:
        # T07S2-R-151: most of the matrix's tests have no line of their own in the gate; the summary counts them all.
        whole = log_for(*ALL, *WIDTH_TESTS, *TABLE_TESTS, *CORPUS_TESTS)
        good = "test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
        self.assertIn(good, whole)
        self.assertEqual(GATE.incomplete(whole), [])
        self.assertEqual(GATE.incomplete(whole.replace(good, good + "; finished in 9.00s")), [])
        for bad in (
            good.replace("0 ignored", "1 ignored"),
            good.replace("0 filtered", "3 filtered"),
            good.replace("0 failed", "1 failed"),
            good.replace("ok.", "FAILED."),
            good.replace("4 passed", "0 passed"),
            good + "\n" + good,
            "",
        ):
            with self.subTest(summary=bad):
                self.assertEqual(len(GATE.incomplete(whole.replace(good, bad))), 1)


REPORT_TESTS = ("test_015_01_reports_tmux", "test_015_01_reports_ssh_tmux")


def report_records() -> list[dict]:
    """One record per tmux path and width, with the cases the committed manifest names."""
    return [
        {"path": path_id, "pane_reports": {"columns": columns, "cases": list(entry["pane_reports"]["cases"])}}
        for path_id, entry in COMMITTED["paths"].items()
        if "pane_reports" in entry
        for columns in entry["pane_reports"]["columns"]
    ]


class PaneReportGateTests(unittest.TestCase):
    """M4-T07 S4b-2 2b-2 S4 (DC-T07S4B2-STEP2 Amendment 5): tmux's own report behind the cluster of every last-column case."""

    def problems(self, log=None, doc=None, recs=None) -> list[str]:
        return GATE.missing_reports(
            log or log_for(*REPORT_TESTS), doc or COMMITTED, report_records() if recs is None else recs
        )

    def test_t07s4b2d_the_committed_manifest_and_a_complete_run_pass(self) -> None:
        self.assertEqual(self.problems(), [])
        self.assertEqual(len(report_records()), 6)
        # The cases are the last-column ones without the composer's, on the tmux paths alone.
        for path_id, entry in COMMITTED["paths"].items():
            want = [c for c in entry["last_column"]["cases"] if not c.startswith(("cursor-", "narrow-"))]
            got = entry.get("pane_reports")
            self.assertEqual(got, {"columns": [80, 120, 180], "cases": want} if "tmux" in path_id else None)

    def test_t07s4b2d_a_missing_test_width_case_or_manifest_entry_fails(self) -> None:
        for name in REPORT_TESTS:
            failed = log_for(*REPORT_TESTS).replace(f"test {name} ... ok", f"test {name} ... FAILED")
            for log in (failed, log_for(*[n for n in REPORT_TESTS if n != name])):
                self.assertEqual(self.problems(log=log), [f"{name} did not pass"])
        for at, gone in enumerate(report_records()):
            label = f"{gone['path']} at {gone['pane_reports']['columns']} columns"
            recs = [r for r in report_records() if r != gone]
            self.assertEqual(self.problems(recs=recs), [f"{label}: 0 records of tmux's reports, exactly one required"])
            self.assertEqual(
                self.problems(recs=report_records() + [gone]),
                [f"{label}: 2 records of tmux's reports, exactly one required"],
            )
            recs = report_records()
            case = recs[at]["pane_reports"]["cases"].pop(at)
            self.assertEqual(self.problems(recs=recs), [f"{label}: tmux's reports not finished {[case]}"])
        for path_id in ("tmux", "ssh-tmux"):
            for key in ("columns", "cases", None):
                doc = copy.deepcopy(COMMITTED)
                if key is None:
                    del doc["paths"][path_id]["pane_reports"]
                else:
                    doc["paths"][path_id]["pane_reports"][key].pop()
                problems = self.problems(doc=doc)
                self.assertEqual(len(problems), 1, problems)
                self.assertIn(f"path {path_id}: manifest pane_reports", problems[0])

    def test_t07s4b2d_a_run_without_tmuxs_reports_is_refused(self) -> None:
        # main() joins the parts: the log passes them all, the record file has none of tmux's reports.
        doc = copy.deepcopy(COMMITTED)
        for entry in doc["paths"].values():
            entry["not_applicable"] = entry["mouse_on_not_applicable"] = []
        plain = [dict(r, not_applicable=[]) for r in records()] + width_records() + table_records() + corpus_records() + clause_records()
        with tempfile.TemporaryDirectory(prefix="t07b2-gate-") as at:
            files = {name: Path(at) / name for name in ("log", "manifest", "record")}
            files["log"].write_text(log_for(*ALL, *WIDTH_TESTS, *TABLE_TESTS, *CORPUS_TESTS, *REPORT_TESTS, *clause_names()), encoding="utf-8")
            files["manifest"].write_text(json.dumps(doc), encoding="utf-8")
            argv = [word for name, path in files.items() for word in (f"--{name}", str(path))]
            for recs, code in ((plain, 1), (plain + report_records(), 0)):
                files["record"].write_text("".join(json.dumps(r) + "\n" for r in recs), encoding="utf-8")
                with contextlib.redirect_stderr(io.StringIO()) as said:
                    self.assertEqual(GATE.main(argv), code, said.getvalue())
                self.assertEqual(said.getvalue().count("0 records of tmux's reports"), 6 * code)


def clause_names() -> list[str]:
    return [
        GATE.clause_test_name(clause, suffix)
        for clause in GATE.CLAUSES
        for _path_id, suffix in GATE.CLAUSE_PATHS
    ]


def clause_records() -> list[dict]:
    """One record per clause and path, as keyboard/clauses.rs appends them."""
    return [
        {"path": path_id, "clause": clause, "cases": [clause]}
        for clause in GATE.CLAUSES
        for path_id, _suffix in GATE.CLAUSE_PATHS
    ]


class LastColumnGateTests(unittest.TestCase):
    """M4-T07 S4b-2 2b-1 (CR-048 decision 2 proof 2): the last column runs on every path at every width."""

    def problems(self, log=None, doc=None, recs=None) -> list[str]:
        return GATE.missing_widths(log or log_for(*WIDTH_TESTS), doc or COMMITTED, width_records() if recs is None else recs)

    def test_t07s4b2b_the_committed_manifest_and_a_complete_run_pass(self) -> None:
        self.assertEqual(self.problems(), [])
        self.assertEqual(sorted(COMMITTED["paths"]), ["direct", "ssh", "ssh-tmux", "tmux"])
        self.assertEqual(len(width_records()), 12)

    def test_t07s4b2b_a_missing_path_test_fails(self) -> None:
        for name in WIDTH_TESTS:
            log = log_for(*[n for n in WIDTH_TESTS if n != name])
            self.assertEqual(self.problems(log=log), [f"{name} did not pass"])
            failed = log_for(*WIDTH_TESTS).replace(f"test {name} ... ok", f"test {name} ... FAILED")
            self.assertEqual(self.problems(log=failed), [f"{name} did not pass"])

    def test_t07s4b2b_a_missing_width_record_fails(self) -> None:
        for gone in width_records():
            recs = [r for r in width_records() if r != gone]
            self.assertEqual(
                self.problems(recs=recs),
                [f"{gone['path']} at {gone['width_columns']} columns: no last-column record"],
            )

    def test_t07s4b2b_a_missing_case_fails(self) -> None:
        for case in GATE.WIDTH_CASES:
            recs = width_records()
            recs[4]["cases"].remove(case)
            problems = self.problems(recs=recs)
            self.assertEqual(len(problems), 1, problems)
            self.assertIn(repr([case]), problems[0])

    def test_t07s4b2b_a_manifest_that_names_less_fails(self) -> None:
        for path_id in COMMITTED["paths"]:
            for key in ("columns", "cases", None):
                doc = copy.deepcopy(COMMITTED)
                if key is None:
                    del doc["paths"][path_id]["last_column"]
                else:
                    doc["paths"][path_id]["last_column"][key].pop()
                problems = self.problems(doc=doc)
                self.assertEqual(len(problems), 1, problems)
                self.assertIn(f"path {path_id}: manifest last_column", problems[0])

    def test_t07s4b2b_a_complete_keyboard_matrix_alone_is_refused(self) -> None:
        # main() joins both halves; the log passes both, the record file has only the keyboard variants.
        doc = copy.deepcopy(COMMITTED)
        for entry in doc["paths"].values():
            entry["not_applicable"] = entry["mouse_on_not_applicable"] = []
        plain = [dict(r, not_applicable=[]) for r in records()] + report_records()
        with tempfile.TemporaryDirectory(prefix="t07b1-gate-") as at:
            files = {name: Path(at) / name for name in ("log", "manifest", "record")}
            files["log"].write_text(log_for(*ALL, *WIDTH_TESTS, *TABLE_TESTS, *CORPUS_TESTS, *REPORT_TESTS, *clause_names()), encoding="utf-8")
            files["manifest"].write_text(json.dumps(doc), encoding="utf-8")
            rest = corpus_records() + table_records() + clause_records()
            argv = [word for name, path in files.items() for word in (f"--{name}", str(path))]
            for recs, code in ((plain + rest, 1), (plain + width_records() + rest, 0)):
                files["record"].write_text("".join(json.dumps(r) + "\n" for r in recs), encoding="utf-8")
                with contextlib.redirect_stderr(io.StringIO()) as said:
                    self.assertEqual(GATE.main(argv), code, said.getvalue())
                self.assertEqual(said.getvalue().count("no last-column record"), 12 * code)


class ClauseGateTests(unittest.TestCase):
    """M4-T07 S4b-2 2b-2 S3: every AC-015-01 clause runs on every path, or the gate fails."""

    def test_t07s4b2s3_a_complete_run_passes(self) -> None:
        self.assertEqual(GATE.missing_clauses(log_for(*clause_names()), COMMITTED, clause_records()), [])
        self.assertEqual(len(clause_records()), len(GATE.CLAUSES) * len(GATE.CLAUSE_PATHS))

    def test_t07s4b2s3_dropping_each_clause_and_path_fails(self) -> None:
        names = clause_names()
        recs = clause_records()
        for name in names:
            log = log_for(*[kept for kept in names if kept != name])
            problems = GATE.missing_clauses(log, COMMITTED, recs)
            self.assertTrue(any(name in problem for problem in problems), (name, problems))
        for gone in recs:
            kept = [record for record in recs if record != gone]
            problems = GATE.missing_clauses(log_for(*names), COMMITTED, kept)
            self.assertTrue(
                any(
                    gone["path"] in problem and gone["clause"] in problem and "no clause record" in problem
                    for problem in problems
                ),
                (gone, problems),
            )

    def test_t07s4b2s3_a_skipped_clause_fails(self) -> None:
        name = clause_names()[0]
        log = log_for(*clause_names()).replace(f"test {name} ... ok", f"test {name} ... ignored")
        problems = GATE.missing_clauses(log, COMMITTED, clause_records())
        self.assertTrue(any("skipped" in problem for problem in problems), problems)
        skipped = clause_records()
        skipped[0] = dict(skipped[0], skipped=True)
        problems = GATE.missing_clauses(log_for(*clause_names()), COMMITTED, skipped)
        self.assertTrue(any("skipped record" in problem for problem in problems), problems)

    def test_t07s4b2s3_a_duplicate_clause_record_fails(self) -> None:
        recs = clause_records()
        recs.append(dict(recs[0]))
        problems = GATE.missing_clauses(log_for(*clause_names()), COMMITTED, recs)
        self.assertTrue(any("duplicate clause record" in problem for problem in problems), problems)

    def verdict(self, recs: list | None = None, doc: dict | None = None, edit=None, tables=None) -> tuple[int, str]:
        """`GATE.main` on a complete run of all six parts, but for what is given."""
        doc = copy.deepcopy(COMMITTED) if doc is None else doc
        for entry in doc["paths"].values():
            entry["not_applicable"] = entry["mouse_on_not_applicable"] = []
        rest = [dict(r, not_applicable=[]) for r in records()] + width_records() + corpus_records() + report_records()
        rest += table_records() if tables is None else tables
        log = log_for(*ALL, *WIDTH_TESTS, *TABLE_TESTS, *CORPUS_TESTS, *REPORT_TESTS, *clause_names())
        with tempfile.TemporaryDirectory(prefix="t07b2s3-gate-") as at:
            files = {name: Path(at) / name for name in ("log", "manifest", "record")}
            files["log"].write_text(edit(log) if edit else log, encoding="utf-8")
            files["manifest"].write_text(json.dumps(doc), encoding="utf-8")
            whole = rest + (clause_records() if recs is None else recs)
            files["record"].write_text("".join(json.dumps(r) + "\n" for r in whole), encoding="utf-8")
            argv = [word for name, path in files.items() for word in (f"--{name}", str(path))]
            with contextlib.redirect_stderr(io.StringIO()) as said:
                return GATE.main(argv), said.getvalue()

    def refused(self, why: str, **given) -> None:
        code, said = self.verdict(**given)
        self.assertEqual(code, 1, (given.keys(), said))
        self.assertIn(why, said)

    def test_au_each_path_requires_the_table_run(self) -> None:
        for path in COMMITTED["paths"]:
            name = "test_015_01_tables_" + path.replace("-", "_")
            self.refused(name, edit=lambda log, name=name: log.replace(f"test {name} ... ok", ""))

    def test_au_table_cases_are_exact_on_every_path(self) -> None:
        for record in table_records():
            path = record["path"]
            rest = [r for r in table_records() if r["path"] != path]
            self.refused(f"{path}: table", tables=rest)
            self.refused(f"{path}: table", tables=[*rest, record, record])
            self.refused(f"{path}: table", tables=[*rest, dict(record, skipped=True)])
            for case in record["table_cases"]:
                fewer = [c for c in record["table_cases"] if c != case]
                for cases in (fewer, fewer + [fewer[0]], fewer + ["extra"]):
                    self.refused(f"{path}: table", tables=[*rest, dict(record, table_cases=cases)])
                doc = copy.deepcopy(COMMITTED)
                doc["paths"][path]["table_cases"] = fewer
                self.refused(f"{path}: manifest table", doc=doc)

    def test_t07s4b2c_the_gate_asks_for_the_clauses(self) -> None:
        # T07S3-R-151: `main` without `missing_clauses` accepted a run with no clause record.
        self.assertEqual(self.verdict()[0], 0, self.verdict()[1])
        self.refused("direct docs03: no clause record", recs=[])
        recs = clause_records()
        self.refused("ssh-tmux stty_while_alive: no clause record", recs=recs[:-1])
        self.refused("direct docs03: duplicate clause record", recs=recs + recs[:1])

    def test_t07s4b2c_a_clause_record_is_exactly_that(self) -> None:
        # T07S3-R-151: `cases` with other names in it, a truthy `skipped`, a clause or path of nobody's, one more key.
        for wrong, why in (
            ({"cases": []}, "record cases []"),
            ({"cases": None}, "record cases None"),
            ({"cases": ["docs03", "other"]}, "record cases ['docs03', 'other']"),
            ({"cases": ["docs03", "docs03"]}, "record cases ['docs03', 'docs03']"),
            ({"skipped": True}, "skipped record"),
            ({"skipped": 1}, "skipped record"),
            ({"skipped": "yes"}, "skipped record"),
            ({"skipped": None}, "skipped record"),
            ({"clause": "docs04"}, "'direct' 'docs04': a record of no clause"),
            ({"clause": None}, "'direct' None: a record of no clause"),
            ({"clause": ["docs03"]}, "'direct' ['docs03']: a record of no clause"),
            ({"path": "serial"}, "a clause record of path 'serial'"),
            ({"path": None}, "a clause record of path None"),
            ({"reason": "not here"}, "record with ['reason']"),
        ):
            with self.subTest(wrong=wrong):
                recs = clause_records()
                self.assertEqual((recs[0]["path"], recs[0]["clause"]), ("direct", "docs03"))
                recs[0] = {**recs[0], **wrong}
                self.refused(why, recs=recs)
                # And beside a whole set: a record too many is not ignored.
                self.refused(why, recs=clause_records() + recs[:1])
        recs = clause_records()
        recs[0]["skipped"] = False
        self.assertEqual(self.verdict(recs=recs)[0], 0)

    def test_t07s4b2c_every_record_belongs_to_one_part(self) -> None:
        for extra, why in (
            ({"path": "direct"}, "a record of no part"),
            ({}, "a record of no part"),
            ([], "a record of no part: []"),
            ("clause", "a record of no part: 'clause'"),
            (None, "a record of no part: None"),
            ({"path": "direct", "clauses": ["docs03"]}, "a record of no part"),
            ({"path": "direct", "clause": "docs03", "cases": ["docs03"], "tmux_mouse": False}, "keyboard and clause"),
            ({**report_records()[0], "width_columns": 80}, "width and reports"),
            ({"path": "direct", "clause": "docs03", "cases": ["docs03"], "width_columns": 80}, "width and clause"),
            ({"path": "serial", "width_columns": 80, "cases": []}, "a width record of path 'serial'"),
        ):
            with self.subTest(extra=extra):
                self.refused(why, recs=[*clause_records(), extra])
        of, problems = GATE.parts(records() + width_records() + table_records() + corpus_records() + report_records() + clause_records())
        self.assertEqual(problems, [])
        self.assertEqual({part: len(found) for part, found in of.items()}, {"keyboard": 6, "width": 12, "corpus": 4, "reports": 6, "clause": 28, "tables": 4})

    def test_t07s4b2c_the_manifest_names_the_clauses(self) -> None:
        for path_id in COMMITTED["paths"]:
            for change in ("pop", "clear", "reverse"):
                doc = copy.deepcopy(COMMITTED)
                getattr(doc["paths"][path_id]["clauses"], change)()
                self.refused(f"path {path_id}: manifest clauses", doc=doc)
            doc = copy.deepcopy(COMMITTED)
            del doc["paths"][path_id]["clauses"]
            self.refused(f"path {path_id}: manifest clauses None", doc=doc)

    def test_t07s4b2c_a_clause_passes_by_its_whole_line(self) -> None:
        for name in clause_names():
            line = f"test {name} ... ok"
            for wrong in ("FAILED", "not ok", "ok ", "ok (skipped)", "ignored, ok"):
                self.refused(name, edit=lambda log, new=f"test {name} ... {wrong}\n": log.replace(line + "\n", new))
            self.refused(f"{name} duplicate result", edit=lambda log: log.replace(line, f"{line}\n{line}"))

    def test_t07s4b2c_a_test_named_015_01_runs_on_a_real_path(self) -> None:
        # T07S3-R-152: tests/bundle/test_tools.py and the check's rows count these names. A test of a judge in the
        # process has none of them: its row would say that AC-015-01 held on a path.
        tests = ROOT / "crates/hoh-app/tests"
        named = re.compile(r"\btest_015_01_\w+")
        found = named.findall(re.sub(r"(?m)^\s*//.*$", "", (tests / "tui_matrix.rs").read_text(encoding="utf-8")))
        real = {*WIDTH_TESTS, *TABLE_TESTS, *CORPUS_TESTS, *REPORT_TESTS, *clause_names()}
        self.assertEqual(len(real), 42)
        self.assertEqual(set(found), real)
        inside = {path.name: re.findall(r"\bfn (test_015_01_\w+)", path.read_text(encoding="utf-8"))
                  for path in sorted((tests / "keyboard").rglob("*.rs"))}
        self.assertEqual({name: names for name, names in inside.items() if names}, {})


if __name__ == "__main__":
    unittest.main()
