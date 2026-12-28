#!/usr/bin/env python3
"""One unittest discovery, then one process per top-level file. Ids are a list, duplicates kept.

A local quick self-test only. It can miss failing tests and is not evidence.
The gate is bash scripts/check.sh --bundle. Known misses INTSPD3-R-500, R-501 and R-502 stay.
"""
from __future__ import annotations

import ast, ctypes, hashlib, json, os, re, signal, sys, tempfile, time, traceback
from fnmatch import fnmatch
from pathlib import Path

VALID_MODULE_NAME = re.compile(r"[_a-z]\w*\.py$", re.IGNORECASE)
PATTERN = "test*.py"
JOBS_RE = re.compile(r"[1-9][0-9]{0,2}$")
HANDLED = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
_IGN = {sig for sig in HANDLED if signal.getsignal(sig) is signal.SIG_IGN}
_TOKEN = "m4" + "tmp"
_SIGNAL: int | None = None
_LIBC = ctypes.CDLL(None, use_errno=True)
_LIBC.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
_LIBC.prctl.restype = ctypes.c_int
CHECK_VARIABLES = (
    "HOH_EVIDENCE_DIR",
    "HOH_CHECK_ID",
    "HOH_CANDIDATE_ID",
    "HOH_SPEC_SHA256",
    "HOH_CANDIDATE_FILE",
    "HOH_CHECK_RECORD_ID",
)
NOTICE = (
    "bundle_runner: this is a local quick self-test; it can miss failing tests; "
    "it is no evidence; the gate is `bash scripts/check.sh --bundle`\n"
)
REFUSAL = (
    "bundle_runner: refused in CI, a check or a delegated session; it is no evidence; "
    "the gate is `bash scripts/check.sh --bundle`\n"
)
_CLOSED = False


def _blocked() -> bool:
    # Non-empty, same rule as CI: an empty value is not a check. An agent that a check starts has none of the check's
    # variables (tools/agent_task.py takes them away), only the mark of a delegated session.
    if os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS") or os.environ.get("HOH_DELEGATED_TASK"):
        return True
    return any(os.environ.get(name) for name in CHECK_VARIABLES)


def _open_notice() -> None:
    sys.stderr.write(NOTICE)
    sys.stderr.flush()


def _close_notice() -> None:
    global _CLOSED
    if _CLOSED:
        return
    _CLOSED = True
    sys.stderr.write(NOTICE)
    sys.stderr.flush()


PROGRAM = (
    "import json, os, sys, unittest\n"
    "def flat(suite, out):\n"
    "    if isinstance(suite, unittest.TestSuite):\n        [flat(x, out) for x in suite]\n    else:\n        out.append(suite.id())\n"
    "def publish(path, obj, starter):\n"
    "    if os.getpid() != starter:\n        return\n"
    "    blob, fd = json.dumps(obj).encode(), os.open(path + '.part', os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)\n"
    "    view = memoryview(blob)\n    while view:\n        view = view[os.write(fd, view):]\n    os.close(fd); os.rename(path + '.part', path)\n"
    "class R(unittest.TextTestRunner):\n    def run(self, test):\n"
    "        ids = []\n        flat(test, ids)\n        publish(self.ids_path, {'pid': self.starter, 'ids': ids}, self.starter)\n"
    "        result = super().run(test)\n"
    "        end = {'pid': self.starter, 'testsRun': result.testsRun, 'failures': len(result.failures), 'errors': len(result.errors),"
    " 'skipped': len(result.skipped), 'expectedFailures': len(result.expectedFailures),"
    " 'unexpectedSuccesses': len(result.unexpectedSuccesses), 'wasSuccessful': result.wasSuccessful(), 'stopped': result.shouldStop}\n"
    "        publish(self.end_path, end, self.starter)\n        return result\n"
    "def arm(start, pattern):\n"
    "    if sys.path and sys.path[0] == '':\n        sys.path[0] = os.getcwd()\n"
    "    base = os.path.basename(sys.executable) + ' -m unittest'\n"
    "    sys.argv = [base, 'discover', '-s', start, '-v'] if not pattern else [base, 'discover', '-s', start, '-p', pattern, '-v']\n"
    "def main():\n"
    "    mode, start, me = sys.argv[1], sys.argv[2], os.getpid()\n"
    "    if mode == 'list':\n"
    "        dest = sys.argv[3]; arm(start, None); ids = []\n        flat(unittest.TestLoader().discover(start), ids)\n"
    "        publish(dest, {'pid': me, 'ids': ids}, me); return\n"
    "    pattern, ids_path, end_path = sys.argv[3], sys.argv[4], sys.argv[5]\n"
    "    arm(start, pattern); R.ids_path, R.end_path, R.starter = ids_path, end_path, me\n"
    "    unittest.main(module=None, argv=sys.argv, testRunner=R)\n"
)

