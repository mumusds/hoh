"""Review scenes for the real-command bundle runner (INT-SPEED-3 round 1).

Each scene runs the real `python3 -m unittest discover` and the runner. Where the
ruling says the verdict is the process status, the two exit statuses match. The
differences the ruling keeps are asserted on their own.
"""
from __future__ import annotations

import ast
import fcntl
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RUNNER = ROOT / "tools" / "bundle_runner.py"
PRE = "import os, sys, unittest, atexit, time, threading, signal, subprocess\nfrom pathlib import Path\n"
JOBS_MESSAGE = "bundle_runner: HOH_BUNDLE_JOBS is not a positive integer\n"
# CI or a check refuses before a run. A test starts the runner without them.
_NOT_A_RUN = (
    "CI",
    "GITHUB_ACTIONS",
    "HOH_DELEGATED_TASK",
    "HOH_EVIDENCE_DIR",
    "HOH_CHECK_ID",
    "HOH_CANDIDATE_ID",
    "HOH_SPEC_SHA256",
    "HOH_CANDIDATE_FILE",
    "HOH_CHECK_RECORD_ID",
)


def _drop_ci(env: dict[str, str]) -> dict[str, str]:
    for key in _NOT_A_RUN:
        env.pop(key, None)
    return env


def case(body: str, after: str = "") -> str:
    return PRE + "class X(unittest.TestCase):\n    def test_target(self):\n" + textwrap.indent(body, "        ") + "\n" + after + "\n"


def published(name: str) -> str:
    """Source that writes this process's pid and start ticks (field 22 of /proc/self/stat)."""
    return (
        "raw=Path('/proc/self/stat').read_bytes();"
        f"Path({name!r}).write_text(str(os.getpid())+' '+raw[raw.rfind(b')')+2:].split()[19].decode())"
    )


def read_pair(path: Path) -> tuple[int, str] | None:
    try:
        text = path.read_text().split()
    except OSError:
        return None
    if len(text) != 2:
        return None
    try:
        pid = int(text[0])
    except ValueError:
        return None
    ticks = text[1]
    if pid <= 1 or not ticks.isdigit():
        return None
    return pid, ticks


def ticks_of(pid: int) -> str | None:
    if pid <= 1:
        return None
    try:
        raw = Path(f"/proc/{pid}/stat").read_bytes()
    except OSError:
        return None
    end = raw.rfind(b")")
    if end < 0:
        return None
    fields = raw[end + 2 :].split()
    if len(fields) < 20:
        return None
    try:
        return fields[19].decode("ascii")
    except UnicodeDecodeError:
        return None


def alive(pid: int, ticks: str) -> bool:
    return ticks_of(pid) == ticks


def kill_verified(pid: int, ticks: str | None) -> None:
    if ticks is None or not alive(pid, ticks):
        return
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


