"""M4 pre-QA package PK1 (REQ-064): the m4measure cleanup rows the low 24 review left in the M4 low backlog.

Each class is one backlog item, named in its docstring, with its fault rows named the way the low 24 tables name
theirs. The rules are DC-LOW24-CLEANUP-3's (reports/reviews/M4-low24.md): every object inside its own fault boundary
(E2), an identity that could not be read is never GONE (E3), every fault named with its step and errno where the caller
reads the result, a release that failed never replaces the fault before it (E4). The low 24 scenario and fakes are
used through the module (`low24.<name>`), so none of its TestCases runs twice.
"""
import collections
import contextlib
import errno
import json
import os
import signal
import time
import unittest
from pathlib import Path
from unittest import mock

import test_m4measure_low24 as low24

lifecycle, prepare_wrap, proc = low24.lifecycle, low24.prepare_wrap, low24.proc


def _pidfds():
    return low24.Low24Fix6.pidfds()


def _denied(code, path):
    return (PermissionError if code in (errno.EACCES, errno.EPERM) else OSError)(code, os.strerror(code), str(path))


def _children(test, n):
    return [low24.Low24Fix5c.child(test) for _ in range(n)]


class Pk1Register(unittest.TestCase):
    """FIX5C-N1: a read Manifest.register makes for a registration (the group unit's MainPID stat, a cgroup's identity
    stat) raised OSError, or IndexError for a stat that does not parse, out of Guardian.handle, which answers only a
    ValueError or KeyError: the client got no reply (the serve loop logged bad_request, or ended on the IndexError). Each
    is a refused registration named by its step and errno, as a process registration is (fix 5c (b), E3)."""

    def setUp(self):
        self.root = low24._root(self)

    def guardian(self, name):
        import guardian
        directory = self.root / name
        (directory / 'state').mkdir(parents=True)
        g = guardian.Guardian(directory / 'state', directory / 'sock')
        g.hello = {'exec_id': 'pk1'}
        g.manifest = lifecycle.Manifest({})
        self.addCleanup(g.manifest.close)
        return g, directory

    def test_pk1_fix5c_n1_a_registration_read_that_fails_is_refused_by_name(self):
        (child, _start), = _children(self, 1)
        unit = 'hoh-m4-pk1-host.service'
        cgroups = self.root / 'cgroups'
        (cgroups / unit).mkdir(parents=True)
        shown = {'exit': 0, 'LoadState': 'loaded', 'ControlGroup': '/' + unit, 'InvocationID': 'ours',
                 'MainPID': str(child.pid)}
        real_stat, real_start = os.stat, lifecycle.start_time

        def stat(path, *args, **kw):
            if Path(path) == cgroups / unit:
                raise _denied(errno.EACCES, path)
            return real_stat(path, *args, **kw)

        def unparsed(pid):
            if pid == child.pid:
                raise IndexError('list index out of range')
            return real_start(pid)

        unit_item = {'kind': 'unit', 'name': unit, 'runtime_dir': '/run/user/test', 'role': 'host', 'group': 'release'}
        cgroup_item = {'kind': 'cgroup', 'path': '/' + unit, 'role': 'attempt', 'group': 'release'}
        cells = {  # cell: (item, fault, the step and errno its error names, whether it names the main process)
            'main process stat': (unit_item, low24.Low24Fix5c.stat_fault(child.pid), 'step=process stat; errno=EIO',
                                  True),
            'main process stat unparsed': (unit_item, mock.patch.object(lifecycle, 'start_time', unparsed),
                                           'step=process stat: ', True),
            'unit identity stat': (unit_item, mock.patch.object(os, 'stat', stat), 'step=identity stat; errno=EACCES',
                                   False),
            'cgroup identity stat': (cgroup_item, mock.patch.object(os, 'stat', stat),
                                     'step=identity stat; errno=EACCES', False),
        }
        for cell, (item, fault, named, main) in cells.items():
            with self.subTest(cell=cell):
                g, directory = self.guardian(cell.replace(' ', '-'))
                with mock.patch.object(lifecycle, 'CGROUP_ROOT', cgroups), \
                        mock.patch.object(g.manifest, 'scope_state', lambda *args, **kw: dict(shown)), fault:
                    reply = g.handle({'op': 'register', 'item': dict(item)}, [])
                self.assertFalse(reply['ok'], reply)
                self.assertIn(named, reply['error'])
                self.assertIn('not registered', reply['error'])
                if main:
                    self.assertIn(f'main process {child.pid} of {unit}', reply['error'])
                self.assertEqual((g.manifest.units, g.manifest.cgroups, g.manifest.processes), ([], [], []))
                lines = (directory / 'state' / 'guardian.jsonl').read_text().splitlines()
                self.assertEqual([(json.loads(line)['event'], json.loads(line)['ok']) for line in lines],
                                 [('register', False)])
        self.assertIsNone(child.poll())


