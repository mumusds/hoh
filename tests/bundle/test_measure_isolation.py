"""scripts/dev/measure_isolation.py: the measurement CPU isolation as an operator step (the lead's DC-C5-ISO, ADR-042
decision 4b item 7). Every run goes through stand-ins of sudo and systemctl and a cgroup tree under a temporary
directory (--tools, --cgroup-root, --intent): no test reaches the machine's sudo, systemctl or cgroups."""
import json,os,signal,subprocess,sys,tempfile,time,unittest
from pathlib import Path
from helpers import ROOT

TOOL=ROOT/'scripts/dev/measure_isolation.py'
UNITS=('system.slice','session-3.scope','session-c1.scope')

SYSTEMCTL='''#!/usr/bin/env python3
"""systemctl stand-in: AllowedCPUs per unit in STATE/<unit>; STATE/gone-<unit> makes a unit not loaded; STATE/fail-<unit>
makes its sets fail: 'always' every one without effect, 'restore' those back to '' without effect, 'after' a restricting
one after it took effect; STATE/hang-<unit> makes a restricting set of it wait (its content the seconds, else 60);
STATE/showfail-<unit> makes a show of it fail. Each set-property logs whether the intent file held the unit at that
moment, and every value written to a unit goes to APPLIED in order."""
import json, os, sys, time
STATE, LOG, INTENT, APPLIED = {state!r}, {log!r}, {intent!r}, {applied!r}
a = sys.argv[1:]
def log(line):
    with open(LOG, 'a') as f:
        f.write(line + '\\n')
if a[:1] == ['show']:
    unit = a[-1]
    if os.path.exists(os.path.join(STATE, 'showfail-' + unit)):
        print('Failed to get properties: Access denied', file=sys.stderr); sys.exit(1)
    if os.path.exists(os.path.join(STATE, 'gone-' + unit)):
        print('LoadState=not-found\\nAllowedCPUs=')
    else:
        p = os.path.join(STATE, unit)
        print('LoadState=loaded\\nAllowedCPUs=' + (open(p).read() if os.path.exists(p) else ''))
    sys.exit(0)
if a[:2] == ['set-property', '--runtime']:
    unit, value = a[2], a[3].split('=', 1)[1]
    try:
        held = unit in [u['unit'] for u in json.load(open(INTENT))['units']]
    except (OSError, ValueError):
        held = False
    log(f'set {{unit}} {{value!r}} intent={{held}}')
    hang = os.path.join(STATE, 'hang-' + unit)
    if value and os.path.exists(hang):
        log(f'hang {{unit}}')
        time.sleep(float(open(hang).read() or 60))
    fail = os.path.join(STATE, 'fail-' + unit)
    mode = open(fail).read() if os.path.exists(fail) else None
    if mode == 'always' or (mode == 'restore' and not value):
        print('Failed to set unit properties', file=sys.stderr); sys.exit(1)
    if os.path.exists(os.path.join(STATE, 'gone-' + unit)):
        print('Unit not loaded', file=sys.stderr); sys.exit(1)
    open(os.path.join(STATE, unit), 'w').write(value)
    with open(APPLIED, 'a') as f:
        f.write(f'{{unit}} {{value!r}}\\n')
    if mode == 'after' and value:
        print('Failed after it took effect', file=sys.stderr); sys.exit(1)
    sys.exit(0)
sys.exit(3)
'''
SUDO='''#!/bin/sh
[ "$1" = -n ] || exit 2
shift
[ -e {state}/deny ] && {{ echo "sudo: a password is required" >&2; exit 1; }}
if [ -e {state}/fork ]; then
  # As sudo with a command of another user: the command is a child in this process group, and a TERM ends this one
  # without the command (which the tool cannot signal: see DRIVER).
  trap 'exit 143' TERM INT HUP
  "$@" &
  wait $!
  exit $?
fi
exec "$@"
'''
DRIVER='''"""The tool run in a process where only a process group's leader (the sudo stand-in) takes a signal: the command it
runs stands for root's systemctl, which this user cannot signal (kill(2) EPERM), so it outlives the leader. GROUP_S
from the environment bounds the tool's wait for a group to end."""
import os, sys
sys.path.insert(0, {dev!r})
import measure_isolation as mi
real = os.killpg
def killpg(pgid, sig):
    if sig == 0:
        return real(pgid, 0)
    os.kill(pgid, sig)
os.killpg = killpg
if os.environ.get('GROUP_S'):
    mi.GROUP_S = float(os.environ['GROUP_S'])
sys.exit(mi.main(sys.argv[1:]))
'''

