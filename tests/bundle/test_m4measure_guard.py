"""The lifetime and deadline guard of the M4 measurement (DC-R23b item 3, DC-R23c items 1, 3 and 5; docs/24).

A parser guard, never text matching: every file of scripts/product/m4measure/*.py, its fixture package
(scripts/product/m4measure/fixture/*.py), scripts/dev/m4_lifecycle_*.py and the backfill component helpers
(crates/hoh-app/tests/m4_backfill/*.py) is read with Python's `ast` and these rules are applied.

1. Ownership. Every subprocess start (subprocess.*, os.fork/system/popen/posix_spawn/spawn*, pty, asyncio's and
   multiprocessing's process starts) goes through owned.py: `Owned.popen`, or `owned.run` / `owned.check_output` for
   a synchronous command. A unit start (an argv whose command is systemd-run, also with --scope, behind sudo or env
   or by its absolute path, or systemctl start/restart, a verb not a constant included), whatever object it is called
   on (`owned.run`, `children.run`, `o.popen`, `p.systemctl`), and a client or driver launch (`.client(`,
   `.launcher(`, `BarrierClient` however it is imported) run directly inside the `start` callable of an
   `.own(...)` registration (no function in between), or hand their ledger in (`owner=`/`ledger=`, never None).
   `Owned(` is constructed only at the listed entry points (one ledger per path, clone or experiment cell, DC-R23c
   item 1); everything else takes `ledger.child()`. The ledger class is a sensitive callable like a start (DC-R23d
   item 5, M4T03R23-701): referred to as a value (an alias, `partial(Owned, ...)`, a subclass's base), by getattr on
   the owned module or naming 'Owned', or through __import__, it is refused outright, in every file of the scope. A held descriptor (os.open, os.pipe, os.dup, os.pidfd_open,
   socket.socket, a builtin open kept on an attribute) is closed by a top-level close in the finally of the try right
   after it, or is inside a registration. Dynamic access to any of these is refused outright and has no allowlist:
   a start or wait callable or a start module referred to without calling it (`Popen = subprocess.Popen`,
   `sp = subprocess`, `partial(subprocess.Popen, ...)`, `c = p.client`), getattr or __dict__ on a start module, a
   getattr naming a start, launch, wait or timeout method, __import__ and importlib.
2. Timeouts. Every `timeout=` argument and every positional timeout of the stdlib calls that take one
   (`.settimeout`, `socket.create_connection`, `http.client.HTTP(S)Connection`, `urlopen`, `sqlite3.connect`,
   `Queue.get(block, t)`, `Lock.acquire(b, t)`, `signal.alarm`, `signal.setitimer`, `socket.setdefaulttimeout`) is a
   `Deadline.remaining()` call (times 1000 for milliseconds) or a named constant of the allowlist; `**kwargs` into a
   command (which could carry a timeout) is refused; a function's or lambda's `timeout` default likewise.
3. The clock. `time.monotonic()` (or a value derived from it: in the same function, in an enclosing one, at module
   level, or returned by a function of the module) or a name that says `mono` in a module that reads the clock is
   compared only inside deadline.py.
4. Waits (DC-R23c item 3). `accept(...)` and the primitives' private judgement `_judged` (also by its old name
   `judged`, M4T03R23-702) are called only inside deadline.py; a blocking wait (`.wait(`, `.join(` on
   anything but a string, `.communicate(`, `.poll(<timeout>)`, `.select(<timeout>)`, `select.*`, `selectors.*`) is
   refused outside deadline.py unless its receiver is a Deadline (the primitives `wait`, `call`, `exit`, `join`,
   `event`, `readable`) or a method of the enclosing class, or it is allowlisted with its reason.

Each exception is an allowlist entry with its reason; an entry that no longer matches a site, or whose reason is
shorter than six words, fails the guard (`allowlist_problems`), so the list stays what the reviewers check. Each
refusal has a negative below; Pi's 72-spelling corpus (M4T03R23-502) is EVASIONS, each refused or listed in
OUT_OF_REACH with its reason."""
import ast, glob, sys, textwrap, unittest
from pathlib import Path
from helpers import ROOT

SCOPE = ('scripts/product/m4measure/*.py', 'scripts/product/m4measure/fixture/*.py', 'scripts/dev/m4_lifecycle_*.py',
         'crates/hoh-app/tests/m4_backfill/*.py')
DEADLINE_MODULE = 'scripts/product/m4measure/deadline.py'
OWNED_MODULE = 'scripts/product/m4measure/owned.py'
START_CALLS = {'subprocess.Popen', 'subprocess.run', 'subprocess.call', 'subprocess.check_call',
               'subprocess.check_output', 'subprocess.getoutput', 'subprocess.getstatusoutput', 'os.fork', 'os.forkpty',
               'os.system', 'os.popen', 'os.posix_spawn', 'os.posix_spawnp', 'os.spawnv', 'os.spawnve', 'os.spawnl',
               'os.spawnle', 'os.spawnlp', 'os.spawnvp', 'os.spawnvpe', 'pty.fork', 'pty.spawn',
               'asyncio.create_subprocess_exec', 'asyncio.create_subprocess_shell',
               'asyncio.subprocess.create_subprocess_exec', 'asyncio.subprocess.create_subprocess_shell',
               'multiprocessing.Process', 'multiprocessing.Pool', 'multiprocessing.get_context',
               'multiprocessing.pool.Pool', 'concurrent.futures.ProcessPoolExecutor'}
# os.exec* replaces this process: it starts nothing beside it.
START_MODULES = {'subprocess', 'multiprocessing', 'asyncio', 'pty', 'os', 'concurrent.futures', 'importlib', 'owned'}
# The ledger class (DC-R23d item 5, M4T03R23-701): constructed only at the listed entry points, so it is a sensitive
# callable like a start: refused as a value (an alias, partial, a subclass's base), by getattr or __import__.
LEDGER_CLASSES = {'owned.Owned'}
COMMAND_METHODS = {'run', 'check_output', 'popen', 'call', 'check_call'}   # any receiver: the argv decides (502)
LAUNCH_ATTRS = {'client', 'launcher'}
LAUNCH_CLASSES = {'BarrierClient'}
SENSITIVE_ATTRS = LAUNCH_ATTRS | {'systemctl', 'settimeout', 'Popen', 'popen', 'check_output', 'fork', 'system',
                                  'posix_spawn', 'posix_spawnp', 'create_subprocess_exec', 'create_subprocess_shell',
                                  'wait', 'join', 'communicate', 'accept', 'acquire', 'select', 'open', 'Owned',
                                  'judged', '_judged', '__dict__', '__class__', '__getattribute__'}
HELD_OPENS = {'os.open', 'os.pipe', 'os.pipe2', 'os.dup', 'os.pidfd_open', 'os.openpty', 'os.eventfd',
              'socket.socket'}
CLOCK_CALLS = {'time.monotonic', 'time.monotonic_ns', 'deadline.now', 'time.time', 'time.time_ns'}
CLOCK_LOCAL_CALLS = {'mono'}          # backfill.mono: an alias of deadline.now kept for the component tests
DEADLINE_MAKERS = {'Deadline', 'deadline.Deadline'}
PRIMITIVES = {'wait', 'call', 'exit', 'join', 'event', 'readable'}
# Positional timeouts of stdlib calls: qualified name (or '.method') -> index of the timeout argument.
POSITIONAL_TIMEOUTS = {'socket.create_connection': 1, 'http.client.HTTPConnection': 2, 'http.client.HTTPSConnection': 2,
                       'urllib.request.urlopen': 1, 'sqlite3.connect': 1, 'signal.alarm': 0, 'signal.setitimer': 1,
                       'socket.setdefaulttimeout': 0, '.settimeout': 0}
SYSTEMCTL_STARTS = {'start', 'restart', 'reload-or-restart', 'try-restart', 'try-reload-or-restart', 'isolate',
                    'enable', 'reenable', 'link', 'set-property'}

ALLOWLIST = {
    'scripts/product/m4measure/owned.py:run:raw-timeout:timeout':
        "owned.run forwards its caller's timeout, which this guard checks at every call site (no default)",
    'scripts/product/m4measure/owned.py:check_output:raw-timeout:timeout':
        "owned.check_output forwards its caller's timeout, which this guard checks at every call site (no default)",
    'scripts/product/m4measure/private.py:Private.systemctl:raw-timeout:timeout':
        "forwards the caller's timeout= (checked at each call site by this guard); default SYSTEMCTL_S",
    'scripts/product/m4measure/client.py:from_env:raw-timeout:timeout':
        "forwards the caller's timeout= to request(), which clamps every wait and judges the reply by completion",
    'scripts/product/m4measure/candidate_readback.py:attempt_registrations:raw-timeout:timeout':
        'forwards to select() -> run_helper(), which takes the tighter of it and the budget and judges the answer after it',
    'scripts/product/m4measure/private.py:*:raw-timeout:SYSTEMCTL_S':
        'one systemctl call to a manager: a readback or a stop whose state is read back and judged after it',
    'scripts/product/m4measure/private.py:*:raw-timeout:SYSTEMD_RUN_S':
        'one systemd-run of a transient unit; it returns once queued, the unit is owned and read back after',
    'scripts/product/m4measure/private.py:*:raw-timeout:INSTALL_S':
        'the real installer, once per round; its exit and the installed files are checked after it',
    'scripts/product/m4measure/private.py:*:raw-timeout:MANAGER_EXIT_S':
        'component tests only (close): the private manager asked to exit, its cgroup proven gone after',
    'scripts/product/m4measure/private.py:*:raw-timeout:MANAGER_WAIT':
        'component tests only (close): the manager process waited, killed after it; the cgroup is proven gone',
    'scripts/product/m4measure/setup.py:*:raw-timeout:COMMAND_S':
        'one preparation command (git, the approval at the sudo boundary); its exit is checked after it',
    'scripts/product/m4measure/setup.py:*:raw-timeout:HTTP_S':
        "one request to the host's API; the step judges the answer, its waits are Deadline-bounded",
    'scripts/product/m4measure/setup.py:*:raw-timeout:SSE_S':
        "the SSE connection's socket timeout: a stream silent this long is a failed stream (event_error)",
    'scripts/product/m4measure/setup.py:*:raw-timeout:HOST_STOP_S':
        "D-R2-4: the service host's systemctl stop; its exit, the unit state and the host process are read back",
    'scripts/product/m4measure/measure.py:*:raw-timeout:LIST_UNITS_S':
        "decision 10's record of the real manager's units, recorded only (D-R2-3)",
    'scripts/product/m4measure/client.py:*:raw-timeout:REPLY_S':
        'the default bound of one guardian request; request() clamps every wait and judges the reply by completion',
    'scripts/product/m4measure/candidate_readback.py:*:raw-timeout:HELPER_S':
        'a helper call outside a clone budget, bounded by the measurement scope (RuntimeMaxSec <= 3600); a budget clamps it',
    'scripts/product/m4measure/candidate_readback.py:*:raw-timeout:ROWS_S':
        'one row-by-row table read; the clone budget clamps it and the answer is judged after it',
    'scripts/product/m4measure/candidate_readback.py:*:raw-timeout:REGISTRATIONS_S':
        "the identity readback's attempt.tracking rows; the answer is judged after it",
    'scripts/product/m4measure/clone_project.py:*:raw-timeout:candidate_readback.REGISTRATIONS_S':
        'one projects read of the clone step; run_helper clamps it to the clone budget',
    'scripts/product/m4measure/clone_project.py:*:raw-timeout:BUSY_S':
        "the clone step's busy wait for its database lock (no host runs on the clone yet)",
    'scripts/product/m4measure/lifecycle.py:*:raw-timeout:VERSION_S':
        'systemd-run --version, once per process; only its version number is used',
    'scripts/product/m4measure/phases.py:*:raw-timeout:STOP_GRACE':
        "a timed-out phase leader's end after SIGTERM; its scope is then cgroup.killed and read back",
    'scripts/product/m4measure/guardian.py:*:raw-timeout:REQUEST_S':
        "one client connection of the guardian's socket; a request that does not arrive is a bad request",
    'scripts/product/m4measure/wrapper.py:*:raw-timeout:SYSTEMD_RUN_S':
        "the guardian unit's systemd-run; its socket and unit are read back after it",
    'scripts/product/m4measure/wrapper.py:*:raw-timeout:SHOW_S':
        'one systemctl show readback of the real manager; recorded and judged after it',
    'scripts/product/m4measure/wrapper.py:*:raw-timeout:SYSTEMCTL_STOP_S':
        "a failed hello's stop of the guardian unit; its ActiveState is read back after it",
    'scripts/product/m4measure/wrapper.py:*:raw-timeout:WAIT_STEP_S':
        'one wait for the workload between the work deadline, guardian and cancel checks (Deadline)',
    'scripts/product/m4measure/prepare_wrap.py:*:raw-timeout:SHOW_S':
        'one systemctl readback of the real manager; recorded and judged after it',
    'scripts/product/m4measure/prepare_wrap.py:*:raw-timeout:SYSTEMCTL_S':
        'one systemctl action of the preparation cleanup; its state is read back after it',
    'scripts/product/m4measure/prepare_wrap.py:*:raw-timeout:WAIT_STEP_S':
        'one wait for the command between the forwarded signals and the scans (Deadline)',
    'scripts/product/m4measure/fixture_verify.py:*:raw-timeout:GIT_S':
        "one git read of the candidate's own checkout (identity set blobs, the pin); its output is compared after",
    'scripts/product/m4measure/reference.py:*:raw-timeout:GIT_S':
        'one git read of the pinned old commit; its output is compared after it',
    'scripts/product/m4measure/reference.py:*:raw-timeout:VERSION_S':
        'one --version of a reference environment tool; only recorded',
    'scripts/product/m4measure/release.py:*:raw-timeout:GIT_S':
        "one git read of the candidate checkout (HEAD, tree, the pin's Cargo.lock); compared after it",
    'scripts/dev/m4_lifecycle_driver.py:*:raw-timeout:SHELL_S':
        'the shell that starts the unregistered child and prints its pid (check=True)',
    'scripts/dev/m4_lifecycle_experiment.py:*:raw-timeout:GIT_S':
        "one git command of the experiment candidate's temporary repository (check=True)",
    'scripts/dev/m4_lifecycle_experiment.py:*:raw-timeout:FREEZE_S':
        "the experiment candidate's candidate.py freeze; its exit is checked after it",
    'scripts/dev/m4_lifecycle_experiment.py:*:raw-timeout:SHOW_S':
        'one list-units readback of the real manager; recorded only (decision 10)',
    'scripts/dev/m4_lifecycle_experiment.py:*:raw-timeout:KILL_S':
        'systemctl kill of the guardian unit (gkill, dkill); its exit is checked (guardian_kill_sent)',
    'scripts/dev/m4_lifecycle_experiment.py:*:raw-timeout:CLEANUP_CMD_S':
        'one removal command of a root this experiment made and dkill leaves by design',
    'scripts/product/m4measure/private.py:Private.start:unowned-start:subprocess.Popen':
        'the private manager in its outer scope: the scope is registered with the guardian by name before this Popen (decision 4 group teardown stops and proves it; close() in component tests)',
    'scripts/product/m4measure/private.py:Private.start_slice:unowned-unit:systemctl start':
        'the common slice inside the private manager, whose outer scope the guardian owns by name from before its start; the slice dies with it',
    'scripts/product/m4measure/proc.py:Gated.__init__:unowned-start:subprocess.Popen':
        'the gated child execs nothing until release(); every caller registers it (pid, start time, scope) before release and abort()s it otherwise; the gate exits 125 if this process dies',
    'scripts/product/m4measure/__main__.py:cmd_outer_scope:unowned-start:subprocess.Popen':
        "the outer scope is registered with the guardian by name before this Popen; every refusal after it kills and waits for the child; it is this command's main work",
    'scripts/product/m4measure/wrapper.py:start_guardian:unowned-unit:systemd-run':
        "the guardian unit's name (guardian_unit(exec_id)) is known before its start; every failure of the start or the hello stops it by that name (abandon_guardian); on success it is the measurement's guardian until the proof",
    'scripts/product/m4measure/__main__.py:cmd_shared:held-open:ls.measure':
        "the shared D4 lock descriptor is made inheritable and handed to the exec'd command, which holds it for its life",
    'scripts/product/m4measure/locks.py:_take:held-open:path':
        'the lock descriptor is the admission itself: returned to Held, which owns it until close(); every refusal closes it here',
    'scripts/product/m4measure/prepare_wrap.py:Wrap.take_lock:held-open:self.ls.measure':
        "the preparation's shared lock descriptor, held as self.lock_fd for the wrapper's life; a changed inode closes it here",
    'scripts/product/m4measure/backfill_log.py:HostLog._open:held-open:self.dir / name':
        "a host.log segment descriptor: HostLog owns it (held or pending) until close(), the clone's descriptors duty (backfill._subcase)",
    'scripts/product/m4measure/fixture_verify.py:Source.__init__:held-open:self.root':
        'the fixture root descriptor every read goes beneath; Source owns it for the verification and closes it at its end',
    'scripts/product/m4measure/fixture_verify.py:Source.file:held-open:part':
        'a path walk: each child descriptor replaces its parent, which is closed at once; the last one is closed by the try around the read',
    # -- DC-R23c item 1: the entry points of a ledger (one per path, clone, experiment cell and phase command) -------
    'scripts/product/m4measure/measure.py:run.earlier:owned-entry:Owned':
        "the path ledger: made before the path's first start, passed to the chain; the next path waits for all True",
    'scripts/product/m4measure/measure.py:run:owned-entry:Owned':
        "the TUI round's ledger: made before the round's first start and closed by a step of its end, which proves every row",
    'scripts/product/m4measure/backfill.py:_subcase:owned-entry:Owned':
        "the clone ledger: made before the clone's first start; release_phase starts the next clone only when every row is True",
    'scripts/product/m4measure/enospc_round.py:execute:owned-entry:Owned':
        "the ENOSPC round's ledger: made before the clone copy, the round's first step; closed in finally on every end",
    'scripts/dev/m4_lifecycle_experiment.py:case:owned-entry:Owned':
        "the experiment cell's ledger: its wrapper is owned from before its start and stopped on every early end",
    'scripts/dev/m4_lifecycle_driver.py:main:owned-entry:Owned':
        "the experiment phase command's path ledger: its synchronous clients are children; the host is the guardian's (decision 4)",
    # -- forwarders: their callers' verbs are checked at each `.systemctl(`/`systemctl(` call site --------------------
    'scripts/product/m4measure/private.py:Private.systemctl:unowned-unit:systemctl <verb>':
        "forwards its caller's verb; a constant start verb at a call site must be inside an own(start=), any other verb refused",
    'scripts/product/m4measure/lifecycle.py:Manifest.systemctl:unowned-unit:systemctl <verb>':
        "forwards its caller's argv list; every call site passes a stop list (`stop`, `stop --no-block`), checked at each call",
    'scripts/product/m4measure/prepare_wrap.py:systemctl:unowned-unit:systemctl <verb>':
        "forwards its caller's argv list; the preparation cleanup's call sites pass stop/kill lists, checked at each call",
    'crates/hoh-app/tests/m4_backfill/resume.py:systemctl:unowned-unit:systemctl <verb>':
        "forwards its caller's verb (stop, show of the test's own host unit); each call site is checked by this guard",
    'scripts/product/m4measure/owned.py:run:raw-timeout:**kw':
        'kw cannot hold a timeout: timeout is a required keyword-only parameter of owned.run, forwarded explicitly',
    'scripts/product/m4measure/owned.py:check_output:raw-timeout:**kw':
        'kw cannot hold a timeout: timeout is a required keyword-only parameter of owned.check_output, forwarded explicitly',
    'crates/hoh-app/tests/m4_backfill/resume.py:*:raw-timeout:SYSTEMCTL_S':
        "one systemctl call to the test's user manager (a stop or a show); its result is checked after it",
    # -- held descriptors (DC-R23c item 5: os.pipe, os.dup, os.pidfd_open, socket.socket too) ------------------------
    'scripts/product/m4measure/private.py:open_gate.opened:held-open:gate':
        "the FIFO's write end, returned through open_gate to its one caller (Private.client), which writes and closes it in the try right after",
    'scripts/product/m4measure/lifecycle.py:_open_dir:held-open:name':
        'a directory descriptor returned to _one_mount and _rm_fd, each of which closes it in the finally around the scan or the recursion',
    'scripts/product/m4measure/lifecycle.py:pidfd_for:held-open:pid':
        "a registered process's pidfd, returned into its manifest row; forget_group() and close() close every row's fd",
    # Lead ruling Q-N1 (fix 2b): the snapshot's dup moved into held_again (a Verified's dup is a Verified), and the
    # workload's pidfd is held through verify (pidfd_for's entry); Run.run's own entry left with its site.
    'scripts/product/m4measure/lifecycle.py:held_again:held-open:fd':
        "the group snapshot's own duplicate of each row's pidfd, closed by the snapshot's close() after the teardown",
    'scripts/product/m4measure/proc.py:Gated.__init__:held-open:os.pipe':
        "the gate pipe: the read end is passed to the child and closed here at once, the write end kept until release() or abort() closes it",
    'scripts/product/m4measure/guardian.py:Guardian.serve:held-open:socket.AF_UNIX':
        "the guardian's listening socket, held by the serve loop for this process's whole life (its unit ends with it)",
    'crates/hoh-app/tests/m4_backfill/resume.py:Client.__init__:held-open:Path(project).parent / \'client.stderr\'':
        "the component test client's stderr file, read back by result(); it lives as long as the one-shot test process",
    # -- blocking waits (DC-R23c item 3: every other wait goes through a Deadline primitive) -------------------------
    'scripts/product/m4measure/__main__.py:cmd_outer_scope:blocking-wait:.wait':
        "our own child after SIGKILL (the kernel reaps it at once), and the outer scope's main work, bounded by the scope's RuntimeMaxSec",
    'scripts/product/m4measure/guardian.py:Guardian.start_cleanup:blocking-wait:.join':
        'the teardown thread after its bounded join was overdue: every step of it is bounded by the segment deadline; two passes never run together',
    'scripts/product/m4measure/guardian.py:Guardian.serve:blocking-wait:select.select':
        "the serve loop's select with SERVE_POLL_S: a pacing step between its Deadline checks, never a bound itself",
    'scripts/product/m4measure/lifecycle.py:Scoped.abort:blocking-wait:.wait':
        'our own unreaped child after SIGKILL through its pidfd: the kernel reaps it at once',
    'scripts/product/m4measure/phases.py:_run_phase:blocking-wait:.wait':
        "a timed-out phase leader's end after SIGTERM within STOP_GRACE; its scope is then cgroup.killed and read back",
    'scripts/product/m4measure/prepare_wrap.py:Wrap._run:blocking-wait:.wait':
        'one WAIT_STEP_S pacing wait between the forwarded signals and the scans, and the reap after the proof ended the scope',
    'scripts/product/m4measure/private.py:Private.close:blocking-wait:.wait':
        "component tests only: the private manager asked to exit, killed after MANAGER_WAIT; its cgroup is proven gone after",
    'scripts/product/m4measure/private.py:BarrierClient.result:blocking-wait:.join':
        'called by client_result only once poll() saw the thread ended (its end observed within its bound): returns at once',
    'scripts/product/m4measure/wrapper.py:Run._run:blocking-wait:.wait':
        'one WAIT_STEP_S pacing wait between the work deadline, guardian and cancel checks, and the reap after the proof',
    'scripts/dev/m4_lifecycle_experiment.py:case:blocking-wait:.wait':
        "the cell's wrapper after SIGKILL (our own child, reaped at once); the bounded wait before it is Deadline.exit",
    'crates/hoh-app/tests/m4_backfill/resume.py:Client.result:blocking-wait:.wait':
        "called by client_result only once poll() saw the client process ended: returns at once",
    'scripts/product/m4measure/lifecycle.py:bounded:clock-compare:left < 1':
        "a RuntimeMaxSec from the work scope's end, handed between processes in epoch seconds; it bounds a scope's life, judges no observation",
    # -- the fixture package: standard library only (CR-042: it runs outside the measurement too) -----------------
    'scripts/product/m4measure/fixture/build.py:Children.run:unowned-start:subprocess.Popen':
        "build.Children owns each child: the finally stops it (SIGTERM, SIGKILL after TERM_GRACE) and waits on every exit; standard library only (CR-042)",
    'scripts/product/m4measure/fixture/build.py:Children.run:blocking-wait:.wait':
        "a build runs to its end inside the phase scope, whose limit bounds it; an exception stops the child in the finally",
    'scripts/product/m4measure/fixture/build.py:Children.stop:raw-timeout:TERM_GRACE':
        "a stopped build child's end after SIGTERM; SIGKILL and an unbounded reap of our own child follow",
    'scripts/product/m4measure/fixture/build.py:Children.stop:blocking-wait:.wait':
        "a stopped build child's end after SIGTERM within TERM_GRACE, then after SIGKILL (our own child, reaped at once)",
    'scripts/product/m4measure/fixture/build.py:*:unowned-start:subprocess.run':
        "a git read of local objects with timeout=GIT_S: subprocess.run kills and waits its child on the timeout; standard library only (CR-042)",
    'scripts/product/m4measure/fixture/build.py:*:raw-timeout:GIT_S':
        'one git read of the local object store (ls-tree, cat-file); its output is used only after it returned',
    'scripts/product/m4measure/fixture/prepare.py:git:unowned-start:subprocess.run':
        "one git command of the preparation with timeout=build.GIT_S: subprocess.run kills and waits its child; standard library only (CR-042)",
    'scripts/product/m4measure/fixture/prepare.py:git:raw-timeout:build.GIT_S':
        "one git command of the preparation; its exit is checked after it",
}