class Scenes(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="hoh-bundle-scenes-")
        self.addCleanup(self.tmp.cleanup)
        self.home = Path(self.tmp.name)

    def place(self, sources: dict[str, str]) -> Path:
        start = self.home / "tests" / "bundle"
        start.mkdir(parents=True, exist_ok=True)
        for name, body in sources.items():
            (start / name).write_text(body, encoding="utf-8")
        return start

    def run_both(self, sources: dict[str, str], extra: dict[str, str] | None = None, exe: str | None = None):
        # Each command starts from the same sources. A shared directory lets the first
        # command's files (a cache the test writes) change what the second command runs.
        exe = exe or sys.executable
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        if extra:
            env.update(extra)
        _drop_ci(env)
        outs = []
        for label, argv in (
            ("discover", [exe, "-m", "unittest", "discover", "-s", "tests/bundle", "-p", "test_*.py", "-v"]),
            ("runner", [exe, str(RUNNER)]),
        ):
            home = self.home / label
            if home.exists():
                shutil.rmtree(home)
            start = home / "tests" / "bundle"
            start.mkdir(parents=True)
            for name, body in sources.items():
                (start / name).write_text(body, encoding="utf-8")
            run_env = dict(env)
            if label == "runner":
                run_env["TMPDIR"] = str(home)
            outs.append(subprocess.run(
                argv, cwd=home, env=run_env, text=True, capture_output=True, timeout=30,
            ))
        return outs[0], outs[1]

    def assert_same_status(self, name: str, sources: dict[str, str], extra: dict[str, str] | None = None) -> None:
        old, new = self.run_both(sources, extra)
        self.assertEqual(new.returncode, old.returncode, f"{name}\nold {old.returncode}\nnew {new.returncode}\n{new.stderr}")

    def test_stdout_bare_failed_matches_the_real_command(self) -> None:
        self.assert_same_status("stdout_bare_failed", {"test_x.py": case("print('FAILED')\nself.assertEqual(2, 3)")})

    def test_stderr_at_exit_failed_matches_the_real_command(self) -> None:
        self.assert_same_status("stderr_at_exit_failed", {"test_x.py": case("atexit.register(lambda: print('FAILED', file=sys.stderr))\nself.fail('real failure')")})

    def test_stderr_thread_failed_matches_the_real_command(self) -> None:
        self.assert_same_status("stderr_thread_failed", {"test_x.py": case("threading.Thread(target=lambda: (time.sleep(0.12), print('FAILED', file=sys.stderr))).start()\nself.fail('real failure')")})

    def test_late_child_matches_the_real_command(self) -> None:
        body = "p=subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(0.05); print(\"FAILED\")'])\natexit.register(p.wait)\nself.fail('real failure')"
        self.assert_same_status("late_child", {"test_x.py": case(body)})

    def test_os_exit_after_failed_is_a_disagreement(self) -> None:
        # Replaces test_os_exit_after_failed_matches_the_real_command: the process exits 0 and the record says failure.
        old, new = self.run_both({"test_x.py": case("atexit.register(os._exit, 0)\nself.fail('real failure')")})
        self.assertEqual(old.returncode, 0, old.stderr)
        self.assertNotEqual(new.returncode, 0, new.stderr)
        self.assertIn("disagrees", new.stderr)

    def test_os_exit_after_pass_matches_the_real_command(self) -> None:
        self.assert_same_status("os_exit_after_pass", {"test_x.py": case("atexit.register(os._exit, 7)")})

    def test_atexit_signal_matches_the_real_command(self) -> None:
        self.assert_same_status("atexit_signal", {"test_x.py": case("atexit.register(signal.raise_signal, signal.SIGTERM)")})

    def test_module_teardown_kill_matches_the_real_command(self) -> None:
        self.assert_same_status("module_teardown_kill", {"test_x.py": case("pass", "def tearDownModule():\n    signal.raise_signal(signal.SIGTERM)\n")})

    def test_setup_module_skip_matches_the_real_command(self) -> None:
        self.assert_same_status("class_skip", {"test_x.py": case("pass", "def setUpModule():\n    raise unittest.SkipTest('no facility')\n")})

    def test_setup_class_skip_matches_the_real_command(self) -> None:
        after = "X.setUpClass = classmethod(lambda cls: (_ for _ in ()).throw(unittest.SkipTest('no fixture')))\n"
        self.assert_same_status("setup_class_skip", {"test_x.py": case("pass", after)})

    def test_load_tests_switch_matches_the_real_command(self) -> None:
        after = (
            "def load_tests(loader, tests, pattern):\n"
            "    if not Path('cache').exists():\n"
            "        Path('cache').touch()\n"
            "        return tests\n"
            "    return unittest.TestSuite([unittest.FunctionTestCase(lambda: None)])\n"
        )
        self.assert_same_status("load_tests_switch", {"test_x.py": case("self.fail('selected')", after)})

    def test_import_error_disappears_matches_the_real_command(self) -> None:
        src = PRE + "if not Path('cache').exists():\n    Path('cache').touch()\n    raise RuntimeError('first import error')\n" + case("pass")
        self.assert_same_status("import_error_disappears", {"test_x.py": src})

    def test_atexit_exit_5_matches_the_real_command(self) -> None:
        self.assert_same_status("exit_5", {"test_x.py": case("atexit.register(os._exit, 5)")})

    def test_empty_after_ok_matches_the_real_command(self) -> None:
        self.assert_same_status("empty_after_ok", {"test_x.py": case("atexit.register(lambda: unittest.TextTestRunner().run(unittest.TestSuite()))")})

    def test_failed_incomplete_matches_the_real_command(self) -> None:
        self.assert_same_status("failed_incomplete", {"test_x.py": case("atexit.register(lambda: print('FAILED (skipped=1)', file=sys.stderr))\nself.fail('assertion')")})

    def test_preload_failure_matches_the_real_command(self) -> None:
        after = (
            "def load_tests(loader, tests, pattern):\n"
            "    if not Path('cache').exists():\n"
            "        Path('cache').touch()\n"
            "        raise RuntimeError('incomplete registration')\n"
            "    return tests\n"
        )
        self.assert_same_status("preload_failure", {"test_x.py": case("pass", after)})

    def test_legal_nested_failure_matches_the_real_command(self) -> None:
        body = "def fail_inner():\n    def fail():\n        assert False\n    unittest.TextTestRunner().run(unittest.FunctionTestCase(fail))\natexit.register(fail_inner)"
        self.assert_same_status("legal_nested", {"test_x.py": case(body)})

    def test_nested_short_pass_matches_the_real_command(self) -> None:
        body = "def run_one():\n    unittest.TextTestRunner().run(unittest.FunctionTestCase(lambda: None))\natexit.register(run_one)"
        self.assert_same_status("nested_short_pass", {"test_x.py": case(body, "X.test_more = lambda self: None\n")})

    def test_cwd_change_matches_the_real_command(self) -> None:
        body = (
            "origin = Path.cwd()\n"
            "(origin / 'bundle_subject.py').write_text('actual = 2')\n"
            "fixture = origin / 'fixture'\n"
            "fixture.mkdir()\n"
            "(fixture / 'bundle_subject.py').write_text('actual = 1')\n"
            "try:\n"
            "    os.chdir(fixture)\n"
            "    import bundle_subject\n"
            "    self.assertEqual(bundle_subject.actual, 1)\n"
            "finally:\n"
            "    os.chdir(origin)\n"
        )
        self.assert_same_status("cwd_change", {"test_x.py": case(body)})

    def test_forced_color_matches_the_real_command(self) -> None:
        extra = {"PYTHON_COLORS": "1", "NO_COLOR": "", "FORCE_COLOR": "1", "TERM": "xterm-256color"}
        self.assert_same_status("forced_color", {"test_x.py": case("pass")}, extra)

    def test_subtest_fail_matches_the_real_command(self) -> None:
        self.assert_same_status("subtest_fail", {"test_x.py": case("for i in range(3):\n    with self.subTest(i=i):\n        self.assertEqual(i, 2)")})

    def test_import_skip_matches_the_real_command(self) -> None:
        self.assert_same_status("import_skip", {"test_x.py": PRE + "raise unittest.SkipTest('import')\n"})

    def test_module_teardown_error_matches_the_real_command(self) -> None:
        self.assert_same_status("module_teardown_fail", {"test_x.py": case("pass", "def tearDownModule():\n    raise RuntimeError('module cleanup')\n")})

    def test_prefixed_ran_line_follows_the_record(self) -> None:
        # Replaces test_prefixed_ran_line_is_a_refusal: a prefixed printed line is not the verdict.
        body = "run = sys.stderr.write\ndef write(s):\n    return run('prefix ' + s if s.startswith(('Ran ', 'OK')) else s)\nsys.stderr.write = write"
        old, new = self.run_both({"test_x.py": case(body)})
        self.assertEqual(old.returncode, 0, old.stderr)
        self.assertEqual(new.returncode, 0, new.stderr)

    def test_bad_job_counts_exit_2_without_the_value(self) -> None:
        for bad in ("²", "01", "0"):
            with self.subTest(bad=bad):
                _old, new = self.run_both({"test_x.py": case("pass")}, {"HOH_BUNDLE_JOBS": bad})
                self.assertEqual(new.returncode, 2)
                self.assertEqual(new.stderr, JOBS_MESSAGE)

    def test_an_empty_module_beside_a_real_one_is_a_failure(self) -> None:
        old, new = self.run_both({"test_a.py": "", "test_b.py": case("pass")})
        self.assertEqual(old.returncode, 0, old.stderr)
        self.assertNotEqual(new.returncode, 0, new.stderr)
        self.assertEqual(new.returncode, 5, new.stderr)

    def test_a_nested_package_missing_from_shards_is_not_a_green_run(self) -> None:
        # Replaces test_a_nested_package_is_refused_by_relative_path: discovery runs the package, no shard does.
        start = self.place({})
        pkg = start / "extras"
        pkg.mkdir()
        (pkg / "__init__.py").write_text("", encoding="utf-8")
        (pkg / "test_a.py").write_text(case("pass"), encoding="utf-8")
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        old = subprocess.run(
            [sys.executable, "-m", "unittest", "discover", "-s", "tests/bundle", "-p", "test_*.py", "-v"],
            cwd=self.home, env=env, text=True, capture_output=True, timeout=30,
        )
        runner_env = dict(env)
        runner_env["TMPDIR"] = str(self.home)
        _drop_ci(runner_env)
        new = subprocess.run([sys.executable, str(RUNNER)], cwd=self.home, env=runner_env, text=True, capture_output=True, timeout=30)
        self.assertEqual(old.returncode, 0, old.stderr)
        self.assertEqual(new.returncode, 1, new.stderr)
        self.assertIn("extras.test_a.X.test_target", new.stderr)
        # A word of its own: the runner names its temporary directories, and their random part may hold "ok" (FLAKE-141).
        self.assertNotRegex(new.stderr, r"(?i)(?<![\w/-])ok(?![\w/-])")

    def test_an_import_conflict_across_modules_is_not_a_green_run(self) -> None:
        # Replaces the first half of test_separate_interpreters_drop_import_state_the_ruling_accepts.
        # One discovery imports both modules and fails; the shards do not collect that failed id.
        conflict = {
            "test_a.py": case("pass"),
            "test_b.py": PRE + "if 'test_a' in sys.modules:\n    raise RuntimeError('double registration')\n" + case("pass"),
        }
        old, new = self.run_both(conflict)
        self.assertEqual(old.returncode, 1, old.stderr)
        self.assertNotEqual(new.returncode, 0, new.stderr)

    def test_separate_interpreters_drop_import_state_the_ruling_accepts(self) -> None:
        # Separate processes do not share builtins, and the ruling accepts that when the ids match.
        same = {
            "test_a.py": PRE + "import builtins\nbuiltins.registered = True\n" + case("pass"),
            "test_b.py": case("import builtins\nself.assertFalse(getattr(builtins, 'registered', False))"),
        }
        old, new = self.run_both(same)
        self.assertEqual(old.returncode, 1, old.stderr)
        self.assertEqual(new.returncode, 0, new.stderr)

    def test_the_source_is_the_real_command_only(self) -> None:
        text = RUNNER.read_text(encoding="utf-8")
        for banned in ("--worker", "match_unittest_invocation", "_make_failed_import_test", "start_new_session", "killpg"):
            self.assertNotIn(banned, text, banned)
        imported: set[str] = set()
        for node in ast.walk(ast.parse(text)):
            if isinstance(node, ast.Import):
                imported.update(alias.name.split(".")[0] for alias in node.names)
            elif isinstance(node, ast.ImportFrom) and node.module:
                imported.add(node.module.split(".")[0])
        self.assertNotIn("unittest", imported)
        self.assertIn("-m", text)
        self.assertIn("discover", text)

    def _one_and_runner(self, home: Path) -> tuple[subprocess.CompletedProcess[str], subprocess.CompletedProcess[str]]:
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        one = subprocess.run(
            [sys.executable, "-m", "unittest", "discover", "-s", "tests/bundle", "-v"],
            cwd=home, env=env, text=True, capture_output=True, timeout=30,
        )
        run_env = dict(env)
        run_env["TMPDIR"] = str(home)
        run_env["HOH_BUNDLE_JOBS"] = "1"
        _drop_ci(run_env)
        runner = subprocess.run(
            [sys.executable, str(RUNNER)], cwd=home, env=run_env, text=True, capture_output=True, timeout=30,
        )
        return one, runner

    def test_r300_a_package_file_link_is_not_a_green_run(self) -> None:
        # Codex R-300: one discovery runs the packaged link; the runner must not exit 0.
        home = self.home / "r300"
        start = home / "tests" / "bundle"
        pkg = start / "pkg"
        pkg.mkdir(parents=True)
        (start / "test_ok.py").write_text(
            "import unittest\nclass Good(unittest.TestCase):\n    def test_ok(self):\n        pass\n", encoding="utf-8"
        )
        (pkg / "__init__.py").write_text("", encoding="utf-8")
        (pkg / "red.txt").write_text(
            "import unittest\nclass Bad(unittest.TestCase):\n    def test_red(self):\n        self.fail('RED')\n",
            encoding="utf-8",
        )
        (pkg / "test_red.py").symlink_to("red.txt")
        one, runner = self._one_and_runner(home)
        self.assertNotEqual(one.returncode, 0, one.stderr)
        self.assertNotEqual(runner.returncode, 0, runner.stderr)

    def test_r301_loaders_one_discovery_runs_are_not_a_green_run(self) -> None:
        # Codex R-301: each of these loaders makes one discovery fail and the present runner exit 0.
        red = "import unittest\nclass Bad(unittest.TestCase):\n    def test_red(self):\n        self.fail('RED')\n"
        forward = (
            "\ndef load_tests(loader, tests, pattern):\n"
            "    tests.addTests(unittest.TestLoader().discover('plugins', pattern=pattern))\n"
            "    return tests\n"
        )
        forms = {
            "standard": "import unittest\nclass Good(unittest.TestCase):\n    def test_ok(self):\n        pass\n" + forward,
            "posonly": "import unittest\nclass Good(unittest.TestCase):\n    def test_ok(self):\n        pass\n"
            + forward.replace("tests, pattern):", "tests, pattern, /):"),
            "star": "import unittest\nclass Good(unittest.TestCase):\n    def test_ok(self):\n        pass\n"
            + forward.replace("tests, pattern):", "tests, *args):").replace("pattern=pattern", "pattern=args[0]"),
        }
        for name, source in forms.items():
            with self.subTest(form=name):
                home = self.home / name
                start = home / "tests" / "bundle"
                start.mkdir(parents=True)
                (home / "plugins").mkdir()
                (home / "plugins" / "test_math.py").write_text(red, encoding="utf-8")
                (start / "test_plugins.py").write_text(source, encoding="utf-8")
                one, runner = self._one_and_runner(home)
                self.assertNotEqual(one.returncode, 0, one.stderr)
                self.assertNotEqual(runner.returncode, 0, runner.stderr)
        with self.subTest(form="helper"):
            home = self.home / "helper"
            start = home / "tests" / "bundle"
            start.mkdir(parents=True)
            (home / "plugins").mkdir()
            (home / "plugins" / "test_math.py").write_text(red, encoding="utf-8")
            (start / "plugin_support.py").write_text("import unittest\n" + forward, encoding="utf-8")
            (start / "test_plugins.py").write_text(
                "import unittest\nclass Good(unittest.TestCase):\n    def test_ok(self):\n        pass\n"
                "from plugin_support import load_tests\n",
                encoding="utf-8",
            )
            one, runner = self._one_and_runner(home)
            self.assertNotEqual(one.returncode, 0, one.stderr)
            self.assertNotEqual(runner.returncode, 0, runner.stderr)
        with self.subTest(form="package"):
            home = self.home / "package"
            start = home / "tests" / "bundle"
            start.mkdir(parents=True)
            (home / "plugins").mkdir()
            (home / "plugins" / "test_math.py").write_text(red, encoding="utf-8")
            pkg = start / "pkg"
            pkg.mkdir()
            (pkg / "__init__.py").write_text("import unittest\n" + forward, encoding="utf-8")
            (start / "test_ok.py").write_text(
                "import unittest\nclass Good(unittest.TestCase):\n    def test_ok(self):\n        pass\n",
                encoding="utf-8",
            )
            one, runner = self._one_and_runner(home)
            self.assertNotEqual(one.returncode, 0, one.stderr)
            self.assertNotEqual(runner.returncode, 0, runner.stderr)

    def test_r302_an_import_time_count_does_not_hide_an_empty_module(self) -> None:
        # Codex R-302 / Claude R-352: an inner suite at import must not make the empty module pass.
        home = self.home / "r302"
        start = home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_empty.py").write_text(
            "import unittest\nunittest.TextTestRunner().run(unittest.FunctionTestCase(lambda: None))\n",
            encoding="utf-8",
        )
        (start / "test_ok.py").write_text(
            "import unittest\nclass Good(unittest.TestCase):\n    def test_ok(self):\n        pass\n",
            encoding="utf-8",
        )
        _one, runner = self._one_and_runner(home)
        self.assertEqual(runner.returncode, 5, runner.stderr)

    def test_r306_a_passing_package_is_not_a_green_run(self) -> None:
        # One discovery exits 0. No top-level shard runs the package, so omitting the id comparison would exit 0.
        home = self.home / "r306pkg"
        start = home / "tests" / "bundle"
        pkg = start / "pkg"
        pkg.mkdir(parents=True)
        (pkg / "__init__.py").write_text("", encoding="utf-8")
        (pkg / "test_ok.py").write_text(
            "import unittest\nclass Good(unittest.TestCase):\n    def test_ok(self):\n        pass\n",
            encoding="utf-8",
        )
        one, runner = self._one_and_runner(home)
        self.assertEqual(one.returncode, 0, one.stderr)
        self.assertNotEqual(runner.returncode, 0, runner.stderr)

    def test_r305_a_long_skipped_count_does_not_excuse_an_empty_module(self) -> None:
        home = self.home / "r305"
        start = home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_empty.py").write_text(
            "import atexit, sys\natexit.register(lambda: sys.stderr.write('OK (skipped=12345678901)\\n'))\n",
            encoding="utf-8",
        )
        _one, runner = self._one_and_runner(home)
        self.assertEqual(runner.returncode, 5, runner.stderr)

    def _clean_env(self, home: Path, warn: str | None = None) -> dict[str, str]:
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env.pop("HOH_BUNDLE_JOBS", None)
        env.pop("PYTHONDEVMODE", None)
        env["TMPDIR"] = str(home)
        if warn is None:
            env.pop("PYTHONWARNINGS", None)
        else:
            env["PYTHONWARNINGS"] = warn
        return _drop_ci(env)

    def _runner(self, home: Path, env: dict[str, str], timeout: float = 30) -> subprocess.CompletedProcess[str]:
        run_env = _drop_ci(dict(env))
        run_env["HOH_BUNDLE_JOBS"] = "1"
        return subprocess.run(
            [sys.executable, str(RUNNER)], cwd=home, env=run_env, text=True, capture_output=True, timeout=timeout,
        )

    def test_r402_a_shard_sees_the_same_run_as_one_discovery(self) -> None:
        # The clause, not one case: what a test can see under `python -m unittest discover -s D -p F -v`
        # equals what it sees under the shard. The names of __main__ may differ: the shard is `python -c`
        # (its __main__ has no file), while `-m unittest` names unittest.__main__. Anything else that differs is red.
        probe = textwrap.dedent(
            """\
            import hashlib, json, os, signal, sys, unittest, warnings
            def present(obj, name):
                return getattr(obj, name) if hasattr(obj, name) else None
            def find_runner():
                frame = sys._getframe()
                while frame is not None:
                    for obj in frame.f_locals.values():
                        try:
                            names = [cls.__name__ for cls in type(obj).__mro__]
                        except Exception:
                            continue
                        if "TextTestRunner" in names:
                            return obj
                    frame = frame.f_back
                return None
            def handler(sig):
                got = signal.getsignal(sig)
                if got is signal.SIG_DFL:
                    return "DFL"
                if got is signal.SIG_IGN:
                    return "IGN"
                return getattr(got, "__name__", type(got).__name__)
            def snap(result):
                runner = find_runner()
                keys = sorted(os.environ)
                main = sys.modules.get("__main__")
                spec = getattr(main, "__spec__", None)
                data = {
                    "argv": list(sys.argv),
                    "path": list(sys.path),
                    "cwd": os.getcwd(),
                    "flags": [int(item) for item in sys.flags],
                    "warnoptions": list(sys.warnoptions),
                    "filters": [(item[0], getattr(item[2], "__name__", str(item[2])), item[3]) for item in warnings.filters],
                    "result": {
                        "failfast": result.failfast, "buffer": result.buffer,
                        "tb_locals": present(result, "tb_locals"), "dots": present(result, "dots"),
                        "showAll": present(result, "showAll"), "durations": present(result, "durations"),
                    },
                    "runner": None if runner is None else {
                        "warnings": runner.warnings, "verbosity": runner.verbosity,
                        "durations": present(runner, "durations"),
                    },
                    "handlers": {"INT": handler(signal.SIGINT), "TERM": handler(signal.SIGTERM), "HUP": handler(signal.SIGHUP)},
                    "env_keys": keys,
                    "env_key_sha256": {key: hashlib.sha256(os.environ[key].encode()).hexdigest() for key in keys},
                    "main_name": getattr(main, "__name__", None),
                    "main_file": getattr(main, "__file__", None),
                    "main_spec": None if spec is None else getattr(spec, "name", None),
                }
                dest = os.environ["HOH_PROBE_OUT"]
                with open(dest + ".part", "w", encoding="utf-8") as handle:
                    json.dump(data, handle)
                os.replace(dest + ".part", dest)
            class Probe(unittest.TestCase):
                def run(self, result=None):
                    if result is not None:
                        snap(result)
                    return super().run(result)
                def test_see(self):
                    pass
            """
        )
        allowed = {"main_file", "main_name", "main_spec"}
        for label, warn, expect in (("plain", None, "default"), ("warnoption", "ignore", None)):
            with self.subTest(label=label):
                home = self.home / "r402" / label
                start = home / "tests" / "bundle"
                start.mkdir(parents=True)
                (start / "test_probe.py").write_text(probe, encoding="utf-8")
                env = self._clean_env(home, warn)
                env["HOH_PROBE_OUT"] = str(home / "probe-out.json")
                one = subprocess.run(
                    [sys.executable, "-m", "unittest", "discover", "-s", "tests/bundle", "-p", "test_probe.py", "-v"],
                    cwd=home, env=env, text=True, capture_output=True, timeout=30,
                )
                self.assertEqual(one.returncode, 0, one.stderr)
                seen = json.loads((home / "probe-out.json").read_text(encoding="utf-8"))
                (home / "probe-out.json").unlink()
                self.assertEqual(seen["runner"]["warnings"], expect, label)
                runner = self._runner(home, env)
                self.assertTrue((home / "probe-out.json").is_file(), f"shard wrote no probe rc={runner.returncode}")
                got = json.loads((home / "probe-out.json").read_text(encoding="utf-8"))
                self._same_view(seen, got, allowed)

    def _same_view(self, left: dict, right: dict, allowed: set[str]) -> None:
        env_l = left.pop("env_key_sha256")
        env_r = right.pop("env_key_sha256")
        keys_l = left.pop("env_keys")
        keys_r = right.pop("env_keys")
        self.assertEqual(keys_l, keys_r, "environment names differ")
        differ = sorted(key for key in keys_l if env_l.get(key) != env_r.get(key))
        self.assertEqual(differ, [], "environment values differ")
        for key in sorted(set(left) | set(right)):
            if key in allowed:
                continue
            self.assertEqual(left.get(key), right.get(key), key)

    def test_r402_an_unclosed_file_fails_on_both_commands(self) -> None:
        # Codex R-402: ResourceWarning caught inside the test. One discovery fails; a shard must too.
        body = (
            "import unittest, warnings\n"
            "class Example(unittest.TestCase):\n"
            "    def test_no_resource_leak(self):\n"
            "        with warnings.catch_warnings(record=True) as found:\n"
            "            data = open(__file__).read()\n"
            "        self.assertEqual([w.category.__name__ for w in found], [])\n"
        )
        home = self.home / "r402leak"
        start = home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_io.py").write_text(body, encoding="utf-8")
        one, runner = self._warn_pair(home)
        self.assertEqual(one.returncode, 1, one.stderr)
        self.assertEqual(runner.returncode, 1, runner.stderr)

    def test_r402_a_deprecation_warning_caught_in_a_test_fails_on_both(self) -> None:
        # Claude R-450: DeprecationWarning caught inside the test, beside the resource-warning scene.
        home = self.home / "r402dep"
        start = home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "product.py").write_text(
            "import warnings\n"
            "def call():\n"
            "    warnings.warn('call() goes away', DeprecationWarning, stacklevel=2)\n",
            encoding="utf-8",
        )
        (start / "test_quiet.py").write_text(
            "import unittest, warnings\n"
            "import product\n"
            "class T(unittest.TestCase):\n"
            "    def test_the_call_warns_of_nothing(self):\n"
            "        with warnings.catch_warnings(record=True) as seen:\n"
            "            product.call()\n"
            "        self.assertEqual([str(w.message) for w in seen], [])\n",
            encoding="utf-8",
        )
        one, runner = self._warn_pair(home)
        self.assertEqual(one.returncode, 1, one.stderr)
        self.assertEqual(runner.returncode, 1, runner.stderr)

    def _warn_pair(self, home: Path) -> tuple[subprocess.CompletedProcess[str], subprocess.CompletedProcess[str]]:
        env = self._clean_env(home)
        one = subprocess.run(
            [sys.executable, "-m", "unittest", "discover", "-s", "tests/bundle", "-v"],
            cwd=home, env=env, text=True, capture_output=True, timeout=30,
        )
        return one, self._runner(home, env)

    def _bomb(self, how: str) -> str:
        action = "os._exit(7)" if how == "exit" else "os.kill(os.getpid(), signal.SIGKILL)"
        return (
            "import atexit, os, signal, sys, unittest\n"
            "from pathlib import Path\n"
            "def bomb():\n"
            "    if '-p' not in sys.argv:\n"
            "        Path('list-atexit').write_text('1')\n"
            f"        {action}\n"
            "atexit.register(bomb)\n"
            "class T(unittest.TestCase):\n"
            "    def test_ran(self):\n"
            "        Path('ran-shard').write_text('yes')\n"
        )

    def test_r400_exit_7_after_the_list_starts_no_shard(self) -> None:
        home = self.home / "r400exit"
        start = home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_bomb.py").write_text(self._bomb("exit"), encoding="utf-8")
        runner = self._runner(home, self._clean_env(home))
        self.assertTrue((home / "list-atexit").is_file(), "the discovery never reached its exit")
        self.assertEqual(runner.returncode, 7, runner.stderr)
        self.assertFalse((home / "ran-shard").exists(), "a shard started after the discovery exited 7")

    def test_r400_sigkill_after_the_list_starts_no_shard(self) -> None:
        home = self.home / "r400kill"
        start = home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_bomb.py").write_text(self._bomb("kill"), encoding="utf-8")
        runner = self._runner(home, self._clean_env(home))
        self.assertTrue((home / "list-atexit").is_file(), "the discovery never reached its exit")
        self.assertEqual(runner.returncode, -signal.SIGKILL, runner.stderr)
        self.assertFalse((home / "ran-shard").exists(), "a shard started after the discovery was killed")

    def _interrupt(self, home: Path, source: str) -> subprocess.CompletedProcess[str]:
        start = home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_probe.py").write_text(source, encoding="utf-8")
        env = self._clean_env(home)
        env["HOH_BUNDLE_JOBS"] = "1"
        env["HOH_INTERRUPT_SCENE"] = "1"
        proc = subprocess.Popen(
            [sys.executable, str(RUNNER)], cwd=home, env=env, text=True,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True,
        )
        ticks = ticks_of(proc.pid)
        self.addCleanup(lambda: kill_verified(proc.pid, ticks))

        def stop_shard() -> None:
            path = home / "shard.id"
            if path.is_file():
                parts = path.read_text().split()
                if len(parts) >= 2:
                    kill_verified(int(parts[0]), parts[1])
            if proc.poll() is None:
                kill_verified(proc.pid, ticks)
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass

        self.addCleanup(stop_shard)
        path = home / "shard.id"
        deadline = time.monotonic() + 10
        while not (path.is_file() and path.stat().st_size > 0):
            self.assertLess(time.monotonic(), deadline, "shard id did not appear")
            self.assertIsNone(proc.poll(), "runner ended before the shard id")
            time.sleep(0.05)
        pid_s, born, ppid_s = path.read_text().split()
        pid, ppid = int(pid_s), int(ppid_s)
        self.assertEqual(ppid, proc.pid)
        self.assertGreater(pid, 1)
        self.assertEqual(ticks_of(pid), born)
        os.kill(pid, signal.SIGINT)
        out, err = proc.communicate(timeout=20)
        return subprocess.CompletedProcess(proc.args, proc.returncode, out, err)

    def test_r401_an_interrupt_runs_one_of_two_tests(self) -> None:
        # Codex R-401 scene A: installHandler, SIGINT during the first test, the failing second test never runs.
        source = (
            "import os, time, unittest\n"
            "from pathlib import Path\n"
            "unittest.installHandler()\n"
            "def mark():\n"
            "    raw = Path('/proc/self/stat').read_bytes()\n"
            "    ticks = raw[raw.rfind(b')') + 2:].split()[19].decode()\n"
            "    Path('shard.id').write_text(f'{os.getpid()} {ticks} {os.getppid()}')\n"
            "class T(unittest.TestCase):\n"
            "    def test_first(self):\n"
            "        mark()\n"
            "        if os.environ.get('HOH_INTERRUPT_SCENE'):\n"
            "            time.sleep(4)\n"
            "    def test_second(self):\n"
            "        Path('red').write_text('ran')\n"
            "        self.fail('RED')\n"
        )
        quiet = self.home / "r401a-quiet"
        start = quiet / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_probe.py").write_text(source, encoding="utf-8")
        plain = self._runner(quiet, self._clean_env(quiet))
        self.assertEqual(plain.returncode, 1, plain.stderr)
        self.assertTrue((quiet / "red").is_file())
        home = self.home / "r401a"
        got = self._interrupt(home, source)
        self.assertIn("status 0", got.stderr, got.stderr)
        self.assertNotEqual(got.returncode, 0, got.stderr)
        self.assertFalse((home / "red").exists(), "the failing test ran after the stop")

    def test_r401_an_interrupt_in_setup_runs_no_test(self) -> None:
        # Codex R-401 scene B: SIGINT during Optional.setUpClass, Required.test_red never runs.
        source = (
            "import os, time, unittest\n"
            "from pathlib import Path\n"
            "unittest.installHandler()\n"
            "def mark():\n"
            "    raw = Path('/proc/self/stat').read_bytes()\n"
            "    ticks = raw[raw.rfind(b')') + 2:].split()[19].decode()\n"
            "    Path('shard.id').write_text(f'{os.getpid()} {ticks} {os.getppid()}')\n"
            "class Optional(unittest.TestCase):\n"
            "    @classmethod\n"
            "    def setUpClass(cls):\n"
            "        mark()\n"
            "        if os.environ.get('HOH_INTERRUPT_SCENE'):\n"
            "            time.sleep(4)\n"
            "        raise unittest.SkipTest('optional fixture unavailable')\n"
            "    def test_optional(self):\n"
            "        Path('optional').write_text('ran')\n"
            "class Required(unittest.TestCase):\n"
            "    def test_red(self):\n"
            "        Path('red').write_text('ran')\n"
            "        self.fail('RED')\n"
        )
        quiet = self.home / "r401b-quiet"
        start = quiet / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_probe.py").write_text(source, encoding="utf-8")
        plain = self._runner(quiet, self._clean_env(quiet))
        self.assertEqual(plain.returncode, 1, plain.stderr)
        self.assertTrue((quiet / "red").is_file())
        home = self.home / "r401b"
        got = self._interrupt(home, source)
        self.assertIn("status 0", got.stderr, got.stderr)
        self.assertNotEqual(got.returncode, 0, got.stderr)
        self.assertFalse((home / "red").exists(), "the required test ran after the stop")
        self.assertFalse((home / "optional").exists())

    def test_r404_a_250_byte_file_name_matches_one_discovery(self) -> None:
        name = "test_" + "n" * 242 + ".py"
        self.assertEqual(len(name.encode()), 250)
        body = "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self):\n        pass\n"
        home = self.home / "r404"
        start = home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / name).write_text(body, encoding="utf-8")
        one, runner = self._warn_pair(home)
        self.assertEqual(one.returncode, 0, one.stderr)
        self.assertEqual(runner.returncode, 0, runner.stderr)

    def test_r454_a_signal_during_discovery_is_status_minus_15(self) -> None:
        # R-454: SIGTERM while the list import is still running. Status -15, and that child is gone.
        home = self.home / "r454"
        start = home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_sleep.py").write_text(
            "import os, time\n"
            "from pathlib import Path\n"
            "raw = Path('/proc/self/stat').read_bytes()\n"
            "ticks = raw[raw.rfind(b')') + 2:].split()[19].decode()\n"
            "Path('list.id').write_text(f'{os.getpid()} {ticks} {os.getppid()}')\n"
            "time.sleep(30)\n"
            "import unittest\n"
            "class T(unittest.TestCase):\n"
            "    def test_ok(self):\n"
            "        pass\n",
            encoding="utf-8",
        )
        env = self._clean_env(home)
        env["HOH_BUNDLE_JOBS"] = "1"
        proc = subprocess.Popen(
            [sys.executable, str(RUNNER)], cwd=home, env=env, text=True,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True,
        )
        born_runner = ticks_of(proc.pid)
        self.addCleanup(lambda: kill_verified(proc.pid, born_runner))
        path = home / "list.id"
        deadline = time.monotonic() + 10
        while not (path.is_file() and path.stat().st_size > 0):
            self.assertLess(time.monotonic(), deadline, "list child did not appear")
            self.assertIsNone(proc.poll(), "runner ended before the list child")
            time.sleep(0.05)
        pid_s, born, ppid_s = path.read_text().split()
        pid, ppid = int(pid_s), int(ppid_s)
        self.assertEqual(ppid, proc.pid)
        self.assertGreater(pid, 1)
        self.assertEqual(ticks_of(pid), born)
        self.addCleanup(lambda: kill_verified(pid, born))
        os.kill(proc.pid, signal.SIGTERM)
        _out, err = proc.communicate(timeout=20)
        self.assertEqual(proc.returncode, -signal.SIGTERM, err)
        self.assertFalse(alive(pid, born), "the list child is still running")


