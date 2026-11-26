"""scripts/product/m4measure: the M4 measurement wrapper, guardian, admission and merge (CR-028 §5.1, D4, C1, C5).

Every lock here is a fixture pair under a temporary directory (the component seam); no test takes the machine's
development test slot or the D4 measurement lock. Synthetic fixtures, never measurement evidence."""
import fcntl,json,os,signal,subprocess,sys,tempfile,time,unittest
from pathlib import Path
from helpers import ROOT

PKG=ROOT/'scripts/product/m4measure'
sys.path.insert(0,str(PKG))
import admission, locks, phases  # noqa: E402

CLI=[sys.executable,str(PKG)]

def tmpdir(test):
    d=tempfile.TemporaryDirectory(prefix='m4t03-sA-');test.addCleanup(d.cleanup);return Path(d.name)

class Facility(unittest.TestCase):
    """The D4 lock registration (Q3, Q4): tmpfiles policy, owner/mode and one inode per boot_id."""
    def setUp(self):
        self.dir=tmpdir(self);self.ls=locks.LockSet.fixture(self.dir);locks.fixture_init(self.ls)
    def test_registered_lock_is_recorded_once_per_boot(self):
        first=locks.check_facility(self.ls)
        self.assertTrue(first['registered']);self.assertEqual(first['registration'],'new')
        again=locks.check_facility(self.ls)
        self.assertEqual(again['registration'],'match');self.assertEqual(again['lock']['ino'],first['lock']['ino'])
        rows=[json.loads(l) for l in self.ls.registry.read_text().splitlines()]
        self.assertEqual(len(rows),1);self.assertEqual(rows[0]['boot_id'],locks.boot_id())
    def test_another_inode_in_the_same_boot_is_a_facility_failure(self):
        locks.check_facility(self.ls)
        self.ls.measure.unlink();self.ls.measure.write_text('');os.chmod(self.ls.measure,0o664)
        with self.assertRaisesRegex(locks.FacilityError,'inode'):locks.check_facility(self.ls)
    def test_a_missing_lock_on_a_registered_host_fails_and_is_never_created(self):
        self.ls.measure.unlink()
        with self.assertRaisesRegex(locks.FacilityError,'missing'):locks.check_facility(self.ls)
        self.assertFalse(self.ls.measure.exists())
    def test_wrong_mode_or_a_symlink_fails(self):
        os.chmod(self.ls.measure,0o666)
        with self.assertRaisesRegex(locks.FacilityError,'mode'):locks.check_facility(self.ls)
        os.chmod(self.ls.measure,0o664);target=self.dir/'other';target.write_text('');self.ls.measure.unlink()
        self.ls.measure.symlink_to(target)
        with self.assertRaisesRegex(locks.FacilityError,'regular file'):locks.check_facility(self.ls)
    def test_the_policy_names_the_slot_and_registry(self):
        self.assertEqual(locks.topology(self.ls.conf),{'slot':str(self.ls.slot),'registry':str(self.ls.registry)})
        self.ls.conf.write_text(f'f {self.ls.measure} 0664 {__import__("pwd").getpwuid(os.getuid()).pw_name} {__import__("grp").getgrgid(os.getgid()).gr_name} -\n')
        no_topology=locks.LockSet(None,self.ls.measure,self.ls.conf,None,True)
        with self.assertRaisesRegex(locks.FacilityError,'does not name the slot'):locks.check_facility(no_topology)
    def test_no_policy_means_not_a_measurement_host(self):
        self.ls.conf.unlink()
        self.assertEqual(locks.check_facility(self.ls)['registered'],False)
    def test_the_facility_command_reports_and_fails_closed(self):
        r=subprocess.run(CLI+['facility','--fixture-locks',str(self.dir)],capture_output=True,text=True)
        self.assertEqual(r.returncode,0,r.stderr);self.assertEqual(json.loads(r.stdout)['registration'],'new')
        self.ls.measure.unlink()
        r=subprocess.run(CLI+['facility','--fixture-locks',str(self.dir)],capture_output=True,text=True)
        self.assertEqual(r.returncode,1);self.assertIn('missing',r.stderr)
    def test_malformed_policy_or_registry_lines_are_facility_failures(self):
        # M4T03A-007: a broken registration is a FAIL with a reason, never a traceback.
        user=__import__('pwd').getpwuid(os.getuid()).pw_name;group=__import__('grp').getgrgid(os.getgid()).gr_name
        top=f'{locks.TOPOLOGY}slot={self.ls.slot} registry={self.ls.registry}\n'
        for line in (f'f {self.ls.measure} 0664 no-such-user-m4t03 {group} -',f'f {self.ls.measure} 06x4 {user} {group} -',
                     f'f {self.ls.measure} 0664 {user} no-such-group-m4t03 -'):
            with self.subTest(line=line):
                self.ls.conf.write_text(top+line+'\n')
                with self.assertRaises(locks.FacilityError):locks.check_facility(self.ls)
        locks.fixture_init(self.ls)
        for row in ('{"boot_id": "x", "path"','{"boot_id": "%s", "path": "%s"}'%(locks.boot_id(),self.ls.measure),'[1]'):
            with self.subTest(row=row):
                self.ls.registry.write_text(row+'\n')
                with self.assertRaises(locks.FacilityError):locks.check_facility(self.ls)
        r=subprocess.run(CLI+['facility','--fixture-locks',str(self.dir)],capture_output=True,text=True)
        self.assertEqual(r.returncode,1);self.assertIn('FAIL: measurement facility',r.stderr);self.assertNotIn('Traceback',r.stderr)
    def test_the_fixture_seam_cannot_name_the_machine_locks(self):
        with self.assertRaises(ValueError):locks.LockSet.fixture(Path(locks.MACHINE_MEASURE).parent)
        self.assertTrue(locks.LockSet.machine().gate);self.assertFalse(self.ls.gate)