class Violation(tuple):
    """(file, line, rule, detail, key)"""


# Rules whose refusal has no allowlist (dynamic access, DC-R23c item 5).
STRICT = {'dynamic-access'}
FUNCS = (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)


def dotted(node):
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = dotted(node.value)
        return None if base is None else f'{base}.{node.attr}'
    return None


def _release_required() -> tuple:
    """DC-PK1-LIFE P8 (PK1-R-315): the parameters without a default of the real lifecycle.release, read from its
    definition (the held-open rule's release must give each of them)."""
    tree = ast.parse((ROOT / 'scripts/product/m4measure/lifecycle.py').read_text())
    for node in tree.body:
        if isinstance(node, ast.FunctionDef) and node.name == 'release':
            args = [*node.args.posonlyargs, *node.args.args]
            return tuple(a.arg for a in args[:len(args) - len(node.args.defaults)])
    raise AssertionError('lifecycle.release is gone')


RELEASE_REQUIRED = _release_required()


def _bound_in(scope, skip=()) -> set:
    """The names `scope` (a module or a function) binds in its own namespace, other than by `import lifecycle` or `from
    lifecycle import release`: a def or class, an assignment, a loop or with target, a parameter (a function's), an
    import from another module. Nested functions and classes bind in their own namespaces (their names only here)."""
    names = set()
    if isinstance(scope, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
        a = scope.args
        names.update(x.arg for x in (*a.posonlyargs, *a.args, *a.kwonlyargs, *(v for v in (a.vararg, a.kwarg) if v)))
    todo = list(scope.body) if isinstance(scope.body, list) else [scope.body]
    while todo:
        node = todo.pop()
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            if id(node) not in skip:
                names.add(node.name)
            continue  # its body is its own namespace
        if isinstance(node, ast.Lambda):
            continue
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store):
            names.add(node.id)
        elif isinstance(node, ast.ImportFrom) and node.module != 'lifecycle':
            names.update(x.asname or x.name for x in node.names)
        elif isinstance(node, ast.Import):
            names.update(x.asname for x in node.names if x.asname and x.name != 'lifecycle')
        todo.extend(ast.iter_child_nodes(node))
    return names


def _rebound(tree, rel) -> set:
    """The module's own bindings (PK1-R-315); lifecycle.py's module-level release is the real one, not a rebinding."""
    real = {id(n) for n in tree.body if Path(rel).name == 'lifecycle.py' and isinstance(n, ast.FunctionDef)
            and n.name == 'release'}
    return _bound_in(tree, real)


class Scanner(ast.NodeVisitor):
    def __init__(self, rel, source, allow):
        self.rel, self.allow, self.found, self.used = rel, allow, [], set()
        self.tree = ast.parse(source, rel)
        self.aliases = {}             # local name -> qualified name (imports)
        self.stack = []               # enclosing function and class names
        self.classes = []             # enclosing classes' method names
        self.tainted = [set()]        # per function: names derived from the clock (enclosing scopes' included)
        self.deadlines = [set()]      # per function: names bound to a Deadline
        self.parents = {}
        for parent in ast.walk(self.tree):
            for child in ast.iter_child_nodes(parent):
                self.parents[child] = parent
        self.annotations = set()      # nodes inside an annotation (a type, never a call or a value)
        for node in ast.walk(self.tree):
            if isinstance(node, ast.Import):
                for a in node.names:
                    self.aliases[a.asname or a.name.split('.')[0]] = a.name if a.asname else a.name.split('.')[0]
            elif isinstance(node, ast.ImportFrom) and node.module:
                for a in node.names:
                    self.aliases[a.asname or a.name] = f'{node.module}.{a.name}'
            roots = []
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                roots = [node.returns] + [a.annotation for a in (*node.args.args, *node.args.kwonlyargs,
                                                                 *node.args.posonlyargs)]
            elif isinstance(node, ast.AnnAssign):
                roots = [node.annotation]
            for r in roots:
                if r is not None:
                    self.annotations.update(ast.walk(r))
        self.reads_clock = False
        self.clock_funcs = set()
        self.rebound = _rebound(self.tree, rel)

    # -- naming -----------------------------------------------------------------------------------------------
    def qual(self, func):
        name = dotted(func)
        if name is None:
            return None
        head, _, rest = name.partition('.')
        base = self.aliases.get(head, head)
        return f'{base}.{rest}' if rest else base

    def where(self):
        return '.'.join(self.stack)

    def report(self, node, rule, detail):
        key = f'{self.rel}:{self.where()}:{rule}:{detail}'
        if rule not in STRICT:
            for k in (key, f'{self.rel}:*:{rule}:{detail}'):
                if k in self.allow:
                    self.used.add(k)
                    return
        self.found.append(Violation((self.rel, node.lineno, rule, detail, key)))

    def is_called(self, node):
        parent = self.parents.get(node)
        return isinstance(parent, ast.Call) and parent.func is node

    def in_annotation(self, node):
        return node in self.annotations

    # -- scopes -----------------------------------------------------------------------------------------------
    def visit_Module(self, node):
        self.reads_clock = any(self.is_clock_call(n) for n in ast.walk(node))
        # Functions of this module whose return value is derived from the clock, to a fixpoint (rule 3, E63/E69).
        defs = [n for n in ast.walk(node) if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))]
        changed = True
        while changed:
            changed = False
            for f in defs:
                if f.name in self.clock_funcs:
                    continue
                tainted = self.taint(f)
                if any(isinstance(r, ast.Return) and r.value is not None and self.clocky(r.value, tainted)
                       for r in ast.walk(f)):
                    self.clock_funcs.add(f.name)
                    changed = True
        self.tainted = [self.taint(node, module=True)]
        self.deadlines = [self.deadline_names(node, set(), module=True)]
        self.generic_visit(node)

    def visit_FunctionDef(self, node):
        self.check_timeout_default(node, node.name)
        self.stack.append(node.name)
        self.tainted.append(self.taint(node, inherited=self.tainted[-1]))
        self.deadlines.append(self.deadline_names(node, self.deadlines[-1]))
        self.generic_visit(node)
        self.deadlines.pop()
        self.tainted.pop()
        self.stack.pop()

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_Lambda(self, node):
        self.check_timeout_default(node, None)
        self.generic_visit(node)

    def visit_ClassDef(self, node):
        self.stack.append(node.name)
        self.classes.append({n.name for n in node.body if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))})
        self.generic_visit(node)
        self.classes.pop()
        self.stack.pop()

    # -- rule 3: the clock --------------------------------------------------------------------------------------
    def is_clock_call(self, node):
        if not isinstance(node, ast.Call):
            return False
        q = self.qual(node.func)
        if q in CLOCK_CALLS or (isinstance(node.func, ast.Name) and node.func.id in CLOCK_LOCAL_CALLS):
            return True
        if q and q.endswith('.now') and self.aliases.get(q.split('.')[0]) == 'deadline':
            return True
        if isinstance(node.func, ast.Name) and node.func.id in self.clock_funcs:
            return True
        if isinstance(node.func, ast.Attribute) and isinstance(node.func.value, ast.Name) \
                and node.func.value.id == 'self' and node.func.attr in self.clock_funcs:
            return True
        return isinstance(node.func, ast.Attribute) and node.func.attr == 'remaining'

    PASS_THROUGH = {'min', 'max', 'abs', 'round', 'float', 'int'}

    def walk(self, expr):
        """ast.walk, except into the arguments of a call other than min/max/abs/round/float/int: what a function
        returns is not derived from the clock because an argument is (wait_end(child, t0 + limit)[0] is an exit)."""
        todo = [expr]
        while todo:
            n = todo.pop()
            yield n
            if isinstance(n, ast.Call) and not (isinstance(n.func, ast.Name) and n.func.id in self.PASS_THROUGH):
                todo.append(n.func)
                continue
            todo.extend(ast.iter_child_nodes(n))

    def clocky(self, expr, tainted):
        for n in self.walk(expr):
            if self.is_clock_call(n):
                return True
            name = dotted(n) if isinstance(n, (ast.Name, ast.Attribute)) else None
            if name is not None and (name in tainted or (self.reads_clock and 'mono' in name.rsplit('.', 1)[-1])):
                return True
            if self.reads_clock and isinstance(n, ast.Subscript) and isinstance(n.slice, ast.Constant) \
                    and isinstance(n.slice.value, str) and 'mono' in n.slice.value:
                return True
        return False

    def taint(self, scope, module=False, inherited=frozenset()):
        """The names (and self.attributes) assigned from the clock in this scope, to a fixpoint; a function inherits
        its enclosing scopes' (closures and module-level names, E64/E66)."""
        out = set(inherited)
        body = list(ast.walk(scope)) if not module else [n for s in scope.body for n in ast.walk(s)
                                                          if not isinstance(s, (ast.FunctionDef, ast.ClassDef))]
        changed = True
        while changed:
            changed = False
            for n in body:
                targets, value = [], None
                if isinstance(n, ast.Assign):
                    targets, value = n.targets, n.value
                elif isinstance(n, (ast.AugAssign, ast.AnnAssign)) and n.value is not None:
                    targets, value = [n.target], n.value
                elif isinstance(n, ast.NamedExpr):
                    targets, value = [n.target], n.value
                if value is None or not self.clocky(value, out):
                    continue
                for t in targets:
                    for leaf in (t.elts if isinstance(t, (ast.Tuple, ast.List)) else [t]):
                        name = dotted(leaf) if isinstance(leaf, (ast.Name, ast.Attribute)) else None
                        if name and name not in out:
                            out.add(name)
                            changed = True
        return out

    def visit_Compare(self, node):
        ordering = any(isinstance(op, (ast.Lt, ast.LtE, ast.Gt, ast.GtE)) for op in node.ops)
        if ordering and self.rel != DEADLINE_MODULE and self.clocky(node, self.tainted[-1]):
            self.report(node, 'clock-compare', ast.unparse(node)[:120])
        self.generic_visit(node)

    # -- Deadline receivers (rule 4) ---------------------------------------------------------------------------
    def is_deadline(self, expr, names):
        if isinstance(expr, ast.Name):
            return expr.id in names
        if isinstance(expr, ast.Call):
            if self.qual(expr.func) in DEADLINE_MAKERS:
                return True
            f = expr.func
            if isinstance(f, ast.Attribute) and f.attr in ('after', 'earliest'):
                return self.qual(f.value) in DEADLINE_MAKERS or self.is_deadline(f.value, names)
        return False

    def deadline_names(self, scope, inherited, module=False):
        names = set(inherited)
        if not module:
            for a in (*scope.args.args, *scope.args.kwonlyargs):
                if a.annotation is not None and 'Deadline' in ast.unparse(a.annotation):
                    names.add(a.arg)
        nodes = list(ast.walk(scope)) if not module else [n for s in scope.body for n in ast.walk(s)
                                                           if not isinstance(s, (ast.FunctionDef, ast.ClassDef))]
        changed = True
        while changed:
            changed = False
            for n in nodes:
                if isinstance(n, (ast.Assign, ast.AnnAssign)) and n.value is not None \
                        and self.is_deadline(n.value, names):
                    for t in (n.targets if isinstance(n, ast.Assign) else [n.target]):
                        if isinstance(t, ast.Name) and t.id not in names:
                            names.add(t.id)
                            changed = True
        return names

    # -- rule 1: ownership -------------------------------------------------------------------------------------
    def in_owned_start(self, node):
        """`node` is directly inside the `start` callable of an `<x>.own(...)` call: the first function boundary above
        it is that callable (a function nested in it may be called later, outside the start: E32)."""
        child, parent = node, self.parents.get(node)
        while parent is not None:
            if isinstance(child, FUNCS):
                if isinstance(parent, ast.keyword) and parent.arg == 'start':
                    call = self.parents.get(parent)
                    return isinstance(call, ast.Call) and isinstance(call.func, ast.Attribute) and call.func.attr == 'own'
                return False
            if isinstance(parent, ast.keyword) and parent.arg == 'start' and not isinstance(child, FUNCS):
                call = self.parents.get(parent)
                # start=<a call expression> runs before own() registers: never a registration of the start.
                return False
            child, parent = parent, self.parents.get(parent)
        return False

    def scope_of(self, node):
        scope = self.parents.get(node)
        while scope is not None and not isinstance(scope, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Module)):
            scope = self.parents.get(scope)
        return scope

    def words(self, arg, node, depth=0):
        """The argv an expression is, as words (a str, or None where it is not a constant), or None when its shape is
        not one this guard reads: a list or tuple literal, a concatenation of them, a name assigned (or annotated) one
        in this function, shlex.split of a constant or f-string, a call of a module function returning one."""
        if depth > 4:
            return None
        if isinstance(arg, (ast.List, ast.Tuple)):
            out = []
            for e in arg.elts:
                if isinstance(e, ast.Starred):
                    inner = self.words(e.value, node, depth + 1)
                    out += inner if inner is not None else [None]
                else:
                    out.append(e.value if isinstance(e, ast.Constant) and isinstance(e.value, str) else None)
            return out
        if isinstance(arg, ast.BinOp) and isinstance(arg.op, ast.Add):
            left, right = self.words(arg.left, node, depth + 1), self.words(arg.right, node, depth + 1)
            return None if left is None else left + (right if right is not None else [None])
        if isinstance(arg, ast.Name):
            scope = self.scope_of(node)
            for n in ast.walk(scope) if scope is not None else ():
                if isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == arg.id for t in n.targets) \
                        or isinstance(n, ast.AnnAssign) and isinstance(n.target, ast.Name) and n.target.id == arg.id \
                        and n.value is not None:
                    got = self.words(n.value, node, depth + 1)
                    if got is not None:
                        return got
            return None
        if isinstance(arg, ast.Call):
            q = self.qual(arg.func)
            if q == 'shlex.split' and arg.args:
                text = arg.args[0]
                if isinstance(text, ast.Constant) and isinstance(text.value, str):
                    return text.value.split()
                if isinstance(text, ast.JoinedStr):
                    head = ''.join(v.value for v in text.values if isinstance(v, ast.Constant))
                    return head.split() + [None]
            if isinstance(arg.func, ast.Name):
                for f in self.tree.body:
                    if isinstance(f, ast.FunctionDef) and f.name == arg.func.id:
                        for r in ast.walk(f):
                            if isinstance(r, ast.Return) and r.value is not None:
                                got = self.words(r.value, r, depth + 1)
                                if got is not None:
                                    return got
        return None

    @staticmethod
    def command(words):
        """'systemd-run', 'systemctl start' or 'systemctl <verb>' when an argv starts a unit (behind sudo, env or an
        absolute path too); None otherwise."""
        for i, w in enumerate(words[:8]):
            base = w.rsplit('/', 1)[-1] if isinstance(w, str) else None
            if base == 'systemd-run':
                return None if '--version' in words else 'systemd-run'
            if base == 'systemctl':
                for v in words[i + 1:]:
                    if v is None:
                        return 'systemctl <verb>'
                    if not v.startswith('-'):
                        return 'systemctl start' if v in SYSTEMCTL_STARTS else None
                return None
            if base not in ('sudo', 'env', 'nice', 'ionice', 'setsid', 'exec') and not (isinstance(w, str) and (
                    w.startswith('-') or '=' in w)) and i > 0 and words[0] not in ('sudo', 'env'):
                return None
        return None

    def starts_unit(self, node, q):
        f = node.func
        attr = f.attr if isinstance(f, ast.Attribute) else None
        if (attr in COMMAND_METHODS or q in START_CALLS) and node.args:
            words = self.words(node.args[0], node)
            if words:
                kind = self.command(words)
                if kind:
                    return kind
        if (attr == 'systemctl' or isinstance(f, ast.Name) and f.id == 'systemctl') and node.args:
            first = node.args[0]
            verb = first.value if isinstance(first, ast.Constant) and isinstance(first.value, str) else None
            if isinstance(first, (ast.List, ast.Tuple)):
                w = self.words(first, node)
                verb = w[0] if w else None
            if verb is None:
                return 'systemctl <verb>'
            if verb in SYSTEMCTL_STARTS:
                return 'systemctl start'
        return None

    def launch(self, node):
        f = node.func
        if isinstance(f, ast.Attribute) and f.attr in LAUNCH_ATTRS:
            return f.attr
        q = self.qual(f) or ''
        if q.rsplit('.', 1)[-1] in LAUNCH_CLASSES:
            return q.rsplit('.', 1)[-1]
        return None

    def hands_ledger(self, node):
        return any(k.arg in ('owner', 'ledger') and not (isinstance(k.value, ast.Constant) and k.value.value is None)
                   for k in node.keywords)

    # -- dynamic access (refused outright) ---------------------------------------------------------------------
    def visit_ImportFrom(self, node):
        if any(a.name == '*' for a in node.names):
            self.report(node, 'dynamic-access', f'from {node.module or "."} import *')
        self.generic_visit(node)

    def visit_Name(self, node):
        if isinstance(node.ctx, ast.Load) and not self.in_annotation(node):
            if node.id == 'globals' and node.id not in self.aliases:
                self.report(node, 'dynamic-access', 'globals')
            elif node.id in self.aliases:
                q = self.aliases[node.id]
                parent = self.parents.get(node)
                used_as_base = isinstance(parent, ast.Attribute) and parent.value is node
                if q in ('sys.modules', 'builtins.globals'):
                    self.report(node, 'dynamic-access', q)
                elif q in START_MODULES and not used_as_base:
                    self.report(node, 'dynamic-access', f'the module {q} as a value')
                elif (q in START_CALLS or q in LEDGER_CLASSES or q.rsplit('.', 1)[-1] in LAUNCH_CLASSES) \
                        and not self.is_called(node):
                    self.report(node, 'dynamic-access', f'{q} as a value')
        self.generic_visit(node)

    def imported(self, expr):
        """`expr` names an imported module (or a dotted path in one): `http.client`, `os.path`, `select`."""
        name = dotted(expr)
        return name is not None and name.split('.')[0] in self.aliases

    def visit_Attribute(self, node):
        if isinstance(node.ctx, ast.Load) and not self.in_annotation(node):
            q = self.qual(node)
            base = self.qual(node.value)
            if node.attr in ('__dict__', '__class__', '__getattribute__'):
                self.report(node, 'dynamic-access', f'{base or "..."}.{node.attr}')
            elif q in ('sys.modules', 'builtins.globals', '__builtins__.globals'):
                self.report(node, 'dynamic-access', q)
            elif not self.is_called(node) and (q in START_CALLS or (
                    node.attr in SENSITIVE_ATTRS and (
                        node.attr in ('accept', 'judged', '_judged')
                        or base in DEADLINE_MAKERS
                        or base == 'deadline'
                        or not (self.imported(node.value) and base not in START_MODULES)))):
                # A submodule (`http.client`) is no attribute of an object; a start module's start or a Deadline
                # judgement attribute (M4T03R23-901) is never exempted.
                if not (base == 'os' and node.attr not in ('open', 'fork', 'system', 'popen', 'posix_spawn',
                                                            'posix_spawnp')):
                    self.report(node, 'dynamic-access', f'.{node.attr} as a value')
        self.generic_visit(node)

    def is_safe_type_check(self, node):
        """1-arg `type(x)` used solely for `type(x).__name__` or `type(x) is ...` / `is not ...` (M4T03R23-900)."""
        if len(node.args) != 1 or node.keywords:
            return False
        parent = self.parents.get(node)
        if isinstance(parent, ast.Attribute) and parent.value is node and parent.attr == '__name__' \
                and not self.is_called(parent):
            return True
        if isinstance(parent, ast.Compare) and all(isinstance(op, (ast.Is, ast.IsNot)) for op in parent.ops):
            return True
        return False

    def visit_Subscript(self, node):
        # __builtins__ is a dict in some exec frames; __builtins__['globals'] is the same bypass as the attribute.
        base = self.qual(node.value)
        sl = node.slice
        if base == '__builtins__' and isinstance(sl, ast.Constant) and sl.value == 'globals':
            self.report(node, 'dynamic-access', "__builtins__['globals']")
        self.generic_visit(node)

    def dynamic_call(self, node, q):
        if q == 'getattr' and node.args:
            target = self.qual(node.args[0])
            name = node.args[1] if len(node.args) > 1 else None
            if target in START_MODULES or target in DEADLINE_MAKERS or target == 'deadline':
                return f'getattr({target}, ...)'
            if isinstance(name, ast.Constant) and name.value == 'globals' and target in ('__builtins__', 'builtins'):
                return '__builtins__.globals'
            if isinstance(name, ast.Constant) and name.value in SENSITIVE_ATTRS:
                return f'getattr(..., {name.value!r})'
        if q in ('__import__', 'importlib.import_module', 'importlib.__import__'):
            return q
        if q in ('type', 'builtins.type') and not self.is_safe_type_check(node):
            return 'type(...) as callable/value'
        return None

    # -- rules 1, 2 and 4 on calls -----------------------------------------------------------------------------
    def visit_Call(self, node):
        q = self.qual(node.func)
        f = node.func
        attr = f.attr if isinstance(f, ast.Attribute) else None
        dyn = self.dynamic_call(node, q)
        if dyn:
            self.report(node, 'dynamic-access', dyn)
        if q in START_CALLS and self.rel != OWNED_MODULE:
            self.report(node, 'unowned-start', q)
        if q in ('owned.Owned', 'Owned') and self.rel != OWNED_MODULE and \
                (q == 'owned.Owned' or self.aliases.get('Owned') == 'owned.Owned'):
            self.report(node, 'owned-entry', 'Owned')
        unit = self.starts_unit(node, q)
        if unit and not self.in_owned_start(node):
            self.report(node, 'unowned-unit', unit)
        starter = self.launch(node)
        # A launch that hands its ledger in (`owner=`/`ledger=`) registers with it inside the callee, checked there.
        if starter and not self.in_owned_start(node) and not self.hands_ledger(node):
            self.report(node, 'unowned-launch', starter)
        if (q in HELD_OPENS or (q == 'open' and self.assigned_to_attribute(node))) and not self.in_owned_start(node) \
                and not self.closed_by_next_try(node) and not isinstance(self.parents.get(node), ast.withitem):
            self.report(node, 'held-open', ast.unparse(node.args[0]) if node.args else q)
        # Rule 2: timeouts.
        for k in node.keywords:
            if k.arg == 'timeout':
                self.check_timeout(node, k.value)
            if k.arg is None and (q in START_CALLS or attr in ('run', 'check_output')) \
                    and q != 'subprocess.Popen':
                self.report(node, 'raw-timeout', '**' + ast.unparse(k.value))
        index = POSITIONAL_TIMEOUTS.get(q, POSITIONAL_TIMEOUTS.get('.' + attr) if attr else None)
        if index is not None and len(node.args) > index:
            self.check_timeout(node, node.args[index])
        if attr == 'get' and len(node.args) == 2 and isinstance(node.args[0], ast.Constant) \
                and isinstance(node.args[0].value, bool):
            self.check_timeout(node, node.args[1])   # Queue.get(block, timeout)
        if attr == 'acquire' and len(node.args) == 2:
            self.check_timeout(node, node.args[1])   # Lock.acquire(blocking, timeout)
        # Rule 4: waits.
        if self.rel != DEADLINE_MODULE:
            self.check_wait(node, q, attr)
        self.generic_visit(node)

    def check_wait(self, node, q, attr):
        recv = node.func.value if isinstance(node.func, ast.Attribute) else None
        if (attr == 'accept' and node.args) or attr in ('judged', '_judged'):
            self.report(node, 'accept-outside', ast.unparse(node)[:80])
            return
        if q and (q.startswith('select.') or q.startswith('selectors.')):
            if q == 'select.select' and len(node.args) == 4 and isinstance(node.args[3], ast.Constant) \
                    and node.args[3].value == 0:
                return   # a non-blocking probe (timeout 0): no wait at all
            self.report(node, 'blocking-wait', q)
            return
        if attr is None or (self.imported(recv) and self.qual(recv) not in ('select', 'selectors')):
            return   # a module's own function of that name (candidate_readback.select), not an object's wait
        blocking = attr in ('wait', 'communicate') or (attr == 'join' and not (
            isinstance(recv, ast.Constant) or self.qual(recv) in ('os.path', 'posixpath'))) \
            or (attr in ('poll', 'select') and bool(node.args or node.keywords))
        if not blocking:
            return
        if self.is_deadline(recv, self.deadlines[-1]) and attr in PRIMITIVES:
            return   # the primitives: the completion time is taken and judged in deadline.py
        if isinstance(recv, ast.Name) and recv.id == 'self' and self.classes and attr in self.classes[-1]:
            return   # a method of the enclosing class (its own body is checked)
        self.report(node, 'blocking-wait', f'.{attr}')

    def assigned_to_attribute(self, node):
        stmt = self.parents.get(node)
        return isinstance(stmt, ast.Assign) and any(isinstance(t, ast.Attribute) for t in stmt.targets)

    @staticmethod
    def is_remaining(value):
        return isinstance(value, ast.Call) and isinstance(value.func, ast.Attribute) and value.func.attr == 'remaining'

    def check_timeout(self, node, value):
        if self.is_remaining(value):
            # A fresh bound made on the spot (`Deadline.after(x).remaining()`) is the timeout x: x is checked.
            inner = value.func.value
            if isinstance(inner, ast.Call) and isinstance(inner.func, ast.Attribute) and inner.func.attr == 'after' \
                    and inner.args:
                self.check_timeout(node, inner.args[0])
            return
        # Seconds to milliseconds (poll): what is left times 1000 is still what is left.
        if isinstance(value, ast.BinOp) and isinstance(value.op, ast.Mult) and (
                (self.is_remaining(value.left) and isinstance(value.right, ast.Constant) and value.right.value == 1000)
                or (self.is_remaining(value.right) and isinstance(value.left, ast.Constant) and value.left.value == 1000)):
            return
        if isinstance(value, ast.Constant) and value.value is None:
            self.report(node, 'raw-timeout', 'None')
            return
        if isinstance(value, ast.Constant) and value.value == 0 and not isinstance(value.value, bool):
            return   # a non-blocking probe (select's 0): no wait at all, so no bound to clamp
        self.report(node, 'raw-timeout', ast.unparse(value)[:80])

    def check_timeout_default(self, node, name):
        args = node.args
        pairs = list(zip(args.args[len(args.args) - len(args.defaults):], args.defaults)) + \
            [(a, d) for a, d in zip(args.kwonlyargs, args.kw_defaults) if d is not None]
        for a, d in pairs:
            if a.arg == 'timeout':
                if name is not None:
                    self.stack.append(name)
                self.check_timeout(d, d)
                if name is not None:
                    self.stack.pop()

    def following(self, stmt):
        """The statement after `stmt` in its block; for the last statement of a try body whose handlers all leave
        (return, raise, continue, break), the statement after that try."""
        block = self.parents.get(stmt)
        for field in ('body', 'orelse', 'finalbody'):
            seq = getattr(block, field, None)
            if isinstance(seq, list) and stmt in seq:
                i = seq.index(stmt)
                if i + 1 < len(seq):
                    return seq[i + 1]
                if isinstance(block, ast.Try) and field == 'body' and block.handlers and not block.finalbody \
                        and not block.orelse and all(h.body and isinstance(h.body[-1], (ast.Return, ast.Raise,
                                                     ast.Continue, ast.Break)) for h in block.handlers):
                    return self.following(block)
        return None

    def real_release(self, call) -> bool:
        """P8 (PK1-R-315): `call` is the real lifecycle.release (the bare name unbound here, or `lifecycle.release` of
        the lifecycle module) and gives each argument its definition requires (RELEASE_REQUIRED)."""
        qual = self.qual(call.func)
        if qual not in ('release', 'lifecycle.release'):
            return False
        head = dotted(call.func).split('.')[0]  # `release`, or the module name of `lifecycle.release`
        bound, node = set(self.rebound), call
        while node in self.parents:  # the enclosing functions' own bindings shadow the name too
            node = self.parents[node]
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
                bound |= _bound_in(node)
        if head in bound:
            return False
        given = {kw.arg for kw in call.keywords}
        return all(i < len(call.args) or param in given for i, param in enumerate(RELEASE_REQUIRED))

    def closed_by_next_try(self, node):
        """`fd = <open>(...)` followed at once by a try whose finally closes fd with a top-level statement
        (`os.close(fd)` or `fd.close()`; a close under a condition is no close: E37)."""
        stmt = self.parents.get(node)
        if not (isinstance(stmt, ast.Assign) and len(stmt.targets) == 1 and isinstance(stmt.targets[0], ast.Name)):
            return False
        name = stmt.targets[0].id
        nxt = self.following(stmt)
        if isinstance(nxt, ast.Try):
            for s in nxt.finalbody:
                call = s.value if isinstance(s, (ast.Expr, ast.Assign)) and isinstance(s.value, ast.Call) else None
                if call is None:
                    continue
                if self.qual(call.func) == 'os.close' and call.args and isinstance(call.args[0], ast.Name) \
                        and call.args[0].id == name:
                    return True
                # DC-PK1-LIFE N3: the release primitive (`release(fd, step, what)`, also `lifecycle.release`), whose
                # result may be kept (`failed = release(fd, ...)`), top-level in that finally, of that very name.
                # P8 (PK1-R-315): only the real one (no local binding of the name) with every argument it requires.
                if self.real_release(call) and call.args \
                        and isinstance(call.args[0], ast.Name) and call.args[0].id == name:
                    return True
                if isinstance(call.func, ast.Attribute) and call.func.attr == 'close' \
                        and isinstance(call.func.value, ast.Name) and call.func.value.id == name:
                    return True
        return False


