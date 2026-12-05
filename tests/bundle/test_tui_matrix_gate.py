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


class TuiMatrixGateTests(unittest.TestCase):
    def test_complete_log_and_manifest_pass(self) -> None:
        self.assertEqual(GATE.missing(log_for(*ALL), manifest()), [])

    def test_missing_manifest_path_fails(self) -> None:
        doc = manifest()
        del doc["paths"]["ssh"]
        problems = GATE.missing(log_for(*ALL), doc)
        self.assertTrue(any("ssh" in problem for problem in problems), problems)

    def test_test_that_did_not_execute_fails(self) -> None:
        ran = [name for name in ALL if name != "test_015_02_ssh_tmux"]
        problems = GATE.missing(log_for(*ran), manifest())
        self.assertTrue(
            any("test_015_02_ssh_tmux" in problem for problem in problems),
            problems,
        )

    def test_empty_delivery_table_fails(self) -> None:
        doc = manifest()
        doc["paths"]["tmux"]["delivery"] = []
        problems = GATE.missing(log_for(*ALL), doc)
        self.assertTrue(any("tmux" in problem and "delivery" in problem for problem in problems), problems)


if __name__ == "__main__":
    unittest.main()
