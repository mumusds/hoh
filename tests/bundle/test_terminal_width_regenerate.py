"""The terminal-width regenerate seams join the bundle (DC-T07S4B2 I6).

`unittest discover` calls `load_tests`, which loads `tools/terminal-width/tests/test_regenerate.py`.
That is the one automatic-check wiring for those seams. `scripts/check.sh` is unchanged.
"""
import importlib.util
import unittest
from pathlib import Path


def load_tests(loader, tests, pattern):
    path = Path(__file__).resolve().parents[2] / 'tools' / 'terminal-width' / 'tests' / 'test_regenerate.py'
    spec = importlib.util.spec_from_file_location('terminal_width_regenerate_seams', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    loaded = loader.loadTestsFromModule(module)
    suite = unittest.TestSuite()
    suite.addTests(loaded)
    return suite
