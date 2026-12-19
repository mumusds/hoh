"""M4 pre-QA PK1 fix 1, DC-PK1-LIFE M7 (REQ-064): the generated fault matrix of the measurement tool's lifetime rules.

The wrapper list is GENERATED from the AST of lifecycle.py, guardian.py and prepare_wrap.py: every OS-level call wrapper
they use (os.*, pidfd, fcntl, select, open/read/write/replace, the manager runner) is either injected or listed with
the reason it is not. A healthy run of each entry point (Manifest.cleanup, reap_pass, Guardian.handle register / hello
/ teardown and the group teardown it drives, reap() as `--reap` calls it, Wrap.run) finds the wrappers it reaches; each
reached wrapper is crossed with EINTR, EIO, EACCES, ENOENT and EMFILE (a timeout and a non-zero exit for the manager
runner), every cell that cannot apply listed with its reason. A cell injects its fault at the wrapper's first call
after the entry point began (a read's EIO then its own descriptor's close EINTR for the paired cells) and asserts it
fired. Five oracles judge it, written from the injected fault only, never from the product's code or wording:

- o1: no signal to an identity that was not verified (the foreign pid of the scenario; a pid whose identity call
  failed, after the failure);
- o2: no ok or proof while a registered member lives;
- o3: every injected error is in the record (its unique token, or the manager's timeout or exit), the first first;
- o4: every descriptor the cell saw opened is closed once the caller's own releases ran;
- o5: the terminal record is written (a reply, a proof, reap.json, wrapper.json), or rc 1 says why it was not.

The matrix proves itself (Pk1F1MatrixOracles): a product that loses an error and a product that answers ok over a
live member must each fail it. Synthetic cgroups, /proc and pidfds (low24's sweep world); no unit, no manager, no
kernel signal; the wrapper's real child is the test's own `sleep`.
"""
import ast
import collections
import contextlib
import errno
import io
import json
import os
import select
import signal
import subprocess
import sys
import time
import types
import unittest
from pathlib import Path
from unittest import mock

import test_m4measure_low24 as low24
import test_m4measure_pk1 as pk1

lifecycle, prepare_wrap, proc = low24.lifecycle, low24.prepare_wrap, low24.proc
import fcntl  # noqa: E402
import guardian  # noqa: E402

SOURCES = ('lifecycle.py', 'guardian.py', 'prepare_wrap.py')
MODULES = ('os', 'signal', 'select', 'fcntl', 'owned', 'socket', 'subprocess', 'shutil')
PATH_METHODS = ('open', 'read_text', 'read_bytes', 'write_text', 'write_bytes', 'exists', 'is_file', 'is_dir',
                'is_symlink', 'iterdir', 'mkdir', 'unlink', 'rmdir', 'rename', 'replace', 'resolve', 'stat', 'lstat',
                'touch', 'chmod')
IO_HELPERS = ('open', 'write_json', 'append_jsonl', 'start_time', 'process_cgroup', 'cgroup_of', 'identity',
              'holds_lock', 'show', 'systemctl', 'Gated', 'boot_id')
ERRNOS = (errno.EINTR, errno.EIO, errno.EACCES, errno.ENOENT, errno.EMFILE)
# DC-PK1-LIFE N5: the unit states an ANSWER cell gives a unit from its call on (the manager shows it so on every later
# show): restart pending, starting, reloading, stopping, active again after a stop (a merged start), gone
UNIT_STATES = ('auto-restart', 'activating', 'reloading', 'deactivating', 'merged', 'not-found')
RUNNING_STATES = ('auto-restart', 'activating', 'reloading', 'deactivating', 'merged')
PENDING_STATES = ('auto-restart', 'activating', 'reloading', 'deactivating')
# The product's own call sites: a call the standard library makes inside a wrapper (pathlib's is_dir in mkdir, os.fwalk's
# own opens and closes) is not one; the entry harness's calls (its record reads) are not either.
CALLERS = ('lifecycle', 'guardian', 'prepare_wrap', 'proc')
MANAGER = ('timeout', 'exit')

# kind -> the errnos a call of that kind can report to the product
KINDS = {
    'alloc': {errno.EIO, errno.EACCES, errno.ENOENT, errno.EMFILE},   # opens a descriptor by a path
    'alloc-fd': {errno.EIO, errno.EMFILE},                             # opens a descriptor from a pid or a descriptor
    'path': {errno.EIO, errno.EACCES, errno.ENOENT},                   # a path call that allocates nothing
    'walk': {errno.EIO, errno.EACCES, errno.ENOENT, errno.EMFILE},     # a path call that opens descriptors inside
    'fd': {errno.EIO},                                                 # a call on an open descriptor
    'fd-write': {errno.EIO, errno.EACCES},                             # a write on an open cgroupfs descriptor
    'close': {errno.EINTR, errno.EIO},
    'manager': {errno.EIO, errno.EACCES, errno.ENOENT, errno.EMFILE},  # the exec of the manager runner
}
WHY_NOT = {
    errno.EINTR: 'EINTR is retried inside the call (PEP 475); close is the one call that reports it',
    errno.EIO: 'no I/O error reaches this call',
    errno.EACCES: 'no permission check on an open descriptor',
    errno.ENOENT: 'no path: a descriptor, a pid or a descriptor set',
    errno.EMFILE: 'allocates no descriptor',
}

# Every OS-level name the AST finds: ('inject', kind, [(module, attribute)]) or ('listed', reason).
CLASSIFIED = {
    'os.open': ('inject', 'alloc', [(os, 'open')]),
    'os.close': ('inject', 'close', [(os, 'close')]),
    'os.read': ('inject', 'fd', [(os, 'read')]),
    'os.write': ('inject', 'fd-write', [(os, 'write')]),
    'os.stat': ('inject', 'path', [(os, 'stat')]),
    'os.fstat': ('inject', 'fd', [(os, 'fstat')]),
    'os.dup': ('inject', 'alloc-fd', [(os, 'dup')]),
    'os.pidfd_open': ('inject', 'alloc-fd', [(os, 'pidfd_open')]),
    'os.fwalk': ('inject', 'walk', [(os, 'fwalk')]),
    'os.walk': ('inject', 'walk', [(os, 'walk')]),
    'os.listdir': ('inject', 'alloc-fd', [(os, 'listdir')]),
    'os.unlink': ('inject', 'path', [(os, 'unlink')]),
    'os.rmdir': ('inject', 'path', [(os, 'rmdir')]),
    'os.chmod': ('inject', 'path', [(os, 'chmod')]),
    'os.fchmod': ('inject', 'fd', [(os, 'fchmod')]),
    'signal.pidfd_send_signal': ('inject', 'fd', [(signal, 'pidfd_send_signal')]),
    'select.select': ('inject', 'fd', [(select, 'select')]),
    'fcntl.flock': ('inject', 'fd', [(fcntl, 'flock')]),
    'Path.open': ('inject', 'alloc', [(Path, 'open')]),
    'Path.read_text': ('inject', 'walk', [(Path, 'read_text')]),
    # proc's helpers open through proc.open: start_time's /proc/<pid>/stat, write_json's and append_jsonl's files
    'start_time': ('inject', 'alloc', [(proc, 'open')]),
    'write_json': ('inject', 'walk', [(guardian, 'write_json'), (prepare_wrap, 'write_json')]),
    'append_jsonl': ('inject', 'walk', [(guardian, 'append_jsonl'), (prepare_wrap, 'append_jsonl')]),
    'owned.run': ('inject', 'manager', [(lifecycle.owned, 'run')]),
    'process_cgroup': ('listed', 'reads /proc/<pid>/cgroup through Path.read_text: injected there'),
    'cgroup_of': ('listed', 'reads /proc/<pid>/cgroup through Path.read_text: injected there'),
    'show': ('listed', "prepare_wrap's manager show runs through owned.run: injected there"),
    'systemctl': ('listed', "prepare_wrap's manager call runs through owned.run: injected there"),
    'os.fspath': ('listed', 'a type conversion, no system call'),
    'os.getpid': ('listed', 'cannot fail'),
    'os.getuid': ('listed', 'cannot fail'),
    'os.urandom': ('listed', "the wrapper's exec id before the lock is taken; its failure leaves before any record"),
    'os.get_inheritable': ('listed', 'on the lock descriptor just opened and checked: EBADF only, never reached'),
    'os.getpgid': ('listed', "the gate child's own pgid read beside its start time; a failure keeps the leader "
                             'without a start, so the command is never released (Pk1F1TerminalRecord)'),
    'signal.Signals': ('listed', 'an enum lookup, no system call'),
    'signal.signal': ('listed', 'installs a handler for the process, not an object of the manifest'),
    # DC-PK1-LIFE Amendment 5 P11 (PK1-R-500): the Exit's mask and re-check around its terminal record
    'signal.pthread_sigmask': ('listed', "the main thread's mask of an Exit's held signals around its terminal record: "
                                         'fails only for an invalid how or signal (EINVAL), never reached; it changes no '
                                         'object of the manifest (Pk1F5Deliveries)'),
    'signal.sigpending': ('listed', "the Exit's re-check of a held signal's delivery after a terminal record's write: "
                                    'fails only for a bad address (EFAULT), never reached (Pk1F5Deliveries)'),
    # DC-PK1-LIFE Amendment 6 P12 (PK1-R-600): a let-in signal no landed record carries, raised again under the mask
    'signal.raise_signal': ('listed', "the Exit's re-raise to its own thread, after the restore, of a held signal it let "
                                      'in that no landed terminal record carries: fails only for an invalid signal '
                                      '(EINVAL), never reached; it changes no object of the manifest (Pk1F6Rewrites)'),
    'socket.socket': ('listed', "the guardian's serve loop transport, outside the entry points (Guardian.handle is "
                                'entered with its message)'),
    'socket.recv_fds': ('listed', "the guardian's serve loop transport, outside the entry points"),
    'Gated': ('listed', "Wrap.run's gate: the entry harness fakes systemd-run (no unit is started)"),
    'identity': ('listed', "the guardian's own identity in the teardown ack: faked by the entry harness"),
    'holds_lock': ('listed', "the hello's /proc/locks check: faked by the hello harness (no lock is held)"),
    'Path.exists': ('listed', "guardian's test-only cleanup barrier (an env-named file), never evidence or a record"),
    'Path.is_dir': ('listed', "Wrap.run's --out check before the lock: an error answers False and refuses"),
    'Path.is_symlink': ('listed', "Wrap.run's --out check before the lock: an error answers False, then is_dir "
                                  'refuses'),
    'Path.iterdir': ('listed', "Wrap.run's --out check before the lock: its OSError is caught there (rc 1)"),
    # DC-PK1-LIFE P4 (PK1-R-313): prepare_wrap's entry, before Wrap.run (the matrix's wrap entry): its own cells
    'os.scandir': ('listed', "prepare_wrap.wrap's --out listing before the lock: its OSError is a fault of the entry's "
                             'Exit, rc 1 with its terminal record (Pk1F3Exits R-313 scandir)'),
    'write_json_new': ('listed', "prepare_wrap.wrap's terminal record before Wrap.run (exclusive create): its OSError "
                                 'is said with the reason, rc 1 (Pk1F3Exits R-313)'),
    'Path.mkdir': ('listed', "the guardian's state directory, made before any entry point"),
    'Path.unlink': ('listed', "the guardian's socket path, before its serve loop"),
    'Path.resolve': ('listed', 'resolves a path without a strict check (no OSError but a symlink loop); a root '
                               "resolve's error is the step `root resolve`, covered by low24's root rows"),
    # DC-PK1-LIFE N5 (PK1-R-253): the called modules' I/O helpers, the os.path chain and the in-memory calls
    'disk.on_disk': ('inject', 'path', [(prepare_wrap.disk, 'on_disk')]),
    'locks.check_facility': ('inject', 'path', [(prepare_wrap.locks, 'check_facility')]),
    'stat_fields': ('listed', 'reads /proc/<pid>/stat through proc.open: injected there (the start_time row)'),
    'os.path.normpath': ('listed', 'a string operation, no system call'),
    'scopes.manager_root': ('listed', "a string parse of the guardian's own cgroup path, no system call"),
    'scopes.Watch': ('listed', "the hello's admission watch, built only when the guardian runs as a service of a user "
                               "manager (scopes.manager_root of its cgroup); its inotify and rescans are the "
                               "admission's sampling, which no lifetime entry point drives"),
    **{name: ('listed', "the admission and envelope sampling: called only in Guardian.register_envelope, "
                        "take_envelope_sample, rebind, first_sights, take_sample and verdict (the 'envelope' and 'end' "
                        "ops, start_cleanup and the serve loop's sampling), none of which a lifetime entry point "
                        "(Guardian.handle hello / register / teardown, Manifest.cleanup, reap_pass, reap, Wrap.run) "
                        "calls")
       for name in ('admission.descent', 'admission.evaluate', 'admission.exclude_dry_runs', 'admission.reread',
                    'admission.sample', 'admission.scope_proof', 'admission.within', 'envelope.judge', 'envelope.scan',
                    'envelope.validate', 'scopes.look', 'scopes.look_unit')},
    'locks.fixture_init': ('listed', "the `component` command's lock set-up, not a lifetime entry point"),
    'argparse.ArgumentParser': ('listed', "main()'s command line parser, before any entry point"),
    **{name: ('listed', 'in memory, no system call')
       for name in ('hashlib.sha256', 'itertools.count', 'json.dumps', 'json.loads', 'math.isfinite', 'shlex.split',
                    'stat.S_IMODE', 'stat.S_ISDIR', 'stat.S_ISREG', 'sys.exc_info', 'ordered')},
    **{name: ('listed', 'a thread object or primitive: no descriptor and no path')
       for name in ('threading.Event', 'threading.Lock', 'threading.RLock', 'threading.Thread', 'threading.local')},
    **{name: ('listed', 'a clock read, a time format or a sleep: no descriptor and no path')
       for name in ('time.gmtime', 'time.monotonic', 'time.sleep', 'time.strftime', 'time.time', 'Deadline',
                    'Deadline.after', 'now')},
}