def _on_signal(signum: int, _frame: object) -> None:
    global _SIGNAL
    if _SIGNAL is None:
        _SIGNAL = signum
def job_count() -> int:
    raw = os.environ.get("HOH_BUNDLE_JOBS")
    if raw is None:
        return max(1, min(4, os.cpu_count() or 1))
    if JOBS_RE.fullmatch(raw) is None:
        sys.stderr.write("bundle_runner: HOH_BUNDLE_JOBS is not a positive integer\n")
        raise SystemExit(2)
    return int(raw)
def child_env() -> dict[str, str]:
    env = os.environ.copy()
    env.pop("HOH_BUNDLE_JOBS", None)
    return env
def _imports_of(tree: ast.AST) -> tuple[set[str], bool]:
    deps, hit = set(), False
    def take(text: str) -> None:
        nonlocal hit
        deps.add(text.split(".")[0]); hit = hit or "test_m4measure" in text.split(".")
    for node in ast.walk(tree):
        named: list[str] = []
        if isinstance(node, ast.Import):
            named = [alias.name for alias in node.names]
        elif isinstance(node, ast.ImportFrom):
            named = ([node.module] if node.module else []) + [alias.name for alias in node.names]
        elif isinstance(node, ast.Call) and node.args and isinstance(node.args[0], ast.Constant) and isinstance(node.args[0].value, str):
            func = node.func
            fname = func.id if isinstance(func, ast.Name) else func.attr if isinstance(func, ast.Attribute) else ""
            if fname in ("import_module", "__import__"):
                named = [node.args[0].value]
        elif isinstance(node, ast.Name) and node.id == _TOKEN:
            hit = True
        elif isinstance(node, ast.Constant) and isinstance(node.value, str) and re.search(r"\b" + _TOKEN + r"\b", node.value):
            hit = True
        for item in named:
            take(item)
    return deps, hit
def _closure(texts: dict[str, str], tests: set[str]) -> set[str]:
    stems, deps_of, direct = set(texts), {}, set()
    for stem, text in texts.items():
        deps, hit = _imports_of(ast.parse(text))
        deps_of[stem] = deps & stems
        if hit:
            direct.add(stem)
    group = set(direct)
    while True:
        extra = {stem for stem, deps in deps_of.items() if stem not in group and deps & group}
        if not extra:
            return {stem for stem in group if stem in tests}
        group |= extra
def collect(start: Path) -> tuple[dict[str, str], dict[str, str], str | None]:
    digests, texts = {}, {}
    try:
        with os.scandir(start) as scanned:
            rows = sorted(scanned, key=lambda entry: entry.name)
    except OSError as exc:
        return {}, {}, f"bundle_runner: cannot read the start directory: {exc.strerror}"
    for entry in rows:
        try:
            if not entry.is_file(follow_symlinks=True) or not VALID_MODULE_NAME.match(entry.name):
                continue
            raw = (start / entry.name).read_bytes()
        except OSError as exc:
            return {}, {}, f"bundle_runner: {entry.name}: {exc.strerror}"
        texts[entry.name[:-3]] = raw.decode("utf-8", "replace")
        if fnmatch(entry.name, PATTERN):
            digests[entry.name] = hashlib.sha256(raw).hexdigest()
    return digests, texts, None
