"""The lifetime and deadline guard of the M4 measurement (lead design correction DC-R23b item 3; docs/24).

A parser guard, never text matching: every file of scripts/product/m4measure/*.py and scripts/dev/m4_lifecycle_*.py is
read with Python's `ast` and three rules are applied.

1. Ownership. Every subprocess start (Popen, run, call, check_call, check_output, a fork or spawn) goes through
   owned.py: `Owned.popen`, or `owned.run` / `owned.check_output` for a synchronous command (subprocess.run kills and
   waits for its child on every exit of the call). A systemd-run of a unit, a `systemctl start`, a client or driver
   launch (`.client(`, `.launcher(`, `BarrierClient(`) runs inside the `start` of an `Owned.own(...)` registration,
   whose stop finds the resource by an identity known before the start. A held `os.open` is closed by the `try` right
   after it, or is inside such a registration.
2. Timeouts. Every `timeout=` argument (and the one positional timeout of `.settimeout(`, `.wait(`, a thread's
   `.join(` and a poll object's `.poll(`) is a `Deadline.remaining()` call or a named constant of the allowlist.
3. The clock. `time.monotonic()` (or a value derived from it in the same function, or a name that says `mono`) is
   compared only inside deadline.py.

Each exception is an allowlist entry with its reason; an entry that no longer matches a site fails the guard, so the
list stays what the reviewers check. Each refusal has a negative below."""
import ast, glob, sys, textwrap, unittest
from pathlib import Path
from helpers import ROOT

SCOPE = ('scripts/product/m4measure/*.py', 'scripts/dev/m4_lifecycle_*.py')
DEADLINE_MODULE = 'scripts/product/m4measure/deadline.py'
OWNED_MODULE = 'scripts/product/m4measure/owned.py'
START_CALLS = {'subprocess.Popen', 'subprocess.run', 'subprocess.call', 'subprocess.check_call',
               'subprocess.check_output', 'subprocess.getoutput', 'subprocess.getstatusoutput', 'os.fork', 'os.forkpty',
               'os.system', 'os.popen', 'os.posix_spawn', 'os.posix_spawnp', 'os.spawnv', 'os.spawnve', 'os.spawnl',
               'pty.fork', 'pty.spawn'}   # os.exec* replaces this process: it starts nothing beside it
OWNED_RUNS = {'owned.run', 'owned.check_output'}
STARTER_ATTRS = {'client', 'launcher'}
STARTER_NAMES = {'BarrierClient'}
CLOCK_CALLS = {'time.monotonic', 'time.monotonic_ns', 'deadline.now'}
CLOCK_LOCAL_CALLS = {'mono'}          # backfill.mono: an alias of deadline.now kept for the component tests