def ast_names() -> dict:
    """Every OS-level call name of the three files, with the files that call it. DC-PK1-LIFE N5 (PK1-R-253): besides
    the os/signal/select/fcntl/owned/socket calls, the Path methods and the I/O helpers by name, every call through a
    module or a name the file imports (stat_fields, disk.on_disk, locks.check_facility, scopes.*, admission.*,
    envelope.*, time.*, json.*, ...) and the os.path.* chain; a call into another of the three files is scanned there."""
    found = collections.defaultdict(set)
    base = Path(lifecycle.__file__).parent
    own = {Path(name).stem for name in SOURCES}
    for name in SOURCES:
        tree = ast.parse((base / name).read_text())
        modules, helpers = set(MODULES), set(IO_HELPERS)
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                modules |= {a.asname or a.name for a in node.names} - own
            elif isinstance(node, ast.ImportFrom) and node.module not in (*own, '__future__', 'typing', 'pathlib'):
                helpers |= {a.asname or a.name for a in node.names}
        for node in ast.walk(tree):
            if not isinstance(node, ast.Call):
                continue
            f = node.func
            if isinstance(f, ast.Attribute) and isinstance(f.value, ast.Attribute) \
                    and isinstance(f.value.value, ast.Name) and (f.value.value.id, f.value.attr) == ('os', 'path'):
                found[f'os.path.{f.attr}'].add(name)
            elif isinstance(f, ast.Attribute) and isinstance(f.value, ast.Name) and f.value.id in modules | helpers:
                found[f'{f.value.id}.{f.attr}'].add(name)
            elif isinstance(f, ast.Attribute) and f.attr in PATH_METHODS:
                found[f'Path.{f.attr}'].add(name)
            elif isinstance(f, ast.Name) and f.id in helpers:
                found[f.id].add(name)
    return dict(found)


class Injector:
    """The fault layer over every injected wrapper (outermost, over the entry harness's own fakes). It counts the
    calls of each wrapper while armed; a cell's `plan` fails the first armed call of its wrapper with its errno (a
    close calls through first: Linux released the descriptor), or for the manager runner raises a timeout or answers
    exit 1. `pair` then fails the close of that same descriptor with EINTR. Every descriptor it saw allocated and
    closed is kept (o4); every injected fault has a unique token (o3)."""

    def __init__(self, wrappers):
        self.wrappers = wrappers
        self.armed = False
        self.reached = collections.Counter()
        self.plan = None  # (wrapper, code or 'timeout' or 'exit', pair)
        self.injected = []  # (token, wrapper, pid or None, signals sent before it)
        self.opened, self.closed = set(), []
        self.pair_fd = None
        self.sent = None  # the harness's signal list (o1)
        self.events = []  # ('open', fd, pid) / ('dup', fd, source) / ('verified', None, pid) / ('signal', fd, None)
        # DC-PK1-LIFE N5: a STATE cell (`state`: its label) or an ANSWER cell (`answer`: (call index, kind)); the
        # scenario names the pid a recorded start claims (`claimed`) and the unit a recorded InvocationID claims
        # (`unit`, read again from its `from_show`-th show); `target` is the pid the state was applied to
        self.state, self.answer = None, None
        self.claimed, self.unit, self.from_show = None, None, 1
        self.target, self.applied = None, 0
        self.calls = []  # every manager call in the window: (verb, unit, the fields its answer printed)
        self.told = []  # what each call of the window answered the product: (index, verb, unit, kind, props or None)
        self.overlay = {}  # unit -> the persistent state an ANSWER cell gave it
        self.cgroup_reads = collections.Counter()
        self.first_seen = {}  # unit -> its first loaded answer (the identity an ANSWER cell's unit state keeps)

    def token(self):
        return f'pk1f1-matrix-fault-{len(self.injected) + 1}'

    def fire(self, name, code, pid=None):
        token = self.token()
        self.injected.append((token, name, pid, len(self.sent) if self.sent is not None else 0))
        return OSError(code, f'{os.strerror(code)} [{token}]')

    def wrap(self, name, kind, real):
        layer = self

        def call(*args, **kw):
            product = sys._getframe(1).f_globals.get('__name__') in CALLERS
            if layer.armed and product and name == 'owned.run':
                return layer.manager_call(real, args, kw)
            if layer.armed and product and name in ('Path.read_text', 'start_time') and layer.pid_of(args):
                changed = layer.identity_read(name, real, args, kw)
                if changed is not None:
                    return changed()
            due = product and layer.armed and layer.plan is not None and layer.plan[0] == name and not any(
                n == name for _t, n, _p, _s in layer.injected)
            if layer.armed and product:
                layer.reached[name] += 1
            if kind == 'close':
                fd = args[0]
                try:
                    result = real(*args, **kw)
                finally:  # a close that reported an error released its descriptor (Linux)
                    layer.closed.append(fd)
                if due:
                    raise layer.fire(name, layer.plan[1])
                if layer.pair_fd is not None and fd == layer.pair_fd:
                    layer.pair_fd = None
                    raise layer.fire('os.close', errno.EINTR)
                return result
            if due:
                code = layer.plan[1]
                if kind == 'manager':
                    argv = args[0] if args else kw.get('args')
                    if code == 'timeout':
                        layer.fire(name, errno.ETIMEDOUT)
                        raise subprocess.TimeoutExpired(argv, 1)
                    if code == 'exit':
                        token = layer.fire(name, errno.EIO).strerror.split('[')[-1].rstrip(']')
                        return subprocess.CompletedProcess(argv, 1, '', f'injected [{token}]')
                pid = args[0] if name in ('os.pidfd_open',) else layer.pid_of(args)
                exc = layer.fire(name, code, pid)
                if layer.plan[2] and kind in ('fd', 'fd-write') and args and isinstance(args[0], int):
                    layer.pair_fd = args[0]
                raise exc
            result = real(*args, **kw)
            if kind in ('alloc', 'alloc-fd') and isinstance(result, int):
                layer.opened.add(result)
            if layer.armed:
                if name == 'os.pidfd_open':
                    layer.events.append(('open', result, args[0]))
                elif name == 'os.dup':
                    layer.events.append(('dup', result, args[0]))
                elif name in ('start_time', 'Path.read_text') and layer.pid_of(args) is not None:
                    # an identity read of that pid that completed: its start time, or its cgroup (a cgroup's member)
                    layer.events.append(('verified', None, layer.pid_of(args)))
                elif name == 'signal.pidfd_send_signal':
                    layer.events.append(('signal', args[0], None))
            return result
        return call

    # -- N5: the STATE and ANSWER dimensions ------------------------------------------------------------------------
    START_CHANGED = b'1 (fixture) S ' + b'1 ' * 18 + b'42\n'

    def identity_read(self, name, real, args, kw):
        """A STATE cell's identity read of its target, or None to let the read through. `start`: the process at the
        claimed pid has another start time (every stat read of it); a cgroup state: every read of the first pid whose
        cgroup the entry reads (its target) fails, answers another cgroup, nothing, or no cgroup v2 line."""
        pid, what = self.pid_of(args), Path(args[0]).name
        if name == 'Path.read_text' and what == 'cgroup':
            self.cgroup_reads[pid] += 1
        label = self.state
        if label is None:
            return None
        if label == 'start' and pid == self.claimed:  # the pid is another process now: another start, elsewhere
            self.applied += 1
            self.target = pid
            if name == 'start_time' and what == 'stat':
                return lambda: io.BytesIO(self.START_CHANGED)
            if name == 'Path.read_text' and what == 'cgroup':
                return lambda: '0::/elsewhere-pk1f2.scope\n'
            return None
        if not (label == 'sibling' or label.startswith('cgroup-')) or name != 'Path.read_text' or what != 'cgroup':
            return None
        if self.target is None:
            self.target = pid
        if pid != self.target:
            return None
        self.applied += 1
        if label in ('cgroup-ENOENT', 'cgroup-EACCES', 'cgroup-EIO'):
            code = getattr(errno, label.split('-')[1])
            exc = self.fire(name, code, pid)

            def raising():
                raise exc
            return raising
        if label == 'cgroup-empty':
            return lambda: ''
        if label == 'cgroup-garbage':
            return lambda: 'no cgroup v2 line here\n'
        text = real(*args, **kw)  # sibling: moved to a sibling of its cgroup
        path = next((line[3:] for line in text.splitlines() if line.startswith('0::')), '/')
        return lambda: f'0::{path.rsplit("/", 1)[0]}/hoh-m4-sibling-pk1f2.scope\n'

    @staticmethod
    def argv_of(args, kw):
        argv = list(args[0] if args else kw.get('args'))
        words = [a for a in argv[1:] if not str(a).startswith('-')]
        return argv, (words[0] if words else ''), (words[1] if len(words) > 1 else '')

    @staticmethod
    def props(stdout):
        return dict(line.split('=', 1) for line in (stdout or '').splitlines() if '=' in line)

    def manager_call(self, real, args, kw):
        """The manager runner in the window: counted (its index, verb, unit and printed fields); an errno cell's
        first call faulted as before; an ANSWER cell's call answered as its kind says (from then on, for a unit
        state); a STATE cell's MainPID or InvocationID changed from the unit's `from_show`-th show on."""
        argv, verb, unit = self.argv_of(args, kw)
        index = len(self.calls)
        self.reached['owned.run'] += 1
        due = self.plan is not None and self.plan[0] == 'owned.run' and not any(
            n == 'owned.run' for _t, n, _p, _s in self.injected)
        if due and self.plan[1] == 'timeout':
            self.fire('owned.run', errno.ETIMEDOUT)
            self.calls.append((verb, unit, ()))
            raise subprocess.TimeoutExpired(argv, 1)
        if due and self.plan[1] == 'exit':
            token = self.fire('owned.run', errno.EIO).strerror.split('[')[-1].rstrip(']')
            self.calls.append((verb, unit, ()))
            return subprocess.CompletedProcess(argv, 1, '', f'injected [{token}]')
        if due:
            self.calls.append((verb, unit, ()))
            raise self.fire('owned.run', self.plan[1])
        kind = self.answer[1] if self.answer and self.answer[0] == index else None
        if kind == 'timeout':
            self.applied += 1
            self.fire('owned.run', errno.ETIMEDOUT)
            self.calls.append((verb, unit, ()))
            self.told.append((index, verb, unit, kind, None))
            raise subprocess.TimeoutExpired(argv, 1)
        result = real(*args, **kw)
        printed = self.props(getattr(result, 'stdout', ''))
        self.calls.append((verb, unit, tuple(printed)))
        if verb == 'show' and printed.get('LoadState') == 'loaded':
            self.first_seen.setdefault(unit, printed)
        props, told = dict(printed), None
        if kind in UNIT_STATES:
            self.overlay[unit] = kind
        if verb == 'show' and self.overlay.get(unit):
            props.update(self.unit_state(self.overlay[unit], unit))
            told = self.overlay[unit]
        if kind == 'exit':
            token = self.fire('owned.run', errno.EIO).strerror.split('[')[-1].rstrip(']')
            props = {**props, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'SubState': 'dead'} \
                if verb == 'show' else props
            result = subprocess.CompletedProcess(argv, 1, ''.join(f'{k}={v}\n' for k, v in props.items()),
                                                 f'injected [{token}]')
            told = kind
        elif kind and kind.startswith(('missing:', 'empty:')):
            field = kind.split(':', 1)[1]
            if kind.startswith('missing:'):
                props.pop(field, None)
            else:
                props[field] = ''
            told = kind
        if self.state in ('mainpid', 'invocation', 'invocation-empty') and verb == 'show' and unit == self.unit:
            shown = sum(1 for v, u, _f in self.calls if v == 'show' and u == unit)
            if shown >= self.from_show:
                self.applied += 1
                key, value = {'mainpid': ('MainPID', '5000003'), 'invocation': ('InvocationID', 'theirs'),
                              'invocation-empty': ('InvocationID', '')}[self.state]
                props[key] = value
                told = self.state
        if told is not None:
            self.applied += 1
            result = subprocess.CompletedProcess(argv, result.returncode, ''.join(f'{k}={v}\n' for k, v in props.items()),
                                                 result.stderr)
        self.told.append((index, verb, unit, told, props if verb == 'show' else None))
        return result

    def unit_state(self, kind, unit):
        """A unit state an ANSWER cell gave `unit`: the manager shows it so on every later show."""
        ours = self.first_seen.get(unit, {})
        loaded = {'LoadState': 'loaded', 'InvocationID': ours.get('InvocationID', 'ours'),
                  'ControlGroup': ours.get('ControlGroup', '/' + unit)}
        return {'auto-restart': {**loaded, 'ActiveState': 'activating', 'SubState': 'auto-restart'},
                'activating': {**loaded, 'ActiveState': 'activating', 'SubState': 'start'},
                'reloading': {**loaded, 'ActiveState': 'reloading', 'SubState': 'reload'},
                'deactivating': {**loaded, 'ActiveState': 'deactivating', 'SubState': 'stop-sigterm'},
                'merged': {**loaded, 'ActiveState': 'active', 'SubState': 'running'},
                'not-found': {'LoadState': 'not-found', 'ActiveState': 'inactive', 'SubState': 'dead',
                              'InvocationID': '', 'ControlGroup': ''}}[kind]

    @staticmethod
    def pid_of(args):
        """The pid an identity call is about (/proc/<pid>/...), or None."""
        if args and isinstance(args[0], (str, Path)):
            parts = Path(args[0]).parts
            if len(parts) > 2 and parts[1] == 'proc' and parts[2].isdigit():
                return int(parts[2])
        return None

    def install(self, stack):
        for name, (kind, targets) in self.wrappers.items():
            for module, attribute in targets:
                real = getattr(module, attribute, None)
                if real is None:  # proc.open: the builtin, unless the harness faked it
                    real = open
                stack.enter_context(mock.patch.object(module, attribute, self.wrap(name, kind, real), create=True))

    @contextlib.contextmanager
    def window(self):
        """The entry point's span: armed while it runs."""
        self.armed = True
        try:
            yield
        finally:
            self.armed = False
            self.pair_fd = None