def group_of(start: Path) -> set[str]:
    digests, texts, err = collect(start)
    return set() if err is not None else _closure(texts, {name[:-3] for name in digests})
def same_ids(left: list[str], right: list[str]) -> bool:
    return sorted(left) == sorted(right)
def id_diff(left: list[str], right: list[str]) -> str | None:
    if same_ids(left, right):
        return None
    def only(src: list[str], drop: list[str]) -> list[str]:
        rest, out = list(drop), []
        for item in src:
            if item in rest:
                rest.remove(item)
            elif len(out) < 3:
                out.append(item)
        return out
    return (f"bundle_runner: the collected ids differ: discovery {len(left)} {only(left, right)}; "
            f"shards {len(right)} {only(right, left)}")
def format_summary(ran: int, seconds: float, failures: int, errors: int, skipped: int, expected_fails: int, unexpected: int) -> tuple[str, str]:
    noun = "test" if ran == 1 else "tests"
    bad = bool(failures or errors or unexpected)
    word = "FAILED" if bad else "NO TESTS RAN" if ran == 0 and skipped == 0 else "OK"
    pairs = ((bad and failures, f"failures={failures}"), (bad and errors, f"errors={errors}"), (skipped, f"skipped={skipped}"),
             (expected_fails, f"expected failures={expected_fails}"), (unexpected, f"unexpected successes={unexpected}"))
    infos = [item for keep, item in pairs if keep]
    if infos:
        word += " (" + ", ".join(infos) + ")"
    return "\n".join(("-" * 70, f"Ran {ran} {noun} in {seconds:.3f}s", "", word)) + "\n", word
def emit(text: str) -> None:
    sys.stderr.write(text if not text or text.endswith("\n") else text + "\n")
    sys.stderr.flush()
def die(signum: int) -> None:
    _close_notice()
    for sig in HANDLED:
        signal.signal(sig, signal.SIG_DFL)
    # The runner's own signal comes before the one that ended a child, to the last write; from here on it ends the runner itself.
    signum = signum if _SIGNAL is None else _SIGNAL
    if signum not in (signal.SIGKILL, signal.SIGSTOP):
        signal.signal(signum, signal.SIG_DFL)
        signal.pthread_sigmask(signal.SIG_UNBLOCK, {signum})
    sys.stderr.flush()
    os.kill(os.getpid(), signum)
    os._exit(128 + signum)
class Mod:
    def __init__(self, name: str, pid: int, log_path: Path, started: float) -> None:
        self.name, self.pid, self.log_path, self.started = name, pid, log_path, started
        self.rc: int | None = None
        self.ids: list[str] | None = None
        self.end: dict | None = None
        self.ids_path, self.end_path = log_path.with_suffix(".ids"), log_path.with_suffix(".end")
    def read(self) -> str:
        try:
            return self.log_path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""
def _load_record(path: Path, pid: int) -> dict | None:
    try:
        obj = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return obj if isinstance(obj, dict) and obj.get("pid") == pid else None
def _run_child(parent: int, prev: set[int], log_fd: int, argv: list[str], env: dict[str, str]) -> None:
    try:
        if _LIBC.prctl(1, signal.SIGKILL, 0, 0, 0) != 0 or os.getppid() != parent:
            os._exit(126)
        for sig in HANDLED:
            signal.signal(sig, signal.SIG_IGN if sig in _IGN else signal.SIG_DFL)
        signal.pthread_sigmask(signal.SIG_SETMASK, prev)
        os.dup2(log_fd, 1)
        os.dup2(log_fd, 2)
        if log_fd > 2:
            os.close(log_fd)
        os.execvpe(argv[0], argv, env)
    except BaseException:
        os._exit(127)
    os._exit(127)
def _argv(mode: str, start_arg: str, name: str, log_dir: Path, slot: str = "") -> list[str]:
    code = PROGRAM + "\nmain()\n"
    if mode == "list":
        return [sys.executable, "-c", code, "list", start_arg, str(log_dir / "list.json")]
    return [sys.executable, "-c", code, "run", start_arg, f"{name}.py", str(log_dir / f"{slot}.ids"), str(log_dir / f"{slot}.end")]