# Rule 2's named constants and rule 1's exceptions, each with its reason. Keys: '<file>:<function>:<rule>:<detail>'
# (function '' is module level). A key that matches no site fails test_every_allowlist_entry_still_matches_a_site.
ALLOWLIST = {
    'scripts/product/m4measure/owned.py:Owned.popen.stop:raw-timeout:stop_s':
        "the stop of an owned child: terminate, then kill after the duty's own stop_s; its end is read back by ended()",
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
    'scripts/product/m4measure/lifecycle.py:Scoped.abort:raw-timeout:wait':
        "an aborted gate's systemd-run: waited `wait` s (default ABORT_S), then killed through its pidfd",
    'scripts/dev/m4_lifecycle_experiment.py:case:raw-timeout:limit + WRAPPER_EXIT_S':
        "the cell's wrapper waited its phase limit plus WRAPPER_EXIT_S, then killed; the intervals are judged from the records",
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
    'scripts/product/m4measure/private.py:*:raw-timeout:BARRIER_WAIT':
        'a barrier client released within BARRIER_WAIT, else its start fails and abandon() waits for it',
    'scripts/product/m4measure/private.py:*:raw-timeout:ABANDON_S':
        'a failed client start waits for its thread, whose finally stops the unit; the owner reads the unit back by name',
    'scripts/product/m4measure/private.py:*:raw-timeout:CLIENT_STOP_S':
        "a stopped client's thread joined; its ended() reads the thread and the unit back, unknown blocks",
    'scripts/product/m4measure/setup.py:*:raw-timeout:COMMAND_S':
        'one preparation command (git, the approval at the sudo boundary); its exit is checked after it',
    'scripts/product/m4measure/setup.py:*:raw-timeout:HTTP_S':
        "one request to the host's API; the step judges the answer, its waits are Deadline-bounded",
    'scripts/product/m4measure/setup.py:*:raw-timeout:SSE_S':
        "the SSE connection's socket timeout: a stream silent this long is a failed stream (event_error)",
    'scripts/product/m4measure/setup.py:*:raw-timeout:SSE_JOIN_S':
        'the SSE reader thread after its connection was closed; nothing is judged from it',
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
        "sqlite3's busy wait for the one UPDATE's write lock (no host runs on the clone yet)",
    'scripts/product/m4measure/lifecycle.py:*:raw-timeout:VERSION_S':
        'systemd-run --version, once per process; only its version number is used',
    'scripts/product/m4measure/phases.py:*:raw-timeout:STOP_GRACE':
        "a timed-out phase leader's end after SIGTERM; its scope is then cgroup.killed and read back",
    'scripts/product/m4measure/guardian.py:*:raw-timeout:REQUEST_S':
        "one client connection of the guardian's socket; a request that does not arrive is a bad request",
    'scripts/product/m4measure/guardian.py:*:raw-timeout:SERVE_POLL_S':
        "the serve loop's select: a pacing step between its Deadline checks, never a bound itself",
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
    'scripts/product/m4measure/private.py:BarrierClient.__init__.run:unowned-launch:client':
        'Private.client is synchronous: its own Owned registers the unit before the systemd-run and it returns only once the unit is stopped and read back gone (CLIENT_STOP)',
    'scripts/product/m4measure/setup.py:Chain.cli:unowned-launch:client':
        'Private.client is synchronous: its own Owned registers the unit before the systemd-run and it returns only once the unit is stopped and read back gone (CLIENT_STOP)',
    'scripts/product/m4measure/private.py:Backfill.launch.client:unowned-launch:BarrierClient':
        "the start of backfill._subcase's client duty (owner.own start=launch.client); client_stop finds the client by the unit name known before it",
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
    'scripts/product/m4measure/private.py:open_gate:held-open:gate':
        "the FIFO's write end, returned to its one caller (Private.client), which writes and closes it in the try right after",
}


class Violation(tuple):
    """(file, line, rule, detail, key)"""


def dotted(node):
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = dotted(node.value)
        return None if base is None else f'{base}.{node.attr}'
    return None