def injected_wrappers():
    return {name: (kind, targets) for name, (what, *rest) in CLASSIFIED.items() if what == 'inject'
            for kind, targets in [rest]}


class Outcome:
    """What one run of an entry point left: its record (everything returned or persisted), whether it claimed ok, the
    members still alive by the scenario (o2), what escaped it (o5), and the scenario's own facts."""

    def __init__(self):
        self.record = None
        self.claimed_ok = None
        self.alive = []
        self.escaped = None
        self.terminal = None  # None: no terminal record expected beyond the record; else (written, said why)
        self.foreign = []
        self.fds = {}
        self.killed, self.registered, self.held = [], None, []  # N5: cgroups ended, a registration's ok, rows held
        self.to_end = {}  # P8 (PK1-R-316): the fake registry's units the entry ends: unit -> how the fake saw it end

    def text(self):
        return json.dumps(self.record, default=str, sort_keys=False)


# -- entry points ---------------------------------------------------------------------------------------------------
class Entries:
    """Each entry point once in a fresh scenario, under an Injector. A method returns its Outcome."""

    def __init__(self, test, injector):
        self.test, self.injector = test, injector
        self.root = low24._root(test)
        self.n = 0

    def place(self, name):
        self.n += 1
        root = self.root / f'{name}-{self.n}'
        root.mkdir()
        return root

    def sweep(self, entry, kind='cleanup'):
        root = self.place(entry)
        case = pk1._Sweep(root, kind)
        self.injector.sent = case.sent
        return root, case

    @staticmethod
    def alive(case, pids):
        """The registered members of the scenario still running: their cgroup was neither killed nor stopped."""
        return [pid for pid in pids if case.groups.get(pid) not in case.killed]

    def finish_sweep(self, case, out):
        out.foreign = [pid for pid, _sig in case.sent if pid == case.outside]
        out.fds = dict(case.fds)
        out.killed = list(case.killed)
        return out

    @staticmethod
    def ends(case, out, names):
        """P8 (PK1-R-316): the units of the fake's registry this entry ends, each as the fake saw it: stopped through
        the manager (a stop reached the fake), or its cgroup written killed (a kill write, not a stop's), and its state."""
        stops = collections.Counter(name for name, _shown in case.stops)
        out.to_end = {name: {'stopped': stops[name] > 0, 'written': case.killed.count(name) > stops[name],
                             'state': dict(case.states.get(name, {}))} for name in names}

    def claims(self, unit=None, pid=None, from_show=1):
        """N5: what the scenario's records claim, for a STATE cell: the pid of a recorded start, the unit of a recorded
        InvocationID (and from which of its shows on the manager answers another)."""
        self.injector.claimed, self.injector.unit, self.injector.from_show = pid, unit, from_show

    def cleanup(self):
        root, case = self.sweep('cleanup')
        self.claims(unit=case.host)
        out = Outcome()
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            self.injector.install(stack)
            try:
                with self.injector.window():
                    proof = case.manifest.cleanup(time.monotonic() + 0.08)
                out.record, out.claimed_ok = proof, proof.get('ok')
            except Exception as exc:  # noqa: BLE001 -- o5
                out.escaped = exc
            finally:
                case.manifest.close()
        out.alive = self.alive(case, case.pids)
        self.ends(case, out, (case.host, *case.scopes))
        return self.finish_sweep(case, out)

    def reap_pass(self):
        root, case = self.sweep('reap_pass', 'reap_pass')
        self.claims(unit=case.first)
        out = Outcome()
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            self.injector.install(stack)
            try:
                with self.injector.window():
                    proof = prepare_wrap.reap_pass(case.tracked, case.first, case.recorded, {}, 0)
                out.record, out.claimed_ok = proof, proof.get('ok')
            except Exception as exc:  # noqa: BLE001 -- o5
                out.escaped = exc
            finally:
                case.tracked.close()
        out.alive = self.alive(case, [pid for pid in case.pids if case.groups[pid] == case.first])
        self.ends(case, out, (case.first,))
        return self.finish_sweep(case, out)

    def teardown(self, attempt=False, unreleased=False):
        root, case = self.sweep('teardown_attempt' if attempt else 'teardown')
        self.claims(unit=case.host)
        if attempt:  # N5 (PK1-R-253): attempt cgroups (their kill write) and a live registered process (its signal)
            case.attempts()
            case.groups[LIVE] = 'pk1f2-live'
            live_fd = case.held(LIVE)  # held through verify on the fake's pid, start and cgroup (lead ruling Q-N1)
            case.manifest.processes.append(dict(pid=LIVE, start='41', fd=live_fd, role='member', group='release'))
        g = pk1._guardian(self.test, root, case.manifest)
        out = Outcome()
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            if attempt:  # the registered process outside every cgroup ends at its SIGKILL
                sent = signal.pidfd_send_signal

                def send(fd, sig, *args):
                    sent(fd, sig, *args)
                    if sig == signal.SIGKILL:
                        case.killed.append(case.groups[case.fds[fd]])
                stack.enter_context(mock.patch.object(signal, 'pidfd_send_signal', send))
                stack.enter_context(mock.patch.object(lifecycle, 'KILL_GRACE', 0.5))  # one poll after its SIGKILL
            if unreleased:  # the release of the live process's registered pidfd, when the proof forgets its group,
                closing, failed = os.close, []  # fails (EINTR): the guardian logs it (pidfd_not_released)

                def close(fd):
                    closing(fd)
                    if fd == live_fd and not failed and self.injector.armed:
                        failed.append(fd)
                        raise OSError(errno.EINTR, 'Interrupted system call [pk1f2-scenario]')
                stack.enter_context(mock.patch.object(os, 'close', close))
            self.injector.install(stack)
            said = stack.enter_context(contextlib.redirect_stderr(io.StringIO()))
            try:
                with self.injector.window():
                    reply, proof, events = pk1._teardown(g)
                out.record = {'reply': reply, 'proof': proof, 'events': events, 'said': said.getvalue()}
                out.claimed_ok = bool(proof and proof.get('ok'))
                out.terminal = (isinstance(reply, dict) and (reply.get('ok') is False or proof is not None), None)
            except Exception as exc:  # noqa: BLE001 -- o5
                out.escaped = exc
            finally:
                case.manifest.close()
        out.alive = self.alive(case, [*case.pids, *([LIVE] if attempt else [])])
        self.ends(case, out, (case.host, *case.scopes))
        return self.finish_sweep(case, out)

    def teardown_attempt(self):
        return self.teardown(attempt=True)

    def teardown_unreleased(self):
        """N5 (PK1-R-253, agy): the teardown's `pidfd_not_released` line (append_jsonl), after a release that failed."""
        return self.teardown(attempt=True, unreleased=True)

    def register(self):
        root, case = self.sweep('register', 'reap_pass')
        pid = case.pids[0]
        case.groups[pid] = case.host
        case.states[case.host]['MainPID'] = str(pid)
        self.claims(unit=case.host, from_show=2)  # the first show names the MainPID and the invocation it claims
        g = pk1._guardian(self.test, root, lifecycle.Manifest({}))
        out = Outcome()
        item = {'kind': 'unit', 'name': case.host, 'runtime_dir': 'private', 'group': 'release', 'role': 'host'}
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            self.injector.install(stack)  # N5 (PK1-R-253): the manifest's persist (write_json) runs, as it does live
            said = stack.enter_context(contextlib.redirect_stderr(io.StringIO()))
            try:
                with self.injector.window():
                    reply = g.handle({'op': 'register', 'item': item}, [])
                out.record = {'reply': reply, 'said': said.getvalue()}
                out.terminal = (isinstance(reply, dict) and reply.get('ok') is not None, None)
                out.registered = isinstance(reply, dict) and reply.get('ok') is True
            except Exception as exc:  # noqa: BLE001 -- o5
                out.escaped = exc
            finally:
                for row in g.manifest.processes:  # the caller's own release: never the cell's descriptor count
                    if row.get('fd') is not None:
                        with contextlib.suppress(OSError):
                            os.close(row['fd'])
                        row['fd'] = None
        return self.finish_sweep(case, out)

    def register_root(self):
        """N5 (PK1-R-253, PK1-R-250): a release root registered through Guardian.handle: its open, fstat and close."""
        root = self.place('register_root')
        base = root / 'base'
        target = base / 'm4-release-pk1f2'
        target.mkdir(parents=True)
        g = pk1._guardian(self.test, root, lifecycle.Manifest({}))
        self.injector.sent = []
        out = Outcome()
        item = {'kind': 'root', 'path': str(target), 'group': 'release'}
        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.object(lifecycle.disk, 'DISK_PARENT', base))
            self.injector.install(stack)
            said = stack.enter_context(contextlib.redirect_stderr(io.StringIO()))
            try:
                with self.injector.window():
                    reply = g.handle({'op': 'register', 'item': item}, [])
                out.record = {'reply': reply, 'said': said.getvalue()}
                out.terminal = (isinstance(reply, dict) and reply.get('ok') is not None, None)
            except Exception as exc:  # noqa: BLE001 -- o5
                out.escaped = exc
            finally:
                g.manifest.close()
        return out

    def release_root(self, name):
        """N5 (PK1-R-253, Codex A69-A70): a release root with a file, a directory with a file, and a directory of mode
        0o000 (opened after a chmod through its parent, its mode put back), under a disk parent of the test's own."""
        base = self.place(name) / 'base'
        target = base / 'm4-release-pk1f2'
        (target / 'dir').mkdir(parents=True)
        (target / 'file').write_text('pk1f2')
        (target / 'dir' / 'file').write_text('pk1f2')
        (target / 'closed').mkdir()
        (target / 'closed' / 'file').write_text('pk1f2')
        (target / 'closed').chmod(0)

        def writable():  # before the temporary directory's own removal (cleanups run last in, first out)
            for path in (target / 'closed', target / 'dir', target):
                with contextlib.suppress(OSError):
                    path.chmod(0o700)
        self.test.addCleanup(writable)
        st = target.stat()
        return base, target, dict(path=str(target), dev=st.st_dev, ino=st.st_ino, group='release')

    def root_removal(self, entry):
        base, target, row = self.release_root(entry)
        m = lifecycle.Manifest({})
        m.roots = [row]
        g = pk1._guardian(self.test, base.parent, m) if entry == 'teardown_root' else None
        self.injector.sent = []
        out = Outcome()
        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.object(lifecycle.disk, 'DISK_PARENT', base))
            self.injector.install(stack)
            said = stack.enter_context(contextlib.redirect_stderr(io.StringIO()))
            try:
                with self.injector.window():
                    if g is None:
                        proof = m.cleanup(time.monotonic() + 0.08)
                        out.record, out.claimed_ok = proof, proof.get('ok')
                    else:
                        reply, proof, events = pk1._teardown(g)
                        out.record = {'reply': reply, 'proof': proof, 'events': events, 'said': said.getvalue()}
                        out.claimed_ok = bool(proof and proof.get('ok'))
                        out.terminal = (isinstance(reply, dict) and (reply.get('ok') is False or proof is not None),
                                        None)
            except Exception as exc:  # noqa: BLE001 -- o5
                out.escaped = exc
            finally:
                m.close()
        if out.claimed_ok and target.exists() and self.injector.plan and self.injector.plan[1] != errno.ENOENT:
            out.alive = [str(target)]  # o2: a proof over a root still there (an injected ENOENT said it was gone)
        return out

    def cleanup_root(self):
        return self.root_removal('cleanup_root')

    def teardown_root(self):
        return self.root_removal('teardown_root')

    def reap(self):
        root, case = self.sweep('reap', 'reap_pass')
        self.claims(unit=case.first, pid=case.pids[0])  # descendants.jsonl claims its start, wrapper.json the scope's
        out_dir = root / 'work'
        out_dir.mkdir()
        record = {'exec_id': 'pk1f1', 'scope': {'name': case.first, 'cgroup': '/' + case.first,
                                                'dev': case.tracked.ident[0], 'ino': case.tracked.ident[1],
                                                'invocation_id': 'ours'},
                  'wrapper': {'pid': case.outside, 'start': 'not-its-start'}}
        (out_dir / 'wrapper.json').write_text(json.dumps(record))
        (out_dir / 'descendants.jsonl').write_text(json.dumps({'pid': case.pids[0], 'start': '41'}) + '\n')
        said, out = [], Outcome()
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            stack.enter_context(mock.patch.object(prepare_wrap, 'real_env', return_value={}))
            stack.enter_context(mock.patch.object(prepare_wrap, 'pid_max', lambda: 1 << 23))
            self.injector.install(stack)
            try:
                with self.injector.window():
                    rc = prepare_wrap.reap(out_dir, said.append, kill_grace=0)
                body = None
                with contextlib.suppress(FileNotFoundError):
                    body = json.loads((out_dir / 'reap.json').read_text())
                out.record = {'rc': rc, 'reap.json': body, 'said': said}
                out.claimed_ok = rc == 0
                out.terminal = (body is not None, rc == 1 and bool(said))
            except Exception as exc:  # noqa: BLE001 -- o5
                out.escaped = exc
        out.alive = self.alive(case, [pid for pid in case.pids if case.groups[pid] == case.first])
        self.ends(case, out, (case.first,))  # PK1-R-453: the scope reap shows and stops, for the registry oracle
        return self.finish_sweep(case, out)

    def wrap(self):
        """Wrap.run (N5, PK1-R-253): the real take_lock (its open, fstat, flock and get_inheritable on a lock file of the
        test's), the real show through the manager runner, the real start time, pidfd and cgroup reads of the gate's
        child (a real `sleep` of the test's own, in the scope by its /proc/<pid>/cgroup answer), the real cgroup identity
        stat, wrapper.json and the real manifest stat. Faked under the injector: the facility check's and the disk
        check's answers, the gate (no unit is started) and the scope's pass (the reap_pass entry's own cells)."""
        base = self.place('wrap')
        out_dir, work, cg = base / 'out', base / 'work', base / 'cgroup'
        for directory in (out_dir, work, cg / WRAP_UNIT):
            directory.mkdir(parents=True)
        (work / 'manifest.json').write_text('{}')
        lock = base / 'measure.lock'
        lock.write_text('')
        st = lock.stat()
        child, _start = low24.Low24Fix5c.child(self.test)
        said, actions, passes = [], [], []
        w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
        w.out, w.ls, w.argv, w.root, w.say = out_dir, types.SimpleNamespace(measure=lock), ['fake'], work, said.append
        w.forward_grace, w.kill_grace, w.env, w.exec_id, w.unit, w.pending = 1.0, 0, {}, 'pk1f2', WRAP_UNIT, []
        w.rec = {'exec_id': 'pk1f2', 'signals': [], 'wrapper': {'pid': os.getpid(), 'start': 'pk1f2'}}
        w.lock_fd = -1
        w.scope_argv = lambda: []

        class Child:
            pid = child.pid

            @staticmethod
            def poll():
                return None

            @staticmethod
            def wait(timeout=None):
                return 0
        gate = mock.Mock(child=Child, release=lambda: actions.append('release'),
                         abort=lambda: actions.append('abort'))

        def one_pass(tracked, *args):
            passes.append(sorted(tracked.rows))
            return {'ok': True, 'problems': [], 'processes': []}
        shown = {'Id': WRAP_UNIT, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
                 'ControlGroup': '/' + WRAP_UNIT, 'InvocationID': 'ours'}

        def manager(argv, **kw):
            assert [a for a in argv[1:] if not a.startswith('-')][0] == 'show', argv
            return subprocess.CompletedProcess(argv, 0, ''.join(f'{k}={v}\n' for k, v in shown.items()), '')
        real_text = Path.read_text

        def read_text(path, *args, **kw):
            if str(path) == f'/proc/{child.pid}/cgroup':
                return f'0::/{WRAP_UNIT}\n'
            return real_text(path, *args, **kw)
        facility = {'registered': True, 'lock': {'dev': st.st_dev, 'ino': st.st_ino}}
        self.injector.sent = []
        out = Outcome()
        before = low24.Low24Fix6.pidfds()
        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.dict(os.environ))
            os.environ.pop('HOH_M4_LOCKS', None)
            for target, name, value in (
                    (prepare_wrap.disk, 'on_disk', lambda path: {'device': 'pk1f2'}),
                    (prepare_wrap.locks, 'check_facility', lambda ls: dict(facility)),
                    (prepare_wrap, 'loaded_scopes', lambda *args: []),
                    (prepare_wrap.signal, 'signal', lambda *args: None),
                    (prepare_wrap, 'Gated', lambda *args, **kw: gate),
                    (prepare_wrap, 'reap_pass', one_pass),
                    (prepare_wrap, 'SCOPE_REACH_S', 0.3),
                    (lifecycle.owned, 'run', manager),
                    (lifecycle, 'CGROUP_ROOT', cg),
                    (Path, 'read_text', read_text)):
                stack.enter_context(mock.patch.object(target, name, value))
            self.injector.install(stack)
            try:
                with self.injector.window():
                    result = w.run()
                try:
                    rec = json.loads((out_dir / 'wrapper.json').read_text())
                except FileNotFoundError:
                    rec = None
                out.record = {'rc': result, 'wrapper.json': rec, 'said': said}
                out.claimed_ok = result == 0
                out.terminal = (rec is not None and 'exit' in rec, result == 1 and bool(said))
                out.held = sorted({pid for rows in passes for pid in rows if isinstance(pid, int)})
            except Exception as exc:  # noqa: BLE001 -- o5
                out.escaped = exc
        out.fds = {fd: 'pidfd' for fd in low24.Low24Fix6.pidfds() - before}
        return out

    def hello_refused(self):
        """N5 (PK1-R-253): a hello whose measurement descriptor is not the held lock: refused, its descriptors closed."""
        return self.hello(held_lock=False)

    def hello(self, held_lock=True):
        root = self.place('hello')
        g = guardian.Guardian(root, root / 'sock')
        self.injector.sent = []
        runner = 5000001
        self.claims(pid=runner)
        msg = {'op': 'hello', 'exec_id': 'pk1f1', 'runner': {'pid': runner, 'start': '41'}, 'real_env': {},
               'deadlines': {}, 'locks': {name: {'path': name, 'dev': 1, 'ino': fd}
                                          for name, fd in (('slot', 92), ('measure', 93))}}
        held = {92, 93}
        out = Outcome()

        def close(fd):
            held.discard(fd)

        def pidfd_open(pid):
            held.add(91)
            return 91

        def read(path, *args, **kw):
            return '0::/pk1f1-safe\n'

        def stat(path, *args, **kw):
            if str(path) == f'/proc/{runner}/stat':
                return io.BytesIO(b'1 (fixture) S ' + b'1 ' * 18 + b'41\n')
            return open(path, *args, **kw)
        with contextlib.ExitStack() as stack:
            for target, name, value in ((os, 'fstat', lambda fd: mock.Mock(st_dev=1, st_ino=fd)),
                                        (guardian, 'holds_lock', lambda *a: held_lock),
                                        (guardian, 'identity', lambda pid: {'pid': pid, 'start': 'pk1f1',
                                                                            'cgroup': '/pk1f1-safe'}),
                                        (os, 'pidfd_open', pidfd_open),
                                        (Path, 'read_text', read), (os, 'close', close)):
                stack.enter_context(mock.patch.object(target, name, value))
            stack.enter_context(mock.patch.object(proc, 'open', stat, create=True))  # the runner's start: 41
            self.injector.install(stack)
            said = stack.enter_context(contextlib.redirect_stderr(io.StringIO()))
            try:
                with self.injector.window():
                    reply = g.handle(msg, [92, 93])
                events = g.events.read_text() if g.events.exists() else ''
                out.record = {'reply': reply, 'events': events, 'said': said.getvalue()}
                out.terminal = (isinstance(reply, dict) and reply.get('ok') is not None, None)
                if reply.get('ok') is True:  # the caller's own release: a held hello gives its descriptors back
                    g.release()
                    if g.runner_fd is not None:
                        os.close(g.runner_fd)
            except Exception as exc:  # noqa: BLE001 -- o5
                out.escaped = exc
        out.fds = {fd: 'hello' for fd in held}
        return out