class Lifecycle(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="hoh-bundle-life-")
        self.addCleanup(self.tmp.cleanup)
        self.home = Path(self.tmp.name)
        self.procs: list[tuple[int, str]] = []

    def tearDown(self) -> None:
        # R-204: keep the identity registered first. A reused pid is not a new process.
        known = {pid for pid, _ticks in self.procs}
        for name in ("worker", "desc"):
            path = self.home / name
            if not path.is_file():
                continue
            pair = read_pair(path)
            if pair is None or pair[0] in known:
                continue
            self.procs.append(pair)
            known.add(pair[0])
        for pid, ticks in self.procs:
            kill_verified(pid, ticks)

    def start(self, source: str, jobs: str = "2") -> tuple[subprocess.Popen[str], object]:
        start = self.home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_a.py").write_text(source, encoding="utf-8")
        lock = (self.home / "lock").open("w")
        fcntl.flock(lock.fileno(), fcntl.LOCK_SH)
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env["HOH_BUNDLE_JOBS"] = jobs
        env["TMPDIR"] = str(self.home)
        _drop_ci(env)
        proc = subprocess.Popen(
            [sys.executable, str(RUNNER)],
            cwd=self.home,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            start_new_session=True,
            pass_fds=(lock.fileno(),),
            env=env,
        )
        ticks = ticks_of(proc.pid)
        self.assertIsNotNone(ticks)
        assert ticks is not None
        self.procs.append((proc.pid, ticks))
        self.addCleanup(lambda p=proc.pid, t=ticks: kill_verified(p, t))
        lock.close()
        return proc, lock

    def note_worker(self, name: str = "worker") -> tuple[int, str]:
        pair = read_pair(self.home / name)
        self.assertIsNotNone(pair, name)
        assert pair is not None
        pid, ticks = pair
        self.assertEqual(ticks_of(pid), ticks, name)
        self.procs.append(pair)
        return pair

    def wait_file(self, name: str, proc: subprocess.Popen[str], limit: float = 10) -> None:
        path = self.home / name
        deadline = time.monotonic() + limit
        while True:
            self.assertLess(time.monotonic(), deadline, name)
            self.assertIsNone(proc.poll(), "runner ended before " + name)
            try:
                if path.is_file() and path.stat().st_size > 0:
                    return
            except OSError:
                pass
            time.sleep(0.02)

    def lock_held(self) -> bool:
        probe = (self.home / "lock").open("r")
        try:
            fcntl.flock(probe.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
        else:
            fcntl.flock(probe.fileno(), fcntl.LOCK_UN)
            return False
        finally:
            probe.close()

    def test_the_module_stays_in_the_group_and_holds_the_inherited_lock(self) -> None:
        source = PRE + "class T(unittest.TestCase):\n    def test_inflight(self):\n        " + published("worker") + "\n        time.sleep(30)\n"
        proc, _lock = self.start(source)
        self.wait_file("worker", proc)
        worker, worker_ticks = self.note_worker()
        self.assertEqual(os.getpgid(worker), os.getpgid(proc.pid))
        self.assertTrue(self.lock_held(), "the module does not hold the inherited descriptor")
        os.kill(proc.pid, signal.SIGKILL)
        proc.wait(timeout=5)
        deadline = time.monotonic() + 3
        while alive(worker, worker_ticks) and time.monotonic() < deadline:
            time.sleep(0.02)
        self.assertFalse(alive(worker, worker_ticks), "PDEATHSIG did not end the module")

    def test_a_term_handler_longer_than_two_seconds_finishes(self) -> None:
        source = (
            PRE
            + "def finish(signum, frame):\n"
            + "    Path('cleanup_start').write_text('1')\n"
            + "    time.sleep(2.5)\n"
            + "    Path('cleanup_end').write_text('1')\n"
            + "    raise SystemExit(0)\n"
            + "signal.signal(signal.SIGTERM, finish)\n"
            + "class T(unittest.TestCase):\n"
            + "    def test_inflight(self):\n"
            + "        " + published("worker") + "\n"
            + "        time.sleep(30)\n"
        )
        proc, _lock = self.start(source)
        self.wait_file("worker", proc)
        self.note_worker()
        os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
        out, _err = proc.communicate(timeout=15)
        self.assertEqual(proc.returncode, -signal.SIGTERM, out)
        self.assertTrue((self.home / "cleanup_end").is_file(), out)
        self.assertNotIn("\nOK\n", "\n" + out)

    def test_int_to_the_group_lets_finally_write_cleanup_end(self) -> None:
        source = (
            PRE
            + "class T(unittest.TestCase):\n"
            + "    def test_inflight(self):\n"
            + "        " + published("worker") + "\n"
            + "        try:\n"
            + "            time.sleep(30)\n"
            + "        finally:\n"
            + "            time.sleep(0.2)\n"
            + "            Path('cleanup_end').write_text('1')\n"
        )
        # A catchable SIGINT. An ignored one matches discovery and does not enter finally; the probe covers that.
        previous = signal.signal(signal.SIGINT, signal.SIG_DFL)
        try:
            proc, _lock = self.start(source)
            self.wait_file("worker", proc)
            self.note_worker()
            os.killpg(os.getpgid(proc.pid), signal.SIGINT)
            out, _err = proc.communicate(timeout=10)
            self.assertEqual(proc.returncode, -signal.SIGINT, out)
            self.assertTrue((self.home / "cleanup_end").is_file(), out)
            self.assertFalse(out.rstrip().endswith("OK"), out)
        finally:
            signal.signal(signal.SIGINT, previous)

    def test_timeout_kill_reaches_a_module_that_ignores_term(self) -> None:
        source = (
            PRE
            + "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            + "class T(unittest.TestCase):\n"
            + "    def test_inflight(self):\n"
            + "        " + published("worker") + "\n"
            + "        time.sleep(30)\n"
        )
        start = self.home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_a.py").write_text(source, encoding="utf-8")
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env["TMPDIR"] = str(self.home)
        _drop_ci(env)
        proc = subprocess.Popen(
            ["timeout", "-k", "0.3", "0.6", sys.executable, str(RUNNER)],
            cwd=self.home, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            start_new_session=True, env=env,
        )
        ticks = ticks_of(proc.pid)
        self.assertIsNotNone(ticks)
        assert ticks is not None
        self.procs.append((proc.pid, ticks))
        self.wait_file("worker", proc)
        worker, worker_ticks = self.note_worker()
        proc.wait(timeout=10)
        # The status a shell sees: GNU timeout kills its own group and ends by the signal, uutils' exits with 137.
        code = proc.returncode
        self.assertEqual(code if code >= 0 else 128 - code, 137)
        deadline = time.monotonic() + 3
        while alive(worker, worker_ticks) and time.monotonic() < deadline:
            time.sleep(0.02)
        self.assertFalse(alive(worker, worker_ticks), "the module is outside the timeout group")

    def test_a_grandchild_that_ignores_term_stays_and_holds_the_lock(self) -> None:
        source = (
            PRE
            + "class T(unittest.TestCase):\n"
            + "    def test_inflight(self):\n"
            + "        if os.fork() == 0:\n"
            + "            signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            + "            " + published("desc") + "\n"
            + "            time.sleep(30)\n"
            + "            os._exit(0)\n"
            + "        while not Path('desc').exists():\n"
            + "            time.sleep(0.01)\n"
            + "        " + published("worker") + "\n"
            + "        time.sleep(30)\n"
        )
        proc, _lock = self.start(source)
        self.wait_file("desc", proc)
        desc, desc_ticks = self.note_worker("desc")
        self.assertEqual(os.getpgid(desc), os.getpgid(proc.pid))
        os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
        out, _err = proc.communicate(timeout=10)
        self.assertEqual(proc.returncode, -signal.SIGTERM, out)
        self.assertTrue(alive(desc, desc_ticks), "the ignoring grandchild died")
        self.assertTrue(self.lock_held(), "the grandchild does not hold the lock")

    def test_term_does_not_start_another_module(self) -> None:
        start = self.home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_a.py").write_text(
            PRE + "class T(unittest.TestCase):\n    def test_inflight(self):\n        " + published("worker") + "\n        time.sleep(30)\n",
            encoding="utf-8",
        )
        (start / "test_b.py").write_text(
            PRE + "class T(unittest.TestCase):\n    def test_other(self):\n        Path('more').write_text('1')\n",
            encoding="utf-8",
        )
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env["HOH_BUNDLE_JOBS"] = "1"
        env["TMPDIR"] = str(self.home)
        _drop_ci(env)
        proc = subprocess.Popen(
            [sys.executable, str(RUNNER)], cwd=self.home, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, start_new_session=True, env=env,
        )
        ticks = ticks_of(proc.pid)
        self.assertIsNotNone(ticks)
        assert ticks is not None
        self.procs.append((proc.pid, ticks))
        self.wait_file("worker", proc)
        self.note_worker()
        os.kill(proc.pid, signal.SIGTERM)
        proc.communicate(timeout=10)
        self.assertFalse((self.home / "more").exists())
        self.assertEqual(proc.returncode, -signal.SIGTERM)

    def test_hup_is_forwarded_and_the_runner_dies_of_it(self) -> None:
        source = PRE + "class T(unittest.TestCase):\n    def test_inflight(self):\n        " + published("worker") + "\n        time.sleep(30)\n"
        proc, _lock = self.start(source)
        self.wait_file("worker", proc)
        self.note_worker()
        os.kill(proc.pid, signal.SIGHUP)
        out, _err = proc.communicate(timeout=10)
        self.assertEqual(proc.returncode, -signal.SIGHUP, out)
        self.assertNotIn("\nOK\n", "\n" + out)

    def test_cancel_keeps_the_log_directory_and_shows_a_partial_line(self) -> None:
        source = (
            PRE
            + "class T(unittest.TestCase):\n"
            + "    def test_inflight(self):\n"
            + "        print('PARTIAL_LINE', flush=True)\n"
            + "        " + published("worker") + "\n"
            + "        time.sleep(30)\n"
        )
        proc, _lock = self.start(source, jobs="1")
        self.wait_file("worker", proc)
        self.note_worker()
        os.kill(proc.pid, signal.SIGTERM)
        out, _err = proc.communicate(timeout=10)
        self.assertEqual(proc.returncode, -signal.SIGTERM, out)
        self.assertIn("PARTIAL_LINE", out)
        self.assertIn("bundle_runner: logs in ", out)
        self.assertIn("cancelled", out)
        named = out.split("bundle_runner: logs in ", 1)[1].splitlines()[0].strip()
        self.assertTrue(Path(named).is_dir(), named)
        self.assertTrue(named.startswith(str(self.home) + os.sep), named)
        self.addCleanup(lambda: __import__("shutil").rmtree(named, ignore_errors=True))

    def test_a_normal_end_removes_the_log_directory(self) -> None:
        start = self.home / "tests" / "bundle"
        start.mkdir(parents=True)
        (start / "test_a.py").write_text(case("pass"), encoding="utf-8")
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env["TMPDIR"] = str(self.home)
        _drop_ci(env)
        got = subprocess.run([sys.executable, str(RUNNER)], cwd=self.home, env=env, text=True, capture_output=True, timeout=30)
        self.assertEqual(got.returncode, 0, got.stderr)
        self.assertIn("bundle_runner: logs in ", got.stderr)
        named = got.stderr.split("bundle_runner: logs in ", 1)[1].splitlines()[0].strip()
        self.assertFalse(Path(named).exists(), named)
        self.assertTrue(named.startswith(str(self.home) + os.sep), named)

    def test_r303_a_bare_pid_is_not_adopted_when_the_number_is_reused(self) -> None:
        # Codex R-303: a worker file that holds only a pid must not become a kill of whoever has it now.
        fake = int(Path("/proc/sys/kernel/pid_max").read_text()) + 11
        self.procs = []
        (self.home / "worker").write_text(str(fake))
        from unittest.mock import patch

        with patch.object(sys.modules[__name__], "ticks_of", return_value="303"), patch.object(os, "kill") as send:
            self.tearDown()
            send.assert_not_called()
        self.procs.clear()

    def test_r204_teardown_signals_only_the_identity_it_registered(self) -> None:
        # A fake pid above pid_max cannot be a live process. The patched kill must not be asked either.
        fake = int(Path("/proc/sys/kernel/pid_max").read_text()) + 7
        self.procs = [(fake, "100")]
        (self.home / "worker").write_text(str(fake))
        from unittest.mock import patch

        with patch.object(sys.modules[__name__], "ticks_of", return_value="202"), patch.object(os, "kill") as send:
            self.tearDown()
            self.assertEqual(self.procs, [(fake, "100")])
            send.assert_not_called()
        self.procs.clear()


if __name__ == "__main__":
    unittest.main(verbosity=2)
