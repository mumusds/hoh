"""The runner is a local quick self-test. It is not the gate (INT-SPEED-3 local).

A test starts the runner with a clean environment: CI, GITHUB_ACTIONS and the check
variables are absent, so the refusal below is the runner's own decision.
"""
from __future__ import annotations

import ast
import os
import signal
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RUNNER = ROOT / "tools" / "bundle_runner.py"
NOTICE = (
    "bundle_runner: this is a local quick self-test; it can miss failing tests; "
    "it is no evidence; the gate is `bash scripts/check.sh --bundle`\n"
)
REFUSAL = (
    "bundle_runner: refused in CI, a check or a delegated session; it is no evidence; "
    "the gate is `bash scripts/check.sh --bundle`\n"
)
JOBS = "bundle_runner: HOH_BUNDLE_JOBS is not a positive integer\n"
USAGE = "bundle_runner: usage: bundle_runner.py [--start DIR]\n"
CHECK_NAMES = (
    "HOH_EVIDENCE_DIR",
    "HOH_CHECK_ID",
    "HOH_CANDIDATE_ID",
    "HOH_SPEC_SHA256",
    "HOH_CANDIDATE_FILE",
    "HOH_CHECK_RECORD_ID",
)
MISS = (
    "Known misses, the reason why this is no gate; if one of them stops being missed, "
    "the test fails and the doc is changed."
)

# Importing this writes a stamp, so a refusal that runs nothing leaves the file absent.
STAMP_BODY = (
    "from pathlib import Path\n"
    "Path('ran.stamp').write_text('ran')\n"
    "import unittest\n"
    "class T(unittest.TestCase):\n"
    "    def test_red(self):\n"
    "        self.fail('RED')\n"
)
PASS_BODY = (
    "import unittest\n"
    "class T(unittest.TestCase):\n"
    "    def test_ok(self):\n"
    "        pass\n"
)


def clean_env(tmp: Path) -> dict[str, str]:
    env = os.environ.copy()
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    env["TMPDIR"] = str(tmp)
    env.pop("HOH_BUNDLE_JOBS", None)
    for key in ("CI", "GITHUB_ACTIONS", "HOH_DELEGATED_TASK", *CHECK_NAMES):
        env.pop(key, None)
    return env


def assigned_tuple(path: Path, name: str) -> tuple[str, ...]:
    for node in ast.parse(path.read_text(encoding="utf-8")).body:
        if isinstance(node, ast.Assign) and any(isinstance(t, ast.Name) and t.id == name for t in node.targets):
            value = ast.literal_eval(node.value)
            if isinstance(value, tuple) and all(isinstance(item, str) for item in value):
                return value
    raise AssertionError(f"{path} has no string tuple {name}")


class LocalQuickSelfTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="hoh-bundle-local-")
        self.addCleanup(self.tmp.cleanup)
        self.home = Path(self.tmp.name)

    def write(self, body: str, home: Path | None = None) -> Path:
        dest = home or self.home
        dest.mkdir(parents=True, exist_ok=True)
        (dest / "test_probe.py").write_text(body, encoding="utf-8")
        return dest

    def run_runner(self, home: Path, extra: dict[str, str] | None = None, argv: list[str] | None = None) -> subprocess.CompletedProcess[str]:
        env = clean_env(home)
        if extra:
            env.update(extra)
        command = [sys.executable, str(RUNNER), "--start", str(home)] if argv is None else [sys.executable, str(RUNNER), *argv]
        return subprocess.run(command, cwd=home, env=env, text=True, capture_output=True, timeout=30)

    def assert_bookends(self, stderr: str) -> None:
        self.assertTrue(stderr.startswith(NOTICE), stderr.splitlines()[:1])
        self.assertTrue(stderr.endswith(NOTICE), stderr.splitlines()[-1:])
        self.assertEqual(stderr.count(NOTICE), 2, stderr)

    def test_a_green_run_and_a_red_run_say_so_first_and_last(self) -> None:
        # The result stays; the notice is the line after it, so a green tail never stands alone.
        green = self.write(PASS_BODY, self.home / "green")
        got = self.run_runner(green)
        self.assertEqual(got.returncode, 0, got.stderr)
        self.assertEqual(got.stdout, "")
        self.assert_bookends(got.stderr)
        self.assertEqual(got.stderr.splitlines()[-2], "OK")
        red = self.write(STAMP_BODY, self.home / "red")
        got = self.run_runner(red)
        self.assertEqual(got.returncode, 1, got.stderr)
        self.assertTrue((red / "ran.stamp").is_file())
        self.assert_bookends(got.stderr)
        self.assertTrue(got.stderr.splitlines()[-2].startswith("FAILED"), got.stderr.splitlines()[-2])

    def test_m4cif_r101_a_file_that_does_not_parse_ends_with_the_notice(self) -> None:
        # The traceback stands before the last notice, never after it.
        got = self.run_runner(self.write("def bad(:\n"))
        self.assertEqual(got.returncode, 1, got.stderr)
        self.assertIn("SyntaxError", got.stderr)
        self.assert_bookends(got.stderr)

    def interrupted_in(self, name: str, body: str = PASS_BODY) -> subprocess.CompletedProcess[str]:
        """A run of the runner over `body` that gets a SIGINT as its function `name` begins."""
        home = self.write(body, Path(tempfile.mkdtemp(dir=self.home)))
        driver = (
            "import os, signal, sys\n"
            f"sys.path.insert(0, {str(RUNNER.parent)!r})\n"
            "import bundle_runner as b\n"
            f"real = b.{name}\n"
            "def struck(*a):\n"
            "    os.kill(os.getpid(), signal.SIGINT)\n"
            "    return real(*a)\n"
            f"b.{name} = struck\n"
            f"sys.exit(b.main(['--start', {str(home)!r}]))\n"
        )
        # A catchable SIGINT, whatever this process inherited.
        previous = signal.signal(signal.SIGINT, signal.SIG_DFL)
        try:
            return subprocess.run([sys.executable, "-c", driver], cwd=home, env=clean_env(home), text=True, capture_output=True, timeout=30)
        finally:
            signal.signal(signal.SIGINT, previous)

    def test_m4cif_r100_ctrl_c_after_the_result_still_ends_with_the_notice(self) -> None:
        got = self.interrupted_in("_drop_log")
        self.assertEqual(got.returncode, -signal.SIGINT, got.stderr)
        self.assert_bookends(got.stderr)
        self.assertEqual(got.stderr.splitlines()[-2], "OK")

    def test_m4cif_r120_ctrl_c_as_the_last_notice_is_written_is_the_status(self) -> None:
        got = self.interrupted_in("_close_notice")
        self.assertEqual(got.returncode, -signal.SIGINT, got.stderr)
        self.assert_bookends(got.stderr)
        self.assertEqual(got.stderr.splitlines()[-2], "OK")

    def test_m4cif_r130_ctrl_c_counts_before_the_signal_that_ended_a_child(self) -> None:
        # The child that runs a module, or the one that lists the tests, is killed: the runner's own signal still decides,
        # in the summary and as the last notice is written.
        killed = "os.kill(os.getpid(), signal.SIGKILL)\n"
        head = "import os, signal, unittest\n"
        test = "class T(unittest.TestCase):\n    def test_a(self):\n        "
        for child, body in (("module", head + test + killed), ("list", head + killed + test + "pass\n")):
            with self.subTest(child=child, at="alone"):
                got = self.run_runner(self.write(body, self.home / child))
                self.assertEqual(got.returncode, -signal.SIGKILL, got.stderr)
                self.assert_bookends(got.stderr)
            for at in ("_drop_log", "_close_notice"):
                with self.subTest(child=child, at=at):
                    got = self.interrupted_in(at, body)
                    self.assertEqual(got.returncode, -signal.SIGINT, got.stderr)
                    self.assert_bookends(got.stderr)

    def test_m4cif_r101_ctrl_c_in_the_first_scan_ends_with_the_notice(self) -> None:
        got = self.interrupted_in("collect")
        self.assertEqual(got.returncode, -signal.SIGINT, got.stderr)
        self.assert_bookends(got.stderr)
        self.assertNotIn("KeyboardInterrupt", got.stderr)

    def test_ci_or_a_check_refuses_before_anything_runs(self) -> None:
        triggers = [("CI", "true"), ("CI", "0"), ("GITHUB_ACTIONS", "true"), ("HOH_DELEGATED_TASK", "reviewer")]
        triggers += [(name, "x") for name in CHECK_NAMES]
        for key, value in triggers:
            with self.subTest(key=key, value=value):
                home = self.home / key / value
                self.write(STAMP_BODY, home)
                got = self.run_runner(home, {key: value})
                self.assertEqual(got.returncode, 2, got.stderr)
                self.assertEqual(got.stderr, REFUSAL)
                self.assertEqual(got.stdout, "")
                self.assertFalse((home / "ran.stamp").exists(), "a test ran after the refusal")
                self.assertEqual(list(home.glob("hoh-bundle-runner-*")), [])

    def test_ci_and_a_check_together_are_still_one_line(self) -> None:
        home = self.write(STAMP_BODY, self.home / "both")
        got = self.run_runner(home, {"CI": "true", "HOH_CHECK_ID": "adapter-live", "GITHUB_ACTIONS": "true"})
        self.assertEqual(got.returncode, 2, got.stderr)
        self.assertEqual(got.stderr, REFUSAL)
        self.assertEqual(got.stdout, "")
        self.assertFalse((home / "ran.stamp").exists())

    def test_an_empty_ci_or_check_value_still_runs(self) -> None:
        # "set (not empty)": an empty value is not CI and not a check.
        home = self.write(PASS_BODY)
        extra = {"CI": "", "GITHUB_ACTIONS": "", "HOH_EVIDENCE_DIR": ""}
        got = self.run_runner(home, extra)
        self.assertEqual(got.returncode, 0, got.stderr)
        self.assertNotEqual(got.stderr, REFUSAL)
        self.assert_bookends(got.stderr)
        self.assertEqual(got.stderr.splitlines()[-2], "OK")

    def test_a_bad_job_count_is_not_a_run_until_ci_refuses(self) -> None:
        home = self.write(PASS_BODY, self.home / "jobs")
        plain = self.run_runner(home, {"HOH_BUNDLE_JOBS": "0"})
        self.assertEqual(plain.returncode, 2)
        self.assertEqual(plain.stderr, JOBS)
        self.assertFalse((home / "ran.stamp").exists())
        refused = self.run_runner(home, {"HOH_BUNDLE_JOBS": "0", "CI": "true"})
        self.assertEqual(refused.returncode, 2)
        self.assertEqual(refused.stderr, REFUSAL)
        self.assertFalse(list(home.glob("hoh-bundle-runner-*")))

    def test_usage_stays_usage_until_ci_or_a_check(self) -> None:
        home = self.home / "usage"
        home.mkdir()
        plain = self.run_runner(home, argv=["--nope"])
        self.assertEqual(plain.returncode, 2)
        self.assertEqual(plain.stderr, USAGE)
        refused = self.run_runner(home, {"GITHUB_ACTIONS": "true"}, argv=["--nope"])
        self.assertEqual(refused.returncode, 2)
        self.assertEqual(refused.stderr, REFUSAL)

    def test_check_variables_match_agent_task(self) -> None:
        ours = assigned_tuple(RUNNER, "CHECK_VARIABLES")
        theirs = assigned_tuple(ROOT / "tools" / "agent_task.py", "CHECK_VARIABLES")
        self.assertEqual(ours, theirs)
        # The bridge takes the check variables from the agent it starts (M4CIF-R-104): its own mark is left.
        self.assertIn("\nDELEGATED_ENV='HOH_DELEGATED_TASK'\n", (ROOT / "tools" / "agent_task.py").read_text(encoding="utf-8"))

    def test_tracked_gate_files_do_not_name_bundle_runner(self) -> None:
        # scripts/check.sh --bundle keeps the one unittest discovery. Nothing under the gate names the runner.
        check = (ROOT / "scripts" / "check.sh").read_text(encoding="utf-8")
        self.assertIn("python3 -m unittest discover -s tests/bundle -p 'test_*.py' -v", check)
        listed = subprocess.run(
            ["git", "ls-files", "-z", "--", ".github", "scripts", "tests/check-plan.json", ".claude", "resources", "contracts"],
            cwd=ROOT, check=True, capture_output=True,
        )
        hits = []
        for rel in listed.stdout.split(b"\0"):
            if not rel:
                continue
            path = ROOT / os.fsdecode(rel)
            if b"bundle_runner" in path.read_bytes():
                hits.append(os.fsdecode(rel))
        self.assertEqual(hits, [])

    def _miss(self, files: dict[str, str]) -> tuple[subprocess.CompletedProcess[str], subprocess.CompletedProcess[str], Path]:
        disc = self.home / "discover"
        run = self.home / "runner"
        for home in (disc, run):
            home.mkdir(parents=True)
            for name, body in files.items():
                (home / name).write_text(body, encoding="utf-8")
        env = clean_env(self.home)
        old = subprocess.run(
            [sys.executable, "-m", "unittest", "discover", "-s", str(disc)],
            cwd=disc, env=env, text=True, capture_output=True, timeout=30,
        )
        new = self.run_runner(run)
        return old, new, run

    def test_r500_a_suite_that_can_be_walked_once(self) -> None:
        """Known miss (INTSPD3-R-500): a suite that can be walked once.

        Known misses, the reason why this is no gate; if one of them stops being missed, the test fails and the doc is changed.
        """
        self.assertIn(MISS, self.test_r500_a_suite_that_can_be_walked_once.__doc__)
        body = (
            "import unittest\n"
            "from pathlib import Path\n"
            "class Smoke(unittest.TestCase):\n"
            "    def test_ok(self):\n"
            "        pass\n"
            "class Rows(unittest.TestSuite):\n"
            "    _cleanup = False\n"
            "    def __init__(self, rows):\n"
            "        super().__init__()\n"
            "        self.rows = iter(rows)\n"
            "    def __iter__(self):\n"
            "        return self.rows\n"
            "def check_row():\n"
            "    Path('executed').touch()\n"
            "    assert 1 == 2, 'RED'\n"
            "def load_tests(loader, tests, pattern):\n"
            "    tests.addTest(Rows(unittest.FunctionTestCase(fn) for fn in [check_row]))\n"
            "    return tests\n"
        )
        old, new, run = self._miss({"test_probe.py": body})
        self.assertEqual(old.returncode, 1, old.stderr)
        self.assertTrue((self.home / "discover" / "executed").is_file(), old.stderr)
        self.assertEqual(new.returncode, 0, new.stderr)
        self.assertFalse((run / "executed").exists(), new.stderr)
        self.assert_bookends(new.stderr)

    def test_r501_json_py_beside_the_tests(self) -> None:
        """Known miss (INTSPD3-R-501): json.py beside the tests.

        Known misses, the reason why this is no gate; if one of them stops being missed, the test fails and the doc is changed.
        """
        self.assertIn(MISS, self.test_r501_json_py_beside_the_tests.__doc__)
        # json.py is beside the tests. cwd is the parent, as when the runner is
        # started from a checkout: its child imports json before discovery puts the
        # start directory on sys.path, so the stdlib module hides the local one.
        body = (
            "import unittest, json\n"
            "from pathlib import Path\n"
            "class Codec(unittest.TestCase):\n"
            "    def test_payload(self):\n"
            "        Path('executed').touch()\n"
            "        self.assertEqual(json.loads('{\"size\": 1}'), {'size': 1})\n"
        )
        helper = "# JSON fixtures for the tests\nSAMPLE = {'size': 1}\n"
        disc, run = self.home / "discover", self.home / "runner"
        for home in (disc, run):
            start = home / "suite"
            start.mkdir(parents=True)
            (start / "test_probe.py").write_text(body, encoding="utf-8")
            (start / "json.py").write_text(helper, encoding="utf-8")
        env = clean_env(self.home)
        old = subprocess.run(
            [sys.executable, "-m", "unittest", "discover", "-s", "suite"],
            cwd=disc, env=env, text=True, capture_output=True, timeout=30,
        )
        new = subprocess.run(
            [sys.executable, str(RUNNER), "--start", "suite"],
            cwd=run, env=clean_env(run), text=True, capture_output=True, timeout=30,
        )
        self.assertEqual(old.returncode, 1, old.stderr)
        self.assertTrue((disc / "executed").is_file(), old.stderr)
        self.assertEqual(new.returncode, 0, new.stderr)
        self.assertTrue((run / "executed").is_file(), new.stderr)
        self.assert_bookends(new.stderr)

    def test_r502_a_skip_that_looks_at_main_file(self) -> None:
        """Known miss (INTSPD3-R-502): a skip that looks at __main__.__file__.

        Known misses, the reason why this is no gate; if one of them stops being missed, the test fails and the doc is changed.
        """
        self.assertIn(MISS, self.test_r502_a_skip_that_looks_at_main_file.__doc__)
        body = (
            "import __main__, unittest\n"
            "from pathlib import Path\n"
            "@unittest.skipUnless(getattr(__main__, '__file__', None), 'requires a file-backed entry point for spawn')\n"
            "class ScriptMode(unittest.TestCase):\n"
            "    def test_launch(self):\n"
            "        Path('executed').touch()\n"
            "        self.fail('RED')\n"
        )
        old, new, run = self._miss({"test_probe.py": body})
        self.assertEqual(old.returncode, 1, old.stderr)
        self.assertTrue((self.home / "discover" / "executed").is_file(), old.stderr)
        self.assertEqual(new.returncode, 0, new.stderr)
        self.assertFalse((run / "executed").exists(), new.stderr)
        self.assert_bookends(new.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
