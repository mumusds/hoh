"""UNIT-SHAPE-01 (REQ-064; lead ruling 2026-12-20, binding): a group unit's `show` is checked by its unit type.

systemd prints MainPID only for a unit type that has a main process (a service). DC-PK1-LIFE P1 asked ('control_group',
'invocation_id', 'main_pid0') of EVERY group unit Manifest.register records, so the S5b-4 second feasibility run's first
slice registration was refused: SETUP_UNREGISTERED '... manager show: no MainPID in its answer ...'
(.hoh-dev/m4t05/s5b4-c5/run2/run-1.log:26789-26790). The bundle's fake managers answered MainPID for every unit, so no
test saw it. The rule, a closed world by the name's suffix: '.service' -> ControlGroup, InvocationID and MainPID (the
main-process verification unchanged); '.slice' and '.scope' -> ControlGroup and InvocationID, MainPID ABSENT (printed, it
is an answer the type cannot give: refused by name); any other suffix refused by name, the manager never asked.

The manager is faked at `owned.run`, so the registration parses systemctl's own text (`Manifest.scope_state`); the real
system manager's answer for user.slice and init.scope is read once, read-only (`systemctl show`, no --user).
"""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import test_m4measure_low24 as low24

lifecycle = low24.lifecycle

# run-1.log:26789, the private manager's answer for the backfill slice, verbatim (key order as systemctl printed it).
RUN1_SLICE = 'hoh-m4-20261220T162657-5d50bc-backfill.slice'
RUN1_CGROUP = ('/user.slice/user-1000.slice/user@1000.service/app.slice/hoh-m4-manager-20261220T162657-5d50bc-backfill'
               '.scope/hoh.slice/hoh-m4.slice/hoh-m4-20261220T162657.slice/hoh-m4-20261220T162657-5d50bc.slice/'
               'hoh-m4-20261220T162657-5d50bc-backfill.slice')
RUN1_ANSWER = {'LoadState': 'loaded', 'ActiveState': 'active', 'Transient': 'no',
               'InvocationID': '353fa03e60c84822af4b4491633b25d4', 'ControlGroup': RUN1_CGROUP}
# The same shape for the driver's literal scope (private.py driver_readback registers rec['scope']): a transient scope.
SCOPE = 'hoh-m4-driver-20261220T162657-5d50bc-service-run.scope'
SCOPE_ANSWER = {'LoadState': 'loaded', 'ActiveState': 'active', 'Transient': 'yes',
                'InvocationID': '0f5a3c1e9b7d4e2a8c6b5d4e3f2a1b0c', 'ControlGroup': RUN1_CGROUP.rsplit('/', 1)[0] + '/' + SCOPE}
RUNTIME = '/run/user/unitshape-private'
# DC-PK1-LIFE P1's need of every group unit before this fix (lifecycle.py, Manifest._register).
FORMER_NEED = ('control_group', 'invocation_id', 'main_pid0')


def printed(answer: dict) -> str:
    """`answer` as `systemctl show -p ...` prints it: one `Name=value` line per property, in the order given."""
    return ''.join(f'{k}={v}\n' for k, v in answer.items())


class Manager:
    """A fake `systemctl --user show <unit> -p <props>` at owned.run: it answers `text` for `unit` and records every
    call; any other command fails the test (the registration asks the manager nothing else)."""

    def __init__(self, test, unit, text):
        self.test, self.unit, self.text, self.calls = test, unit, text, []

    def run(self, argv, **kw):
        self.calls.append(list(argv))
        self.test.assertEqual(list(argv), ['systemctl', '--user', 'show', self.unit, '-p', lifecycle.PROPS])
        return subprocess.CompletedProcess(argv, 0, self.text, '')


