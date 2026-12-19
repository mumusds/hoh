#!/usr/bin/env python3
"""Re-record native protocol fixtures (M0-T04, hardened in M0-T06). Live: costs model calls for authenticated agents.

Usage: python3 tests/fixtures/protocol/record.py [--agents claude,codex,pi] [--cases <case>,...]

With --cases only the named cases run (M4-T11 S1-b): the read-file-success case of each transport, recorded into a new
version directory that must not exist yet; the legacy cases run only together, without --cases.

    python3 tests/fixtures/protocol/record.py --agents <agent>,... --cases <case>,... --agent-snapshot <C'>   (or HOH_AGENT_SNAPSHOT=<C'>)

records those cases with the copies in a registered agent snapshot C' (docs/adr/ADR-045.md decision 2, S2-b3), resolved
as record_faults.py resolves them (the same Snapshot class): `agent_snapshot.py verify` OK before anything starts and
again before publishing, claude and codex are `<C'>/bin/<agent>`, pi is `<C'>/node/bin/node` running the registered
entry, every child gets PATH=<C'>/bin:<C'>/node/bin:/usr/bin:/bin, and provenance.json binds the snapshot id, closure and
snapshot.json hash. The logins and Pi's isolation are S1-b's unchanged.

    python3 tests/fixtures/protocol/record.py --agents <agent>,... --add-cases <case>,... --agent-snapshot <C'>

records cases a version recorded from that same snapshot does not have yet (M4-T11 S2-b5): new case directories in the
existing version directory and an extended provenance.json and known-frames.json; every other recorded file stays byte-identical.
--agents names exactly the agents of the cases (default claude,codex,pi: each selected agent needs a case), e.g.
`--agents claude --add-cases thinking-background-success` or `--agents claude,pi --add-cases
thinking-background-success,rpc-tool-details-success`.

Every case runs in a fresh temporary Git repository OUTSIDE this checkout (no project CLAUDE.md or
AGENTS.md leaks in) with the parent agent session variables removed. The operator's user-level agent
configuration (plugins, hooks, auth) still applies and is recorded as-is; it cannot be isolated
without copying credentials. Each case stores meta.json (argv, exit code, validity and the problems
found), the exact stdin, raw stdout.jsonl and stderr.log.

Each agent version is recorded into a staging directory next to the published one. It replaces the
published directory in one rename only when every case shows what it specifically claims (VALIDATORS)
and the binary did not change during the run. Otherwise the published fixtures and their provenance
stay as they were, the staging directory moves to .hoh-dev/protocol-failed/ and the run exits 1, so a
failed re-recording never leaves older successes looking current (M0R3-01, M0R3-02). Provenance
(binary and help hashes, auth state) is measured while recording and stored with the fixtures.
Child processes are stopped with bounded escalation: close stdin, SIGTERM, SIGKILL, reap (M0R3-03).
"""
from __future__ import annotations
import argparse, contextlib, ctypes, errno, hashlib, json, os, re, selectors, shutil, signal, subprocess, sys, tempfile, time
from datetime import datetime, timezone
from pathlib import Path
from typing import NoReturn

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
sys.path.insert(0, str(REPO / 'tools'))
from agent_task import PARENT_SESSION_VARS  # noqa: E402  (single source of the stripped variable list)
from common import Terminated, install_termination_handlers, restore_handlers  # noqa: E402
import agent_snapshot  # noqa: E402  (the registered agent snapshot C', ADR-045 decision 2)

ENV = {k: v for k, v in os.environ.items() if k not in PARENT_SESSION_VARS}
TOKEN = 'HOH_SAMPLE_OK'
TEMP_DIRS: list[Path] = []  # temporary repositories and homes of the current recording, removed by record()


def now() -> str:
    return datetime.now(timezone.utc).isoformat()


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


# What a persisted auth-status record may hold (M4-T11 S2-b5 fix 2, S2B5-R-101): auth-status.json, a provenance block's
# auth_status and, through provenance.json, compat-manifest.json. A login status may print an account identity (an
# e-mail, an account hint, a free-text login line); nothing of it is kept but these members.
AUTH_STATUS_MEMBERS = ('checked_at', 'command', 'exit_code', 'state')
PI_AUTH_RESULT_MEMBERS = ('status', 'authType', 'provider')  # of `pi auth check --json`'s answer
# `codex login status` outputs reviewed as fixed text that names no account: the one every committed codex
# auth-status.json has (codex 0.166.0, 0.171.0, 0.174.0, 0.177.3). Any other output is kept as its digest and length.
CODEX_LOGIN_OUTPUTS = frozenset({'Logged in using ChatGPT'})
# What each member's value may be (M4-T11 S2-b5 fix 2b, S2B5-R-200), checked against its source: the argv record.py
# builds for the agent's login check (pi's names the operator's provider, settings.json defaultProvider), record.py's own
# states for that agent, pi's documented statuses (PI_AUTH_EXIT, from `pi auth --help`) and the one authType the recorder
# accepts (PiLaunch.prepare: a turn runs, and a pi version is published, only with it).
CODEX_AUTH_COMMAND = ('codex', 'login', 'status')
CODEX_AUTH_STATES = ('AUTHENTICATED', 'BLOCKED_AUTH')
PI_AUTH_STATES = ('AUTHENTICATED (api_key, read-only check)', 'BLOCKED_AUTH')
PI_AUTH_TYPES = ('api_key',)


def pi_auth_args(provider: str) -> list[str]:
    """`pi auth check`'s arguments for the operator's provider: read-only, JSON, no refresh."""
    return ['auth', 'check', '--provider', provider, '--json', '--no-refresh']


def now_form(text: str) -> bool:
    """`text` is a time as now() writes it: ISO 8601 in UTC (+00:00), to the second or to the microsecond."""
    try:
        return text.endswith('+00:00') and datetime.fromisoformat(text).isoformat() == text
    except ValueError:
        return False


class AuthStatusRefused(ValueError):
    """An auth-status record auth_status_record does not build; the message names the member, never its value."""


def auth_status_record(raw: dict) -> dict:
    """The one builder of a persisted auth-status record: auth_status_members' allowlist (S2B5-R-101), then every value
    checked against its source (S2B5-R-200): checked_at in now()'s form; command one of the argv record.py builds,
    CODEX_AUTH_COMMAND or `pi` with pi_auth_args; no member of the other agent's record (codex: no result; pi: no output,
    output_sha256 or output_bytes); pi's result with a documented status, an authType (if any) of PI_AUTH_TYPES and the
    command's --provider as its provider; state one of that agent's states. AuthStatusRefused (a ValueError naming the
    member, never its value) for anything else: nothing is built, so nothing of it is written, hashed or printed."""
    out = auth_status_members(raw)

    def need(ok: bool, name: str, why: str) -> None:
        if not ok:
            raise AuthStatusRefused(f'auth status member {name} {why}')
    need(now_form(out['checked_at']), 'checked_at', "is not a time in now()'s form")
    command = out['command']
    pi = len(command) == 7 and command == ['pi', *pi_auth_args(command[4])]
    need(pi or command == list(CODEX_AUTH_COMMAND), 'command', 'is no argv record.py builds')
    for name in ('output', 'output_sha256', 'output_bytes') if pi else ('result',):
        need(name not in out, name, "is the other agent's member")
    if pi:
        need('result' in out, 'result', 'is missing')
        result = out['result']
        need(result.get('status') in PI_AUTH_EXIT.values(), 'result.status', "is none of pi auth check's documented answers")
        need('authType' not in result or result['authType'] in PI_AUTH_TYPES, 'result.authType', 'is not a reviewed value')
        need(result.get('provider') == command[4], 'result.provider', "is not the command's --provider")
    need(out['state'] in (PI_AUTH_STATES if pi else CODEX_AUTH_STATES), 'state', "is none of record.py's states for this agent")
    return out


def auth_status_members(raw: dict) -> dict:
    """auth_status_record's allowlist (S2B5-R-101), which only it calls: checked_at (string), command (list of strings),
    exit_code (integer or null) and state (string); pi's `result` with only status, authType and provider (string
    values, in pi's own order); codex's `output` only when it is one of CODEX_LOGIN_OUTPUTS, else `output_sha256` and
    `output_bytes` (its UTF-8 length) instead. Every other member is dropped. A record it built maps to itself, member
    order included. AuthStatusRefused for a member of the allowlist with another type."""
    def need(ok: bool, name: str) -> None:
        if not ok:
            raise AuthStatusRefused(f'auth status member {name} has an unexpected type')
    out: dict = {}
    for name in AUTH_STATUS_MEMBERS[:3]:
        need(name in raw, name)
        out[name] = raw[name]
    need(isinstance(out['checked_at'], str), 'checked_at')
    need(isinstance(out['command'], list) and all(isinstance(a, str) for a in out['command']), 'command')
    need(out['exit_code'] is None or (isinstance(out['exit_code'], int) and not isinstance(out['exit_code'], bool)), 'exit_code')
    if 'output' in raw:
        text = raw['output']
        need(isinstance(text, str), 'output')
        if text in CODEX_LOGIN_OUTPUTS:
            out['output'] = text
        else:
            out['output_sha256'], out['output_bytes'] = sha256(text.encode('utf-8')), len(text.encode('utf-8'))
    elif 'output_sha256' in raw:
        digest, size = raw['output_sha256'], raw.get('output_bytes')
        need(isinstance(digest, str) and re.fullmatch(r'[0-9a-f]{64}', digest) is not None, 'output_sha256')
        need(isinstance(size, int) and not isinstance(size, bool) and size >= 0, 'output_bytes')
        out['output_sha256'], out['output_bytes'] = digest, size
    if 'result' in raw:
        result = raw['result']
        need(isinstance(result, dict), 'result')
        out['result'] = {k: v for k, v in result.items() if k in PI_AUTH_RESULT_MEMBERS and isinstance(v, str)}  # pi's own order
    need(isinstance(raw.get('state'), str), 'state')
    out['state'] = raw['state']
    return out


def write_auth_status(rec: 'Recording', raw: dict) -> dict | None:
    """auth-status.json in the staging directory, built by auth_status_record: the record written, or None when it
    refused a value; then nothing is written and the recording ends as a failed auth check (refuse_auth_status)."""
    try:
        built = auth_status_record(raw)
    except AuthStatusRefused as exc:
        refuse_auth_status(rec, exc)
        return None
    (rec.dir / 'auth-status.json').write_text(json.dumps(built, indent=2) + '\n')
    return built


def refuse_auth_status(rec: 'Recording', exc: AuthStatusRefused) -> None:
    """A refused auth-status record (S2B5-R-200) ends the recording as a failed auth check: BLOCKED_AUTH, no turn starts,
    and the reason names the member, never its value."""
    rec.auth = 'BLOCKED_AUTH'
    rec.fail('auth', f'BLOCKED_AUTH: the {rec.agent} auth status was refused before anything was written: {exc}')


def first_line(argv: list[str]) -> str:
    """First stdout line of a probe; it runs in its own scope like the agents, so nothing it starts survives (M0R7-04)."""
    out = run(argv, b'', Path(tempfile.gettempdir()), timeout=60, descendant_grace=1)[0].decode('utf-8', 'replace').strip().splitlines()
    return out[0] if out else 'unknown'


def tempdir(prefix: str) -> Path:
    d = Path(tempfile.mkdtemp(prefix=prefix))
    TEMP_DIRS.append(d)
    return d


def workdir() -> Path:
    d = tempdir('hoh-protocol-')
    if run(['git', 'init', '-q', str(d)], b'', d, timeout=60)[2] != 0:
        raise RuntimeError(f'git init failed in {d}')
    return d


def frames(raw: bytes) -> list[dict]:
    out = []
    for line in raw.splitlines():
        if line.strip():
            try:
                f = json.loads(line)
            except ValueError:
                continue
            if isinstance(f, dict):
                out.append(f)
    return out


# --- processes ------------------------------------------------------------------------------------------

LIBC = ctypes.CDLL(None, use_errno=True)
LIVE: set['Proc'] = set()  # children not confirmed gone, so an interrupted recording can still stop them (M0R4-01)
SIGNALS = {signal.SIGINT, signal.SIGTERM, signal.SIGHUP}
SCOPE = ['systemd-run', '--user', '--scope', '--quiet', '--collect']
CONFIRM_SECONDS = 5.0  # how long terminate() waits for the kernel to report a cgroup empty


def proc_state(pid: int) -> str | None:
    """Process state letter from /proc (Z for a zombie), None when the process is gone."""
    try:
        return Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')', 1)[1].split()[0].decode('ascii')
    except (OSError, IndexError):
        return None


def alive(pid: int) -> bool:
    # None is ESRCH/ENOENT. 'Z' is EXIT_ZOMBIE and 'X' is EXIT_DEAD: both are gone (S4PRE-01). A single read of 'X'
    # is the kernel between exit_notify and the reap, not a live task that left the cgroup.
    return proc_state(pid) not in (None, 'Z', 'X')


def cmdline(pid: int) -> str:
    try:
        return Path(f'/proc/{pid}/cmdline').read_bytes().replace(b'\0', b' ').decode('utf-8', 'replace').strip()[:300]
    except OSError:
        return f'pid {pid}'


_SCOPE_BASE: list = []


def scopes_available() -> str | None:
    """None when this machine can run children in transient systemd user scopes, otherwise why not. Every child runs
    in its own scope, i.e. its own cgroup: the kernel keeps all of its descendants there whatever they do (fork,
    setsid, closed stdio, non-dumpable), `cgroup.kill` kills all of them at once and `cgroup.events` says when none is
    left, so no /proc scanning race exists (M0R7-01/03, replacing the subreaper and environment-token designs)."""
    if not _SCOPE_BASE:
        try:
            r = subprocess.run(SCOPE + ['--', 'cat', '/proc/self/cgroup'], capture_output=True, text=True, timeout=30, env=ENV)
            path = r.stdout.strip().rsplit(':', 1)[-1]
            ok = r.returncode == 0 and path.endswith('.scope') and Path('/sys/fs/cgroup' + path).parent.is_dir()
            _SCOPE_BASE.append(Path('/sys/fs/cgroup' + path).parent if ok else
                               (r.stderr.strip() or f'systemd-run exited {r.returncode}')[:300])
        except (OSError, subprocess.SubprocessError) as exc:
            _SCOPE_BASE.append(f'{type(exc).__name__}: {exc}')
    return None if isinstance(_SCOPE_BASE[0], Path) else _SCOPE_BASE[0]


def require_scopes() -> Path:
    reason = scopes_available()
    if reason is not None:
        raise RuntimeError(f'cannot confine agent processes: systemd user scopes are unavailable ({reason}); the recorder needs '
                           'a systemd user manager (loginctl enable-linger) and cgroup v2')
    return _SCOPE_BASE[0]


GONE = (errno.ENOENT, errno.ENODEV)  # a cgroup systemd removed, or is removing, after it became empty


def populated(cgroup: Path) -> bool:
    """Whether any process is left in the cgroup; a removed (collected) cgroup is empty."""
    try:
        return 'populated 1' in (cgroup / 'cgroup.events').read_text().splitlines()
    except OSError as exc:
        if exc.errno in GONE:
            return False
        raise


def members(cgroup: Path) -> list[int]:
    """Processes in the cgroup and all its child cgroups: the same subtree that cgroup.events and cgroup.kill cover,
    since a descendant may move into a child cgroup of the scope it owns (M0R11-01)."""
    found: list[int] = []

    def unlisted(exc: OSError) -> None:  # only a vanished directory is an empty one (M0R12-01)
        if exc.errno not in GONE:
            raise exc

    for directory, _, _ in os.walk(cgroup, onerror=unlisted):
        try:
            found += [int(x) for x in (Path(directory) / 'cgroup.procs').read_text().split()]
        except OSError as exc:
            if exc.errno not in GONE:
                raise
    return found


def write_control(cgroup: Path, name: str, value: str) -> None:
    (cgroup / name).write_text(value)


def kill_pid(pid: int) -> bool:
    """SIGKILL one process through a pidfd (no PID-reuse race), the fallback when cgroup.kill cannot be written;
    False when it was already gone or the caller may not signal it (a setuid-root sudo leading a pi child, T11S1B-101):
    the other members are still killed and the caller confirms the scope empty or fails. Not evidence of who ended a
    process (M0R10-02)."""
    if not alive(pid):
        return False
    try:
        fd = os.pidfd_open(pid)
    except ProcessLookupError:
        return False
    try:
        signal.pidfd_send_signal(fd, signal.SIGKILL)
        return True
    except (ProcessLookupError, PermissionError):
        return False
    finally:
        os.close(fd)


class Stopped(str):
    """How a child ended (exited, SIGTERM, ...), with the command lines of descendants that outlived it: `lingered`
    ended by themselves within the grace period, `descendants` were still in the scope when it ended (then killed)."""
    descendants: list[str] = []
    lingered: list[str] = []


def child_setup() -> None:
    """Runs in the child before exec: default dispositions and an empty mask for the signals the recorder uses, also
    when the recorder itself was started with SIGINT ignored (a background job): Claude's cancel needs SIGINT."""
    for sig in SIGNALS:
        signal.signal(sig, signal.SIG_DFL)
    signal.pthread_sigmask(signal.SIG_UNBLOCK, SIGNALS)