class Pk1Hello(unittest.TestCase):
    """FIX5C-N2: Guardian.on_hello read the runner's (and its own) cgroup with proc.cgroup_of, which answers '' on any
    error; Manifest drops an empty protected cgroup, so the runner's cgroup went unprotected in check_containment. A
    hello whose runner or guardian cgroup cannot be read (or has no cgroup v2 line) is refused by name and releases the
    lock descriptors and the runner's pidfd, as the runner check of fix 5c (c) does."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_fix5c_n2_a_cgroup_the_hello_cannot_read_refuses_the_hello(self):
        import guardian
        (child, start), = _children(self, 1)
        real_read = Path.read_text
        cells = {  # cell: (whose cgroup file, its read, the words the error names)
            'runner EACCES': (child.pid, errno.EACCES, ('runner', 'step=process cgroup; errno=EACCES')),
            'runner EIO': (child.pid, errno.EIO, ('runner', 'step=process cgroup; errno=EIO')),
            'guardian EACCES': (os.getpid(), errno.EACCES, ('guardian', 'step=process cgroup; errno=EACCES')),
            'runner without a cgroup v2 line': (child.pid, '1:name=systemd:/pk1\n', ('runner', 'no cgroup v2 line')),
        }
        for cell, (pid, effect, words) in cells.items():
            with self.subTest(cell=cell):
                directory = self.root / cell.replace(' ', '-')
                (directory / 'state').mkdir(parents=True)
                g = guardian.Guardian(directory / 'state', directory / 'sock')
                fds, held = [], {}
                for name in ('slot', 'measure'):
                    path = directory / name
                    path.write_text('')
                    fds.append(os.open(path, os.O_RDONLY))
                    st = os.fstat(fds[-1])
                    held[name] = {'path': str(path), 'dev': st.st_dev, 'ino': st.st_ino}
                msg = {'op': 'hello', 'exec_id': 'pk1', 'runner': {'pid': child.pid, 'start': start}, 'locks': held,
                       'deadlines': {}, 'real_env': {}}

                def read_text(path, *args, pid=pid, effect=effect, **kw):
                    if str(path) == f'/proc/{pid}/cgroup':
                        if isinstance(effect, int):
                            raise _denied(effect, path)
                        return effect
                    return real_read(path, *args, **kw)

                before = _pidfds()
                try:
                    with mock.patch.object(guardian, 'holds_lock', return_value=True), \
                            mock.patch.object(Path, 'read_text', read_text):
                        reply = g.handle(msg, list(fds))
                finally:
                    still = []
                    for fd in fds:
                        with contextlib.suppress(OSError):
                            os.fstat(fd)
                            still.append(fd)
                            os.close(fd)
                    # A hello this test could not refuse holds its runner pidfd and its scope watch: released here.
                    accepted = (g.runner_fd, g.watch)
                    if g.runner_fd is not None:
                        os.close(g.runner_fd)
                    if g.watch is not None:
                        g.watch.close()
                self.assertFalse(reply['ok'], reply)
                for word in words:
                    self.assertIn(word, reply['error'])
                self.assertEqual(still, [], 'a refused hello keeps the lock descriptors')
                self.assertEqual(accepted, (None, None))
                self.assertEqual((g.hello, g.lock_fds, g.manifest), (None, [], None))
                self.assertEqual(_pidfds() - before, set(), 'a refused hello keeps the runner pidfd')
        self.assertIsNone(child.poll())


class Pk1GroupTeardown(unittest.TestCase):
    """FIX5C-N3, FIX6-N2 and fix 2's leftover: group_teardown called ended()/send() raw in its process loop,
    cgroup_state raw for the attempt cgroups, units and scopes, and remove_root without a per-root boundary. One OSError
    left group_teardown (the guardian then recorded one line, no steps) and every later object lost its step. Each object
    now runs in its own fault boundary (E2): the fault is named with its step and errno, the proof is not ok, and every
    other object still gets its step (a root only when nothing failed before, as before)."""

    unit = 'hoh-m4-host.service'
    scopes = ('hoh-m4-outer-1.scope', 'hoh-m4-outer-2.scope')

    def setUp(self):
        self.root = low24._root(self)

    def scenario(self, cell):
        parent = (self.root / cell.replace(' ', '-')).resolve()
        parent.mkdir()
        m = lifecycle.Manifest({})
        self.addCleanup(m.close)
        children = _children(self, 2)
        for child, start in children:
            m.register({'kind': 'process', 'pid': child.pid, 'start': start, 'role': 'member', 'group': 'release'})
        m.cgroups += [{'path': f'/attempt-{n}', 'dev': 1, 'ino': 10 + n, 'role': 'attempt', 'group': 'release'}
                      for n in (1, 2)]
        m.units.append({'name': self.unit, 'runtime_dir': '/run/user/test', 'role': 'host', 'group': 'release',
                        'cgroup': '/host', 'dev': 1, 'ino': 20, 'invocation_id': 'ours'})
        m.scopes += [{'name': name, 'cgroup': f'/outer-{n}', 'dev': 1, 'ino': 30 + n, 'role': 'outer',
                      'group': 'release'} for n, name in enumerate(self.scopes, 1)]
        roots = []
        for name in ('m4-release-first', 'm4-release-second'):
            root = parent / name
            (root / 'sub').mkdir(parents=True)
            (root / 'sub' / 'file').write_text('x')
            st = root.stat()
            m.roots.append({'path': str(root), 'dev': st.st_dev, 'ino': st.st_ino, 'group': 'release'})
            roots.append(root)
        return parent, m, [child for child, _start in children], roots

    def test_pk1_fix5c_n3_fix6_n2_one_object_that_fails_never_costs_the_others_their_step(self):
        cells = {  # cell: (the label of the object that fails, its step, errno)
            'process poll': ('process {victim} (member)', 'pidfd poll', errno.ENOMEM),
            'process signal': ('process {victim} (member)', 'signal', errno.EIO),
            'root close': ('root {first}', 'root close', errno.EINTR),
            'attempt state': ('attempt cgroup /attempt-1', 'directory open', errno.EACCES),
            'unit state': (f'unit {self.unit}', 'directory open', errno.EACCES),
            'scope state': (f'scope {self.scopes[0]}', 'directory open', errno.EACCES),
        }
        for cell, (label, step, code) in cells.items():
            with self.subTest(cell=cell):
                parent, m, (victim, other), (first, second) = self.scenario(cell)
                victim_fd = m.processes[0]['fd']
                broken = {'attempt state': '/attempt-1', 'unit state': '/host', 'scope state': '/outer-1'}.get(cell)
                killed, stopped, fired = [], [], []
                real_select, real_signal, real_close = lifecycle.select.select, signal.pidfd_send_signal, os.close
                target = low24._identity(first.stat())

                def state(path, ident):
                    if path == broken:
                        fired.append(path)
                        raise lifecycle.at_step(_denied(code, path), 'directory open', False)
                    if path in killed or path in stopped:
                        return 'empty'
                    return 'populated'

                def kill(path, ident):
                    killed.append(path)
                    return 'killed'

                def systemctl(args, runtime_dir):
                    stopped.append({self.unit: '/host', **{s: f'/outer-{n}' for n, s in enumerate(self.scopes, 1)}}
                                   [args[-1]])
                    return {'argv': args, 'exit': 0, 'stderr': ''}

                def poll(read, write, error, timeout):
                    if cell == 'process poll' and read and read[0] == victim_fd:
                        fired.append(victim_fd)
                        raise OSError(code, os.strerror(code))
                    return real_select(read, write, error, timeout)

                def send(fd, sig):
                    if cell == 'process signal' and fd == victim_fd:
                        fired.append(fd)
                        raise OSError(code, os.strerror(code))
                    return real_signal(fd, sig)

                def close(fd):
                    hit = False
                    if cell == 'root close' and not fired:
                        with contextlib.suppress(OSError):
                            hit = low24._identity(os.fstat(fd)) == target
                    real_close(fd)
                    if hit:
                        fired.append(fd)
                        raise InterruptedError(code, os.strerror(code))

                with mock.patch.object(lifecycle, 'cgroup_state', state), \
                        mock.patch.object(lifecycle, 'cgroup_kill', kill), \
                        mock.patch.object(m, 'systemctl', systemctl), \
                        mock.patch.object(m, 'scope_state', lambda *args, **kw: {'exit': 0, 'LoadState': 'loaded',
                                                                                 'InvocationID': 'ours'}), \
                        mock.patch.object(lifecycle.select, 'select', poll), \
                        mock.patch.object(signal, 'pidfd_send_signal', send), \
                        mock.patch.object(os, 'close', close), \
                        mock.patch.object(lifecycle, 'KILL_GRACE', 2.0), \
                        mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent):
                    proof = m.group_teardown(time.monotonic() + 20)
                self.assertTrue(fired, 'the fault never fired')
                self.assertFalse(proof['ok'], proof)
                label = label.format(victim=victim.pid, first=first)
                detail = f'step={step}; errno={errno.errorcode[code]}'
                self.assertTrue(any(line.startswith(label) and detail in line for line in proof['problems']),
                                (label, detail, proof['problems']))
                steps = proof['steps']
                # Every object has its step row; every other object got its step.
                self.assertEqual([row['path'] for row in steps['product_cancel']['cgroups']], ['/attempt-1', '/attempt-2'])
                self.assertIn('/attempt-2', killed)
                self.assertEqual([row['name'] for row in steps['units']], [self.unit])
                self.assertEqual([row['name'] for row in steps['scopes']], list(self.scopes))
                self.assertIn('/outer-2', stopped)
                if cell != 'unit state':
                    self.assertIn('/host', stopped)
                rows = {row['pid']: row for row in steps['processes']}
                self.assertEqual(sorted(rows), sorted([victim.pid, other.pid]))
                self.assertEqual((rows[other.pid]['signals'], rows[other.pid]['result']), (['SIGKILL'], 'ended'))
                self.assertEqual(other.wait(5), -signal.SIGKILL)
                if cell.startswith('process'):
                    self.assertNotEqual(rows[victim.pid]['result'], 'ended')
                    self.assertIsNone(victim.poll(), 'a process whose check failed was killed')
                if cell == 'root close':
                    results = [(row['path'], row['result']) for row in steps['roots']]
                    self.assertEqual([path for path, _result in results], [str(first), str(second)])
                    self.assertNotIn(results[0][1], ('removed', 'absent'))
                    self.assertEqual(results[1][1], 'removed')
                    self.assertFalse(second.exists(), 'the other root was not removed')
                    self.assertFalse(any(str(second) in line for line in proof['problems']), proof['problems'])
                else:  # a fault before the roots keeps them for diagnosis, as any problem does
                    self.assertEqual({row['result'] for row in steps['roots']}, {'kept_for_diagnosis'})
                    self.assertTrue(first.exists() and second.exists())


class Pk1Release(unittest.TestCase):
    """FIX6-N1 = ADD-1 = LOW24-R-650 (the rest): Tracked.close and Manifest.forget_group stopped at the first os.close
    that failed, so the later pidfds leaked (forget_group also kept the group's rows, one of them naming a released
    descriptor); in --reap that raise left the finally and skipped reap.json. Linux releases a descriptor whatever close
    returns: each row is released in its own boundary and the faults (`pidfd close`) are returned for the caller's
    record (as Manifest.close since fix 6)."""

    failing_close = low24.Low24Fix6.failing_close

    def setUp(self):
        self.root = low24._root(self)

    def released(self, before):
        """The pidfds held now and not in `before` (released here through the real close for the next cell)."""
        left = _pidfds() - before
        for fd in left:
            low24.Low24Fix6._CLOSE(fd)
        return left

    def tracked(self, children):
        t = prepare_wrap.Tracked('/pk1.scope', (1, 2), None)
        for child, start in children:
            self.assertEqual(t.add(child.pid, start, record=False), [])
        return t

    def test_pk1_fix6_n1_tracked_close_releases_every_row_and_returns_the_faults(self):
        children = _children(self, 2)
        (first, _), (second, _) = children
        before = _pidfds()
        t = self.tracked(children)
        with self.failing_close(first.pid):
            faults = t.close()
        self.assertEqual([(f.what, f.step, f.errno) for f in faults],
                         [(f'pidfd of {first.pid} not released', 'pidfd close', errno.EINTR)])
        self.assertEqual([row['fd'] for row in t.rows.values()], [None, None])
        self.assertEqual(self.released(before), set(), 'a pidfd after the failed close was not released')

    def test_pk1_fix6_n1_forget_group_releases_every_row_forgets_the_group_and_returns_the_faults(self):
        children = _children(self, 3)
        before = _pidfds()
        m = lifecycle.Manifest({})
        for (child, start), group in zip(children, ('release', 'release', 'measure')):
            m.register({'kind': 'process', 'pid': child.pid, 'start': start, 'role': 'member', 'group': group})
        outside = m.processes[2]['fd']
        with self.failing_close(children[0][0].pid):
            faults = m.forget_group('release')
        self.assertEqual([(f.what, f.step, f.errno) for f in faults],
                         [(f'pidfd of {children[0][0].pid} not released', 'pidfd close', errno.EINTR)])
        self.assertEqual([(p['pid'], p['fd']) for p in m.processes], [(children[2][0].pid, outside)])
        os.fstat(outside)  # the row outside the group keeps its pidfd
        self.assertEqual(self.released(before), {outside}, 'a pidfd of the group was not released')

    def test_pk1_fix6_n1_a_release_that_fails_in_reap_still_writes_reap_json_and_fails_by_name(self):
        (child, start), = _children(self, 1)
        out = self.root / 'out'
        out.mkdir()
        (out / 'wrapper.json').write_text(json.dumps({
            'exec_id': 'pk1', 'wrapper': {'pid': os.getpid(), 'start': 'not-this-start'},
            'scope': {'name': 'hoh-m4-prepare-pk1.scope', 'cgroup': '/pk1.scope', 'dev': 1, 'ino': 2,
                      'invocation_id': 'ours'}}))
        (out / 'descendants.jsonl').write_text(json.dumps({'pid': child.pid, 'start': start, 'role': 'descendant'})
                                               + '\n')
        said, before = [], _pidfds()
        with mock.patch.object(prepare_wrap, 'real_env', return_value={}), \
                mock.patch.object(prepare_wrap, 'reap_pass', return_value={'ok': True, 'problems': [],
                                                                           'processes': []}), \
                mock.patch.object(prepare_wrap, 'recorded_alive', return_value=False), \
                self.failing_close(child.pid):
            rc = prepare_wrap.reap(out, said.append, kill_grace=0)
        body = json.loads((out / 'reap.json').read_text())
        self.assertEqual((rc, body['ok']), (1, False), body)
        named = f'pidfd of {child.pid} not released: step=pidfd close; errno=EINTR'
        self.assertTrue(any(named in line for line in body['problems']), body['problems'])
        self.assertTrue(said and said[-1].startswith('FAIL') and named in said[-1], said)
        self.assertEqual(self.released(before), set())

    def test_pk1_fix6_n1_the_wrapper_records_a_release_that_failed_and_fails(self):
        children = _children(self, 2)
        (first, _), _second = children
        before = _pidfds()
        t = self.tracked(children)
        w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
        w.rec, said = {}, []
        w.say = said.append
        with self.failing_close(first.pid):
            released = w.release_tracked(t)
        named = f'pidfd of {first.pid} not released: step=pidfd close; errno=EINTR'
        self.assertFalse(released)
        self.assertEqual(len(w.rec['not_released']), 1, w.rec)
        self.assertIn(named, w.rec['not_released'][0])
        self.assertTrue(said and said[-1].startswith('FAIL') and named in said[-1], said)
        self.assertEqual(self.released(before), set())


class Pk1ReleaseWording(unittest.TestCase):
    """LOW24-R-651: in cgroup_signal a member's pidfd close that failed after its signal was entered as 'member X not
    signalled'. It is a release (E4): 'pidfd of X not released', as pidfd_for and Manifest.close name it; the signal
    stands."""

    inject = low24.Low24Fix5Sweep.inject

    def test_pk1_r651_a_release_that_failed_after_the_signal_is_named_a_release(self):
        for entry in ('cleanup', 'reap_pass'):
            with self.subTest(entry=entry):
                case = low24._CleanupSweep(low24._root(self), entry)
                victim = case.pids[0]
                self.inject(case, lambda step, subject, n, victim=victim: errno.EINTR
                            if (step, subject) == ('pidfd close', victim) else None)
                proof = case.run()
                self.assertFalse(proof['ok'], proof)
                self.assertIn((victim, signal.SIGTERM), case.sent)
                lines = [line for line in proof['problems'] if 'step=pidfd close' in line]
                named = f'pidfd of {victim} not released: step=pidfd close; errno=EINTR'
                self.assertTrue(lines and all(named in line for line in lines), lines)
                self.assertFalse(any(f'member {victim} not signalled' in line for line in proof['problems']),
                                 proof['problems'])


class Pk1ReapRecords(unittest.TestCase):
    """LOW24-R-453 = LOW24-R-656: --reap refused only scope-field defects with a reap.json record; a wrapper field that
    is not a record (a list, no pid, a pid that is not a number), a scope name that is not text, a truncated or
    unreadable descendants.jsonl left reap() with a traceback and no record. Each is refused like the other early
    refusals: reap.json (ok false, recorded_gone false) naming the file, FAIL said, return 1, no pass."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_r453_a_malformed_record_writes_reap_json_and_returns_1(self):
        scope = {'name': 'hoh-m4-prepare-pk1.scope', 'cgroup': '/pk1.scope', 'dev': 1, 'ino': 2,
                 'invocation_id': 'ours'}
        gone = {'pid': os.getpid(), 'start': 'not-this-start'}  # pidfd_for: another start time, the wrapper is gone

        def record(**changes):
            return {'exec_id': 'pk1', 'scope': scope, 'wrapper': gone, **changes}

        good = json.dumps({'pid': 1, 'start': '2', 'role': 'descendant'}) + '\n'
        cells = {  # cell: (wrapper.json, descendants.jsonl text or an errno its read fails with, the file named)
            'wrapper a list': (record(wrapper=[]), None, 'wrapper.json'),
            'wrapper without a pid': (record(wrapper={}), None, 'wrapper.json'),
            'wrapper pid not a number': (record(wrapper={'pid': 'x', 'start': '1'}), None, 'wrapper.json'),
            'scope name not text': (record(scope=dict(scope, name=5)), None, 'wrapper.json'),
            'scope cgroup not text': (record(scope=dict(scope, cgroup=['/pk1.scope'])), None, 'wrapper.json'),
            'descendants truncated': (record(), good + '{"pid": 12', 'descendants.jsonl'),
            'descendants unreadable': (record(), errno.EACCES, 'descendants.jsonl'),
        }
        real_read = Path.read_text
        for cell, (wrapper, descendants, named) in cells.items():
            with self.subTest(cell=cell):
                out = self.root / cell.replace(' ', '-')
                out.mkdir()
                (out / 'wrapper.json').write_text(json.dumps(wrapper))
                if descendants is not None:
                    (out / 'descendants.jsonl').write_text(good if isinstance(descendants, int) else descendants)

                def read_text(path, *args, descendants=descendants, out=out, **kw):
                    if isinstance(descendants, int) and Path(path) == out / 'descendants.jsonl':
                        raise _denied(descendants, path)
                    return real_read(path, *args, **kw)

                said, before = [], _pidfds()
                with mock.patch.object(prepare_wrap, 'real_env', return_value={}), \
                        mock.patch.object(prepare_wrap, 'reap_pass', side_effect=AssertionError('a pass ran')), \
                        mock.patch.object(Path, 'read_text', read_text):
                    rc = prepare_wrap.reap(out, said.append, kill_grace=0)
                self.assertEqual(rc, 1)
                body = json.loads((out / 'reap.json').read_text())
                self.assertEqual((body['ok'], body['recorded_gone']), (False, False), body)
                self.assertIn(str(out / named), body['problems'][0])
                self.assertTrue(said and said[0].startswith('FAIL') and named in said[0], said)
                self.assertEqual(_pidfds() - before, set())