class Admission(unittest.TestCase):
    """Slot first, then the D4 lock, both within one wait budget (C1); a busy pair is MEASUREMENT_BUSY."""
    def setUp(self):
        self.dir=tmpdir(self);self.ls=locks.LockSet.fixture(self.dir);locks.fixture_init(self.ls)
    def hold(self,path,mode=fcntl.LOCK_EX):
        fd=os.open(path,os.O_RDONLY|os.O_CLOEXEC);fcntl.flock(fd,mode);self.addCleanup(os.close,fd);return fd
    def test_both_free_are_taken_in_order(self):
        held=locks.acquire_exclusive(self.ls,cap=2.0)
        self.addCleanup(held.close)
        self.assertEqual([r['lock'] for r in held.records],['slot','measure'])
        self.assertLessEqual(held.records[0]['acquired_mono'],held.records[1]['requested_mono'])
        for fd,path in ((held.slot_fd,self.ls.slot),(held.measure_fd,self.ls.measure)):
            self.assertTrue(locks.holds_lock(os.getpid(),path,write=True),path)
    def test_a_held_slot_is_busy_and_the_d4_lock_is_never_requested(self):
        self.hold(self.ls.slot);t=time.monotonic()
        with self.assertRaises(locks.Busy) as c:locks.acquire_exclusive(self.ls,cap=0.4)
        self.assertLess(time.monotonic()-t,2.0)
        self.assertEqual([r['lock'] for r in c.exception.records],['slot'])
        self.assertIsNone(c.exception.records[0]['acquired_mono'])
    def test_a_shared_holder_of_the_d4_lock_is_busy_within_the_same_budget(self):
        self.hold(self.ls.measure,fcntl.LOCK_SH)
        with self.assertRaises(locks.Busy) as c:locks.acquire_exclusive(self.ls,cap=0.4)
        recs=c.exception.records;self.assertEqual([r['lock'] for r in recs],['slot','measure'])
        self.assertLessEqual(sum(r['waited_s'] for r in recs),0.4+0.2)
        # The slot taken first is released again with the failure.
        fd=os.open(self.ls.slot,os.O_RDONLY);self.addCleanup(os.close,fd);fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB)
    def test_a_lock_inode_that_changed_after_the_check_is_a_facility_failure(self):
        # M4T03A-006: the inode opened is compared with the one the registration check saw; both locks go again.
        st=os.stat(self.ls.measure)
        with self.assertRaisesRegex(locks.FacilityError,'changed'):
            locks.acquire_exclusive(self.ls,cap=2.0,expect={'dev':st.st_dev,'ino':st.st_ino+1})
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))
    def test_the_machine_budget_cannot_be_lowered(self):
        with self.assertRaises(ValueError):locks.wait_cap(locks.LockSet.machine(),3.0)
        self.assertEqual(locks.wait_cap(locks.LockSet.machine(),None),30.0)
        self.assertEqual(locks.wait_cap(self.ls,3.0),3.0)