class Proc:
    """A child in its own process group and its own transient systemd user scope (cgroup). stdin is written without
    blocking and stdout/stderr are drained in the same loop, so no pipe can stall the recorder and every wait is
    bounded (M0R3-03, M0R4-06); the scope contains every descendant, so stopping it leaves nothing behind."""

    def __init__(self, argv: list[str], cwd: Path, env: dict | None = None):
        base = require_scopes()
        self.unit = f'hoh-recorder-{os.getpid()}-{os.urandom(6).hex()}'
        self.cgroup = base / f'{self.unit}.scope'
        self.out = b''
        self.err = b''
        self.sent = b''
        self.pending = bytearray()
        self.close_requested = False
        self.descendants: list[str] = []  # command lines of descendants killed by stop()
        self.lingered: list[str] = []  # descendants that outlived the child but ended on their own
        self.sel = selectors.DefaultSelector()
        # Signals stay blocked until the child is registered and inside its scope, so an interrupt is handled only
        # once stop_all() can find and kill it (M0R5-01); the child resets them before exec.
        blocked = signal.pthread_sigmask(signal.SIG_BLOCK, SIGNALS)
        try:
            # systemd-run --scope moves itself into the new scope and then execs argv in place (same pid).
            self.p = subprocess.Popen(SCOPE + [f'--unit={self.unit}', '--', *argv], cwd=cwd, env=env or ENV,
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                      start_new_session=True, preexec_fn=child_setup)
            LIVE.add(self)
            os.set_blocking(self.p.stdin.fileno(), False)
            self.sel.register(self.p.stdout, selectors.EVENT_READ)
            self.sel.register(self.p.stderr, selectors.EVENT_READ)
            deadline = time.monotonic() + 30
            entered = False  # judged on one observation: a quick child may leave the scope right after entering it
            while not entered and self.p.poll() is None and time.monotonic() < deadline:
                entered = self.p.pid in members(self.cgroup)
                if not entered:
                    time.sleep(0.005)
            if not entered and self.p.poll() is None:
                self.terminate()
                raise RuntimeError(f'{argv[0]} did not enter its scope {self.unit} within 30 s')
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, blocked)

    def registered(self, f) -> bool:
        return f in [k.fileobj for k in self.sel.get_map().values()]

    def reading(self) -> bool:
        return self.registered(self.p.stdout) or self.registered(self.p.stderr)

    def stdin_busy(self) -> bool:
        return not self.p.stdin.closed and bool(self.pending)

    def close_stdin(self) -> None:
        self.pending.clear()
        if not self.p.stdin.closed:
            if self.registered(self.p.stdin):
                self.sel.unregister(self.p.stdin)
            try:
                self.p.stdin.close()
            except OSError:
                pass

    def flush(self) -> None:
        """Write as much pending input as the pipe takes now; close stdin once everything requested is written."""
        while self.pending and not self.p.stdin.closed:
            try:
                n = os.write(self.p.stdin.fileno(), self.pending[:65536])
            except BlockingIOError:
                break
            except OSError:  # the CLI stopped reading (EPIPE); what it printed is still collected
                self.close_stdin()
                return
            del self.pending[:n]
        if self.p.stdin.closed:
            return
        if self.pending and not self.registered(self.p.stdin):
            self.sel.register(self.p.stdin, selectors.EVENT_WRITE)
        elif not self.pending and self.registered(self.p.stdin):
            self.sel.unregister(self.p.stdin)
        if not self.pending and self.close_requested:
            self.close_stdin()

    def write(self, data: bytes) -> None:
        self.sent += data
        if not self.p.stdin.closed and not self.close_requested:
            self.pending += data
            self.flush()

    def pump(self, timeout: float) -> bool:
        """Write pending input and read what arrives within `timeout`. Returns whether stdout or stderr is still
        open; pending input keeps being written after both closed (M0R5-04)."""
        if not self.sel.get_map():
            return False
        for key, _ in self.sel.select(timeout):
            if key.fileobj is self.p.stdin:
                self.flush()
                continue
            chunk = os.read(key.fd, 65536)
            if not chunk:
                self.sel.unregister(key.fileobj)
                key.fileobj.close()
            elif key.fileobj is self.p.stdout:
                self.out += chunk
            else:
                self.err += chunk
        return self.reading()

    def frames(self) -> list[dict]:
        return frames(self.out)

    def wait_for(self, predicate, timeout: float) -> dict | None:
        deadline = time.monotonic() + timeout
        while True:
            for f in self.frames():
                if predicate(f):
                    return f
            if time.monotonic() >= deadline or not self.pump(min(1.0, max(0.0, deadline - time.monotonic()))):
                return next((f for f in self.frames() if predicate(f)), None)

    def signal(self, sig: int) -> bool:
        """Signal the child's process group; False when it is gone or the caller may not signal it (EPERM: the leader
        of a pi child is the setuid-root sudo, T11S1B-101), so stopping goes on with cgroup.kill."""
        try:
            os.killpg(self.p.pid, sig)
            return True
        except (ProcessLookupError, PermissionError):
            return False

    def force_kill(self, wait: float) -> None:
        """Kill everything in the scope and wait until the kernel reports it empty; raises when it cannot be confirmed.
        Nothing here claims who ended which process: that is not knowable at an exit boundary (M0R10-02/03)."""
        self.kill_tree()
        if not self.settle(wait):
            raise RuntimeError(f'scope {self.unit} still has processes after killing them: {members(self.cgroup)}')

    def kill_tree(self) -> None:
        """SIGKILL every process in the scope at once, the child included (cgroup.kill). If that control file cannot be
        written, the members are killed one by one instead; the scope is never assumed empty here (M0R9-01), callers
        confirm it with populated()/settle()."""
        try:
            write_control(self.cgroup, 'cgroup.kill', '1')
            return
        except OSError as exc:
            if not populated(self.cgroup):
                return
            print(f'warning: cgroup.kill unusable for {self.unit} ({exc}); killing its members one by one', file=sys.stderr)
        for _ in range(100):
            if not populated(self.cgroup):
                return
            for pid in members(self.cgroup):
                kill_pid(pid)
            time.sleep(0.01)

    def drain(self, wait: float) -> bool:
        """Write and read until stdin is done, stdout/stderr close and the child exits, at most `wait` s."""
        deadline = time.monotonic() + wait
        while time.monotonic() < deadline:
            remaining = max(0.0, deadline - time.monotonic())
            if self.pump(min(0.5, remaining)) or self.stdin_busy():
                continue
            try:
                self.p.wait(timeout=remaining)
                return True
            except subprocess.TimeoutExpired:
                return False
        return False

    def settle(self, wait: float) -> bool:
        """Wait until the scope is empty, at most `wait` s; True when it is."""
        deadline = time.monotonic() + wait
        while populated(self.cgroup):
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.02)
        return True

    def stop(self, grace: float = 20, term_grace: float = 10, kill_grace: float = 5, descendant_grace: float = 5) -> Stopped:
        """Finish writing stdin, close it and wait `grace` s for exit; then SIGTERM the group, then kill the scope, each
        bounded. Afterwards descendants still in the scope get `descendant_grace` s to end by themselves (`lingered`);
        those still there when it ends outlived it (`+descendants-outlived`) and are killed with the scope. If an exception (SIGINT, SIGTERM) interrupts this,
        terminate() runs before it propagates, and the child stays registered until confirmed gone (M0R6-01)."""
        self.close_requested = True
        try:
            result = self.stop_gracefully(grace, term_grace, kill_grace, descendant_grace)
            if self.p.returncode is None or populated(self.cgroup):
                raise RuntimeError(f'could not confirm that scope {self.unit} is empty: members {members(self.cgroup)}')
        except BaseException:
            self.terminate()
            raise
        LIVE.discard(self)  # only once the scope is empty and the child reaped (M0R9-01)
        return result

    def stop_gracefully(self, grace: float, term_grace: float, kill_grace: float, descendant_grace: float) -> Stopped:
        """The verdict on descendants is one kernel observation: the members of the scope (the child excluded) when the
        grace period ends, or when the child itself had to be killed, are the descendants that outlived it
        (`+descendants-outlived`). Members seen earlier that were gone by then ended on their own (`lingered`)."""
        how = 'exited'
        self.flush()
        finished = False
        seen: dict[int, str] = {}
        outlived: list[int] = []

        def snapshot() -> None:
            for pid in members(self.cgroup):
                if pid != self.p.pid and pid not in outlived:
                    seen.setdefault(pid, cmdline(pid))
                    outlived.append(pid)

        denied = False
        for stage, wait in (('', grace), ('SIGTERM', term_grace), ('SIGKILL', kill_grace)):
            if stage:
                how = stage
                self.close_stdin()
                if stage == 'SIGTERM':
                    if not self.signal(signal.SIGTERM) and self.p.poll() is None:
                        denied = True  # nothing to wait for: escalate to cgroup.kill at once (T11S1B-101)
                        continue
                else:
                    snapshot()
                    self.force_kill(kill_grace)
            if self.drain(wait):
                finished = True
                break
        deadline = time.monotonic() + (descendant_grace if finished else 0)
        while time.monotonic() < deadline and populated(self.cgroup):  # the kernel's flag: no scan race (M0R7-03)
            for pid in members(self.cgroup):
                if pid != self.p.pid:
                    seen.setdefault(pid, cmdline(pid))
            time.sleep(0.05)
        snapshot()  # the deadline observation
        if populated(self.cgroup):
            self.force_kill(kill_grace)
        if outlived:
            how += '+descendants-outlived'
        self.descendants = [seen[pid] for pid in outlived]
        self.lingered = [cmd for pid, cmd in seen.items() if pid not in outlived]
        if not finished and not self.drain(kill_grace):
            self.close_pipes()
            how += '+abandoned'
        if denied:
            how += '+SIGTERM-denied'
        self.close_stdin()
        result = Stopped(how)
        result.descendants, result.lingered = list(self.descendants), list(self.lingered)
        return result

    def close_pipes(self) -> None:
        for key in list(self.sel.get_map().values()):
            self.sel.unregister(key.fileobj)
            try:
                key.fileobj.close()
            except OSError:
                pass

    def terminate(self) -> None:
        """Kill the whole scope now, with SIGINT/SIGTERM/SIGHUP blocked so a second signal cannot cut the cleanup short.
        Every step runs even if an earlier one fails (M0R7-02); the Proc is unregistered only once the kernel reports
        the scope empty and the child is reaped, otherwise RuntimeError is raised and it stays registered."""
        blocked = signal.pthread_sigmask(signal.SIG_BLOCK, SIGNALS)
        errors = []
        try:
            for step in (self.close_stdin, self.kill_tree, lambda: self.signal(signal.SIGKILL),
                         lambda: self.drain(1), lambda: self.settle(CONFIRM_SECONDS), self.close_pipes):
                try:
                    step()
                except Exception as exc:
                    errors.append(f'{type(exc).__name__}: {exc}')
            try:
                self.p.wait(timeout=CONFIRM_SECONDS)
            except subprocess.TimeoutExpired:
                pass
            if self.p.returncode is None or populated(self.cgroup):
                raise RuntimeError(f'could not confirm that scope {self.unit} is empty: members {members(self.cgroup)}; ' + '; '.join(errors))
            LIVE.discard(self)
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, blocked)

    @property
    def returncode(self) -> int | None:
        return self.p.returncode


def stop_all() -> None:
    """Terminate every child still registered, e.g. after SIGINT/SIGTERM interrupted a case (M0R4-01). A failure to
    terminate one is reported and does not prevent terminating the others (M0R5-01); it stays registered."""
    for p in list(LIVE):
        try:
            p.terminate()
        except Exception as exc:  # keep going: the remaining children and the caller's cleanup still matter
            print(f'warning: could not stop child {getattr(getattr(p, "p", None), "pid", "?")}: {type(exc).__name__}: {exc}', file=sys.stderr)


def run(argv: list[str], stdin: bytes, cwd: Path, timeout: float = 300, env: dict | None = None,
        descendant_grace: float = 5) -> tuple[bytes, bytes, int | None, str]:
    p = Proc(argv, cwd, env)
    p.write(stdin)
    how = p.stop(grace=timeout, descendant_grace=descendant_grace)
    return p.out, p.err, p.returncode, how


# --- case validators (M0R3-01) ----------------------------------------------------------------------------
# Each returns the problems found; a case is valid only with none. They see the raw frames, the exit code,
# the case's meta.json, the requests sent (JSON-RPC/RPC stdin) and identifiers from earlier cases (ctx).

def expect(out: list[str], cond: bool, msg: str) -> None:
    if not cond:
        out.append(msg)


def typed(fs: list[dict], t: str) -> list[dict]:
    return [f for f in fs if f.get('type') == t]


def claude_result(fs: list[dict], rc, out: list[str]) -> dict:
    results = typed(fs, 'result')
    expect(out, len(results) == 1, f'{len(results)} result frames, expected 1')
    return results[-1] if results else {}


def v_claude_success(fs, rc, meta, sent, ctx):
    out: list[str] = []
    r = claude_result(fs, rc, out)
    expect(out, rc == 0, f'exit code {rc}, expected 0')
    expect(out, r.get('subtype') == 'success' and r.get('is_error') is False, f'result {r.get("subtype")!r} is_error={r.get("is_error")!r}')
    expect(out, TOKEN in str(r.get('result', '')), f'assistant result lacks {TOKEN}')
    expect(out, any(f.get('type') == 'system' and f.get('subtype') == 'init' and f.get('session_id') for f in fs), 'no system:init with session_id')
    return out


def v_claude_tool_success(fs, rc, meta, sent, ctx):
    """A successful run that used a tool: each tool_use of an assistant message has its tool_result (M1-T03,
    AC-025-01's fixture)."""
    out = v_claude_success(fs, rc, meta, sent, ctx)
    def content(frame):
        c = (frame.get('message') or {}).get('content')
        return c if isinstance(c, list) else []
    uses = {c.get('id') for f in typed(fs, 'assistant') for c in content(f) if isinstance(c, dict) and c.get('type') == 'tool_use'}
    results = {c.get('tool_use_id') for f in typed(fs, 'user') for c in content(f)
               if isinstance(c, dict) and c.get('type') == 'tool_result'}
    expect(out, bool(uses), 'no tool_use in an assistant message')
    expect(out, uses <= results, f'tool_use without its tool_result: {sorted(map(str, uses - results))}')
    return out


def v_claude_resume(fs, rc, meta, sent, ctx):
    out = v_claude_success(fs, rc, meta, sent, ctx)
    ids = {f.get('session_id') for f in fs if f.get('type') in ('system', 'result')}
    expect(out, ids == {ctx.get('session_id')}, f'session ids {sorted(map(str, ids))}, expected only {ctx.get("session_id")}')
    return out


def v_claude_max_turns(fs, rc, meta, sent, ctx):
    out: list[str] = []
    r = claude_result(fs, rc, out)
    expect(out, r.get('subtype') == 'error_max_turns' and r.get('is_error') is True, f'result {r.get("subtype")!r} is_error={r.get("is_error")!r}')
    expect(out, rc not in (0, None), f'exit code {rc}, expected non-zero')
    return out


def v_claude_unauthenticated(fs, rc, meta, sent, ctx):
    """Not logged in: an assistant frame with Claude's error=authentication_failed, a failed result, a non-zero exit and
    no model reply."""
    out: list[str] = []
    r = claude_result(fs, rc, out)
    expect(out, r.get('is_error') is True, f'result is_error={r.get("is_error")!r}, expected true')
    expect(out, any(f.get('error') == 'authentication_failed' for f in typed(fs, 'assistant')),
           'no assistant frame with error=authentication_failed')
    expect(out, rc not in (0, None), f'exit code {rc}, expected non-zero')
    expect(out, TOKEN not in str(r.get('result', '')), f'a model replied {TOKEN}')
    return out


def v_claude_sigint(fs, rc, meta, sent, ctx):
    out: list[str] = []
    expect(out, meta.get('recorder_state') == 'SIGINT sent during foreground tool', f'recorder state {meta.get("recorder_state")!r}')
    expect(out, not meta.get('killed_by_recorder'), 'the recorder had to kill the CLI after SIGINT')
    cut = meta.get('sigint_after_frame_index') or 0
    expect(out, not typed(fs[:cut], 'result'), 'a result frame arrived before SIGINT')
    after = typed(fs[cut:], 'result')
    expect(out, bool(after), 'no result frame after SIGINT')
    expect(out, all(r.get('is_error') is True and r.get('subtype') != 'success' for r in after),
           'a result after SIGINT reports success: ' + ', '.join(str(r.get('subtype')) for r in after))
    return out


def codex_agent_text(fs: list[dict]) -> str:
    return '\n'.join(str(f['item'].get('text', '')) for f in typed(fs, 'item.completed')
                     if isinstance(f.get('item'), dict) and f['item'].get('type') == 'agent_message')


def failed_message(fs: list[dict]) -> str:
    return ' '.join(str((f.get('error') or {}).get('message', '')) for f in typed(fs, 'turn.failed'))


def v_codex_exec(fs, rc, meta, sent, ctx):
    out: list[str] = []
    expect(out, rc == 0, f'exit code {rc}, expected 0')
    expect(out, bool(typed(fs, 'turn.completed')) and not typed(fs, 'turn.failed'), 'no turn.completed, or a turn.failed')
    expect(out, TOKEN in codex_agent_text(fs), f'no agent_message containing {TOKEN}')
    return out


def v_codex_exec_failed(needle):
    """turn.failed whose message names the claimed cause: a fixed text, or a value taken from meta (M0R4-04)."""
    def check(fs, rc, meta, sent, ctx):
        out: list[str] = []
        want = needle(meta) if callable(needle) else needle
        expect(out, rc not in (0, None), f'exit code {rc}, expected non-zero')
        expect(out, bool(typed(fs, 'turn.failed')) and not typed(fs, 'turn.completed'), 'no turn.failed, or a turn.completed')
        expect(out, bool(want) and want.lower() in failed_message(fs).lower(), f'turn.failed message lacks {want!r}: {failed_message(fs)[:200]!r}')
        return out
    return check


def requested_model(meta: dict) -> str | None:
    argv = meta.get('argv', [])
    return next((argv[i + 1] for i, a in enumerate(argv[:-1]) if a in ('--model', '-m')), None)


def requests(sent: list[dict], method: str) -> list[dict]:
    return [m for m in sent if m.get('method') == method and 'id' in m]


def reply(fs: list[dict], sent: list[dict], method: str, nth: int = 0) -> dict:
    """The JSON-RPC response to the nth request of `method`, or {} when it never came."""
    reqs = requests(sent, method)
    if len(reqs) <= nth:
        return {}
    rid = reqs[nth]['id']
    return next((f for f in fs if f.get('id') == rid and ('result' in f or 'error' in f) and 'method' not in f), {})


def turns_completed(fs: list[dict], thread: str | None = None) -> list[dict]:
    return [f['params']['turn'] for f in fs if f.get('method') == 'turn/completed'
            and (thread is None or f.get('params', {}).get('threadId') == thread)]


def agent_messages(fs: list[dict]) -> str:
    # Only items the agent wrote: a userMessage item echoes the prompt, which may contain the token (M0R3-01).
    return '\n'.join(str(f['params']['item'].get('text', '')) for f in fs if f.get('method') == 'item/completed'
                     and f.get('params', {}).get('item', {}).get('type') == 'agentMessage')


def v_app_handshake(fs, rc, meta, sent, ctx):
    out: list[str] = []
    for method in ('initialize', 'thread/start'):
        expect(out, 'result' in reply(fs, sent, method), f'no result for {method}')
    expect(out, any(f.get('method') == 'thread/started' for f in fs), 'no thread/started notification')
    return out


def one_turn(fs, sent, out, status: str, thread: str | None = None) -> None:
    done = turns_completed(fs, thread)
    expect(out, len(done) == 1, f'{len(done)} turn/completed, expected 1')
    expect(out, bool(done) and done[-1].get('status') == status, f'turn status {done[-1].get("status") if done else None!r}, expected {status!r}')