class Pk1LedgerOrder(unittest.TestCase):
    """LOW24-R-652: the E5 sweep fails one site at a time, so its property 3 (the problems name the step and errno)
    never sees two faults of one call: with the record's occurrence order dropped (FaultRecord.ordered without its sort,
    review 6's mutant M2) every sweep row still passes. A close that fails in the finally of a read that failed is
    entered after that read (E4, R-507/R-506): a row per released descriptor, the interrupted read first."""

    pairs = (  # (the read or write that fails, the close of its descriptor that fails after it)
        ('cgroup.events read', 'cgroup.events close'),
        ('cgroup.procs read', 'cgroup.procs close'),
        ('kill write', 'cgroup.kill close'),
        ('identity check', 'directory close'),
    )

    def test_pk1_r652_a_close_fault_is_entered_after_the_read_it_interrupted(self):
        for entry in ('cleanup', 'reap_pass'):
            for read, close in self.pairs:
                with self.subTest(entry=entry, read=read, close=close):
                    case = low24._CleanupSweep(low24._root(self), entry)
                    original, fired = case.hit, collections.Counter()

                    def hit(op, step, subject, case=case, original=original, read=read, close=close, fired=fired):
                        if case.fault is False:
                            return
                        original(op, step, subject)
                        # The descriptor reads only: the reap scan's Path.read_text of cgroup.procs has no os.close.
                        if subject == case.first and step in (read, close) and op != 'Path.read_text':
                            fired[step] += 1
                            code = errno.EIO if step == read else errno.EINTR
                            raise OSError(code, os.strerror(code), str(subject))
                    case.hit = hit
                    proof = case.run()
                    self.assertTrue(fired[read] and fired[close], fired)
                    self.assertFalse(proof['ok'], proof)
                    lines = proof['problems']
                    reads = [i for i, line in enumerate(lines) if f'step={read}; errno=EIO' in line]
                    closes = [i for i, line in enumerate(lines) if f'step={close}; errno=EINTR' in line]
                    self.assertTrue(reads and closes, lines)
                    self.assertLess(reads[0], closes[0], lines)


