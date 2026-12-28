"""Tests for the per-module bundle runner. Small made-up suites in a temp directory."""
from __future__ import annotations

import ast
import io
import os
import re
import signal
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from contextlib import redirect_stderr
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RUNNER = ROOT / "tools" / "bundle_runner.py"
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
_NOTICE_PREFIX = "bundle_runner: this is a local quick self-test"


def _drop_ci(env: dict[str, str]) -> dict[str, str]:
    for key in _NOT_A_RUN:
        env.pop(key, None)
    return env


def _result_line(text: str) -> str:
    """The unittest result line. The local-self-test notice stands after it."""
    lines = text.splitlines()
    if (
        len(lines) < 2
        or not lines[0].startswith(_NOTICE_PREFIX)
        or not lines[-1].startswith(_NOTICE_PREFIX)
    ):
        raise AssertionError("missing local-self-test bookends:\n" + text)
    return lines[-2]


def ticks_of(pid: int) -> str | None:
    # Bytes, not text: comm in /proc/<pid>/stat is not a character string (FLAKE-52).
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


def load_runner():
    import importlib.util

    spec = importlib.util.spec_from_file_location("bundle_runner_under_test", RUNNER)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _term_or_hup(node: ast.AST) -> bool:
    if not isinstance(node, ast.Call) or not node.args:
        return False
    func = node.func
    fname = func.id if isinstance(func, ast.Name) else func.attr if isinstance(func, ast.Attribute) else ""
    if fname != "signal":
        return False
    return "SIGTERM" in ast.dump(node.args[0]) or "SIGHUP" in ast.dump(node.args[0])


def top_level_term_handler(source: str) -> bool:
    """A TERM or HUP handler installed while the module is imported, outside any function.

    A handler inside a test body is left: tests/bundle/test_snapshot.py installs SIGHUP and the
    shielded set inside one test in order to observe them, and a syntax walk cannot tell that
    subject from a handler of the suite.
    """
    tree = ast.parse(source)

    class Visit(ast.NodeVisitor):
        def __init__(self) -> None:
            self.hit = False

        def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
            return

        def visit_AsyncFunctionDef(self, node: ast.AsyncFunctionDef) -> None:
            return

        def visit_Lambda(self, node: ast.Lambda) -> None:
            return

        def visit_Call(self, node: ast.Call) -> None:
            if _term_or_hup(node):
                self.hit = True
            self.generic_visit(node)

    found = Visit()
    found.visit(tree)
    return found.hit