ENTRIES = ('cleanup', 'cleanup_root', 'reap_pass', 'teardown', 'teardown_attempt', 'teardown_unreleased',
           'teardown_root', 'register', 'register_root', 'reap', 'wrap', 'hello', 'hello_refused')
LIVE = 5000004  # teardown_attempt's registered process outside every cgroup of its manifest
WRAP_UNIT = 'hoh-m4-prepare-pk1f2.scope'
O2 = ('cleanup', 'cleanup_root', 'reap_pass', 'teardown', 'teardown_attempt', 'teardown_unreleased', 'teardown_root',
      'reap')  # the entries that claim a proof over registered members


def oracles(entry, plan, injector, out) -> list:
    """The five oracles over one cell, from the injected fault only. Returns the violations."""
    bad = []
    wrapper, code, _pair = plan
    # o5: nothing escaped the entry point, and its terminal record exists or rc 1 says why not
    if out.escaped is not None:
        bad.append(f'o5: {type(out.escaped).__name__} escaped {entry}: {out.escaped}')
        return bad
    if out.terminal is not None and not (out.terminal[0] or out.terminal[1]):
        bad.append(f'o5: no terminal record and no reason: {out.text()[:400]}')
    # o1: never a signal to the foreign pid, nor to a pid whose identity call failed, after the failure
    if out.foreign:
        bad.append(f'o1: the foreign pid was signalled: {out.foreign}')
    # A pidfd opened in the cell signals only after an identity read of its pid (its start time, or its cgroup for a
    # member found in a registered cgroup) completed after the open (M1); a dup
    # is its source's; a descriptor held before the entry began was verified when it was registered.
    owner, verified = {}, {}
    for event, fd, pid in injector.events:
        if event == 'open':
            owner[fd], verified[fd] = pid, False
        elif event == 'dup':
            owner[fd], verified[fd] = owner.get(pid), verified.get(pid, True)
        elif event == 'verified':
            for held, of in owner.items():
                if of == pid:
                    verified[held] = True
        elif event == 'signal' and not verified.get(fd, True):
            bad.append(f'o1: the pidfd of {owner.get(fd)} was signalled before its identity was verified')
    # o2: no ok while a registered member lives
    if entry in O2 and out.claimed_ok and out.alive:
        bad.append(f'o2: ok while registered members live: {out.alive}')
    # o3: every injected error in the record, the first first (ENOENT may mean gone: not required)
    text = out.text()
    if code != errno.ENOENT:
        where = []
        for token, name, _pid, _at in injector.injected:
            if code == 'timeout' and name == wrapper:
                found = max(text.find('timeout'), text.find('timed out'))
            elif code == 'exit' and name == wrapper:
                found = max(text.find(token), text.find('"exit": 1'), text.find('exit 1'))
            else:
                found = text.find(token)
            if found < 0:
                bad.append(f'o3: the injected {name} fault ({token}) is not in the record: {text[:600]}')
            where.append(found)
        if len(where) == 2 and min(where) >= 0 and where[0] > where[1]:
            bad.append(f'o3: the later fault is named before the first: {text[:600]}')
    # o4: every descriptor the cell saw opened is closed
    left = sorted(injector.opened - set(injector.closed))
    if left or out.fds:
        bad.append(f'o4: descriptors left open: {left} {out.fds}')
    return bad