class Inheritance(unittest.TestCase):
    """HOH_M4_LOCKS alone proves nothing: the holder must be an ancestor whose open file holds each lock's inode."""
    def setUp(self):
        self.dir=tmpdir(self);self.ls=locks.LockSet.fixture(self.dir);locks.fixture_init(self.ls)
        self.held=locks.acquire_exclusive(self.ls,cap=2.0);self.addCleanup(self.held.close)
    def verify_in_child(self,env):
        code='import sys,json;sys.path.insert(0,sys.argv[1]);import locks;print(json.dumps(locks.verify_inherited(dict(__import__("os").environ))))'
        return subprocess.run([sys.executable,'-c',code,str(PKG)],env=env,capture_output=True,text=True)
    def test_a_descendant_verifies_its_ancestors_locks(self):
        env=dict(os.environ,HOH_M4_LOCKS=locks.export_context(self.ls,self.held,'x1'))
        r=self.verify_in_child(env);self.assertEqual(r.returncode,0,r.stderr)
        out=json.loads(r.stdout);self.assertEqual(out['exec_id'],'x1');self.assertFalse(out['gate'])
    def test_a_wrong_inode_or_a_non_ancestor_fails_closed(self):
        ctx=json.loads(locks.export_context(self.ls,self.held,'x1'))
        bad=dict(ctx);bad['measure']=dict(ctx['measure'],ino=ctx['measure']['ino']+1)
        r=self.verify_in_child(dict(os.environ,HOH_M4_LOCKS=json.dumps(bad)))
        self.assertNotEqual(r.returncode,0);self.assertIn('inode',r.stderr)
        other=subprocess.Popen(['sleep','30']);self.addCleanup(other.wait);self.addCleanup(other.kill)
        bad=dict(ctx);bad['owner']={'pid':other.pid,'start':locks.start_time(other.pid)}
        r=self.verify_in_child(dict(os.environ,HOH_M4_LOCKS=json.dumps(bad)))
        self.assertNotEqual(r.returncode,0);self.assertIn('ancestor',r.stderr)
    def test_an_owner_whose_files_do_not_hold_the_lock_fails(self):
        ctx=locks.export_context(self.ls,self.held,'x1');self.held.close()
        r=self.verify_in_child(dict(os.environ,HOH_M4_LOCKS=ctx))
        self.assertNotEqual(r.returncode,0);self.assertIn('does not hold',r.stderr)

    def test_an_ancestor_holding_only_a_shared_lock_is_not_the_exclusive_holder(self):
        # M4T03A-006: the holder's open file must hold each lock WRITE; a READ (shared) flock proves nothing.
        ctx=locks.export_context(self.ls,self.held,'x1');self.held.close()
        fds=[]
        for path in (self.ls.slot,self.ls.measure):
            fd=os.open(path,os.O_RDONLY|os.O_CLOEXEC);fcntl.flock(fd,fcntl.LOCK_SH);fds.append(fd);self.addCleanup(os.close,fd)
        self.assertTrue(locks.holds_lock(os.getpid(),self.ls.measure,write=False))
        r=self.verify_in_child(dict(os.environ,HOH_M4_LOCKS=ctx))
        self.assertNotEqual(r.returncode,0);self.assertIn('does not hold',r.stderr)