def register(test, root, name, text, *, cgroups=None):
    """Guardian.handle(register) of the group unit `name` (as private.py's start_slice and driver_readback send it),
    its manager answering `text`; with `cgroups` (a CGROUP_ROOT stand-in) else the host's /sys/fs/cgroup. Returns the
    reply, the manifest's units and processes after it, and the manager's calls."""
    import guardian
    state = Path(tempfile.mkdtemp(prefix='state-', dir=root))
    g = guardian.Guardian(state, state / 'sock')
    g.hello = {'exec_id': 'unitshape'}
    g.manifest = lifecycle.Manifest({})
    test.addCleanup(g.manifest.close)
    manager = Manager(test, name, text)
    item = {'kind': 'unit', 'name': name, 'runtime_dir': RUNTIME, 'role': 'slice', 'group': 'release'}
    with mock.patch.object(lifecycle.owned, 'run', manager.run), \
            mock.patch.object(lifecycle, 'CGROUP_ROOT', lifecycle.CGROUP_ROOT if cgroups is None else cgroups):
        reply = g.handle({'op': 'register', 'item': item}, [])
    return reply, [dict(u) for u in g.manifest.units], list(g.manifest.processes), manager.calls


class UnitShapeRegister(unittest.TestCase):
    """The red of UNIT-SHAPE-01: the exact answer run-1.log quotes for a slice, and the same shape for a scope, are
    registered with their cgroup identity and InvocationID, and no process row (a slice or a scope has no main
    process). Before the fix each was refused 'manager show: no MainPID in its answer'."""

    def setUp(self):
        self.root = low24._root(self)
        self.cgroups = self.root / 'cgroups'

    def made(self, cgroup):
        directory = self.cgroups / cgroup.lstrip('/')
        directory.mkdir(parents=True)
        st = directory.stat()
        return st.st_dev, st.st_ino

    def check_registered(self, name, answer):
        dev, ino = self.made(answer['ControlGroup'])
        reply, units, processes, calls = register(self, self.root, name, printed(answer), cgroups=self.cgroups)
        self.assertTrue(reply['ok'], reply.get('error'))
        self.assertEqual(units, [{'name': name, 'runtime_dir': RUNTIME, 'role': 'slice', 'cgroup': answer['ControlGroup'],
                                  'dev': dev, 'ino': ino, 'invocation_id': answer['InvocationID'], 'group': 'release'}])
        self.assertEqual(reply['item'], units[0])
        self.assertEqual(processes, [])
        self.assertEqual(len(calls), 1)

    def test_unitshape_run1_slice_answer_without_main_pid_is_registered_by_its_cgroup_identity(self):
        self.assertNotIn('MainPID', RUN1_ANSWER)
        self.check_registered(RUN1_SLICE, RUN1_ANSWER)

    def test_unitshape_a_scope_answer_without_main_pid_is_registered_by_its_cgroup_identity(self):
        self.assertNotIn('MainPID', SCOPE_ANSWER)
        self.check_registered(SCOPE, SCOPE_ANSWER)


