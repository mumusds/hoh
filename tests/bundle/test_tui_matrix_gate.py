"""The tui-pty matrix gate fails closed when a path or its test is missing."""

from __future__ import annotations

import importlib.util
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


if __name__ == "__main__":
    unittest.main()