class Shared(unittest.TestCase):
    """Ordinary loads take the D4 lock shared (C1); no registration is a recorded no-op (Q4)."""
    def setUp(self):
        self.dir=tmpdir(self);self.ls=locks.LockSet.fixture(self.dir);locks.fixture_init(self.ls)
    def run_shared(self,*cmd,env=None):
        return subprocess.run(CLI+['shared','--fixture-locks',str(self.dir),'--',*cmd],capture_output=True,text=True,env=env,timeout=30)
    def test_the_command_runs_under_the_shared_lock(self):
        probe=('import fcntl,os,sys\nfd=os.open(sys.argv[1],os.O_RDONLY)\n'
               'try:fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB);print("free")\nexcept BlockingIOError:print("held")\n')
        r=self.run_shared(sys.executable,'-c',probe,str(self.ls.measure))
        self.assertEqual((r.returncode,r.stdout.strip()),(0,'held'),r.stderr)
    def test_an_ordinary_load_does_not_start_while_a_measurement_holds_the_lock(self):
        held=locks.acquire_exclusive(self.ls,cap=2.0);marker=self.dir/'started'
        p=subprocess.Popen(CLI+['shared','--fixture-locks',str(self.dir),'--','touch',str(marker)],stderr=subprocess.PIPE,text=True)
        time.sleep(1.5);self.assertFalse(marker.exists());self.assertIsNone(p.poll())
        held.close();_,err=p.communicate(timeout=10)
        self.assertEqual(p.returncode,0);self.assertTrue(marker.exists());self.assertIn('waiting for the shared measurement lock',err)
    def test_no_registration_runs_without_the_lock_and_says_so(self):
        self.ls.conf.unlink()
        r=self.run_shared(sys.executable,'-c','print("ran")')
        self.assertEqual((r.returncode,r.stdout.strip()),(0,'ran'));self.assertIn('not a measurement host',r.stderr)
    def test_inside_a_verified_exclusive_holder_no_shared_request_is_made(self):
        held=locks.acquire_exclusive(self.ls,cap=2.0);self.addCleanup(held.close)
        env=dict(os.environ,HOH_M4_LOCKS=locks.export_context(self.ls,held,'x2'))
        r=self.run_shared(sys.executable,'-c','print("ran")',env=env)
        self.assertEqual((r.returncode,r.stdout.strip()),(0,'ran'),r.stderr)
    def test_a_broken_inherited_context_fails_closed(self):
        env=dict(os.environ,HOH_M4_LOCKS='{"exec_id":"x"}')
        r=self.run_shared(sys.executable,'-c','print("ran")',env=env)
        self.assertEqual(r.returncode,1);self.assertNotIn('ran',r.stdout)
    def test_a_facility_failure_runs_nothing(self):
        self.ls.measure.unlink()
        r=self.run_shared(sys.executable,'-c','print("ran")')
        self.assertEqual(r.returncode,1);self.assertNotIn('ran',r.stdout);self.assertIn('FAIL',r.stderr)

def free(path):
    fd=os.open(path,os.O_RDONLY)
    try:fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB);return True
    except BlockingIOError:return False
    finally:os.close(fd)

def unit_state(unit):
    r=subprocess.run(['systemctl','--user','show',unit,'-p','ActiveState','--value'],capture_output=True,text=True)
    return r.stdout.strip()

@unittest.skipUnless(os.environ.get('XDG_RUNTIME_DIR') and Path(os.environ.get('XDG_RUNTIME_DIR',''),'systemd/private').exists() or os.environ.get('CI'),
                     'needs a systemd user manager (CI provides one: then this never skips)')