class Scanner(ast.NodeVisitor):
    def __init__(self, rel, source, allow):
        self.rel, self.allow, self.found, self.used = rel, allow, [], set()
        self.tree = ast.parse(source, rel)
        self.aliases = {}             # local name -> qualified name (imports)
        self.stack = []               # enclosing function names
        self.owned_start = 0          # depth inside an Owned.own(start=...) callable
        self.tainted = [set()]        # per function: names derived from the clock
        self.parents = {}
        for parent in ast.walk(self.tree):
            for child in ast.iter_child_nodes(parent):
                self.parents[child] = parent
        # A module that never reads the clock judges recorded data only (derive.py): the naming rule applies to the
        # modules that do, the clock calls and their derived names everywhere.
        self.reads_clock = False
        for node in ast.walk(self.tree):
            if isinstance(node, ast.Import):
                for a in node.names:
                    self.aliases[a.asname or a.name.split('.')[0]] = a.name if a.asname else a.name.split('.')[0]
            elif isinstance(node, ast.ImportFrom) and node.module:
                for a in node.names:
                    self.aliases[a.asname or a.name] = f'{node.module}.{a.name}'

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
        for k in (key, f'{self.rel}:*:{rule}:{detail}'):
            if k in self.allow:
                self.used.add(k)
                return
        self.found.append(Violation((self.rel, node.lineno, rule, detail, key)))

    # -- scopes -----------------------------------------------------------------------------------------------
    def visit_FunctionDef(self, node):
        self.check_timeout_default(node)
        self.stack.append(node.name)
        self.tainted.append(self.taint(node))
        self.generic_visit(node)
        self.tainted.pop()
        self.stack.pop()

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_ClassDef(self, node):
        self.stack.append(node.name)
        self.generic_visit(node)
        self.stack.pop()

    def visit_Module(self, node):
        self.reads_clock = any(self.is_clock_call(n) for n in ast.walk(node))
        self.tainted = [self.taint(node, module=True)]
        self.generic_visit(node)

    # -- rule 3: the clock --------------------------------------------------------------------------------------
    def is_clock_call(self, node):
        if not isinstance(node, ast.Call):
            return False
        q = self.qual(node.func)
        if q in CLOCK_CALLS or (isinstance(node.func, ast.Name) and node.func.id in CLOCK_LOCAL_CALLS):
            return True
        if q and q.endswith('.now') and self.aliases.get(q.split('.')[0]) == 'deadline':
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

    def taint(self, scope, module=False):
        """The names (and self.attributes) assigned from the clock in this function, to a fixpoint."""
        out = set()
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

    # -- rules 1 and 2 --------------------------------------------------------------------------------------------
    def in_owned_start(self, node):
        """`node` is inside the `start` callable of an `<x>.own(...)` call."""
        child, parent = node, self.parents.get(node)
        while parent is not None:
            if isinstance(parent, ast.Call) and isinstance(parent.func, ast.Attribute) and parent.func.attr == 'own':
                if any(k.arg == 'start' and k is child for k in parent.keywords):
                    return True
            child, parent = parent, self.parents.get(parent)
        return False

    def argv_list(self, node):
        """The list literal a call's first argument is, directly or through one assignment in this function."""
        if not node.args:
            return None
        arg = node.args[0]
        if isinstance(arg, (ast.List, ast.Tuple)):
            return arg
        if isinstance(arg, ast.Name):
            scope = self.parents.get(node)
            while scope is not None and not isinstance(scope, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Module)):
                scope = self.parents.get(scope)
            for n in ast.walk(scope) if scope is not None else ():
                if isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == arg.id for t in n.targets) \
                        and isinstance(n.value, (ast.List, ast.Tuple)):
                    return n.value
        return None

    def starts_unit(self, node, q):
        if q in OWNED_RUNS:
            argv = self.argv_list(node)
            if argv is not None and argv.elts:
                words = [e.value for e in argv.elts if isinstance(e, ast.Constant) and isinstance(e.value, str)]
                first = argv.elts[0]
                if isinstance(first, ast.Constant) and first.value == 'systemd-run' and '--version' not in words \
                        and '--scope' not in words:
                    return 'systemd-run'
                if words[:1] == ['systemctl'] and any(w in ('start', 'restart') for w in words):
                    return 'systemctl start'
        if isinstance(node.func, ast.Attribute) and node.func.attr == 'systemctl' and node.args \
                and isinstance(node.args[0], ast.Constant) and node.args[0].value in ('start', 'restart'):
            return 'systemctl start'
        return None

    def visit_Call(self, node):
        q = self.qual(node.func)
        if q in START_CALLS and self.rel != OWNED_MODULE:
            self.report(node, 'unowned-start', q)
        unit = self.starts_unit(node, q)
        if unit and not self.in_owned_start(node):
            self.report(node, 'unowned-unit', unit)
        starter = (node.func.attr if isinstance(node.func, ast.Attribute) and node.func.attr in STARTER_ATTRS else
                   node.func.id if isinstance(node.func, ast.Name) and node.func.id in STARTER_NAMES else None)
        # A launch that hands its owner in (`owner=`) registers with it inside the callee, where rule 1 is checked again.
        if starter and not self.in_owned_start(node) and not any(k.arg == 'owner' for k in node.keywords):
            self.report(node, 'unowned-launch', starter)
        if q == 'os.open' and not self.in_owned_start(node) and not self.closed_by_next_try(node):
            self.report(node, 'held-open', ast.unparse(node.args[0]) if node.args else '')
        for k in node.keywords:
            if k.arg == 'timeout':
                self.check_timeout(node, k.value)
        if q == 'select.select' and len(node.args) == 4:
            self.check_timeout(node, node.args[3])
        if isinstance(node.func, ast.Attribute) and len(node.args) == 1 and not node.keywords:
            attr, recv = node.func.attr, dotted(node.func.value) or ''
            if attr in ('settimeout', 'wait') or (attr == 'join' and 'thread' in recv.lower()) \
                    or (attr == 'poll' and recv not in ('', 'self')):
                self.check_timeout(node, node.args[0])
        self.generic_visit(node)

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
        # A unit conversion of what is left (seconds to milliseconds for poll) is still what is left.
        if isinstance(value, ast.BinOp) and isinstance(value.op, ast.Mult) and (
                (self.is_remaining(value.left) and isinstance(value.right, ast.Constant))
                or (self.is_remaining(value.right) and isinstance(value.left, ast.Constant))):
            return
        if isinstance(value, ast.Constant) and value.value is None:
            self.report(node, 'raw-timeout', 'None')
            return
        if isinstance(value, ast.Constant) and value.value == 0 and not isinstance(value.value, bool):
            return   # a non-blocking probe (select's 0): no wait at all, so no bound to clamp
        self.report(node, 'raw-timeout', ast.unparse(value)[:80])

    def check_timeout_default(self, node):
        args = node.args
        pairs = list(zip(args.args[len(args.args) - len(args.defaults):], args.defaults)) + \
            [(a, d) for a, d in zip(args.kwonlyargs, args.kw_defaults) if d is not None]
        for a, d in pairs:
            if a.arg == 'timeout':
                self.stack.append(node.name)
                self.check_timeout(d, d)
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

    def closed_by_next_try(self, node):
        """`fd = os.open(...)` followed at once by a try whose finally closes fd."""
        stmt = self.parents.get(node)
        if not (isinstance(stmt, ast.Assign) and len(stmt.targets) == 1 and isinstance(stmt.targets[0], ast.Name)):
            return False
        name = stmt.targets[0].id
        nxt = self.following(stmt)
        if isinstance(nxt, ast.Try):
            for n in (x for s in nxt.finalbody for x in ast.walk(s)):
                if isinstance(n, ast.Call) and self.qual(n.func) == 'os.close' and n.args \
                        and isinstance(n.args[0], ast.Name) and n.args[0].id == name:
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


