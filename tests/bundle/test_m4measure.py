"""scripts/product/m4measure: the M4 measurement wrapper, guardian, admission and merge (CR-028 §5.1, D4, C1, C5).

Every lock here is a fixture pair under a temporary directory (the component seam); no test takes the machine's
development test slot or the D4 measurement lock. Synthetic fixtures, never measurement evidence."""
import fcntl,json,os,signal,subprocess,sys,tempfile,time,unittest
from pathlib import Path
from helpers import ROOT

PKG=ROOT/'scripts/product/m4measure'
sys.path.insert(0,str(PKG))
import locks  # noqa: E402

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
    def test_no_policy_means_not_a_measurement_host(self):
        self.ls.conf.unlink()
        self.assertEqual(locks.check_facility(self.ls)['registered'],False)
    def test_the_fixture_seam_cannot_name_the_machine_locks(self):
        with self.assertRaises(ValueError):locks.LockSet.fixture(Path(locks.MACHINE_SLOT).parent)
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

if __name__=='__main__':unittest.main()