class Exclusive(unittest.TestCase):
    """The wrapper, its guardian service and the phase runner on a fixture lock pair (component seam)."""
    def setUp(self):
        self.dir=tmpdir(self);self.locks=self.dir/'locks';self.ls=locks.LockSet.fixture(self.locks);locks.fixture_init(self.ls)
        self.out=self.dir/'out'
    def wrap(self,*cmd,extra=(),timeout=120,wait=True):
        argv=CLI+['exclusive','--fixture-locks',str(self.locks),'--wait-cap','2','--out',str(self.out),*extra,'--',*cmd]
        if not wait:return subprocess.Popen(argv,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,start_new_session=True)
        return subprocess.run(argv,capture_output=True,text=True,timeout=timeout)
    def record(self,name='wrapper.json'):return json.loads((self.out/name).read_text())
    def test_a_workload_runs_inside_a_verified_context_and_the_guardian_proves_cleanup(self):
        probe=f'import subprocess,sys;sys.exit(subprocess.run([sys.executable,{str(PKG)!r},"verify-inherited"]).returncode)'
        r=self.wrap(sys.executable,'-c',probe)
        self.assertEqual(r.returncode,0,r.stderr+r.stdout)
        ctx=json.loads(r.stdout);self.assertFalse(ctx['gate']);self.assertIsNotNone(ctx['guardian'])
        rec=self.record();self.assertTrue(rec['proof_ok']);self.assertEqual(rec['reason'],'normal')
        unit=rec['guardian']['unit'];self.assertTrue(unit.startswith('hoh-m4-guardian-'))
        self.assertEqual(rec['guardian']['show']['RuntimeMaxUSec'],'1h')
        released=json.loads((self.out/'guardian/released.json').read_text())
        cleanup=json.loads((self.out/'guardian/cleanup.json').read_text());self.assertTrue(cleanup['ok'])
        self.assertLessEqual(cleanup['finished']['mono'],released['released']['mono'])
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))
        end=time.monotonic()+10
        while unit_state(unit) not in ('inactive','') and time.monotonic()<end:time.sleep(0.1)
        self.assertIn(unit_state(unit),('inactive',''))
    def test_the_guardian_samples_noise_once_a_second_and_answers_its_verdict(self):
        r=self.wrap('bash','-c',f'sleep 2.5; {sys.executable} {PKG} verdict; echo verdict-exit=$?')
        self.assertEqual(r.returncode,0,r.stderr)
        reply=json.loads(r.stdout.splitlines()[0]);v=reply['verdict']
        self.assertIn(v['status'],('OK','NOISE'));self.assertGreaterEqual(v['windows'],2)
        self.assertNotIn('observation_gap',v['classes']);self.assertNotIn('lock_coverage_unverifiable',v['classes'])
        self.assertIn(f'verdict-exit={78 if v["status"]=="NOISE" else 0}',r.stdout)
        rows=(self.out/'guardian/noise-samples.jsonl').read_text().splitlines();self.assertGreaterEqual(len(rows),2)
    def test_busy_locks_start_nothing_and_exit_78(self):
        fd=os.open(self.ls.slot,os.O_RDONLY);self.addCleanup(os.close,fd);fcntl.flock(fd,fcntl.LOCK_EX)
        marker=self.dir/'started';t=time.monotonic()
        r=self.wrap('touch',str(marker))
        self.assertEqual(r.returncode,78,r.stderr);self.assertIn('MEASUREMENT_BUSY',r.stderr)
        self.assertFalse(marker.exists());self.assertLess(time.monotonic()-t,10)
        rec=self.record();self.assertEqual((rec['reason'],rec['load_started']),('MEASUREMENT_BUSY',0))
        self.assertLessEqual(rec['waited_s'],2.5)
    def test_machine_locks_refuse_the_fixture_seams(self):
        r=subprocess.run(CLI+['exclusive','--out',str(self.out),'--wait-cap','3','--','true'],capture_output=True,text=True)
        self.assertEqual(r.returncode,64,r.stderr)
        r=subprocess.run(CLI+['exclusive','--out',str(self.dir/'o2'),'--barrier',str(self.dir/'b'),'--','true'],capture_output=True,text=True)
        self.assertEqual(r.returncode,64,r.stderr)
    def test_formal_without_frozen_phase_limits_refuses_before_the_guardian(self):
        env=self.dir/'environment.json';env.write_text(json.dumps({'mode':'fixture'}))
        marker=self.dir/'started'
        r=self.wrap('touch',str(marker),extra=['--formal','--environment',str(env)])
        self.assertEqual(r.returncode,1,r.stderr);self.assertIn('phase_limits missing',r.stderr)
        self.assertFalse(marker.exists());self.assertNotIn('guardian',self.record())
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))
    def test_a_phase_over_its_limit_is_phase_timeout_and_later_phases_are_refused(self):
        limits=json.dumps({'debug_integration':1,'release_build':1,'fixture_build':1,'backfill':1,'measure':1})
        script=(f'{sys.executable} {PKG} phase measure --dry-run-limits {limits!r} -- sleep 30; echo first=$?; '
                f'{sys.executable} {PKG} phase backfill --dry-run-limits {limits!r} -- true; echo second=$?')
        t=time.monotonic();r=self.wrap('bash','-c',script)
        self.assertLess(time.monotonic()-t,40)
        self.assertIn('first=1',r.stdout);self.assertIn('second=1',r.stdout);self.assertIn('PHASE_TIMEOUT',r.stderr)
        rec=json.loads((self.out/'m4/phases/measure.json').read_text())
        self.assertEqual((rec['reason'],rec['phase'],rec['limit_seconds']),('PHASE_TIMEOUT','measure',1))
        self.assertGreaterEqual(rec['elapsed_seconds'],1);self.assertFalse(rec['formal'])
        self.assertEqual(json.loads((self.out/'m4/phases/backfill.json').read_text())['reason'],'PHASE_REFUSED')
        self.assertNotEqual(r.returncode,0);self.assertTrue(self.record()['cleanup']['timeouts'])
    def test_the_guardian_enforces_the_limit_of_a_phase_whose_runner_died(self):
        limits=json.dumps({'debug_integration':1,'release_build':1,'fixture_build':1,'backfill':1,'measure':1})
        marker=self.dir/'sleeper'
        script=(f'{sys.executable} {PKG} phase measure --dry-run-limits {limits!r} -- bash -c "echo \\$\\$ > {marker}; exec sleep 60" & '
                f'pr=$!; while [ ! -s {marker} ]; do sleep 0.05; done; sleep 0.3; kill -9 $pr; sleep 9; echo workload-done')
        r=self.wrap('bash','-c',script)
        self.assertIn('workload-done',r.stdout,r.stderr)
        rec=self.record();self.assertTrue(rec['proof_ok'],rec);self.assertNotEqual(r.returncode,0)
        t=rec['cleanup']['timeouts'][0];self.assertEqual((t['phase'],t['by'],t['limit_seconds']),('measure','guardian',1))
        events=[json.loads(l) for l in (self.out/'guardian/guardian.jsonl').read_text().splitlines()]
        kinds=[e['event'] for e in events]
        self.assertLess(kinds.index('phase_timeout'),kinds.index('locks_released'))
        self.assertEqual([e['reason'] for e in events if e['event']=='cleanup_triggered'],['phase_timeout'])
        pid=int(marker.read_text());self.assertFalse(Path(f'/proc/{pid}').exists() and locks.start_time(pid))
    def test_a_killed_runner_is_cleaned_up_by_the_guardian_before_the_locks_are_free(self):
        ready=self.dir/'ready'
        script=f'{sys.executable} {PKG} outer-scope --name hoh-m4-manager-$HOH_M4_EXEC_ID --ready {ready} -- sleep 600'
        p=self.wrap('bash','-c',script,wait=False);self.addCleanup(lambda:p.poll() is None and p.kill())
        end=time.monotonic()+30
        while not ready.exists():
            self.assertLess(time.monotonic(),end,'workload never got ready');self.assertIsNone(p.poll());time.sleep(0.1)
        man=json.loads((self.out/'guardian/manifest.json').read_text())['manifest']
        scope=man['scopes'][0];self.assertTrue(scope['cgroup'].endswith('/'+scope['name']),scope)
        self.assertFalse(free(self.ls.slot))
        wrapper_pid=p.pid;os.killpg(wrapper_pid,signal.SIGKILL);p.wait()
        killed=time.monotonic()
        # the workload's own session too: the whole run_check group
        for pr in man['processes']:
            try:os.killpg(pr['pid'],signal.SIGKILL)
            except ProcessLookupError:pass
        while not free(self.ls.measure):
            self.assertLess(time.monotonic()-killed,35,'locks still held 35 s after the kill');time.sleep(0.1)
        cleanup=json.loads((self.out/'guardian/cleanup.json').read_text())
        self.assertTrue(cleanup['ok'],cleanup);self.assertEqual(cleanup['trigger']['reason'],'runner_died')
        self.assertLessEqual(cleanup['proof_s'],30)
        self.assertIn(cleanup['steps']['scopes'][0]['result'],('removed','empty'))
        self.assertFalse(Path('/sys/fs/cgroup',scope['cgroup'].lstrip('/')).exists())