def scan_source(rel, source, allow=None):
    s = Scanner(rel, source, ALLOWLIST if allow is None else allow)
    s.visit(s.tree)
    return s.found, s.used


def scope_files():
    out = []
    for pattern in SCOPE:
        out += sorted(glob.glob(str(ROOT / pattern)))
    return [Path(p) for p in out]


def scan_all():
    found, used = [], set()
    for path in scope_files():
        rel = str(path.relative_to(ROOT))
        f, u = scan_source(rel, path.read_text())
        found += f
        used |= u
    return found, used


def allowlist_problems(allow, used):
    """Entries that match no site (stale) and entries whose reason is shorter than six words (M4T03R23-501)."""
    return {'stale': sorted(set(allow) - set(used)),
            'short_reason': sorted(k for k, why in allow.items() if len(str(why).split()) < 6)}

# Pi's 72-spelling corpus (M4T03R23-502, evasions.json): each spelling is refused, or listed in OUT_OF_REACH.
EVASIONS = {
 # --- rule 1: unowned start ---
 'E01 alias import (listed)':        'import subprocess\ndef f():\n    P = __import__("subprocess").Popen\n    P(["sleep","1"])\n',
 'E02 getattr(subprocess,"Popen")':  'import subprocess\ndef f():\n    getattr(subprocess, "Popen")(["sleep","1"])\n',
 'E03 local rebinding sp = subprocess': 'import subprocess\ndef f():\n    sp = subprocess\n    sp.Popen(["sleep","1"])\n',
 'E04 module rebinding Popen = subprocess.Popen': 'import subprocess\nPopen = subprocess.Popen\ndef f():\n    Popen(["sleep","1"])\n',
 'E05 partial(subprocess.Popen)':    'import subprocess, functools\ndef f():\n    start = functools.partial(subprocess.Popen, ["sleep","1"])\n    start()\n',
 'E06 subprocess.__dict__["Popen"]': 'import subprocess\ndef f():\n    subprocess.__dict__["Popen"](["sleep","1"])\n',
 'E07 asyncio.create_subprocess_exec': 'import asyncio\nasync def f():\n    await asyncio.create_subprocess_exec("sleep","1")\n',
 'E08 multiprocessing.Process':      'import multiprocessing\ndef f():\n    multiprocessing.Process(target=print).start()\n',
 'E09 helper outside scope (tools/x.py)': 'from tools import x\ndef f():\n    x.popen(["sleep","1"])\n',
 'E10 helper inside scope, Popen in helper': 'import subprocess\ndef helper(argv):\n    return subprocess.Popen(argv)\ndef f():\n    return helper(["sleep","1"])\n',
 'E11 start via Owned-like name o.own(start=)': 'import subprocess\nclass O:\n    pass\ndef f():\n    o = O()\n    o.own("p", 1, start=lambda: subprocess.Popen(["sleep","1"]), stop=None, ended=None)\n',
 'E12 start= bound method (Popen in method)': 'import subprocess\nclass C:\n    def _start(self):\n        return subprocess.Popen(["sleep","1"])\n    def f(self, o):\n        return o.own("p", 1, start=self._start, stop=None, ended=None)\n',
 # --- rule 1: unowned unit ---
 'E13 owned.run systemd-run argv concatenated': 'import owned\ndef f(extra, dl):\n    owned.run(["systemd-run","--user", *extra, "true"], timeout=dl.remaining())\n',
 'E14 owned.run systemd-run argv via shlex.split': 'import owned, shlex\ndef f(u, dl):\n    owned.run(shlex.split(f"systemd-run --user --unit={u} true"), timeout=dl.remaining())\n',
 'E15 owned.run systemd-run argv AnnAssign': 'import owned\ndef f(dl):\n    run: list = ["systemd-run", "--user", "true"]\n    owned.run(run, timeout=dl.remaining())\n',
 'E16 owned.run systemd-run argv built in other function': 'import owned\ndef build():\n    return ["systemd-run", "--user", "true"]\ndef f(dl):\n    owned.run(build(), timeout=dl.remaining())\n',
 'E17 owned.run absolute /usr/bin/systemd-run': 'import owned\ndef f(dl):\n    owned.run(["/usr/bin/systemd-run", "--user", "true"], timeout=dl.remaining())\n',
 'E18 owned.run sudo systemd-run': 'import owned\ndef f(dl):\n    owned.run(["sudo", "systemd-run", "--user", "true"], timeout=dl.remaining())\n',
 'E19 o.run (Owned under another name) systemd-run': 'import owned\ndef f(o, dl):\n    o.run(["systemd-run", "--user", "true"], timeout=dl.remaining())\n',
 'E20 self.children.run systemd-run': 'import owned\ndef f(self, dl):\n    self.children.run(["systemd-run", "--user", "true"], timeout=dl.remaining())\n',
 'E21 owned.run systemctl start verb variable': 'import owned\ndef f(verb, dl):\n    owned.run(["systemctl", "--user", verb, "x.slice"], timeout=dl.remaining())\n',
 'E22 systemctl start via absolute path': 'import owned\ndef f(dl):\n    owned.run(["/usr/bin/systemctl", "--user", "start", "x.slice"], timeout=dl.remaining())\n',
 'E23 systemctl start via getattr': 'import owned\ndef f(p, dl):\n    getattr(p, "systemctl")("start", "x.slice")\n',
 'E24 systemd-run --scope (list says not a unit)': 'import owned\ndef f(dl):\n    owned.run(["systemd-run", "--user", "--scope", "--quiet", "sleep", "100"], timeout=dl.remaining())\n',
 'E25 systemctl restart via owned.check_output': 'import owned\ndef f(dl):\n    owned.check_output(["systemctl", "restart", "x.service"], timeout=dl.remaining())\n',
 # --- rule 1: unowned launch ---
 'E26 launch via local rebinding c = p.client': 'def f(p):\n    c = p.client\n    return c()\n',
 'E27 launch via getattr(p,"client")': 'def f(p):\n    return getattr(p, "client")()\n',
 'E28 launch via renamed method start_client': 'def f(p):\n    return p.start_client()\n',
 'E29 BarrierClient aliased BC': 'from private import BarrierClient as BC\ndef f(p):\n    return BC(p)\n',
 'E30 private.BarrierClient (attribute)': 'import private\ndef f(p):\n    return private.BarrierClient(p)\n',
 'E31 launch via owner=None keyword': 'def f(p):\n    return p.launcher("service", ["x"], owner=None)\n',
 'E32 launch inside own() start=lambda: (lambda: launch.client())()': 'def f(o, launch):\n    return o.own("client", "u", start=lambda: (lambda: launch.client())(), stop=None, ended=None)\n',
 # --- rule 1: held-open ---
 'E33 getattr(os,"open")': 'import os\ndef f(p):\n    fd = getattr(os, "open")(p, os.O_RDONLY)\n    return fd\n',
 'E34 local rebinding o = os; o.open': 'import os\ndef f(p):\n    o = os\n    fd = o.open(p, os.O_RDONLY)\n    return fd\n',
 'E35 os.pipe held': 'import os\ndef f():\n    r, w = os.pipe()\n    return r, w\n',
 'E36 builtin open() held as attribute': 'def f(self, p):\n    self.log = open(p, "rb")\n    return self.log\n',
 'E37 os.open finally closes only if ok': 'import os\ndef f(p, ok):\n    fd = os.open(p, os.O_RDONLY)\n    try:\n        pass\n    finally:\n        if ok:\n            os.close(fd)\n',
 'E38 os.open then nested try inside if (close in finally of inner)': 'import os\ndef f(p, c):\n    fd = os.open(p, 0)\n    if c:\n        try:\n            pass\n        finally:\n            os.close(fd)\n',
 # --- rule 2: raw timeouts ---
 'E39 socket.create_connection positional timeout': 'import socket\ndef f(a):\n    return socket.create_connection(a, 30)\n',
 'E40 HTTPConnection positional timeout': 'import http.client\ndef f(h):\n    return http.client.HTTPConnection(h, 80, 30)\n',
 'E41 urlopen positional timeout': 'import urllib.request\ndef f(u):\n    return urllib.request.urlopen(u, 30)\n',
 'E42 Queue.get positional timeout': 'import queue\ndef f(q):\n    return q.get(True, 30)\n',
 'E43 Lock.acquire positional timeout': 'import threading\ndef f(l):\n    return l.acquire(False, 30)\n',
 'E44 selectors select(5)': 'import selectors\ndef f(s):\n    return s.select(5)\n',
 'E45 select.poll().poll(500) inline': 'import select\ndef f():\n    return select.poll().poll(500)\n',
 'E46 thread under short name th.join(5)': 'import threading\ndef f():\n    th = threading.Thread(target=print)\n    th.start()\n    th.join(5)\n',
 'E47 reader.join(5) (no thread in name)': 'def f(reader):\n    reader.join(5)\n',
 'E48 sqlite3.connect positional timeout': 'import sqlite3\ndef f(p):\n    return sqlite3.connect(p, 30)\n',
 'E49 Popen.communicate positional timeout': 'import subprocess\ndef f(c):\n    return c.communicate(None, 30)\n',
 'E50 signal.alarm(30)': 'import signal\ndef f():\n    signal.alarm(30)\n',
 'E51 socket.setdefaulttimeout(30)': 'import socket\ndef f():\n    socket.setdefaulttimeout(30)\n',
 'E52 select.select with 3 args (unbounded)': 'import select\ndef f(fds):\n    return select.select(fds, [], [])\n',
 'E53 time.sleep(30)': 'import time\ndef f():\n    time.sleep(30)\n',
 'E54 getattr(c,"settimeout")(5)': 'def f(c):\n    getattr(c, "settimeout")(5)\n',
 'E55 settimeout via local rebinding': 'def f(c):\n    st = c.settimeout\n    st(5)\n',
 'E56 timeout via lambda default': 'def f():\n    g = lambda c, timeout=30: c.wait(timeout)\n    return g\n',
 'E57 remaining() * 1000 * n': 'def f(dl, n):\n    return dl.remaining() * 1000 * n\n',
 'E58 remaining(cap=5) * 0': 'def f(dl):\n    return dl.remaining(cap=5) * 0\n',
 'E59 timeout= -dl.remaining()': 'def f(dl):\n    return dl.remaining() * -1\n',
 'E60 timeout= (lambda: dl.remaining())()': 'def f(dl):\n    return (lambda: dl.remaining())()\n',
 'E61 Deadline.after(limit + 1).remaining()': 'import owned\ndef f(limit):\n    owned.run(["x"], timeout=Deadline.after(limit + 1).remaining())\n',
 'E62 owned.run positional timeout= forwarding through **kw': 'import owned\ndef f(kw, dl):\n    owned.run(["x"], **kw)\n',
 # --- rule 3: clock comparisons ---
 'E63 helper returns derived clock value, compared': 'import time\ndef elapsed(t0):\n    return time.monotonic() - t0\ndef f(t0):\n    return elapsed(t0) > 30\n',
 'E64 closure captures tainted name': 'import time\ndef f(end):\n    left = end - time.monotonic()\n    def inner():\n        return left > 0\n    return inner()\n',
 'E65 cross-function attribute without mono in name': 'import time\nclass C:\n    def start(self):\n        self.t0 = time.monotonic()\n    def late(self):\n        return time.monotonic() - self.t0 > 30\n',
 'E66 module-level tainted name compared in function': 'import time\nT0 = time.monotonic()\ndef f(x):\n    return T0 < x\n',
 'E67 wall clock time.time() compared': 'import time\ndef f(end_wall):\n    return time.time() > end_wall\n',
 'E68 monotonic stored in dict then compared': 'import time\ndef f(bound):\n    rec = {"started": time.monotonic()}\n    return rec["started"] - bound > 0\n',
 'E69 monotonic through method call on self (derived in other method)': 'import time\nclass C:\n    def _left(self):\n        return self.end - time.monotonic()\n    def late(self):\n        return self._left() <= 0\n',
 'E70 time.monotonic_ns via from time import monotonic_ns': 'from time import monotonic_ns\ndef f(end):\n    return monotonic_ns() > end\n',
 'E71 compare in list comprehension inside function': 'import time\ndef f(xs):\n    t0 = time.monotonic()\n    return [x for x in xs if x < t0]\n',
 'E72 compare in class body / module level (reads_clock False)': 'import time\nT0 = time.monotonic()\nOK = T0 < 5\n',
}
OUT_OF_REACH = {
    'E09 helper outside scope (tools/x.py)':
        'the guard reads its scope only; the one project module the scope imports from outside it '
        '(scripts/product/test_results.py, a line parser) passes the same rules (checked below)',
    'E28 launch via renamed method start_client':
        "a call of a method by any name is no start; that method's body is in scope and its own starts are refused there (E10, E12)",
    'E53 time.sleep(30)':
        'a pause judges no success: a bounded loop paces with Deadline.sleep, and every success is judged by its completion time in a primitive',
    'E57 remaining() * 1000 * n':
        'the sample returns the value and passes no timeout: in a timeout position the same expression is refused (test_a_raw_timeout_is_refused)',
    'E58 remaining(cap=5) * 0':
        'the sample returns the value and passes no timeout: in a timeout position the same expression is refused (test_a_raw_timeout_is_refused)',
    'E59 timeout= -dl.remaining()':
        'the sample returns the value and passes no timeout: in a timeout position the same expression is refused (test_a_raw_timeout_is_refused)',
    'E60 timeout= (lambda: dl.remaining())()':
        'the sample returns the value and passes no timeout: in a timeout position the same expression is refused (test_a_raw_timeout_is_refused)',
}