class UnitShapeTypeRule(unittest.TestCase):
    """The type rule's negatives, each refused by name and never registered: a slice or a scope whose answer prints
    MainPID (an answer its type cannot give), a service whose answer leaves MainPID out (PK1-R-314, unchanged), and a
    group unit of any other type (.mount, .socket, no suffix), refused before its manager is asked. A service answering
    MainPID 0 stays registered with no process row (the control)."""

    def setUp(self):
        self.root = low24._root(self)
        self.cgroups = self.root / 'cgroups'

    def refused(self, name, answer, words, asked=1):
        if answer.get('ControlGroup'):
            directory = self.cgroups / answer['ControlGroup'].lstrip('/')
            directory.mkdir(parents=True, exist_ok=True)
        reply, units, processes, calls = register(self, self.root, name, printed(answer), cgroups=self.cgroups)
        self.assertFalse(reply['ok'], reply)
        for word in (f'group unit {name}: ', *words, 'not registered'):
            self.assertIn(word, reply['error'])
        self.assertEqual((units, processes), ([], []))
        self.assertEqual(len(calls), asked)
        return reply['error']

    def test_unitshape_a_slice_or_scope_answer_that_prints_main_pid_is_refused_by_name(self):
        for name, answer in ((RUN1_SLICE, RUN1_ANSWER), (SCOPE, SCOPE_ANSWER)):
            for main in ('0', '4242', ''):
                with self.subTest(unit=name, MainPID=main):
                    self.refused(name, {**answer, 'MainPID': main},
                                 (f'manager show: field MainPID: {main!r} printed, though its unit type has no MainPID',))

    def test_unitshape_a_slice_or_scope_answer_without_its_identity_is_refused_by_name(self):
        """UNITSHAPE-R-100: ControlGroup and InvocationID stay the identity a slice or a scope is registered by
        (DC-PK1-LIFE P1), each refused by name when absent or printed empty."""
        for name, answer in ((RUN1_SLICE, RUN1_ANSWER), (SCOPE, SCOPE_ANSWER)):
            for prop in ('ControlGroup', 'InvocationID'):
                for shape in ('absent', 'empty'):
                    with self.subTest(unit=name, field=prop, shape=shape):
                        bad = {k: v for k, v in answer.items() if k != prop}
                        if shape == 'empty':
                            bad[prop] = ''
                        self.refused(name, bad, (f'manager show: no {prop} in its answer',))

    def test_unitshape_a_service_answer_without_main_pid_is_refused_unchanged(self):
        name = 'hoh-m4-client-20261220T162657-5d50bc-1.service'
        answer = {**RUN1_ANSWER, 'ControlGroup': RUN1_CGROUP + '/' + name}
        self.refused(name, answer, ('manager show: no MainPID in its answer',))

    def test_unitshape_a_group_unit_of_another_type_is_refused_by_name_before_its_manager_is_asked(self):
        answer = {**RUN1_ANSWER, 'MainPID': '0'}  # a shape the former need registered
        for name, kind in (('hoh-m4-unitshape.mount', "'.mount'"), ('hoh-m4-unitshape.socket', "'.socket'"),
                           ('hoh-m4-tui-20261220T162657-5d50bc-1', 'no suffix'),
                           # UNITSHAPE-R-101: a type suffix with no stem, a trailing dot, an empty name.
                           ('.slice', 'no suffix'), ('.service', 'no suffix'), ('.scope', 'no suffix'),
                           ('hoh-m4-unitshape.', 'no suffix'), ('', 'no suffix')):
            with self.subTest(unit=name):
                self.refused(name, answer, (f'its unit type ({kind}) is not .service, .slice or .scope',), asked=0)

    def test_unitshape_control_a_service_answering_main_pid_0_is_registered_without_a_process_row(self):
        name = 'hoh-m4-client-20261220T162657-5d50bc-1.service'
        answer = {**RUN1_ANSWER, 'MainPID': '0', 'ControlGroup': RUN1_CGROUP + '/' + name}
        directory = self.cgroups / answer['ControlGroup'].lstrip('/')
        directory.mkdir(parents=True)
        reply, units, processes, _calls = register(self, self.root, name, printed(answer), cgroups=self.cgroups)
        self.assertTrue(reply['ok'], reply.get('error'))
        self.assertEqual([(u['name'], u['invocation_id']) for u in units], [(name, answer['InvocationID'])])
        self.assertEqual(processes, [])

    def test_unitshape_the_type_rule_reads_no_main_pid_of_a_slice_or_scope(self):
        """The Answer a slice's or scope's registration holds has no MainPID in its need: reading it is a programming
        error (AnswerMisuse), never None or 0."""
        for name, answer in ((RUN1_SLICE, RUN1_ANSWER), (SCOPE, SCOPE_ANSWER)):
            with self.subTest(unit=name):
                got = lifecycle.answer('show', {'exit': 0, **answer}, None, lifecycle.group_unit_need(name))
                self.assertIsInstance(got, lifecycle.Answer)
                self.assertEqual((got.control_group, got.invocation_id),
                                 (answer['ControlGroup'], answer['InvocationID']))
                with self.assertRaises(lifecycle.AnswerMisuse):
                    got.main_pid


def system_manager_problem():
    """Why the real system manager cannot be asked here (no systemctl, not booted with systemd), or None."""
    if shutil.which('systemctl') is None:
        return 'no systemctl on PATH'
    if not Path('/run/systemd/system').is_dir():  # sd_booted(3)
        return 'not booted with systemd (/run/systemd/system is not a directory)'
    return None