class Runner(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="hoh-bundle-runner-test-")
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)

    def write(self, name: str, body: str) -> None:
        (self.dir / name).write_text(textwrap.dedent(body).lstrip("\n"), encoding="utf-8")

    def stop(self, proc: subprocess.Popen[str]) -> None:
        if proc.poll() is not None:
            return
        ticks = ticks_of(proc.pid)
        if ticks is None:
            return
        os.kill(proc.pid, signal.SIGTERM)
        try:
            proc.wait(timeout=8)
        except subprocess.TimeoutExpired:
            if ticks_of(proc.pid) == ticks:
                os.kill(proc.pid, signal.SIGKILL)
                proc.wait(timeout=5)

    def run_runner(self, jobs: str | None = None, extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        if jobs is None:
            env.pop("HOH_BUNDLE_JOBS", None)
        else:
            env["HOH_BUNDLE_JOBS"] = jobs
        if extra_env:
            env.update(extra_env)
        # R-211: the runner's log directory stays inside this test's temp.
        env["TMPDIR"] = str(self.dir)
        _drop_ci(env)
        return subprocess.run(
            [sys.executable, str(RUNNER), "--start", str(self.dir)],
            cwd=self.dir,
            text=True,
            capture_output=True,
            env=env,
            timeout=60,
        )

    def test_a_failure_beside_another_module_is_reported_and_output_is_unmixed(self) -> None:
        self.write(
            "test_a.py",
            """
            import time, unittest
            class A(unittest.TestCase):
                def test_fail(self):
                    print("BEGIN_A", flush=True)
                    open("a.stamp","w").write(str(time.time()))
                    time.sleep(1.2)
                    print("END_A", flush=True)
                    self.fail("boom-fail")
            """,
        )
        self.write(
            "test_b.py",
            """
            import time, unittest
            class B(unittest.TestCase):
                def test_ok(self):
                    print("BEGIN_B", flush=True)
                    open("b.stamp","w").write(str(time.time()))
                    time.sleep(1.2)
                    print("END_B", flush=True)
            """,
        )
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env["HOH_BUNDLE_JOBS"] = "4"
        env["TMPDIR"] = str(self.dir)
        _drop_ci(env)
        err_path = self.dir / "runner.err"
        err_handle = err_path.open("w", encoding="utf-8")
        proc = subprocess.Popen(
            [sys.executable, str(RUNNER), "--start", str(self.dir)],
            cwd=self.dir,
            text=True,
            stdout=subprocess.DEVNULL,
            stderr=err_handle,
            env=env,
        )
        self.addCleanup(self.stop, proc)
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline and not (
            (self.dir / "a.stamp").exists() and (self.dir / "b.stamp").exists()
        ):
            self.assertIsNone(proc.poll(), "runner exited before both modules started")
            time.sleep(0.05)
        self.assertTrue((self.dir / "a.stamp").exists() and (self.dir / "b.stamp").exists())
        time.sleep(0.2)
        # Both modules have printed their BEGIN line and are still sleeping.
        # The runner keeps each module's output until that process ends.
        err_handle.flush()
        mid = err_path.read_text(encoding="utf-8")
        self.assertNotIn("BEGIN_A", mid)
        self.assertNotIn("BEGIN_B", mid)
        proc.wait(timeout=30)
        err_handle.close()
        text = err_path.read_text(encoding="utf-8")
        self.assertEqual(proc.returncode, 1, text)
        self.assertIn("boom-fail", text)
        self.assertLess(text.find("BEGIN_A"), text.find("END_A"))
        self.assertLess(text.find("BEGIN_B"), text.find("END_B"))
        a_blob = text[text.find("BEGIN_A") : text.find("END_A")]
        b_blob = text[text.find("BEGIN_B") : text.find("END_B")]
        self.assertNotIn("BEGIN_B", a_blob)
        self.assertNotIn("END_B", a_blob)
        self.assertNotIn("BEGIN_A", b_blob)
        self.assertIn("FAILED (failures=1)", _result_line(text))
        a_start = float((self.dir / "a.stamp").read_text())
        b_start = float((self.dir / "b.stamp").read_text())
        self.assertLess(abs(a_start - b_start), 1.0)

    def test_os_exit_0_with_no_summary_fails_the_run(self) -> None:
        self.write(
            "test_exit.py",
            """
            import os, unittest
            class E(unittest.TestCase):
                def test_exits(self):
                    os._exit(0)
            """,
        )
        self.write(
            "test_ok.py",
            """
            import unittest
            class K(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        got = self.run_runner("4")
        self.assertEqual(got.returncode, 1, got.stderr)
        self.assertIn("printed no summary", got.stderr)
        self.assertIn("test_ok", got.stderr)
        self.assertNotEqual(_result_line(got.stderr), "OK")
        self.assertTrue(_result_line(got.stderr).startswith("FAILED"))

    def test_a_module_killed_by_a_signal_fails_the_run(self) -> None:
        self.write(
            "test_die.py",
            """
            import os, signal, time, unittest
            class D(unittest.TestCase):
                def test_dies(self):
                    time.sleep(0.3)
                    os.kill(os.getpid(), signal.SIGKILL)
            """,
        )
        self.write(
            "test_ok.py",
            """
            import time, unittest
            class K(unittest.TestCase):
                def test_ok(self):
                    time.sleep(0.3)
            """,
        )
        got = self.run_runner("4")
        self.assertEqual(got.returncode, -signal.SIGKILL, got.stderr)
        self.assertIn("ended by signal 9", got.stderr)
        self.assertIn("test_ok.K.test_ok", got.stderr)
        self.assertTrue(_result_line(got.stderr).startswith("FAILED"))

    def test_a_signal_to_the_runner_ends_the_direct_child_only(self) -> None:
        stamp = self.dir / "pids"
        self.write(
            "test_sleep.py",
            f"""
            import os, time, unittest
            class S(unittest.TestCase):
                def test_sleeps(self):
                    pid = os.fork()
                    if pid == 0:
                        part = {str(stamp)!r} + ".part"
                        with open(part, "w") as fh:
                            fh.write(f"{{os.getppid()}} {{os.getpid()}}\\n")
                        os.replace(part, {str(stamp)!r})
                        time.sleep(60)
                        os._exit(0)
                    time.sleep(60)
            """,
        )
        proc = subprocess.Popen(
            [sys.executable, str(RUNNER), "--start", str(self.dir)],
            cwd=self.dir,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=_drop_ci({**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "HOH_BUNDLE_JOBS": "2", "TMPDIR": str(self.dir)}),
            start_new_session=True,
        )
        self.addCleanup(self.stop, proc)
        runner_ticks = ticks_of(proc.pid)
        self.assertIsNotNone(runner_ticks)
        deadline = time.monotonic() + 15
        parent = child = None
        while parent is None:
            self.assertLess(time.monotonic(), deadline, "worker never forked")
            self.assertIsNone(proc.poll(), "runner ended before the grandchild published both pids")
            parts = stamp.read_text().split() if stamp.is_file() else []
            if len(parts) == 2:
                parent, child = int(parts[0]), int(parts[1])
                break
            time.sleep(0.05)
        assert parent is not None and child is not None
        parent_ticks, child_ticks = ticks_of(parent), ticks_of(child)
        self.assertIsNotNone(parent_ticks)
        self.assertIsNotNone(child_ticks)
        assert runner_ticks is not None and parent_ticks is not None and child_ticks is not None

        def reap_grandchild() -> None:
            if ticks_of(child) != child_ticks:
                return
            try:
                os.kill(child, signal.SIGKILL)
            except ProcessLookupError:
                pass

        self.addCleanup(reap_grandchild)
        os.kill(proc.pid, signal.SIGTERM)
        try:
            proc.communicate(timeout=15)
        except subprocess.TimeoutExpired:
            if ticks_of(proc.pid) == runner_ticks:
                os.kill(proc.pid, signal.SIGKILL)
            raise
        self.assertEqual(proc.returncode, -signal.SIGTERM)
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline and alive(parent, parent_ticks):
            time.sleep(0.05)
        self.assertFalse(alive(parent, parent_ticks), "direct child still alive")
        self.assertTrue(alive(child, child_ticks), "grandchild should stay in its own session life")

    def test_an_import_error_fails_that_module_and_others_still_run(self) -> None:
        self.write("test_bad.py", "raise RuntimeError('import-boom')\n")
        self.write(
            "test_ok.py",
            """
            import unittest
            class K(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        got = self.run_runner("4")
        self.assertEqual(got.returncode, 1, got.stderr)
        self.assertIn("Failed to import test module", got.stderr)
        self.assertIn("import-boom", got.stderr)
        self.assertIn("test_ok.K.test_ok", got.stderr)
        self.assertIn("Ran 2 tests in", got.stderr.splitlines()[-3] if False else got.stderr)
        self.assertTrue(any(line.startswith("Ran 2 tests in") for line in got.stderr.splitlines()))
        self.assertTrue(_result_line(got.stderr).startswith("FAILED"))

    def test_a_module_is_loaded_once_per_process(self) -> None:
        # Replaces test_a_module_is_loaded_once: list and the shard are two processes, each loads the module once.
        count = self.dir / "loads"
        self.write(
            "test_shrink.py",
            f"""
            import os
            from pathlib import Path
            p = Path({str(count)!r})
            with p.open("a") as fh:
                fh.write(str(os.getpid()) + "\\n")
            import unittest
            class T(unittest.TestCase):
                def test_a(self):
                    pass
                def test_b(self):
                    pass
            """,
        )
        got = self.run_runner("2")
        self.assertEqual(got.returncode, 0, got.stderr)
        pids = [line for line in count.read_text().splitlines() if line]
        self.assertEqual(len(pids), 2, pids)
        self.assertEqual(len(set(pids)), 2, pids)
        self.assertTrue(any(line.startswith("Ran 2 tests in") for line in got.stderr.splitlines()))

    def test_jobs_1_runs_one_after_another(self) -> None:
        for name in ("test_one.py", "test_two.py"):
            self.write(
                name,
                f"""
                import time, unittest
                class T(unittest.TestCase):
                    def test_sleep(self):
                        open({str(self.dir / (name + ".span"))!r}, "w").write(f"{{time.time()}} ")
                        time.sleep(0.4)
                        open({str(self.dir / (name + ".span"))!r}, "a").write(str(time.time()))
                """,
            )
        began = time.monotonic()
        got = self.run_runner("1")
        elapsed = time.monotonic() - began
        self.assertEqual(got.returncode, 0, got.stderr)
        spans = []
        for name in ("test_one.py", "test_two.py"):
            a, b = (self.dir / (name + ".span")).read_text().split()
            spans.append((float(a), float(b)))
        spans.sort()
        self.assertLessEqual(spans[0][1], spans[1][0])
        self.assertGreaterEqual(elapsed, 0.7)

    def test_default_jobs_are_min_of_4_and_processors(self) -> None:
        expect = max(1, min(4, os.cpu_count() or 1))
        n = expect + 2
        for i in range(n):
            self.write(
                f"test_m{i}.py",
                f"""
                import time, unittest
                class T(unittest.TestCase):
                    def test_sleep(self):
                        p = {str(self.dir / f"m{i}.span")!r}
                        open(p, "w").write(f"{{time.time()}} ")
                        time.sleep(1.5)
                        open(p, "a").write(str(time.time()))
                """,
            )
        got = self.run_runner(None)
        self.assertEqual(got.returncode, 0, got.stderr)
        spans = []
        for i in range(n):
            a, b = (self.dir / f"m{i}.span").read_text().split()
            spans.append((float(a), float(b)))
        events = [(a, 1) for a, _b in spans] + [(b, -1) for _a, b in spans]
        events.sort()
        cur = peak = 0
        for _t, delta in events:
            cur += delta
            peak = max(peak, cur)
        self.assertEqual(peak, expect, spans)

    def test_invalid_job_count_exits_2_without_the_value(self) -> None:
        self.write(
            "test_ok.py",
            """
            import unittest
            class K(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        for bad in ("0", "no", "-3"):
            with self.subTest(bad=bad):
                got = self.run_runner(bad)
                self.assertEqual(
                    got.stderr,
                    "bundle_runner: HOH_BUNDLE_JOBS is not a positive integer\n",
                )
                self.assertEqual(got.returncode, 2)

    def test_exclusive_pair_does_not_overlap_and_a_third_may(self) -> None:
        def body(name: str, mark: str = "") -> str:
            return f"""
            {mark}
            import time, unittest
            class T(unittest.TestCase):
                def test_sleep(self):
                    open({str(self.dir / (name + ".span"))!r}, "w").write(f"{{time.time()}} ")
                    time.sleep(1.2)
                    open({str(self.dir / (name + ".span"))!r}, "a").write(str(time.time()))
            """

        # The source rule, not the filename, puts these two in the exclusive group.
        # Split so this file's own source does not contain the scratch token.
        scratch = "m4" + "tmp"
        # A string the syntax tree can see. A comment is not a name.
        mark = "TOKEN = '" + scratch + "'"
        self.write("test_m4measure.py", body("test_m4measure.py", mark))
        self.write("test_measure_isolation.py", body("test_measure_isolation.py", mark))
        self.write("test_other.py", body("test_other.py"))
        got = self.run_runner("4")
        self.assertEqual(got.returncode, 0, got.stderr)

        def span(name: str) -> tuple[float, float]:
            a, b = (self.dir / (name + ".span")).read_text().split()
            return float(a), float(b)

        left, right = span("test_m4measure.py"), span("test_measure_isolation.py")
        other = span("test_other.py")
        self.assertTrue(left[1] <= right[0] or right[1] <= left[0])
        overlaps = (other[0] < left[1] and left[0] < other[1]) or (
            other[0] < right[1] and right[0] < other[1]
        )
        self.assertTrue(overlaps, (left, right, other))

    def test_summary_words_match_unittest(self) -> None:
        self.write(
            "test_skip.py",
            """
            import unittest
            class S(unittest.TestCase):
                @unittest.skip("why")
                def test_s(self):
                    pass
                @unittest.expectedFailure
                def test_e(self):
                    self.fail("expected")
            """,
        )
        self.write(
            "test_odd.py",
            """
            import unittest
            class U(unittest.TestCase):
                @unittest.expectedFailure
                def test_u(self):
                    pass
            """,
        )
        got = self.run_runner("4")
        self.assertEqual(got.returncode, 1, got.stderr)
        last = _result_line(got.stderr)
        self.assertEqual(
            last,
            "FAILED (skipped=1, expected failures=1, unexpected successes=1)",
        )
        ran = [line for line in got.stderr.splitlines() if line.startswith("Ran ")]
        self.assertTrue(ran[-1].startswith("Ran 3 tests in "))

    def test_the_module_sees_the_real_unittest_command(self) -> None:
        seen = self.dir / "seen"
        self.write(
            "test_seen.py",
            f"""
            import sys, unittest
            open({str(seen)!r}, "w").write(repr(sys.argv) + "\\n" + repr(sys.path[0]) + "\\n" + repr("" in sys.path))
            class T(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env.pop("HOH_BUNDLE_JOBS", None)
        real = subprocess.run(
            [sys.executable, "-m", "unittest", "discover", "-s", str(self.dir), "-p", "test_seen.py", "-v"],
            cwd=self.dir,
            text=True,
            capture_output=True,
            env=env,
            timeout=30,
        )
        self.assertEqual(real.returncode, 0, real.stderr)
        real_text = seen.read_text(encoding="utf-8")
        seen.unlink()
        self.assertIn("test_seen.py", real_text)
        self.assertNotIn("test_*.py", real_text)
        self.assertNotIn("__main__.py", real_text)
        self.assertEqual(real_text.splitlines()[2], "False")
        got = self.run_runner("1")
        self.assertEqual(got.returncode, 0, got.stderr)
        self.assertEqual(seen.read_text(encoding="utf-8"), real_text)

    def test_hoh_bundle_jobs_is_not_visible_to_the_module(self) -> None:
        names = self.dir / "names"
        self.write(
            "test_env.py",
            f"""
            import os, unittest
            open({str(names)!r}, "w").write("\\n".join(sorted(k for k in os.environ if k.startswith("HOH_"))))
            class T(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        got = self.run_runner("3", {"HOH_KEEP_SENTINEL": "1"})
        self.assertEqual(got.returncode, 0, got.stderr)
        got_names = set(names.read_text().splitlines())
        self.assertNotIn("HOH_BUNDLE_JOBS", got_names)
        self.assertIn("HOH_KEEP_SENTINEL", got_names)

    def test_empty_suite_exits_5(self) -> None:
        got = self.run_runner("1")
        self.assertEqual(got.returncode, 5, got.stderr)
        self.assertEqual(_result_line(got.stderr), "NO TESTS RAN")
        self.assertTrue(any(line == "Ran 0 tests in 0.000s" for line in got.stderr.splitlines()))

    def test_skipped_counts_aggregate(self) -> None:
        self.write(
            "test_s.py",
            """
            import unittest
            class S(unittest.TestCase):
                @unittest.skip("why")
                def test_s(self):
                    pass
            """,
        )
        got = self.run_runner("1")
        self.assertEqual(got.returncode, 0, got.stderr)
        self.assertEqual(_result_line(got.stderr), "OK (skipped=1)")

    def test_the_exclusive_group_is_the_source_rule(self) -> None:
        mod = load_runner()
        start = ROOT / "tests" / "bundle"
        got = mod.group_of(start)
        for stem in (
            "test_m4measure",
            "test_measure_isolation",
            "test_m4measure_scale",
            "test_m4measure_tui",
            "test_m4measure_t05",
            "test_m4measure_bound",
        ):
            self.assertIn(stem, got)
        # The identifier is not an import of test_m4measure. The module is in the group
        # because it imports a member, which a word-boundary regex does not see.
        self.assertIsNone(re.search(r"(?:import|from)\s+test_m4measure\b", "import test_m4measure_bound\n"))

    def test_r250_a_lost_status_is_kept(self) -> None:
        # The child is reaped here, before the runner looks. ECHILD must stay a record.
        mod = load_runner()
        pid = os.fork()
        if pid == 0:
            os._exit(0)
        os.waitpid(pid, 0)
        log = self.dir / "lost.log"
        log.write_text("", encoding="utf-8")
        item = mod.Mod("test_lost", pid, log, time.monotonic())
        running = {"test_lost": item}
        done: list = []
        err = io.StringIO()
        with redirect_stderr(err):
            mod.reap(running, done, block=False, cancelled=False)
        text = err.getvalue()
        self.assertEqual(running, {}, text)
        self.assertEqual(len(done), 1, text)
        self.assertIsNone(done[0].rc, text)
        self.assertIn("status lost", text)

    def test_r250_one_record_for_two_planned_modules_fails(self) -> None:
        mod = load_runner()
        item = mod.Mod("test_a", 1, self.dir / "a.log", 0.0)
        item.rc = 0
        item.ran = 1
        item.infos = {}
        planned = {"test_a.py": "a" * 64, "test_b.py": "b" * 64}
        code, reasons = mod.judge(planned, dict(planned), [item])
        self.assertNotEqual(code, 0)
        self.assertTrue(any("count" in reason for reason in reasons), reasons)

    def test_r202_a_changed_digest_fails_the_run(self) -> None:
        mod = load_runner()
        item = mod.Mod("test_a", 1, self.dir / "a.log", 0.0)
        item.rc = 0
        item.ran = 1
        item.infos = {}
        code, reasons = mod.judge({"test_a.py": "a" * 64}, {"test_a.py": "b" * 64}, [item])
        self.assertNotEqual(code, 0)
        self.assertTrue(any("the set changed" in reason for reason in reasons), reasons)

    def test_r200_an_ignored_sigchld_does_not_hide_a_failure(self) -> None:
        stamp = self.dir / "reached"
        self.write(
            "test_red.py",
            f"""
            import unittest
            from pathlib import Path
            class T(unittest.TestCase):
                def test_x(self):
                    Path({str(stamp)!r}).write_text("failure reached")
                    self.fail("RED")
            """,
        )

        def ignore() -> None:
            signal.signal(signal.SIGCHLD, signal.SIG_IGN)

        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env["HOH_BUNDLE_JOBS"] = "1"
        env["TMPDIR"] = str(self.dir)
        _drop_ci(env)
        got = subprocess.run(
            [sys.executable, str(RUNNER), "--start", str(self.dir)],
            cwd=self.dir,
            text=True,
            capture_output=True,
            env=env,
            timeout=30,
            preexec_fn=ignore,
        )
        self.assertTrue(stamp.is_file(), got.stderr)
        self.assertNotEqual(got.returncode, 0, got.stderr)
        self.assertIn("RED", got.stderr)

    def test_r201_a_directory_symlink_is_refused_and_not_followed(self) -> None:
        stamp = self.dir / "reached"
        self.write(
            "test_ok.py",
            """
            import unittest
            class K(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        target = self.dir / "target"
        target.mkdir()
        (target / "__init__.py").write_text("", encoding="utf-8")
        (target / "test_red.py").write_text(
            "import unittest\nfrom pathlib import Path\n"
            f"class T(unittest.TestCase):\n    def test_x(self):\n        Path({str(stamp)!r}).write_text('1')\n        self.fail('RED')\n",
            encoding="utf-8",
        )
        (self.dir / "pkg").symlink_to(target, target_is_directory=True)
        env = os.environ.copy()
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        old = subprocess.run(
            [sys.executable, "-m", "unittest", "discover", "-s", str(self.dir), "-v"],
            cwd=self.dir, env=env, text=True, capture_output=True, timeout=30,
        )
        self.assertNotEqual(old.returncode, 0, old.stderr)
        self.assertTrue(stamp.is_file(), old.stderr)
        stamp.unlink()
        got = self.run_runner("1")
        self.assertNotEqual(got.returncode, 0, got.stderr)
        self.assertIn("pkg", got.stderr)
        self.assertFalse(stamp.exists(), got.stderr)

    def test_r201_a_linked_module_is_refused_not_left_out(self) -> None:
        # The one command runs a module that is a link to a file; leaving it out without a word would be a false green.
        self.write("test_ok.py", "import unittest\nclass K(unittest.TestCase):\n    def test_ok(self):\n        pass\n")
        (self.dir / "red.txt").write_text(
            "import unittest\nclass T(unittest.TestCase):\n    def test_x(self):\n        self.fail('RED')\n", encoding="utf-8"
        )
        (self.dir / "note.txt").symlink_to(self.dir / "red.txt")
        got = self.run_runner("1")
        self.assertEqual(got.returncode, 0, got.stderr)
        (self.dir / "test_linked.py").symlink_to(self.dir / "red.txt")
        got = self.run_runner("1")
        self.assertNotEqual(got.returncode, 0, got.stderr)
        self.assertIn("test_linked.py", got.stderr)

    def test_r202_replacing_a_module_before_it_runs_is_a_failure(self) -> None:
        stamp = self.dir / "reached"
        self.write(
            "test_z.py",
            f"""
            import unittest
            from pathlib import Path
            class T(unittest.TestCase):
                def test_x(self):
                    Path({str(stamp)!r}).write_text("1")
                    self.fail("RED")
            """,
        )
        good = "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self):\n        pass\n"
        self.write(
            "test_a.py",
            f"""
            import unittest
            from pathlib import Path
            class T(unittest.TestCase):
                def test_swap(self):
                    Path("test_z.py").write_text({good!r})
            """,
        )
        got = self.run_runner("1")
        self.assertNotEqual(got.returncode, 0, got.stderr)
        self.assertIn("the set changed", got.stderr)
        self.assertFalse(stamp.exists(), got.stderr)
        self.assertNotIn("RED", got.stderr)

    def test_r202_adding_a_module_during_the_run_is_a_failure(self) -> None:
        added = "import unittest\nclass T(unittest.TestCase):\n    def test_z(self):\n        self.fail('ADDED')\n"
        self.write(
            "test_a.py",
            f"""
            import unittest
            from pathlib import Path
            class T(unittest.TestCase):
                def test_add(self):
                    Path("test_z.py").write_text({added!r})
            """,
        )
        got = self.run_runner("1")
        self.assertNotEqual(got.returncode, 0, got.stderr)
        self.assertIn("the set changed", got.stderr)
        self.assertNotIn("ADDED", got.stderr)

    def test_r202_removing_a_module_after_it_ran_is_a_failure(self) -> None:
        self.write(
            "test_a.py",
            """
            import unittest
            class T(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        self.write(
            "test_b.py",
            """
            import unittest
            from pathlib import Path
            class T(unittest.TestCase):
                def test_drop(self):
                    Path("test_a.py").unlink()
            """,
        )
        got = self.run_runner("1")
        self.assertNotEqual(got.returncode, 0, got.stderr)
        self.assertIn("the set changed", got.stderr)

    def test_r206_a_pending_signal_starts_nothing(self) -> None:
        self.write(
            "test_a.py",
            """
            import unittest
            class T(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        log_dir = self.dir / "logs"
        log_dir.mkdir()
        mod = load_runner()
        running: dict = {}
        held = signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})
        previous = signal.getsignal(signal.SIGTERM)
        try:
            mod._SIGNAL = None
            os.kill(os.getpid(), signal.SIGTERM)
            self.assertIsNone(mod._SIGNAL)
            self.assertIn(signal.SIGTERM, signal.sigpending())
            mod.spawn_into(running, "test_a", str(self.dir), log_dir)
            self.assertEqual(list(running), [])
        finally:
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
            signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGTERM})
            signal.signal(signal.SIGTERM, previous)
            signal.pthread_sigmask(signal.SIG_SETMASK, held)
            for item in list(running.values()):
                try:
                    os.waitpid(item.pid, 0)
                except ChildProcessError:
                    pass
            mod._SIGNAL = None

    def test_r304_a_pending_signal_is_noted_as_that_signal(self) -> None:
        # Codex R-304: a blocked pending signal must be remembered, or the loop never cancels.
        self.write(
            "test_a.py",
            """
            import unittest
            class T(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        log_dir = self.dir / "logs"
        log_dir.mkdir()
        mod = load_runner()
        running: dict = {}
        held = signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGINT})
        previous = signal.getsignal(signal.SIGINT)
        try:
            mod._SIGNAL = None
            os.kill(os.getpid(), signal.SIGINT)
            self.assertIsNone(mod._SIGNAL)
            self.assertIn(signal.SIGINT, signal.sigpending())
            started = mod.spawn_into(running, "test_a", str(self.dir), log_dir)
            self.assertFalse(started)
            self.assertEqual(list(running), [])
            self.assertEqual(mod._SIGNAL, signal.SIGINT)
        finally:
            signal.signal(signal.SIGINT, signal.SIG_IGN)
            signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGINT})
            signal.signal(signal.SIGINT, previous)
            signal.pthread_sigmask(signal.SIG_SETMASK, held)
            for item in list(running.values()):
                try:
                    os.waitpid(item.pid, 0)
                except ChildProcessError:
                    pass
            mod._SIGNAL = None

    def test_r307_an_oserror_on_an_entry_is_one_line(self) -> None:
        self.write(
            "test_ok.py",
            """
            import unittest
            class K(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        (self.dir / "test_loop.py").symlink_to("test_loop.py")
        got = self.run_runner("1")
        self.assertEqual(got.returncode, 1, got.stderr)
        self.assertNotIn("Traceback", got.stderr)
        named = [line for line in got.stderr.splitlines() if "test_loop.py" in line]
        self.assertEqual(named, [named[0]] if named else [], got.stderr)
        self.assertEqual(len(named), 1, got.stderr)

    def test_r353_a_helper_puts_its_importer_in_the_exclusive_group(self) -> None:
        # Amendment 1 R-353: helpers.py is a link in the chain, so the importer does not run beside the group.
        def body(name: str) -> str:
            return f"""
            import time, unittest
            class T(unittest.TestCase):
                def test_sleep(self):
                    open({str(self.dir / (name + ".span"))!r}, "w").write(f"{{time.time()}} ")
                    time.sleep(0.8)
                    open({str(self.dir / (name + ".span"))!r}, "a").write(str(time.time()))
            """

        scratch = "m4" + "tmp"
        # dedent before joining: write() dedents the whole string, and a column-0 prefix would keep the body's indent.
        core = textwrap.dedent(body("test_core.py")).lstrip("\n")
        side = textwrap.dedent(body("test_side.py")).lstrip("\n")
        self.write("test_core.py", f"TOKEN = {scratch!r}\n" + core)
        self.write("helpers.py", "import test_core\n")
        self.write("test_side.py", "import helpers\n" + side)
        got = self.run_runner("4")
        self.assertEqual(got.returncode, 0, got.stderr)

        def span(name: str) -> tuple[float, float]:
            a, b = (self.dir / (name + ".span")).read_text().split()
            return float(a), float(b)

        left, right = span("test_core.py"), span("test_side.py")
        self.assertTrue(left[1] <= right[0] or right[1] <= left[0], (left, right))

    def test_r251_status_0_and_ran_0_is_a_failure(self) -> None:
        self.write(
            "test_zero.py",
            """
            import os, sys
            sys.stderr.write("Ran 0 tests in 0.000s\\n\\nOK\\n")
            os._exit(0)
            """,
        )
        got = self.run_runner("1")
        self.assertEqual(got.returncode, 5, got.stderr)
        self.assertIn("bundle_runner: test_zero ran 0 tests", got.stderr)

    def test_r251_a_skip_is_kept_and_an_earlier_count_is_not(self) -> None:
        # Replaces test_r251_ran_0_with_skipped_or_an_earlier_count_is_kept. A skip stays 0. An earlier
        # printed count does not excuse an empty record (R-302).
        mod = load_runner()
        planned = {"test_s.py": "a" * 64}

        def item(skipped: int) -> object:
            made = mod.Mod("test_s", 1, self.dir / "s.log", 0.0)
            made.rc = 0
            made.ids = ["test_s.S.test_s"]
            made.end = {
                "pid": 1, "testsRun": 0, "failures": 0, "errors": 0, "skipped": skipped,
                "expectedFailures": 0, "unexpectedSuccesses": 0, "wasSuccessful": True,
            }
            return made

        kept, kept_why = mod.judge(planned, dict(planned), [item(1)], ["test_s.S.test_s"])
        self.assertEqual(kept, 0, kept_why)
        earlier, earlier_why = mod.judge(planned, dict(planned), [item(0)], ["test_s.S.test_s"])
        self.assertNotEqual(earlier, 0, earlier_why)

    def test_r208_sigpipe_kills_with_the_signal_status(self) -> None:
        self.write(
            "test_f.py",
            """
            import signal, unittest
            class T(unittest.TestCase):
                def test_it(self):
                    signal.signal(signal.SIGPIPE, signal.SIG_DFL)
                    signal.raise_signal(signal.SIGPIPE)
            """,
        )
        got = self.run_runner("1")
        self.assertEqual(got.returncode, -signal.SIGPIPE, got.stderr)

    def test_r209_a_huge_count_is_not_a_summary(self) -> None:
        self.write(
            "test_f.py",
            """
            import atexit, sys, unittest
            class T(unittest.TestCase):
                def test_ok(self):
                    atexit.register(lambda: sys.stderr.write("Ran " + "9" * 5000 + " tests in 0.001s\\n"))
            """,
        )
        got = self.run_runner("1")
        self.assertEqual(got.returncode, 0, got.stderr)
        self.assertNotIn("Traceback", got.stderr)

    def test_r210_a_job_count_past_three_digits_exits_2(self) -> None:
        self.write(
            "test_ok.py",
            """
            import unittest
            class K(unittest.TestCase):
                def test_ok(self):
                    pass
            """,
        )
        message = "bundle_runner: HOH_BUNDLE_JOBS is not a positive integer\n"
        for bad in ("1000", "7" * 4400):
            with self.subTest(bad=bad[:8]):
                got = self.run_runner(bad)
                self.assertEqual(got.returncode, 2)
                self.assertEqual(got.stderr, message)
        got = self.run_runner("999")
        self.assertEqual(got.returncode, 0, got.stderr)

    def test_r205_no_module_installs_term_at_import(self) -> None:
        # The static load_tests refusal that lived here is replaced by test_r301 on the real command.
        start = ROOT / "tests" / "bundle"
        for path in sorted(start.glob("test_*.py")):
            if path.is_symlink():
                continue
            text = path.read_text(encoding="utf-8", errors="replace")
            self.assertFalse(top_level_term_handler(text), path.name)

    def test_r255_the_exclusive_group_is_the_import_closure(self) -> None:
        comma = "import helpers, test_m4measure\n"
        dotted = "from tests.bundle.test_m4measure import name\n"
        self.assertIsNone(re.search(r"(?:import|from)\s+test_m4measure\b", comma))
        self.assertIsNone(re.search(r"(?:import|from)\s+test_m4measure\b", dotted))
        self.assertTrue(load_runner()._imports_of(ast.parse(comma))[1])
        self.assertTrue(load_runner()._imports_of(ast.parse(dotted))[1])

    def test_r306_duplicate_ids_are_a_list_not_a_set(self) -> None:
        mod = load_runner()
        self.assertFalse(mod.same_ids(["A", "A"], ["A"]))
        self.assertFalse(mod.same_ids(["A", "A"], ["A", "B"]))
        self.assertTrue(mod.same_ids(["B", "A"], ["A", "B"]))

    def test_r306_a_missing_end_record_fails(self) -> None:
        mod = load_runner()
        item = mod.Mod("test_a", 7, self.dir / "a.log", 0.0)
        item.rc = 0
        item.ids = ["A"]
        item.end = None
        code, reasons = mod.judge({"test_a.py": "a" * 64}, {"test_a.py": "a" * 64}, [item], ["A"])
        self.assertNotEqual(code, 0)
        self.assertTrue(any("printed no summary" in reason for reason in reasons), reasons)

    def test_r306_equal_records_with_one_status_none(self) -> None:
        mod = load_runner()
        item = mod.Mod("test_a", 7, self.dir / "a.log", 0.0)
        item.rc = None
        item.ids = ["A"]
        item.end = {"pid": 7, "testsRun": 1, "failures": 0, "errors": 0, "skipped": 0,
                    "expectedFailures": 0, "unexpectedSuccesses": 0, "wasSuccessful": True}
        code, reasons = mod.judge({"test_a.py": "a" * 64}, {"test_a.py": "a" * 64}, [item], ["A"])
        self.assertNotEqual(code, 0)
        self.assertTrue(any("status lost" in reason for reason in reasons), reasons)

    def test_r306_a_child_cannot_publish_the_parents_record(self) -> None:
        mod = load_runner()
        ns: dict = {}
        exec(mod.PROGRAM, ns)
        path = self.dir / "rec.json"
        parent = os.getpid()
        pid = os.fork()
        if pid == 0:
            try:
                ns["publish"](str(path), {"pid": parent, "ids": ["x"]}, parent)
            finally:
                os._exit(0)
        os.waitpid(pid, 0)
        self.assertFalse(path.exists())
        ns["publish"](str(path), {"pid": parent, "ids": ["x"]}, parent)
        self.assertTrue(path.is_file())

    def test_r403_judge_refuses_the_same_module_twice(self) -> None:
        # A and A where the plan was A and B. Equal id lists, whole records, status 0.
        mod = load_runner()
        planned = {"test_a.py": "a" * 64, "test_b.py": "b" * 64}

        def make(name: str, ident: str) -> object:
            made = mod.Mod(name, 7, self.dir / "a.log", 0.0)
            made.rc = 0
            made.ids = [ident]
            made.end = {
                "pid": 7, "testsRun": 1, "failures": 0, "errors": 0, "skipped": 0,
                "expectedFailures": 0, "unexpectedSuccesses": 0, "wasSuccessful": True,
            }
            return made

        code, reasons = mod.judge(planned, dict(planned), [make("test_a", "A"), make("test_a", "B")], ["A", "B"])
        self.assertNotEqual(code, 0, reasons)
        self.assertTrue(any("count differs" in reason for reason in reasons), reasons)
        self.assertFalse(any("collected ids differ" in reason or "status" in reason or "ran 0" in reason for reason in reasons), reasons)

    def test_r401_a_stopped_shard_is_a_failure(self) -> None:
        mod = load_runner()
        planned = {"test_a.py": "a" * 64}
        made = mod.Mod("test_a", 7, self.dir / "a.log", 0.0)
        made.rc = 0
        made.ids = ["A"]
        made.end = {
            "pid": 7, "testsRun": 1, "failures": 0, "errors": 0, "skipped": 0,
            "expectedFailures": 0, "unexpectedSuccesses": 0, "wasSuccessful": True, "stopped": True,
        }
        code, reasons = mod.judge(planned, dict(planned), [made], ["A"])
        self.assertNotEqual(code, 0, reasons)
        self.assertTrue(any("stopped" in reason for reason in reasons), reasons)

    def test_a_record_whose_numbers_and_word_disagree(self) -> None:
        mod = load_runner()
        planned = {"test_a.py": "a" * 64}

        def make(failures: int, word: bool) -> object:
            made = mod.Mod("test_a", 7, self.dir / "a.log", 0.0)
            made.rc = 0
            made.ids = ["A"]
            made.end = {
                "pid": 7, "testsRun": 1, "failures": failures, "errors": 0, "skipped": 0,
                "expectedFailures": 0, "unexpectedSuccesses": 0, "wasSuccessful": word,
            }
            return made

        code, reasons = mod.judge(planned, dict(planned), [make(1, True)], ["A"])
        self.assertNotEqual(code, 0, reasons)
        self.assertTrue(any("disagrees with itself" in reason for reason in reasons), reasons)
        code, reasons = mod.judge(planned, dict(planned), [make(0, False)], ["A"])
        self.assertNotEqual(code, 0, reasons)


if __name__ == "__main__":
    unittest.main(verbosity=2)