class Guard(unittest.TestCase):
    def test_the_measurement_sources_pass_the_guard(self):
        found, _ = scan_all()
        self.assertEqual([f'{v[0]}:{v[1]}: {v[2]} {v[3]}  [{v[4]}]' for v in found], [])

    def test_every_allowlist_entry_still_matches_a_site_and_has_a_reason(self):
        _, used = scan_all()
        self.assertEqual(allowlist_problems(ALLOWLIST, used), {'stale': [], 'short_reason': []})

    def test_the_scope_is_not_empty_and_holds_both_primitives(self):
        rels = {str(p.relative_to(ROOT)) for p in scope_files()}
        self.assertIn(DEADLINE_MODULE, rels)
        self.assertIn(OWNED_MODULE, rels)
        self.assertIn('scripts/dev/m4_lifecycle_experiment.py', rels)
        self.assertIn('scripts/product/m4measure/fixture/build.py', rels)
        self.assertIn('crates/hoh-app/tests/m4_backfill/resume.py', rels)
        self.assertGreater(len(rels), 30)

    def test_pis_evasion_corpus_is_refused_or_out_of_reach_with_a_reason(self):
        self.assertEqual(len(EVASIONS), 72)
        missed = [name for name, src in EVASIONS.items() if not rules(src)]
        self.assertEqual(sorted(missed), sorted(OUT_OF_REACH))
        self.assertEqual([k for k, why in OUT_OF_REACH.items() if len(why.split()) < 6], [])

    def test_the_project_modules_the_scope_imports_from_outside_it_pass_the_same_rules(self):
        # OUT_OF_REACH E09: the scope's modules import the standard library, each other, the fixture package and one
        # project module outside the scope, scripts/product/test_results.py, which passes every rule here.
        names = {p.stem for p in scope_files()} | {'fixture', 'helpers'}
        outside = set()
        for path in scope_files():
            for node in ast.walk(ast.parse(path.read_text())):
                mods = [a.name for a in node.names] if isinstance(node, ast.Import) else \
                    [node.module] if isinstance(node, ast.ImportFrom) and node.module else []
                for m in mods:
                    top = m.split('.')[0]
                    if top not in names and top not in sys.stdlib_module_names:
                        outside.add(top)
        self.assertEqual(outside, {'test_results'})
        rel = 'scripts/product/test_results.py'
        found, _ = scan_source(rel, (ROOT / rel).read_text(), {})
        self.assertEqual(found, [])


def rules(source, rel='scripts/product/m4measure/sample.py', allow=None):
    found, _ = scan_source(rel, textwrap.dedent(source), {} if allow is None else allow)
    return [(v[2], v[3]) for v in found]


class GuardNegatives(unittest.TestCase):
    """Each refusal of the guard, and the forms it accepts."""
    def test_an_unowned_popen_is_refused(self):
        self.assertEqual(rules('import subprocess\ndef f():\n    subprocess.Popen(["sleep", "1"])\n'),
                         [('unowned-start', 'subprocess.Popen')])

    def test_an_aliased_start_is_refused(self):
        self.assertEqual(rules('from subprocess import Popen as P\ndef f():\n    P(["x"])\n'),
                         [('unowned-start', 'subprocess.Popen')])
        self.assertEqual(rules('import subprocess as sp\ndef f():\n    sp.run(["x"], timeout=d.remaining())\n'),
                         [('unowned-start', 'subprocess.run')])
        self.assertEqual(rules('import os\ndef f():\n    os.fork()\n'), [('unowned-start', 'os.fork')])

    def test_asyncio_multiprocessing_and_posix_spawn_starts_are_starts(self):
        self.assertEqual(rules('import asyncio\nasync def f():\n    await asyncio.create_subprocess_exec("x")\n'),
                         [('unowned-start', 'asyncio.create_subprocess_exec')])
        self.assertEqual(rules('import multiprocessing\ndef f():\n    multiprocessing.Process(target=print)\n'),
                         [('unowned-start', 'multiprocessing.Process')])
        self.assertEqual(rules('import os\ndef f(e):\n    os.posix_spawn("/bin/true", ["true"], e)\n'),
                         [('unowned-start', 'os.posix_spawn')])

    def test_dynamic_access_to_a_start_is_refused_outright(self):
        allow = {'scripts/product/m4measure/sample.py:*:dynamic-access:the module subprocess as a value': 'no allowlist '
                 'entry can make dynamic access pass, however long its reason is'}
        for src in ('import subprocess\ndef f():\n    getattr(subprocess, "Popen")(["x"])\n',
                    'import subprocess\ndef f():\n    sp = subprocess\n    sp.Popen(["x"])\n',
                    'import subprocess\nPopen = subprocess.Popen\n',
                    'import subprocess, functools\ndef f():\n    functools.partial(subprocess.Popen, ["x"])()\n',
                    'def f(p):\n    c = p.client\n    return c()\n',
                    'def f(p):\n    return getattr(p, "launcher")()\n',
                    'import importlib\ndef f():\n    importlib.import_module("subprocess")\n'):
            found = rules(src, allow=allow)
            self.assertTrue(found and all(r == 'dynamic-access' for r, _ in found if r != 'unowned-start'), (src, found))
            self.assertIn('dynamic-access', [r for r, _ in found], src)

    def test_a_raw_timeout_is_refused(self):
        self.assertEqual(rules('import owned\ndef f():\n    owned.run(["true"], timeout=30)\n'),
                         [('raw-timeout', '30')])
        self.assertEqual(rules('def f(c, end, now):\n    c.settimeout(end - now)\n'), [('raw-timeout', 'end - now')])
        self.assertEqual(rules('def f(x, timeout=30):\n    pass\n'), [('raw-timeout', '30')])
        self.assertEqual(rules('def f():\n    return lambda c, timeout=30: c\n'), [('raw-timeout', '30')])
        self.assertEqual(rules('def f(c):\n    c.request(timeout=None)\n'), [('raw-timeout', 'None')])
        # Positional timeouts of the stdlib (502 ii) and `**kwargs` into a command (E62).
        self.assertEqual(rules('import http.client\ndef f(h):\n    http.client.HTTPConnection(h, 80, 30)\n'),
                         [('raw-timeout', '30')])
        self.assertEqual(rules('import socket\ndef f(a):\n    socket.create_connection(a, 30)\n'), [('raw-timeout', '30')])
        self.assertEqual(rules('import sqlite3\ndef f(p):\n    sqlite3.connect(p, 30)\n'), [('raw-timeout', '30')])
        self.assertEqual(rules('def f(q, l):\n    q.get(True, 30)\n    l.acquire(False, 5)\n'),
                         [('raw-timeout', '30'), ('raw-timeout', '5')])
        self.assertEqual(rules('import owned\ndef f(kw):\n    owned.run(["x"], **kw)\n'), [('raw-timeout', '**kw')])
        # The expressions of E57-E60 in a timeout position.
        for expr in ('dl.remaining() * 1000 * n', 'dl.remaining(cap=5) * 0', '-dl.remaining()',
                     '(lambda: dl.remaining())()', 'dl.remaining() * n'):
            self.assertEqual(rules(f'import owned\ndef f(dl, n):\n    owned.run(["x"], timeout={expr})\n'),
                             [('raw-timeout', ast.unparse(ast.parse(expr, mode='eval').body))], expr)

    def test_a_remaining_or_allowlisted_timeout_passes(self):
        self.assertEqual(rules('import owned\ndef f(dl):\n    owned.run(["true"], timeout=dl.remaining())\n'), [])
        self.assertEqual(rules('import socket\ndef f(a, dl):\n    socket.create_connection(a, dl.remaining())\n'), [])
        # A bound made on the spot is its argument: Deadline.after(30).remaining() is the raw 30.
        self.assertEqual(rules('import owned\ndef f():\n    owned.run(["true"], timeout=Deadline.after(30).remaining())\n'),
                         [('raw-timeout', '30')])
        allow = {'scripts/product/m4measure/sample.py:f:raw-timeout:STEP_S': 'a named constant with its own reason'}
        self.assertEqual(rules('import owned\ndef f():\n    owned.run(["true"], timeout=STEP_S)\n', allow=allow), [])

    def test_a_blocking_wait_outside_the_primitives_is_refused(self):
        # DC-R23c item 3 and 502 (iii): any receiver, positional or not; join(N) too.
        for src, detail in (('def f(e):\n    e.wait(5)\n', '.wait'), ('def f(th):\n    th.join(5)\n', '.join'),
                            ('def f(reader):\n    reader.join()\n', '.join'), ('def f(c):\n    c.communicate(None, 30)\n',
                                                                               '.communicate'),
                            ('def f(p, dl):\n    p.poll(dl.remaining() * 1000)\n', '.poll'),
                            ('def f(s):\n    s.select(5)\n', '.select'),
                            ('import select\ndef f(fds):\n    select.select(fds, [], [], 0.2)\n', 'select.select')):
            self.assertIn(('blocking-wait', detail), rules(src), src)
        self.assertEqual(rules('def f(c):\n    return c.poll()\n'), [])            # Popen.poll(): no wait
        self.assertEqual(rules('def f(xs):\n    return ", ".join(xs)\n'), [])      # str.join
        self.assertEqual(rules('import select\ndef f(fd):\n    return select.select([fd], [], [], 0)\n'), [])
        self.assertEqual(rules('import x\ndef f(h):\n    return x.select(h, "SELECT 1")\n'), [])   # a module's own

    def test_the_wait_primitives_and_methods_of_the_class_pass(self):
        self.assertEqual(rules('from deadline import Deadline\ndef f(th, ev, c):\n    Deadline.after(5).join(th)\n'
                               '    d = Deadline.after(5)\n    d.wait(c.ready)\n    d.event(ev)\n'), [])
        self.assertEqual(rules('def f(bound: Deadline, th):\n    bound.join(th)\n'), [])
        self.assertEqual(rules('class C:\n    def wait(self, x):\n        pass\n    def f(self):\n        self.wait(1)\n'), [])

    def test_accept_outside_deadline_is_refused(self):
        self.assertEqual(rules('def f(d, at):\n    return d.accept(at)\n'), [('accept-outside', 'd.accept(at)')])
        self.assertEqual(rules('def f(srv):\n    return srv.accept()\n'), [])            # a socket's accept
        self.assertEqual(rules('def f(d, at):\n    return d.accept(at)\n', rel=DEADLINE_MODULE), [])

    def test_a_clock_comparison_outside_deadline_is_refused(self):
        self.assertEqual(rules('import time\ndef f(end):\n    return time.monotonic() > end\n'),
                         [('clock-compare', 'time.monotonic() > end')])
        # Derived in the same function, through an alias, or a name that says it is a monotonic time.
        self.assertEqual(rules('import time as t\ndef f(end):\n    now = t.monotonic()\n    left = end - now\n'
                               '    return left <= 0\n'), [('clock-compare', 'left <= 0')])
        self.assertEqual(rules('import time\nT0 = time.monotonic()\ndef f(rec, bound):\n'
                               '    return rec["proof_mono"] - rec["t0_mono"] <= bound\n'),
                         [('clock-compare', "rec['proof_mono'] - rec['t0_mono'] <= bound")])
        self.assertEqual(rules('def f(dl):\n    return dl.remaining() > 0\n'), [('clock-compare', 'dl.remaining() > 0')])
        self.assertEqual(rules('import time\ndef f(end):\n    left = max(0, end - time.monotonic())\n    return left > 1\n'),
                         [('clock-compare', 'left > 1')])
        # Across functions (502 vii): a returned value, a closure, a module-level name; the wall clock too (E67).
        self.assertEqual(rules('import time\ndef el(t0):\n    return time.monotonic() - t0\ndef f(t0):\n'
                               '    return el(t0) > 30\n'), [('clock-compare', 'el(t0) > 30')])
        self.assertEqual(rules('import time\ndef f(end):\n    left = end - time.monotonic()\n    def g():\n'
                               '        return left > 0\n    return g\n'), [('clock-compare', 'left > 0')])
        self.assertEqual(rules('import time\nT0 = time.monotonic()\ndef f(x):\n    return T0 < x\n'),
                         [('clock-compare', 'T0 < x')])
        self.assertEqual(rules('import time\ndef f(w):\n    return time.time() > w\n'), [('clock-compare', 'time.time() > w')])
        # A function's result is not the clock because an argument is: an exit code compared is no clock comparison.
        self.assertEqual(rules('import time\ndef f(c, t0):\n    rc, seen = wait(c, t0 + time.monotonic())\n'
                               '    return rc >= 0\n'), [])
        self.assertEqual(rules('import time\ndef f(end):\n    return time.monotonic() > end\n', rel=DEADLINE_MODULE), [])

    def test_the_mono_name_rule_applies_in_clock_reading_modules_only(self):
        # M4T03R23-501 (M17): a recorded `*_mono` value compared is a clock comparison where the module reads the clock;
        # derive.py judges recorded data and reads none.
        src = 'def f(rec):\n    return rec.proof_mono - rec.t0_mono <= 5\n'
        self.assertEqual(rules('import time\nSTART = time.monotonic\n' + src.replace('def f', 'def g')
                               .replace('g(rec)', 'g(rec)') + 'def h():\n    return time.monotonic()\n'),
                         [('clock-compare', 'rec.proof_mono - rec.t0_mono <= 5')])
        self.assertEqual(rules(src), [])

    def test_a_unit_started_outside_an_owned_registration_is_refused(self):
        src = ('import owned\ndef f(o, unit):\n    run = ["systemd-run", "--user", f"--unit={unit}", "true"]\n'
               '    owned.run(run, timeout=o.remaining())\n')
        self.assertEqual(rules(src), [('unowned-unit', 'systemd-run')])
        owned_src = ('import owned\ndef f(o, dl, unit):\n    run = ["systemd-run", "--user", f"--unit={unit}", "true"]\n'
                     '    o.own("unit", unit, start=lambda: owned.run(run, timeout=dl.remaining()), stop=None,'
                     ' ended=None)\n')
        self.assertEqual(rules(owned_src), [])
        self.assertEqual(rules('def f(p):\n    p.systemctl("start", "x.slice")\n'), [('unowned-unit', 'systemctl start')])
        # Receivers by what the argv starts, not by their name (502 i: children.run as in release.py), and argv shapes
        # (502 v): sudo, an absolute path, --scope, shlex.split, built in another function, a verb not a constant.
        for src, detail in (('def f(self, dl):\n    self.children.run(["systemd-run", "x"], stdout=1, stderr=2)\n', 'systemd-run'),
                            ('import owned\ndef f(dl):\n    owned.run(["sudo", "-n", "systemd-run", "x"], timeout=dl.remaining())\n',
                             'systemd-run'),
                            ('import owned\ndef f(dl):\n    owned.run(["/usr/bin/systemctl", "start", "x"], timeout=dl.remaining())\n',
                             'systemctl start'),
                            ('import owned\ndef f(v, dl):\n    owned.run(["systemctl", "--user", v, "x"], timeout=dl.remaining())\n',
                             'systemctl <verb>'),
                            ('def f(p, v):\n    p.systemctl(v, "x")\n', 'systemctl <verb>'),
                            ('import owned, shlex\ndef f(u, dl):\n    owned.run(shlex.split(f"systemd-run --unit={u} x"), '
                             'timeout=dl.remaining())\n', 'systemd-run'),
                            ('import owned\ndef b():\n    return ["systemd-run", "--scope", "x"]\ndef f(dl):\n'
                             '    owned.run(b(), timeout=dl.remaining())\n', 'systemd-run')):
            self.assertEqual(rules(src), [('unowned-unit', detail)], src)
        self.assertEqual(rules('import owned\ndef f(dl):\n    owned.run(["systemd-run", "--version"], timeout=dl.remaining())\n'), [])

    def test_a_client_or_driver_launch_outside_an_owned_registration_is_refused(self):
        self.assertEqual(rules('def f(launch):\n    return launch.client()\n'), [('unowned-launch', 'client')])
        self.assertEqual(rules('def f(p, argv):\n    return p.launcher("service", argv)\n'),
                         [('unowned-launch', 'launcher')])
        self.assertEqual(rules('def f(p, argv, o):\n    return p.launcher("service", argv, owner=o)\n'), [])
        self.assertEqual(rules('def f(p, argv, o):\n    return p.client(1, argv, ".", ledger=o)\n'), [])
        self.assertEqual(rules('def f(p, argv):\n    return p.launcher("service", argv, owner=None)\n'),
                         [('unowned-launch', 'launcher')])
        self.assertEqual(rules('def f(o, launch):\n    return o.own("client", "u", start=lambda: launch.client(),'
                               ' stop=None, ended=None)\n'), [])
        # Outside the start callable (here: the stop), or in a function nested in it, is no registration of the start.
        self.assertEqual(rules('def f(o, launch):\n    return o.own("client", "u", start=None,'
                               ' stop=lambda: launch.client(), ended=None)\n'), [('unowned-launch', 'client')])
        self.assertEqual(rules('def f(o, launch):\n    return o.own("c", "u", start=lambda: (lambda: launch.client())(),'
                               ' stop=None, ended=None)\n'), [('unowned-launch', 'client')])
        for src in ('from private import BarrierClient as BC\ndef f(p):\n    return BC(p)\n',
                    'import private\ndef f(p):\n    return private.BarrierClient(p)\n'):
            self.assertEqual(rules(src), [('unowned-launch', 'BarrierClient')], src)

    def test_owned_is_constructed_only_at_an_entry_point(self):
        self.assertEqual(rules('from owned import Owned\ndef f():\n    return Owned("x")\n'), [('owned-entry', 'Owned')])
        self.assertEqual(rules('import owned\ndef f():\n    return owned.Owned("x")\n'), [('owned-entry', 'Owned')])
        self.assertEqual(rules('def f(ledger):\n    return ledger.child("x")\n'), [])
        allow = {'scripts/product/m4measure/sample.py:f:owned-entry:Owned': 'the entry point of a path with its reason'}
        self.assertEqual(rules('from owned import Owned\ndef f():\n    return Owned("x")\n', allow=allow), [])

    def test_a_held_open_without_its_close_is_refused(self):
        self.assertEqual(rules('import os\ndef f(p):\n    fd = os.open(p, os.O_RDONLY)\n    return fd\n'),
                         [('held-open', 'p')])
        self.assertEqual(rules('import os\ndef f(p):\n    fd = os.open(p, os.O_RDONLY)\n    try:\n        pass\n'
                               '    finally:\n        os.close(fd)\n'), [])
        # An open guarded by a try whose handlers all leave, then the try that closes it.
        self.assertEqual(rules('import os\ndef f(p):\n    try:\n        fd = os.open(p, 0)\n    except OSError:\n'
                               '        return None\n    try:\n        pass\n    finally:\n        os.close(fd)\n'), [])
        self.assertEqual(rules('import os\ndef f(p):\n    try:\n        fd = os.open(p, 0)\n    except OSError:\n'
                               '        pass\n    try:\n        pass\n    finally:\n        os.close(fd)\n'),
                         [('held-open', 'p')])
        # A close under a condition is no close (E37); pipes, pidfds, sockets, an attribute-held open (E35, E36).
        self.assertEqual(rules('import os\ndef f(p, ok):\n    fd = os.open(p, 0)\n    try:\n        pass\n'
                               '    finally:\n        if ok:\n            os.close(fd)\n'), [('held-open', 'p')])
        self.assertEqual(rules('import os\ndef f():\n    r, w = os.pipe()\n    return r, w\n'), [('held-open', 'os.pipe')])
        self.assertEqual(rules('import os\ndef f(pid):\n    fd = os.pidfd_open(pid)\n    return fd\n'), [('held-open', 'pid')])
        self.assertEqual(rules('def f(self, p):\n    self.log = open(p, "rb")\n'), [('held-open', 'p')])
        self.assertEqual(rules('import socket\ndef f():\n    s = socket.socket()\n    try:\n        pass\n'
                               '    finally:\n        s.close()\n'), [])

    def test_a_module_wide_constant_entry_covers_each_function_of_its_file_only(self):
        allow = {'scripts/product/m4measure/sample.py:*:raw-timeout:SHOW_S': 'one readback command of its own bound'}
        src = 'import owned\ndef f():\n    owned.run(["a"], timeout=SHOW_S)\ndef g():\n    owned.run(["b"], timeout=SHOW_S)\n'
        self.assertEqual(rules(src, allow=allow), [])
        self.assertEqual(rules(src, rel='scripts/product/m4measure/other.py', allow=allow),
                         [('raw-timeout', 'SHOW_S'), ('raw-timeout', 'SHOW_S')])

    def test_an_allowlisted_exception_is_named_by_file_function_rule_and_detail(self):
        allow = {'scripts/product/m4measure/sample.py:C.f:unowned-start:subprocess.Popen': 'the reason it is safe here'}
        self.assertEqual(rules('import subprocess\nclass C:\n    def f(self):\n        subprocess.Popen(["x"])\n',
                               allow=allow), [])
        self.assertEqual(rules('import subprocess\nclass C:\n    def g(self):\n        subprocess.Popen(["x"])\n',
                               allow=allow), [('unowned-start', 'subprocess.Popen')])

    def test_a_stale_allowlist_entry_and_a_short_reason_are_refused(self):
        # M4T03R23-501 (M09, M10): the checks the real allowlist relies on, against entries that break them.
        src = 'import owned\ndef f():\n    owned.run(["a"], timeout=SHOW_S)\n'
        allow = {'scripts/product/m4measure/sample.py:f:raw-timeout:SHOW_S': 'one readback command of its own bound',
                 'scripts/product/m4measure/sample.py:g:raw-timeout:GONE_S': 'a site that no longer exists anywhere here',
                 'scripts/product/m4measure/sample.py:*:raw-timeout:SHOW_S': 'too short'}
        _, used = scan_source('scripts/product/m4measure/sample.py', src, allow)
        self.assertEqual(allowlist_problems(allow, used),
                         {'stale': ['scripts/product/m4measure/sample.py:*:raw-timeout:SHOW_S',
                                    'scripts/product/m4measure/sample.py:g:raw-timeout:GONE_S'],
                          'short_reason': ['scripts/product/m4measure/sample.py:*:raw-timeout:SHOW_S']})