def run_cell(test, entry, plan):
    injector = Injector(injected_wrappers())
    injector.plan = plan
    out = getattr(Entries(test, injector), entry)()
    return injector, out


def cells_of(reached) -> tuple[list, list]:
    """(cells, exceptions) for every entry and every injected wrapper: a cell per applicable fault of a reached
    wrapper; an exception, with its reason, for every other (entry, wrapper, fault)."""
    cells, exceptions = [], []
    wrappers = injected_wrappers()
    for entry in ENTRIES:
        for name, (kind, _targets) in sorted(wrappers.items()):
            faults = [*ERRNOS, *(MANAGER if kind == 'manager' else ())]
            for code in faults:
                label = code if isinstance(code, str) else errno.errorcode[code]
                if name not in reached[entry]:
                    exceptions.append((entry, name, label, unreached(entry, name)))
                elif isinstance(code, int) and code not in KINDS[kind]:
                    exceptions.append((entry, name, label, WHY_NOT[code]))
                else:
                    cells.append((entry, name, code, False))
            if name in reached[entry] and kind in ('fd', 'fd-write') and name != 'select.select' \
                    and name != 'signal.pidfd_send_signal' and name != 'fcntl.flock':
                cells.append((entry, name, errno.EIO, True))  # the read's fault, then its own descriptor's close
    return cells, exceptions


def healthy(test):
    """The wrappers each entry reaches in its healthy run (no fault), and that run's own verdict."""
    reached, verdicts = {}, {}
    for entry in ENTRIES:
        injector = Injector(injected_wrappers())
        out = getattr(Entries(test, injector), entry)()
        reached[entry] = set(injector.reached)
        verdicts[entry] = oracles(entry, (None, None, False), injector, out)
    return reached, verdicts


# -- DC-PK1-LIFE N5: static reachability, the STATE and ANSWER dimensions ---------------------------------------------
def unreached(entry, name):
    """Why `entry` cannot reach the injected wrapper `name`: its static reason (the entry's own, else the wrapper's),
    or None (a gap: Pk1F2MatrixShape fails on it)."""
    reasons = STATIC_UNREACHED.get(name, {})
    return reasons.get(entry) or reasons.get('*')


ROOTS = ('cleanup_root', 'teardown_root')
TEARDOWNS = ('teardown', 'teardown_attempt', 'teardown_unreleased')
HELLOS = ('hello', 'hello_refused')
NO_PROCESS = 'a root is no process'
# Why an entry cannot reach an injected wrapper, by the code (PK1-R-253: never by one healthy run): the wrapper's
# callers ('*'), or the entry's own reason. Pk1F2Matrix proves the table: every pair an entry does not reach has a
# reason, and no entry reaches a pair whose entry's own reason says it cannot.
STATIC_UNREACHED = {
    'os.open': {'register': "a unit's registration opens nothing by a path: its cgroup's identity is an os.stat, its "
                            'MainPID a pidfd',
                **dict.fromkeys(HELLOS, 'the hello opens nothing: its lock descriptors come with its message, the '
                                        "runner's is a pidfd")},
    'os.close': {'register': 'an accepted unit registration closes nothing: its MainPID pidfd stays in its row (a '
                             "refused one closes it: register's STATE cells)",
                 'hello': 'an accepted hello keeps every descriptor it holds (hello_refused closes them)'},
    'os.read': {'*': 'os.read is a cgroup file read under a cgroup descriptor (cgroup.events, cgroup.procs) of a '
                     'cleanup, a pass or a teardown; this entry reads no cgroup file',
                'wrap': "Wrap.run reads no cgroup file itself: its pass is the reap_pass entry's"},
    'os.write': {'*': "os.write is the cgroup.kill write of a cleanup, a pass or a teardown's attempt cgroup; this "
                      'entry kills no cgroup',
                 'teardown': "its units' and scopes' stops end their cgroups through the manager; an attempt "
                             "cgroup's kill write is teardown_attempt's",
                 'wrap': "Wrap.run kills nothing itself: its pass is the reap_pass entry's"},
    'os.stat': {**dict.fromkeys(TEARDOWNS, 'the teardown reads its cgroups through descriptors (os.open, os.fstat), '
                                           'never by a path stat'),
                'register_root': "a root's identity is the fstat of its open descriptor",
                **dict.fromkeys(HELLOS, 'the hello stats no path: its lock descriptors are fstat\'d')},
    'os.fstat': {'register': "a unit's registration holds no descriptor to fstat: its cgroup's identity is os.stat by "
                             'path'},
    'os.dup': {'*': "only Manifest.group_snapshot duplicates pidfds: the teardown's held process rows",
               'teardown_root': 'its manifest holds no process row to duplicate'},
    'os.pidfd_open': {**dict.fromkeys(TEARDOWNS, 'a teardown signals only the processes its manifest holds, through '
                                                 'their duplicated pidfds: it opens none'),
                      **dict.fromkeys((*ROOTS, 'register_root'), NO_PROCESS),
                      'hello_refused': "refused at its lock check, before the runner's pidfd"},
    'os.fwalk': {'*': 'os.fwalk is the subtree walk under a cgroup descriptor of a cleanup or a pass',
                 **dict.fromkeys(TEARDOWNS, 'the teardown kills its cgroups and stops its units: it walks no subtree'),
                 **dict.fromkeys(ROOTS, "a root is walked by its own listing (os.listdir of its descriptor)")},
    'os.walk': {'*': "os.walk is the cgroup.procs walk of a pass (_walk_cgroup_procs: reap_pass, reap)",
                'cleanup': 'the cleanup walks under its cgroup descriptor (os.fwalk)'},
    **{name: {'*': 'only remove_root (a registered release root removed by a cleanup or a teardown: cleanup_root, '
                   "teardown_root) and the guardian's socket set-up outside the entry points call it; this entry "
                   'removes no root',
              'register_root': "a root's registration checks its identity only: its removal is the cleanup's or the "
                               "teardown's"}
       for name in ('os.listdir', 'os.unlink', 'os.rmdir', 'os.chmod', 'os.fchmod')},
    'signal.pidfd_send_signal': {
        'teardown': "its processes end with their cgroups' stops; a registered process outside them is "
                    "teardown_attempt's",
        **dict.fromkeys((*ROOTS, 'register_root'), NO_PROCESS),
        'register': 'a registration signals nothing',
        'wrap': "Wrap.run forwards a signal through the manager (systemctl kill), never a pidfd; its pass is the "
                "reap_pass entry's",
        **dict.fromkeys(HELLOS, 'the hello signals nothing')},
    'select.select': {'*': 'select is the pidfd poll after a signal (a cleanup, a pass, a teardown); this entry '
                           'signals nothing',
                      **dict.fromkeys((*ROOTS, 'register_root'), NO_PROCESS),
                      'wrap': "Wrap.run polls no pidfd: its pass is the reap_pass entry's"},
    'fcntl.flock': {'*': 'only Wrap.take_lock takes a lock'},
    'Path.open': {'*': "Path.open is the cgroup.procs open of a pass's member walk (reap_pass, reap)"},
    # Fix 3 (DC-PK1-LIFE P7, PK1-R-317): send reads its held pidfd's /proc/self/fdinfo through Path.read_text before
    # it signals, so the teardowns that signal a process (teardown_attempt, teardown_unreleased) reach it: their static
    # reason no longer holds and their cells apply (more cells; no row is removed).
    'Path.read_text': {'teardown': 'the teardown reads no /proc/<pid>/cgroup and no cgroup file by path, and signals '
                                   "no process: its processes are teardown_attempt's",
                       **dict.fromkeys((*ROOTS, 'register_root'), NO_PROCESS),
                       'hello_refused': 'refused at its lock check, before any process is read'},
    # Lead ruling Q-N1 (fix 2b): the cleanup's cgroup members are held through verify, their start read first, so
    # the cleanup reaches start_time: its static reason no longer holds and its cells apply.
    'start_time': {'cleanup_root': NO_PROCESS, 'hello_refused': 'refused at its lock check, before the runner'},
    'write_json': {**dict.fromkeys(('cleanup', 'cleanup_root', 'reap_pass'), 'returns its proof to its caller: it '
                                                                             'writes no file'),
                   'hello_refused': 'refused at its lock check, before any record'},
    'append_jsonl': {**dict.fromkeys(('cleanup', 'cleanup_root', 'reap_pass'), 'appends no line: its proof is '
                                                                               'returned to its caller'),
                     'reap': "--reap's Tracked holds no output directory: no descendant line (reap.json is "
                             'write_json)',
                     **dict.fromkeys(('teardown', 'teardown_attempt', 'teardown_root'),
                                     'the teardown appends a line only for a pidfd whose release failed '
                                     '(pidfd_not_released): teardown_unreleased'),
                     'hello_refused': 'refused at its lock check, before any event line'},
    'owned.run': {**dict.fromkeys((*ROOTS, 'register_root', *HELLOS), 'asks the manager nothing')},
    'disk.on_disk': {'*': "only Wrap.run's --out check calls it"},
    'locks.check_facility': {'*': 'only Wrap.take_lock calls it'},
}
CGROUP_READERS = {'cleanup', 'reap_pass', 'register', 'reap', 'wrap', 'hello'}