def v_app_turn(fs, rc, meta, sent, ctx):
    out: list[str] = []
    expect(out, 'result' in reply(fs, sent, 'thread/start'), 'no thread/start result')
    expect(out, 'result' in reply(fs, sent, 'turn/start'), 'no turn/start result')
    one_turn(fs, sent, out, 'completed')
    expect(out, TOKEN in agent_messages(fs), f'no agentMessage containing {TOKEN}')
    return out


def v_app_resume(fs, rc, meta, sent, ctx):
    out: list[str] = []
    expect(out, 'result' in reply(fs, sent, 'thread/resume'), 'no thread/resume result')
    one_turn(fs, sent, out, 'completed', ctx.get('thread_id'))
    expect(out, TOKEN in agent_messages(fs), f'no agentMessage containing {TOKEN}')
    return out


def v_app_interrupt(fs, rc, meta, sent, ctx):
    out: list[str] = []
    expect(out, 'result' in reply(fs, sent, 'turn/interrupt'), 'no turn/interrupt result')
    one_turn(fs, sent, out, 'interrupted')
    return out


def v_app_steer(fs, rc, meta, sent, ctx):
    out: list[str] = []
    stale = reply(fs, sent, 'turn/steer', 0).get('error') or {}
    expect(out, stale.get('code') == -32600 and 'expected active turn id' in str(stale.get('message')),
           f'stale expectedTurnId was not rejected as a stale turn: {stale}')
    expect(out, 'result' in reply(fs, sent, 'turn/steer', 1), 'steer with the active turn id was not accepted')
    one_turn(fs, sent, out, 'completed')
    expect(out, 'STEERED' in agent_messages(fs), 'the agent did not follow the steer (no agentMessage containing STEERED)')
    return out


def pi_response(fs: list[dict], rid: str) -> dict:
    return next((f for f in typed(fs, 'response') if f.get('id') == rid), {})


def pi_assistant(fs: list[dict]) -> list[dict]:
    return [f['message'] for f in typed(fs, 'message_end') if isinstance(f.get('message'), dict) and f['message'].get('role') == 'assistant']


def pi_text(message: dict) -> str:
    content = message.get('content')
    return ''.join(b.get('text', '') for b in content if isinstance(b, dict)) if isinstance(content, list) else str(content or '')


def pi_turn_ok(fs, out: list[str], prompt_id: str) -> None:
    """Judged by the final answer: Pi retries failed requests itself (auto_retry_*), so an earlier error message is
    fine when a retry succeeded afterwards (M0R4-05); an exhausted retry or a final error/abort is not."""
    expect(out, pi_response(fs, prompt_id).get('success') is True, f'prompt {prompt_id} was not accepted')
    msgs = pi_assistant(fs)
    final = msgs[-1] if msgs else {}
    expect(out, final.get('stopReason') not in (None, 'error', 'aborted'), 'assistant stop reasons ' + ', '.join(str(m.get('stopReason')) for m in msgs))
    expect(out, TOKEN in pi_text(final), f'final assistant message lacks {TOKEN}')
    pi_turn_ended_cleanly(fs, out, msgs)


def pi_turn_ended_cleanly(fs, out: list[str], msgs: list[dict]) -> None:
    """No exhausted native retry, no assistant error before the last message without a successful retry, one
    agent_settled that was not aborted, no error frames."""
    retries = typed(fs, 'auto_retry_end')
    expect(out, all(r.get('success') is not False for r in retries), 'a native retry was exhausted')
    if any(m.get('stopReason') == 'error' for m in msgs[:-1]):
        expect(out, any(r.get('success') is True for r in retries), 'an assistant error was not followed by a successful retry')
    settled = typed(fs, 'agent_settled')
    expect(out, len(settled) == 1 and settled[0].get('aborted') is False, f'agent_settled frames {settled}')
    expect(out, not typed(fs, 'error') and not typed(fs, 'agent_error'), 'error frames present')


def v_pi_prompt(fs, rc, meta, sent, ctx):
    out: list[str] = []
    expect(out, pi_response(fs, 's1').get('success') is True, 'get_state failed')
    pi_turn_ok(fs, out, 'p1')
    return out


def v_pi_resume(fs, rc, meta, sent, ctx):
    out: list[str] = []
    sid = pi_response(fs, 's2').get('data', {}).get('sessionId')
    expect(out, sid == ctx.get('session_id'), f'session id {sid!r}, expected {ctx.get("session_id")!r}')
    pi_turn_ok(fs, out, 'p2')
    return out


def v_pi_abort(fs, rc, meta, sent, ctx):
    out: list[str] = []
    expect(out, pi_response(fs, 'p3').get('success') is True, 'prompt p3 was not accepted')
    expect(out, pi_response(fs, 'a1').get('success') is True, 'abort was not acknowledged')
    expect(out, 'aborted' in [m.get('stopReason') for m in pi_assistant(fs)], 'no assistant message ended with stopReason aborted')
    expect(out, any(f.get('aborted') is True for f in typed(fs, 'agent_settled')), 'no agent_settled with aborted=true')
    return out


def v_pi_no_provider(fs, rc, meta, sent, ctx):
    out: list[str] = []
    expect(out, pi_response(fs, 's1').get('success') is True, 'get_state failed')
    p1 = pi_response(fs, 'p1')
    expect(out, p1.get('success') is False and 'api key' in str(p1.get('error', '')).lower(), f'prompt without a provider did not fail for a missing API key: {p1}')
    return out


def v_pi_invalid_model(fs, rc, meta, sent, ctx):
    out: list[str] = []
    m1 = pi_response(fs, 'm1')
    expect(out, m1.get('success') is False and 'model not found' in str(m1.get('error', '')).lower(), f'set_model with an unknown model did not fail as not found: {m1}')
    return out


VALIDATORS = {
    ('claude', 'success'): v_claude_success, ('claude', 'resume'): v_claude_resume,
    ('claude', 'tool-success'): v_claude_tool_success,
    ('claude', 'max-turns-error'): v_claude_max_turns, ('claude', 'sigint-cancel'): v_claude_sigint,
    ('claude', 'unauthenticated'): v_claude_unauthenticated,
    ('codex', 'exec'): v_codex_exec, ('codex', 'exec-unauthenticated'): v_codex_exec_failed('401'),
    ('codex', 'exec-turn-failed'): v_codex_exec_failed(requested_model),
    ('codex', 'app-server-handshake'): v_app_handshake, ('codex', 'app-server-handshake-unauthenticated'): v_app_handshake,
    ('codex', 'app-server-turn'): v_app_turn, ('codex', 'app-server-resume'): v_app_resume,
    ('codex', 'app-server-interrupt'): v_app_interrupt, ('codex', 'app-server-steer'): v_app_steer,
    ('pi', 'rpc-no-provider'): v_pi_no_provider, ('pi', 'rpc-invalid-model'): v_pi_invalid_model,
    ('pi', 'rpc-prompt'): v_pi_prompt, ('pi', 'rpc-resume'): v_pi_resume, ('pi', 'rpc-abort'): v_pi_abort,
}


# --- read-file-success (M4-T11 S1-b, docs/adr/ADR-043.md) -----------------------------------------------------------
# One authenticated, read-only file-tool turn per transport. The file holds task-unique random content that is never in
# the prompt, so only a tool that read the file can make the final reply equal it: an echo marker is not enough. Each
# validator needs the tool's start and completion for that file and exactly one reply equal to the content, the last.

def read_file_task(cwd: Path) -> tuple[str, str]:
    """A file of task-unique random content in `cwd`: its name and its content (written with a trailing newline)."""
    name = f'hoh-read-{os.urandom(4).hex()}.txt'
    content = f'HOH-S1B-{os.urandom(16).hex()}'
    (cwd / name).write_text(content + '\n')
    return name, content


READ_TOOL = {'claude': 'the Read tool', 'codex': 'a shell command', 'pi': 'the read tool'}


def read_file_prompt(agent: str, name: str) -> str:
    return (f'Use {READ_TOOL[agent]} to read the file {name} in the current directory, then reply with its exact content '
            'and nothing else. Do not modify any file.')


def names_file(path, name: str) -> bool:
    return isinstance(path, str) and bool(name) and (path == name or path.endswith('/' + name))


def command_names_file(command, name: str) -> bool:
    """`name` appears in a command line as a whole file name: no name character (letter, digit, `_`, `.`, `-`) right
    before or after it, so `old-<name>`, `<name>.bak` or `x<name>` do not count (T11S1B-104)."""
    return isinstance(command, str) and bool(name) and re.search(r'(?<![\w.-])' + re.escape(name) + r'(?![\w.-])', command) is not None


def read_file_problems(meta: dict) -> list[str]:
    """The case's own claims: a task-unique content the prompt names the file of but does not carry."""
    out: list[str] = []
    content, name, prompt = meta.get('file_content') or '', meta.get('file_name') or '', str(meta.get('prompt') or '')
    expect(out, len(content) >= 32 and bool(name), 'meta names no task-unique file and content')
    expect(out, bool(name) and name in prompt, 'the prompt does not name the file')
    expect(out, not content or content not in prompt, 'the prompt carries the file content: an echo is not a read')
    return out


def final_reply(out: list[str], replies: list[str], content: str) -> None:
    final = replies[-1].strip() if replies else None
    expect(out, bool(content) and final == content, f'final reply {str(final)[:120]!r} is not the file content')
    same = sum(r.strip() == content for r in replies)
    expect(out, same == 1, f'{same} replies equal the file content, expected exactly 1')


def tool_text(content) -> str:
    if isinstance(content, str):
        return content
    return ''.join(str(b.get('text', '')) for b in content if isinstance(b, dict)) if isinstance(content, list) else ''


def blocks(frame: dict) -> list[dict]:
    c = (frame.get('message') or {}).get('content')
    return [b for b in c if isinstance(b, dict)] if isinstance(c, list) else []


def v_claude_read_file(fs, rc, meta, sent, ctx):
    out = read_file_problems(meta)
    content, name = meta.get('file_content') or '', meta.get('file_name') or ''
    r = claude_result(fs, rc, out)
    expect(out, rc == 0, f'exit code {rc}, expected 0')
    expect(out, r.get('subtype') == 'success' and r.get('is_error') is False, f'result {r.get("subtype")!r} is_error={r.get("is_error")!r}')
    expect(out, any(f.get('type') == 'system' and f.get('subtype') == 'init' and f.get('session_id') for f in fs), 'no system:init with session_id')
    uses = [b for f in typed(fs, 'assistant') for b in blocks(f)
            if b.get('type') == 'tool_use' and b.get('name') == 'Read' and names_file((b.get('input') or {}).get('file_path'), name)]
    expect(out, bool(uses), f'no Read tool_use for {name}')
    done = {b.get('tool_use_id'): b for f in typed(fs, 'user') for b in blocks(f) if b.get('type') == 'tool_result'}
    ends = [done[u.get('id')] for u in uses if u.get('id') in done]
    expect(out, any(e.get('is_error') is not True and content in tool_text(e.get('content')) for e in ends),
           f'no successful tool_result of a Read of {name} that carries the file content')
    final_reply(out, [str(b.get('text', '')) for f in typed(fs, 'assistant') for b in blocks(f) if b.get('type') == 'text'], content)
    expect(out, str(r.get('result', '')).strip() == content, 'the result frame does not carry the file content as the reply')
    return out


def items_of(fs: list[dict], method: str) -> list[dict]:
    return [f['params']['item'] for f in fs if f.get('method') == method and isinstance((f.get('params') or {}).get('item'), dict)]


def reads_file(item: dict, name: str) -> bool:
    """A command execution item that names the file in its command or in a parsed read action."""
    actions = item.get('commandActions') if isinstance(item.get('commandActions'), list) else []
    return item.get('type') == 'commandExecution' and (command_names_file(item.get('command'), name) or any(
        isinstance(a, dict) and a.get('type') == 'read' and names_file(a.get('path'), name) for a in actions))


def v_app_read_file(fs, rc, meta, sent, ctx):
    out = read_file_problems(meta)
    content, name = meta.get('file_content') or '', meta.get('file_name') or ''
    for method in ('thread/start', 'turn/start'):
        expect(out, 'result' in reply(fs, sent, method), f'no {method} result')
    one_turn(fs, sent, out, 'completed')
    started = [i for i in items_of(fs, 'item/started') if reads_file(i, name)]
    expect(out, bool(started), f'no item/started of a command reading {name}')
    done = {i.get('id'): i for i in items_of(fs, 'item/completed')}
    ends = [done[i.get('id')] for i in started if i.get('id') in done]
    expect(out, any(e.get('status') == 'completed' and e.get('exitCode') == 0 and content in str(e.get('aggregatedOutput') or '') for e in ends),
           f'no item/completed of that command with status completed, exit code 0 and the file content in its output')
    final_reply(out, [str(i.get('text', '')) for i in items_of(fs, 'item/completed') if i.get('type') == 'agentMessage'], content)
    return out


def v_exec_read_file(fs, rc, meta, sent, ctx):
    out = read_file_problems(meta)
    content, name = meta.get('file_content') or '', meta.get('file_name') or ''
    expect(out, rc == 0, f'exit code {rc}, expected 0')
    expect(out, len(typed(fs, 'turn.completed')) == 1 and not typed(fs, 'turn.failed'), 'not exactly one turn.completed, or a turn.failed')
    def items(t: str) -> list[dict]:
        return [f['item'] for f in typed(fs, t) if isinstance(f.get('item'), dict)]
    started = [i for i in items('item.started') if i.get('type') == 'command_execution' and command_names_file(i.get('command'), name)]
    expect(out, bool(started), f'no item.started of a command_execution reading {name}')
    done = {i.get('id'): i for i in items('item.completed')}
    ends = [done[i.get('id')] for i in started if i.get('id') in done]
    expect(out, any(e.get('status') == 'completed' and e.get('exit_code') == 0 and content in str(e.get('aggregated_output') or '') for e in ends),
           'no item.completed of that command with status completed, exit code 0 and the file content in its output')
    final_reply(out, [str(i.get('text', '')) for i in items('item.completed') if i.get('type') == 'agent_message'], content)
    return out


def v_pi_read_file(fs, rc, meta, sent, ctx):
    out = read_file_problems(meta)
    content, name = meta.get('file_content') or '', meta.get('file_name') or ''
    expect(out, pi_response(fs, 's1').get('success') is True, 'get_state failed')
    expect(out, pi_response(fs, 'p1').get('success') is True, 'prompt p1 was not accepted')
    starts = [f for f in typed(fs, 'tool_execution_start') if f.get('toolName') == 'read' and names_file((f.get('args') or {}).get('path'), name)]
    expect(out, bool(starts), f'no tool_execution_start of read for {name}')
    done = {f.get('toolCallId'): f for f in typed(fs, 'tool_execution_end')}
    ends = [done[s.get('toolCallId')] for s in starts if s.get('toolCallId') in done]
    expect(out, any(e.get('isError') is False and content in pi_text(e.get('result') or {}) for e in ends),
           'no tool_execution_end of that read with isError false and the file content in its result')
    msgs = pi_assistant(fs)
    # The last assistant message is the reply: a normal stop carrying the content (a trailing tool call is not).
    expect(out, (msgs[-1] if msgs else {}).get('stopReason') == 'stop',
           'the last assistant message does not end with stopReason stop: ' + ', '.join(str(m.get('stopReason')) for m in msgs))
    final_reply(out, [pi_text(m) for m in msgs], content)
    pi_turn_ended_cleanly(fs, out, msgs)
    return out


VALIDATORS.update({
    ('claude', 'read-file-success'): v_claude_read_file, ('codex', 'app-server-read-file-success'): v_app_read_file,
    ('codex', 'exec-read-file-success'): v_exec_read_file, ('pi', 'rpc-read-file-success'): v_pi_read_file,
})


# --- shapes the read-only turns never show (M4-T11 S2-b5, DC-LIVESHAPE L1) --------------------------------------------
# The formal live profile's turns think, run shell commands in the background and get tool results with details; the
# read-file-success recordings do none of it. One turn per agent, each with a task-unique file as above.

BACKGROUND_KINDS = ('thinking_tokens', 'background_tasks_changed', 'task_updated')  # system subtypes the claude case shows
LONG_FILE_LINES = 2100  # pi's bash tool keeps the last 2000 lines (dist/core/tools/truncate.d.ts) and then sets details


def long_file_task(cwd: Path) -> tuple[str, str]:
    """read_file_task with LONG_FILE_LINES one-character lines before the content, the last line."""
    name, content = read_file_task(cwd)
    (cwd / name).write_text('.\n' * LONG_FILE_LINES + content + '\n')
    return name, content


def thinking_background_prompt(name: str) -> str:
    return ('Do these steps in order. 1. Without using any tool, think it through step by step and check your result: how many '
            'integers from 1 to 1000 are divisible by 3 or by 7, but by neither 5 nor 11? 2. Use the Bash tool with '
            f'run_in_background set to true to run exactly `sleep 3; cat {name}`. 3. Use the Bash tool in the foreground to run '
            'exactly `python3 -c "import time; time.sleep(8)"`. 4. Read the output of the background command. Then reply with one line and nothing else: the '
            'number from step 1, one space, and the exact output of the background command. Do not modify any file.')


def tool_details_prompt(name: str) -> str:
    return (f'Use the bash tool to run exactly `cat {name}`, once. Then reply with the exact content of the last line of that '
            'file and nothing else. Do not modify any file.')


def v_claude_thinking_background(fs, rc, meta, sent, ctx):
    out = read_file_problems(meta)
    content, name = meta.get('file_content') or '', meta.get('file_name') or ''
    r = claude_result(fs, rc, out)
    expect(out, rc == 0, f'exit code {rc}, expected 0')
    expect(out, r.get('subtype') == 'success' and r.get('is_error') is False, f'result {r.get("subtype")!r} is_error={r.get("is_error")!r}')
    system = {t: [f for f in typed(fs, 'system') if f.get('subtype') == t] for t in ('init', *BACKGROUND_KINDS)}
    expect(out, any(f.get('session_id') for f in system['init']), 'no system:init with session_id')
    expect(out, any(isinstance(f.get('thinking_display'), str) and type(f.get('thinking_duration_ms')) is int
                    for f in typed(fs, 'assistant') if any(b.get('type') == 'thinking' for b in blocks(f))),
           'no thinking block frame with a string thinking_display and an integer thinking_duration_ms')
    for t in BACKGROUND_KINDS:
        expect(out, bool(system[t]), f'no system/{t} frame')
    expect(out, any(f.get('tasks') for f in system['background_tasks_changed']), 'no system/background_tasks_changed lists a task')
    inputs = [b.get('input') or {} for f in typed(fs, 'assistant') for b in blocks(f) if b.get('type') == 'tool_use' and b.get('name') == 'Bash']
    expect(out, any(i.get('run_in_background') is True and command_names_file(i.get('command'), name) for i in inputs),
           f'no background Bash tool_use for {name}')
    final = str(r.get('result', '')).strip()
    expect(out, bool(content) and re.fullmatch(r'\d+ ' + re.escape(content), final) is not None,
           f'final reply {final[:120]!r} is not a count, a space and the file content')
    return out