def _fork(argv: list[str], log_path: Path) -> int | None:
    global _SIGNAL
    log_fd, prev = -1, signal.pthread_sigmask(signal.SIG_BLOCK, set(HANDLED))
    try:
        log_fd = os.open(log_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_CLOEXEC, 0o644)
        pending = [sig for sig in HANDLED if sig in signal.sigpending()]
        if _SIGNAL is not None or pending:
            if _SIGNAL is None:
                _SIGNAL = pending[0]
            return None
        parent, pid = os.getpid(), os.fork()
        if pid == 0:
            _run_child(parent, prev, log_fd, argv, child_env())
        return pid
    finally:
        if log_fd >= 0:
            os.close(log_fd)
        signal.pthread_sigmask(signal.SIG_SETMASK, prev)
def spawn_into(running: dict[str, Mod], name: str, start_arg: str, log_dir: Path, slot: str = "000") -> bool:
    log_path = log_dir / f"{slot}.log"
    pid = _fork(_argv("run", start_arg, name, log_dir, slot), log_path)
    if pid is None:
        return False
    running[name] = Mod(name, pid, log_path, time.monotonic())
    emit(f"bundle_runner: start {name}")
    return True
def take(mod: Mod, *, cancelled: bool) -> None:
    text, got, end = mod.read(), _load_record(mod.ids_path, mod.pid), _load_record(mod.end_path, mod.pid)
    mod.ids = got.get("ids") if isinstance(got, dict) and isinstance(got.get("ids"), list) else None
    mod.end = end
    count = 0 if not isinstance(end, dict) else int(end.get("testsRun") or 0)
    if text:
        emit(text)
    if mod.rc is None:
        emit(f"bundle_runner: {mod.name} status lost")
    if cancelled:
        emit(f"bundle_runner: cancelled {mod.name}")
        return
    shown = "lost" if mod.rc is None else mod.rc
    emit(f"bundle_runner: end {mod.name} status {shown} seconds {time.monotonic() - mod.started:.3f} count {count}")
def reap(running: dict[str, Mod], done: list[Mod], *, block: bool, cancelled: bool) -> bool:
    flag, got = (0 if block else os.WNOHANG), False
    for name, mod in list(running.items()):
        try:
            pid, status = os.waitpid(mod.pid, flag)
        except InterruptedError:
            return True
        except ChildProcessError:
            pid = 1
        else:
            if pid == 0:
                continue
            mod.rc = os.waitstatus_to_exitcode(status)
        running.pop(name, None)
        done.append(mod)
        take(mod, cancelled=cancelled)
        got = True
        if not block:
            return True
    return got
def _fill(pending: list[str], running: dict[str, Mod], jobs: int, group: set[str], start_arg: str, log_dir: Path, slots: dict[str, str]) -> None:
    while len(running) < jobs and pending and _SIGNAL is None:
        for index, name in enumerate(pending):
            if name in group and any(other in group for other in running):
                continue
            if not spawn_into(running, name, start_arg, log_dir, slots[name]):
                return
            del pending[index]
            break
        else:
            return
def _empty(end: dict) -> bool:
    keys = ("testsRun", "skipped", "failures", "errors", "expectedFailures", "unexpectedSuccesses")
    return all(int(end.get(key) or 0) == 0 for key in keys)