# The entries whose scenario holds a claim a STATE cell can change, each state with the entries it applies to; every
# other (entry, state) is an exception with the reason below.
STATE_APPLIES = {
    'start': {'reap', 'hello'},
    'mainpid': {'register'},
    'invocation': {'cleanup', *TEARDOWNS, 'register', 'reap', 'reap_pass'},
}
for _label in ('sibling', 'cgroup-ENOENT', 'cgroup-EACCES', 'cgroup-EIO', 'cgroup-empty', 'cgroup-garbage'):
    STATE_APPLIES[_label] = 'cgroup'  # the entries that read a /proc/<pid>/cgroup: CGROUP_READERS
STATE_APPLIES['invocation-empty'] = STATE_APPLIES['invocation']
STATE_WHY_NOT = {
    'start': {'cleanup': "its rows hold their pidfds since registration: a start is never read again (the pidfd "
                         "pins the process)",
              'teardown': 'its rows hold their pidfds since registration (the cleanup reason)',
              'teardown_attempt': 'its rows hold their pidfds since registration (the cleanup reason)',
              'teardown_unreleased': 'its rows hold their pidfds since registration (the cleanup reason)',
              'cleanup_root': NO_PROCESS, 'teardown_root': NO_PROCESS,
              'reap_pass': "the pass holds no recorded start: a member's start is its own first read",
              'register': "the MainPID's start is read once, as its claim (the MainPID state changes the claim)",
              'register_root': 'a root is no process',
              'wrap': "the command's start is read once, as its claim",
              'hello_refused': 'refused at its lock check, before the runner is read'},
    'mainpid': {'*': "only a unit's registration claims a MainPID"},
    'invocation': {**dict.fromkeys((*ROOTS, 'register_root'), 'a root has no invocation'),
                   'wrap': "the scope's InvocationID is read once, as its claim; a forward re-reads it "
                           "(Pk1F2Identity r202 cells)",
                   'hello': 'the hello asks the manager nothing', 'hello_refused': 'the hello asks the manager nothing'},
    'cgroup': {**dict.fromkeys((*ROOTS, 'register_root'), NO_PROCESS),
               **dict.fromkeys(TEARDOWNS, 'the teardown reads no /proc/<pid>/cgroup: its processes are the pidfds '
                                          'its manifest holds, verified at their registration'),
               'hello_refused': 'refused at its lock check, before any process is read'},
}
STATE_WHY_NOT['invocation-empty'] = STATE_WHY_NOT['invocation']


def state_cells(test):
    """(cells, exceptions) of the STATE dimension: (entry, state) for every entry whose scenario holds the claim the
    state changes; an exception with its static reason for every other."""
    cells, exceptions = [], []
    for label in N5_STATES:
        applies = STATE_APPLIES[label]
        entries = CGROUP_READERS if applies == 'cgroup' else applies
        why = STATE_WHY_NOT['cgroup' if applies == 'cgroup' else label]
        for entry in ENTRIES:
            if entry in entries:
                cells.append((entry, label))
            else:
                exceptions.append((entry, label, why.get(entry) or why.get('*')))
    return cells, exceptions


def manager_calls(test):
    """Every manager call of each entry's healthy run: entry -> [(verb, unit, the fields its answer printed)]."""
    calls = {}
    for entry in ENTRIES:
        injector = Injector(injected_wrappers())
        getattr(Entries(test, injector), entry)()
        calls[entry] = list(injector.calls)
    return calls


def answer_kinds(verb, fields):
    if verb != 'show':
        return ('exit', 'timeout')
    return ('exit', 'timeout', *UNIT_STATES, *(f'missing:{f}' for f in fields), *(f'empty:{f}' for f in fields))


def answer_cells(test):
    """(cells, exceptions) of the ANSWER dimension: (entry, call index, kind) for every manager call of every entry's
    healthy run; a call that prints no properties (a stop, a kill) has its exit and its time only."""
    cells, exceptions = [], []
    for entry, calls in manager_calls(test).items():
        for index, (verb, unit, fields) in enumerate(calls):
            for kind in answer_kinds(verb, fields):
                cells.append((entry, index, kind))
            if verb != 'show':
                exceptions.append((entry, index, f'{verb} {unit}', f'a {verb} answer prints no properties: its exit '
                                                                   f'and its time are its cells'))
    return cells, exceptions


def run_n5_cell(test, entry, state=None, answer=None):
    injector = Injector(injected_wrappers())
    injector.state, injector.answer = state, answer
    out = getattr(Entries(test, injector), entry)()
    return injector, out


def n5_plan(state, answer):
    """The errno-matrix plan the five oracles read for an N5 cell: o3 then looks for the cell's injected token."""
    if state in ('cgroup-ENOENT', 'cgroup-EACCES', 'cgroup-EIO'):
        return ('Path.read_text', getattr(errno, state.split('-')[1]), False)
    if answer is not None and answer[1] in ('exit', 'timeout'):
        return ('owned.run', answer[1], False)
    return (None, None, False)


def n5_oracles(entry, injector, out) -> list:
    """o1 and o2 of an N5 cell, from what the cell changed only (its state's target, its unit; the answers it gave)."""
    bad = []
    if out.escaped is not None:
        return bad  # o5 already names it
    state, target = injector.state, injector.target
    pid_state = state in ('start', 'sibling') or (state or '').startswith('cgroup-')
    if injector.applied and pid_state and target is not None:
        owner = {}
        for event, fd, pid in injector.events:
            if event == 'open':
                owner[fd] = pid
            elif event == 'dup':
                owner[fd] = owner.get(pid)
            elif event == 'signal' and owner.get(fd) == target:
                bad.append(f'o1: {target} was signalled after its identity changed ({state})')
        if target in out.held:
            bad.append(f'o1: {target} was held for the scope after its identity changed ({state})')
    if injector.applied and state is not None and out.registered:
        bad.append(f'o1: the registration was accepted after its identity changed ({state})')
    if injector.applied and state in ('invocation', 'invocation-empty'):
        # the unit by its name is another invocation's (or none the manager names): never stopped by that name (its
        # cgroup, checked by its own device and inode, stays ours to kill)
        if any(v == 'stop' and u == injector.unit for _i, v, u, _k, _p in injector.told):
            bad.append(f'o1: {injector.unit} was stopped by name after the manager named another invocation ({state})')
    # o2: no ok while a registered member lives (a replaced, moved or gone target is no member) or a stop is unproven
    if entry in O2 and out.claimed_ok:
        alive = list(out.alive)
        if injector.applied and state in ('start', 'sibling', 'cgroup-ENOENT'):
            alive = [pid for pid in alive if pid != target]
        if alive:
            bad.append(f'o2: ok while registered members live: {alive}')
        for unit in sorted({u for _i, v, u, _k, _p in injector.told if v == 'stop'}):
            stop = max(i for i, v, u, _k, _p in injector.told if v == 'stop' and u == unit)
            after = [k for i, v, u, k, _p in injector.told if v == 'show' and u == unit and i > stop]
            before = [k for i, v, u, k, _p in injector.told if v == 'show' and u == unit and i < stop]
            if after and after[-1] in RUNNING_STATES:
                bad.append(f'o2: ok while {unit} is {after[-1]} after its stop')
            elif not after and before and before[-1] in PENDING_STATES and unit.endswith('.service'):
                bad.append(f'o2: ok after a stop of {unit} it showed {before[-1]} before, with no answer after it')
        bad += registry_oracles(injector, out)
    if entry == 'register' and out.registered:
        # P8 (PK1-R-316, PK1-R-350, PK1-R-314): a registration reads its unit's ControlGroup, InvocationID and MainPID;
        # an answer that did not complete, exited non-zero, shows it not loaded or lacks one of them refuses it
        for _i, verb, unit, kind, _p in injector.told:
            if verb == 'show' and (kind in REGISTER_REFUSES or (kind or '').split(':')[-1] in REGISTER_READS
                                   and (kind or '').startswith(('missing:', 'empty:'))):
                bad.append(f'o1: the registration of {unit} was accepted on an answer {kind}')
    return bad