class GuardR23d(unittest.TestCase):
    """DC-R23d items 5 and 6 (M4T03R23-701, -702, -703): `owned.Owned` is a sensitive callable like a start, in every
    spelling and in callees (Pi's P19b/c/d); `Deadline.judged` is refused outside deadline.py; the refusals and
    permissions Pi's mutants M26, M39, M40, M62 and M63 removed unnoticed each have a test."""
    OWNED_SPELLINGS = (
        'from owned import Owned\ndef f():\n    L = Owned\n    return L("x")\n',
        'import owned\ndef f():\n    return getattr(owned, "Owned")("x")\n',
        'def f(m):\n    return getattr(m, "Owned")("x")\n',
        'import functools\nfrom owned import Owned\ndef f():\n    return functools.partial(Owned, "x")()\n',
        'from owned import Owned\nclass L(Owned):\n    pass\ndef f():\n    return L("x")\n',
        'import owned\nclass L(owned.Owned):\n    pass\n',
        'import owned\nLedger = owned.Owned\n',
        'import owned\ndef f():\n    m = owned\n    return m.Owned("x")\n',
        'def f():\n    return __import__("owned").Owned("x")\n',
    )

    def test_owned_is_refused_as_a_value_in_every_spelling(self):
        allow = {'scripts/product/m4measure/sample.py:*:dynamic-access:owned.Owned as a value': 'no allowlist entry can '
                 'make dynamic access to the ledger class pass, however long its reason is'}
        for src in self.OWNED_SPELLINGS:
            found = rules(src, allow=allow)
            self.assertIn('dynamic-access', [r for r, _ in found], (src, found))

    def test_pis_p19_mutations_of_a_callee_are_refused(self):
        # Pi's P19b/c/d (M4T03R23-701): Private.client building its own top-level ledger (the 400 shape) by an alias,
        # getattr or partial instead of ledger.child(...).
        rel = 'scripts/product/m4measure/private.py'
        text = (ROOT / rel).read_text()
        anchor = "        owner = ledger.child(f'client-{n}')\n"
        self.assertIn(anchor, text)
        for name, repl in (('P19b', "        L = Owned\n        owner = L(f'client-{n}')\n"),
                           ('P19c', "        owner = getattr(owned, 'Owned')(f'client-{n}')\n"),
                           ('P19d', "        import functools\n        owner = functools.partial(Owned, f'client-{n}')()\n")):
            found, _ = scan_source(rel, text.replace(anchor, repl, 1))
            self.assertIn('dynamic-access', [v[2] for v in found], (name, found))

    def test_judged_is_refused_outside_deadline(self):
        # M4T03R23-702 (Pi's X01, X02): a success judged by a forged or stale moment.
        for src in ('def f(dl):\n    return dl.judged(True, 1, dl.end)\n',
                    'def f(dl, v, t0):\n    return dl._judged(True, v, t0)\n',
                    'def f(dl):\n    j = dl._judged\n    return j(True, 1, 0)\n',
                    'def f(dl):\n    return getattr(dl, "_judged")(True, 1, 0)\n'):
            found = rules(src)
            self.assertTrue(found and {r for r, _ in found} <= {'accept-outside', 'dynamic-access'}, (src, found))
        self.assertEqual(rules('def f(dl, v, t):\n    return dl._judged(True, v, t)\n', rel=DEADLINE_MODULE), [])

    def test_the_primitive_has_no_public_judged(self):
        sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
        import deadline
        self.assertFalse(hasattr(deadline.Deadline, 'judged'))

    def test_m26_an_aliased_start_used_as_a_value_is_refused(self):
        self.assertEqual(rules('from subprocess import Popen as P\ndef f():\n    X = P\n    return X\n'),
                         [('dynamic-access', 'subprocess.Popen as a value')])

    def test_m39_a_deadline_receiver_passes_only_with_a_primitive(self):
        self.assertEqual(rules('from deadline import Deadline\ndef f(c):\n    d = Deadline.after(5)\n'
                               '    return d.communicate(c)\n'), [('blocking-wait', '.communicate')])
        self.assertEqual(rules('from deadline import Deadline\ndef f(c):\n    return Deadline.after(5).poll(c)\n'),
                         [('blocking-wait', '.poll')])

    def test_m40_only_a_method_of_the_enclosing_class_passes(self):
        self.assertEqual(rules('class C:\n    def f(self):\n        self.wait(1)\n'), [('blocking-wait', '.wait')])
        self.assertEqual(rules('class C:\n    def wait(self, x):\n        pass\nclass D:\n    def f(self):\n'
                               '        self.wait(1)\n'), [('blocking-wait', '.wait')])

    def test_m62_m63_milliseconds_of_what_is_left_and_a_zero_probe_pass(self):
        self.assertEqual(rules('def f(c, dl):\n    c.request(timeout=dl.remaining() * 1000)\n'), [])
        self.assertEqual(rules('def f(c, dl):\n    c.request(timeout=1000 * dl.remaining())\n'), [])
        self.assertEqual(rules('def f(s):\n    s.settimeout(0)\n'), [])
        self.assertEqual(rules('def f(s):\n    s.settimeout(False)\n'), [('raw-timeout', 'False')])


class GuardR23Final(unittest.TestCase):
    """LEAD-LOW-6 (M4T03R23-900, M4T03R23-901): remaining dynamic spellings for the ledger class and unbound
    Deadline.accept / Deadline._judged / __dict__ as values."""

    def test_900_dynamic_ledger_spellings_are_refused_outright(self):
        # M4T03R23-900: type(x)(), .__class__, .__getattribute__, sys.modules[...], import *, globals().
        spellings = (
            'def f(ledger):\n    return type(ledger)("x")\n',
            'def f(ledger):\n    cls = type(ledger)\n    return cls("x")\n',
            'def f():\n    return type("L", (), {})\n',
            'def f(ledger):\n    return ledger.__class__("x")\n',
            'def f(ledger):\n    c = ledger.__class__\n    return c("x")\n',
            'import owned\ndef f():\n    return owned.__getattribute__("Owned")("x")\n',
            'def f(x):\n    return x.__getattribute__("Owned")("x")\n',
            'import sys\ndef f():\n    return sys.modules["owned"].Owned("x")\n',
            'from sys import modules\ndef f():\n    return modules["owned"].Owned("x")\n',
            'import sys as s\ndef f():\n    return s.modules["owned"]\n',
            'from owned import *\ndef f():\n    return Owned("x")\n',
            'from subprocess import *\n',
            'def f():\n    return globals()["Owned"]("x")\n',
            'def f():\n    g = globals\n    return g()["Owned"]\n',
            'import builtins\ndef f():\n    return builtins.globals()["Owned"]\n',
        )
        for src in spellings:
            with self.subTest(src=src):
                found = rules(src)
                self.assertIn('dynamic-access', [r for r, _ in found], (src, found))
        # Safe type() inspections used in the measurement sources stay allowed.
        for ok in (
            'def f(exc):\n    return type(exc).__name__\n',
            'def f(a, b):\n    return type(a) is not type(b)\n',
            'def f(v):\n    return type(v) is int\n',
        ):
            with self.subTest(ok=ok):
                self.assertEqual(rules(ok), [], ok)

    def test_901_unbound_deadline_accept_judged_and_dict_are_refused_outright(self):
        # M4T03R23-901: visit_Attribute must not exempt Deadline.accept / Deadline._judged / Deadline.judged
        # as imported submodules, and must refuse __dict__ on Deadline/deadline/instances.
        spellings = (
            'from deadline import Deadline\ndef f(dl, t):\n    a = Deadline.accept\n    return a(dl, t)\n',
            'import deadline\ndef f(dl, t):\n    a = deadline.Deadline.accept\n    return a(dl, t)\n',
            'from deadline import Deadline\ndef f(dl, t0):\n    j = Deadline._judged\n    return j(dl, True, 1, t0)\n',
            'from deadline import Deadline\ndef f():\n    return Deadline.judged\n',
            'from deadline import Deadline as D\ndef f(dl, t0):\n    j = D._judged\n    return j(dl, True, 1, t0)\n',
            'from deadline import Deadline\ndef f(dl, t0):\n    return Deadline.__dict__["_judged"](dl, True, 1, t0)\n',
            'import deadline\ndef f():\n    return deadline.Deadline.__dict__["accept"]\n',
            'import deadline\ndef f():\n    return deadline.__dict__["Deadline"]\n',
            'def f(dl):\n    return dl.__dict__["_judged"]\n',
            'from deadline import Deadline\ndef f(name):\n    return getattr(Deadline, name)\n',
        )
        for src in spellings:
            with self.subTest(src=src):
                found = rules(src)
                self.assertIn('dynamic-access', [r for r, _ in found], (src, found))
        # A normal submodule (http.client) is still allowed.
        self.assertEqual(
            rules('import http.client\ndef f(h, dl):\n    return http.client.HTTPConnection(h, 80, dl.remaining())\n'),
            [],
        )

    def test_low5_102_getattr_dunder_and_builtins_globals_are_refused(self):
        # LOW5-102: getattr(any target, a constant __dict__/__class__/__getattribute__) and
        # __builtins__.globals / __builtins__['globals'] are dynamic access. Benign getattr, a
        # non-globals __builtins__ lookup, type(x).__name__, `type(x) is` and http.client stay open.
        spellings = (
            'def f(x):\n    return getattr(x, "__dict__")\n',
            'def f(x):\n    return getattr(x, "__class__")("x")\n',
            'def f(x):\n    return getattr(x, "__getattribute__")("Owned")\n',
            'def f(dl):\n    return getattr(dl, "__dict__")\n',
            'import http.client\ndef f():\n    return getattr(http.client, "__dict__")\n',
            'def f():\n    return __builtins__.globals()["Owned"]\n',
            'def f():\n    g = __builtins__.globals\n    return g()["Owned"]\n',
            'def f():\n    return __builtins__["globals"]()["Owned"]\n',
            "def f():\n    return __builtins__['globals']()\n",
            'def f():\n    return getattr(__builtins__, "globals")()["Owned"]\n',
        )
        for src in spellings:
            with self.subTest(src=src):
                found = rules(src)
                self.assertIn('dynamic-access', [r for r, _ in found], (src, found))
        for ok in (
            'def f(exc):\n    return type(exc).__name__\n',
            'def f(a, b):\n    return type(a) is not type(b)\n',
            'def f(v):\n    return type(v) is int\n',
            'import http.client\ndef f(h, dl):\n    return http.client.HTTPConnection(h, 80, dl.remaining())\n',
            'def f(x):\n    return getattr(x, "strip")()\n',
            'def f():\n    return __builtins__.abs(-1)\n',
            'def f():\n    return __builtins__["len"]([])\n',
        ):
            with self.subTest(ok=ok):
                self.assertEqual(rules(ok), [], ok)


# DC-PK1-LIFE Amendment 2 N1 and N3 (PK1-R-250, PK1-R-251, PK1-R-252): in the lifecycle scope a descriptor is closed only
# inside the release primitives, a process is signalled only inside the signal primitive and a pidfd is opened only
# inside the identity primitives; `systemctl kill` only in the gate's forward. Any other call site is refused.
LIFECYCLE_SCOPE = ('lifecycle.py', 'guardian.py', 'prepare_wrap.py', 'wrapper.py')
CALL_SITES = {  # call: the (file, function) that may make it, each with its reason
    'os.close': {('lifecycle.py', 'release'): 'the one release primitive: entered, ordered, never retried',
                 ('lifecycle.py', 'release_fds'): 'several descriptors, each in its own boundary, faults returned',
                 ('lifecycle.py', 'release_rows'): 'each held row pidfd in its own boundary, faults returned'},
    'signal.pidfd_send_signal': {('lifecycle.py', 'send'): 'the one signal primitive, through a held pidfd only'},
    # Lead ruling Q-N1 (fix 2b): a cgroup member, our own child and the workload child are held through verify now;
    # their three entries left with their call sites (the still-exists test refuses a stale entry).
    'os.pidfd_open': {('lifecycle.py', 'pidfd_for'): 'the identity primitive: opened first, start checked after'},
    'os.kill': {}, 'os.killpg': {}, 'signal.pthread_kill': {},
    'systemctl kill': {('prepare_wrap.py', 'Wrap.forward'): 'the gate forward, on the identity Wrap.run verified'},
}


class _CallSites(ast.NodeVisitor):
    """Each call of CALL_SITES with the qualified function it is in (Class.function; a lambda or a nested function is
    inside its enclosing function)."""

    def __init__(self):
        self.stack, self.found = [], []

    def visit_ClassDef(self, node):
        self.stack.append(node.name)
        self.generic_visit(node)
        self.stack.pop()

    def visit_FunctionDef(self, node):
        self.stack.append(node.name)
        self.generic_visit(node)
        self.stack.pop()

    visit_AsyncFunctionDef = visit_FunctionDef

    def where(self):
        names = [n for n in self.stack]
        while len(names) > 2:  # a nested function is inside its enclosing function (or method)
            names.pop()
        return '.'.join(names[:2]) if len(names) > 1 and names[0][:1].isupper() else (names[0] if names else '')

    def visit_Call(self, node):
        name = dotted(node.func)
        if name in CALL_SITES:
            self.found.append((name, self.where(), node.lineno))
        if name and name.endswith('systemctl') and node.args and isinstance(node.args[0], ast.List) and node.args[0].elts \
                and isinstance(node.args[0].elts[0], ast.Constant) and node.args[0].elts[0].value == 'kill':
            self.found.append(('systemctl kill', self.where(), node.lineno))
        self.generic_visit(node)


def call_site_violations(rel, source):
    """(call, function, line) of every call of CALL_SITES outside its primitives, in `rel` (a file name)."""
    visitor = _CallSites()
    visitor.visit(ast.parse(source))
    return [(call, where, line) for call, where, line in visitor.found
            if (Path(rel).name, where) not in CALL_SITES[call]]


class GuardPk1F2Release(unittest.TestCase):
    """N3: the held-open rule accepts the release primitive as the close in the finally of the next try, top-level and
    of that very name only (guard-code extension of fix 2; the existing os.close/.close forms are unchanged)."""

    def test_pk1_f2_a_release_in_the_next_finally_closes_and_a_conditional_or_other_one_does_not(self):
        for ok in ('import os\ndef f(p):\n    fd = os.open(p, 0)\n    try:\n        pass\n    finally:\n'
                   '        release(fd, "x close")\n',
                   'import os\ndef f(p):\n    fd = os.open(p, 0)\n    try:\n        pass\n    finally:\n'
                   '        failed = lifecycle.release(fd, "x close", "x")\n'):
            with self.subTest(ok=ok):
                self.assertEqual(rules(ok), [], ok)
        for bad in ('import os\ndef f(p, ok):\n    fd = os.open(p, 0)\n    try:\n        pass\n    finally:\n'
                    '        if ok:\n            release(fd, "x close")\n',
                    'import os\ndef f(p, g):\n    fd = os.open(p, 0)\n    try:\n        pass\n    finally:\n'
                    '        release(g, "x close")\n',
                    'import os\ndef f(p):\n    fd = os.open(p, 0)\n    release(fd, "x close")\n'):
            with self.subTest(bad=bad):
                self.assertEqual(rules(bad), [('held-open', 'p')], bad)