class Guard(unittest.TestCase):
    def test_the_measurement_sources_pass_the_guard(self):
        found, _ = scan_all()
        self.assertEqual([f'{v[0]}:{v[1]}: {v[2]} {v[3]}  [{v[4]}]' for v in found], [])

    def test_every_allowlist_entry_still_matches_a_site_and_has_a_reason(self):
        _, used = scan_all()
        self.assertEqual(sorted(set(ALLOWLIST) - used), [])
        self.assertEqual([k for k, why in ALLOWLIST.items() if len(why.split()) < 6], [])

    def test_the_scope_is_not_empty_and_holds_both_primitives(self):
        rels = {str(p.relative_to(ROOT)) for p in scope_files()}
        self.assertIn(DEADLINE_MODULE, rels)
        self.assertIn(OWNED_MODULE, rels)
        self.assertIn('scripts/dev/m4_lifecycle_experiment.py', rels)
        self.assertGreater(len(rels), 20)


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

    def test_a_raw_timeout_is_refused(self):
        self.assertEqual(rules('import owned\ndef f():\n    owned.run(["true"], timeout=30)\n'),
                         [('raw-timeout', '30')])
        self.assertEqual(rules('def f(c, end, now):\n    c.settimeout(end - now)\n'), [('raw-timeout', 'end - now')])
        self.assertEqual(rules('def f(e):\n    e.wait(5)\n'), [('raw-timeout', '5')])
        self.assertEqual(rules('def f(self):\n    self.thread.join(5)\n'), [('raw-timeout', '5')])
        self.assertEqual(rules('def f(x, timeout=30):\n    pass\n'), [('raw-timeout', '30')])
        self.assertEqual(rules('import select\ndef f(fds):\n    select.select(fds, [], [], 0.2)\n'), [('raw-timeout', '0.2')])
        self.assertEqual(rules('def f(c):\n    c.request(timeout=None)\n'), [('raw-timeout', 'None')])

    def test_a_remaining_or_allowlisted_timeout_passes(self):
        self.assertEqual(rules('import owned\ndef f(dl):\n    owned.run(["true"], timeout=dl.remaining())\n'), [])
        self.assertEqual(rules('def f(p, dl):\n    p.poll(dl.remaining() * 1000)\n'), [])
        # A bound made on the spot is its argument: Deadline.after(30).remaining() is the raw 30.
        self.assertEqual(rules('import owned\ndef f():\n    owned.run(["true"], timeout=Deadline.after(30).remaining())\n'),
                         [('raw-timeout', '30')])
        self.assertEqual(rules('def f(p, dl, n):\n    p.poll(dl.remaining() * n)\n'), [('raw-timeout', 'dl.remaining() * n')])
        allow = {'scripts/product/m4measure/sample.py:f:raw-timeout:STEP_S': 'a named constant with its own reason'}
        self.assertEqual(rules('import owned\ndef f():\n    owned.run(["true"], timeout=STEP_S)\n', allow=allow), [])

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
        # A function's result is not the clock because an argument is: an exit code compared is no clock comparison.
        self.assertEqual(rules('import time\ndef f(c, t0):\n    rc, seen = wait(c, t0 + time.monotonic())\n'
                               '    return rc >= 0\n'), [])
        self.assertEqual(rules('import time\ndef f(end):\n    return time.monotonic() > end\n', rel=DEADLINE_MODULE), [])

    def test_a_unit_started_outside_an_owned_registration_is_refused(self):
        src = ('import owned\ndef f(o, unit):\n    run = ["systemd-run", "--user", f"--unit={unit}", "true"]\n'
               '    owned.run(run, timeout=o.remaining())\n')
        self.assertEqual(rules(src), [('unowned-unit', 'systemd-run')])
        owned_src = ('import owned\ndef f(o, dl, unit):\n    run = ["systemd-run", "--user", f"--unit={unit}", "true"]\n'
                     '    o.own("unit", unit, start=lambda: owned.run(run, timeout=dl.remaining()), stop=None,'
                     ' ended=None)\n')
        self.assertEqual(rules(owned_src), [])
        self.assertEqual(rules('def f(p):\n    p.systemctl("start", "x.slice")\n'), [('unowned-unit', 'systemctl start')])

    def test_a_client_or_driver_launch_outside_an_owned_registration_is_refused(self):
        self.assertEqual(rules('def f(launch):\n    return launch.client()\n'), [('unowned-launch', 'client')])
        self.assertEqual(rules('def f(p, argv):\n    return p.launcher("service", argv)\n'),
                         [('unowned-launch', 'launcher')])
        self.assertEqual(rules('def f(p, argv, o):\n    return p.launcher("service", argv, owner=o)\n'), [])
        self.assertEqual(rules('def f(o, launch):\n    return o.own("client", "u", start=lambda: launch.client(),'
                               ' stop=None, ended=None)\n'), [])
        # Outside the start callable (here: the stop) is no registration of the start.
        self.assertEqual(rules('def f(o, launch):\n    return o.own("client", "u", start=None,'
                               ' stop=lambda: launch.client(), ended=None)\n'), [('unowned-launch', 'client')])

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


if __name__ == '__main__':
    unittest.main()