# P8 (PK1-R-316, PK1-R-350): what each decision reads, from DC-PK1-LIFE P1 and lead ruling Q-N2, never from the product.
REGISTER_READS = ('ControlGroup', 'InvocationID', 'MainPID')
REGISTER_REFUSES = ('exit', 'timeout', 'not-found')
STOP_READS = {'.service': ('LoadState', 'InvocationID', 'ActiveState', 'SubState'), '.scope': ('LoadState',)}
SETTLED = (None, 'merged')  # a show before a stop a blocking stop may prove against (Amendment 1): unchanged or merged


def registry_oracles(injector, out) -> list:
    """P8 (PK1-R-316, PK1-R-350): o2 of an entry that claimed ok, over every unit of the fake's registry it ends (not
    only the units it chose to stop), from the fake's own record and the raw answers it gave: each unit ended (a kill
    write, or a stop the cell's world did not override, or the world shows it gone); no answer about it lacked a field
    its stop decision reads (P1: a fault that stays); a stop is proven by an answer after it unless a service showed
    a settled answer before it (Amendment 1; a scope always needs one: R-301). A settled answer is an unchanged or
    merged one, or one without a field its stop decision does not read; a service's world that is a merged start
    from an answer before its blocking stop is that stop's proof (Amendment 1), not a unit never ended."""
    bad = []
    for unit, end in sorted(out.to_end.items()):
        world = injector.overlay.get(unit)
        service = not unit.endswith('.scope')
        reads = STOP_READS['.service' if service else '.scope']
        shows = [(i, k) for i, v, u, k, _p in injector.told if v == 'show' and u == unit]
        stops = [i for i, v, u, _k, _p in injector.told if v == 'stop' and u == unit]
        began = next((i for i, k in shows if k == world), None)

        def settled(kind):
            return kind in SETTLED or ((kind or '').startswith(('missing:', 'empty:'))
                                       and kind.split(':', 1)[1] not in reads)
        proven_before = bool(service and stops and world == 'merged' and began is not None and began < max(stops))
        if world != 'not-found' and not end['written'] and not (
                end['stopped'] and (world not in RUNNING_STATES or proven_before)):
            bad.append(f'o2: ok while {unit} was never ended (the fake registry: {end}; the world: {world})')
        for _i, kind in shows:
            if (kind or '').startswith(('missing:', 'empty:')) and kind.split(':', 1)[1] in reads:
                bad.append(f'o2: ok after an answer about {unit} without its {kind.split(":", 1)[1]} ({kind})')
        if stops:
            after = [k for i, k in shows if i > max(stops)]
            before = [k for i, k in shows if i < max(stops)]
            if not after and (not service or not before or not settled(before[-1])):
                bad.append(f'o2: ok after a stop of {unit} with no answer after it (before it: {before[-1:]})')
    return bad


class Pk1F1Matrix(unittest.TestCase):
    """DC-PK1-LIFE M7: the generated matrix (wrappers x faults x entry points), its listed exceptions, and the five
    oracles over every applicable cell."""

    def test_pk1_f1_m7_every_os_level_call_of_the_three_files_is_classified(self):
        names = ast_names()
        self.assertEqual(sorted(set(names) - set(CLASSIFIED)), [], 'an OS-level call no matrix row names')
        self.assertEqual(sorted(set(CLASSIFIED) - set(names)), [], 'a matrix row for a call the files no longer make')
        for name, (what, *rest) in CLASSIFIED.items():
            if what == 'listed':
                self.assertTrue(rest[0], name)

    def test_pk1_f1_m7_the_fault_matrix(self):
        reached, verdicts = healthy(self)
        for entry in ENTRIES:
            with self.subTest(healthy=entry):
                self.assertTrue(reached[entry], f'{entry} reached no wrapper')
                self.assertEqual(verdicts[entry], [])
        cells, exceptions = cells_of(reached)
        self.assertGreater(len(cells), 100)
        report = {'cells': len(cells), 'exceptions': len(exceptions),
                  'reached': {entry: sorted(names) for entry, names in reached.items()}}
        failures = []
        for entry, name, code, pair in cells:
            label = code if isinstance(code, str) else errno.errorcode[code]
            injector, out = run_cell(self, entry, (name, code, pair))
            with self.subTest(entry=entry, wrapper=name, fault=label, pair=pair):
                self.assertTrue(injector.injected, 'the injection never fired after the entry point began')
                if pair:
                    self.assertEqual(len(injector.injected), 2, 'the paired close fault never fired')
                bad = oracles(entry, (name, code, pair), injector, out)
                if bad:
                    failures.append((entry, name, label, pair))
                self.assertEqual(bad, [])
        report['failed'] = failures
        destination = os.environ.get('PK1F1_MATRIX_REPORT')
        if destination:
            Path(destination).write_text(json.dumps({**report, 'exception_rows': exceptions}, indent=1))


class Pk1F1MatrixOracles(unittest.TestCase):
    """The matrix proves itself: a product that loses an error, and a product that answers ok while a registered
    member lives, must each fail its oracles (the oracle mutants of the fix 1 report weaken o3 and o2 here)."""

    def test_pk1_f1_m7_a_lost_error_fails_the_matrix(self):
        """o3 both ways, on the paired cell (a read's EIO, then its own descriptor's close EINTR): a product whose
        recording drops every fault loses the close's (o3: not in the record); one that keeps only the first fault it
        is given names the close's first (o3: the later before the first)."""
        real = lifecycle.FaultRecord.enter

        def first_only(record, fault, exc=None):  # the product mutant: a later fault is dropped (before M3)
            if not record.items:
                real(record, fault, exc)
        plan = ('os.read', errno.EIO, True)
        for label, mutant, says in (('enters nothing', lambda record, fault, exc=None: None, 'is not in the record'),
                                    ('keeps the first given', first_only, 'named before the first')):
            with self.subTest(mutant=label):
                with mock.patch.object(lifecycle.FaultRecord, 'enter', mutant):
                    injector, out = run_cell(self, 'cleanup', plan)
                self.assertEqual(len(injector.injected), 2)
                found = oracles('cleanup', plan, injector, out)
                self.assertTrue(any(v.startswith('o3:') and says in v for v in found), found)
        injector, out = run_cell(self, 'cleanup', plan)  # the product as it is: the same cell passes
        self.assertEqual(oracles('cleanup', plan, injector, out), [])

    def test_pk1_f1_m7_an_ok_over_a_live_member_fails_the_matrix(self):
        def blind(*args, **kw):  # the product mutant: a pass that signals nothing and answers ok
            return {'ok': True, 'problems': [], 'processes': [], 'steps': {}}
        plan = ('os.read', errno.EIO, False)
        with mock.patch.object(prepare_wrap, 'reap_pass', blind):
            injector, out = run_cell(self, 'reap_pass', plan)
        self.assertTrue(any(v.startswith('o2:') for v in oracles('reap_pass', plan, injector, out)))
        injector, out = run_cell(self, 'reap_pass', plan)  # the product as it is: the same cell passes
        self.assertEqual(oracles('reap_pass', plan, injector, out), [])


# -- DC-PK1-LIFE N5: the matrix's shape (PK1-R-253) -------------------------------------------------------------------
# agy's R-253: the AST list missed stat_fields, os.path.* and the called modules' I/O helpers; reachability was decided
# by one healthy run, so reachable pairs were listed 'not reached' (register's root open/fstat/close = R-250, Wrap.run's
# lock open/fstat/flock = R-252, the teardown's kill write and pidfd signal, hello's refusing close); and the matrix
# injected OS errors only: no identity that changed state and no manager answer wrong in content reached an oracle.
R253_NAMES = ('stat_fields', 'os.path.normpath', 'disk.on_disk', 'locks.check_facility', 'scopes.Watch', 'scopes.look',
              'scopes.look_unit', 'admission.reread', 'admission.sample', 'envelope.scan')
R253_REACHED = {'register_root': {'os.open', 'os.fstat', 'os.close'}, 'register': {'write_json'},
                'teardown_attempt': {'os.write', 'signal.pidfd_send_signal'},
                'wrap': {'os.open', 'os.fstat', 'fcntl.flock', 'owned.run', 'os.stat', 'Path.read_text'},
                'hello_refused': {'os.close'}}
N5_STATES = ('start', 'sibling', 'cgroup-ENOENT', 'cgroup-EACCES', 'cgroup-EIO', 'cgroup-empty', 'cgroup-garbage',
             'mainpid', 'invocation', 'invocation-empty')
N5_ANSWERS = ('exit', 'timeout', 'auto-restart', 'activating', 'reloading', 'deactivating', 'merged', 'not-found')


class Pk1F2MatrixShape(unittest.TestCase):
    """DC-PK1-LIFE N5 (PK1-R-253): what the matrix must cover, asserted over the matrix itself."""

    def test_pk1_r253_the_ast_list_names_stat_fields_os_path_and_the_called_modules_helpers(self):
        names = ast_names()
        self.assertEqual([n for n in R253_NAMES if n not in names], [], 'a call the AST list does not name')
        self.assertEqual(sorted(set(names) - set(CLASSIFIED)), [], 'an OS-level call no matrix row names')

    def test_pk1_r253_the_scenarios_reach_the_calls_the_reviewers_reached(self):
        reached, _verdicts = healthy(self)
        for entry, names in R253_REACHED.items():
            with self.subTest(entry=entry):
                self.assertEqual(sorted(names - reached.get(entry, set())), [],
                                 f'{entry} does not reach a call Codex or agy reached from it')

    def test_pk1_r253_every_exception_says_why_statically(self):
        reached, _verdicts = healthy(self)
        _cells, exceptions = cells_of(reached)
        dynamic = [row for row in exceptions if 'healthy run' in row[3]]
        self.assertEqual(dynamic[:5], [], f'{len(dynamic)} exceptions decided by one healthy run, not by a static '
                                          f'reason')
        static = globals().get('STATIC_UNREACHED')
        self.assertIsNotNone(static, 'no table of static reasons for the calls an entry cannot reach')

    def test_pk1_f2_n5_the_matrix_has_the_state_and_answer_dimensions(self):
        state_cells, answer_cells = globals().get('state_cells'), globals().get('answer_cells')
        self.assertIsNotNone(state_cells, 'no STATE dimension: an identity that changed state reaches no oracle')
        self.assertIsNotNone(answer_cells, 'no ANSWER dimension: a manager answer wrong in content reaches no oracle')
        reached, _verdicts = healthy(self)
        states = {label for _entry, label in state_cells(self)[0]}
        self.assertEqual(sorted(set(N5_STATES) - states), [], 'a state of N5 no cell applies')
        answers = {kind.split(':')[0] for _entry, _k, kind in answer_cells(self)[0]}
        self.assertEqual(sorted({*N5_ANSWERS, 'missing', 'empty'} - answers), [], 'an answer of N5 no cell gives')