class Limits(unittest.TestCase):
    """C5: five positive integer limits, sum <= 3000, fixture_build/backfill <= 600; nothing prefilled."""
    ok={'debug_integration':900,'release_build':600,'fixture_build':600,'backfill':600,'measure':300}
    def test_valid_limits(self):self.assertEqual(phases.validate(dict(self.ok)),self.ok)
    def test_missing_extra_and_bad_values(self):
        for bad in (None,{},{**self.ok,'extra':1},{k:v for k,v in self.ok.items() if k!='measure'},
                    {**self.ok,'measure':0},{**self.ok,'measure':True},{**self.ok,'measure':1.5},
                    {**self.ok,'backfill':601},{**self.ok,'fixture_build':601},{**self.ok,'debug_integration':901}):
            with self.assertRaises(phases.LimitsError,msg=bad):phases.validate(bad)
    def test_the_repository_environment_has_no_prefilled_limits(self):
        env=ROOT/'.hoh-dev/environment.json'
        if env.exists():
            ref=json.loads(env.read_text()).get('m4_reference') or {}
            self.assertNotIn('phase_limits',ref)
    def test_a_phase_outside_a_wrapper_is_lock_coverage_noise(self):
        d=tmpdir(self);env=dict(os.environ,HOH_EVIDENCE_DIR=str(d));env.pop('HOH_M4_LOCKS',None)
        r=subprocess.run(CLI+['phase','measure','--','true'],capture_output=True,text=True,env=env)
        self.assertEqual(r.returncode,78,r.stderr)
        rec=json.loads((d/'m4/phases/measure.json').read_text())
        self.assertEqual((rec['reason'],rec['classes']),('MEASUREMENT_NOISE',['lock_coverage_unverifiable']))