def judge(planned: dict[str, str], now: dict[str, str] | None, done: list[Mod], list_ids: list[str] | None = None) -> tuple[int, list[str]]:
    reasons, codes = [], []
    if now != planned:
        reasons.append("the set changed"); codes.append(1)
    if sorted(mod.name for mod in done) != sorted(name[:-3] for name in planned):
        reasons.append("the count differs"); codes.append(1)
    collected, complete = [], list_ids is not None
    for mod in done:
        end = mod.end if isinstance(getattr(mod, "end", None), dict) else None
        ids = mod.ids if isinstance(getattr(mod, "ids", None), list) else None
        if ids is None or end is None:
            complete = False
        else:
            collected.extend(ids)
        if mod.rc is None:
            reasons.append(f"bundle_runner: {mod.name} status lost"); codes.append(1); continue
        if mod.rc < 0:
            reasons.append(f"bundle_runner: {mod.name} ended by signal {-mod.rc}"); codes.append(mod.rc); continue
        if end is None or ids is None:
            reasons.append(f"bundle_runner: {mod.name} " + ("printed no summary" if mod.rc == 0 else f"status {mod.rc}"))
            codes.append(1 if mod.rc == 0 else mod.rc); continue
        if end.get("stopped"): reasons.append(f"bundle_runner: {mod.name} was stopped"); codes.append(1)
        if bool(int(end.get("failures") or 0) or int(end.get("errors") or 0) or int(end.get("unexpectedSuccesses") or 0)) == bool(end.get("wasSuccessful")): reasons.append(f"bundle_runner: {mod.name} record disagrees with itself"); codes.append(1)
        if _empty(end):
            reasons.append(f"bundle_runner: {mod.name} ran 0 tests"); codes.append(5); continue
        if mod.rc != 0:
            reasons.append(f"bundle_runner: {mod.name} status {mod.rc}"); codes.append(mod.rc)
        elif not end.get("wasSuccessful") or end.get("pid") != mod.pid:
            reasons.append(f"bundle_runner: {mod.name} status 0 disagrees with its record"); codes.append(1)
    if complete and list_ids is not None and (diff := id_diff(list_ids, collected)) is not None:
        reasons.append(diff); codes.append(1)
    bad = [code for code in codes if code != 0]
    return (0 if not bad else bad[0] if len(set(bad)) == 1 else 1), reasons
def _totals(done: list[Mod]) -> dict[str, int]:
    totals = {"ran": 0, "failures": 0, "errors": 0, "skipped": 0, "expected": 0, "unexpected": 0}
    fields = (("testsRun", "ran"), ("failures", "failures"), ("errors", "errors"), ("skipped", "skipped"),
              ("expectedFailures", "expected"), ("unexpectedSuccesses", "unexpected"))
    for mod in done:
        end = mod.end if isinstance(getattr(mod, "end", None), dict) else None
        if end is not None:
            for src, dst in fields:
                totals[dst] += int(end.get(src) or 0)
    return totals
def _drop_log(log_dir: Path) -> None:
    try:
        for child in log_dir.iterdir():
            child.unlink()
        log_dir.rmdir()
    except OSError:
        pass
def finish(done: list[Mod], began: float, log_dir: Path, planned: dict[str, str], start: Path, list_ids: list[str] | None) -> int:
    if _SIGNAL is not None:
        die(_SIGNAL)
    now, _texts, refusal = collect(start)
    code, reasons = judge(planned, None if refusal is not None else now, done, list_ids)
    if refusal is not None:
        reasons.insert(0, refusal)
    totals = _totals(done)
    text, word = format_summary(totals["ran"], time.monotonic() - began, totals["failures"], totals["errors"], totals["skipped"], totals["expected"], totals["unexpected"])
    for reason in reasons:
        emit(reason)
    emit(text)
    if reasons and not word.startswith("FAILED"):
        emit("FAILED (" + ", ".join(reasons) + ")")
    _drop_log(log_dir)
    if code < 0:
        die(-code)
    return code
def cancel(running: dict[str, Mod], done: list[Mod], sig: int) -> None:
    if sig != signal.SIGINT or sig in _IGN:
        for mod in running.values():
            try:
                os.kill(mod.pid, signal.SIGKILL if sig in _IGN else sig)
            except ProcessLookupError:
                pass
    while running:
        reap(running, done, block=True, cancelled=True)
    die(sig)