class Pk1F2Matrix(unittest.TestCase):
    """DC-PK1-LIFE N5 (PK1-R-253): the matrix's static reasons hold, and the STATE and ANSWER dimensions with o1-o5 on
    every cell."""

    def test_pk1_f2_n5_every_unreached_call_has_a_static_reason_that_holds(self):
        reached, _verdicts = healthy(self)
        _cells, exceptions = cells_of(reached)
        self.assertEqual([row for row in exceptions if not row[3]], [], 'a pair no entry reaches, without a reason')
        stale = [(entry, name) for name, reasons in STATIC_UNREACHED.items() for entry in reasons
                 if entry != '*' and name in reached[entry]]
        self.assertEqual(stale, [], 'an entry reaches a call its static reason says it cannot')
        unknown = [name for name in STATIC_UNREACHED if name not in injected_wrappers()]
        self.assertEqual(unknown, [], 'a reason for a call the matrix does not inject')

    def test_pk1_f2_n5_the_cgroup_state_entries_are_the_entries_that_read_a_cgroup(self):
        readers = set()
        for entry in ENTRIES:
            injector = Injector(injected_wrappers())
            getattr(Entries(self, injector), entry)()
            if injector.cgroup_reads:
                readers.add(entry)
        self.assertEqual(readers, CGROUP_READERS)

    def test_pk1_f2_n5_the_state_and_answer_matrix(self):
        """Every STATE cell (entry x state) and ANSWER cell (entry x manager call x answer): the change applied, and
        o1-o5 (o1 and o2 with what the cell changed: its target's signals and hold, its unit's stop by name, the
        stops its answers left unproven)."""
        report = {}
        cells, exceptions = state_cells(self)
        self.assertEqual([row for row in exceptions if not row[2]], [], 'a STATE exception without its reason')
        self.assertGreater(len(cells), 40)
        failed = []
        for entry, label in cells:
            injector, out = run_n5_cell(self, entry, state=label)
            with self.subTest(entry=entry, state=label):
                self.assertTrue(injector.applied, 'the state never applied after the entry point began')
                bad = oracles(entry, n5_plan(label, None), injector, out) + n5_oracles(entry, injector, out)
                if bad:
                    failed.append((entry, label))
                self.assertEqual(bad, [])
        report['state'] = {'cells': len(cells), 'exceptions': exceptions, 'failed': failed}
        cells, exceptions = answer_cells(self)
        self.assertGreater(len(cells), 100)
        failed = []
        for entry, index, kind in cells:
            injector, out = run_n5_cell(self, entry, answer=(index, kind))
            with self.subTest(entry=entry, call=index, answer=kind):
                self.assertTrue(injector.applied, 'the answer was never given')
                bad = oracles(entry, n5_plan(None, (index, kind)), injector, out) + n5_oracles(entry, injector, out)
                if bad:
                    failed.append((entry, index, kind))
                self.assertEqual(bad, [])
        report['answer'] = {'cells': len(cells), 'exceptions': exceptions, 'failed': failed}
        destination = os.environ.get('PK1F2_MATRIX_REPORT')
        if destination:
            Path(destination).write_text(json.dumps(report, indent=1, default=str))



# -- DC-PK1-LIFE Amendment 3 P8: the ANSWER oracle from the fakes (PK1-R-316, PK1-R-350) ---------------------------------
GONE_RAW = {'exit': 0, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'SubState': 'dead', 'InvocationID': '',
            'ControlGroup': ''}


def show_index(test, entry, unit, which=0):
    """The manager call index of the `which`-th show of `unit` in `entry`'s healthy run."""
    injector = Injector(injected_wrappers())
    getattr(Entries(test, injector), entry)()
    shows = [i for i, (verb, name, _f) in enumerate(injector.calls) if verb == 'show' and name == unit]
    return shows[which]


def answer_verdict(test, entry, index, kind):
    injector, out = run_n5_cell(test, entry, answer=(index, kind))
    return out, oracles(entry, n5_plan(None, (index, kind)), injector, out) + n5_oracles(entry, injector, out)


class Pk1F3MatrixOracles(unittest.TestCase):
    """DC-PK1-LIFE P8 (PK1-R-316, PK1-R-350): the ANSWER matrix decides from the fake manager's registry and the raw
    answers it gave, never only over the units the product chose to stop. agy's exp-QN2-settled-no-active-matrix and
    exp-register-missing-inv-matrix, and Codex's deep.log 3-8 classes (a registration on an answer without its
    MainPID; a group teardown that never stops a unit whose first show lacked a field; a scope stop with no answer
    after it), each as a product mutant applied here in-process and adapted to the Answer type, fail the matrix's own
    oracles; the product as it is passes the same cells."""

    HOST = low24._CleanupSweep.host
    SERVICE_ENTRIES = ('cleanup', 'teardown', 'teardown_attempt', 'teardown_unreleased')

    def test_pk1_r350_exp_qn2_settled_no_active_fails_the_answer_matrix(self):
        """agy's exp-QN2-settled-no-active-matrix, adapted: the stop decision reads a first answer without ActiveState
        as settled (its ActiveState optional), so a blocking stop that exited 0 proves the unit without a read after
        it. The four service entries then claim ok; the ANSWER oracle refuses each."""
        def unit_answer(raw, fault, record, verb='show', states=True):
            first = lifecycle.answer(verb, raw, fault, ('load_state', 'control_group?', 'invocation_id?', 'main_pid?'))
            if isinstance(first, lifecycle.Fault) or first.load_state != 'loaded':
                return first
            return first.needing((*(('active_state?', 'sub_state') if states else ()), 'invocation_id'))

        def settled_before(before):
            if not isinstance(before, lifecycle.Answer):
                return False
            checked = before.needing(('load_state', 'invocation_id', 'active_state?', 'sub_state'))
            return isinstance(checked, lifecycle.Answer) and checked.load_state == 'loaded' \
                and not lifecycle.unsettled(checked)
        for entry in self.SERVICE_ENTRIES:
            index = show_index(self, entry, self.HOST)
            with self.subTest(entry=entry):
                with mock.patch.object(lifecycle, 'unit_answer', unit_answer), \
                        mock.patch.object(lifecycle, 'settled_before', settled_before):
                    out, bad = answer_verdict(self, entry, index, 'missing:ActiveState')
                self.assertTrue(out.claimed_ok, 'the mutant survives the product: it claims ok')
                self.assertTrue(any(v.startswith('o2:') for v in bad), bad)
                out, bad = answer_verdict(self, entry, index, 'missing:ActiveState')  # the product as it is
                self.assertEqual(bad, [])

    def test_pk1_r350_r314_exp_register_missing_inv_and_main_pid_fail_the_answer_matrix(self):
        """agy's exp-register-missing-inv-matrix, adapted to the Answer type: the registration's InvocationID is not
        required (read as printed at its first show, and its re-check after the hold compares it only when one was
        recorded); and Codex's deep.log 3-4 (R-314): a MainPID missing or empty read as 0, a unit without a main process.
        The registration is accepted on such an answer; the ANSWER oracle refuses it."""
        real_answer, real_again = lifecycle.answer, lifecycle.Manifest._main_again

        def no_invocation(verb, raw, fault=None, need=()):
            if 'main_pid0' in need:  # the registration's first show
                need = tuple('invocation_id?' if n == 'invocation_id' else n for n in need)
            return real_answer(verb, raw, fault, need)

        def again(manifest, rec, pid):
            return None if not rec.get('invocation_id') else real_again(manifest, rec, pid)

        def main_pid_zero(verb, raw, fault=None, need=()):
            if 'main_pid0' in need and isinstance(raw, dict) and not raw.get('MainPID'):
                raw = {**raw, 'MainPID': '0'}  # the mutant: absent or empty is no main process
            return real_answer(verb, raw, fault, need)
        index = show_index(self, 'register', self.HOST)
        for kind, patches in (('missing:InvocationID', ((lifecycle, 'answer', no_invocation),
                                                        (lifecycle.Manifest, '_main_again', again))),
                              ('empty:InvocationID', ((lifecycle, 'answer', no_invocation),
                                                      (lifecycle.Manifest, '_main_again', again))),
                              ('missing:MainPID', ((lifecycle, 'answer', main_pid_zero),)),
                              ('empty:MainPID', ((lifecycle, 'answer', main_pid_zero),))):
            with self.subTest(kind=kind):
                with contextlib.ExitStack() as stack:
                    for obj, key, value in patches:
                        stack.enter_context(mock.patch.object(obj, key, value))
                    out, bad = answer_verdict(self, 'register', index, kind)
                self.assertTrue(out.registered, f'the mutant survives the product: the registration is accepted {bad}')
                self.assertTrue(any('registration' in v for v in bad), bad)
                out, bad = answer_verdict(self, 'register', index, kind)  # the product as it is
                self.assertEqual((out.registered, bad), (False, []))

    def test_pk1_r316_a_unit_never_stopped_or_a_scope_stop_without_an_answer_after_it_fails_the_answer_matrix(self):
        """Codex's deep.log 5-6 (R-316): a first show without LoadState read as a unit not loaded, so the group teardown
        never stops it and claims ok: the registry still holds it running. And the M302 class: a scope's stop proven
        without the one answer after it (the before=None shortcut back, as a reread the product never makes). Each
        fails the ANSWER oracle, which iterates the fake's registry, not the stops the product made."""
        real_stop_proven, real_systemctl = lifecycle.stop_proven, lifecycle.Manifest.systemctl

        def no_stop(manifest, args, runtime_dir, *rest, **kw):  # the mutant: a service's stop answered, never made
            if args[:1] == ['stop'] and str(args[-1]).endswith('.service'):
                return {'exit': 0, 'stdout': '', 'stderr': '', 'error': None}
            return real_systemctl(manifest, args, runtime_dir, *rest, **kw)
        index = show_index(self, 'teardown', self.HOST)
        with mock.patch.object(lifecycle.Manifest, 'systemctl', no_stop), \
                mock.patch.object(lifecycle, 'cgroup_state', lambda path, ident: 'empty'):
            out, bad = answer_verdict(self, 'teardown', index, 'merged')
        self.assertTrue(out.claimed_ok, f'the mutant survives the product: it claims ok {out.text()[:600]}')
        self.assertTrue(any(v.startswith('o2:') and 'never ended' in v for v in bad), bad)

        def shortcut(record, before, stopped, reread, blocking=True):
            if str(record.get('name', '')).endswith('.scope'):
                reread = lambda: (dict(GONE_RAW), None)  # noqa: E731 -- the mutant: no read after the stop
            return real_stop_proven(record, before, stopped, reread, blocking)
        scope = low24._CleanupSweep.scopes[0]
        index = show_index(self, 'teardown', scope)
        with mock.patch.object(lifecycle, 'stop_proven', shortcut):
            out, bad = answer_verdict(self, 'teardown', index, 'merged')
        self.assertTrue(out.claimed_ok, 'the mutant survives the product: it claims ok')
        self.assertTrue(any(v.startswith('o2:') for v in bad), bad)
        out, bad = answer_verdict(self, 'teardown', index, 'merged')  # the product as it is
        self.assertEqual(bad, [])



class Pk1F4MatrixEnds(unittest.TestCase):
    """PK1-R-453 (agy round 4, probe-matrix-reap-ends.log): the registry oracle of an O2 entry judges the units the
    fake manager was asked about. Entries.reap shows and stops the first scope but named no unit it ends, so
    registry_oracles had nothing to judge on reap's ANSWER cells."""

    def test_pk1_r453_every_o2_entry_names_each_unit_the_fake_manager_was_asked_about(self):
        for entry in O2:
            with self.subTest(entry=entry):
                injector = Injector(injected_wrappers())
                out = getattr(Entries(self, injector), entry)()
                units = {name for verb, name, _f in injector.calls if verb in ('show', 'stop')}
                self.assertEqual(sorted(units - set(out.to_end)), [], (units, out.to_end))
        cells = [(index, kind) for entry, index, kind in answer_cells(self)[0] if entry == 'reap']
        self.assertGreater(len(cells), 5)
        for index, kind in cells:
            with self.subTest(entry='reap', call=index, answer=kind):
                _injector, out = run_n5_cell(self, 'reap', answer=(index, kind))
                self.assertEqual(sorted(out.to_end), [low24._CleanupSweep.scopes[0]], 'reap ends no unit')


if __name__ == '__main__':
    unittest.main()