class Pk1RootEntryClose(unittest.TestCase):
    """LOW24-R-700: the marker `closing('root entry close')` is reset by `closed()` after a close that did not fail
    (_one_mount, _rm_fd); without the reset (review 7's mutant MC10) a later body fault of the same root is named that
    close. A stat EIO in _rm_fd's removal of an entry the mount scan has already visited (and closed) is named by its
    errno, never `step=root entry close`; the other root is still removed and the next pass finishes the first."""

    def test_pk1_r700_a_body_fault_after_a_released_entry_is_not_named_its_close(self):
        parent = (low24._root(self) / 'r700').resolve()
        parent.mkdir()
        m, roots = lifecycle.Manifest({}), []
        for name in ('m4-release-first', 'm4-release-second'):
            root = parent / name
            (root / 'sub').mkdir(parents=True)
            (root / 'sub' / 'file').write_text('x')
            st = root.stat()
            m.roots.append({'path': str(root), 'dev': st.st_dev, 'ino': st.st_ino})
            roots.append(root)
        first, second = roots
        target = low24._identity((first / 'sub').stat())
        real_stat, visits = os.stat, []

        def stat(path, *args, dir_fd=None, follow_symlinks=True, **kw):
            if dir_fd is not None and path == 'file':
                with contextlib.suppress(OSError):
                    if low24._identity(os.fstat(dir_fd)) == target:
                        visits.append(path)
                if len(visits) == 2:  # the mount scan's visit first, the removal's second
                    visits.append('fired')
                    raise OSError(errno.EIO, os.strerror(errno.EIO), path)
            return real_stat(path, *args, dir_fd=dir_fd, follow_symlinks=follow_symlinks, **kw)

        with mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent), mock.patch.object(os, 'stat', stat):
            proof = m.cleanup(time.monotonic() + 10)
        self.assertEqual(visits.count('fired'), 1, 'the removal never reached the entry')
        self.assertFalse(proof['ok'], proof)
        rows = {row['path']: row['result'] for row in proof['steps']['roots']}
        self.assertEqual(rows[str(second)], 'removed')
        self.assertIn('errno=EIO', rows[str(first)])
        self.assertNotIn('root entry close', rows[str(first)])
        line = next(line for line in proof['problems'] if line.startswith(f'root {first}'))
        self.assertIn('errno=EIO', line)
        self.assertNotIn('step=root entry close', line)
        with mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent):
            again = m.cleanup(time.monotonic() + 10)
        self.assertTrue(again['ok'], again)
        self.assertFalse(first.exists() or second.exists())