def _wait_pid(pid: int) -> int | None:
    while True:
        if _SIGNAL is not None:
            if _SIGNAL != signal.SIGINT:
                try: os.kill(pid, signal.SIGKILL if _SIGNAL in _IGN else _SIGNAL)
                except ProcessLookupError: pass
            try: os.waitpid(pid, 0)
            except ChildProcessError: pass
            cancel({}, [], _SIGNAL)
        try:
            got, status = os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            return None
        if got:
            return os.waitstatus_to_exitcode(status)
        time.sleep(0.05)
def _read_list(path: Path, pid: int) -> list[str] | None:
    obj = _load_record(path, pid)
    ids = obj.get("ids") if isinstance(obj, dict) else None
    return ids if isinstance(ids, list) and all(isinstance(item, str) for item in ids) else None
def _list_failed(log_dir: Path, listed: int | None, digests: dict[str, str]) -> int:
    if listed == 0 and digests:
        for name in sorted(digests):
            emit(f"bundle_runner: {name[:-3]} ran 0 tests")
        code = 5
    elif listed is not None and listed < 0:
        _drop_log(log_dir); die(-listed); code = 1
    else:
        try: text = (log_dir / "list.log").read_text(encoding="utf-8", errors="replace")
        except OSError: text = ""
        if text: emit(text)
        emit(f"bundle_runner: list status {listed}")
        code = 1 if listed in (None, 0) else listed
    _drop_log(log_dir)
    return code
def run(start_arg: str, jobs: int) -> int:
    start = Path(start_arg)
    if not start.is_dir():
        sys.stderr.write("bundle_runner: start directory is missing\n")
        return 2
    digests, texts, refusal = collect(start)
    if refusal is not None:
        sys.stderr.write(refusal + "\n")
        return 1
    signal.signal(signal.SIGCHLD, signal.SIG_DFL)
    log_dir = Path(tempfile.mkdtemp(prefix="hoh-bundle-runner-"))
    emit(f"bundle_runner: logs in {log_dir}")
    pid = _fork(_argv("list", start_arg, "", log_dir), log_dir / "list.log")
    if pid is None:
        cancel({}, [], _SIGNAL or signal.SIGINT)
    assert pid is not None
    listed = _wait_pid(pid)
    if listed != 0:
        return _list_failed(log_dir, listed, digests)
    list_ids = _read_list(log_dir / "list.json", pid)
    if list_ids is None:
        return _list_failed(log_dir, listed, digests)
    if not digests and not list_ids:
        emit(format_summary(0, 0.0, 0, 0, 0, 0, 0)[0])
        _drop_log(log_dir)
        return 5
    group = _closure(texts, {name[:-3] for name in digests})
    slots = {name[:-3]: f"{n:03d}" for n, name in enumerate(sorted(digests), 1)}
    pending, running, done = [name[:-3] for name in sorted(digests)], {}, []
    began = time.monotonic()
    while pending or running:
        if _SIGNAL is not None:
            cancel(running, done, _SIGNAL)
        _fill(pending, running, jobs, group, start_arg, log_dir, slots)
        if _SIGNAL is not None:
            cancel(running, done, _SIGNAL)
        if reap(running, done, block=False, cancelled=False):
            continue
        if not running and not pending:
            break
        time.sleep(0.05)
    return finish(done, began, log_dir, digests, start, list_ids)
def main(argv: list[str]) -> int:
    # A refusal is not a run: one line, and nothing is started.
    if _blocked():
        sys.stderr.write(REFUSAL)
        return 2
    if not argv:
        start_arg = "tests/bundle"
    elif len(argv) == 2 and argv[0] == "--start":
        start_arg = argv[1]
    else:
        sys.stderr.write("bundle_runner: usage: bundle_runner.py [--start DIR]\n")
        return 2
    try:
        jobs = job_count()
    except SystemExit as exc:
        return int(exc.code)
    # From here to the last notice a signal is only noted: whatever ends the run, the notice is the last thing said.
    for sig in HANDLED:
        signal.signal(sig, _on_signal)
    _open_notice()
    try:
        code = run(start_arg, jobs)
    except Exception:
        traceback.print_exc()
        code = 1
    _close_notice()
    if _SIGNAL is not None:
        die(_SIGNAL)
    return code
if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