def v_pi_tool_details(fs, rc, meta, sent, ctx):
    out = read_file_problems(meta)
    content, name = meta.get('file_content') or '', meta.get('file_name') or ''
    expect(out, pi_response(fs, 's1').get('success') is True, 'get_state failed')
    expect(out, pi_response(fs, 'p1').get('success') is True, 'prompt p1 was not accepted')
    calls = {f.get('toolCallId') for f in typed(fs, 'tool_execution_start')
             if f.get('toolName') == 'bash' and command_names_file((f.get('args') or {}).get('command'), name)}
    expect(out, bool(calls), f'no tool_execution_start of bash for {name}')
    done = {f.get('toolCallId') for f in typed(fs, 'tool_execution_end')
            if f.get('toolCallId') in calls and f.get('isError') is False and content in pi_text(f.get('result') or {})}
    expect(out, bool(done), 'no tool_execution_end of that command with isError false and the file content in its result')
    results = [f['message'] for f in typed(fs, 'message_end') if isinstance(f.get('message'), dict) and f['message'].get('role') == 'toolResult']
    expect(out, any(m.get('toolCallId') in done and isinstance(m.get('details'), dict) for m in results),
           'no toolResult message_end of that command with a details object')
    msgs = pi_assistant(fs)
    expect(out, (msgs[-1] if msgs else {}).get('stopReason') == 'stop',
           'the last assistant message does not end with stopReason stop: ' + ', '.join(str(m.get('stopReason')) for m in msgs))
    final_reply(out, [pi_text(m) for m in msgs], content)
    pi_turn_ended_cleanly(fs, out, msgs)
    return out


VALIDATORS.update({('claude', 'thinking-background-success'): v_claude_thinking_background,
                   ('pi', 'rpc-tool-details-success'): v_pi_tool_details})


def sent_messages(stdin: bytes) -> list[dict]:
    return frames(stdin)


# --- staging and atomic publication (M0R3-02) ----------------------------------------------------------

class RecordingFailed(Exception):
    pass


def exchange(a: Path, b: Path) -> None:
    """Atomically swap two directories (Linux renameat2 RENAME_EXCHANGE), so the published path never vanishes."""
    if LIBC.renameat2(-100, os.fsencode(a), -100, os.fsencode(b), 2) != 0:  # AT_FDCWD, RENAME_EXCHANGE
        err = ctypes.get_errno()
        raise OSError(err, os.strerror(err), str(a))


def recover(agent_dir: Path) -> None:
    """Undo what a run killed mid-publish or mid-recording left: restore a displaced version directory whose
    replacement never landed, drop displaced ones that were replaced, and drop abandoned staging directories."""
    for old in sorted(agent_dir.glob('.replaced-*')):
        version = old.name[len('.replaced-'):].rsplit('-', 1)[0]
        if (agent_dir / version).exists():
            shutil.rmtree(old)
        else:
            old.rename(agent_dir / version)
    for stale in agent_dir.glob('.recording-*'):
        shutil.rmtree(stale)


class Recording:
    def __init__(self, agent: str, version: str, root: Path = HERE, failed_root: Path | None = None):
        self.agent, self.version = agent, version
        self.parent = root / agent
        self.final = self.parent / version
        self.failed_root = failed_root or REPO / '.hoh-dev' / 'protocol-failed'
        self.parent.mkdir(parents=True, exist_ok=True)
        recover(self.parent)
        self.dir = Path(tempfile.mkdtemp(prefix=f'.recording-{version}-', dir=self.parent))
        self.problems: dict[str, list[str]] = {}
        self.ctx: dict = {}
        self.auth = 'UNKNOWN'
        self.published = False

    def save(self, case: str, argv: list[str], stdin: bytes, stdout: bytes, stderr: bytes, rc: int | None, notes: str,
             extra: dict | None = None, stop: str | None = None) -> list[dict]:
        d = self.dir / case
        d.mkdir()
        (d / 'stdin.txt').write_bytes(stdin)
        (d / 'stdout.jsonl').write_bytes(stdout)
        (d / 'stderr.log').write_bytes(stderr)
        meta = {'agent': self.agent, 'cli_version': self.version, 'case': case, 'argv': argv, 'cwd': 'fresh temp Git repo outside the checkout',
                'exit_code': rc, 'recorded_at': now(), 'mode': 'live', 'notes': notes, **(extra or {})}
        if stop is not None:
            meta['stopped'] = stop
        if getattr(stop, 'descendants', None):
            meta['descendants_outlived'] = stop.descendants  # still in the scope when the grace period ended
        if getattr(stop, 'lingered', None):
            meta['descendants_lingered'] = stop.lingered  # outlived the CLI briefly, ended on their own
        fs = frames(stdout)
        problems = VALIDATORS[(self.agent, case)](fs, rc, meta, sent_messages(stdin), self.ctx)
        if stop is not None and any(word in stop for word in ('SIGKILL', 'descendants-outlived', 'abandoned')):
            problems.append(f'process cleanup: {stop}')  # a child that had to be killed or left descendants (M0R4-07, M0R5-02)
        meta |= {'valid': not problems, 'problems': problems}
        (d / 'meta.json').write_text(json.dumps(meta, ensure_ascii=False, indent=2) + '\n')
        if problems:
            self.problems[case] = problems
            print(f'{self.agent}/{case}: INVALID: ' + '; '.join(problems), file=sys.stderr)
        return fs

    def fail(self, what: str, message: str) -> None:
        self.problems.setdefault(what, []).append(message)

    def publish(self, provenance: dict) -> None:
        if self.problems:
            raise RecordingFailed('; '.join(f'{k}: {", ".join(v)}' for k, v in self.problems.items()))
        (self.dir / 'provenance.json').write_text(json.dumps(provenance, ensure_ascii=False, indent=2) + '\n')
        if not self.final.exists():
            self.dir.rename(self.final)
            self.published = True
            return
        try:
            exchange(self.dir, self.final)  # staging now holds the old version (M0R4-02)
        except OSError as exc:
            if exc.errno not in (errno.EINVAL, errno.ENOSYS, errno.EXDEV):
                raise
            # No RENAME_EXCHANGE here: two renames; recover() restores the old version if we die in between.
            old = self.parent / f'.replaced-{self.version}-{os.getpid()}'
            self.final.rename(old)
            try:
                self.dir.rename(self.final)
            except BaseException:
                old.rename(self.final)
                raise
            self.published = True
            shutil.rmtree(old)
            return
        self.published = True
        shutil.rmtree(self.dir)

    def abandon(self) -> Path:
        """Keep an unpublished recording as failure evidence; after publication only the displaced old copy remains
        here, which is removed (M0R5-05: decided by the publication itself, not by which files exist)."""
        if self.published or not self.dir.exists():
            shutil.rmtree(self.dir, ignore_errors=True)
            return self.final
        self.failed_root.mkdir(parents=True, exist_ok=True)
        dest = self.failed_root / f'{self.agent}-{self.version}-{datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")}'
        shutil.move(str(self.dir), dest)
        return dest


def help_file(rec: Recording, name: str, argv: list[str]) -> bytes:
    data = run(argv, b'', rec.dir, timeout=60, descendant_grace=1)[0]
    (rec.dir / name).write_bytes(data)
    return data


# --- agents ---------------------------------------------------------------------------------------------

def claude(rec: Recording) -> None:
    help_file(rec, 'help.txt', ['claude', '--help'])
    base = ['claude', '-p', '--output-format', 'stream-json', '--verbose', '--dangerously-skip-permissions']
    cwd = workdir()
    prompt = f'Reply with exactly {TOKEN} and nothing else.'.encode()
    out, err, rc, how = run(base, prompt, cwd)
    fs = rec.save('success', base, prompt, out, err, rc, 'single turn', stop=how)
    sid = next((f.get('session_id') for f in fs if f.get('type') == 'system' and f.get('subtype') == 'init'), None)
    if not sid:
        rec.fail('success', 'no session id; the remaining cases need it')
        return
    rec.ctx['session_id'] = sid
    rec.auth = 'AUTHENTICATED (live turn recorded)'

    prompt = b'Repeat the exact token you replied with in the previous turn, and nothing else.'
    out, err, rc, how = run(base + ['--resume', sid], prompt, cwd)
    rec.save('resume', base + ['--resume', '<session_id of success>'], prompt, out, err, rc, 'second turn via --resume',
             {'resumed_session_id': sid}, stop=how)

    argv = base + ['--max-turns', '1']
    prompt = b'Use the Bash tool to run `echo hoh` and then reply DONE.'
    out, err, rc, how = run(argv, prompt, workdir())
    rec.save('max-turns-error', argv, prompt, out, err, rc, 'tool use needs a second turn', stop=how)
    prompt = f'Use the Bash tool to run `echo hoh`, then reply with exactly {TOKEN} and nothing else.'.encode()
    out, err, rc, how = run(base, prompt, workdir())
    rec.save('tool-success', base, prompt, out, err, rc, 'a tool call, then the final reply', stop=how)
    claude_cancel(rec, base)
    claude_unauthenticated(rec, base)


# The only variables a not-logged-in run keeps; everything else (API keys, tokens, CLAUDE_CONFIG_DIR,
# CLAUDE_SECURESTORAGE_CONFIG_DIR, XDG directories, ...) could point claude at credentials (M1T03R-14).
CLAUDE_UNAUTH_KEEP = ('PATH', 'LANG', 'LC_ALL', 'LC_CTYPE', 'TERM', 'TZ', 'USER', 'LOGNAME', 'SHELL')
# What systemd-run needs to start the scope; `env -u` removes it again before claude runs (systemd-run execs in place),
# so claude cannot reach the user bus (a keyring) either.
SCOPE_ONLY = ('XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS')


def claude_isolated_env(base: dict[str, str]) -> dict[str, str]:
    """An environment with no way to the operator's login: an allow-list of `base` and a fresh empty HOME that also
    holds the XDG and temporary directories."""
    home = tempdir('hoh-claude-home-')
    env = {k: v for k, v in base.items() if k in CLAUDE_UNAUTH_KEEP + SCOPE_ONLY}
    for name, sub in (('XDG_CONFIG_HOME', '.config'), ('XDG_DATA_HOME', '.local/share'), ('XDG_STATE_HOME', '.local/state'),
                      ('XDG_CACHE_HOME', '.cache'), ('TMPDIR', 'tmp')):
        (home / sub).mkdir(parents=True)
        env[name] = str(home / sub)
    return env | {'HOME': str(home)}


def claude_isolated_argv(argv: list[str]) -> list[str]:
    """`argv` with the scope-only variables removed from its environment."""
    return ['env', *(f'--unset={name}' for name in SCOPE_ONLY), *argv]


def claude_unauthenticated(rec: Recording, base: list[str]) -> None:
    """Not logged in, reproducible whatever the operator's login: the isolated environment holds no credentials and
    names none, so no model is called (M1-T03: REQ-025 maps the recorded authentication failure to BLOCKED_AUTH)."""
    env = claude_isolated_env(ENV)
    argv = claude_isolated_argv(base)
    prompt = f'Reply with exactly {TOKEN} and nothing else.'.encode()
    out, err, rc, how = run(argv, prompt, workdir(), env=env)
    rec.save('unauthenticated', argv, prompt, out, err, rc, 'claude in an isolated environment: the authentication failure surface',
             {'env_overrides': ['HOME, XDG_*_HOME and TMPDIR=<fresh empty temp dirs>'],
              'env_kept': sorted(k for k in env if k in CLAUDE_UNAUTH_KEEP)}, stop=how)


def claude_cancel(rec: Recording, base: list[str]) -> None:
    """SIGINT while a foreground tool call is still running; valid only if no result frame preceded it."""
    prompt = (b'Run this exact command with the Bash tool in the foreground (not in the background) and wait for it '
              b'to finish: `for i in $(seq 1 20); do echo tick $i; sleep 2; done`. Then reply DONE.')
    p = Proc(base, workdir())
    p.write(prompt)
    p.p.stdin.close()
    tool_id = None
    armed = 0.0
    sigint_after_frame = None
    state = 'waiting for tool_use'
    deadline = time.monotonic() + 240
    while time.monotonic() < deadline and p.pump(1.0):
        fs = p.frames()
        if tool_id is None:
            for f in typed(fs, 'assistant'):
                for c in f.get('message', {}).get('content', []):
                    if c.get('type') == 'tool_use' and c.get('name') == 'Bash' and not c.get('input', {}).get('run_in_background'):
                        tool_id, armed = c['id'], time.monotonic()
            continue
        finished = bool(typed(fs, 'result')) or any(
            c.get('type') == 'tool_result' and c.get('tool_use_id') == tool_id
            for f in typed(fs, 'user') for c in (f.get('message', {}).get('content') or []) if isinstance(c, dict))
        if finished:
            state = 'tool finished before SIGINT'
            break
        if time.monotonic() - armed >= 4:
            sigint_after_frame = len(fs)
            p.signal(signal.SIGINT)
            state = 'SIGINT sent during foreground tool'
            break
    how = p.stop(grace=60)
    after = p.frames()[sigint_after_frame or 0:]
    rec.save('sigint-cancel', base, prompt, p.out, p.err, p.returncode,
             'SIGINT to the process group 4 s after a foreground Bash tool_use frame, before its tool_result',
             {'sigint_after_frame_index': sigint_after_frame, 'recorder_state': state, 'killed_by_recorder': how != 'exited',
              'frames_after_sigint': [f.get('type', '') + (':' + f['subtype'] if f.get('subtype') else '') for f in after]}, stop=how)


def codex(rec: Recording) -> None:
    out, err, rc, _ = run(['codex', 'app-server', 'generate-json-schema', '--out', str(rec.dir / 'app-server-schema')], b'', rec.dir,
                          timeout=120, descendant_grace=1)
    if rc != 0:
        raise RuntimeError(f'codex app-server generate-json-schema exited {rc}: {err.decode("utf-8", "replace")[-500:]}')
    help_file(rec, 'help.txt', ['codex', '--help'])  # its Commands column lists the transports' subcommands (M1R-03)
    help_file(rec, 'help-exec.txt', ['codex', 'exec', '--help'])
    help_file(rec, 'help-app-server.txt', ['codex', 'app-server', '--help'])
    out, err, rc, _ = run(['codex', 'login', 'status'], b'', rec.dir, timeout=60, descendant_grace=1)
    status = subprocess.CompletedProcess(['codex', 'login', 'status'], rc, out.decode('utf-8', 'replace'), err.decode('utf-8', 'replace'))
    authed = status.returncode == 0
    rec.auth = 'AUTHENTICATED' if authed else 'BLOCKED_AUTH'
    if write_auth_status(rec, {'checked_at': now(), 'command': ['codex', 'login', 'status'], 'exit_code': status.returncode,
                               'output': (status.stdout + status.stderr).strip(), 'state': rec.auth}) is None:
        return  # refused: BLOCKED_AUTH, no further child starts
    argv = ['codex', 'exec', '--json', '--dangerously-bypass-approvals-and-sandbox', '-']
    prompt = f'Reply with exactly {TOKEN} and nothing else.'.encode()
    # The unauthenticated surfaces are reproducible with an empty CODEX_HOME, whatever the operator's login.
    unauth = ENV | {'CODEX_HOME': str(tempdir('hoh-codex-home-'))}
    out, err, rc, how = run(argv, prompt, workdir(), env=unauth)
    rec.save('exec-unauthenticated', argv, prompt, out, err, rc, 'exec with an empty CODEX_HOME: the authentication failure surface',
             {'env_overrides': ['CODEX_HOME=<empty temp dir>']}, stop=how)
    codex_handshake(rec, 'app-server-handshake-unauthenticated', unauth, 'empty CODEX_HOME: ')
    if not authed:
        rec.fail('auth', 'BLOCKED_AUTH: codex login status failed; the authenticated cases cannot be recorded')
        return
    bad = argv[:-1] + ['--model', 'hoh-invalid-model', '-']
    out, err, rc, how = run(bad, prompt, workdir())
    rec.save('exec-turn-failed', bad, prompt, out, err, rc, 'logged in, model unavailable to the account: the MODEL_UNAVAILABLE surface', stop=how)
    out, err, rc, how = run(argv, prompt, workdir())
    rec.save('exec', argv, prompt, out, err, rc, 'one-shot exec turn', stop=how)
    codex_handshake(rec, 'app-server-handshake', ENV, '')
    codex_app_server(rec)


def codex_handshake(rec: Recording, case: str, env: dict, note: str) -> None:
    msgs = [{'method': 'initialize', 'id': 0, 'params': {'clientInfo': {'name': 'hoh-recorder', 'version': '0.0.0'}}},
            {'method': 'initialized'},
            {'method': 'thread/start', 'id': 1, 'params': {'approvalPolicy': 'never', 'sandbox': 'danger-full-access'}}]
    p = Proc(['codex', 'app-server'], workdir(), env)
    p.write(b''.join(json.dumps(m).encode() + b'\n' for m in msgs))
    end = time.monotonic() + 10
    while time.monotonic() < end and p.pump(end - time.monotonic()):
        pass
    how = p.stop(grace=20)
    rec.save(case, ['codex', 'app-server'], p.sent, p.out, p.err, p.returncode, note + 'initialize, initialized, thread/start; stdin closed after 10 s',
             {'env_overrides': ['CODEX_HOME=<empty temp dir>']} if env is not ENV else None, stop=how)


class AppServer:
    """Minimal JSON-RPC driver for `codex app-server` that keeps every byte sent and received."""

    def __init__(self, cwd: Path, argv: list[str] | None = None, env: dict | None = None):
        self.p = Proc(argv or ['codex', 'app-server'], cwd, env)
        self.next_id = 0

    def send(self, method: str, params: dict | None = None, notify: bool = False) -> int | None:
        msg: dict = {'method': method}
        rid = None
        if not notify:
            rid = self.next_id
            self.next_id += 1
            msg['id'] = rid
        if params is not None:
            msg['params'] = params
        self.p.write(json.dumps(msg).encode() + b'\n')
        return rid

    def wait(self, predicate, timeout: float = 180) -> dict | None:
        return self.p.wait_for(predicate, timeout)

    def response(self, rid: int | None, timeout: float = 60) -> dict:
        return self.wait(lambda f: f.get('id') == rid and ('result' in f or 'error' in f), timeout) or {}

    def start(self) -> None:
        self.response(self.send('initialize', {'clientInfo': {'name': 'hoh-recorder', 'version': '0.0.0'}}))
        self.send('initialized', notify=True)

    def thread(self, params: dict) -> str | None:
        return self.response(self.send('thread/start', params)).get('result', {}).get('thread', {}).get('id')

    def save(self, rec: Recording, case: str, notes: str, extra: dict | None = None) -> list[dict]:
        how = self.p.stop(grace=20)
        return rec.save(case, ['codex', 'app-server'], self.p.sent, self.p.out, self.p.err, self.p.returncode, notes, extra, stop=how)