class Pk1UnreadableChild(unittest.TestCase):
    """LOW24-R-653: os.fwalk opens and closes its own descriptors in the os module, out of the E5 recorder's sight, so
    no sweep row fails them: with cgroup_signal's walk made blind to an unopenable child (onerror dropped, mutant M653)
    every sweep row still passes. A child cgroup the walk cannot open (mode 0o000) is that scope's named fault at each
    entry point (`subtree walk`, EACCES), never an escape and never an empty subtree; every other object still gets
    its phase (the sweep's own properties)."""

    def test_pk1_r653_an_unopenable_child_cgroup_is_a_named_walk_fault_at_each_entry_point(self):
        for entry in ('cleanup', 'reap_pass'):
            with self.subTest(entry=entry):
                root = self.root = low24._root(self)  # check_actions reads self.root
                case = low24._CleanupSweep(root, entry)
                sealed = root / case.first / 'sealed'
                sealed.mkdir()
                sealed.chmod(0)
                self.addCleanup(sealed.chmod, 0o700)  # before the root's removal (cleanups run last first)
                proof = case.run()
                self.assertFalse(proof['ok'], proof)
                detail = 'step=subtree walk; errno=EACCES'
                self.assertTrue(any(case.first in line and detail in line for line in proof['problems']),
                                proof['problems'])
                low24.Low24Fix5Sweep.check_actions(self, case, proof, case.first)