def window(mono,tasks=(),cover=True):return {'mono':mono,'wall':mono,'lock_coverage':cover,'tasks':list(tasks)}
TREE={'tree_cgroups':['/user.slice/m/hoh-m4-manager-x.scope'],'declared_cgroups':['/system.slice/systemd-journald.service']}
KERNEL={'pid':2,'tid':2,'start':'0','comm':'kworker/0:1','cgroup':'/','kthread':True,'runner_descendant':False}
OURS={'pid':10,'tid':10,'start':'5','comm':'hoh','cgroup':'/user.slice/m/hoh-m4-manager-x.scope/h/x','kthread':False,'runner_descendant':False}
CHILD={'pid':11,'tid':11,'start':'6','comm':'cargo','cgroup':'/user.slice/session-1.scope','kthread':False,'runner_descendant':True}
JOURNAL={'pid':12,'tid':12,'start':'1','comm':'systemd-journal','cgroup':'/system.slice/systemd-journald.service','kthread':False,'runner_descendant':False}
STRANGER={'pid':99,'tid':99,'start':'7','comm':'rustc','cgroup':'/user.slice/other.scope','kthread':False,'runner_descendant':False}

class Noise(unittest.TestCase):
    """The admission component: three noise classes, never the product's own load (M4A-1502 NOISE)."""
    def test_allowed_tasks_are_not_noise(self):
        v=admission.evaluate([window(1.0,[KERNEL,OURS,CHILD,JOURNAL]),window(2.0),window(3.0)],0.5,3.5,TREE)
        self.assertEqual((v['status'],v['classes']),('OK',[]))
    def test_each_class_alone_is_noise(self):
        cases={'unregistered_workload':([window(1.0,[STRANGER]),window(2.0)],0.5,2.5),
               'observation_gap':([window(1.0),window(3.5)],0.5,4.0),
               'lock_coverage_unverifiable':([window(1.0),window(2.0,cover=False)],0.5,2.5)}
        for cls,(ws,a,b) in cases.items():
            v=admission.evaluate(ws,a,b,TREE)
            self.assertEqual((v['status'],v['reason'],v['classes']),('NOISE','MEASUREMENT_NOISE',[cls]),cls)
    def test_no_window_at_all_is_a_gap(self):
        self.assertEqual(admission.evaluate([],0.0,2.5,TREE)['classes'],['observation_gap'])
    def test_merge_skips_affected_rows_keeps_fail_and_unaffected(self):
        rows=[{'schema_version':'1.0','test_id':'TEST-064-01','name':'a','status':'PASS'},
              {'schema_version':'1.0','test_id':'TEST-064-02','name':'b','status':'FAIL'},
              {'schema_version':'1.0','test_id':'TEST-010-01','name':'c','status':'PASS'}]
        noise={'status':'NOISE','classes':['observation_gap']}
        out,code=admission.merge(rows,['TEST-064-01','TEST-064-02','TEST-064-05'],verdict=noise)
        by={r['test_id']:r for r in out}
        self.assertEqual(by['TEST-064-01']['status'],'SKIPPED');self.assertEqual(json.loads(by['TEST-064-01']['detail'])['reason'],'MEASUREMENT_NOISE')
        self.assertEqual(by['TEST-064-02']['status'],'FAIL');self.assertEqual(by['TEST-010-01']['status'],'PASS')
        self.assertEqual(by['TEST-064-05']['status'],'SKIPPED');self.assertEqual(code,1)
        out,code=admission.merge(rows[:1],['TEST-064-01'],verdict=noise);self.assertEqual((out[0]['status'],code),('SKIPPED',78))
    def test_a_product_overrun_in_a_quiet_window_stays_fail(self):
        rows=[{'schema_version':'1.0','test_id':'TEST-064-02','name':'rss','status':'FAIL'}]
        v=admission.evaluate([window(1.0,[OURS]),window(2.0,[OURS])],0.5,2.5,TREE)
        out,code=admission.merge(rows,['TEST-064-02'],verdict=v);self.assertEqual((v['status'],out[0]['status'],code),('OK','FAIL',1))
    def test_busy_writes_skipped_rows_for_tests_that_never_ran(self):
        out,code=admission.merge([],['TEST-064-01'],busy={'waited_s':30.0})
        self.assertEqual((out[0]['status'],json.loads(out[0]['detail'])['reason'],code),('SKIPPED','MEASUREMENT_BUSY',78))
    def test_admit_cli_runs_the_same_component(self):
        d=tmpdir(self);(d/'w.jsonl').write_text(json.dumps(window(1.0,[STRANGER]))+'\n'+json.dumps(window(2.0))+'\n')
        (d/'tree.json').write_text(json.dumps(TREE));(d/'rows.jsonl').write_text(json.dumps({'schema_version':'1.0','test_id':'TEST-064-01','name':'a','status':'PASS'})+'\n')
        r=subprocess.run(CLI+['admit','--windows',str(d/'w.jsonl'),'--start','0.5','--end','2.5','--tree',str(d/'tree.json'),
                              '--rows',str(d/'rows.jsonl'),'--affected','TEST-064-01','--out',str(d/'o')],capture_output=True,text=True)
        self.assertEqual(r.returncode,78,r.stderr)
        self.assertEqual(json.loads((d/'o/verdict.json').read_text())['classes'],['unregistered_workload'])
        self.assertEqual(json.loads((d/'o/rows.jsonl').read_text().splitlines()[0])['status'],'SKIPPED')
    def test_the_sampler_sees_a_runnable_child_as_measurement_and_a_stranger_as_unregistered(self):
        cpu=sorted(os.sched_getaffinity(0))[0]
        spin=subprocess.Popen([sys.executable,'-c',f'import os;os.sched_setaffinity(0,{{{cpu}}})\nwhile True:pass'])
        self.addCleanup(spin.wait);self.addCleanup(spin.kill)
        me=(os.getpid(),locks.start_time(os.getpid()));seen=None;end=time.monotonic()+10
        while seen is None and time.monotonic()<end:
            w=admission.sample({cpu},me,True);seen=next((t for t in w['tasks'] if t['pid']==spin.pid),None)
        self.assertIsNotNone(seen,'the spinner was never sampled runnable')
        self.assertEqual(admission.classify(seen,{'tree_cgroups':[]}),'measurement')
        self.assertEqual(admission.classify(dict(seen,runner_descendant=False),{'tree_cgroups':[]}),'unregistered')