class MeasureIsolation(unittest.TestCase):
    def setUp(self):
        base=ROOT/'target'/'m4tmp';base.mkdir(parents=True,exist_ok=True)
        self.dir=Path(tempfile.mkdtemp(prefix='measure-iso-',dir=base))
        self.addCleanup(lambda:subprocess.run(['rm','-rf','--',str(self.dir)],check=False))
        self.state,self.tools,self.cg=self.dir/'state',self.dir/'tools',self.dir/'cg'
        for d in (self.state,self.tools,self.cg):d.mkdir()
        self.log,self.intent,self.applied=self.dir/'set.log',self.dir/'intent'/'isolation.json',self.dir/'applied.log'
        (self.tools/'systemctl').write_text(SYSTEMCTL.format(state=str(self.state),log=str(self.log),intent=str(self.intent),
                                                             applied=str(self.applied)))
        self.driver=self.dir/'driver.py';self.driver.write_text(DRIVER.format(dev=str(TOOL.parent)))
        (self.tools/'sudo').write_text(SUDO.format(state=str(self.state)))
        for f in self.tools.iterdir():f.chmod(0o755)
        (self.cg/'cpuset.cpus.effective').write_text('0-11\n')
        for rel in ('system.slice','user.slice/user-1000.slice/session-c1.scope','user.slice/user-1000.slice/session-3.scope',
                    'user.slice/user-1000.slice/user@1000.service/app.slice'):
            (self.cg/rel).mkdir(parents=True)
    def tool(self,*args,env=None,wait=True,driver=False):
        argv=[sys.executable,str(self.driver if driver else TOOL),'--tools',str(self.tools),'--cgroup-root',str(self.cg),'--intent',str(self.intent),*args]
        env=dict(os.environ if env is None else env,PYTHONDONTWRITEBYTECODE='1')
        if not wait:
            return subprocess.Popen(argv,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env=env)
        return subprocess.run(argv,capture_output=True,text=True,timeout=120,env=env)
    def cpus(self):
        return {u:((self.state/u).read_text() if (self.state/u).exists() else '') for u in UNITS}
    def sets(self):
        return self.log.read_text().splitlines() if self.log.exists() else []
    def test_apply_writes_its_intent_before_the_first_set_and_restore_removes_it_after_the_readback(self):
        r=self.tool('apply','--note','C5 step 2 attempt 3')
        self.assertEqual(r.returncode,0,r.stderr)
        self.assertEqual(self.cpus(),{u:'4-11' for u in UNITS})
        self.assertTrue(self.sets() and all(x.endswith('intent=True') for x in self.sets()),self.sets())
        intent=json.loads(self.intent.read_text())
        self.assertEqual([(u['unit'],u['before']) for u in intent['units']],[(u,'') for u in UNITS])
        self.assertEqual((intent['measured'],intent['allowed'],intent['note']),('0-3','4-11','C5 step 2 attempt 3'))
        self.assertTrue(intent['applied_at'] and intent['boot_id'] and intent['pid'])
        s=self.tool('status');self.assertEqual(s.returncode,1,s.stderr)
        self.assertEqual({u['unit']:u['allowed'] for u in json.loads(s.stdout)['units']},{u:'4-11' for u in UNITS})
        r=self.tool('restore');self.assertEqual(r.returncode,0,r.stderr)
        self.assertEqual(self.cpus(),{u:'' for u in UNITS});self.assertFalse(self.intent.exists())
        s=self.tool('status');self.assertEqual(s.returncode,0,s.stderr);self.assertIsNone(json.loads(s.stdout)['intent'])
    def test_a_leftover_intent_makes_apply_refuse(self):
        self.assertEqual(self.tool('apply').returncode,0)
        before=self.sets()
        r=self.tool('apply');self.assertEqual(r.returncode,1);self.assertIn('run restore first',r.stderr)
        self.assertEqual(self.sets(),before,'nothing was set')
    def test_a_set_that_took_effect_and_then_failed_is_rolled_back_with_every_unit_of_the_intent(self):
        (self.state/'fail-session-3.scope').write_text('after')
        r=self.tool('apply');self.assertEqual(r.returncode,1,r.stderr);self.assertIn('rolling back',r.stderr)
        self.assertEqual(self.cpus(),{u:'' for u in UNITS},'each unit, the failed one included, is back')
        self.assertFalse(self.intent.exists(),'removed after the verified rollback')
    def test_a_rollback_that_fails_keeps_the_intent_for_restore(self):
        (self.state/'fail-session-3.scope').write_text('after');(self.state/'fail-system.slice').write_text('restore')
        r=self.tool('apply');self.assertEqual(r.returncode,1,r.stderr);self.assertIn('the intent stays',r.stderr)
        self.assertTrue(self.intent.exists());self.assertEqual(self.cpus()['system.slice'],'4-11')
        r=self.tool('apply');self.assertEqual(r.returncode,1);self.assertIn('run restore first',r.stderr)
        r=self.tool('restore');self.assertEqual(r.returncode,1,r.stderr);self.assertTrue(self.intent.exists())
        for f in ('fail-session-3.scope','fail-system.slice'):(self.state/f).unlink()
        r=self.tool('restore');self.assertEqual(r.returncode,0,r.stderr)
        self.assertEqual(self.cpus(),{u:'' for u in UNITS});self.assertFalse(self.intent.exists())
    def test_sigterm_during_apply_rolls_back_every_unit(self):
        (self.state/'hang-session-3.scope').write_text('')
        p=self.tool('apply',wait=False)
        self.addCleanup(lambda:p.poll() is None and (p.kill(),p.wait()))
        end=time.monotonic()+30
        while not any(x.startswith('hang ') for x in self.sets()):
            self.assertLess(time.monotonic(),end,'the set never started');time.sleep(0.05)
        self.assertTrue(self.intent.exists(),'the intent is on disk while a set runs')
        p.send_signal(signal.SIGTERM);_,err=p.communicate(timeout=60)
        self.assertEqual(p.returncode,128+signal.SIGTERM,err)
        self.assertEqual(self.cpus(),{u:'' for u in UNITS},err);self.assertFalse(self.intent.exists())
    def test_without_sudo_apply_changes_nothing_and_writes_no_intent(self):
        (self.state/'deny').write_text('')
        r=self.tool('apply');self.assertEqual(r.returncode,1);self.assertIn('sudo -n',r.stderr)
        self.assertEqual(self.sets(),[]);self.assertFalse(self.intent.exists())
    def test_a_unit_already_off_the_measured_cpus_without_an_intent_is_refused_and_reported(self):
        (self.state/'system.slice').write_text('4-11')
        s=self.tool('status');self.assertEqual(s.returncode,3,s.stderr);self.assertIn('nobody',s.stderr)
        r=self.tool('apply');self.assertEqual(r.returncode,1);self.assertIn('system.slice',r.stderr)
        self.assertEqual(self.sets(),[]);self.assertFalse(self.intent.exists())
    def test_restore_takes_a_unit_that_is_gone_as_restored(self):
        self.assertEqual(self.tool('apply').returncode,0)
        (self.state/'gone-session-3.scope').write_text('')
        r=self.tool('restore');self.assertEqual(r.returncode,0,r.stderr);self.assertFalse(self.intent.exists())
    def test_the_measured_cpus_and_the_online_ones_decide_the_allowed_set(self):
        (self.cg/'cpuset.cpus.effective').write_text('0-3,6\n')
        r=self.tool('--cpus','0,1','apply');self.assertEqual(r.returncode,0,r.stderr)
        self.assertEqual(set(self.cpus().values()),{'2-3,6'})
        (self.cg/'cpuset.cpus.effective').write_text('0-3\n')
        self.assertEqual(self.tool('restore').returncode,0)
        r=self.tool('apply');self.assertEqual(r.returncode,1);self.assertIn('nothing to restrict',r.stderr)
    def test_the_default_intent_file_is_under_xdg_state_home(self):
        env=dict(os.environ,XDG_STATE_HOME=str(self.dir/'xdg'))
        argv=[sys.executable,str(TOOL),'--tools',str(self.tools),'--cgroup-root',str(self.cg),'status']
        r=subprocess.run(argv,capture_output=True,text=True,timeout=60,env=env)
        self.assertEqual(r.returncode,0,r.stderr)
        self.assertEqual(json.loads(r.stdout)['intent_file'],str(self.dir/'xdg/hoh-dev/measure-isolation.json'))

    def interrupt_while_root_command_hangs(self,hang_s,group_s=None):
        """C5FIX-400: apply interrupted (SIGTERM) while a restricting set-property of session-3.scope runs as the command of
        a sudo that leaves it behind (the stand-in cannot be signalled, like root's systemctl): the command applies the
        restriction `hang_s` seconds later. Returns the tool's exit code and stderr once that late set landed."""
        (self.state/'fork').write_text('');(self.state/'hang-session-3.scope').write_text(str(hang_s))
        env=dict(os.environ,**({'GROUP_S':str(group_s)} if group_s else {}))
        p=self.tool('apply',wait=False,driver=True,env=env)
        self.addCleanup(lambda:p.poll() is None and (p.kill(),p.wait()))
        end=time.monotonic()+30
        while not any(x.startswith('hang ') for x in self.sets()):
            self.assertLess(time.monotonic(),end,'the set never started');time.sleep(0.05)
        p.send_signal(signal.SIGTERM);_,err=p.communicate(timeout=90)
        late="session-3.scope '4-11'"
        applied=lambda:self.applied.read_text().splitlines() if self.applied.exists() else []  # noqa: E731
        while late not in applied():
            self.assertLess(time.monotonic(),end+hang_s,f'the late set never landed: {applied()} {err}');time.sleep(0.05)
        time.sleep(0.3)
        return p.returncode,err
    def test_c5fix_400_an_interrupted_set_whose_command_outlives_sudo_is_waited_for_before_the_rollback(self):
        # C5FIX-400: each set-property runs in a process group of its own; on SIGTERM the tool signals that group and
        # waits until no process of it is left (root's systemctl under sudo, which it cannot signal, included) before it
        # rolls back, so a restriction that lands late is rolled back too and the intent goes only after the readback.
        rc,err=self.interrupt_while_root_command_hangs(2)
        self.assertEqual(rc,128+signal.SIGTERM,err)
        self.assertEqual(self.cpus(),{u:'' for u in UNITS},f'a restriction landed after the rollback: {err}')
        self.assertFalse(self.intent.exists(),err)
    def test_c5fix_400_a_set_property_group_not_reaped_keeps_the_intent_for_a_later_restore(self):
        # C5FIX-400: when the interrupted set's group is still not empty after the tool's bound, its restriction may still
        # land: the intent stays (with the group), the tool says so and exits non-zero; a later restore waits for that
        # group to be gone, then sets every unit back, reads it back and removes the intent.
        rc,err=self.interrupt_while_root_command_hangs(4,group_s=1)
        self.assertNotEqual(rc,0,err);self.assertTrue(self.intent.exists(),f'the intent went with a group left: {err}')
        self.assertIn('not reaped',err)
        self.assertEqual(self.cpus()['session-3.scope'],'4-11','the late restriction landed')
        intent=json.loads(self.intent.read_text())
        self.assertTrue(intent.get('unreaped_groups'),intent)
        boot=Path('/proc/sys/kernel/random/boot_id').read_text().strip()
        self.assertEqual((intent.get('unreaped_boot_id'),intent['boot_id']),(boot,boot),'the groups carry their own boot')
        r=self.tool('restore');self.assertEqual(r.returncode,0,r.stderr)
        self.assertEqual(self.cpus(),{u:'' for u in UNITS});self.assertFalse(self.intent.exists())
    def test_c5fix_400_a_second_signal_during_the_rollback_leaves_the_unreaped_group_in_the_intent(self):
        # C5FIX-400: the group not reaped is written into the intent before the rollback starts: a second signal that
        # ends the tool during its rollback (default action there) still leaves a later restore waiting for that group.
        (self.state/'fork').write_text('');(self.state/'hang-session-3.scope').write_text('5')
        p=self.tool('apply',wait=False,driver=True,env=dict(os.environ,GROUP_S='1'))
        self.addCleanup(lambda:p.poll() is None and (p.kill(),p.wait()))
        end=time.monotonic()+30
        while not any(x.startswith('hang ') for x in self.sets()):
            self.assertLess(time.monotonic(),end,'the set never started');time.sleep(0.05)
        p.send_signal(signal.SIGTERM)
        while not any(x.startswith("set session-c1.scope '' ") for x in self.sets()):
            self.assertLess(time.monotonic(),end,'the rollback never started');time.sleep(0.02)
        p.send_signal(signal.SIGTERM);_,err=p.communicate(timeout=60)
        self.assertEqual(p.returncode,-signal.SIGTERM,err)
        intent=json.loads(self.intent.read_text())
        self.assertTrue(intent.get('unreaped_groups'),f'a later restore would not wait for the group: {intent} {err}')
        applied=lambda:self.applied.read_text().splitlines() if self.applied.exists() else []  # noqa: E731
        while "session-3.scope '4-11'" not in applied():
            self.assertLess(time.monotonic(),end+10,'the late set never landed');time.sleep(0.05)
        r=self.tool('restore');self.assertEqual(r.returncode,0,r.stderr)
        self.assertEqual(self.cpus(),{u:'' for u in UNITS});self.assertFalse(self.intent.exists())
    def test_c5fix_403_status_fails_and_names_the_unit_whose_show_failed(self):
        # C5FIX-403: a show that fails is no evidence of an unrestricted unit: status exits non-zero and names it.
        (self.state/'showfail-system.slice').write_text('')
        s=self.tool('status');self.assertNotEqual(s.returncode,0,s.stderr);self.assertIn('system.slice',s.stderr)
        self.assertIn('not readable',s.stderr)
    def test_c5fix_450_a_restriction_that_leaves_out_any_measured_cpu_is_a_leftover(self):
        # C5FIX-450: AllowedCPUs 2-11 with measured CPUs 0-3 (an earlier apply with --cpus 0,1 whose intent was lost)
        # leaves out CPUs 0 and 1: status reports it (3) and apply refuses instead of recording it as the prior value.
        (self.state/'system.slice').write_text('2-11')
        s=self.tool('status');self.assertEqual(s.returncode,3,s.stderr);self.assertIn('system.slice',s.stderr)
        r=self.tool('apply');self.assertEqual(r.returncode,1,r.stderr);self.assertIn('system.slice',r.stderr)
        self.assertEqual(self.sets(),[]);self.assertFalse(self.intent.exists())
        (self.state/'system.slice').write_text('0-11')
        self.assertEqual(self.tool('status').returncode,0,'a value that keeps every measured CPU is not a leftover')
    def test_c5fix_450_an_unreadable_intent_file_is_a_clear_refusal_without_a_traceback(self):
        # C5FIX-450: an intent file that cannot be read leaves the prior values unknown: every subcommand says so, how to
        # recover by hand, and exits 1, with no traceback and nothing set.
        self.intent.parent.mkdir(parents=True);self.intent.write_text('{"units": [')
        for op in ('status','apply','restore'):
            with self.subTest(op=op):
                r=self.tool(op);self.assertEqual(r.returncode,1,r.stderr)
                self.assertNotIn('Traceback',r.stderr);self.assertIn(str(self.intent),r.stderr)
                self.assertIn('by hand',r.stderr)
        self.assertEqual(self.sets(),[]);self.assertTrue(self.intent.exists(),'the unreadable intent is kept')

if __name__=='__main__':
    unittest.main()