class Pk1UncheckedPhase(unittest.TestCase):
    """FIX5C-N4: a process whose identity read failed stays registered unchecked (`reheld`), and the cleanup enters
    that fault in its ledger. The entry's phase said `restore` whoever held the row again, Manifest.restore or the
    wrapper's takeover (`restored_manifest`): the phase names the function that could not check it."""

    child = low24.Low24Fix5c.child
    stat_fault = staticmethod(low24.Low24Fix5c.stat_fault)

    def setUp(self):
        self.root = low24._root(self)

    def takeover(self, child, start):
        import argparse
        import wrapper
        state = self.root / 'guardian'
        state.mkdir()
        (state / 'manifest.json').write_text(json.dumps({'manifest': {'processes': [], 'protected': [],
                                                                      'protected_paths': {}}}))
        run = wrapper.Run.__new__(wrapper.Run)
        run.state, run.real_env, run.child, run.out, run.guardian_fd = state, {}, child, self.root, None
        run.rec = {'work_scope': {}, 'workload': {'start': start}}
        run.a = argparse.Namespace(barrier=None)
        return run.restored_manifest()

    def restore(self, child, start):
        return lifecycle.Manifest.restore({}, {'processes': [{'pid': child.pid, 'start': start, 'role': 'workload'}],
                                               'protected': [], 'protected_paths': {}})

    def test_pk1_fix5c_n4_an_unchecked_process_is_entered_under_the_function_that_held_it(self):
        for function, held in (('restore', self.restore), ('restored_manifest', self.takeover)):
            with self.subTest(function=function):
                self.root = low24._root(self)
                child, start = self.child()
                with self.stat_fault(child.pid):
                    m = held(child, start)
                self.addCleanup(m.close)
                with self.stat_fault(child.pid):
                    proof = m.cleanup(time.monotonic() + 0.5)
                self.assertFalse(proof['ok'], proof)
                head = f'process {child.pid} (workload) {function}: process {child.pid} (start {start}) not checked: '
                lines = [line for line in proof['problems'] if line.startswith(f'process {child.pid} ')]
                self.assertEqual(len(lines), 1, proof['problems'])
                self.assertTrue(lines[0].startswith(head + 'step=process stat; errno=EIO'), lines)
                self.assertIsNone(child.poll())


class Pk1UnprovenReadback(unittest.TestCase):
    """FIX6-N3: a service record with neither an InvocationID nor a mark while a unit is loaded at its name is never
    stopped by name and fails the proof (LOW24-R-603, `identity_unrecorded`). The readback then ends at once on the
    manager's answer (a loaded unit of no proven origin is not waited for), and its row said `stopped`: a row of a
    proof that failed for that very object said the object stopped. The row says `not proven ours`; a record with an
    identity whose name shows another unit, and a name with nothing loaded, still read back `stopped`."""

    def test_pk1_fix6_n3_an_unproven_service_never_reads_back_stopped(self):
        name = 'pk1-fix6-n3.service'
        running = {'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
                   'InvocationID': '', 'Environment': ''}
        gone = {'exit': 0, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'SubState': 'dead',
                'InvocationID': '', 'Environment': ''}
        cells = {
            'absent': ({}, running, 'not proven ours', False),
            'empty': ({'invocation_id': '', 'mark': ''}, dict(running, InvocationID='theirs'), 'not proven ours', False),
            'another origin': ({'invocation_id': 'ours', 'mark': 'x1'}, dict(running, InvocationID='theirs'), 'stopped',
                               True),
            'not loaded': ({}, gone, 'stopped', True),
        }
        for cell, (record, shown, readback, ok) in cells.items():
            with self.subTest(record=cell):
                root = low24._root(self)
                directory = root / name
                directory.mkdir()
                for file, text in (('cgroup.events', 'populated 0\n'), ('cgroup.procs', ''), ('cgroup.kill', '')):
                    (directory / file).write_text(text)
                dev, ino = low24._identity(directory.stat())
                m = lifecycle.Manifest({})
                m.scopes.append({'name': name, 'role': 'descendant', 'cgroup': '/' + name, 'dev': dev, 'ino': ino,
                                 **record})
                stops = []
                with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                        mock.patch.object(lifecycle, 'KILL_GRACE', 0), \
                        mock.patch.object(m, 'scope_state', lambda *args, **kw: dict(shown)), \
                        mock.patch.object(m, 'systemctl', lambda args, rt: stops.append(args) or {'exit': 0}):
                    proof = m.cleanup(time.monotonic() + 5)
                self.assertEqual(stops, [])
                self.assertEqual(proof['ok'], ok, proof)
                manager = proof['steps']['scopes'][0]['manager']
                self.assertEqual(manager['readback_result'], readback, manager)
                self.assertEqual(manager['readback']['LoadState'], shown['LoadState'])


class Pk1ServiceStages(unittest.TestCase):
    """LOW24-R-657: the E5 scenario had no registered service. A service's manager calls are one sweep site whatever
    the stage (scope_state's caller line), and the sweep fails a site on every visit: a service whose stop-stage show
    fault is entered nowhere (mutant MS4, `ledger.add('stop', fault)` after stop_service's first show dropped) still
    fails every row, since the readback's show fails too and names the same step. Here a registered service in the E5
    scenario fails ONE stage's manager call (the stop stage's show, its stop, the readback's first show) and answers
    stopped otherwise: that stage's fault alone fails the proof, named under its phase, and every other object still
    gets its phase (the sweep's own `group` property: both scopes killed, the host unit stopped by name)."""

    service = 'pk1-r657.service'

    def test_pk1_r657_a_service_fault_in_one_stage_alone_fails_the_proof(self):
        for verb, visit, phase in (('show', 1, 'stop'), ('stop', 1, 'stop'), ('show', 2, 'readback')):
            for code in (errno.EACCES, errno.EIO, errno.ENOMEM):
                with self.subTest(verb=verb, visit=visit, error=errno.errorcode[code]):
                    self.check_stage(verb, visit, phase, code)

    def check_stage(self, verb, visit, phase, code):
        self.root = low24._root(self)
        case = low24._CleanupSweep(self.root, 'cleanup')
        case.manifest.scopes.append(dict(name=self.service, role='descendant', cgroup='/' + case.first,
                                         dev=case.tracked.ident[0], ino=case.tracked.ident[1], invocation_id='ours'))
        visits, stops = collections.Counter(), []

        def failing(at):
            visits[at] += 1
            if (at, visits[at]) == (verb, visit):
                raise _denied(code, self.service)

        def show(unit, *args, **kw):
            if unit != self.service:
                return case.states[unit]
            failing('show')
            return dict(exit=0, LoadState='loaded', ActiveState='inactive', SubState='dead', InvocationID='ours')

        def stop(args, runtime_dir):
            if args[-1] != self.service:
                answer = case.manager(['systemctl', '--user', *args])  # Manifest.systemctl answers a dict
                return {'argv': args, 'exit': answer.returncode, 'stderr': answer.stderr}
            stops.append(list(args))  # the attempt, also when it fails
            failing('stop')
            return {'argv': args, 'exit': 0, 'stderr': ''}

        with mock.patch.object(case.manifest, 'scope_state', show), \
                mock.patch.object(case.manifest, 'systemctl', stop):
            proof = low24.Low24Fix5Sweep.group(self, case)
        self.assertFalse(proof['ok'], proof)
        detail = f'step=unit {verb}; errno={errno.errorcode[code]}'
        named = [line for line in proof['problems'] if line.startswith(f'scope {self.service} {phase}: ')
                 and detail in line]
        self.assertEqual(len(named), 1, proof['problems'])
        self.assertEqual([s[0] for s in case.stops], [case.host])
        self.assertEqual(stops, [] if (verb, visit) == ('show', 1) else [['stop', '--no-block', self.service]])
        self.assertFalse(case.fds, 'pidfd leaked')