class Collect(unittest.TestCase):
    """Each subcase writes its own record; the EXIT collector merges them with relative paths and sha256 (M4A-1502)."""
    def test_subrecords_merge_with_verified_digests(self):
        ev=tmpdir(self);raw=ev/'m4/busy';raw.mkdir(parents=True);(raw/'stdout.log').write_text('x\n')
        inp=ev/'in.json';inp.write_text(json.dumps({'mode':'component','gate':False,'result':'PASS'}))
        env=dict(os.environ,HOH_EVIDENCE_DIR=str(ev))
        r=subprocess.run(CLI+['subrecord','--name','busy','--record',str(inp),'--raw',str(raw/'stdout.log')],env=env,capture_output=True,text=True)
        self.assertEqual(r.returncode,0,r.stderr)
        r=subprocess.run(CLI+['collect','--evidence',str(ev)],capture_output=True,text=True);self.assertEqual(r.returncode,0,r.stderr)
        m=json.loads((ev/'m4-measurements.json').read_text())
        f=m['subcases']['busy']['files'][0];self.assertEqual(f['path'],'m4/busy/stdout.log');self.assertEqual(len(f['sha256']),64)
        self.assertEqual(m['subcases']['busy']['record']['gate'],False)
        r=subprocess.run(CLI+['collect','--evidence',str(ev)],capture_output=True,text=True);self.assertEqual(r.returncode,1)
    def test_a_file_outside_the_evidence_dir_or_a_changed_file_is_refused(self):
        ev=tmpdir(self);other=tmpdir(self);(other/'x').write_text('x');inp=ev/'in.json';inp.write_text('{}')
        env=dict(os.environ,HOH_EVIDENCE_DIR=str(ev))
        r=subprocess.run(CLI+['subrecord','--name','busy','--record',str(inp),'--raw',str(other/'x')],env=env,capture_output=True,text=True)
        self.assertEqual(r.returncode,1)
        raw=ev/'m4/noise';raw.mkdir(parents=True);(raw/'a').write_text('a')
        subprocess.run(CLI+['subrecord','--name','noise','--record',str(inp),'--raw',str(raw/'a')],env=env,check=True,capture_output=True)
        (raw/'a').write_text('changed')
        r=subprocess.run(CLI+['collect','--evidence',str(ev)],capture_output=True,text=True)
        self.assertEqual(r.returncode,1);self.assertIn('sha256',r.stderr)

if __name__=='__main__':unittest.main()