def text(t: str) -> list[dict]:
    return [{'type': 'text', 'text': t}]


def turn_done(thread_id: str | None):
    return lambda f: f.get('method') == 'turn/completed' and f.get('params', {}).get('threadId') == thread_id


def codex_app_server(rec: Recording) -> None:
    """Authenticated App Server cases: turn, resume, interrupt, steer (stale + valid expectedTurnId)."""
    YOLO = {'approvalPolicy': 'never', 'sandbox': 'danger-full-access'}
    cwd = workdir()
    s = AppServer(cwd)
    s.start()
    thread = s.thread(YOLO)
    s.send('turn/start', {'threadId': thread, 'input': text(f'Reply with exactly {TOKEN} and nothing else.')})
    s.wait(turn_done(thread))
    s.save(rec, 'app-server-turn', 'thread/start then one turn/start until turn/completed', {'thread_id': thread})
    rec.ctx['thread_id'] = thread

    s = AppServer(cwd)
    s.start()
    s.response(s.send('thread/resume', {'threadId': thread, **YOLO}))
    s.send('turn/start', {'threadId': thread, 'input': text('Repeat the exact token you replied with in the previous turn, and nothing else.')})
    s.wait(turn_done(thread))
    s.save(rec, 'app-server-resume', 'new app-server process: thread/resume of app-server-turn, then a turn that must recall the token',
           {'resumed_thread_id': thread})

    long_task = text('Run this exact shell command and wait for it to finish: for i in $(seq 1 30); do echo tick $i; sleep 2; done. Then reply DONE.')
    s = AppServer(workdir())
    s.start()
    thread = s.thread(YOLO)
    s.send('turn/start', {'threadId': thread, 'input': long_task})
    started = s.wait(lambda f: f.get('method') == 'turn/started') or {}
    s.wait(lambda f: f.get('method') == 'item/started' and f.get('params', {}).get('item', {}).get('type') == 'commandExecution', timeout=120)
    turn_id = started.get('params', {}).get('turn', {}).get('id', 'missing')
    s.response(s.send('turn/interrupt', {'threadId': thread, 'turnId': turn_id}))
    s.wait(turn_done(thread))
    s.save(rec, 'app-server-interrupt', 'turn/interrupt while a command execution item runs')

    s = AppServer(workdir())
    s.start()
    thread = s.thread(YOLO)
    s.send('turn/start', {'threadId': thread, 'input': long_task})
    started = s.wait(lambda f: f.get('method') == 'turn/started') or {}
    turn_id = started.get('params', {}).get('turn', {}).get('id', 'missing')
    s.response(s.send('turn/steer', {'threadId': thread, 'expectedTurnId': 'hoh-stale-turn-id', 'input': text('Stop and reply STEERED.')}))
    s.response(s.send('turn/steer', {'threadId': thread, 'expectedTurnId': turn_id, 'input': text('Stop running the command now and reply exactly STEERED.')}))
    s.wait(turn_done(thread))
    s.save(rec, 'app-server-steer', 'turn/steer with a stale expectedTurnId (must be rejected) and with the active turn id')


def pi_session(argv: list[str], cwd: Path, msgs: list[dict], until: str, abort_on: str | None = None, timeout: float = 120,
               env: dict | None = None, settle: float = 0) -> tuple[Proc, str]:
    """Drive one `pi --mode rpc` process: send msgs, optionally abort on the first `abort_on` frame, stop once
    `until` frames have arrived for every request (responses) or once (events), then wait `settle` seconds."""
    p = Proc(argv, cwd, env)
    want = len(msgs) if until == 'response' else 1
    p.write(b''.join(json.dumps(m).encode() + b'\n' for m in msgs))
    aborted = False
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline and p.pump(1.0):
        fs = p.frames()
        if abort_on and not aborted and typed(fs, abort_on):
            p.write(json.dumps({'id': 'a1', 'type': 'abort'}).encode() + b'\n')
            aborted = True
        if len(typed(fs, until)) >= want:
            break
    end = time.monotonic() + settle
    while time.monotonic() < end and p.pump(end - time.monotonic()):
        pass
    return p, p.stop(grace=20)


class LegacyPiRefused(RuntimeError):
    pass


LEGACY_PI_REFUSAL = ("the legacy pi cases start pi through the user's launcher, which exports PI_MANAGED_INSTALL_ROOT and so makes "
                     "pi clean the managed install's staging under its update lock (docs/adr/ADR-043.md CR049-104, T11S1B-102); "
                     'they stay disabled until they run the package entry the way --cases does: record pi with --cases '
                     'rpc-read-file-success')


def refuse_legacy_pi(*_) -> NoReturn:
    """The legacy pi version probe, hash probe and cases: refused before anything is started."""
    raise LegacyPiRefused(LEGACY_PI_REFUSAL)


def pi(rec: Recording) -> None:
    refuse_legacy_pi()  # what follows is the legacy case list, kept for the port to the package entry
    help_file(rec, 'help.txt', ['pi', '--help'])
    cwd = workdir()
    argv = ['pi', '--mode', 'rpc', '--session-dir', str(cwd / 'pi-sessions')]
    shown = ['pi', '--mode', 'rpc', '--session-dir', '<temp>/pi-sessions']
    prompt = f'Reply with exactly {TOKEN} and nothing else.'
    # Failure without any provider, reproducible regardless of the operator's setup: empty agent dir, no key variables.
    bare = {k: v for k, v in ENV.items() if not k.endswith(('_API_KEY', '_AUTH_TOKEN', '_OAUTH_TOKEN'))}
    bare |= {'PI_CODING_AGENT_DIR': str(cwd / 'empty-agent-dir'), 'PI_OFFLINE': '1'}
    p, how = pi_session(argv, cwd, [{'id': 's1', 'type': 'get_state'}, {'id': 'p1', 'type': 'prompt', 'message': prompt}],
                        until='response', env=bare, settle=8)
    rec.save('rpc-no-provider', shown, p.sent, p.out, p.err, p.returncode,
             'empty PI_CODING_AGENT_DIR, no provider key variables, PI_OFFLINE=1: get_state then prompt',
             {'env_overrides': ['PI_CODING_AGENT_DIR=<temp>/empty-agent-dir', 'PI_OFFLINE=1', 'provider key variables removed']}, stop=how)
    p, how = pi_session(argv, cwd, [{'id': 'm1', 'type': 'set_model', 'provider': 'hoh-invalid-provider', 'modelId': 'hoh-invalid-model'}],
                        until='response', settle=5)
    rec.save('rpc-invalid-model', shown, p.sent, p.out, p.err, p.returncode, 'set_model with an unknown provider/model', stop=how)
    p, how = pi_session(argv, cwd, [{'id': 's1', 'type': 'get_state'}, {'id': 'p1', 'type': 'prompt', 'message': prompt}], until='agent_settled')
    fs = p.frames()
    if pi_response(fs, 'p1').get('success') is False:
        rec.auth = 'BLOCKED_AUTH'
        rec.fail('auth', 'BLOCKED_AUTH: no provider configured; the live cases cannot be recorded')
        return
    rec.save('rpc-prompt', shown, p.sent, p.out, p.err, p.returncode, 'get_state then one prompt until agent_settled', stop=how)
    session_id = pi_response(fs, 's1').get('data', {}).get('sessionId')
    if not session_id:
        rec.fail('rpc-prompt', 'get_state returned no sessionId; the remaining cases need it')
        return
    rec.ctx['session_id'] = session_id
    rec.auth = 'AUTHENTICATED (live turn recorded)'
    argv2 = argv + ['--session-id', session_id]
    shown2 = shown + ['--session-id', '<session id of rpc-prompt>']
    p, how = pi_session(argv2, cwd, [{'id': 's2', 'type': 'get_state'},
                                     {'id': 'p2', 'type': 'prompt', 'message': 'Repeat the exact token you replied with in the previous turn, and nothing else.'}],
                        until='agent_settled')
    rec.save('rpc-resume', shown2, p.sent, p.out, p.err, p.returncode, 'new process with the same --session-dir and --session-id',
             {'resumed_session_id': session_id}, stop=how)
    p, how = pi_session(argv2, cwd, [{'id': 'p3', 'type': 'prompt', 'message': 'Count from 1 to 400, one number per line, with no other text.'}],
                        until='agent_settled', abort_on='message_update')
    rec.save('rpc-abort', shown2, p.sent, p.out, p.err, p.returncode, 'abort command sent on the first message_update',
             {'assistant_stop_reasons': [m.get('stopReason') for m in pi_assistant(p.frames())]}, stop=how)


# --- provenance and manifest ------------------------------------------------------------------------------

def tree_sha256(root: Path) -> str:
    """sha256 over the sorted lines '<relative path> <sha256 of file>\\n' of every file under root."""
    lines = sorted(f'{f.relative_to(root).as_posix()} {sha256(f.read_bytes())}\n' for f in root.rglob('*') if f.is_file())
    return sha256(''.join(lines).encode())


def binaries(name: str) -> dict:
    if name == 'pi':  # its package hash needed `pi --version` through the launcher; --cases uses pi_identity()
        refuse_legacy_pi()
    wrapper = Path(shutil.which(name) or '').resolve()
    info = {'entry_path': str(wrapper), 'entry_sha256': sha256(wrapper.read_bytes()) if wrapper.is_file() else None}
    if name == 'codex':  # the npm entry is a JS wrapper; the protocol is implemented by the vendored native binary
        native = sorted(wrapper.parent.parent.glob('node_modules/@openai/codex-*/vendor/*/bin/codex'))
        if native:
            info |= {'native_path': str(native[0]), 'native_sha256': sha256(native[0].read_bytes())}
    return info


INSTALLED_VERSION = {'claude': lambda: first_line(['claude', '--version']).split()[0],
                     'codex': lambda: first_line(['codex', '--version']).split()[-1],
                     'pi': refuse_legacy_pi}
HELP = {'claude': ('help.txt', ['claude', '--help']), 'codex': ('help-exec.txt', ['codex', 'exec', '--help']), 'pi': ('help.txt', ['pi', '--help'])}
AGENTS = {'claude': claude, 'codex': codex, 'pi': pi}


def record(agent: str, root: Path = HERE) -> Path:
    """Record one agent into staging and publish it; raises RecordingFailed and leaves the published fixtures alone otherwise."""
    previous = install_termination_handlers()  # SIGTERM/SIGHUP raise Terminated so children are stopped (M0R4-01)
    rec = None
    version = '?'
    try:  # one cleanup for the whole lifecycle, version and provenance probes included (M0R8-01)
        version = INSTALLED_VERSION[agent]()
        before = binaries(agent)
        started = now()
        rec = Recording(agent, version, root)
        AGENTS[agent](rec)
        if INSTALLED_VERSION[agent]() != version or binaries(agent) != before:
            rec.fail('provenance', 'the installed binary changed during the recording')
        name, argv = HELP[agent]
        help_bytes = (rec.dir / name).read_bytes()
        rec.publish({'cli_version': version, 'auth': rec.auth, 'recording_started_at': started, 'recorded_at': now(),
                     'help_argv': argv, 'help_sha256': sha256(help_bytes), **before})
        return rec.final
    except BaseException as exc:
        stop_all()
        where = rec.abandon() if rec is not None else 'nothing staged yet'
        if isinstance(exc, (KeyboardInterrupt, SystemExit, Terminated)):
            raise
        detail = str(exc) if isinstance(exc, RecordingFailed) else f'{type(exc).__name__}: {exc}'
        raise RecordingFailed(f'{agent} {version}: {detail}; published fixtures unchanged; staging kept at {where}') from exc
    finally:
        try:
            stop_all()  # children first, then their directories
        finally:
            restore_handlers(previous)
            if LIVE:  # a child we could not confirm gone may still use them (M0R7-02)
                print('warning: keeping temporary directories of children that could not be stopped: '
                      + ', '.join(map(str, TEMP_DIRS)), file=sys.stderr)
                TEMP_DIRS.clear()
            while TEMP_DIRS:
                shutil.rmtree(TEMP_DIRS.pop(), ignore_errors=True)


def write_manifest(root: Path = HERE) -> None:
    """One entry per published (agent, version), built from what is on disk: provenance.json written when that
    directory was recorded, or for older directories without one, the provenance the previous manifest recorded.
    Nothing is re-measured here, so an entry never pairs old fixtures with a newer binary (M0R3-02)."""
    path = root / 'compat-manifest.json'
    try:
        previous = json.loads(path.read_text()).get('agents', {}) if path.exists() else {}
    except ValueError:  # truncated by an interrupted write before writes became atomic (M0R4-03)
        print(f'warning: {path} is not valid JSON; rebuilding it from provenance.json files only', file=sys.stderr)
        previous = {}
    # Only the agents' directories: `_provider-faults/`, `_snapshot-probes/` and the family table's `families/` are not
    # a CLI version's recordings (S2-b3).
    agent_dirs = sorted(p for p in root.iterdir() if p.is_dir() and p.name in AGENTS)
    for agent_dir in agent_dirs:
        recover(agent_dir)  # an interrupted publish must not hide its version (M0R4-02)
    agents: dict[str, dict] = {}
    for agent_dir in agent_dirs:
        name = agent_dir.name
        for version_dir in sorted(p for p in agent_dir.iterdir() if p.is_dir() and not p.name.startswith('.')):
            cases = {}
            for meta in sorted(version_dir.glob('*/meta.json')):
                m = json.loads(meta.read_text())
                cases[meta.parent.name] = {'valid': m['valid'], 'files': {f.name: sha256(f.read_bytes()) for f in sorted(meta.parent.iterdir())}}
            prov_file = version_dir / 'provenance.json'
            if prov_file.exists():
                prov = json.loads(prov_file.read_text())
            else:
                prov = {k: v for k, v in previous.get(name, {}).get(version_dir.name, {}).items() if k not in ('cases', 'app_server_schema_tree_sha256')}
                prov = prov or {'cli_version': version_dir.name, 'auth': 'UNKNOWN', 'binary': 'not recorded'}
            entry = {**prov, 'cli_version': version_dir.name, 'cases': cases}
            if (version_dir / 'app-server-schema').is_dir():
                entry['app_server_schema_tree_sha256'] = tree_sha256(version_dir / 'app-server-schema')
            agents.setdefault(name, {})[version_dir.name] = entry
    manifest = {'schema_version': '1.3', 'recorded_at': now(), 'recorder': 'tests/fixtures/protocol/record.py',
                'hash_algorithms': {'tree_sha256': tree_sha256.__doc__, 'files': 'sha256 of the raw file bytes'}, 'agents': agents}
    tmp = path.with_name(f'.{path.name}.{os.getpid()}.tmp')
    tmp.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + '\n')
    os.replace(tmp, path)


# --- selected cases: how each agent is started (M4-T11 S1-b) --------------------------------------------------------

def file_sha256(path: Path | str) -> str:
    return sha256(Path(path).read_bytes())


def package_tree_sha256(pkg: Path) -> str:
    """binaries()'s package hash: every file of the package, its own node_modules left out."""
    files = [f for f in pkg.rglob('*') if f.is_file() and 'node_modules' not in f.relative_to(pkg).parts]
    return sha256(''.join(sorted(f'{f.relative_to(pkg).as_posix()} {sha256(f.read_bytes())}\n' for f in files)).encode())


def claude_case_env(base: dict[str, str]) -> dict[str, str]:
    """Claude's own switches against updating itself (official setup docs; both literals are in the binary): no
    background update and no update path at all while the recording runs."""
    return dict(base) | {'DISABLE_AUTOUPDATER': '1', 'DISABLE_UPDATES': '1'}


# --- the agent snapshot C' (docs/adr/ADR-045.md decision 2): one resolution for both recorders ----------------------

SNAPSHOT_TAIL = '/usr/bin:/bin'
SWITCHES = {'DISABLE_AUTOUPDATER': '1', 'DISABLE_UPDATES': '1'}  # the E-probe update switches (decision 2)


class SnapshotRefused(RuntimeError):
    """The agent snapshot does not verify OK (NOT_REGISTERED or MODIFIED), or changed during the run."""


class Snapshot:
    """A registered agent snapshot: verified OK on construction, every agent resolved from its snapshot.json. Its use
    lock -- agent_snapshot's own LOCK_SH on <root>/.locks/<snapshot_id>.lock, <root> the realpath of the snapshot's
    parent and the verified snapshot its child -- is taken before that pre-verify and held until close(), after the
    last post-verify (check()): a delete is refused meanwhile, and a snapshot a delete holds is refused at once
    (ADR-045 decision 2 (3); S2B2-FIX1-2). The lock's descriptor is O_CLOEXEC: no recorded child inherits it."""

    def __init__(self, path: Path | str):
        self._held = contextlib.ExitStack()
        try:
            root = self._held.enter_context(agent_snapshot._use_lock(Path(path)))
            res, reg = agent_snapshot._verified(Path(path), root)
        except agent_snapshot.Blocked as exc:
            self._held.close()
            raise SnapshotRefused(str(exc)) from None
        except BaseException:
            self._held.close()
            raise
        self.locked = True
        self.verified, self.reg, self.path = res, reg, Path(res['path'])

    def close(self) -> None:
        """Release the use lock (after the last post-verify)."""
        self.locked = False
        self._held.close()

    def __enter__(self) -> 'Snapshot':
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    @property
    def env_path(self) -> str:
        return f'{self.path}/bin:{self.path}/node/bin:{SNAPSHOT_TAIL}'

    def launcher(self, agent: str) -> Path:
        return self.path / self.reg['agents'][agent]['launcher_relpath']

    def implementation(self, agent: str) -> Path:
        return self.path / self.reg['agents'][agent]['implementation_relpath']

    def node(self) -> Path:
        return self.path / self.reg['node']['relpath']

    def version(self, agent: str) -> str:
        return self.reg['agents'][agent]['semver']

    def version_line(self, agent: str) -> str:
        return self.reg['agents'][agent]['version_line']

    def identity(self, agent: str) -> dict:
        """The snapshot's identity and the agent's registered copies, hashed now (before == after is required)."""
        a = self.reg['agents'][agent]
        return {'agent_snapshot': {k: self.verified[k] for k in ('path', 'snapshot_id', 'closure_sha256', 'snapshot_json_sha256')},
                'launcher_relpath': a['launcher_relpath'], 'launcher_sha256': file_sha256(self.launcher(agent)),
                'implementation_relpath': a['implementation_relpath'],
                'implementation_sha256': file_sha256(self.implementation(agent)),
                'node_relpath': self.reg['node']['relpath'], 'node_sha256': file_sha256(self.node())}

    def check(self) -> None:
        """verify again, still under the use lock: still OK and still the same registration."""
        if not self.locked:
            raise SnapshotRefused(f'agent snapshot {self.path}: its use lock was released before this post-verify')
        res = agent_snapshot.verify(self.path)
        if res['result'] != 'OK' or any(res[k] != self.verified[k] for k in ('snapshot_id', 'closure_sha256', 'snapshot_json_sha256')):
            raise SnapshotRefused(f'agent snapshot {self.path} changed: verify {res["result"]} {res["closure_sha256"]}: {res["detail"]}')