# ---- fix 1: DC-PK1-LIFE (the lifetime rules as primitives, .hoh-dev/m4-preqa/dc-pk1-life.md) ------------------------
# Each class below drives the entry point the finding names (Wrap.run, reap() as `--reap` calls it, Guardian.handle and
# the teardown it drives, Manifest.register / cleanup / reap_pass) and asserts its exit code and its persisted terminal
# record. Their expectations are written from the fault each cell injects, never from the product's wording.

class _WrapRun:
    """Wrap.run driven to its end with fakes for systemd-run, the manager and the scope's cgroup: no unit is started
    and nothing is signalled. The gate's child is a real `sleep` of the test's own (its pidfd and start time are real;
    it is killed by the test's cleanup); the command `ends` with `command_rc` at the first wait; the pass is `passes`
    (default: one proven pass that touches nothing)."""

    unit = 'hoh-m4-prepare-pk1f1.scope'

    def __init__(self, test, root=None, command_rc=0, passes=None):
        base = low24._root(test)
        self.out = base / 'out'
        self.out.mkdir()
        self.lock_path = base / 'measure.lock'
        self.lock_path.write_text('')
        (self.child, self.start), = _children(test, 1)
        self.said, self.actions, self.passes = [], [], []
        self.command_rc, self.pass_results = command_rc, list(passes or [{'ok': True, 'problems': [], 'processes': []}])
        w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
        w.out, w.ls, w.argv, w.root, w.say = self.out, object(), ['fake'], root, self.said.append
        w.forward_grace, w.kill_grace, w.env, w.exec_id, w.unit, w.pending = 1.0, 0, {}, 'pk1f1', self.unit, []
        w.rec = {'exec_id': 'pk1f1', 'signals': [], 'wrapper': {'pid': os.getpid(), 'start': 'pk1f1'}}
        w.lock_fd = -1
        w.scope_argv = lambda: []
        self.locks = []

        def take_lock():
            w.lock_fd = os.open(self.lock_path, os.O_RDONLY)
            self.locks.append(w.lock_fd)
        w.take_lock = take_lock
        self.w = w

    def run(self, *extra):
        """Wrap.run once: (its return or the exception that left it, wrapper.json or None)."""
        child = self.child

        class Child:
            pid = child.pid

            @staticmethod
            def poll():
                return None

            @staticmethod
            def wait(timeout=None):
                return self.command_rc

        gate = mock.Mock(child=Child, release=lambda: self.actions.append('release'),
                         abort=lambda: self.actions.append('abort'))

        def one_pass(tracked, *args):
            self.passes.append(sorted(tracked.rows))
            return dict(self.pass_results[min(len(self.passes), len(self.pass_results)) - 1])
        shown = {'exit': 0, 'Id': self.unit, 'LoadState': 'loaded', 'ControlGroup': '/' + self.unit,
                 'InvocationID': 'ours'}
        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.dict(os.environ))
            os.environ.pop('HOH_M4_LOCKS', None)
            for target, name, value in (
                    (prepare_wrap.disk, 'on_disk', lambda path: {'device': 'pk1f1'}),
                    (prepare_wrap, 'loaded_scopes', lambda *args: []),
                    (prepare_wrap.signal, 'signal', lambda *args: None),
                    (prepare_wrap, 'Gated', lambda *args, **kw: gate),
                    (prepare_wrap, 'cgroup_of', lambda pid: '/' + self.unit),
                    (prepare_wrap, 'show', lambda unit, env: dict(shown)),
                    (lifecycle, 'cgroup_id', lambda path: (1, 2)),
                    (prepare_wrap, 'process_cgroup', lambda pid: '/' + self.unit),
                    (prepare_wrap, 'reap_pass', one_pass), *extra):
                stack.enter_context(mock.patch.object(target, name, value))
            try:
                result = self.w.run()
            except Exception as exc:  # noqa: BLE001 -- the test reports what left the entry point
                result = exc
        path = self.out / 'wrapper.json'
        try:
            rec = json.loads(path.read_text())
        except FileNotFoundError:
            rec = None
        return result, rec