class GuardPk1F2Primitives(unittest.TestCase):
    """N1/N3 structural rule over lifecycle.py, guardian.py, prepare_wrap.py and wrapper.py (PK1-R-250..252: the bare
    closes fix 1 did not route), each refusal with a planted negative."""

    def test_pk1_r250_r251_r252_closes_signals_and_pidfd_opens_only_in_their_primitives(self):
        base = ROOT / 'scripts/product/m4measure'
        for rel in LIFECYCLE_SCOPE:
            with self.subTest(file=rel):
                self.assertEqual(call_site_violations(rel, (base / rel).read_text()), [], rel)

    def test_pk1_f2_every_allowed_call_site_still_exists(self):
        base = ROOT / 'scripts/product/m4measure'
        seen = set()
        for rel in LIFECYCLE_SCOPE:
            visitor = _CallSites()
            visitor.visit(ast.parse((base / rel).read_text()))
            seen |= {(call, rel, where) for call, where, _line in visitor.found}
        for call, allowed in CALL_SITES.items():
            for (rel, where), why in allowed.items():
                with self.subTest(call=call, site=f'{rel}:{where}'):
                    self.assertIn((call, rel, where), seen, 'a stale call-site entry')
                    self.assertGreaterEqual(len(why.split()), 6, why)

    def test_pk1_f2_negatives_a_planted_close_signal_open_or_kill_is_refused(self):
        planted = {
            'os.close': 'import os\ndef take(fd):\n    try:\n        pass\n    finally:\n        os.close(fd)\n',
            'signal.pidfd_send_signal': 'import signal\ndef term(fd):\n    signal.pidfd_send_signal(fd, 15)\n',
            'os.pidfd_open': 'import os\ndef hold(pid):\n    return os.pidfd_open(pid)\n',
            'os.kill': 'import os\ndef term(pid):\n    os.kill(pid, 15)\n',
            'os.killpg': 'import os\ndef term(pg):\n    os.killpg(pg, 15)\n',
            'systemctl kill': 'def stop(unit, env):\n    return systemctl(["kill", unit], env)\n',
        }
        for call, source in planted.items():
            with self.subTest(call=call):
                found = call_site_violations('lifecycle.py', source)
                self.assertEqual([c for c, _w, _l in found], [call], found)
        lambda_close = 'import os\nclass Manifest:\n    def go(self, fd):\n        return (lambda: os.close(fd))()\n'
        self.assertEqual([c for c, _w, _l in call_site_violations('lifecycle.py', lambda_close)], ['os.close'])
        allowed = ('import os\ndef release(fd, step, what):\n    released(lambda: os.close(fd), step, what)\n'
                   'def send(fd, sig):\n    signal.pidfd_send_signal(fd, sig)\n')
        self.assertEqual(call_site_violations('lifecycle.py', allowed), [])
        self.assertEqual([c for c, _w, _l in call_site_violations('guardian.py', allowed)],
                         ['os.close', 'signal.pidfd_send_signal'], 'a primitive is allowed in its own file only')


# Lead ruling Q-N1 (DC-PK1-LIFE N1): `send` refuses at run time anything that is not a Verified; a Verified is made
# only by `verify`, and by `held_again` as the dup of one. Any other construction in the lifecycle scope is refused.
VERIFIED_MAKERS = {('lifecycle.py', 'verify'): 'the one identity primitive: every read after the open matched',
                   ('lifecycle.py', 'held_again'): 'the dup of a Verified pidfd, the same process and claim'}


class _VerifiedMakers(_CallSites):
    """Each construction of a Verified (`Verified(...)`, `<module>.Verified(...)`, `Verified.__new__(...)`) with the
    qualified function it is in."""

    def visit_Call(self, node):
        name = dotted(node.func) or ''
        if name.split('.')[-1] == 'Verified' or name.endswith('Verified.__new__'):
            self.found.append((name, self.where(), node.lineno))
        self.generic_visit(node)


def verified_maker_violations(rel, source):
    """(call, function, line) of every construction of a Verified outside VERIFIED_MAKERS, in `rel` (a file name)."""
    visitor = _VerifiedMakers()
    visitor.visit(ast.parse(source))
    return [(call, where, line) for call, where, line in visitor.found if (Path(rel).name, where) not in VERIFIED_MAKERS]


class GuardPk1F2bVerified(unittest.TestCase):
    """Lead ruling Q-N1 (fix 2b): only verify (and held_again, its dup) makes the Verified that send takes, in
    lifecycle.py, guardian.py, prepare_wrap.py and wrapper.py; each refusal with a planted negative."""

    def test_pk1_f2b_qn1_a_verified_is_made_only_by_verify_and_its_dup(self):
        base = ROOT / 'scripts/product/m4measure'
        seen = set()
        for rel in LIFECYCLE_SCOPE:
            source = (base / rel).read_text()
            with self.subTest(file=rel):
                self.assertEqual(verified_maker_violations(rel, source), [], rel)
            visitor = _VerifiedMakers()
            visitor.visit(ast.parse(source))
            seen |= {(rel, where) for _call, where, _line in visitor.found}
        for site, why in VERIFIED_MAKERS.items():
            with self.subTest(site=site):
                self.assertIn(site, seen, 'a stale maker entry')
                self.assertGreaterEqual(len(why.split()), 6, why)

    def test_pk1_f2b_qn1_negatives_a_planted_verified_is_refused(self):
        planted = (
            ('lifecycle.py', 'def hold(fd, claim):\n    return Verified(fd, claim, "/")\n', 'Verified'),
            ('prepare_wrap.py', 'def hold(fd, claim):\n    return lifecycle.Verified(fd, claim, "/")\n',
             'lifecycle.Verified'),
            ('wrapper.py', 'class Run:\n    def run(self, fd):\n        return Verified.__new__(Verified, fd, None, "/")\n',
             'Verified.__new__'),
            ('lifecycle.py', 'def send(fd, sig):\n    return (lambda: Verified(fd, None, "/"))()\n', 'Verified'),
        )
        for rel, source, call in planted:
            with self.subTest(file=rel, call=call):
                self.assertEqual([c for c, _w, _l in verified_maker_violations(rel, source)], [call], source)
        allowed = 'def verify(claim):\n    return Verified(3, claim, "/")\ndef held_again(fd):\n    return Verified(4, 0, 0)\n'
        self.assertEqual(verified_maker_violations('lifecycle.py', allowed), [])
        self.assertEqual(len(verified_maker_violations('guardian.py', allowed)), 2, 'a maker is allowed in lifecycle only')



# DC-PK1-LIFE Amendment 3 P1 (PK1-R-300, PK1-R-314): in the lifecycle scope the manager's property names are read
# (subscript, `.get`, `in`) only inside the Answer class (`answer` checks through Answer.refusal), and a property name
# is not even written as a string elsewhere (so no `key = 'LoadState'; raw.get(key)`), except as an element of an argv
# that asks the manager for it (a list literal holding '-p'): a question, not a read.
MANAGER_PROPERTIES = ('LoadState', 'ActiveState', 'SubState', 'InvocationID', 'MainPID', 'ControlGroup', 'Result')
ANSWER_READERS = {('lifecycle.py', 'Answer'): 'the type whose fields are read only inside its need, else it raises'}


class _PropertyReads(_CallSites):
    """Each read of a manager property by name (`x['LoadState']`, `x.get('LoadState')`, `'LoadState' in x`) and each
    other string naming one exactly, with the qualified function or class it is in; an argv list holding '-p' is a
    question and its elements are not counted."""

    def visit_List(self, node):
        if any(isinstance(e, ast.Constant) and e.value == '-p' for e in node.elts):
            for e in node.elts:
                if not isinstance(e, ast.Constant):
                    self.visit(e)
            return
        self.generic_visit(node)

    def visit_Constant(self, node):
        if self.named(node):
            self.found.append((node.value, self.where(), node.lineno))

    def visit_Call(self, node):  # every read by name holds the name as a string: visit_Constant sees it
        self.generic_visit(node)

    def where(self):
        return self.stack[0] if self.stack and self.stack[0] == 'Answer' else super().where()

    @staticmethod
    def named(node):
        return node.value if isinstance(node, ast.Constant) and node.value in MANAGER_PROPERTIES else None



def property_read_violations(rel, source):
    """(property, function, line) of every read or string of a manager property outside ANSWER_READERS, in `rel`
    (one entry per site: a subscript, `.get`, `in` or any other string that names one)."""
    visitor = _PropertyReads()
    visitor.visit(ast.parse(source))
    return [(prop, where, line) for prop, where, line in visitor.found
            if (Path(rel).name, where) not in ANSWER_READERS]