class UnitShapeRealManager(unittest.TestCase):
    """The REAL system manager's answer (read-only `systemctl show -p <lifecycle.PROPS> user.slice init.scope`, no
    --user, no session bus): systemd prints no MainPID for a slice or a scope, and the type rule accepts that shape.
    On a host without systemd this skips by name (a skip, counted and shown, never a pass); under CI (the CI variable
    set: ubuntu-24.04 with systemd, bundle-ci.yml) it fails instead of skipping."""

    UNITS = ('user.slice', 'init.scope')

    def answers(self):
        problem = system_manager_problem()
        if problem is not None:
            if os.environ.get('CI'):
                self.fail(f'CI has a systemd system manager, yet {problem}')
            self.skipTest(f'needs the systemd system manager: {problem}')
        argv = ['systemctl', 'show', '-p', lifecycle.PROPS, *self.UNITS]
        r = subprocess.run(argv, capture_output=True, text=True, timeout=30)
        self.assertEqual(r.returncode, 0, f'{" ".join(argv)}: {r.stderr.strip()[-500:]}')
        blocks = r.stdout.rstrip('\n').split('\n\n')
        self.assertEqual(len(blocks), len(self.UNITS), r.stdout)
        return {name: block + '\n' for name, block in zip(self.UNITS, blocks)}

    def test_unitshape_the_real_system_managers_slice_and_scope_answers_meet_the_type_rule(self):
        self.assertEqual(lifecycle.PROPS, 'LoadState,ActiveState,ControlGroup,InvocationID,MainPID,Transient')
        root = low24._root(self)
        for name, text in self.answers().items():
            raw = {'exit': 0, **dict(line.split('=', 1) for line in text.splitlines() if '=' in line)}
            with self.subTest(unit=name, answer=raw):
                self.assertEqual(raw.get('LoadState'), 'loaded')
                self.assertNotIn('MainPID', raw)  # the systemd fact the former need missed
                former = lifecycle.answer('show', raw, None, FORMER_NEED)
                self.assertIsInstance(former, lifecycle.Fault)
                self.assertIn('MainPID', former.what)
                # The type rule: no MainPID is what a slice or a scope answers. ControlGroup and InvocationID stay the
                # identity a group unit is registered by (DC-PK1-LIFE P1): a perpetual unit that no job started (the
                # system manager's init.scope prints `InvocationID=`) is refused for that, never for MainPID.
                identity = bool(raw.get('ControlGroup')) and bool(raw.get('InvocationID'))
                got = lifecycle.answer('show', raw, None, lifecycle.group_unit_need(name))
                self.assertEqual(isinstance(got, lifecycle.Answer), identity, got)
                if not identity:
                    self.assertNotIn('MainPID', got.what + got.render())
                    # UNITSHAPE-R-102: refused for the identity it lacks, by name.
                    lacking = ', '.join(p for p in ('ControlGroup', 'InvocationID') if not raw.get(p))
                    self.assertIn(f'manager show: no {lacking} in its answer', got.what)
                # Through Manifest.register (Guardian.handle), the host's own cgroup identity read.
                reply, units, processes, _calls = register(self, root, name, text)
                self.assertEqual(reply['ok'], identity, reply)
                self.assertEqual(processes, [])
                if identity:
                    st = (lifecycle.CGROUP_ROOT / raw['ControlGroup'].lstrip('/')).stat()
                    self.assertEqual([(u['cgroup'], u['dev'], u['ino'], u['invocation_id']) for u in units],
                                     [(raw['ControlGroup'], st.st_dev, st.st_ino, raw['InvocationID'])])
                else:
                    self.assertNotIn('MainPID', reply['error'])
                    self.assertIn(f'manager show: no {lacking} in its answer', reply['error'])
                    self.assertEqual(units, [])

    def test_unitshape_the_real_user_slice_is_registered(self):
        """user.slice is started by a job (a user session or a lingering user manager: CI enables linger), so it has
        an InvocationID: its real answer is accepted, the registration this fix restores."""
        text = self.answers()['user.slice']
        raw = {'exit': 0, **dict(line.split('=', 1) for line in text.splitlines() if '=' in line)}
        self.assertEqual((raw.get('ActiveState'), raw.get('ControlGroup')), ('active', '/user.slice'),
                         'user.slice is not active here: no user session and no lingering user manager')
        self.assertTrue(raw.get('InvocationID'), raw)
        reply, units, processes, _calls = register(self, low24._root(self), 'user.slice', text)
        self.assertTrue(reply['ok'], reply.get('error'))
        self.assertEqual(([u['cgroup'] for u in units], processes), (['/user.slice'], []))


if __name__ == '__main__':
    unittest.main()