class Pk1F1Records(unittest.TestCase):
    """DC-PK1-LIFE M5 (PK1-R-106, PK1-R-107, PK1-R-150): every record --reap reads is validated as a whole before any
    row is used, and whether descendants.jsonl is present is decided by reading it (FileNotFoundError only, never
    Path.exists, which on CPython 3.14 answers False on any OSError). Driven through reap() as `--reap` calls it: one
    invalid row refuses the whole reap with reap.json naming the file, the row and the field, rc 1, and no pass."""

    def setUp(self):
        self.root = low24._root(self)

    def reap(self, out, extra=()):
        said, passes, signals, before = [], [], [], _pidfds()

        def one_pass(*args, **kw):
            passes.append(args)
            return {'ok': True, 'problems': [], 'processes': []}
        with contextlib.ExitStack() as stack:
            for target, name, value in ((prepare_wrap, 'real_env', lambda: {}), (prepare_wrap, 'reap_pass', one_pass),
                                        (signal, 'pidfd_send_signal', lambda fd, sig: signals.append(sig)), *extra):
                stack.enter_context(mock.patch.object(target, name, value))
            try:
                rc = prepare_wrap.reap(out, said.append, kill_grace=0)
            except Exception as exc:  # noqa: BLE001 -- what left the entry point is the finding
                rc = exc
        body = json.loads((out / 'reap.json').read_text()) if (out / 'reap.json').is_file() else None
        return rc, body, said, passes, signals, _pidfds() - before

    def scenario(self, cell, wrapper=None, leader=None, rows=None):
        out = self.root / cell.replace(' ', '-')
        out.mkdir()
        record = {'exec_id': 'pk1f1', 'scope': {'name': 'hoh-m4-prepare-pk1f1.scope', 'cgroup': '/pk1f1.scope',
                                                'dev': 1, 'ino': 2, 'invocation_id': 'ours'},
                  'wrapper': {'pid': os.getpid(), 'start': 'not-this-start'} if wrapper is None else wrapper}
        if leader is not None:
            record['leader'] = leader
        (out / 'wrapper.json').write_text(json.dumps(record))
        if rows is not None:
            (out / 'descendants.jsonl').write_text(''.join(line + '\n' for line in rows))
        return out

    def test_pk1_r106_r150_one_invalid_row_refuses_the_whole_reap(self):
        (child, start), = _children(self, 1)
        live = json.dumps({'pid': child.pid, 'start': start, 'role': 'descendant'})
        gone = {'pid': os.getpid(), 'start': 'not-this-start'}
        cells = {  # cell: (wrapper, leader, descendants lines, the file, the row and the field the refusal names)
            'R-150 leader a list': (None, [1], [live], 'wrapper.json', 'field leader', 'not an object'),
            'R-150 descendant a list': (None, None, [live, '[]'], 'descendants.jsonl', 'row 2', 'not an object'),
            'R-150 descendant null': (None, None, [live, 'null'], 'descendants.jsonl', 'row 2', 'not an object'),
            'R-150 descendant a string': (None, None, ['"bad"', live], 'descendants.jsonl', 'row 1', 'not an object'),
            'R-106 descendant without a pid': (None, None, [live, json.dumps({'start': '41'})], 'descendants.jsonl',
                                               'row 2', 'field pid'),
            'R-106 wrapper start null': (dict(gone, start=None), None, [live], 'wrapper.json', 'field wrapper',
                                         'field start'),
            'R-106 leader start null': (None, {'pid': child.pid, 'start': None}, [live], 'wrapper.json',
                                        'field leader', 'field start'),
            'R-106 descendant pid overflow': (None, None, [live, json.dumps({'pid': 2 ** 64, 'start': '41'})],
                                              'descendants.jsonl', 'row 2', 'field pid'),
            'R-106 descendant pid true': (None, None, [live, json.dumps({'pid': True, 'start': '41'})],
                                          'descendants.jsonl', 'row 2', 'field pid'),
            'R-106 descendant start empty': (None, None, [live, json.dumps({'pid': child.pid, 'start': ''})],
                                             'descendants.jsonl', 'row 2', 'field start'),
            'R-106 descendant role not text': (None, None, [json.dumps({'pid': child.pid, 'start': start, 'role': 5})],
                                               'descendants.jsonl', 'row 1', 'field role'),
        }
        for cell, (wrapper, leader, rows, named, row, field) in cells.items():
            with self.subTest(cell=cell):
                out = self.scenario(cell, wrapper, leader, rows)
                rc, body, said, passes, signals, leaked = self.reap(out)
                self.assertEqual(rc, 1, (rc, body))
                self.assertIsNotNone(body, 'no reap.json')
                self.assertEqual((body['ok'], body['recorded_gone']), (False, False), body)
                self.assertEqual(len(body['problems']), 1, body['problems'])
                for part in (str(out / named), row, field, 'not checked'):
                    self.assertIn(part, body['problems'][0])
                self.assertTrue(said and said[0].startswith('FAIL') and named in said[0], said)
                self.assertEqual((passes, signals, leaked), ([], [], set()))
        self.assertIsNone(child.poll(), 'a recorded process was signalled')

    def test_pk1_r107_descendants_presence_is_decided_by_its_read(self):
        (child, start), = _children(self, 1)
        live = json.dumps({'pid': child.pid, 'start': start, 'role': 'descendant'})
        real_stat, real_read = os.stat, Path.read_text
        for cell, code in (('EACCES', errno.EACCES), ('EIO', errno.EIO)):
            with self.subTest(cell=cell):
                out = self.scenario(cell, rows=[live])
                target, fired = out / 'descendants.jsonl', []

                def stat(path, *args, target=target, code=code, fired=fired, **kw):
                    if os.fspath(path) == str(target):
                        fired.append('stat')
                        raise _denied(code, path)
                    return real_stat(path, *args, **kw)

                def read_text(path, *args, target=target, code=code, fired=fired, **kw):
                    if Path(path) == target:
                        fired.append('read')
                        raise _denied(code, path)
                    return real_read(path, *args, **kw)
                rc, body, said, passes, signals, leaked = self.reap(
                    out, ((os, 'stat', stat), (Path, 'read_text', read_text)))
                self.assertTrue(fired, 'the fault never fired')
                self.assertEqual(rc, 1, (rc, body))
                self.assertEqual((body['ok'], body['recorded_gone']), (False, False), body)
                self.assertIn(str(target), body['problems'][0])
                self.assertIn(os.strerror(code), body['problems'][0])
                self.assertEqual((passes, signals, leaked), ([], [], set()))
        with self.subTest(cell='absent: FileNotFoundError'):
            out = self.scenario('absent')
            rc, body, said, passes, signals, leaked = self.reap(out)
            self.assertEqual((rc, body['ok'], body['recorded_gone']), (0, True, True), body)
            self.assertEqual((len(passes), signals, leaked), (1, [], set()))
        self.assertIsNone(child.poll())

    def test_pk1_f1_m5_the_wrappers_manifest_presence_is_decided_by_its_stat(self):
        root = low24._root(self) / 'root'
        root.mkdir()
        (root / 'manifest.json').write_text('{}')
        real_stat, fired = os.stat, []

        def stat(path, *args, **kw):
            if os.fspath(path) == str(root / 'manifest.json'):
                fired.append(path)
                raise _denied(errno.EACCES, path)
            return real_stat(path, *args, **kw)
        run = _WrapRun(self, root=root)
        result, rec = run.run((os, 'stat', stat))
        self.assertTrue(fired, 'the fault never fired')
        self.assertEqual(result, 1, result)
        self.assertEqual((rec['exit'], rec['result'], rec['reason']), (1, 'FAIL', 'NO_MANIFEST'), rec)
        self.assertIn('errno=EACCES', rec.get('detail', ''), rec)
        self.assertTrue(any('manifest.json' in line and 'errno=EACCES' in line for line in run.said), run.said)


if __name__ == '__main__':
    unittest.main()