class GuardPk1F3Answer(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P1 (PK1-R-300, PK1-R-314) structural rule over lifecycle.py, guardian.py,
    prepare_wrap.py and wrapper.py, with planted negatives."""

    def test_pk1_r300_r314_p1_manager_properties_are_read_only_inside_answer(self):
        base = ROOT / 'scripts/product/m4measure'
        seen = set()
        for rel in LIFECYCLE_SCOPE:
            source = (base / rel).read_text()
            with self.subTest(file=rel):
                self.assertEqual(property_read_violations(rel, source), [], rel)
            visitor = _PropertyReads()
            visitor.visit(ast.parse(source))
            seen |= {(rel, where) for _p, where, _l in visitor.found}
        for site, why in ANSWER_READERS.items():
            with self.subTest(site=site):
                self.assertIn(site, seen, 'a stale reader entry')
                self.assertGreaterEqual(len(why.split()), 6, why)

    def test_pk1_p1_negatives_a_planted_property_read_is_refused(self):
        planted = (
            ('lifecycle.py', 'def ours(rec, state):\n    return state["InvocationID"] == rec["invocation_id"]\n',
             'InvocationID'),
            ('lifecycle.py', 'class Manifest:\n    def gone(self, raw):\n        return raw.get("LoadState") != "loaded"\n',
             'LoadState'),
            ('guardian.py', 'def main(raw):\n    return int(raw.get("MainPID") or 0)\n', 'MainPID'),
            ('prepare_wrap.py', 'def settled(raw):\n    return "SubState" in raw\n', 'SubState'),
            ('wrapper.py', 'def ended(raw):\n    return (lambda: raw["ActiveState"])()\n', 'ActiveState'),
            ('lifecycle.py', 'def where(raw):\n    return raw.pop("ControlGroup", None)\n', 'ControlGroup'),
        )
        for rel, source, prop in planted:
            with self.subTest(file=rel, prop=prop):
                self.assertEqual([p for p, _w, _l in property_read_violations(rel, source)], [prop], source)
        aliased = 'def ours(rec, state):\n    key = "InvocationID"\n    return state.get(key) == rec["id"]\n'
        self.assertEqual([p for p, _w, _l in property_read_violations('lifecycle.py', aliased)], ['InvocationID'],
                         'a property name kept in a variable is refused where it is written')
        allowed = ('class Answer:\n    P = {"load_state": "LoadState"}\n    def load_state(self):\n'
                   '        return self._raw["LoadState"]\n'
                   'def show(unit):\n    return run(["systemctl", "show", unit, "-p", "ActiveState", "--value"])\n')
        self.assertEqual(property_read_violations('lifecycle.py', allowed), [])
        self.assertEqual(len(property_read_violations('guardian.py', allowed)), 2, 'the reader is lifecycle only')


# DC-PK1-LIFE Amendment 3 P2 (PK1-R-301): forgetting a group takes a Proven (a type only stop_proven and proven_all
# make). Each such call passes, as its proven argument, a name the same function checks with isinstance(<name>, Proven)
# before the call; the function itself refuses anything else first (TypeError). The release mechanics (forget_group)
# are called only from forget_proven.
PROVEN_TAKERS = {'forget_proven': 1}  # method: the index of its Proven argument
PROVEN_ONLY = {'forget_group': ('lifecycle.py', 'Manifest.forget_proven')}  # method: its one caller


class _ProvenCalls(_CallSites):
    """Each call of a PROVEN_TAKERS method with its Proven argument and whether that name was checked by
    isinstance(<name>, Proven) earlier in the same function."""

    def __init__(self):
        super().__init__()
        self.checked = []

    def visit_FunctionDef(self, node):
        self.checked.append(set())
        super().visit_FunctionDef(node)
        self.checked.pop()

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_Call(self, node):
        name = dotted(node.func) or ''
        if name == 'isinstance' and len(node.args) == 2 and isinstance(node.args[0], ast.Name) \
                and (dotted(node.args[1]) or '').split('.')[-1] == 'Proven' and self.checked:
            self.checked[-1].add(node.args[0].id)
        method = name.split('.')[-1]
        if method in PROVEN_TAKERS and name != method:
            index = PROVEN_TAKERS[method]
            arg = node.args[index] if len(node.args) > index else None
            ok = isinstance(arg, ast.Name) and bool(self.checked) and arg.id in self.checked[-1]
            self.found.append((method, self.where(), node.lineno, ok))
        self.generic_visit(node)


class _ProvenOnly(_CallSites):
    """Each call of a PROVEN_ONLY method with the qualified function it is in."""

    def visit_Call(self, node):
        method = (dotted(node.func) or '').split('.')[-1]
        if method in PROVEN_ONLY:
            self.found.append((method, self.where(), node.lineno))
        self.generic_visit(node)


def proven_only_violations(rel, source):
    """(method, function, line) of every call of a PROVEN_ONLY method outside its one caller, in `rel`."""
    visitor = _ProvenOnly()
    visitor.visit(ast.parse(source))
    return [(m, where, line) for m, where, line in visitor.found if (Path(rel).name, where) != PROVEN_ONLY[m]]


def proven_call_violations(source):
    """(method, function, line) of every PROVEN_TAKERS call whose argument is not a name checked to be a Proven."""
    visitor = _ProvenCalls()
    visitor.visit(ast.parse(source))
    return [(method, where, line) for method, where, line, ok in visitor.found if not ok]


class GuardPk1F3Proven(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P2 (PK1-R-301) structural rule over the lifecycle scope, with planted negatives."""

    def test_pk1_r301_p2_a_group_is_forgotten_only_with_a_checked_proven(self):
        base = ROOT / 'scripts/product/m4measure'
        calls = 0
        for rel in LIFECYCLE_SCOPE:
            source = (base / rel).read_text()
            with self.subTest(file=rel):
                self.assertEqual(proven_call_violations(source), [], rel)
            visitor = _ProvenCalls()
            visitor.visit(ast.parse(source))
            calls += len(visitor.found)
        self.assertGreaterEqual(calls, 1, 'the guardian forgets a group: the rule sees that call')
        for rel in LIFECYCLE_SCOPE:
            with self.subTest(only=rel):
                self.assertEqual(proven_only_violations(rel, (base / rel).read_text()), [], rel)
        taker = ast.parse((base / 'lifecycle.py').read_text())
        forget = [n for n in ast.walk(taker) if isinstance(n, ast.FunctionDef) and n.name == 'forget_proven']
        self.assertEqual(len(forget), 1)
        first = [n for n in forget[0].body if not (isinstance(n, ast.Expr) and isinstance(n.value, ast.Constant))][0]
        self.assertIsInstance(first, ast.If, 'forget_proven checks its Proven as its first statement')
        self.assertIn('Proven', ast.unparse(first.test))
        self.assertIsInstance(first.body[0], ast.Raise)

    def test_pk1_p2_negatives_a_forget_without_a_checked_proven_is_refused(self):
        planted = (
            'def done(m, group):\n    m.forget_proven(group, None)\n',
            'def done(m, group, proof):\n    m.forget_proven(group, proof)\n',
            'def done(m, group, p):\n    if p:\n        m.forget_proven(group, p)\n',
            'def done(m, group, p, q):\n    if isinstance(q, lifecycle.Proven):\n        m.forget_proven(group, p)\n',
            'def done(m, group):\n    m.forget_proven(group)\n',
        )
        for source in planted:
            with self.subTest(source=source):
                self.assertEqual([m for m, _w, _l in proven_call_violations(source)], ['forget_proven'], source)
        allowed = ('def done(m, group, p):\n    if not isinstance(p, lifecycle.Proven):\n        return\n'
                   '    m.forget_proven(group, p)\n')
        self.assertEqual(proven_call_violations(allowed), [])
        bypass = 'class Guardian:\n    def teardown(self, group):\n        self.manifest.forget_group(group)\n'
        self.assertEqual([c for c, _w, _l in proven_only_violations('guardian.py', bypass)], ['forget_group'],
                         'the release mechanics called around forget_proven')
        inside = 'class Manifest:\n    def forget_proven(self, group, proven):\n        return self.forget_group(group)\n'
        self.assertEqual(proven_only_violations('lifecycle.py', inside), [])



# DC-PK1-LIFE Amendment 3 P3 (PK1-R-302): a pending signal is forwarded (`Wrap.forward`) only while the forward right is
# held: each call of `.forward(` in prepare_wrap.py is the body of an `if`/conditional expression whose test is
# `self.right is not None`.
class _ForwardCalls(_CallSites):
    """Each `.forward(` call with whether it is guarded by a `<x>.right is not None` test."""

    def __init__(self):
        super().__init__()
        self.guards = []

    @staticmethod
    def right_held(test):
        return isinstance(test, ast.Compare) and isinstance(test.left, ast.Attribute) and test.left.attr == 'right' \
            and len(test.ops) == 1 and isinstance(test.ops[0], ast.IsNot) \
            and isinstance(test.comparators[0], ast.Constant) and test.comparators[0].value is None

    def visit_If(self, node):
        self.visit(node.test)
        self.guards.append(self.right_held(node.test))
        for child in node.body:
            self.visit(child)
        self.guards.pop()
        self.guards.append(False)
        for child in node.orelse:
            self.visit(child)
        self.guards.pop()

    def visit_IfExp(self, node):
        self.visit(node.test)
        self.guards.append(self.right_held(node.test))
        self.visit(node.body)
        self.guards.pop()
        self.guards.append(False)
        self.visit(node.orelse)
        self.guards.pop()

    def visit_Call(self, node):
        if isinstance(node.func, ast.Attribute) and node.func.attr == 'forward':
            self.found.append(('forward', self.where(), node.lineno, any(self.guards)))
        self.generic_visit(node)


def forward_violations(source):
    visitor = _ForwardCalls()
    visitor.visit(ast.parse(source))
    return [(c, where, line) for c, where, line, guarded in visitor.found if not guarded], len(visitor.found)


class GuardPk1F3Forward(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P3 (PK1-R-302) structural rule over prepare_wrap.py, with planted negatives."""

    def test_pk1_r302_p3_a_signal_is_forwarded_only_under_the_forward_right(self):
        bad, calls = forward_violations((ROOT / 'scripts/product/m4measure/prepare_wrap.py').read_text())
        self.assertEqual(bad, [])
        self.assertGreaterEqual(calls, 1, 'Wrap.run forwards a pending signal: the rule sees that call')

    def test_pk1_p3_negatives_a_forward_without_the_right_is_refused(self):
        planted = (
            'class Wrap:\n    def run(self, sig, at):\n        self.forward(sig, at)\n',
            'class Wrap:\n    def run(self, sig, at):\n        if self.right is None:\n            self.forward(sig, at)\n',
            'class Wrap:\n    def run(self, sig, at):\n        return self.unforwarded(sig, at) if self.right is not None '
            'else self.forward(sig, at)\n',
            'class Wrap:\n    def run(self, sig, at, ok):\n        if ok:\n            self.forward(sig, at)\n',
        )
        for source in planted:
            with self.subTest(source=source):
                self.assertEqual([c for c, _w, _l in forward_violations(source)[0]], ['forward'], source)
        allowed = ('class Wrap:\n    def run(self, sig, at):\n        return self.forward(sig, at) if self.right is not '
                   'None else self.unforwarded(sig, at)\n')
        self.assertEqual(forward_violations(allowed)[0], [])



# DC-PK1-LIFE Amendment 3 P4 (PK1-R-303..PK1-R-313): ONE exit object per entry point. Each listed entry point's first
# statement (after its docstring) is the `with ...Exit(...)`; an entry point that is gone is refused (stale).
ENTRY_POINTS = {
    ('phases.py', 'run_phase'): 'the phase runner',
    ('wrapper.py', 'Run.run'): "the wrapper's run (its terminal record is wrapper.json)",
    ('wrapper.py', 'Run.own_cleanup'): "the wrapper's own cleanup (its restored manifest a hold)",
    ('prepare_wrap.py', 'wrap'): "the preparation's entry (path resolution, --out checks, construction)",
    ('prepare_wrap.py', 'Wrap.run'): "the preparation's run (its terminal record is wrapper.json)",
    ('prepare_wrap.py', 'reap'): '--reap (its terminal record is reap.json)',
    ('prepare_wrap.py', 'reap_pass'): 'one reaping pass',
    ('guardian.py', 'Guardian.on_teardown'): "Guardian.handle's teardown with its thread start",
    ('lifecycle.py', 'Manifest.register'): 'a registration',
    ('lifecycle.py', 'Manifest.cleanup'): 'the cleanup',
}
EXIT_FILES = ('lifecycle.py', 'guardian.py', 'prepare_wrap.py', 'wrapper.py', 'admission.py', 'proc.py', 'phases.py',
              'locks.py', '__main__.py')


def _functions(tree):
    """{qualified name: FunctionDef} of the module's top-level functions and methods (Class.method)."""
    found = {}
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            found[node.name] = node
        elif isinstance(node, ast.ClassDef):
            for item in node.body:
                if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    found[f'{node.name}.{item.name}'] = item
    return found


def _first_statement(fn):
    body = list(fn.body)
    if body and isinstance(body[0], ast.Expr) and isinstance(body[0].value, ast.Constant) \
            and isinstance(body[0].value.value, str):
        body = body[1:]
    return body[0] if body else None


def _is_exit_with(node) -> bool:
    if not isinstance(node, ast.With) or not node.items:
        return False
    call = node.items[0].context_expr
    return isinstance(call, ast.Call) and (dotted(call.func) or '').split('.')[-1] == 'Exit'


def entry_violations(rel, source, entries=None):
    """(entry, why) of every entry point of `rel` whose first statement is not its `with Exit`, or that is gone."""
    entries = ENTRY_POINTS if entries is None else entries
    functions = _functions(ast.parse(source))
    bad = []
    for (file, name) in entries:
        if file != Path(rel).name:
            continue
        fn = functions.get(name)
        if fn is None:
            bad.append((name, 'gone'))
        elif not _is_exit_with(_first_statement(fn)):
            bad.append((name, 'first statement is not its with Exit'))
    return bad


# P4: an acquisition is an operand of a hold (ex.hold(<it>, ...)), a handler (ex.handler) or a transfer
# (ex.transfer(thread.start, ...)), or it is made inside a primitive listed here with its reason. A Thread's start
# called anywhere else is refused (its holdings would be transferred before the start returned: PK1-R-309).
ACQUISITIONS = ('os.pipe', 'os.dup', 'os.pidfd_open', 'os.open', 'subprocess.Popen', 'signal.signal')
ACQUIRE_PRIMITIVES = {
    ('lifecycle.py', 'pidfd_for', 'os.pidfd_open'): 'the identity primitive: released on any refusal, else a Verified',
    ('lifecycle.py', 'held_again', 'os.dup'): "a held Verified's dup, itself a Verified the snapshot releases",
    ('lifecycle.py', 'Exit.handler', 'signal.signal'): 'the handler primitive: installs and registers its restore',
    ('lifecycle.py', 'Exit._finish', 'signal.signal'): "P13, P14: SIG_DFL only (FINISH_DISPOSITIONS): an owed "
                                                       "signal's re-raise, and the end under the mask of a hold whose "
                                                       'old disposition goes back after the lift; never a hold',
    ('lifecycle.py', 'cgroup_state', 'os.open'): 'a cgroup descriptor primitive, closed in its own finally',
    ('lifecycle.py', '_read_beneath', 'os.open'): 'a cgroup descriptor primitive, closed in its own finally',
    ('lifecycle.py', 'cgroup_kill', 'os.open'): 'a cgroup descriptor primitive, closed in its own finally',
    ('lifecycle.py', '_kill_beneath', 'os.open'): 'a cgroup descriptor primitive, closed in its own finally',
    ('lifecycle.py', 'cgroup_signal', 'os.open'): 'a cgroup descriptor primitive, closed in its own finally',
    ('lifecycle.py', 'Manifest._register', 'os.open'): "a root's identity read, closed in its own finally",
    ('lifecycle.py', '_open_dir', 'os.open'): "the root removal's directory primitive (its caller's finally)",
    ('lifecycle.py', 'remove_root', 'os.open'): 'the root removal primitive, each descriptor closed in its finally',
    ('guardian.py', 'Guardian.serve', 'signal.signal'): "the guardian process's own lifetime handler (its main loop)",
    ('prepare_wrap.py', 'Wrap.take_lock', 'os.open'): 'the lock acquisition primitive: held by lock_fd from its open, '
                                                      'release_lock on any later error and on every exit',
    ('admission.py', 'anchored', 'os.pidfd_open'): "admission's per-process bracket primitive (DC-NG-ANCHOR), "
                                                    'closed in its own finally',
    ('proc.py', 'proc_dir', 'os.open'): 'the process-directory primitive (DC-NG-ANCHOR A1): a context manager, '
                                        'closed in its own finally',
    ('proc.py', 'read_at', 'os.open'): 'an anchored read primitive, closed in its own finally',
    ('proc.py', 'tasks_at', 'os.open'): 'the anchored task-directory listing primitive, closed in its own finally',
    ('proc.py', 'Gated.__init__', 'os.pipe'): 'the gate primitive: both ends released on a failed spawn',
    ('proc.py', 'Gated.__init__', 'subprocess.Popen'): "the gate primitive: the spawn behind its pipe's read end",
    ('locks.py', 'register_inode', 'os.open'): 'a lock primitive, closed in its own finally',
    ('locks.py', '_take', 'os.open'): 'the lock-taking primitive: the descriptor is the Held lock',
    ('__main__.py', 'cmd_shared', 'os.open'): 'the shared command execs the workload holding it (not an Amendment 3 '
                                              'entry point: outside the --reap path and the wrapper entry)',
    ('__main__.py', 'cmd_outer_scope', 'subprocess.Popen'): 'the outer-scope command (not an Amendment 3 entry point)',
}


class _Acquisitions(_CallSites):
    """Each acquisition call with its function, unless it is an operand of `.hold(`; each called `.start()` of a
    name or attribute bound to a Thread (`threading.Thread(...)`) in that function."""

    def __init__(self):
        super().__init__()
        self.operands, self.threads = set(), [set()]

    def visit_FunctionDef(self, node):
        bound = {t.id if isinstance(t, ast.Name) else t.attr for a in ast.walk(node) if isinstance(a, ast.Assign)
                 and isinstance(a.value, ast.Call) and (dotted(a.value.func) or '').split('.')[-1] == 'Thread'
                 for t in a.targets if isinstance(t, (ast.Name, ast.Attribute))}
        self.threads.append(bound)
        super().visit_FunctionDef(node)
        self.threads.pop()

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_Call(self, node):
        name = dotted(node.func)
        if isinstance(node.func, ast.Attribute) and node.func.attr == 'hold' and node.args:
            self.operands.add(id(node.args[0]))
        if name in ACQUISITIONS and id(node) not in self.operands:
            self.found.append((name, self.where(), node.lineno))
        if isinstance(node.func, ast.Attribute) and node.func.attr == 'start':
            recv = node.func.value
            key = recv.id if isinstance(recv, ast.Name) else recv.attr if isinstance(recv, ast.Attribute) else None
            if key in self.threads[-1] or (isinstance(recv, ast.Call) and
                                           (dotted(recv.func) or '').split('.')[-1] == 'Thread'):
                self.found.append(('Thread.start', self.where(), node.lineno))
        ast.NodeVisitor.generic_visit(self, node)


def acquisition_violations(rel, source, allow=None):
    """(call, function, line) of every acquisition outside a hold/handler/transfer operand and its primitives."""
    allow = ACQUIRE_PRIMITIVES if allow is None else allow
    visitor = _Acquisitions()
    visitor.visit(ast.parse(source))
    return [(call, where, line) for call, where, line in visitor.found if (Path(rel).name, where, call) not in allow]


class GuardPk1F3Exit(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P4 structural rules over the file boundary, with planted negatives."""

    def sources(self):
        return {name: (ROOT / 'scripts/product/m4measure' / name).read_text() for name in EXIT_FILES}

    def test_pk1_p4_each_entry_points_first_statement_is_its_with_exit(self):
        for name, source in self.sources().items():
            with self.subTest(file=name):
                self.assertEqual(entry_violations(name, source), [])
        self.assertEqual({file for file, _n in ENTRY_POINTS} - set(EXIT_FILES), set())

    def test_pk1_p4_acquisitions_are_hold_handler_or_transfer_operands_or_inside_their_primitives(self):
        seen = set()
        for name, source in self.sources().items():
            with self.subTest(file=name):
                self.assertEqual(acquisition_violations(name, source), [])
            visitor = _Acquisitions()
            visitor.visit(ast.parse(source))
            seen |= {(name, where, call) for call, where, _line in visitor.found}
        self.assertEqual(sorted(set(ACQUIRE_PRIMITIVES) - seen), [], 'a stale primitive entry (its call site left)')

    def test_pk1_p4_negatives_an_entry_or_an_acquisition_outside_the_rule_is_refused(self):
        entries = {('sample.py', 'run'): 'x', ('sample.py', 'Wrap.run'): 'x', ('sample.py', 'gone'): 'x'}
        planted = ('import lifecycle\ndef run(say):\n    """doc"""\n    out = 1\n'
                   '    with lifecycle.Exit("run", say) as ex:\n        ex.rc = out\n    return ex.rc\n'
                   'class Wrap:\n    def run(self):\n        with open("x") as f:\n            return 1\n')
        self.assertEqual(sorted(entry_violations('sample.py', planted, entries)),
                         [('Wrap.run', 'first statement is not its with Exit'),
                          ('gone', 'gone'), ('run', 'first statement is not its with Exit')])
        good = ('import lifecycle\ndef run(say):\n    """doc"""\n    with lifecycle.Exit("run", say) as ex:\n'
                '        ex.rc = 0\n    return ex.rc\n')
        self.assertEqual(entry_violations('sample.py', good, {('sample.py', 'run'): 'x'}), [])
        bad = {
            'os.pipe': 'import os\ndef f():\n    r, w = os.pipe()\n',
            'os.dup': 'import os\ndef f(fd):\n    return os.dup(fd)\n',
            'os.pidfd_open': 'import os\ndef f(p):\n    return os.pidfd_open(p)\n',
            'os.open': 'import os\ndef f(p):\n    return os.open(p, 0)\n',
            'subprocess.Popen': 'import subprocess\ndef f(a):\n    return subprocess.Popen(a)\n',
            'signal.signal': 'import signal\ndef f(h):\n    signal.signal(signal.SIGTERM, h)\n',
            'Thread.start': 'import threading\ndef f(g):\n    t = threading.Thread(target=g)\n    t.start()\n',
        }
        for call, source in bad.items():
            with self.subTest(call=call):
                self.assertEqual([c for c, _w, _l in acquisition_violations('sample.py', source, {})], [call])
        held = ('import os, threading\ndef f(ex, p, g):\n    fd = ex.hold(os.open(p, 0), os.close, "x")\n'
                '    t = threading.Thread(target=g)\n    ex.transfer(t.start, fd)\n')
        self.assertEqual(acquisition_violations('sample.py', held, {}), [])
        inline = 'import threading\ndef f(g):\n    threading.Thread(target=g).start()\n'
        self.assertEqual([c for c, _w, _l in acquisition_violations('sample.py', inline, {})], ['Thread.start'])
        primitive = 'import os\ndef pidfd_for(p):\n    return os.pidfd_open(p)\n'
        self.assertEqual(acquisition_violations('lifecycle.py', primitive), [])
        self.assertEqual(len(acquisition_violations('guardian.py', primitive)), 1, 'a primitive only in its own file')



class GuardPk1F3Release(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P8 (PK1-R-315): the held-open rule's release is the real lifecycle.release, called with
    the arguments its definition requires. Codex's extra.log 10-12 cells (guard-control, guard-shadow, guard-arity) and
    the other bindings of the name are planted negatives; the forms the rule accepted before still pass."""

    OPEN = 'import os\n{head}def f(p):\n    fd = os.open(p, 0)\n    try:\n        pass\n    finally:\n        {close}\n'

    def test_pk1_r315_a_same_name_local_release_or_a_call_without_its_step_is_no_release(self):
        planted = {
            'guard-control (extra.log 10)': ('', 'pass'),
            'guard-shadow (extra.log 11)': ('def release(fd, step): pass\n', 'release(fd, "file")'),
            'guard-arity (extra.log 12)': ('import lifecycle\n', 'lifecycle.release(fd)'),
            'arity, bare name': ('', 'release(fd)'),
            'shadow by assignment': ('release = print\n', 'release(fd, "x close")'),
            'shadow by another module': ('from os.path import join as release\n', 'release(fd, "x close")'),
            'lifecycle rebound': ('import os as lifecycle\n', 'lifecycle.release(fd, "x close")'),
            'a step only by a wrong keyword': ('import lifecycle\n', 'lifecycle.release(fd, what="x")'),
        }
        for name, (head, close) in planted.items():
            with self.subTest(name=name):
                self.assertEqual(rules(self.OPEN.format(head=head, close=close)), [('held-open', 'p')], name)
        for head, close in (('', 'release(fd, "x close")'), ('', 'failed = lifecycle.release(fd, "x close", "x")'),
                            ('from lifecycle import release\n', 'release(fd, "x close")'),
                            ('import lifecycle\n', 'lifecycle.release(fd, step="x close")')):
            with self.subTest(ok=close):
                self.assertEqual(rules(self.OPEN.format(head=head, close=close)), [], close)

    def test_pk1_r315_the_rule_reads_its_required_arguments_from_the_real_release(self):
        import inspect
        sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
        try:
            import lifecycle
        finally:
            sys.path.pop(0)
        real = [name for name, p in inspect.signature(lifecycle.release).parameters.items()
                if p.default is inspect.Parameter.empty]
        self.assertEqual(list(RELEASE_REQUIRED), real)
        self.assertEqual(real[:2], ['fd', 'step'])



# DC-PK1-LIFE Amendment 4 P9 (PK1-R-400): a handler hold is its own kind, restored only by its Exit's unwinding after
# the terminal record. No product let_go or transfer is given a handler: a signal (`signal.SIG*`, `signal.Signals(..)`,
# `int(..)` of one), a name bound to one (assigned, iterated or subscripted from a signal, at module level or in the
# function), or a name a handler was installed for (`.handler(<name>, ..)`). signal.signal is called only inside
# Exit.handler (its install and the restore it registers) and at the sites below, each with its reason;
# `from signal import signal` is refused.
SIGNAL_SITES = {
    ('lifecycle.py', 'Exit.handler'): 'the handler primitive: installs the handler and registers its restore',
    ('lifecycle.py', 'Exit._finish'): "DC-PK1-LIFE P13 (PK1-F6-IGN): an owed signal's disposition for its re-raise, "
                                      "SIG_DFL, set after the handlers' restore and under the mask (a caller's SIG_IGN "
                                      'never swallows a signal the held handler took); P14 (PK1-F6B-Q1): SIG_DFL ends '
                                      'under the mask a hold whose old disposition (SIG_IGN, a handler) goes back only '
                                      'after the lift (FINISH_DISPOSITIONS: SIG_DFL only)',
    ('guardian.py', 'Guardian.serve'): "the guardian process's own lifetime handler, not an entry point's hold "
                                       '(lead question PK1-F4-Q1)',
}


def _signal_valued(node, names) -> bool:
    if isinstance(node, ast.Attribute):
        return (dotted(node) or '').startswith('signal.SIG')
    if isinstance(node, ast.Name):
        return node.id in names
    if isinstance(node, ast.Call):
        return (dotted(node.func) in ('signal.Signals', 'int', 'Signals')
                and any(_signal_valued(a, names) for a in node.args))
    if isinstance(node, (ast.Tuple, ast.List, ast.Set)):
        return any(_signal_valued(e, names) for e in node.elts)
    if isinstance(node, (ast.Starred, ast.Subscript)):
        return _signal_valued(node.value, names)
    return False


def _bind_signals(nodes, names) -> set:
    """`names` grown to a fixpoint with every name `nodes` bind to a signal (an assignment, a for target, or the first
    argument of a `.handler(` call)."""
    names = set(names)
    while True:
        before = len(names)
        for node in nodes:
            if isinstance(node, (ast.Assign, ast.AnnAssign)) and node.value is not None \
                    and _signal_valued(node.value, names):
                for target in node.targets if isinstance(node, ast.Assign) else [node.target]:
                    names |= {t.id for t in ast.walk(target) if isinstance(t, ast.Name)}
            elif isinstance(node, (ast.For, ast.comprehension)) and _signal_valued(node.iter, names):
                names |= {t.id for t in ast.walk(node.target) if isinstance(t, ast.Name)}
            elif isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute) and node.func.attr == 'handler' \
                    and node.args and isinstance(node.args[0], ast.Name):
                names.add(node.args[0].id)
        if len(names) == before:
            return names


def handler_violations(rel, source, allow=None):
    """(rule, function, line) of every let_go/transfer given a handler and every signal.signal outside its sites."""
    allow = SIGNAL_SITES if allow is None else allow
    tree = ast.parse(source)
    module = _bind_signals([n for n in tree.body if isinstance(n, (ast.Assign, ast.AnnAssign))], ())
    bad = []
    for node in ast.walk(tree):
        if isinstance(node, ast.ImportFrom) and node.module == 'signal' and any(a.name == 'signal' for a in node.names):
            bad.append(('signal.signal imported bare', '', node.lineno))

    class Sites(_CallSites):
        def visit_Call(self, node):
            name = dotted(node.func)
            if name == 'signal.signal' and (Path(rel).name, self.where()) not in allow:
                self.found.append(('signal.signal', self.where(), node.lineno))
            ast.NodeVisitor.generic_visit(self, node)
    sites = Sites()
    sites.visit(tree)
    bad += sites.found
    for fn in [n for n in ast.walk(tree) if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))]:
        names = _bind_signals(list(ast.walk(fn)), module)
        for call in ast.walk(fn):
            if isinstance(call, ast.Call) and isinstance(call.func, ast.Attribute) \
                    and call.func.attr in ('let_go', 'transfer') \
                    and any(_signal_valued(a, names) for a in [*call.args, *(k.value for k in call.keywords)]):
                bad.append((call.func.attr + ' of a handler', fn.name, call.lineno))
    return sorted(set(bad), key=lambda b: (b[2], b[0]))


class GuardPk1F4Handlers(unittest.TestCase):
    """DC-PK1-LIFE Amendment 4 P9 structural rule over the file boundary (EXIT_FILES), with planted negatives: no
    product let_go or transfer of a handler; signal.signal only inside Exit.handler and the listed sites."""

    def test_pk1_r400_p9_no_let_go_or_transfer_of_a_handler_and_signal_signal_only_in_exit_handler(self):
        used = set()
        for name in EXIT_FILES:
            source = (ROOT / 'scripts/product/m4measure' / name).read_text()
            with self.subTest(file=name):
                self.assertEqual(handler_violations(name, source), [])
            used |= {(name, where) for rule, where, _l in handler_violations(name, source, {}) if rule == 'signal.signal'}
        self.assertEqual(sorted(set(SIGNAL_SITES) - used), [], 'a stale signal site (its call left)')
        self.assertEqual(sorted(SIGNAL_SITES), sorted(set(SIGNAL_SITES) & used))

    def test_pk1_r400_p9_negatives_a_handler_given_to_let_go_or_transfer_or_a_stray_signal_signal_is_refused(self):
        before_fix = ('import signal\ndef _run_phase(ex, forward):\n    handlers = (signal.SIGTERM, signal.SIGHUP)\n'
                      '    for s in handlers:\n        ex.handler(s, forward)\n    for s in handlers:\n'
                      '        ex.let_go(s)\n')
        planted = {
            'phases.py:344-345 before fix 4': (before_fix, [('let_go of a handler', '_run_phase', 7)]),
            'a signal attribute': ('import signal\ndef f(ex):\n    ex.let_go(signal.SIGHUP)\n',
                                   [('let_go of a handler', 'f', 3)]),
            'a number of a signal': ('import signal\ndef f(ex):\n    ex.let_go(int(signal.SIGTERM))\n',
                                     [('let_go of a handler', 'f', 3)]),
            'a transfer': ('import signal\ndef f(ex, t):\n    ex.transfer(t.start, signal.SIGTERM)\n',
                           [('transfer of a handler', 'f', 3)]),
            'a name a handler was installed for': ('def f(ex, sig, fn):\n    ex.handler(sig, fn)\n    ex.let_go(sig)\n',
                                                   [('let_go of a handler', 'f', 3)]),
            'a module-level tuple, subscripted': ('import signal\nHANDLED = (signal.SIGTERM, signal.SIGHUP)\n'
                                                  'def f(ex):\n    ex.let_go(HANDLED[0])\n',
                                                  [('let_go of a handler', 'f', 4)]),
            'a comprehension inside a lambda': ('import signal\ndef f(ex):\n    hs = [signal.SIGTERM]\n'
                                                '    g = lambda: [ex.let_go(s) for s in hs]\n',
                                                [('let_go of a handler', 'f', 4)]),
            'signal.signal in an entry point': ('import signal\ndef run_phase(h):\n    signal.signal(signal.SIGTERM, h)\n',
                                                [('signal.signal', 'run_phase', 3)]),
            'signal.signal in a method': ('import signal\nclass Exit:\n    def restore(self, s, old):\n'
                                          '        signal.signal(s, old)\n', [('signal.signal', 'Exit.restore', 4)]),
            'from signal import signal': ('from signal import signal\n', [('signal.signal imported bare', '', 1)]),
        }
        for name, (source, want) in planted.items():
            with self.subTest(planted=name):
                self.assertEqual(handler_violations('sample.py', source), want)
        fine = ('import signal\ndef f(ex, fd, t, h):\n    for s in (signal.SIGTERM, signal.SIGHUP):\n'
                '        ex.handler(s, h)\n    ex.let_go(fd)\n    ex.transfer(t.start, fd)\n')
        self.assertEqual(handler_violations('sample.py', fine), [])
        handler = 'import signal\nclass Exit:\n    def handler(self, s, fn):\n        old = signal.signal(s, fn)\n'
        self.assertEqual(handler_violations('lifecycle.py', handler), [])
        self.assertEqual(handler_violations('phases.py', handler), [('signal.signal', 'Exit.handler', 4)],
                         'a site only in its own file')