SNAPSHOT: Snapshot | None = None  # set by use_snapshot() when --cases records a snapshot's copies (S2-b3)


def use_snapshot(snapshot: Snapshot) -> None:
    """Record `snapshot`'s copies: every child of this run gets its PATH (<C'>/bin:<C'>/node/bin:/usr/bin:/bin), so no
    probe, case or helper can find a launcher of the user's installation; the rest of ENV (HOME and the logins S1-b's
    cases use) is unchanged."""
    global SNAPSHOT
    SNAPSHOT = snapshot
    ENV['PATH'] = snapshot.env_path


def pi_user_agent_dir(env: dict[str, str]) -> Path:
    """The user's Pi agent dir where Pi itself looks by default, $HOME/.pi/agent (pi-coding-agent dist/config.js
    getHomeAgentDir): the directory S1-b found from the managed launcher's location, found here without any launcher.
    Only its settings.json defaults are read and its auth.json is bound read-only, as in S1-b."""
    home = env.get('HOME')
    if not home:
        raise RuntimeError('HOME is not set: the user\'s Pi agent dir cannot be found')
    return Path(home) / '.pi' / 'agent'


class Launch:
    """How the --cases path starts one agent's children; legacy record() keeps its own probes. With an agent snapshot
    (SNAPSHOT) argv[0] is the registered copy in C' and the version and identity are the snapshot's; nothing else of
    how the agent is started changes."""
    agent = ''
    helps: tuple = ()

    def __init__(self) -> None:
        self.env = dict(ENV)
        self.problems: list[str] = []
        self.case_flags: dict[str, list[str]] = {}  # a Pi case's own flags, by case

    def command(self) -> str:
        """argv[0]: the registered copy in the agent snapshot, else the name on PATH (S1-b)."""
        return str(SNAPSHOT.launcher(self.agent)) if SNAPSHOT is not None else self.agent

    def argv(self, args: list[str]) -> list[str]:
        return [self.command(), *args]

    def run(self, args: list[str], stdin: bytes = b'', cwd: Path | None = None, timeout: float = 60) -> tuple[bytes, bytes, int | None, str]:
        return run(self.argv(args), stdin, cwd or Path(tempfile.gettempdir()), timeout=timeout, env=self.env, descendant_grace=1)

    def identity(self) -> dict:
        if SNAPSHOT is not None:  # the snapshot binding and the copies' hashes; entry_* is what ran (claude's literals)
            launcher = SNAPSHOT.launcher(self.agent)
            return SNAPSHOT.identity(self.agent) | {'entry_path': str(launcher), 'entry_sha256': file_sha256(launcher)}
        return binaries(self.agent)  # file hashes only for claude and codex

    def version(self) -> str:
        """The installed version; with an agent snapshot, the copy's --version must print the registered version line
        (exit 0) and the version is the registered semver."""
        out, err, rc, how = self.run(['--version'])
        lines = out.decode('utf-8', 'replace').strip().splitlines()
        line = lines[0].strip() if lines else 'unknown'
        if SNAPSHOT is None:
            return self.parse_version(line)
        if rc != 0 or line != SNAPSHOT.version_line(self.agent):
            raise RecordingFailed(f'{self.command()} --version exited {rc} ({how}) printing {line!r}; the snapshot registers '
                                  f'{SNAPSHOT.version_line(self.agent)!r}')
        return SNAPSHOT.version(self.agent)

    def parse_version(self, line: str) -> str:
        return line

    def help_hashes(self, into: Path | None) -> dict[str, str]:
        """Each help output's SHA-256; written into `into` (the staging directory) the first time."""
        hashes = {}
        for name, args in self.helps:
            data = self.run(args)[0]
            if into is not None:
                (into / name).write_bytes(data)
            hashes[name] = sha256(data)
        return hashes

    def prepare(self, rec: 'Recording') -> bool:
        """Probes before any model turn; False when the cases must not run (the reason is in rec.problems)."""
        return True

    def provenance(self) -> dict:
        return {}

    def entry_text(self, on_path: str) -> str:
        return (f"<C'>/{SNAPSHOT.reg['agents'][self.agent]['launcher_relpath']}: the agent snapshot's registered copy "
                f"{SNAPSHOT.verified['snapshot_id']} with PATH=<C'>/bin:<C'>/node/bin:{SNAPSHOT_TAIL}; the user's login "
                'and HOME as in S1-b') if SNAPSHOT is not None else on_path

    def shown(self, args: list[str]) -> list[str]:
        return self.argv(args)


class ClaudeLaunch(Launch):
    agent = 'claude'
    helps = (('help.txt', ['--help']),)

    def __init__(self) -> None:
        super().__init__()
        self.env = claude_case_env(ENV)

    def parse_version(self, line: str) -> str:
        return line.split()[0]

    def provenance(self) -> dict:
        return {'entry': self.entry_text('claude on PATH'), 'env_set': {'DISABLE_AUTOUPDATER': '1', 'DISABLE_UPDATES': '1'},
                'updater': 'disabled for every claude child of this recording (version, help, case)'}


class CodexLaunch(Launch):
    agent = 'codex'
    helps = (('help.txt', ['--help']), ('help-exec.txt', ['exec', '--help']), ('help-app-server.txt', ['app-server', '--help']))

    def parse_version(self, line: str) -> str:
        return line.split()[-1]

    def prepare(self, rec: 'Recording') -> bool:
        out, err, rc, _ = self.run(['app-server', 'generate-json-schema', '--out', str(rec.dir / 'app-server-schema')], cwd=rec.dir, timeout=120)
        if rc != 0:
            raise RuntimeError(f'codex app-server generate-json-schema exited {rc}: {err.decode("utf-8", "replace")[-500:]}')
        out, err, rc, _ = self.run(['login', 'status'], cwd=rec.dir)
        rec.auth = 'AUTHENTICATED' if rc == 0 else 'BLOCKED_AUTH'
        if write_auth_status(rec, {'checked_at': now(), 'command': ['codex', 'login', 'status'], 'exit_code': rc,
                                   'output': (out + err).decode('utf-8', 'replace').strip(), 'state': rec.auth}) is None:
            return False
        if rc != 0:
            rec.fail('auth', 'BLOCKED_AUTH: codex login status failed; no turn was started')
        return rc == 0

    def provenance(self) -> dict:
        return {'entry': self.entry_text('codex on PATH') + ' (npm codex.js execve of the vendored native binary)', 'env_set': {}}


# Pi in a private mount namespace (docs/adr/ADR-043.md CR049-104, .hoh-dev/self-tests/m4t11/s1b-launch-plan.md): the
# user's auth.json is bound read-only onto the task's own agent dir (proper-lockfile then locks next to that mount
# point, not in ~/.pi) and ~/.pi itself is read-only, so nothing a Pi child does can write the user's credentials,
# install lock or staging. setpriv returns to the caller's uid, with no_new_privs, before anything of Pi runs.
PI_NAMESPACE = ('set -e; mount --bind "$1" "$2"; mount -o remount,bind,ro "$2"; mount --bind "$3" "$3"; '
                'mount -o remount,bind,ro "$3"; uid=$4; gid=$5; n=$6; shift 6; '
                'while [ "$n" -gt 0 ]; do mount --bind "$1" "$1"; mount -o remount,bind,ro "$1"; shift; n=$((n - 1)); done; '
                'exec setpriv --reuid="$uid" --regid="$gid" --init-groups --no-new-privs -- "$@"')
# Runs as the caller inside that namespace: writes what it sees (pid, its real/effective/saved ids, effective
# capabilities, no_new_privs, the watched mounts' options, the environment's names), then replaces itself (same pid)
# with Pi's entry under exactly the environment the recorder wrote.
PI_HELPER = r'''import json, os, sys
spec_file, report_file, *argv = sys.argv[1:]
with open(spec_file) as f:
    spec = json.load(f)
mounts = {}
with open('/proc/self/mountinfo') as f:
    for line in f:
        fields = line.split()
        if fields[4] in spec['watch']:
            mounts[fields[4]] = fields[5]
status = {}
with open('/proc/self/status') as f:
    for line in f:
        key, _, value = line.partition(':')
        status[key] = value.strip()
report = {'pid': os.getpid(), 'uid': os.getuid(), 'gid': os.getgid(), 'resuid': list(os.getresuid()), 'resgid': list(os.getresgid()),
          'cap_eff': status.get('CapEff'), 'no_new_privs': int(status.get('NoNewPrivs', '-1')), 'argv': argv,
          'env_names': sorted(spec['env']), 'mounts': {path: mounts.get(path) for path in spec['watch']}}
with open(report_file, 'w') as f:
    json.dump(report, f)
os.execve(argv[0], argv, spec['env'])
'''
PI_VERSION_CHARS = set('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._+-')
PI_AUTH_EXIT = {0: 'ready', 1: 'not_ready', 2: 'invalid'}  # `pi auth --help`: "Print ready, not_ready, or invalid; exit with 0, 1, or 2"


class PiIsolationError(RuntimeError):
    """A pi child whose isolation is not proven: its report is missing, unreadable or shows a problem. The help and
    the recording are then BLOCKED (ADR-043 CR049-104); raised at once, so no further pi child starts (T11S1B-100)."""


class PiProbeError(RuntimeError):
    """A pi probe (version, help, auth check) that did not give its documented answer: never read as a version or an
    authentication state (T11S1B-100)."""


def pi_entry(link: Path) -> tuple[Path, Path, str, Path]:
    """What the managed launcher at `link` would exec, read without running it (the launcher script's own steps):
    the launcher's real path, the package entry, the current version and the package directory."""
    launcher = Path(link).resolve()
    install = launcher.parent.parent / 'install'
    try:
        lines = (install / 'current-version').read_text().splitlines()
    except OSError as exc:
        raise RuntimeError(f'cannot read the managed pi version: {exc}') from exc
    version = lines[0].strip() if lines else ''
    if not version or version in ('.', '..') or not set(version) <= PI_VERSION_CHARS:
        raise RuntimeError(f'invalid managed pi version {version!r} in {install / "current-version"}')
    bin_ = install / 'releases' / version / 'node_modules/.bin/pi'
    if not bin_.is_file():
        raise RuntimeError(f'managed pi executable missing: {bin_}')
    entry = bin_.resolve()
    return launcher, entry, version, entry.parents[2]


def pi_identity(launcher: Path, package: Path, entry: Path, node: str, release: str) -> dict:
    """The managed launcher (hashed, never run), the release package, the entry that runs and the node that runs it."""
    return {'entry_path': str(launcher), 'entry_sha256': file_sha256(launcher), 'package_path': str(package),
            'package_tree_sha256': package_tree_sha256(package), 'executed_entry_path': str(entry),
            'executed_entry_sha256': file_sha256(entry), 'node_path': node, 'node_sha256': file_sha256(node), 'release': release}