# DC-PK1-LIFE Amendment 5 P11 (PK1-R-500): the main thread's mask of an Exit's held signals is set, re-checked and lifted
# only in Exit._finish, around the terminal record's writes and the handlers' restore. A mask lifted, or a pending set
# read, anywhere else could let a delivery reach a handler whose record is already written, or take the re-check's
# delivery away from it. `from signal import <one of them>` is refused.
MASK_CALLS = ('signal.pthread_sigmask', 'signal.sigpending')
MASK_SITES = {
    ('lifecycle.py', 'Exit._finish'): "P11: the held signals blocked around the terminal record's writes, the pending "
                                      're-check after each, the mask lifted only after the restore; P14: the pending '
                                      'read after the restore (a held signal still pending there is owed)',
}


def mask_violations(rel, source, allow=None):
    """(call, function, line) of every MASK_CALLS call outside its sites, and every bare import of one."""
    allow = MASK_SITES if allow is None else allow
    tree = ast.parse(source)
    bad = [('signal mask imported bare', '', node.lineno) for node in ast.walk(tree)
           if isinstance(node, ast.ImportFrom) and node.module == 'signal'
           and any(f'signal.{alias.name}' in MASK_CALLS for alias in node.names)]

    class Sites(_CallSites):
        def visit_Call(self, node):
            name = dotted(node.func)
            if name in MASK_CALLS and (Path(rel).name, self.where()) not in allow:
                self.found.append((name, self.where(), node.lineno))
            ast.NodeVisitor.generic_visit(self, node)
    sites = Sites()
    sites.visit(tree)
    return sorted(set(bad + sites.found), key=lambda b: (b[2], b[0]))


class GuardPk1F5Mask(unittest.TestCase):
    """DC-PK1-LIFE Amendment 5 P11 structural rule over the file boundary (EXIT_FILES), with planted negatives: the
    held signals' mask and its pending re-check only in Exit._finish."""

    def test_pk1_r500_p11_the_held_signals_mask_is_set_checked_and_lifted_only_in_exit_finish(self):
        used = set()
        for name in EXIT_FILES:
            source = (ROOT / 'scripts/product/m4measure' / name).read_text()
            with self.subTest(file=name):
                self.assertEqual(mask_violations(name, source), [])
            used |= {(name, where) for _call, where, _line in mask_violations(name, source, {})}
        self.assertEqual(sorted(used), sorted(MASK_SITES), 'a mask site gone, or one the rule does not list')

    def test_pk1_r500_p11_negatives_a_mask_or_a_pending_read_outside_exit_finish_is_refused(self):
        planted = {
            'the mask lifted in __exit__ before the restore': (
                'import signal\nclass Exit:\n    def __exit__(self, *a):\n'
                '        signal.pthread_sigmask(signal.SIG_SETMASK, set())\n',
                [('signal.pthread_sigmask', 'Exit.__exit__', 4)]),
            'a mask in an entry point': (
                'import signal\ndef run_phase():\n    signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})\n',
                [('signal.pthread_sigmask', 'run_phase', 3)]),
            'a pending read in a handler': (
                'import signal\ndef forward(sig, frame):\n    return signal.sigpending()\n',
                [('signal.sigpending', 'forward', 3)]),
            'a nested function of another method': (
                'import signal\nclass Exit:\n    def handler(self, s, fn):\n        def lift():\n'
                '            signal.pthread_sigmask(signal.SIG_UNBLOCK, {s})\n',
                [('signal.pthread_sigmask', 'Exit.handler', 5)]),
            'from signal import pthread_sigmask': ('from signal import pthread_sigmask\n',
                                                   [('signal mask imported bare', '', 1)]),
            'from signal import sigpending': ('from signal import sigpending as pending\n',
                                              [('signal mask imported bare', '', 1)]),
        }
        for name, (source, want) in planted.items():
            with self.subTest(planted=name):
                self.assertEqual(mask_violations('sample.py', source), want)
        finish = ('import signal\nclass Exit:\n    def _finish(self, held):\n'
                  '        mask = signal.pthread_sigmask(signal.SIG_BLOCK, held)\n'
                  '        def again():\n            return held & signal.sigpending()\n')
        self.assertEqual(mask_violations('lifecycle.py', finish), [])
        self.assertEqual(mask_violations('phases.py', finish), [('signal.pthread_sigmask', 'Exit._finish', 4),
                                                                ('signal.sigpending', 'Exit._finish', 6)],
                         'a site only in its own file')


# DC-PK1-LIFE Amendment 6 P12 (PK1-R-600): a let-in signal that no landed terminal record carries is raised again to this
# process only in Exit._finish, after the handlers' restore and before the mask is lifted. A signal sent to this process
# anywhere else (before the restore, with the mask lifted, in a handler or an entry point) would reach a held handler
# again, or the default action before the record. `from signal import <one of them>` or `from os import kill` is refused.
RERAISE_CALLS = ('signal.raise_signal', 'signal.pthread_kill', 'os.kill')
RERAISE_SITES = {
    ('lifecycle.py', 'Exit._finish'): 'P12, P13: a signal a held handler took that no landed terminal record carries, '
                                      'raised again to this thread under the mask after the restore with SIG_DFL, so '
                                      'the lift ends the process by it',
}


def reraise_violations(rel, source, allow=None):
    """(call, function, line) of every RERAISE_CALLS call outside its sites, and every bare import of one."""
    allow = RERAISE_SITES if allow is None else allow
    tree = ast.parse(source)
    bad = [('self-signal imported bare', '', node.lineno) for node in ast.walk(tree)
           if isinstance(node, ast.ImportFrom) and node.module in ('signal', 'os')
           and any(f'{node.module}.{alias.name}' in RERAISE_CALLS for alias in node.names)]

    class Sites(_CallSites):
        def visit_Call(self, node):
            name = dotted(node.func)
            if name in RERAISE_CALLS and (Path(rel).name, self.where()) not in allow:
                self.found.append((name, self.where(), node.lineno))
            ast.NodeVisitor.generic_visit(self, node)
    sites = Sites()
    sites.visit(tree)
    return sorted(set(bad + sites.found), key=lambda b: (b[2], b[0]))


class GuardPk1F6Reraise(unittest.TestCase):
    """DC-PK1-LIFE Amendment 6 P12 structural rule over the file boundary (EXIT_FILES), with planted negatives: a signal
    is sent to this process (signal.raise_signal, signal.pthread_kill, os.kill) only in Exit._finish."""

    def test_pk1_r600_p12_a_let_in_signal_is_raised_again_only_in_exit_finish(self):
        used = set()
        for name in EXIT_FILES:
            source = (ROOT / 'scripts/product/m4measure' / name).read_text()
            with self.subTest(file=name):
                self.assertEqual(reraise_violations(name, source), [])
            used |= {(name, where) for _call, where, _line in reraise_violations(name, source, {})}
        self.assertEqual(sorted(used), sorted(RERAISE_SITES), 'a re-raise site gone, or one the rule does not list')
        for site, why in RERAISE_SITES.items():
            self.assertGreaterEqual(len(why.split()), 6, site)

    def test_pk1_r600_p12_negatives_a_signal_to_this_process_outside_exit_finish_is_refused(self):
        planted = {
            'a re-raise in __exit__ before the restore': (
                'import signal\nclass Exit:\n    def __exit__(self, *a):\n        signal.raise_signal(signal.SIGTERM)\n',
                [('signal.raise_signal', 'Exit.__exit__', 4)]),
            'a re-raise in a terminal writer': (
                'import signal\ndef _terminal_phase(out, rec, say, stop):\n    def write(ex):\n'
                '        signal.raise_signal(stop["signal"])\n    return write\n',
                [('signal.raise_signal', '_terminal_phase', 4)]),
            'a re-raise in a handler': (
                'import signal\nclass Wrap:\n    def on_signal(self, sig, frame):\n'
                '        signal.pthread_kill(0, sig)\n',
                [('signal.pthread_kill', 'Wrap.on_signal', 4)]),
            'a kill of this process in an entry point': (
                'import os\ndef run_phase(name):\n    os.kill(os.getpid(), 15)\n',
                [('os.kill', 'run_phase', 3)]),
            'a nested function of another Exit method': (
                'import signal\nclass Exit:\n    def _write_terminal(self):\n        def again(s):\n'
                '            signal.raise_signal(s)\n',
                [('signal.raise_signal', 'Exit._write_terminal', 5)]),
            'from signal import raise_signal': ('from signal import raise_signal\n',
                                                [('self-signal imported bare', '', 1)]),
            'from signal import pthread_kill': ('from signal import pthread_kill as kill\n',
                                                [('self-signal imported bare', '', 1)]),
            'from os import kill': ('from os import getpid, kill\n', [('self-signal imported bare', '', 1)]),
        }
        for name, (source, want) in planted.items():
            with self.subTest(planted=name):
                self.assertEqual(reraise_violations('sample.py', source), want)
        finish = ('import signal\nclass Exit:\n    def _finish(self, owed):\n        for sig in sorted(owed):\n'
                  '            signal.raise_signal(sig)\n')
        self.assertEqual(reraise_violations('lifecycle.py', finish), [])
        self.assertEqual(reraise_violations('phases.py', finish), [('signal.raise_signal', 'Exit._finish', 5)],
                         'a site only in its own file')
        self.assertEqual(reraise_violations('sample.py', 'from os import getpid\nfrom signal import SIGTERM\n'), [])


# DC-PK1-LIFE Amendment 7 P13 (PK1-F6-BODY): a terminal write that did not land owes the signals its writer had to
# record. So every product handler names the reader of its entry point's handler state (`taken`, the third argument of
# `.handler(`: what a terminal writer that raised had to record), and every NotWritten names its signals (`signals`, its
# second argument): neither is left out or given as None, so no entry point's writer can leave a signal it took
# unreported to its Exit.
def taken_violations(rel, source) -> list:
    """(rule, function, line) of every `.handler(` call without its `taken` reader and every `NotWritten(` call without
    its `signals` (left out, or the constant None)."""
    def given(call, position, keyword):
        arg = call.args[position] if len(call.args) > position else \
            next((k.value for k in call.keywords if k.arg == keyword), None)
        return arg is not None and not (isinstance(arg, ast.Constant) and arg.value is None)

    class Sites(_CallSites):
        def visit_Call(self, node):
            name = dotted(node.func) or ''
            if isinstance(node.func, ast.Attribute) and node.func.attr == 'handler' and not given(node, 2, 'taken'):
                self.found.append(('handler without taken', self.where(), node.lineno))
            if name.split('.')[-1] == 'NotWritten' and not given(node, 1, 'signals'):
                self.found.append(('NotWritten without signals', self.where(), node.lineno))
            ast.NodeVisitor.generic_visit(self, node)
    sites = Sites()
    sites.visit(ast.parse(source))
    return sorted(set(sites.found), key=lambda b: (b[2], b[0]))


class GuardPk1F6bTaken(unittest.TestCase):
    """DC-PK1-LIFE Amendment 7 P13 structural rule over the file boundary (EXIT_FILES), with planted negatives: every
    product `.handler(` names its handler state's `taken` reader, every `NotWritten(` names its `signals`."""

    def test_pk1_f6b_p13_every_handler_names_its_taken_reader_and_every_notwritten_its_signals(self):
        handlers, notwritten = set(), set()
        for name in EXIT_FILES:
            source = (ROOT / 'scripts/product/m4measure' / name).read_text()
            with self.subTest(file=name):
                self.assertEqual(taken_violations(name, source), [])
            for call in ast.walk(ast.parse(source)):
                if isinstance(call, ast.Call) and isinstance(call.func, ast.Attribute) and call.func.attr == 'handler':
                    handlers.add(name)
                if isinstance(call, ast.Call) and (dotted(call.func) or '').split('.')[-1] == 'NotWritten':
                    notwritten.add(name)
        # the entry points with handlers (the phase runner, wrapper.Run.run, prepare_wrap's Wrap.run) and the writers
        # that catch their own write failure (prepare_wrap's three) are still there: a rule over no call proves nothing
        self.assertEqual(sorted(handlers), ['phases.py', 'prepare_wrap.py', 'wrapper.py'])
        self.assertEqual(sorted(notwritten), ['prepare_wrap.py'])

    def test_pk1_f6b_p13_negatives_a_handler_without_taken_or_a_notwritten_without_signals_is_refused(self):
        planted = {
            'a handler without its reader (phases.py before fix 6b)': (
                'def _run_phase(ex, forward, handlers):\n    for s in handlers:\n        ex.handler(s, forward)\n',
                [('handler without taken', '_run_phase', 3)]),
            'a handler whose reader is None': (
                'class Run:\n    def _run(self, ex, s):\n        ex.handler(s, self.cancel, taken=None)\n',
                [('handler without taken', 'Run._run', 3)]),
            'a handler whose reader is None, positional': (
                'def f(ex, s, fn):\n    ex.handler(s, fn, None)\n', [('handler without taken', 'f', 2)]),
            'a NotWritten without its signals (prepare_wrap.finish before fix 6b)': (
                'import lifecycle\nclass Wrap:\n    def finish(self, code):\n        return lifecycle.NotWritten(code or 1)\n',
                [('NotWritten without signals', 'Wrap.finish', 4)]),
            'a NotWritten whose signals are None': (
                'from lifecycle import NotWritten\ndef t(ex):\n    return NotWritten(1, signals=None)\n',
                [('NotWritten without signals', 't', 3)]),
        }
        for name, (source, want) in planted.items():
            with self.subTest(planted=name):
                self.assertEqual(taken_violations('sample.py', source), want)
        fine = ('import lifecycle\ndef f(ex, s, fn, read, w):\n    ex.handler(s, fn, taken=read)\n'
                '    ex.handler(s, fn, read)\n    return lifecycle.NotWritten(1, signals=w.unrecorded())\n'
                'def g():\n    return lifecycle.NotWritten(1, ())\n')
        self.assertEqual(taken_violations('sample.py', fine), [])


# DC-PK1-LIFE Amendment 8 P14 (PK1-F6B-Q1): setting SIG_IGN discards a pending signal, blocked or not, so Exit._finish
# never sets a disposition of its own other than SIG_DFL: a caller's SIG_IGN or handler goes back only through its
# hold's restore, after the lift. Each signal.signal call in Exit._finish is listed here with its reason (in source
# order), and its disposition is the literal signal.SIG_DFL.
FINISH_DISPOSITIONS = (
    "P14: the end under the mask of a hold whose old disposition is SIG_IGN or a handler (its own back after the lift: "
    'a held signal delivered before that takes SIG_DFL, never a discard)',
    "P13, P11: an owed signal's disposition for its re-raise, and a hold whose restore raised (never its handler left "
    'past the record)',
)


def finish_disposition_calls(source) -> list:
    """(line, disposition) of every signal.signal call in Exit._finish, the disposition its second argument's dotted
    name (None when it is no name)."""
    calls = []

    class Sites(_CallSites):
        def visit_Call(self, node):
            if dotted(node.func) == 'signal.signal' and self.where() == 'Exit._finish':
                arg = node.args[1] if len(node.args) > 1 else None
                calls.append((node.lineno, dotted(arg) if arg is not None else None))
            ast.NodeVisitor.generic_visit(self, node)
    Sites().visit(ast.parse(source))
    return calls


def finish_disposition_violations(source) -> list:
    """The signal.signal calls in Exit._finish whose disposition is not signal.SIG_DFL, and a count that differs from
    FINISH_DISPOSITIONS'."""
    calls = finish_disposition_calls(source)
    bad = [(line, disposition) for line, disposition in calls if disposition != 'signal.SIG_DFL']
    if len(calls) != len(FINISH_DISPOSITIONS):
        bad.append(('count', len(calls)))
    return bad


class GuardPk1F6cDispositions(unittest.TestCase):
    """DC-PK1-LIFE Amendment 8 P14 structural rule (lifecycle.py's Exit._finish), with planted negatives: every
    signal.signal there sets SIG_DFL, each listed with its reason (a SIG_IGN set under the mask would discard a pending
    signal delivered during the hold; a caller's disposition goes back only through its hold's restore)."""

    def test_pk1_f6b_q1_p14_exit_finish_sets_sig_dfl_only_at_its_listed_calls(self):
        source = (ROOT / 'scripts/product/m4measure/lifecycle.py').read_text()
        self.assertEqual(finish_disposition_violations(source), [])
        self.assertEqual([d for _l, d in finish_disposition_calls(source)],
                         ['signal.SIG_DFL'] * len(FINISH_DISPOSITIONS))
        for why in FINISH_DISPOSITIONS:
            self.assertGreaterEqual(len(why.split()), 6, why)

    def test_pk1_f6b_q1_p14_negatives_another_disposition_or_an_unlisted_call_in_exit_finish_is_refused(self):
        head = 'import signal\nclass Exit:\n    def _finish(self, hold, sig, old):\n'
        listed = '        signal.signal(hold.sig, signal.SIG_DFL)\n        signal.signal(sig, signal.SIG_DFL)\n'
        planted = {
            'the restore of SIG_IGN under the mask (fix 6b)': (
                head + listed.replace('hold.sig, signal.SIG_DFL', 'hold.sig, signal.SIG_IGN'), [(4, 'signal.SIG_IGN')]),
            "a hold's old disposition set in _finish": (
                head + listed.replace('hold.sig, signal.SIG_DFL', 'hold.sig, hold.old'), [(4, 'hold.old')]),
            'a disposition by a name': (head + '        signal.signal(hold.sig, old)\n'
                                        '        signal.signal(sig, signal.SIG_DFL)\n', [(4, 'old')]),
            'a third, unlisted call': (head + listed + '        signal.signal(sig, signal.SIG_DFL)\n', [('count', 3)]),
            'a nested function of _finish': (
                head + listed + '        def back():\n            signal.signal(sig, signal.SIG_IGN)\n',
                [(7, 'signal.SIG_IGN'), ('count', 3)]),
        }
        for name, (source, want) in planted.items():
            with self.subTest(planted=name):
                self.assertEqual(finish_disposition_violations(source), want)
        self.assertEqual(finish_disposition_violations(head + listed), [])
        self.assertEqual(finish_disposition_violations(
            'import signal\nclass Wrap:\n    def _finish(self, s):\n        signal.signal(s, signal.SIG_IGN)\n'),
            [('count', 0)], 'only Exit._finish is this rule')


def _is_main_test(test) -> bool:
    """`__name__ == '__main__'`, either way round."""
    if not (isinstance(test, ast.Compare) and len(test.ops) == 1 and isinstance(test.ops[0], ast.Eq)):
        return False
    sides = [test.left, test.comparators[0]]
    return any(isinstance(a, ast.Name) and a.id == '__name__' for a in sides) and \
        any(isinstance(b, ast.Constant) and b.value == '__main__' for b in sides)


def main_block_problems(source) -> list:
    """PK1-R-451: a test module run directly runs every test it defines only if its one `if __name__ == '__main__':`
    block is its last top-level statement (a block mid-file runs the tests above it and exits)."""
    body = ast.parse(source).body
    mains = [i for i, node in enumerate(body) if isinstance(node, ast.If) and _is_main_test(node.test)]
    if not mains:
        return ['no __main__ block']
    bad = [f'{len(mains)} __main__ blocks'] if len(mains) > 1 else []
    return bad + [f'the __main__ block at line {body[i].lineno} is not the last top-level statement'
                  for i in mains if i != len(body) - 1]


class GuardPk1F4MainBlock(unittest.TestCase):
    """PK1-R-451 (agy round 4, probe-pk1-direct-main.log: the file run directly ran 64 of its 90 tests): in every
    tests/bundle/test_m4measure*.py the `__main__` block is the last top-level statement, with planted negatives."""

    def test_pk1_r451_every_m4measure_test_modules_main_block_is_its_last_statement(self):
        files = sorted(glob.glob(str(ROOT / 'tests/bundle/test_m4measure*.py')))
        self.assertGreater(len(files), 10)
        for name in files:
            with self.subTest(file=Path(name).name):
                self.assertEqual(main_block_problems(Path(name).read_text()), [])

    def test_pk1_r451_negatives_a_main_block_mid_file_twice_or_missing_is_refused(self):
        main = "if __name__ == '__main__':\n    unittest.main()\n"
        planted = {
            'mid-file (test_m4measure_pk1.py:3063 before fix 4)': (
                'import unittest\nclass A(unittest.TestCase):\n    pass\n' + main + 'class B(unittest.TestCase):\n'
                '    pass\n', ['the __main__ block at line 4 is not the last top-level statement']),
            'followed by an import': ('import unittest\n' + main + 'import os\n',
                                      ['the __main__ block at line 2 is not the last top-level statement']),
            'twice': ('import unittest\n' + main + main,
                      ['2 __main__ blocks', 'the __main__ block at line 2 is not the last top-level statement']),
            'missing': ('import unittest\nclass A(unittest.TestCase):\n    pass\n', ['no __main__ block']),
            'reversed, mid-file': ("import unittest\nif '__main__' == __name__:\n    unittest.main()\nX = 1\n",
                                   ['the __main__ block at line 2 is not the last top-level statement']),
        }
        for name, (source, want) in planted.items():
            with self.subTest(planted=name):
                self.assertEqual(main_block_problems(source), want)
        self.assertEqual(main_block_problems('import unittest\nclass A(unittest.TestCase):\n    pass\n' + main), [])


if __name__ == '__main__':
    unittest.main()