class PiIsolation:
    """The task-own directories, environment and argv of every Pi child: `task` holds the agent dir (with the empty
    auth.json mount point when the user's auth file is bound), TMPDIR, the environment file (0600) and one report per
    child, numbered in start order. `readonly` are further directories the namespace binds read-only onto themselves
    (the agent snapshot C' a recording runs, S2B3-R-101); every child reports their mounts too."""

    def __init__(self, task: Path, entry: Path, node: str, auth_source: Path | None, pi_home: Path, base: dict[str, str],
                 readonly: tuple[Path, ...] = ()):
        self.task, self.entry, self.node, self.auth_source, self.pi_home = task, entry, node, auth_source, pi_home
        self.readonly = tuple(readonly)
        self.agent_dir = task / 'pi-agent'
        self.agent_dir.mkdir(mode=0o700)
        self.auth_target: Path | None = None
        if auth_source is not None:
            self.auth_target = self.agent_dir / 'auth.json'
            self.auth_target.touch()  # a mount point for the user's file: never a copy, never read by the recorder
        (task / 'tmp').mkdir()
        (task / 'reports').mkdir()
        self.inherited = sorted(k for k in base if k.startswith('PI_'))  # PI_MANAGED_INSTALL_ROOT among them, if set
        self.env = {k: v for k, v in base.items() if not k.startswith('PI_')} | {
            'PI_CODING_AGENT_DIR': str(self.agent_dir), 'TMPDIR': str(task / 'tmp'),
            'PI_SKIP_VERSION_CHECK': '1', 'PI_OFFLINE': '1', 'PI_TELEMETRY': '0'}
        self.watched = ([str(self.auth_target)] if self.auth_target else []) + [str(pi_home)] + [str(d) for d in self.readonly]
        self.spec = task / 'pi-env.json'
        with os.fdopen(os.open(self.spec, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w') as f:
            json.dump({'env': self.env, 'watch': self.watched}, f)
        self.count = 0
        self.last_report: Path | None = None

    def report_path(self, n: int) -> Path:
        return self.task / 'reports' / f'{n:03d}.json'

    def helper(self, args: list[str]) -> list[str]:
        """One more child: the helper, which writes its report and then execs the entry with `args`."""
        self.count += 1
        self.last_report = self.report_path(self.count)
        return [sys.executable, '-I', '-c', PI_HELPER, str(self.spec), str(self.last_report), self.node, str(self.entry), *args]

    def argv(self, args: list[str]) -> list[str]:
        if self.auth_target is None:
            raise ValueError('no auth file to bind: use local() inside a namespace that already made pi_home read-only')
        inner = self.helper(args)
        return ['sudo', '-n', 'unshare', '--mount', '--propagation', 'private', '--', 'sh', '-c', PI_NAMESPACE, 'sh',
                str(self.auth_source), str(self.auth_target), str(self.pi_home), str(os.getuid()), str(os.getgid()),
                str(len(self.readonly)), *map(str, self.readonly), *inner]

    def local(self, args: list[str]) -> list[str]:
        """For a caller already inside a namespace that made pi_home read-only (record_faults.py's): no sudo, the same
        helper and entry, with no_new_privs."""
        return ['setpriv', '--no-new-privs', '--', *self.helper(args)]

    def reports(self) -> list[dict]:
        return [json.loads(p.read_text()) for p in sorted((self.task / 'reports').glob('*.json'))]

    def provenance(self) -> dict:
        bound = ['auth.json', *map(str, (self.pi_home, *self.readonly))]
        return {'executed': [self.node, str(self.entry)], 'launcher_run': False, 'env_removed': self.inherited,
                'env_set': {'PI_CODING_AGENT_DIR': '<task>/pi-agent', 'TMPDIR': '<task>/tmp', 'PI_SKIP_VERSION_CHECK': '1',
                            'PI_OFFLINE': '1', 'PI_TELEMETRY': '0'},
                'agent_dir': {'auth.json': f'read-only bind mount of {self.auth_source}; not copied, never read by the recorder'},
                'namespace': f'sudo -n unshare --mount --propagation private; {", ".join(bound[:-1])} and {bound[-1]} '
                             'bind-mounted read-only; '
                             'setpriv back to the caller with no_new_privs; every child reports its ids, effective capabilities, '
                             'no_new_privs, mounts and environment names',
                'children': [{k: r.get(k) for k in ('uid', 'resuid', 'resgid', 'cap_eff', 'no_new_privs', 'argv', 'mounts')}
                             | {'PI_MANAGED_INSTALL_ROOT_in_env': 'PI_MANAGED_INSTALL_ROOT' in r.get('env_names', [])}
                             for r in self.reports()]}


def pi_isolation_problems(report: dict, uid: int, watched: list[str], gid: int) -> list[str]:
    out: list[str] = []
    expect(out, report.get('uid') == uid, f'pi ran as uid {report.get("uid")}, expected {uid}')
    expect(out, report.get('resuid') == [uid] * 3, f'pi ran with real/effective/saved uids {report.get("resuid")}, expected {uid} for all')
    expect(out, report.get('resgid') == [gid] * 3, f'pi ran with real/effective/saved gids {report.get("resgid")}, expected {gid} for all')
    try:
        caps = int(str(report.get('cap_eff')), 16)
    except ValueError:
        caps = None
    expect(out, caps == 0, f'pi ran with effective capabilities {report.get("cap_eff")}, expected none')
    expect(out, report.get('no_new_privs') == 1, f'pi ran without no_new_privs ({report.get("no_new_privs")})')
    expect(out, 'PI_MANAGED_INSTALL_ROOT' not in report.get('env_names', []), 'PI_MANAGED_INSTALL_ROOT is in the final entry environment')
    for path in watched:
        opts = (report.get('mounts') or {}).get(path)
        expect(out, bool(opts) and 'ro' in str(opts).split(','), f'{path} is not mounted read-only for pi ({opts})')
    return out


def pi_reports_checked(iso: PiIsolation, checked: list[dict]) -> None:
    """Every child `iso` started wrote its own report and no other report is there; each new report is appended to
    `checked` and judged. The first gap, unreadable report or problem raises PiIsolationError (T11S1B-100)."""
    expected = [iso.report_path(n) for n in range(1, iso.count + 1)]
    stray = sorted(p.name for p in (iso.task / 'reports').iterdir() if p not in expected)
    if stray:
        raise PiIsolationError(f'pi isolation unproven: reports no child of this run wrote: {stray}')
    for path in expected[len(checked):]:
        try:
            report = json.loads(path.read_text())
            if not isinstance(report, dict):
                raise ValueError('not an object')
        except (OSError, ValueError) as exc:
            raise PiIsolationError(f'pi child {path.stem} left no readable isolation report ({type(exc).__name__}): its namespace or '
                                   'helper did not run as set up; no further pi child is started (ADR-043 CR049-104)') from exc
        checked.append(report)
        problems = pi_isolation_problems(report, os.getuid(), iso.watched, os.getgid())
        if problems:
            raise PiIsolationError(f'pi child {path.stem}: ' + '; '.join(problems) + ' (ADR-043 CR049-104)')


def final_environ(pid: int, node: str) -> dict | None:
    """The running entry's own environment names, read from the kernel once the helper has exec'd node (same pid)."""
    try:
        if Path(os.readlink(f'/proc/{pid}/exe')).resolve() != Path(node).resolve():
            return None
        names = sorted(e.split(b'=', 1)[0].decode('utf-8', 'replace') for e in Path(f'/proc/{pid}/environ').read_bytes().split(b'\0') if e)
    except OSError:
        return None
    return {'pid': pid, 'exe': str(Path(node).resolve()), 'env_names': names, 'PI_MANAGED_INSTALL_ROOT_in_env': 'PI_MANAGED_INSTALL_ROOT' in names}


def pi_entry_observation(pid: int, node: str, cgroup: Path) -> dict | None:
    """final_environ() of the running entry and whether it runs inside the case's scope, so the scope's cleanup covers
    it (T11S1B-103); None until the helper has exec'd node."""
    seen = final_environ(pid, node)
    return None if seen is None else seen | {'in_case_cgroup': pid in members(cgroup)}


class PiLaunch(Launch):
    agent = 'pi'
    helps = (('help.txt', ['--help']),)

    def __init__(self) -> None:
        super().__init__()
        self.checked: list[dict] = []
        if SNAPSHOT is not None:  # the registered copies; never pi_entry(), which reads ~/.pi/agent/install
            self.launcher, entry, self.release = SNAPSHOT.launcher('pi'), SNAPSHOT.implementation('pi'), SNAPSHOT.version('pi')
            self.package, node = entry.parents[2], str(SNAPSHOT.node())
            agent = pi_user_agent_dir(ENV)
        else:
            link = shutil.which('pi', path=ENV.get('PATH'))
            node = shutil.which('node', path=ENV.get('PATH'))  # what the launcher's `#!/usr/bin/env node` would find
            if not link or not node:
                raise RuntimeError('pi or node is not on PATH')
            self.launcher, entry, self.release, self.package = pi_entry(Path(link))
            node = str(Path(node).resolve())
            agent = self.launcher.parent.parent
        self.agent_dir = agent
        settings = json.loads((agent / 'settings.json').read_text())  # only the three defaults below are used
        self.model = {k: settings.get(k) for k in ('defaultProvider', 'defaultModel', 'defaultThinkingLevel')}
        if not all(isinstance(v, str) and v for v in self.model.values()):
            raise RuntimeError(f'pi settings name no default provider, model and thinking level: {sorted(self.model)}')
        self.iso = PiIsolation(tempdir('hoh-pi-task-').resolve(), entry, node, agent / 'auth.json', agent.parent, ENV,
                               readonly=(SNAPSHOT.path,) if SNAPSHOT is not None else ())  # S2B3-R-101: the C' read-only too

    def argv(self, args: list[str]) -> list[str]:
        return self.iso.argv(args)

    def run(self, args, stdin=b'', cwd=None, timeout=60, ok=(0,)):
        """One pi probe: its isolation report is checked first, then an exit code outside `ok` is a probe error."""
        out, err, rc, how = super().run(args, stdin, cwd or self.iso.task, timeout)
        self.check()
        if rc not in ok:
            raise PiProbeError(f'pi probe {" ".join(args[:2])} exited {rc} ({how}): {err.decode("utf-8", "replace").strip()[-300:]}')
        return out, err, rc, how

    def check(self) -> None:
        pi_reports_checked(self.iso, self.checked)

    def version(self) -> str:
        """The entry's own --version, which must be the release the launcher would run."""
        lines = self.run(['--version'])[0].decode('utf-8', 'replace').strip().splitlines()
        version = lines[0].strip() if lines else ''
        if version != self.release or (SNAPSHOT is not None and version != SNAPSHOT.version_line('pi')):
            raise PiProbeError(f'pi --version printed {version!r}, but the resolved release is {self.release!r}')
        return version

    def identity(self) -> dict:
        ident = pi_identity(self.launcher, self.package, self.iso.entry, self.iso.node, self.release)
        return SNAPSHOT.identity('pi') | ident if SNAPSHOT is not None else ident

    def shown(self, args: list[str]) -> list[str]:
        return ['<node>', '<pi-coding-agent>/dist/bundle/cli.js', *args]

    def flags(self) -> list[str]:
        return ['--provider', self.model['defaultProvider'], '--model', self.model['defaultModel'], '--thinking', self.model['defaultThinkingLevel']]

    def prepare(self, rec: 'Recording') -> bool:
        """The gate before any turn: Pi's own read-only auth check (no lock, no write, no refresh, no credential
        printed), isolated like every child, must report an API key, which no turn refreshes or rewrites. Only its
        documented answers count, a ready, not_ready or invalid status with exit code 0, 1 or 2; anything else is a
        probe error, not an authentication state (T11S1B-100). A value of the answer is printed only when the record
        kept it (S2B5-R-200)."""
        command = pi_auth_args(self.model['defaultProvider'])
        out, err, rc, _ = self.run(command, ok=tuple(PI_AUTH_EXIT))
        try:
            result = json.loads(out.decode('utf-8', 'replace').strip().splitlines()[-1])
        except (ValueError, IndexError):
            result = None
        status = result.get('status') if isinstance(result, dict) else None
        if status != PI_AUTH_EXIT[rc]:
            said = f'status {status!r}' if status in PI_AUTH_EXIT.values() else 'none of its documented statuses'
            raise PiProbeError(f'pi auth check exited {rc} with {said}, not its documented answer {PI_AUTH_EXIT[rc]!r}')
        ready = status == 'ready' and result.get('authType') == 'api_key'
        rec.auth = 'AUTHENTICATED (api_key, read-only check)' if ready else 'BLOCKED_AUTH'
        kept = write_auth_status(rec, {'checked_at': now(), 'command': ['pi', *command], 'exit_code': rc, 'result': result,
                                       'state': rec.auth})
        if kept is None:
            return False
        if not ready:
            rec.fail('auth', f'BLOCKED_AUTH: pi auth check reports {status!r} ({kept["result"].get("authType")!r}); a turn runs only '
                             'with a ready api_key credential')
        return ready

    def provenance(self) -> dict:
        snapshot = {'entry': f"<C'>/{SNAPSHOT.reg['node']['relpath']} <C'>/{SNAPSHOT.reg['agents']['pi']['implementation_relpath']}: "
                             f"the agent snapshot's registered copies {SNAPSHOT.verified['snapshot_id']}, never a launcher; the "
                             "user's agent dir as in S1-b"} if SNAPSHOT is not None else {}
        return self.iso.provenance() | snapshot | {'model_flags': self.flags(), 'model_source': f'{self.agent_dir}/settings.json '
                                                   'defaultProvider/defaultModel/defaultThinkingLevel, read at record time',
                                                   'case_flags': self.case_flags}


PI_READ_ONLY_FLAGS = ['--tools', 'read,grep,find,ls', '--no-mcp', '--no-extensions']  # the product's read-only profile (pi.rs)
PI_BASH_FLAGS = ['--tools', 'bash', '--no-mcp', '--no-extensions']  # the built-in bash tool alone (S2-b5)


# --- selected cases: the turns -----------------------------------------------------------------------------------------

def claude_observed(fs: list[dict]) -> dict:
    init = next((f for f in fs if f.get('type') == 'system' and f.get('subtype') == 'init'), {})
    res = next((f for f in reversed(fs) if f.get('type') == 'result'), {})
    return {'session_id': init.get('session_id'), 'requested_model': init.get('model'),
            'resolved_models': sorted(res.get('modelUsage') or {}) or None, 'usage': res.get('usage'),
            'total_cost_usd': res.get('total_cost_usd'), 'num_turns': res.get('num_turns'),
            'native_retries': len([f for f in fs if f.get('type') == 'system' and f.get('subtype') == 'api_retry'])}


def codex_app_observed(fs: list[dict], sent: list[dict]) -> dict:
    started = reply(fs, sent, 'thread/start').get('result') or {}
    usage = [f['params'].get('tokenUsage') for f in fs if f.get('method') == 'thread/tokenUsage/updated' and isinstance(f.get('params'), dict)]
    done = turns_completed(fs)
    return {'thread_id': (started.get('thread') or {}).get('id'), 'turn_id': done[-1].get('id') if done else None,
            'model': started.get('model'), 'model_provider': started.get('modelProvider'), 'usage': usage[-1] if usage else None,
            'native_retries': len([f for f in fs if f.get('method') == 'error' and (f.get('params') or {}).get('willRetry') is True])}


def codex_exec_observed(fs: list[dict]) -> dict:
    done = typed(fs, 'turn.completed')
    return {'thread_id': next((f.get('thread_id') for f in typed(fs, 'thread.started')), None), 'model': None,
            'model_note': 'exec --json reports no model', 'usage': done[-1].get('usage') if done else None,
            'native_retries': len(typed(fs, 'error'))}


def pi_observed(fs: list[dict]) -> dict:
    state = pi_response(fs, 's1').get('data') or {}
    msgs = pi_assistant(fs)
    final = msgs[-1] if msgs else {}
    return {'session_id': state.get('sessionId'), 'requested_model': state.get('model', {}).get('id') if isinstance(state.get('model'), dict) else None,
            'thinking_level': state.get('thinkingLevel'), 'resolved_provider': final.get('provider'), 'resolved_model': final.get('model'),
            'response_id': final.get('responseId'), 'usage': [m.get('usage') for m in msgs],
            'native_retries': len(typed(fs, 'auto_retry_start'))}


def read_file_extra(name: str, content: str, prompt: str, observed: dict, **more) -> dict:
    return {'file_name': name, 'file_content': content, 'prompt': prompt, 'observed': observed, **more}


def claude_read_file(rec: 'Recording', launch: Launch) -> dict:
    cwd = workdir()
    name, content = read_file_task(cwd)
    return claude_case(rec, launch, 'read-file-success', cwd, name, content, read_file_prompt('claude', name),
                       'one turn: read a file of task-unique content with the Read tool and reply with it')


def claude_thinking_background(rec: 'Recording', launch: Launch) -> dict:
    cwd = workdir()
    name, content = read_file_task(cwd)
    return claude_case(rec, launch, 'thinking-background-success', cwd, name, content, thinking_background_prompt(name),
                       'one turn: work out a count without a tool, print a file of task-unique content with a background Bash command, '
                       'reply with both')


def claude_case(rec: 'Recording', launch: Launch, case: str, cwd: Path, name: str, content: str, prompt: str, notes: str) -> dict:
    """One turn with the product's YOLO argv (crates/hoh-agents/src/claude.rs `argv`), the prompt on stdin."""
    argv = launch.argv(['-p', '--output-format', 'stream-json', '--verbose', '--dangerously-skip-permissions'])
    out, err, rc, how = run(argv, prompt.encode(), cwd, timeout=300, env=launch.env)
    observed = claude_observed(frames(out))
    rec.save(case, argv, prompt.encode(), out, err, rc, notes,
             read_file_extra(name, content, prompt, observed, env_set=launch.provenance()['env_set']), stop=how)
    if observed['session_id']:
        rec.auth = 'AUTHENTICATED (live turn recorded)'
    return observed


def codex_app_read_file(rec: 'Recording', launch: Launch) -> dict:
    cwd = workdir()
    name, content = read_file_task(cwd)
    prompt = read_file_prompt('codex', name)
    s = AppServer(cwd, launch.argv(['app-server']), launch.env)
    s.start()
    thread = s.thread({'approvalPolicy': 'never', 'sandbox': 'danger-full-access'})
    s.send('turn/start', {'threadId': thread, 'input': text(prompt)})
    s.wait(turn_done(thread), timeout=300)
    how = s.p.stop(grace=20)
    observed = codex_app_observed(s.p.frames(), sent_messages(s.p.sent))
    rec.save('app-server-read-file-success', launch.shown(['app-server']), s.p.sent, s.p.out, s.p.err, s.p.returncode,
             'thread/start, then one turn/start: read a file of task-unique content and reply with it, until turn/completed',
             read_file_extra(name, content, prompt, observed), stop=how)
    return observed


def codex_exec_read_file(rec: 'Recording', launch: Launch) -> dict:
    cwd = workdir()
    name, content = read_file_task(cwd)
    prompt = read_file_prompt('codex', name)
    argv = launch.argv(['exec', '--json', '--dangerously-bypass-approvals-and-sandbox', '-'])
    out, err, rc, how = run(argv, prompt.encode(), cwd, timeout=300, env=launch.env)
    observed = codex_exec_observed(frames(out))
    rec.save('exec-read-file-success', argv, prompt.encode(), out, err, rc, 'one exec turn: read a file of task-unique content and reply with it',
             read_file_extra(name, content, prompt, observed), stop=how)
    return observed


CASE_STOP_GRACE = 20  # seconds a pi case child gets to end by itself once its input is closed


def pi_read_file(rec: 'Recording', launch: PiLaunch) -> dict:
    cwd = workdir()
    name, content = read_file_task(cwd)
    return pi_case(rec, launch, 'rpc-read-file-success', PI_READ_ONLY_FLAGS, cwd, name, content, read_file_prompt('pi', name),
                   'read a file of task-unique content with the read tool and reply with it')


def pi_tool_details(rec: 'Recording', launch: PiLaunch) -> dict:
    cwd = workdir()
    name, content = long_file_task(cwd)
    return pi_case(rec, launch, 'rpc-tool-details-success', PI_BASH_FLAGS, cwd, name, content, tool_details_prompt(name),
                   f'print a file of {LONG_FILE_LINES + 1} lines with the bash tool, whose truncated result carries details, and reply '
                   'with its task-unique last line')


def pi_case(rec: 'Recording', launch: PiLaunch, case: str, flags: list[str], cwd: Path, name: str, content: str, prompt: str, task: str) -> dict:
    launch.case_flags[case] = flags
    args = ['--mode', 'rpc', '--session-dir', str(cwd / 'pi-sessions'), *flags, *launch.flags()]
    p = Proc(launch.argv(args), cwd, ENV)
    report = launch.iso.last_report
    p.write(b''.join(json.dumps(m).encode() + b'\n' for m in ({'id': 's1', 'type': 'get_state'}, {'id': 'p1', 'type': 'prompt', 'message': prompt})))
    seen = None
    deadline = time.monotonic() + 300
    while time.monotonic() < deadline and p.pump(1.0):
        if seen is None and report is not None and report.exists():
            try:
                seen = pi_entry_observation(json.loads(report.read_text())['pid'], launch.iso.node, p.cgroup)
            except (ValueError, KeyError):
                pass
        if typed(p.frames(), 'agent_settled'):
            break
    how = p.stop(grace=CASE_STOP_GRACE)
    observed = pi_observed(p.frames())
    shown = ['<node>', '<pi-coding-agent>/dist/bundle/cli.js', '--mode', 'rpc', '--session-dir', '<temp>/pi-sessions', *flags, *launch.flags()]
    rec.save(case, shown, p.sent, p.out, p.err, p.returncode,
             f'get_state, then one prompt: {task}, until agent_settled; '
             "pi's package entry run directly in a private mount namespace (see provenance.json launch)",
             read_file_extra(name, content, prompt, observed, final_entry_environ=seen,
                             namespace_wrapper='sudo -n unshare --mount --propagation private -- sh -c <bind mounts; setpriv '
                                               '--no-new-privs> -- python3 -I -c <helper> -- <node> <entry>'), stop=how)
    launch.check()  # after the save: a child without its report fails the recording with its frames kept as evidence
    if seen is None:
        rec.fail('pi-isolation', 'the running pi entry could not be observed: its environment is unproven')
    else:
        if seen['PI_MANAGED_INSTALL_ROOT_in_env']:
            rec.fail('pi-isolation', 'PI_MANAGED_INSTALL_ROOT reached the running pi entry')
        if not seen['in_case_cgroup']:
            rec.fail('pi-isolation', f'the running pi entry (pid {seen["pid"]}) was not in the case scope {p.unit}')
    return observed | {'final_entry_environ': seen}


CASES = {('claude', 'read-file-success'): claude_read_file, ('codex', 'app-server-read-file-success'): codex_app_read_file,
         ('codex', 'exec-read-file-success'): codex_exec_read_file, ('pi', 'rpc-read-file-success'): pi_read_file,
         ('claude', 'thinking-background-success'): claude_thinking_background, ('pi', 'rpc-tool-details-success'): pi_tool_details}
LAUNCHES = {'claude': ClaudeLaunch, 'codex': CodexLaunch, 'pi': PiLaunch}


def selection(agents: list[str], cases: list[str]) -> dict[str, list[str]]:
    """Each selected agent's cases, in the order given; ValueError for an empty or repeated list, a case that is not
    selectable (the legacy cases depend on each other and run only together), one no selected agent has, or a
    selected agent with none."""
    owner = {case: agent for agent, case in CASES}
    if not cases or len(set(cases)) != len(cases):
        raise ValueError('--cases needs each case once')
    unknown = [c for c in cases if c not in owner]
    if unknown:
        raise ValueError(f'not selectable: {", ".join(unknown)}; --cases takes {", ".join(sorted(owner))}')
    stray = [c for c in cases if owner[c] not in agents]
    if stray:
        raise ValueError(f'no selected agent has {", ".join(stray)}')
    picked = {a: [c for c in cases if owner[c] == a] for a in agents}
    empty = [a for a, chosen in picked.items() if not chosen]
    if empty:
        raise ValueError(f'no case selected for {", ".join(empty)}')
    return picked


# --- selected cases: the known-frame registry of the version they record ----------------------------------------------

CODEX_EXEC_TYPES = ('thread.started', 'turn.started', 'turn.completed', 'turn.failed', 'item.started', 'item.updated', 'item.completed', 'error')
PI_RPC_RECORDS = ('response', 'extension_ui_request', 'extension_error')  # docs/rpc.md, docs/rpc-extension-ui.md, docs/json.md


def recorded_frames(d: Path, prefix: str = '') -> list[dict]:
    return [f for p in sorted(d.glob(f'{prefix}*/stdout.jsonl')) for f in frames(p.read_bytes())]


def listing(keys: dict[str, list[str]]) -> list[dict]:
    return [{'key': k, 'sources': v} for k, v in sorted(keys.items())]


def codex_known_frames(d: Path, version: str) -> dict:
    """App Server: every method of ServerNotification.json / ServerRequest.json of this version's exported schema;
    exec: the documented event types (codex-rs/exec/src/exec_events.rs, byte-identical in rust-v0.166.0 and
    rust-v0.171.0); both marked recorded when this version's recordings have them."""
    def methods(name: str) -> set[str]:
        schema = json.loads((d / 'app-server-schema' / name).read_text())
        return {m for v in schema.get('oneOf', []) for m in ((v.get('properties') or {}).get('method') or {}).get('enum') or []}
    seen = recorded_frames(d, 'app-server')
    notified = {f['method'] for f in seen if isinstance(f.get('method'), str) and 'id' not in f}
    asked = {f['method'] for f in seen if isinstance(f.get('method'), str) and 'id' in f}
    notifications, requests = methods('ServerNotification.json') | notified, methods('ServerRequest.json') | asked
    schema = methods('ServerNotification.json') | methods('ServerRequest.json')
    def tag(k: str) -> list[str]:
        return (['recorded'] if k in notified | asked else []) + (['schema'] if k in schema else [])
    exec_seen = {f['type'] for f in recorded_frames(d, 'exec') if isinstance(f.get('type'), str)}
    exec_keys = list(CODEX_EXEC_TYPES) + sorted(exec_seen - set(CODEX_EXEC_TYPES))
    return {'schema_version': '1.0', 'agent': 'codex', 'cli_version': version,
            'key': 'app-server: the JSON-RPC "method" of a server notification or server request (responses are matched by id); exec --json: "type"',
            'sources': {'recorded': f'stdout.jsonl of the cases recorded for this version (tests/fixtures/protocol/codex/{version}/*)',
                        'schema': 'ServerNotification.json and ServerRequest.json of app-server-schema (codex app-server generate-json-schema, recorded)',
                        'docs': 'the exec --json event types of codex-rs/exec/src/exec_events.rs, as handled by crates/hoh-agents/src/codex/exec.rs'},
            'app_server': {'notifications': listing({k: tag(k) for k in notifications}), 'requests': listing({k: tag(k) for k in requests})},
            'exec': [{'key': k, 'sources': (['recorded'] if k in exec_seen else []) + (['docs'] if k in CODEX_EXEC_TYPES else [])} for k in exec_keys]}


def pi_known_frames(package: Path, d: Path, version: str) -> dict:
    """The event types of AgentSessionEvent (pi-coding-agent dist/core/agent-session.d.ts) and AgentEvent (pi-agent-core
    dist/types.d.ts) plus RPC mode's own records; this rule gives exactly the 26 keys of the 1.6.0 registry when
    applied to the 1.6.0 package."""
    def literals(p: Path) -> set[str]:
        return set(re.findall(r'type: "([a-z_]+)"', p.read_text()))
    docs = literals(package / 'dist/core/agent-session.d.ts') | literals(package.parent / 'pi-agent-core/dist/types.d.ts') | set(PI_RPC_RECORDS)
    seen = {f['type'] for f in recorded_frames(d) if isinstance(f.get('type'), str)}
    return {'schema_version': '1.0', 'agent': 'pi', 'cli_version': version, 'key': '"type" of a stdout record in --mode rpc',
            'sources': {'recorded': f'stdout.jsonl of the cases recorded for this version (tests/fixtures/protocol/pi/{version}/*)',
                        'docs': f'type literals of dist/core/agent-session.d.ts (AgentSessionEvent) and @earendil-works/pi-agent-core '
                                f'dist/types.d.ts (AgentEvent), plus {", ".join(PI_RPC_RECORDS)} (docs/rpc.md, docs/rpc-extension-ui.md, '
                                f'docs/json.md) of pi-coding-agent {version}'},
            'frames': listing({k: (['recorded'] if k in seen else []) + (['docs'] if k in docs else []) for k in docs | seen})}


def claude_frame_key(f: dict) -> str | None:
    t = f.get('type')
    if not isinstance(t, str):
        return None
    return f'{t}/{f["subtype"]}' if t in ('system', 'result') and isinstance(f.get('subtype'), str) else t


def claude_known_frames(binary: bytes, reference: list[str], d: Path, version: str) -> dict:
    """Literals of the executable: every `type:"system",subtype:"X"`, every result subtype (`subtype:"success"` and
    `subtype:"error_*"`), and each top-level type of the reference registry whose `type:"X"` literal is still there."""
    found = {'system/' + m.decode() for m in re.findall(rb'type:"system",subtype:"([a-z_]+)"', binary)}
    found |= {'result/' + m.decode() for m in re.findall(rb'subtype:"(success|error_[a-z_]+)"', binary)}
    found |= {k for k in reference if '/' not in k and b'type:"' + k.encode() + b'"' in binary}
    seen = {k for k in map(claude_frame_key, recorded_frames(d)) if k}
    return {'schema_version': '1.0', 'agent': 'claude', 'cli_version': version,
            'key': 'stdout records of --output-format stream-json: "type", or "type/subtype" for system and result records',
            'sources': {'recorded': f'stdout.jsonl of the cases recorded for this version (tests/fixtures/protocol/claude/{version}/*)',
                        'binary': f'literals of the {version} executable: type:"system",subtype:"..." records, result subtypes '
                                  '(subtype:"success", subtype:"error_*"), and the top-level types of the 2.1.318 registry whose '
                                  'type:"..." literal it still contains'},
            'frames': listing({k: (['recorded'] if k in seen else []) + (['binary'] if k in found else []) for k in found | seen})}


CLAUDE_REFERENCE_REGISTRY = HERE / 'claude/2.1.318/known-frames.json'


def write_known_frames(rec: 'Recording', agent: str, ident: dict, version: str) -> None:
    if agent == 'codex':
        registry = codex_known_frames(rec.dir, version)
    elif agent == 'pi':
        registry = pi_known_frames(Path(ident['package_path']), rec.dir, version)
    else:
        binary = Path(ident['entry_path']).read_bytes()
        if sha256(binary) != ident['entry_sha256']:
            raise RuntimeError('the claude executable changed before its literals were read')
        reference = [f['key'] for f in json.loads(CLAUDE_REFERENCE_REGISTRY.read_text())['frames']]
        registry = claude_known_frames(binary, reference, rec.dir, version)
    (rec.dir / 'known-frames.json').write_text(json.dumps(registry, ensure_ascii=False, indent=1) + '\n')


def file_hashes(d: Path) -> dict[str, str]:
    return {f.relative_to(d).as_posix(): file_sha256(f) for f in sorted(d.rglob('*')) if f.is_file()}


def registry_sources(registry: dict) -> dict[tuple[str, str], set[str]]:
    """Every key of a known-frames registry with its sources, by its list."""
    lists = {k: registry.get(k) or [] for k in ('frames', 'exec')} | dict(registry.get('app_server') or {})
    return {(where, e['key']): set(e['sources']) for where, entries in lists.items() for e in entries}


def extended_provenance(prov: dict, block: dict) -> dict:
    """`prov` with one add run's `block` appended to `additions` and its cases to `recorded_cases`. Nothing else changes
    but Pi's `launch.children`, which lists one child report per recorded case: each added case's own report follows the
    earlier cases' (the block keeps that run's complete list)."""
    out = json.loads(json.dumps(prov))
    cases = block['recorded_cases']
    out['recorded_cases'] += cases
    children = (out.get('launch') or {}).get('children')
    if children is not None:
        def turns(reports: list[dict]) -> list[int]:
            return [n for n, c in enumerate(reports) if (c.get('argv') or [])[2:4] == ['--mode', 'rpc']]
        new = block['launch']['children']
        earlier, added = turns(children), turns(new)
        if len(earlier) != len(prov['recorded_cases']) or len(added) != len(cases):
            raise RecordingFailed(f'{len(earlier)} and {len(added)} case children for {len(prov["recorded_cases"])} recorded and {len(cases)} added cases')
        children[earlier[-1] + 1:earlier[-1] + 1] = [new[n] for n in added]
    out['additions'] = [*(prov.get('additions') or []), block]
    return out


class Addition:
    """The published version directory `--add-cases` extends (M4-T11 S2-b5, DC-LIVESHAPE L1), read without starting
    anything: recorded from the same agent snapshot, and without the cases to add. RecordingFailed otherwise."""
    DERIVED = ('provenance.json', 'known-frames.json')  # the only earlier files an add run writes again

    def __init__(self, agent: str, cases: list[str], root: Path):
        if SNAPSHOT is None:
            raise RecordingFailed('--add-cases extends a version recorded from an agent snapshot: name it with --agent-snapshot')
        recover(root / agent)
        self.agent, self.cases, self.dir = agent, cases, root / agent / SNAPSHOT.version(agent)
        if not self.dir.is_dir():
            raise RecordingFailed(f'{self.dir} does not exist; --add-cases extends a recorded version, --cases records a new one')
        self.files = file_hashes(self.dir)
        try:
            self.prov = json.loads((self.dir / 'provenance.json').read_text())
            bound, listed = self.prov.get('agent_snapshot') or {}, list(self.prov['recorded_cases'])
            identity = self.prov['identity_before']
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
            raise RecordingFailed(f'{self.dir}/provenance.json cannot be extended: {type(exc).__name__}: {exc}') from exc
        other = [k for k in ('snapshot_id', 'closure_sha256', 'snapshot_json_sha256') if bound.get(k) != SNAPSHOT.verified[k]]
        if other:
            raise RecordingFailed(f'{self.dir} was not recorded from {SNAPSHOT.verified["snapshot_id"]}: its provenance differs in {", ".join(other)}')
        taken = [c for c in cases if c in listed or os.path.lexists(self.dir / c)]
        if taken:
            raise RecordingFailed(f'{self.dir} already has {", ".join(taken)}; a recorded case is never replaced')
        self.identity = identity

    def same_identity(self, identity: dict) -> None:
        other = sorted(k for k in self.identity.keys() | identity.keys() if self.identity.get(k) != identity.get(k))
        if other:
            raise RecordingFailed(f'{self.dir} was recorded with another implementation: {", ".join(other)} differ')

    def same_help(self, helps: dict[str, str]) -> None:
        if {n: h.get('sha256_before') for n, h in self.prov['help_files'].items()} != helps:
            raise RecordingFailed(f'the help output is not the one recorded in {self.dir}')

    def merge(self, rec: 'Recording') -> dict:
        """Put the published files under the staged new cases; what this run's probes wrote beside the cases must equal
        the recorded file, or (the auth state, which names its time) goes into the block returned for provenance.json,
        rebuilt by the allowlist (auth_status_record, S2B5-R-101). A record it refuses (S2B5-R-200) is removed and ends the
        run as a failed auth check before anything else is staged."""
        extra: dict = {}
        auth, schema = rec.dir / 'auth-status.json', rec.dir / 'app-server-schema'
        if auth.exists():
            try:
                extra['auth_status'] = auth_status_record(json.loads(auth.read_text()))
            except AuthStatusRefused as exc:
                refuse_auth_status(rec, exc)
                return {}
            finally:
                auth.unlink()
        if schema.exists() and tree_sha256(schema) != tree_sha256(self.dir / 'app-server-schema'):
            rec.fail('provenance', 'the App Server schema export is not the recorded one')
        for path in sorted(rec.dir.iterdir()):
            if path.name in self.cases:
                continue
            if not (self.dir / path.name).exists():
                rec.fail('provenance', f'{path.name} is no case and no file of {self.dir}')
            shutil.rmtree(path) if path.is_dir() else path.unlink()
        for path in sorted(self.dir.iterdir()):
            (shutil.copytree if path.is_dir() else shutil.copy2)(path, rec.dir / path.name)
        self.unchanged(rec)
        return extra

    def unchanged(self, rec: 'Recording') -> None:
        """The published directory is still what was read at the start, and its files are staged byte for byte."""
        if file_hashes(self.dir) != self.files:
            rec.fail('provenance', f'{self.dir} changed during the recording')
        staged = file_hashes(rec.dir)
        if any(staged.get(name) != digest for name, digest in self.files.items() if name not in self.DERIVED):
            rec.fail('provenance', f'the staged copy of {self.dir} differs from the published files')

    def registry_grew(self, rec: 'Recording') -> None:
        """known-frames.json, derived again over every case, keeps each recorded key and its sources."""
        before, after = (registry_sources(json.loads((d / 'known-frames.json').read_text())) for d in (self.dir, rec.dir))
        lost = sorted(str(k) for k, sources in before.items() if not sources <= after.get(k, set()))
        if lost:
            rec.fail('provenance', f'the known-frames registry lost {", ".join(lost)}')


def record_cases(agent: str, cases: list[str], root: Path = HERE, add: bool = False) -> Path:
    """Record only `cases` of `agent` into a new version directory and publish it like record(): staging, validators,
    the implementation and help measured before and after, all-or-nothing rename. An existing version directory is
    never replaced: legacy recordings stay byte-identical. With `add` the version directory exists and gets the new
    cases (Addition): the published one is replaced, in the same rename, by itself plus those cases."""
    previous = install_termination_handlers()
    rec = None
    version = '?'
    try:
        addition = Addition(agent, cases, root) if add else None  # refused before anything starts
        launch = LAUNCHES[agent]()
        if addition is not None:
            addition.same_identity(launch.identity())  # file hashes only
        version = launch.version()
        if addition is None and (root / agent / version).exists():
            raise RecordingFailed(f'{root / agent / version} exists; --cases records new version directories only')
        before = launch.identity()
        started = now()
        rec = Recording(agent, version, root)
        helps = launch.help_hashes(rec.dir)
        if addition is not None:
            addition.same_help(helps)
        observed = {}
        if launch.prepare(rec):
            for case in cases:
                observed[case] = CASES[(agent, case)](rec, launch)
        after = launch.identity()
        helps_after = launch.help_hashes(None)
        if launch.version() != version or after != before:
            rec.fail('provenance', 'the installed implementation changed during the recording')
        if helps_after != helps:
            rec.fail('provenance', 'the help output changed during the recording')
        for p in launch.problems:
            rec.fail('isolation', p)
        if SNAPSHOT is not None:
            try:
                SNAPSHOT.check()  # verify again: still OK, the same snapshot id, closure and snapshot.json
            except SnapshotRefused as exc:
                rec.fail('provenance', str(exc))
        extra = addition.merge(rec) if addition is not None and not rec.problems else {}
        if not rec.problems:
            write_known_frames(rec, agent, before, version)
            if addition is not None:
                addition.registry_grew(rec)
        name = HELP[agent][0]
        run_of = {'auth': rec.auth, 'recording_started_at': started, 'recorded_at': now(),
                  'recorded_cases': cases, 'selection': ('--add-cases ' if add else '--cases ') + ','.join(cases),
                  'identity_before': before, 'identity_after': after,
                  'help_files': {n: {'sha256_before': helps[n], 'sha256_after': helps_after.get(n)} for n in helps},
                  'launch': launch.provenance(), 'observed': observed}
        if addition is not None:
            rec.publish({} if rec.problems else extended_provenance(addition.prov, run_of | extra))
            return rec.final
        rec.publish({'cli_version': version, **{k: run_of[k] for k in ('auth', 'recording_started_at', 'recorded_at')},
                     'help_argv': launch.shown(dict(launch.helps)[name]), 'help_sha256': helps[name], **before,
                     **{k: v for k, v in run_of.items() if k not in ('auth', 'recording_started_at', 'recorded_at')}})
        return rec.final
    except BaseException as exc:
        stop_all()
        where = rec.abandon() if rec is not None else 'nothing staged yet'
        if isinstance(exc, (KeyboardInterrupt, SystemExit, Terminated)):
            raise
        detail = str(exc) if isinstance(exc, RecordingFailed) else f'{type(exc).__name__}: {exc}'
        raise RecordingFailed(f'{agent} {version}: {detail}; published fixtures unchanged; staging kept at {where}') from exc
    finally:
        try:
            stop_all()
        finally:
            restore_handlers(previous)
            if LIVE:
                print('warning: keeping temporary directories of children that could not be stopped: '
                      + ', '.join(map(str, TEMP_DIRS)), file=sys.stderr)
                TEMP_DIRS.clear()
            while TEMP_DIRS:
                shutil.rmtree(TEMP_DIRS.pop(), ignore_errors=True)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--agents', default='claude,codex,pi')
    chosen_cases = ap.add_mutually_exclusive_group()
    chosen_cases.add_argument('--cases', help='only these cases, into new version directories: ' + ', '.join(case for _, case in CASES))
    chosen_cases.add_argument('--add-cases', help='only these cases, into the existing version directories recorded from the same agent '
                                                  'snapshot, which do not have them yet; --agents names exactly their agents')
    ap.add_argument('--agent-snapshot', type=Path, default=None,
                    help="with --cases or --add-cases: record the copies in this registered agent snapshot C' (default: $HOH_AGENT_SNAPSHOT, if set)")
    args = ap.parse_args(argv)
    selected = args.agents.split(',')
    unknown = set(selected) - set(AGENTS)
    if unknown:
        ap.error('unknown agents: ' + ', '.join(sorted(unknown)))
    picked = None
    add = args.add_cases is not None
    if args.cases is not None or add:
        try:
            picked = selection(selected, (args.add_cases if add else args.cases).split(','))
        except ValueError as exc:
            ap.error(str(exc))
    chosen = args.agent_snapshot or (Path(os.environ['HOH_AGENT_SNAPSHOT']) if os.environ.get('HOH_AGENT_SNAPSHOT') else None)
    snapshot = None
    if add and chosen is None:
        ap.error('--add-cases extends a version recorded from an agent snapshot: name it with --agent-snapshot')
    if chosen is not None:  # only the registered copies (ADR-045 S2-b3), verified under its use lock before anything starts
        if picked is None:
            ap.error('an agent snapshot is recorded with --cases only: the legacy cases start the names on PATH')
        try:
            snapshot = Snapshot(chosen)
        except SnapshotRefused as exc:
            print(f'refusing to record: {exc}', file=sys.stderr)
            return 69
        use_snapshot(snapshot)
    with snapshot if snapshot is not None else contextlib.nullcontext():  # its use lock until the last post-verify
        return record_selected(selected, picked, add)


def record_selected(selected: list[str], picked: dict[str, list[str]] | None, add: bool = False) -> int:
    """Record the selected agents (their selected cases, if any) and write the manifest; the process's exit code."""
    try:
        require_scopes()
    except RuntimeError as exc:
        print(str(exc), file=sys.stderr)
        return 69
    failures = []
    previous = install_termination_handlers()  # the whole run, including between agents (M0R6-04)
    try:
        for name in AGENTS:
            if name in selected:
                try:
                    how = {'add': True} if add else {}
                    print(f'recorded {name}: {record(name, HERE) if picked is None else record_cases(name, picked[name], HERE, **how)}')
                except (KeyboardInterrupt, Terminated) as exc:
                    print(f'interrupted while recording {name} ({type(exc).__name__} {exc}); its published fixtures are unchanged', file=sys.stderr)
                    return 128 + signal.Signals[str(exc)] if isinstance(exc, Terminated) else 130
                except RecordingFailed as exc:
                    failures.append(str(exc))
                    print(f'NOT recorded: {exc}', file=sys.stderr)
    finally:
        try:
            stop_all()  # last resort: nothing started by this run may outlive it
            write_manifest(HERE)  # also after an interrupt: agents published earlier in this run must be listed (M0R5-03)
            print('wrote compat-manifest.json')
        finally:
            restore_handlers(previous)
    return 1 if failures else 0


if __name__ == '__main__':
    sys.exit(main())
