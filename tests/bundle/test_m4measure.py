"""scripts/product/m4measure: the M4 measurement wrapper, guardian, admission and merge (CR-028 §5.1, D4, C1, C5).

Every lock here is a fixture pair under a temporary directory (the component seam); no test takes the machine's
development test slot or the D4 measurement lock. Synthetic fixtures, never measurement evidence."""
import atexit,fcntl,json,os,re,shlex,shutil,signal,subprocess,sys,tempfile,threading,time,unittest
from pathlib import Path
from helpers import ROOT
from test_snapshot import sigkill_gone_ok

PKG=ROOT/'scripts/product/m4measure'
sys.path.insert(0,str(PKG))
import admission, child_poll, deadline, lifecycle, locks, phases, proc, release  # noqa: E402

CLI=[sys.executable,str(PKG)]

_SCRATCH_ROOT=ROOT/'target'/'m4tmp'
_SCRATCH_DIRS:list[Path]=[]
# LOW5-101: rmdir the repository root only when this process created it.
_SCRATCH_ROOT_OWNED=False

def _remove_scratch_root_if_owned():
    if not _SCRATCH_ROOT_OWNED:return
    try:_SCRATCH_ROOT.rmdir()
    except OSError:pass

def _cleanup_scratch():
    for path in reversed(list(_SCRATCH_DIRS)):
        shutil.rmtree(path,ignore_errors=True)
    _SCRATCH_DIRS.clear()
    _remove_scratch_root_if_owned()

atexit.register(_cleanup_scratch)
# An interrupted run leaves its scratch under target/m4tmp (removed with target), not in /tmp.

def _scratch_parent():
    # LEAD-LOW-4: honour caller's TMPDIR when set; otherwise keep m4t03-sA-* under the test's own gitignored root
    # (within the 107-byte AF_UNIX socket path limit) rather than leaving dirs in /tmp.
    caller=os.environ.get('TMPDIR')
    if caller:
        p=Path(caller)
        if p.is_dir():return p
    try:
        if len(str(_SCRATCH_ROOT/'m4t03-sA-12345678'/'g.sock'))<=100:
            global _SCRATCH_ROOT_OWNED
            try:_SCRATCH_ROOT.mkdir(parents=True,exist_ok=False)
            except FileExistsError:pass
            else:_SCRATCH_ROOT_OWNED=True
            if _SCRATCH_ROOT.is_dir():return _SCRATCH_ROOT
    except OSError:
        pass
    return None

def _register_scratch(test,path:Path)->Path:
    _SCRATCH_DIRS.append(path)
    def cleanup():
        shutil.rmtree(path,ignore_errors=True)
        if path in _SCRATCH_DIRS:_SCRATCH_DIRS.remove(path)
        if not _SCRATCH_DIRS:
            _remove_scratch_root_if_owned()
    test.addCleanup(cleanup)
    return path

def tmpdir(test):
    path=Path(tempfile.mkdtemp(prefix='m4t03-sA-',dir=_scratch_parent()))
    return _register_scratch(test,path)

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
        # M4T03A-600: an unlinked inode can be reused at once, so the registered file is kept (renamed) while the new one
        # is made, and the test first proves the identity really changed.
        old=os.stat(self.ls.measure);self.ls.measure.rename(self.dir/'registered-lock-kept')
        self.ls.measure.write_text('');os.chmod(self.ls.measure,0o664);new=os.stat(self.ls.measure)
        self.assertNotEqual((old.st_dev,old.st_ino),(new.st_dev,new.st_ino))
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
    def test_a_held_registry_is_a_bounded_wait(self):
        # M4T03F1-002: the registry's LOCK_EX wait ends at the caller's deadline, or REGISTRY_WAIT after the call, as a
        # FacilityError (RegistryBusy) that records the real wait; nothing is registered.
        from unittest import mock
        fd=os.open(self.ls.registry,os.O_RDWR|os.O_CREAT|os.O_CLOEXEC,0o644);self.addCleanup(os.close,fd)
        fcntl.flock(fd,fcntl.LOCK_EX)
        start=time.monotonic();deadline=start+0.3
        with self.assertRaises(locks.RegistryBusy) as c:locks.check_facility(self.ls,deadline=deadline)
        end=time.monotonic()
        self.assertLess(end-start,2.0);self.assertIsInstance(c.exception,locks.FacilityError)
        rec=c.exception.records[0];self.assertEqual((rec['lock'],rec['acquired_mono']),('registry',None))
        # FLAKE-57 / LOW23-R-100: the caller's clock stays (end-start >= 0.3). locks.py:164 stamps requested_mono
        # after inspect_facility, and Deadline.wait returns only once got.at > deadline, so the product record is
        # start <= requested_mono <= end and round(max(0, deadline-requested_mono), 3) <= waited_s <= round(end-requested_mono, 3).
        self.assertGreaterEqual(end-start,0.3)
        self.assertGreaterEqual(rec['requested_mono'],start);self.assertLessEqual(rec['requested_mono'],end)
        self.assertGreaterEqual(rec['waited_s'],round(max(0.0,deadline-rec['requested_mono']),3))
        self.assertLessEqual(rec['waited_s'],round(end-rec['requested_mono'],3))
        with mock.patch.object(locks,'REGISTRY_WAIT',0.3):
            seen={}
            real_deadline=locks.Deadline
            def spy(bound):
                seen['deadline']=bound
                return real_deadline(bound)
            t=time.monotonic()
            with mock.patch.object(locks,'Deadline',side_effect=spy):
                with self.assertRaises(locks.RegistryBusy) as c2:locks.check_facility(self.ls)
            end2=time.monotonic()
            self.assertLess(end2-t,2.0);self.assertGreaterEqual(end2-t,0.3)
            rec2=c2.exception.records[0];deadline2=seen['deadline']
            self.assertGreaterEqual(rec2['requested_mono'],t);self.assertLessEqual(rec2['requested_mono'],end2)
            self.assertGreaterEqual(rec2['waited_s'],round(max(0.0,deadline2-rec2['requested_mono']),3))
            self.assertLessEqual(rec2['waited_s'],round(end2-rec2['requested_mono'],3))
        self.assertEqual(self.ls.registry.read_text(),'')
        fcntl.flock(fd,fcntl.LOCK_UN)
        fac=locks.check_facility(self.ls,deadline=time.monotonic()+5)
        self.assertEqual((fac['registration'],fac['registry']['lock']),('new','registry'))
        self.assertLess(fac['registry']['waited_s'],5)
    def test_flake57_registry_wait_is_the_caller_clock(self):
        # FLAKE-57: locks.py:133 inspect_facility runs before locks.py:164 stamps requested_mono, so a deadline
        # the caller already chose can record waited_s under that budget (0.299 was observed against >= 0.3).
        # The sleep is that missing time, injected before the registry clock starts. The old assertion reads waited_s.
        from unittest import mock
        fd=os.open(self.ls.registry,os.O_RDWR|os.O_CREAT|os.O_CLOEXEC,0o644);self.addCleanup(os.close,fd)
        fcntl.flock(fd,fcntl.LOCK_EX)
        real=locks.inspect_facility
        def slow(ls):
            time.sleep(0.25)
            return real(ls)
        start=time.monotonic();deadline=start+0.3
        with mock.patch.object(locks,'inspect_facility',slow):
            with self.assertRaises(locks.RegistryBusy) as c:
                locks.check_facility(self.ls,deadline=deadline)
        end=time.monotonic()
        self.assertLess(end-start,2.0);self.assertIsInstance(c.exception,locks.FacilityError)
        rec=c.exception.records[0];self.assertEqual((rec['lock'],rec['acquired_mono']),('registry',None))
        # Caller clock stays >= 0.3, and the 0.25s inspect delay still shortens waited_s under 0.3.
        # The product record is bounded by requested_mono and this deadline (LOW23-R-100); waited_s = 0.0 fails it.
        self.assertGreaterEqual(end-start,0.3)
        self.assertLess(rec['waited_s'],0.3)
        self.assertGreaterEqual(rec['requested_mono'],start);self.assertLessEqual(rec['requested_mono'],end)
        self.assertGreaterEqual(rec['waited_s'],round(max(0.0,deadline-rec['requested_mono']),3))
        self.assertLessEqual(rec['waited_s'],round(end-rec['requested_mono'],3))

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
    def test_held_says_whether_the_caller_already_has_the_shared_lock(self):
        # M4T03A-210: the entry points' re-exec guard (scripts/product/m4shared.sh): 0 when the calling process holds the
        # measurement lock (or sits in a verified exclusive context, or the host registers none), 1 otherwise.
        held=[*CLI,'shared','--fixture-locks',str(self.dir),'--held']
        r=subprocess.run(held,capture_output=True,text=True,timeout=30);self.assertEqual(r.returncode,1,r.stderr)
        r=self.run_shared('bash','-c',' '.join(held)+'; exit $?');self.assertEqual(r.returncode,0,r.stderr)
        lock=locks.acquire_exclusive(self.ls,cap=2.0);self.addCleanup(lock.close)
        env=dict(os.environ,HOH_M4_LOCKS=locks.export_context(self.ls,lock,'x3'))
        r=subprocess.run(held,capture_output=True,text=True,timeout=30,env=env);self.assertEqual(r.returncode,0,r.stderr)
        r=subprocess.run(held,capture_output=True,text=True,timeout=30,env=dict(os.environ,HOH_M4_LOCKS='{"exec_id":"x"}'))
        self.assertEqual(r.returncode,1)
        lock.close();self.ls.conf.unlink()
        r=subprocess.run(held,capture_output=True,text=True,timeout=30);self.assertEqual(r.returncode,0,r.stderr)
        self.assertIn('not a measurement host',r.stderr)
        locks.fixture_init(self.ls);self.ls.measure.unlink()
        r=subprocess.run(held,capture_output=True,text=True,timeout=30);self.assertEqual(r.returncode,1);self.assertIn('FAIL',r.stderr)
    def test_an_entry_point_reruns_itself_once_under_the_real_package_and_its_second_check_is_held(self):
        # M4T03A-403: m4shared.sh with the real m4measure package (a shim only adds --fixture-locks): the first --held
        # is 1, the entry point runs itself again once under `shared`, where --held is 0, so its body runs once,
        # under the shared lock, with its arguments, and its exit code comes through; then the lock is free.
        product=self.dir/'repo/scripts/product';(product/'m4measure').mkdir(parents=True)
        shutil.copy(ROOT/'scripts/product/m4shared.sh',product/'m4shared.sh')
        calls,body,entry=self.dir/'calls',self.dir/'body',product/'entry.sh'
        (product/'m4measure/__main__.py').write_text(
            'import os,sys\ncalls=os.environ["M4_CALLS"]\n'
            'with open(calls,"a") as f:f.write(" ".join(sys.argv[1:])+"\\n")\n'
            'if len(open(calls).read().splitlines())>6:sys.exit(99)  # a re-exec loop ends here\n'
            'os.execv(sys.executable,[sys.executable,os.environ["M4_REAL"],sys.argv[1],"--fixture-locks",os.environ["M4_FIXTURE"],*sys.argv[2:]])\n')
        probe=('import fcntl,os,sys\nfd=os.open(sys.argv[1],os.O_RDONLY)\n'
               'try:fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB);print("free")\nexcept BlockingIOError:print("held")\n')
        entry.write_text('set -Eeuo pipefail\nsource "$(dirname -- "${BASH_SOURCE[0]}")/m4shared.sh"\n'
                         f'{shlex.quote(sys.executable)} -c {shlex.quote(probe)} {shlex.quote(str(self.ls.measure))} >> {shlex.quote(str(body))}\n'
                         f'echo "args $*" >> {shlex.quote(str(body))}\nexit 7\n')
        env=dict(os.environ,M4_CALLS=str(calls),M4_REAL=str(PKG),M4_FIXTURE=str(self.dir));env.pop('HOH_M4_LOCKS',None)
        r=subprocess.run(['bash',str(entry),'a b','c'],capture_output=True,text=True,env=env,timeout=60)
        self.assertEqual(calls.read_text().splitlines(),['shared --held',f'shared -- bash {entry} a b c','shared --held'],r.stderr)
        self.assertEqual(body.read_text().splitlines(),['held','args a b c'],r.stderr)
        self.assertEqual(r.returncode,7,r.stderr);self.assertTrue(free(self.ls.measure))
    def test_a_facility_failure_runs_nothing(self):
        self.ls.measure.unlink()
        r=self.run_shared(sys.executable,'-c','print("ran")')
        self.assertEqual(r.returncode,1);self.assertNotIn('ran',r.stdout);self.assertIn('FAIL',r.stderr)

def read_fifo_log(fifo,through,readers,read=os.read):
    """Return only the gated record; drain and retain later, ungated records as well.

    The guardian test retires this FIFO before opening it: future guardian opens use a new inode. EOF then means this
    writer is done, without a close/reopen race that could give its next write EPIPE. On a timeout/error retain the
    descriptor until the caller's writer cleanup has run; never close a reader underneath a partial write.
    """
    fd=os.open(fifo,os.O_RDONLY|os.O_NONBLOCK);readers.append(fd);got=b'';end=time.monotonic()+5
    while time.monotonic()<end:
        try:chunk=read(fd,1<<16)
        except BlockingIOError:time.sleep(0.01);continue
        if chunk:got+=chunk;through.append(chunk)
        elif got:
            os.close(fd);readers.remove(fd)
            if not got.endswith(b'\n'):raise AssertionError('guardian log ended mid-record')
            return got.split(b'\n',1)[0]  # only this open was blocked at the caller's registered() snapshot
        else:time.sleep(0.01)
    raise AssertionError('guardian log writer did not close within 5 s')

def retire_fifo(log,held):
    """Keep the blocked open's inode and put the next open behind a separate gate, before releasing this one."""
    held.unlink(missing_ok=True);os.link(log,held)
    # FLAKE24-R-002: a retire interrupted between its mkfifo and its replace left this name behind.
    fresh=held.with_suffix('.next');fresh.unlink(missing_ok=True);os.mkfifo(fresh);os.replace(fresh,log)

class FifoLogProtocol(unittest.TestCase):
    def test_flake24_a_reopened_writer_is_not_judged_against_the_first_open(self):
        # Synthetic writer, real FIFO and durable manifest: force the second open before the EOF read.
        d=tmpdir(self);fifo=d/'guardian.jsonl';os.mkfifo(fifo);man=d/'manifest.json'
        read_first=threading.Event();finished=threading.Event();errors=[];order=[]
        first={'event':'sample'}
        sight={'event':'scope_first_sight','cgroup':'/app.slice/run-flake24.scope','registered':True}
        def writer():
            try:
                proc.append_jsonl(fifo,first)
                if not read_first.wait(5):raise AssertionError('reader did not consume the first record')
                proc.write_json(man,{'registered':True});order.append('registration_durable')
                proc.append_jsonl(fifo,sight);order.append('sight_written')
            except BaseException as exc:errors.append(exc)
            finally:finished.set()
        thread=threading.Thread(target=writer);thread.start()
        def delayed_eof(fd,size):
            chunk=os.read(fd,size)
            if chunk and not read_first.is_set():
                read_first.set()
                self.assertTrue(finished.wait(5),'writer did not finish while the reader stayed open')
            return chunk
        wait_for(lambda:Path(f'/proc/self/task/{thread.native_id}/wchan').read_text().strip()=='wait_for_partner',
                 5,'the scripted writer blocked on its first open')
        through=[];readers=[];before=man.exists()
        self.addCleanup(lambda:[os.close(fd) for fd in readers])
        try:line=read_fifo_log(fifo,through,readers,read=delayed_eof)
        finally:thread.join(5)
        self.assertFalse(thread.is_alive());self.assertEqual(errors,[])
        self.assertFalse(before);self.assertTrue(json.loads(man.read_text())['registered'])
        self.assertEqual(order,['registration_durable','sight_written'])
        self.assertEqual([json.loads(x) for x in b''.join(through).splitlines()],[first,sight])
        rows=[json.loads(x) for x in line.splitlines()]
        self.assertFalse(any(r.get('event')=='scope_first_sight' and r.get('registered') for r in rows),
                         'FLAKE-24: judged a later open against registered=False; evidence: '+
                         json.dumps({'writer_order':order,'durable_manifest':json.loads(man.read_text()),'received':rows}))

    def test_flake24_a_fragmented_record_is_drained_before_the_reader_closes(self):
        d=tmpdir(self);fifo=d/'guardian.jsonl';held=d/'held.fifo';os.mkfifo(fifo)
        payload=(json.dumps({'event':'sample','padding':'甲'*70000},ensure_ascii=False)+'\n').encode()
        next_line=b'{"event":"next"}\n';errors=[];second=threading.Event()
        def writer():
            try:
                with fifo.open('wb',buffering=0) as f:
                    for offset in range(0,len(payload),97):f.write(payload[offset:offset+97])
                with fifo.open('wb',buffering=0) as f:second.set();f.write(next_line)
            except BaseException as exc:errors.append(exc)
        through=[];readers=[]
        # FLAKE24-R-001: on a failure the readers close only after the writer is released and joined (cleanups run
        # last in, first out); a writer left blocked in open() or write() would otherwise keep the run from exiting.
        self.addCleanup(lambda:[os.close(fd) for fd in readers])
        thread=threading.Thread(target=writer,daemon=True);thread.start()
        def release():
            end=time.monotonic()+5
            while thread.is_alive() and time.monotonic()<end:
                for fd in readers:
                    try:os.read(fd,1<<16)  # drain a write the reader holds back
                    except OSError:pass
                for path in (fifo,held):  # a reader's open completes a blocked open; the write then fails with EPIPE
                    try:os.close(os.open(path,os.O_RDONLY|os.O_NONBLOCK))
                    except OSError:pass
                thread.join(0.05)
            self.assertFalse(thread.is_alive(),'the scripted writer did not end')
        self.addCleanup(release)
        def blocked():
            try:return Path(f'/proc/self/task/{thread.native_id}/wchan').read_text().strip()=='wait_for_partner'
            except OSError:return False  # the thread has ended: it is not blocked
        seen=[]
        def barrier(fd,size):
            # At the first open's EOF, with this reader still open, the writer's next open must wait for a reader of its
            # own (the fresh FIFO retire_fifo put in place): it may not open on this one.
            chunk=os.read(fd,size)
            if chunk:seen.append(len(chunk))
            elif seen:
                wait_for(lambda:blocked() or second.is_set() or not thread.is_alive(),5,'the scripted writer reached its next open')
                self.assertFalse(second.is_set(),'FLAKE-24: the next open reached the reader of the first open')
            return chunk
        # Both opens must wait for their own reader; in particular the second cannot start a write as the first closes.
        wait_for(blocked,5,'the scripted writer blocked on its first open')
        retire_fifo(fifo,held);first=read_fifo_log(held,through,readers,read=barrier)
        wait_for(blocked,5,'the scripted writer blocked on its next open');self.assertFalse(second.is_set())
        retire_fifo(fifo,held);next_record=read_fifo_log(held,through,readers)
        thread.join(5);self.assertFalse(thread.is_alive());self.assertEqual(errors,[])
        self.assertEqual(readers,[]);self.assertEqual(first,payload[:-1]);self.assertEqual(next_record,next_line[:-1])
        self.assertEqual(b''.join(through),payload+next_line)

    def test_flake24_r_001_the_fragmented_record_test_fails_cleanly_without_the_fresh_fifo(self):
        # FLAKE24-R-001: under the no-swap mutant (the next open reaches the reader still open on the old inode) the
        # fragmented-record test must FAIL on its FLAKE-24 assertion, never ERROR (FileNotFoundError from a finished
        # writer's /proc wchan) or pass by a lucky EOF; and it must leave no writer thread and no reader descriptor.
        from unittest.mock import patch
        def no_swap(log,held):
            held.unlink(missing_ok=True);os.link(log,held)
        name='test_flake24_a_fragmented_record_is_drained_before_the_reader_closes'
        def writers():  # the inner test's thread, by its default name (target `writer`), not other tests' threads
            return [t for t in threading.enumerate() if t.name.endswith('(writer)') and t.is_alive()]
        def fifo_fds():  # descriptors on the inner test's FIFOs, by their target, not other tests' files
            out=set()
            for fd in os.listdir('/proc/self/fd'):
                try:target=os.readlink(f'/proc/self/fd/{fd}')
                except OSError:continue
                if any(n in target for n in ('guardian.jsonl','held.fifo','held.next')):out.add((fd,target))
            return out
        for attempt in range(3):
            with self.subTest(attempt=attempt):
                threads,fds=set(writers()),fifo_fds()
                result=unittest.TestResult()
                with patch(f'{__name__}.retire_fifo',no_swap):FifoLogProtocol(name).run(result)
                self.assertEqual([e[1].splitlines()[-1] for e in result.errors],[])
                self.assertEqual(len(result.failures),1,'the mutant passed')
                self.assertIn('FLAKE-24',result.failures[0][1])
                wait_for(lambda:not set(writers())-threads,5,'the writer thread of the failed test ended')
                self.assertEqual(fifo_fds()-fds,set(),'reader descriptors left open')

    def test_flake24_r_002_a_stale_next_fifo_of_an_interrupted_retire_is_replaced(self):
        # FLAKE24-R-002: a retire interrupted between its mkfifo and its replace leaves <held>.next behind.
        import stat
        d=tmpdir(self);log=d/'guardian.jsonl';held=d/'held.fifo';os.mkfifo(log);os.mkfifo(held.with_suffix('.next'))
        first=os.stat(log).st_ino
        retire_fifo(log,held)
        self.assertEqual(os.stat(held).st_ino,first);self.assertNotEqual(os.stat(log).st_ino,first)
        self.assertTrue(stat.S_ISFIFO(os.stat(log).st_mode));self.assertFalse(held.with_suffix('.next').exists())

    def test_flake24_a_read_error_keeps_the_reader_open_for_writer_cleanup(self):
        d=tmpdir(self);fifo=d/'guardian.jsonl';os.mkfifo(fifo);readers=[];through=[]
        self.addCleanup(lambda:[os.close(fd) for fd in readers])
        def broken_read(fd,size):raise OSError('scripted read failure')
        with self.assertRaisesRegex(OSError,'scripted read failure'):
            read_fifo_log(fifo,through,readers,read=broken_read)
        self.assertEqual(len(readers),1);os.fstat(readers[0])

def free(path):
    fd=os.open(path,os.O_RDONLY)
    try:fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB);return True
    except BlockingIOError:return False
    finally:os.close(fd)

def unit_state(unit):
    r=subprocess.run(['systemctl','--user','show',unit,'-p','ActiveState','--value'],capture_output=True,text=True)
    return r.stdout.strip()

def _delay_work_scope_write(seconds):
    """A wrapper launch that sleeps inside proc.write_json only when the record contains work_scope.

    wrapper.py binds the name with `from proc import write_json` at import, so the patch is installed first.
    The handoff (wrapper.py:452) has no work_scope; the write after gate.release (wrapper.py:538, then :542) does.
    The sleep is that window: the workload's ready file is already visible and wrapper.json is still the handoff."""
    code=('import runpy,sys,time\n'
          f'sys.path.insert(0,{str(PKG)!r})\n'
          'import proc\n'
          '_real=proc.write_json\n'
          'def _slow(path,data):\n'
          f'    if isinstance(data,dict) and "work_scope" in data:time.sleep({float(seconds)!r})\n'
          '    return _real(path,data)\n'
          'proc.write_json=_slow\n'
          f'sys.argv=[{str(PKG)!r},*sys.argv[1:]]\n'
          f'runpy.run_path({str(PKG)!r},run_name="__main__")\n')
    return [sys.executable,'-c',code]

@unittest.skipUnless(os.environ.get('XDG_RUNTIME_DIR') and Path(os.environ.get('XDG_RUNTIME_DIR',''),'systemd/private').exists() or os.environ.get('CI'),
                     'needs a systemd user manager (CI provides one: then this never skips)')
class Exclusive(unittest.TestCase):
    """The wrapper, its guardian service and the phase runner on a fixture lock pair (component seam)."""
    def setUp(self):
        self.dir=tmpdir(self);self.locks=self.dir/'locks';self.ls=locks.LockSet.fixture(self.locks);locks.fixture_init(self.ls)
        self.out=self.dir/'out'
    def wrap(self,*cmd,extra=(),timeout=120,wait=True,log=None,env=None,launch=None):
        argv=(list(launch) if launch is not None else CLI)+['exclusive','--fixture-locks',str(self.locks),'--wait-cap','2','--out',str(self.out),*extra,'--',*cmd]
        if not wait:
            sink=subprocess.DEVNULL
            if log is not None:
                sink=open(log,'w');self.addCleanup(sink.close)
            return subprocess.Popen(argv,stdout=sink,stderr=subprocess.STDOUT,start_new_session=True,env=env)
        return subprocess.run(argv,capture_output=True,text=True,timeout=timeout,env=env)
    def record(self,name='wrapper.json'):return json.loads((self.out/name).read_text())
    def expected_exit(self,rec):
        # A NOISE verdict (another load on the measured CPUs of this shared machine) turns a passing run into 78.
        return 78 if (rec['cleanup'].get('verdict') or {}).get('status')=='NOISE' else 0
    def ready_files(self,*paths,p,limit=30):
        end=time.monotonic()+limit
        while not all(x.exists() and x.stat().st_size>0 for x in paths):
            if p.poll() is not None:self.fail(f'the wrapper ended early ({p.returncode})')
            self.assertLess(time.monotonic(),end,f'{paths} not ready within {limit} s');time.sleep(0.05)
    def kill_ids(self,ids):
        for pid,start in ids:
            if alive(pid,start):sigkill_gone_ok(pid)
    def test_a_killed_guardian_leaves_the_cleanup_to_the_wrapper_which_then_releases(self):
        # M4T03A-100 / DC-M4T03A (1)(2): SIGKILL of the guardian only. The wrapper keeps both locks, ends the registered
        # workload and its child (through the work scope's cgroup) from the guardian's manifest, proves it, and only
        # then releases.
        marker=self.dir/'member';exec_id=f't{os.getpid()}-{time.monotonic_ns()}'
        p=self.wrap('bash','-c',f'sleep 600 & echo $! > {marker}; wait',extra=['--exec-id',exec_id],wait=False)
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        self.ready_files(marker,p=p)
        self.ready_files(self.out/'guardian/manifest.json',p=p)
        wait_for(lambda:any(x['role']=='workload' for x in json.loads((self.out/'guardian/manifest.json').read_text())['manifest']['processes']),10,'workload')
        man=json.loads((self.out/'guardian/manifest.json').read_text())['manifest']
        work=next(x for x in man['processes'] if x['role']=='workload')
        member=int(marker.read_text());ids=[(work['pid'],work['start']),(member,locks.start_time(member))]
        self.addCleanup(self.kill_ids,ids)
        unit=f'hoh-m4-guardian-{exec_id}.service'
        k=subprocess.run(['systemctl','--user','kill','-s','KILL',unit],capture_output=True,text=True,timeout=15)
        self.assertEqual(k.returncode,0,k.stderr);killed=time.monotonic()
        try:p.wait(timeout=30)
        except subprocess.TimeoutExpired:self.fail('the wrapper still waits 30 s after its guardian was SIGKILLed')
        self.assertLess(time.monotonic()-killed,30)
        rec=self.record()
        self.assertEqual((p.returncode,rec['reason'],rec['cleanup']['by'],rec['proof_ok']),(1,'guardian_died','wrapper',True),rec)
        own=json.loads((self.out/'wrapper-cleanup.json').read_text());self.assertTrue(own['ok'],own)
        sock=Path(rec['guardian']['argv'][rec['guardian']['argv'].index('--socket')+1])
        self.addCleanup(lambda:sock.unlink(missing_ok=True))
        self.assertFalse(sock.exists(),f'the dead guardian\'s socket {sock} is left behind')
        self.assertLessEqual(own['finished']['mono'],rec['released']['closed_mono'])
        self.assertFalse(any(alive(*i) for i in ids),ids)
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))
    def test_a_killed_wrapper_alone_leaves_the_guardian_to_end_the_workload_scope_and_a_setsid_descendant(self):
        # M4T03A-101 / DC-M4T03A (3): SIGKILL of the wrapper only; nothing else is signalled by this test. The guardian
        # ends the registered workload, its child and the registered setsid descendant (pidfds, the work scope's
        # cgroup) and releases the locks only after all of them ended.
        member,desc,ready=self.dir/'member',self.dir/'descendant',self.dir/'ready'
        reg=(f'{sys.executable} {PKG} register "{{\\"kind\\":\\"process\\",\\"pid\\":$d,\\"start\\":\\"$s\\",'
             f'\\"role\\":\\"setsid-descendant\\"}}" > /dev/null')
        script=(f'sleep 600 & echo $! > {member}; setsid sleep 600 & d=$!; echo $d > {desc}; '
                f's=$(cut -d" " -f22 /proc/$d/stat); {reg} && echo ok > {ready}; wait')
        p=self.wrap('bash','-c',script,extra=['--cleanup-s','25'],wait=False)
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        self.ready_files(member,desc,p=p);self.ready_files(ready,p=p)
        man=json.loads((self.out/'guardian/manifest.json').read_text())['manifest']
        work=next(x for x in man['processes'] if x['role']=='workload')
        ids=[(work['pid'],work['start'])]+[(int(f.read_text()),locks.start_time(int(f.read_text()))) for f in (member,desc)]
        self.addCleanup(self.kill_ids,ids)
        self.assertEqual(os.getsid(ids[2][0]),ids[2][0],'the descendant is in a session of its own')
        self.work_scope_written(p)  # FLAKE-34: ready is visible before wrapper.py:542 writes work_scope
        os.kill(p.pid,signal.SIGKILL);p.wait();killed=time.monotonic()
        # M4T03A-212: what the SIGKILLed wrapper recorded before: its locks, the handoff and the work scope; no exit.
        rec=self.record();self.assertEqual([r['lock'] for r in rec['admission']],['slot','measure'])
        self.assertIn('identity',rec['guardian']);self.assertTrue(rec['work_scope']['cgroup']);self.assertNotIn('exit',rec)
        wait_for(lambda:(self.out/'guardian/released.json').exists(),40,'the guardian released the locks')
        alive_at_release=[i for i in ids if alive(*i)]
        cleanup=json.loads((self.out/'guardian/cleanup.json').read_text())
        self.assertEqual(alive_at_release,[],cleanup.get('problems'))
        self.assertTrue(cleanup['ok'],cleanup);self.assertEqual(cleanup['trigger']['reason'],'runner_died')
        self.assertLessEqual(cleanup['finished']['mono']-killed,30)
        rows={r['role']:r for r in cleanup['steps']['processes']}
        self.assertIn('SIGTERM',rows['setsid-descendant']['signals']);self.assertEqual(rows['workload']['result'],'ended')
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))

    def work_scope_written(self, p, limit=30):
        """wrapper.json has the work_scope key (wrapper.py:542, after gate.release).

        One observation of the key. Callers still judge cgroup, the unit and runtime_max_s themselves."""
        path=self.out/'wrapper.json'
        end=time.monotonic()+limit
        last=None
        while True:
            # Read before treating an exit as "never written" (LOW23-R-103): the write and the exit can share one 50 ms slice.
            try:
                last=json.loads(path.read_text())
            except (OSError, ValueError):
                last=None
            else:
                if isinstance(last, dict) and 'work_scope' in last:
                    return
            if p.poll() is not None:
                self.fail(f'the wrapper ended before work_scope was written ({p.returncode}); last={last!r}')
            self.assertLess(time.monotonic(), end, f'work_scope was not written within {limit} s; last={last!r}')
            time.sleep(0.05)

    def _flake34_scope(self,exec_id):
        for name in (f'hoh-m4-work-{exec_id}.scope',f'hoh-m4-guardian-{exec_id}.service'):
            self.addCleanup(lambda name=name:subprocess.run(['systemctl','--user','stop',name],capture_output=True,text=True,timeout=20))

    def test_flake34_kill_before_the_work_scope_write(self):
        # FLAKE-34, the killed-wrapper read. wrapper.py:538 releases the workload, wrapper.py:542 then writes
        # work_scope; the handoff at wrapper.py:452 has none. The launch sleeps inside that write. Wait for the key,
        # then SIGKILL and read once: admission, guardian identity, a real cgroup, and no exit yet.
        ready=self.dir/'ready';exec_id=f't{os.getpid()}-{time.monotonic_ns()}';self._flake34_scope(exec_id)
        p=self.wrap('bash','-c',f'echo ok > {ready}; sleep 600',extra=['--exec-id',exec_id,'--scope-max-s','30'],
                    wait=False,launch=_delay_work_scope_write(3))
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        self.ready_files(ready,p=p)
        self.work_scope_written(p)
        os.kill(p.pid,signal.SIGKILL);p.wait()
        rec=self.record();self.assertEqual([r['lock'] for r in rec['admission']],['slot','measure'])
        self.assertIn('identity',rec['guardian']);self.assertTrue(rec['work_scope']['cgroup']);self.assertNotIn('exit',rec)

    def test_flake34_read_before_the_work_scope_write(self):
        # FLAKE-34, the both-died read (the equality on unit and runtime_max_s). Same window: ready and the guardian
        # manifest exist before wrapper.py:542. The launch sleeps inside that write. Wait for the key, then read once.
        # The sleep is 1.5s inside --scope-max-s 4. RuntimeMaxSec starts with the scope; 1.5s leaves 2.5s for scope
        # startup, the write and this test's 50ms polls. 3s left about 1s, which the scope can eat before the read.
        ready=self.dir/'ready';exec_id=f't{os.getpid()}-{time.monotonic_ns()}';self._flake34_scope(exec_id)
        p=self.wrap(sys.executable,'-c',f'open("{ready}","w").write("ok")\nimport time;time.sleep(600)\n',
                    extra=['--exec-id',exec_id,'--scope-max-s','4'],wait=False,launch=_delay_work_scope_write(1.5))
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        self.ready_files(ready,p=p);self.ready_files(self.out/'guardian/manifest.json',p=p)
        man=json.loads((self.out/'guardian/manifest.json').read_text())['manifest']
        scope=next(x for x in man['scopes'] if x['role']=='work')
        self.assertEqual(scope['name'],f'hoh-m4-work-{exec_id}.scope')
        self.work_scope_written(p)  # FLAKE-34: the manifest names the scope before wrapper.py:542 writes it
        rec=self.record();self.assertEqual((rec['work_scope']['unit'],rec['work_scope']['runtime_max_s']),(scope['name'],4))

    def test_flake34_read_sees_work_scope_written_as_the_wrapper_exits(self):
        # LOW23-R-103: the key is already on disk while poll() says the wrapper has exited (the write and the
        # exit landed in one 50 ms slice). Reading wrapper.json before that failure must accept the key.
        self.out.mkdir(parents=True,exist_ok=True)
        (self.out/'wrapper.json').write_text(json.dumps({'work_scope':{'cgroup':'/sys/fs/cgroup/x','unit':'u','runtime_max_s':4}}))
        class Exited:
            returncode=0
            def poll(self):return 0
        self.work_scope_written(Exited(),limit=1)

    def test_a_phase_leader_that_leaves_its_scope_populated_is_not_pass(self):
        # M4T03R1-002: the leader exits 0 while a setsid descendant still occupies the phase scope.
        exec_id=f'r1fix{os.getpid()}p'
        limits=json.dumps({name:30 for name in phases.PHASES})
        names=(f'hoh-m4-phase-{exec_id}-measure.scope',f'hoh-m4-work-{exec_id}.scope',f'hoh-m4-guardian-{exec_id}.service')
        for name in names:
            self.addCleanup(lambda name=name:subprocess.run(['systemctl','--user','stop',name],capture_output=True,text=True,timeout=20))
        script=(f'{sys.executable} {PKG} phase measure --dry-run-limits {shlex.quote(limits)} -- '
                f'bash -c {shlex.quote("setsid sleep 30 </dev/null >/dev/null 2>&1 & exit 0")}')
        p=self.wrap('bash','-c',script,extra=['--exec-id',exec_id,'--scope-max-s','45'],timeout=40)
        rec=json.loads((self.out/'m4/phases/measure.json').read_text())
        self.assertEqual((rec.get('status'),rec.get('reason')),( 'FAIL','PHASE_RESIDUE'),(rec,p.returncode,p.stderr[-500:]))

    def locks_free(self):
        return free(self.ls.slot) and free(self.ls.measure)
    def grouped(self,unit):
        try:man=json.loads((self.out/'guardian/manifest.json').read_text())
        except (OSError,ValueError):return False
        return any(u.get('name')==unit and u.get('group')=='release' for u in man.get('manifest',{}).get('units',[]))
    def records_text(self):
        blob=''
        for rel in ('guardian/guardian.jsonl','guardian/cleanup-failed.json','guardian/cleanup.json',
                    'guardian/teardown.json','wrapper-cleanup-overdue.jsonl','wrapper-cleanup-failed.json','wrapper-cleanup.json'):
            path=self.out/rel
            if path.exists():blob+=path.read_text()
        return blob
    def slow_group(self,suffix,stop_s,timeout_stop_s,extra):
        # A host unit whose ExecStop outlives one systemctl stop. The workload registers it in the release group and
        # asks for the group teardown; it exits 0 so the wrapper's later full cleanup is the normal one.
        exec_id=f'r1fix{os.getpid()}{suffix}'
        unit=f'hoh-m4-{exec_id}.service'
        for name in (unit,f'hoh-m4-work-{exec_id}.scope',f'hoh-m4-guardian-{exec_id}.service'):
            self.addCleanup(lambda name=name:subprocess.run(['systemctl','--user','stop',name],capture_output=True,text=True,timeout=60))
        arm,reg=self.dir/f'arm-{suffix}',self.dir/f'reg-{suffix}'
        script=self.dir/f'slow-{suffix}.py'
        script.write_text(
            'import json,os,subprocess,sys\n'
            f'unit={unit!r}\n'
            'r=subprocess.run(["systemd-run","--user","--quiet","--collect",f"--unit={unit}",'
            f'"-p","TimeoutStopSec={timeout_stop_s}","-p","ExecStop=/bin/sleep {stop_s}","--","sleep","120"],'
            'capture_output=True,text=True)\n'
            'if r.returncode!=0:\n    sys.stderr.write(r.stderr or "");sys.exit(1)\n'
            'item=json.dumps({"kind":"unit","name":unit,"runtime_dir":os.environ["XDG_RUNTIME_DIR"],"role":"host","group":"release"})\n'
            f'r=subprocess.run([{sys.executable!r},{str(PKG)!r},"register",item],capture_output=True,text=True)\n'
            f'open({str(reg)!r},"w").write((r.stdout or "")+(r.stderr or ""))\n'
            'if r.returncode!=0:sys.exit(2)\n'
            f'open({str(arm)!r},"w").write("teardown")\n'
            f'subprocess.run([{sys.executable!r},{str(PKG)!r},"teardown","--group","release"])\n'
            'sys.exit(0)\n')
        log=self.dir/f'wrap-{suffix}.log'
        p=self.wrap(sys.executable,str(script),extra=['--exec-id',exec_id,*extra],log=log,wait=False)
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        return p,exec_id,unit,arm,reg,log
    def wait_teardown_started(self,p,arm,reg,limit=20):
        end=time.monotonic()+limit
        while not arm.exists():
            if p.poll() is not None:
                detail=reg.read_text() if reg.exists() else ''
                self.fail(f'workload ended ({p.returncode}) before teardown: {detail}')
            self.assertLess(time.monotonic(),end,'the group teardown did not start');time.sleep(0.05)
        wait_for(lambda:(self.out/'guardian/teardown-ack.json').exists(),limit,'teardown ack')
    def test_a_failed_group_stop_keeps_the_group_and_the_locks_until_proven(self):
        # M4T03R1-003 / M5: a group unit whose stop is still unproven stays in manifest.json, and the locks stay
        # held while it is deactivating. The wrapper's later full cleanup is what stops it.
        p,_exec,unit,arm,reg,_log=self.slow_group('a',stop_s=20,timeout_stop_s=45,extra=['--scope-max-s','90'])
        self.wait_teardown_started(p,arm,reg)
        checked=False;saw_stopping=False;released_early=None
        end=time.monotonic()+70
        while time.monotonic()<end:
            state=unit_state(unit)
            stopping=state in ('active','activating','deactivating')
            if stopping:
                saw_stopping=True
                if self.locks_free() or (self.out/'guardian/released.json').exists():
                    released_early=state;break
            td=self.out/'guardian/teardown.json'
            if td.exists() and not checked:
                time.sleep(0.3);proof=json.loads(td.read_text())
                self.assertFalse(proof['ok'],proof)
                keep=time.monotonic()+1.0
                while time.monotonic()<keep:
                    self.assertTrue(self.grouped(unit),'the failed group stop dropped the unit from manifest.json')
                    time.sleep(0.1)
                checked=True
            if p.poll() is not None and checked and not stopping:break
            time.sleep(0.15)
        self.assertIsNone(released_early,f'locks released while {unit} was {released_early}')
        self.assertTrue(checked,'teardown.json was not written')
        self.assertTrue(saw_stopping,f'{unit} never showed a stop in progress')
        try:p.wait(timeout=40)
        except subprocess.TimeoutExpired:self.fail(f'wrapper still running; log {(self.dir/"wrap-a.log").read_text()[-800:]}')
        wait_for(self.locks_free,15,'locks free after the full cleanup')
        self.assertNotIn(unit_state(unit),('active','activating','deactivating'),unit_state(unit))
        self.assertNotIn('concurrent cleanup',self.records_text())
    def _trigger_during_teardown(self,suffix,reason,extra):
        p,exec_id,unit,arm,reg,log=self.slow_group(suffix,stop_s=18,timeout_stop_s=45,extra=extra)
        self.wait_teardown_started(p,arm,reg)
        time.sleep(2)  # inside the blocking systemctl stop, before its 15 s cap
        if reason=='runner_died':
            os.kill(p.pid,signal.SIGKILL)
        elif reason=='guardian_sigterm':
            killed=subprocess.run(['systemctl','--user','kill','-s','TERM',f'hoh-m4-guardian-{exec_id}.service'],capture_output=True,text=True,timeout=15)
            self.assertEqual(killed.returncode,0,killed.stderr)
        try:p.wait(timeout=50)
        except subprocess.TimeoutExpired:self.fail(f'wrapper still running after {reason}; {log.read_text()[-800:]}')
        wait_for(lambda:(self.out/'guardian/teardown.json').exists(),20,'teardown.json')
        proof=json.loads((self.out/'guardian/teardown.json').read_text())
        self.assertFalse(proof['ok'],proof)
        self.assertEqual(proof.get('reason'),reason,(proof,self.records_text()[-1500:]))
        wait_for(lambda:(self.out/'guardian/released.json').exists() or self.locks_free(),40,'locks released after the trigger')
        wait_for(self.locks_free,15,'locks free')
        self.assertNotIn(unit_state(unit),('active','activating','deactivating'))
        self.assertNotIn('concurrent cleanup',self.records_text())
    def test_runner_death_during_teardown_records_runner_died(self):
        # M4T03R1-003 / M10: SIGKILL of the wrapper while the group stop is in systemctl.
        self._trigger_during_teardown('rd','runner_died',['--scope-max-s','90'])
    def test_guardian_sigterm_during_teardown_records_guardian_sigterm(self):
        # M4T03R1-003 / M10: SIGTERM of the guardian unit, not systemctl stop.
        self._trigger_during_teardown('term','guardian_sigterm',['--scope-max-s','90'])
    def test_segment_deadline_during_teardown_records_cleanup_unproven(self):
        # M4T03R1-003: work 8 s, cleanup 22 s → segment at +15 s. The group stop is still inside systemctl then.
        self._trigger_during_teardown('dl','CLEANUP_UNPROVEN',['--work-s','8','--cleanup-s','22','--scope-max-s','60'])

    def ident_file(self,path):
        pid,start=path.read_text().split();return int(pid),start
    def test_a_child_forked_by_a_leader_that_exits_at_once_is_ended_before_the_release(self):
        # M4T03A-300 / DC-M4T03B (1)(2): the leader forks a child and exits at once (no sampling can see the child in
        # its group). The child stays in the workload's scope; the cleanup ends it before the locks go.
        child=self.dir/'child'
        code=(f'import os,sys\nr,w=os.pipe()\nif os.fork()==0:\n    os.close(r)\n    p=open("/proc/self/stat").read().rsplit(")",1)[1].split()[19]\n'
              f'    open("{child}.part","w").write(f"{{os.getpid()}} {{p}}");os.rename("{child}.part","{child}")\n'
              f'    n=os.open("/dev/null",os.O_RDWR)\n    for f in (0,1,2):os.dup2(n,f)\n'
              f'    os.close(w);os.execvp("sleep",["sleep","600"])\nos.close(w);os.read(r,1);os._exit(0)\n')
        r=self.wrap(sys.executable,'-c',code,timeout=90)
        ident=self.ident_file(child);self.addCleanup(self.kill_ids,[ident])
        rec=self.record()
        self.assertEqual(r.returncode,self.expected_exit(rec),r.stderr);self.assertTrue(rec['proof_ok'],rec)
        self.assertFalse(alive(*ident),'the forked child outlived the cleanup and the release')
        cleanup=json.loads((self.out/'guardian/cleanup.json').read_text())
        released=json.loads((self.out/'guardian/released.json').read_text())
        work=[s for s in cleanup['steps']['scopes'] if s.get('role')=='work']
        self.assertEqual(len(work),1,cleanup['steps']['scopes']);self.assertIn(work[0]['result'],('removed','empty'))
        self.assertLessEqual(cleanup['finished']['mono'],released['released']['mono'])
    def test_a_normally_returning_wrapper_returns_after_the_guardian_released_both_locks(self):
        # FLK-18: a wrapper that returns after its guardian's proof returns after the guardian's release record, with
        # both locks free; its own close is the last one (ADR-042 decision 4: wrapper.json `released` is the release).
        # Test-only seam: the wrapper starts its guardian from a shim package whose Guardian.release first waits DELAY s,
        # so a guardian that released only after answering the cleanup would be seen releasing late.
        delay=5;shim=self.dir/'shim';shim.mkdir()
        (shim/'__main__.py').write_text(
            f'import runpy,sys,time\nsys.path.insert(0,{str(PKG)!r})\nimport guardian\nreal=guardian.Guardian.release\n'
            f'def slow(self):\n    time.sleep({delay})\n    real(self)\nguardian.Guardian.release=slow\n'
            f'runpy.run_path({str(PKG)!r},run_name="__main__")\n')
        launcher=(f'import runpy,sys\nfrom pathlib import Path\nsys.path.insert(0,{str(PKG)!r})\nimport wrapper\n'
                  f'wrapper.PKG=Path({str(shim)!r})\nsys.argv=[{str(PKG)!r},*sys.argv[1:]]\n'
                  f'runpy.run_path({str(PKG)!r},run_name="__main__")\n')
        r=subprocess.run([sys.executable,'-c',launcher,'exclusive','--fixture-locks',str(self.locks),'--wait-cap','2',
                          '--out',str(self.out),'--','true'],capture_output=True,text=True,timeout=120)
        returned=time.monotonic()
        released_path=self.out/'guardian/released.json'
        on_return=released_path.exists(),free(self.ls.slot),free(self.ls.measure)
        rec=self.record()
        self.assertEqual(r.returncode,self.expected_exit(rec),r.stderr)
        self.assertEqual((rec['proof_ok'],rec['cleanup']['by']),(True,'guardian'),rec)
        # C5FIX3-R-351: the guardian's cleanup re-read reaches wrapper.json; no final verdict here, so it judged.
        self.assertEqual({k:rec['cleanup']['declared_rebind'][k] for k in ('changes','verdict')},
                         {'changes':[],'verdict':'judged'},rec['cleanup'])
        self.assertEqual(on_return,(True,True,True),'on the wrapper\'s return: (release record, slot free, measure free)')
        released=json.loads(released_path.read_text())['released']['mono']
        cleanup=json.loads((self.out/'guardian/cleanup.json').read_text());self.assertTrue(cleanup['ok'],cleanup)
        self.assertGreaterEqual(released-cleanup['finished']['mono'],delay,'the seam did not delay the guardian\'s release')
        self.assertLessEqual(released,rec['released']['closed_mono'],'the wrapper closed its copies before the guardian')
        self.assertLessEqual(rec['released']['closed_mono'],returned)
    def test_low18_r400_a_change_after_the_final_verdict_is_said_on_stderr(self):
        # C5FIX3-R-400 (M15): Run.run() says on stderr that a declared user manager changed after the final verdict and
        # that the verdict stands (ADR-042 decision 4b item 22); nothing tested that line. Test-only seam: the guardian
        # starts from a shim package whose Guardian.rebind reports a change once the final verdict exists.
        shim=self.dir/'shim';shim.mkdir();change='low18: invocation_id changed since admission'
        (shim/'__main__.py').write_text(
            f'import runpy,sys\nsys.path.insert(0,{str(PKG)!r})\nimport guardian\n'
            f'def rebind(self):\n    return [{change!r}] if self.final_verdict is not None else []\n'
            f'guardian.Guardian.rebind=rebind\nrunpy.run_path({str(PKG)!r},run_name="__main__")\n')
        launcher=(f'import runpy,sys\nfrom pathlib import Path\nsys.path.insert(0,{str(PKG)!r})\nimport wrapper\n'
                  f'wrapper.PKG=Path({str(shim)!r})\nsys.argv=[{str(PKG)!r},*sys.argv[1:]]\n'
                  f'runpy.run_path({str(PKG)!r},run_name="__main__")\n')
        work=f'{sys.executable} {PKG} teardown --group release && {sys.executable} {PKG} verdict --final'
        r=subprocess.run([sys.executable,'-c',launcher,'exclusive','--fixture-locks',str(self.locks),'--wait-cap','2',
                          '--out',str(self.out),'--','bash','-c',work],capture_output=True,text=True,timeout=120)
        rec=self.record()
        self.assertEqual(rec['cleanup']['declared_rebind'],{'changes':[change],'verdict':'frozen'},
                         (rec['cleanup'],r.stdout[-2000:],r.stderr[-2000:]))
        self.assertIn('a declared user manager changed after the final verdict',r.stderr)
        self.assertIn(change,r.stderr)
    def test_low18_r1_006_the_wrapper_hands_its_guardian_the_protected_paths(self):
        # M4T03R1-006: the guardian refuses a root on the paths the wrapper names in its hello: the checkout, --out, the
        # evidence directory and (formal or feasibility) the fixture root.
        ev=self.dir/'evidence';ev.mkdir();(ev/'keep').write_text('evidence')
        rc,err=self.dir/'register.rc',self.dir/'register.err'
        item=json.dumps({'kind':'root','path':str(ev),'group':'release'})
        work=f'{sys.executable} {PKG} register {shlex.quote(item)} > {err} 2>&1; echo $? > {rc}'
        self.wrap('bash','-c',work,env=dict(os.environ,HOH_EVIDENCE_DIR=str(ev)))
        self.assertEqual(rc.read_text().strip(),'1',err.read_text())
        self.assertIn('protected',err.read_text())
        self.assertTrue((ev/'keep').is_file(),'the evidence directory was removed')
        hello=json.loads((self.out/'guardian/manifest.json').read_text())['hello']
        self.assertEqual({k:Path(v) for k,v in hello['protected_paths'].items()},
                         {'checkout':ROOT.resolve(),'out':self.out.resolve(),'evidence':ev.resolve()},hello['protected_paths'])
    def test_a_child_forked_during_the_kill_grace_by_a_leader_that_then_exits_is_ended(self):
        # M4T03A-300: the leader ignores the cleanup's SIGTERM, forks a child that ignores it too, and exits inside the
        # grace; only the wrapper is SIGKILLed. The guardian's proof covers the child before the locks go.
        child,ready=self.dir/'child',self.dir/'ready'
        code=(f'import os,signal,time\n'
              f'def term(*_):\n    if os.fork()==0:\n        signal.signal(signal.SIGTERM,signal.SIG_IGN)\n'
              f'        p=open("/proc/self/stat").read().rsplit(")",1)[1].split()[19]\n'
              f'        open("{child}.part","w").write(f"{{os.getpid()}} {{p}}");os.rename("{child}.part","{child}")\n'
              f'        time.sleep(600)\n    time.sleep(0.5);os._exit(0)\n'
              f'signal.signal(signal.SIGTERM,term)\nopen("{ready}","w").write("ok")\ntime.sleep(600)\n')
        p=self.wrap(sys.executable,'-c',code,extra=['--cleanup-s','40'],wait=False)
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        self.ready_files(ready,p=p);self.ready_files(self.out/'guardian/manifest.json',p=p)
        os.kill(p.pid,signal.SIGKILL);p.wait()
        wait_for(lambda:(self.out/'guardian/released.json').exists(),40,'the guardian released the locks')
        self.assertTrue(child.exists(),'the leader never got the cleanup\'s SIGTERM')
        ident=self.ident_file(child);self.addCleanup(self.kill_ids,[ident])
        self.assertFalse(alive(*ident),'the child forked during the grace outlived the release')
        cleanup=json.loads((self.out/'guardian/cleanup.json').read_text());self.assertTrue(cleanup['ok'],cleanup)
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))
    def test_after_the_wrapper_and_the_guardian_both_died_the_work_scope_bound_ends_the_workload(self):
        # M4T03A-302 / DC-M4T03B (4): no holder is left to clean up; the lock files are free, and the work scope's own
        # RuntimeMaxSec (a 4 s fixture bound here, 3600 s in production) and its user manager end the workload, a
        # SIGTERM-ignoring child included. What was recorded before the deaths names that scope and its bound.
        child,ready=self.dir/'child',self.dir/'ready';exec_id=f't{os.getpid()}-{time.monotonic_ns()}'
        code=(f'import os,signal,subprocess,time\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\n'
              f'c=subprocess.Popen(["setsid","sleep","600"]).pid\n'
              f'p=open(f"/proc/{{c}}/stat","rb").read().rsplit(b")",1)[1].split()[19].decode()\n'
              f'open("{child}.part","w").write(f"{{c}} {{p}}");os.rename("{child}.part","{child}")\n'
              f'open("{ready}","w").write("ok")\ntime.sleep(600)\n')
        p=self.wrap(sys.executable,'-c',code,extra=['--exec-id',exec_id,'--scope-max-s','4'],wait=False)
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        self.ready_files(ready,child,p=p);self.ready_files(self.out/'guardian/manifest.json',p=p)
        man=json.loads((self.out/'guardian/manifest.json').read_text())['manifest']
        work=next(x for x in man['processes'] if x['role']=='workload');ids=[(work['pid'],work['start']),self.ident_file(child)]
        self.addCleanup(self.kill_ids,ids)
        scope=next(x for x in man['scopes'] if x['role']=='work')
        self.assertEqual(scope['name'],f'hoh-m4-work-{exec_id}.scope')
        self.work_scope_written(p)  # FLAKE-34: the manifest names the scope before wrapper.py:542 writes it
        rec=self.record();self.assertEqual((rec['work_scope']['unit'],rec['work_scope']['runtime_max_s']),(scope['name'],4))
        sock=Path(os.environ.get('XDG_RUNTIME_DIR',f'/run/user/{os.getuid()}'),'hoh-m4',f'{exec_id}.sock')
        self.addCleanup(lambda:sock.unlink(missing_ok=True))  # nobody is left to remove it
        k=subprocess.run(['systemctl','--user','kill','-s','KILL',f'hoh-m4-guardian-{exec_id}.service'],capture_output=True,text=True,timeout=15)
        os.kill(p.pid,signal.SIGKILL);p.wait();t=time.monotonic()
        self.assertEqual(k.returncode,0,k.stderr)
        wait_for(lambda:free(self.ls.slot) and free(self.ls.measure),10,'no holder is left: the lock files are free')
        self.assertFalse((self.out/'guardian/released.json').exists());self.assertFalse((self.out/'guardian/cleanup.json').exists())
        wait_for(lambda:not any(alive(*i) for i in ids),25,'the work scope bound ended the workload')
        wait_for(lambda:lifecycle.cgroup_ino(scope['cgroup']) is None,10,'the work scope is gone')
        self.assertLess(time.monotonic()-t,4+lifecycle.SCOPE_STOP_S+10)
        self.assertEqual(unit_state(scope['name']),'inactive')
    def test_an_unregistered_setsid_child_of_a_live_leader_is_ended(self):
        # M4T03A-301: a setsid child (its own session and group) that nobody registered; only the wrapper is SIGKILLed.
        child=self.dir/'child'
        script=(f'setsid bash -c \'echo "$$ $(cut -d" " -f22 /proc/$$/stat)" > {child}.part; mv {child}.part {child}; exec sleep 600\' & '
                f'sleep 600')
        p=self.wrap('bash','-c',script,wait=False)
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        self.ready_files(child,p=p);self.ready_files(self.out/'guardian/manifest.json',p=p)
        ident=self.ident_file(child);self.addCleanup(self.kill_ids,[ident])
        self.assertEqual(os.getsid(ident[0]),ident[0],'the child is in a session of its own')
        time.sleep(1.5)  # past the guardian's sampling period: what it could have found, it has
        os.kill(p.pid,signal.SIGKILL);p.wait()
        wait_for(lambda:(self.out/'guardian/released.json').exists(),40,'the guardian released the locks')
        self.assertFalse(alive(*ident),'the unregistered setsid child outlived the release')
        self.assertTrue(json.loads((self.out/'guardian/cleanup.json').read_text())['ok'])
    def test_a_noise_verdict_is_skipped_78_not_passed(self):
        # M4T03A-003: a stranger spinning on the measured CPU makes the verdict NOISE; the wrapper exits 78.
        cpu=sorted(os.sched_getaffinity(0))[0]
        spin=subprocess.Popen([sys.executable,'-c',f'import os;os.sched_setaffinity(0,{{{cpu}}})\nwhile True:pass'])
        self.addCleanup(spin.wait);self.addCleanup(spin.kill)
        r=self.wrap('sleep','3',extra=['--cpus',str(cpu)])
        rec=self.record()
        self.assertEqual(rec['cleanup']['verdict']['status'],'NOISE',rec['cleanup'])
        self.assertIn('unregistered_workload',rec['cleanup']['verdict']['classes'])
        self.assertEqual((r.returncode,rec['result'],rec['reason']),(78,'SKIPPED','MEASUREMENT_NOISE'),r.stderr)
        self.assertIn('MEASUREMENT_NOISE',r.stderr);self.assertTrue(rec['proof_ok'])
    def t502(self,fault=False,identity_fault=False):
        """The M4T03A-502 case's workload: a child moved into a cgroup it made beside the work scope.

        `fault` ends it with exit 3 right after the mkdir. `identity_fault` raises after the move, where the identity
        file used to be written (LOW18-R-154/155, LOW18-R-100). The cgroup's path is written before the mkdir
        (LEAK-T502-CGROUP)."""
        cpu=sorted(os.sched_getaffinity(0))[0];info=self.dir/'moved.json';planned=self.dir/'sibling.json'
        created=self.dir/'t502-created.json'
        code=('import json,os,subprocess,sys,time\n'
              'cg=open("/proc/self/cgroup").read().split("::",1)[1].strip()\n'
              f'sib=os.path.join("/sys/fs/cgroup"+os.path.dirname(cg),"hoh-m4-t502-{os.getpid()}-{time.monotonic_ns()}")\n'
              # The path is durable before mkdir. After mkdir the directory's own identity is durable, and only then
              # may the fault fire (LOW18-R-154). The spinner's pid and start time are durable before the move
              # (LOW18-R-155); a fault after the move still leaves that record.
              f'open("{planned}.part","w").write(json.dumps({{"dir":sib}}));os.rename("{planned}.part","{planned}")\n'
              'os.mkdir(sib)\n'
              'st=os.stat(sib)\n'
              f'open("{created}.part","w").write(json.dumps({{"dir":sib,"dev":st.st_dev,"ino":st.st_ino}}));os.rename("{created}.part","{created}")\n'
              +('sys.exit(3)\n' if fault else '')+
              f'p=subprocess.Popen([sys.executable,"-c","import os\\nos.sched_setaffinity(0,{{{cpu}}})\\nwhile True:pass"],'
              'stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)\n'
              'start=open(f"/proc/{p.pid}/stat","rb").read().rsplit(b")",1)[1].split()[19].decode()\n'
              f'open("{info}.part","w").write(json.dumps({{"pid":p.pid,"start":start,"dir":sib,"dev":st.st_dev,"ino":st.st_ino}}));'
              f'os.rename("{info}.part","{info}")\n'
              'open(os.path.join(sib,"cgroup.procs"),"w").write(str(p.pid))\n'
              +('raise RuntimeError("identity write failed after the move")\n' if identity_fault else '')+
              'time.sleep(6)\n')
        def cleanup():
            # Every path: kill the spinner by the identity written before the move, and cgroup.kill the planned
            # cgroup when that file exists (a fault that never wrote the identity still empties it). Then rmdir.
            problems=[]
            if info.exists():
                m=json.loads(info.read_text())
                if alive(m['pid'],m['start']):sigkill_gone_ok(m['pid'])
                try:wait_for(lambda:not alive(m['pid'],m['start']),10,'the moved spinner ended')
                except AssertionError as exc:problems.append(str(exc))
            if planned.exists():
                sib=Path(json.loads(planned.read_text())['dir']);kill=sib/'cgroup.kill'
                if kill.exists():
                    try:kill.write_text('1')
                    except OSError as exc:problems.append(f'{kill}: {exc}')
                end=time.monotonic()+10
                while True:
                    try:os.rmdir(sib);break
                    except FileNotFoundError:break
                    except OSError as exc:
                        if time.monotonic()>end:problems.append(f'{sib}: {exc}');break
                        time.sleep(0.05)
            if problems:raise AssertionError('; '.join(problems))
        def safety():
            # Not the behaviour under test: if cleanup() left the cgroup, end it by cgroup.kill so a red run does not
            # leak the spinner. Registered after cleanup(), so it runs first.
            if not planned.exists():return
            try:
                sib=Path(json.loads(planned.read_text())['dir']);kill=sib/'cgroup.kill'
                if kill.exists():kill.write_text('1')
                os.rmdir(sib)
            except (OSError,json.JSONDecodeError,KeyError):
                pass
        self.addCleanup(cleanup);self.addCleanup(safety)
        return cpu,code,info,planned,cleanup,created
    def test_low18_leak_t502_a_case_that_fails_midway_removes_its_sibling_cgroup(self):
        # LEAK-T502-CGROUP / LOW18-R-154: the case's cleanup knew the sibling cgroup only from the file written after
        # the move, so a workload that failed between the mkdir and that file left an empty hoh-m4-t502-* cgroup.
        # The path is written before the mkdir. The fault point and the directory's identity are proved before cleanup
        # (a run that never mkdir'd, or whose mkdir was refused, must not pass).
        cpu,code,_info,planned,cleanup,created=self.t502(fault=True)
        self.wrap(sys.executable,'-c',code,extra=['--cpus',str(cpu)])
        self.assertTrue(created.is_file(),'the mkdir fault point was not reached')
        recorded=json.loads(created.read_text())
        sib=Path(recorded['dir'])
        self.assertEqual(sib,Path(json.loads(planned.read_text())['dir']))
        self.assertTrue(sib.exists(),'the directory did not exist before cleanup')
        st=sib.stat()
        self.assertEqual((st.st_dev,st.st_ino),(recorded['dev'],recorded['ino']),recorded)
        cleanup()
        self.assertFalse(sib.exists(),f'the sibling cgroup {sib} was left behind')
    def test_low18_r155_a_move_then_a_failed_identity_write_is_still_cleaned_up(self):
        # LOW18-R-155 / LOW18-R-100: the spinner is moved, then the identity write fails. Cleanup must still end it
        # (by the identity persisted before the move, or by cgroup.kill) and remove the sibling cgroup.
        cpu,code,info,planned,cleanup,_created=self.t502(identity_fault=True)
        self.wrap(sys.executable,'-c',code,extra=['--cpus',str(cpu)])
        sib=Path(json.loads(planned.read_text())['dir'])
        self.assertTrue(sib.exists(),'the moved-into cgroup did not exist before cleanup')
        self.assertTrue(info.is_file(),'the identity was not persisted before the move')
        moved=json.loads(info.read_text())
        self.assertEqual(Path(moved['dir']),sib)
        self.assertTrue(alive(moved['pid'],moved['start']),'the spinner was not alive in the sibling before cleanup')
        cleanup()
        self.assertFalse(sib.exists(),f'the sibling cgroup {sib} was left behind')
        self.assertFalse(alive(moved['pid'],moved['start']),'the spinner outlived the cleanup')
    def test_a_descendant_moved_into_a_self_made_sibling_cgroup_is_unregistered_load_78(self):
        # M4T03A-502: the same user can move a child of the workload into a cgroup it made beside the work scope; the
        # cleanup cannot see it (a residual without privilege), so the noise verdict counts it as unregistered load and
        # the measurement is skipped 78, never passed.
        cpu,code,info,_planned,_cleanup,_created=self.t502()
        r=self.wrap(sys.executable,'-c',code,extra=['--cpus',str(cpu)])
        moved=json.loads(info.read_text());rec=self.record()
        self.assertTrue(rec['proof_ok'],rec)
        self.assertNotIn('hoh-m4-work-',lifecycle.cgroup_of(moved['pid']),'the spinner never left the work scope')
        verdict=rec['cleanup']['verdict']
        self.assertEqual((verdict['status'],r.returncode,rec['reason']),('NOISE',78,'MEASUREMENT_NOISE'),(verdict,r.stderr))
        pids=[t['pid'] for t in verdict['evidence'].get('unregistered_workload',[])]
        self.assertIn(moved['pid'],pids,verdict)
    def test_c5f2_a_descendants_transient_scope_is_registered_and_ended_and_a_strangers_is_not(self):
        # C5F-2 (ADR-042 decision 4 amendment): the workload starts a transient scope of the real manager, as hoh-client
        # starts the product's host; the guardian registers it at its first sight and the cleanup ends it. A scope this
        # test starts meanwhile (not a descendant of the wrapper) is first seen, not proven, and never touched.
        info,go=self.dir/'scope.json',self.dir/'go'
        literal='--expand-environment=no' if lifecycle.systemd_run_version()>=254 else ''  # $$ is the inner shell's
        script=(f'systemd-run --user --scope --quiet --collect {literal} -- bash -c \'echo "$$ $(cut -d" " -f22 /proc/$$/stat)" > {info}.part; '
                f'mv {info}.part {info}; exec sleep 600\' & '
                f'while [ ! -e {go} ]; do sleep 0.05; done')
        p=self.wrap('bash','-c',script,wait=False)
        def stop():  # the workload ends at go; the scratch directory goes only after the wrapper's proof
            if p.poll() is None:
                go.write_text('')
                try:p.wait(timeout=90)
                except subprocess.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.wait()
        self.addCleanup(stop)
        self.ready_files(info,p=p)
        ident=self.ident_file(info);self.addCleanup(self.kill_ids,[ident])
        ours=lifecycle.cgroup_of(ident[0])
        stranger=subprocess.Popen(['systemd-run','--user','--scope','--quiet','--collect','--','sleep','600'])
        self.addCleanup(lambda:(stranger.kill(),stranger.wait()))
        wait_for(lambda:transient_scope(lifecycle.cgroup_of(stranger.pid)),10,'the stranger is in its scope')
        theirs=lifecycle.cgroup_of(stranger.pid)
        def sights():
            path=self.out/'guardian/guardian.jsonl'
            rows=[json.loads(x) for x in path.read_text().splitlines()] if path.exists() else []
            return {r['cgroup']:r for r in rows if r.get('event')=='scope_first_sight'}
        wait_for(lambda:ours in sights() and theirs in sights(),10,'both scopes were first seen')
        time.sleep(1.5)  # past the sampling period: a noise window carries both first sights
        go.write_text('');p.wait(timeout=90)
        seen=sights();rec=self.record();cleanup=json.loads((self.out/'guardian/cleanup.json').read_text())
        self.assertTrue(seen[ours]['proof']['proven'],seen[ours]);self.assertTrue(seen[ours]['registered'])
        self.assertEqual(seen[theirs]['proof'],{'proven':False,'why':f'process {stranger.pid} is not a descendant of the runner'})
        rows={r['name']:r for r in cleanup['steps']['scopes']}
        name=ours.rsplit('/',1)[1]
        self.assertEqual(rows[name]['role'],'descendant',rows)
        self.assertIn(rows[name]['result'],('removed','empty'),rows[name])
        self.assertNotIn(theirs.rsplit('/',1)[1],rows)
        self.assertTrue(cleanup['ok'],cleanup);self.assertTrue(rec['proof_ok'])
        self.assertFalse(alive(*ident),'the descendant scope outlived the cleanup')
        self.assertIsNone(stranger.poll(),'the cleanup touched a scope it never registered')
        verdict=rec['cleanup']['verdict']
        self.assertGreaterEqual(verdict['scopes']['adopted'],1,verdict)
        self.assertEqual(p.returncode,self.expected_exit(rec),rec)
    def test_c5fix2_a_a_service_the_workload_marks_is_registered_and_ended_and_an_unmarked_one_is_not(self):
        # C5-FIX2 (a): a transient service the measured run starts carries the measurement's mark (HOH_M4_ORIGIN, the
        # exec ids of every enclosing measurement) in its unit environment; the guardian reads it through the manager,
        # registers the service and the cleanup ends it. An unmarked service (this test's own) stays noise, untouched.
        info,go,exec_id=self.dir/'origin',self.dir/'go',f'c5f2a{os.getpid()}'
        marked,plain=f'hoh-c5fix2-{os.getpid()}-m.service',f'hoh-c5fix2-{os.getpid()}-p.service'
        for u in (marked,plain):
            self.addCleanup(lambda u=u:subprocess.run(['systemctl','--user','stop',u],capture_output=True,timeout=20))
        script=(f'echo "$HOH_M4_ORIGIN" > {info}.part; mv {info}.part {info}; '
                f'systemd-run --user --quiet --collect --unit={marked} -p RuntimeMaxSec=120 '
                f'"--setenv=HOH_M4_ORIGIN=$HOH_M4_ORIGIN" -- sleep 600; '
                f'while [ ! -e {go} ]; do sleep 0.05; done')
        p=self.wrap('bash','-c',script,extra=['--exec-id',exec_id],wait=False,env=dict(os.environ,HOH_M4_ORIGIN='outer-x'))
        def stop():
            if p.poll() is None:
                go.write_text('')
                try:p.wait(timeout=90)
                except subprocess.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.wait()
        self.addCleanup(stop)
        self.ready_files(info,p=p)
        self.assertEqual(info.read_text().split(),['outer-x',exec_id])
        started=subprocess.run(['systemd-run','--user','--quiet','--collect',f'--unit={plain}','-p','RuntimeMaxSec=120',
                                '--','sleep','600'],capture_output=True,text=True,timeout=30)
        self.assertEqual(started.returncode,0,started.stderr)
        def cgroup(u):
            return subprocess.run(['systemctl','--user','show','-p','ControlGroup','--value',u],capture_output=True,
                                  text=True,timeout=15).stdout.strip()
        wait_for(lambda:cgroup(marked) and cgroup(plain),15,'both services run')
        ours,theirs=cgroup(marked),cgroup(plain)
        def sights():
            path=self.out/'guardian/guardian.jsonl'
            rows=[json.loads(x) for x in path.read_text().splitlines()] if path.exists() else []
            return {r['cgroup']:r for r in rows if r.get('event')=='scope_first_sight'}
        wait_for(lambda:ours in sights() and theirs in sights(),15,'both services were first seen')
        go.write_text('');p.wait(timeout=90)
        seen=sights();rec=self.record();cleanup=json.loads((self.out/'guardian/cleanup.json').read_text())
        self.assertIn('--setenv=HOH_M4_ORIGIN=outer-x',rec['guardian']['argv'],'the guardian unit carries the caller\'s mark')
        self.assertTrue(seen[ours]['proof']['proven'],seen[ours]);self.assertTrue(seen[ours]['registered'])
        self.assertFalse(seen[theirs]['proof']['proven']);self.assertIn('mark',seen[theirs]['proof']['why'])
        self.assertNotIn('Environment',json.dumps(seen),'no unit environment is copied into the records')
        rows={r['name']:r for r in cleanup['steps']['scopes']}
        self.assertEqual(rows[marked]['role'],'descendant',rows);self.assertIn(rows[marked]['result'],('removed','empty'))
        self.assertNotIn(plain,rows);self.assertTrue(cleanup['ok'],cleanup)
        state=lambda u:subprocess.run(['systemctl','--user','show','-p','ActiveState','--value',u],  # noqa: E731
                                      capture_output=True,text=True,timeout=15).stdout.strip()
        self.assertNotEqual(state(marked),'active','the marked service outlived the cleanup')
        self.assertEqual(state(plain),'active','the cleanup touched a service it never registered')
    def test_c5fix3_a_a_measurement_nested_in_the_measured_run_is_proven_by_the_outer_guardian(self):
        # DC-C5-NESTED (a), regression: an m4measure the measured run starts (as crates/hoh-app/tests/m4measure.rs does:
        # inherited measurement context removed, HOH_M4_ORIGIN kept) runs its guardian with the outer mark and its work
        # scope as a descendant of the outer runner, so the outer guardian proves and registers both. Attempt 4's
        # unproven hoh-m4-guardian-*/hoh-m4-work-* units were not of this kind: their member chains led to bundle runs
        # outside the measured run (C5-FIX3 (e)).
        outer=f'c5f3a{os.getpid()}';inner=f'{outer}in'
        inner_locks=self.dir/'inner-locks';ls=locks.LockSet.fixture(inner_locks);locks.fixture_init(ls)
        units=(f'hoh-m4-guardian-{inner}.service',f'hoh-m4-work-{inner}.scope')
        for u in units+(f'hoh-m4-guardian-{outer}.service',f'hoh-m4-work-{outer}.scope'):
            self.addCleanup(lambda u=u:subprocess.run(['systemctl','--user','stop',u],capture_output=True,timeout=20))
        nested=['env','-u','HOH_M4_LOCKS','-u','HOH_M4_GUARDIAN','-u','HOH_M4_EXEC_ID','-u','HOH_M4_OUT',sys.executable,'-c',
                "import os, sys; os.closerange(3, os.sysconf('SC_OPEN_MAX')); os.execvp(sys.argv[1], sys.argv[1:])",
                sys.executable,str(PKG),'exclusive','--fixture-locks',str(inner_locks),'--wait-cap','2',
                '--out',str(self.dir/'inner-out'),'--exec-id',inner,'--','sleep','3']
        # The inner measurement sees the outer one's processes on its CPUs (its own NOISE, exit 78): not what is tested.
        p=self.wrap('sh','-c','"$@" || true','sh',*nested,extra=['--exec-id',outer],timeout=180,
                    env=dict(os.environ,HOH_M4_ORIGIN='outer-x'))
        rows=[json.loads(x) for x in (self.out/'guardian/guardian.jsonl').read_text().splitlines()]
        seen={r['scope']:r for r in rows if r.get('event')=='scope_first_sight'}
        inner_rec=json.loads((self.dir/'inner-out/wrapper.json').read_text())
        self.assertIn(f'--setenv=HOH_M4_ORIGIN=outer-x {outer}',inner_rec['guardian']['argv'],inner_rec['guardian']['argv'])
        for u in units:
            with self.subTest(unit=u):
                self.assertIn(u,seen,sorted(seen))
                self.assertTrue(seen[u]['proof']['proven'],seen[u]);self.assertTrue(seen[u]['registered'],seen[u])
        verdict=self.record()['cleanup']['verdict']
        self.assertFalse([cg for cg in verdict.get('unregistered_by_cgroup',{}) if inner in cg],verdict)
        self.assertEqual(p.returncode,self.expected_exit(self.record()),p.stderr[-2000:])
    def test_dc_c5_iso_the_wrapper_records_the_cpus_it_observed_at_admission_and_at_the_end(self):
        # DC-C5-ISO: m4measure changes no unit's CPUs (the isolation is the operator's step, scripts/dev/
        # measure_isolation.py); with both locks held it reads the AllowedCPUs and effective CPUs of the units outside the
        # measurement, and again before the locks go, into wrapper.json.
        r=self.wrap('true',extra=['--cpus','0,1'])
        rec=self.record();self.assertEqual(r.returncode,self.expected_exit(rec),r.stderr)
        iso=rec['cpu_isolation'];self.assertEqual((iso['mode'],iso['measured']),('observed','0-1'),iso)
        self.assertNotIn('applied',iso)
        for at in ('at_admission','at_end'):
            units=[u['unit'] for u in iso[at]['units']]
            self.assertIn('system.slice',units,iso[at]);self.assertNotIn('app.slice',units)
            self.assertTrue(all({'allowed','effective','on_measured'}<=set(u) for u in iso[at]['units']),iso[at])
        hello=next(json.loads(x)['mono'] for x in (self.out/'guardian/guardian.jsonl').read_text().splitlines() if '"hello"' in x)
        self.assertLess(iso['at_admission']['mono'],hello,'observed with both locks held, before the guardian samples')
        self.assertLessEqual(iso['at_end']['mono'],rec['released']['closed_mono'])
        gone=subprocess.run(CLI+['exclusive','--fixture-locks',str(self.locks),'--out',str(self.dir/'o2'),
                                 '--isolation-tools',str(self.dir),'--','true'],capture_output=True,text=True)
        self.assertEqual(gone.returncode,2,'the --isolation-tools seam is gone with the step')
    def test_c5fix_356_a_marked_service_with_restart_always_stays_stopped_after_the_cleanup(self):
        # C5FIX-356: the cleanup ends a registered (marked) service through its manager, guarded by the InvocationID of
        # its first sight: Restart=always does not bring it back after the proof, as it did after a cgroup kill alone.
        go,exec_id=self.dir/'go',f'c5f356{os.getpid()}'
        unit=f'hoh-c5fix356-{os.getpid()}.service'
        self.addCleanup(lambda:subprocess.run(['systemctl','--user','stop',unit],capture_output=True,timeout=30))
        script=(f'systemd-run --user --quiet --collect --unit={unit} -p RuntimeMaxSec=120 -p Restart=always '
                f'-p RestartSec=200ms "--setenv=HOH_M4_ORIGIN=$HOH_M4_ORIGIN" -- sleep 600; '
                f'while [ ! -e {go} ]; do sleep 0.05; done')
        p=self.wrap('bash','-c',script,extra=['--exec-id',exec_id],wait=False)
        def stop():
            if p.poll() is None:
                go.write_text('')
                try:p.wait(timeout=90)
                except subprocess.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.wait()
        self.addCleanup(stop)
        def show(*props):
            out=subprocess.run(['systemctl','--user','show',unit,'-p',','.join(props)],capture_output=True,text=True,
                               timeout=15).stdout
            return dict(line.split('=',1) for line in out.splitlines() if '=' in line)
        wait_for(lambda:show('ActiveState').get('ActiveState')=='active',15,'the marked service runs')
        cg=show('ControlGroup')['ControlGroup']
        def sight():
            path=self.out/'guardian/guardian.jsonl'
            rows=[json.loads(x) for x in path.read_text().splitlines()] if path.exists() else []
            return next((r for r in rows if r.get('event')=='scope_first_sight' and r['cgroup']==cg),None)
        wait_for(lambda:sight() is not None,15,'the guardian saw the marked service')
        self.assertTrue(sight()['registered'],sight())
        go.write_text('');p.wait(timeout=90)
        rec=self.record();cleanup=json.loads((self.out/'guardian/cleanup.json').read_text())
        self.assertTrue(cleanup['ok'],cleanup);self.assertTrue(rec['proof_ok'])
        end=time.monotonic()+3
        while time.monotonic()<end:  # RestartSec is 200 ms: a restart would show within this
            state=show('LoadState','ActiveState','SubState','NRestarts')
            self.assertNotIn(state.get('ActiveState'),('active','activating','reloading'),state)
            time.sleep(0.1)
        rows=[r for r in cleanup['steps']['scopes'] if r.get('name')==unit]
        self.assertTrue(rows and all(r.get('manager',{}).get('stopped') for r in rows),rows)
    def test_c5fix_201_a_guardian_killed_after_a_registration_leaves_its_scope_to_the_wrappers_cleanup(self):
        # C5FIX-201/204: the guardian dies between a first-sight registration and its log (here it blocks on a FIFO in
        # place of guardian.jsonl and is SIGKILLed there). The registration is already durable, so the wrapper's own
        # cleanup ends the scope, whose process ignores SIGTERM (cgroup.kill after the grace).
        readers=[]
        self.addCleanup(lambda:[os.close(fd) for fd in readers])
        info,go=self.dir/'scope.json',self.dir/'go'
        literal='--expand-environment=no' if lifecycle.systemd_run_version()>=254 else ''
        inner=f'trap "" TERM; echo "$$ $(cut -d" " -f22 /proc/$$/stat)" > {info}.part; mv {info}.part {info}; while :; do sleep 1; done'
        script=(f'while [ ! -e {go} ]; do sleep 0.05; done; '
                f'systemd-run --user --scope --quiet --collect {literal} -- bash -c {shlex.quote(inner)} & wait')
        exec_id=f'c5fix201x{os.getpid()}'
        for name in (f'hoh-m4-work-{exec_id}.scope',f'hoh-m4-guardian-{exec_id}.service'):  # this test's own units
            self.addCleanup(lambda name=name:subprocess.run(['systemctl','--user','kill','-s','KILL',name],capture_output=True,timeout=20))
        self.addCleanup(lambda:info.exists() and self.kill_ids([self.ident_file(info)]))
        p=self.wrap('bash','-c',script,extra=['--exec-id',exec_id],wait=False)
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        man=self.out/'guardian/manifest.json';log=self.out/'guardian/guardian.jsonl'
        def manifest():
            try:return json.loads(man.read_text())['manifest']
            except (OSError,ValueError,KeyError):return None
        wait_for(lambda:(manifest() or {}).get('processes') and any(x['role']=='workload' for x in manifest()['processes']),30,'workload')
        guardian=self.record()['guardian']['identity']
        def blocked():  # the guardian's serve loop waits in open() for a reader of its log
            try:return Path(f'/proc/{guardian["pid"]}/wchan').read_text().strip()=='wait_for_partner'
            except OSError:return False
        saved=log.read_bytes();log.unlink();os.mkfifo(log);through=[];log_fifo=self.dir/'log.fifo'
        def restore_log():
            if log.is_fifo():
                # Switch future opens back to the regular log, then release any old blocked open. Append its
                # drained bytes too (the old cleanup wrote the log before draining and lost those bytes).
                log_fifo.unlink(missing_ok=True);os.link(log,log_fifo)
                log.unlink();log.write_bytes(saved+b''.join(through));restored=len(through)
                try:
                    while blocked():  # a guardian still waiting on the FIFO's inode goes on with its own cleanup
                        read_fifo_log(log_fifo,through,readers)
                finally:
                    with log.open('ab') as f:f.write(b''.join(through[restored:]))
        self.addCleanup(restore_log)
        go.write_text('')
        def registered():
            return any(s.get('role')=='descendant' and transient_scope(s.get('cgroup')) for s in (manifest() or {}).get('scopes',[]))
        end=time.monotonic()+30
        while True:
            self.assertLess(time.monotonic(),end,'the guardian never blocked on its log with the scope registered')
            if not (info.exists() and blocked()):
                time.sleep(0.02);continue
            if registered():
                break  # blocked at a log with the registration already durable: C5FIX-201's window
            retire_fifo(log,log_fifo)  # the next open blocks even if it beats this reader's EOF/close
            line=read_fifo_log(log_fifo,through,readers)  # another event's log, or the defect
            rows=[json.loads(x) for x in line.splitlines() if x.strip()]
            self.assertFalse(any(r.get('event')=='scope_first_sight' and transient_scope(r.get('cgroup','')) and r.get('registered')
                                 for r in rows),'the first sight was logged before its registration was durable')
        self.assertTrue(alive(guardian['pid'],guardian['start']))
        os.kill(guardian['pid'],signal.SIGKILL)
        restore_log()
        wait_for(info.exists,10,'the scope\'s process wrote its identity')
        ident=self.ident_file(info);self.addCleanup(self.kill_ids,[ident])
        p.wait(timeout=90)
        self.assertEqual(readers,[])
        self.assertFalse('BrokenPipeError' in (self.out/'guardian/guardian.out').read_text(),'guardian log write hit BrokenPipeError')
        rec=self.record();own=json.loads((self.out/'wrapper-cleanup.json').read_text())
        self.assertEqual((rec['reason'],rec['cleanup']['by'],rec['proof_ok']),('guardian_died','wrapper',True),rec)
        rows=[r for r in own['steps']['scopes'] if r.get('role')=='descendant']
        self.assertEqual(len(rows),1,own['steps']['scopes'])
        self.assertIn(rows[0]['result'],('removed','empty'),rows[0])
        self.assertIn('cgroup.kill',json.dumps(rows[0]['actions']),'the member ignored SIGTERM: cgroup.kill ended it')
        self.assertFalse(alive(*ident),'the registered scope outlived the wrapper\'s cleanup')
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))
    def test_a_noise_verdict_survives_the_wrappers_own_cleanup(self):
        # M4T03A-200 (E2): the guardian records a NOISE verdict, then dies at the cleanup barrier after a workload that
        # exited 0; the wrapper's own cleanup keeps that verdict: 78 MEASUREMENT_NOISE, not 0.
        cpu=sorted(os.sched_getaffinity(0))[0];barrier=self.dir/'barrier';exec_id=f't{os.getpid()}-{time.monotonic_ns()}'
        spin=subprocess.Popen([sys.executable,'-c',f'import os;os.sched_setaffinity(0,{{{cpu}}})\nwhile True:pass'])
        self.addCleanup(spin.wait);self.addCleanup(spin.kill)
        p=subprocess.Popen(CLI+['exclusive','--fixture-locks',str(self.locks),'--wait-cap','2','--out',str(self.out),'--exec-id',exec_id,
                                '--cpus',str(cpu),'--barrier',str(barrier),'--','sleep','2.5'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        self.addCleanup(lambda:p.poll() is None and (barrier.write_text(''),p.kill(),p.wait()))
        self.ready_files(self.out/'guardian/noise-verdict.json',p=p)
        self.assertEqual(json.loads((self.out/'guardian/noise-verdict.json').read_text())['status'],'NOISE')
        k=subprocess.run(['systemctl','--user','kill','-s','KILL',f'hoh-m4-guardian-{exec_id}.service'],capture_output=True,text=True,timeout=15)
        self.assertEqual(k.returncode,0,k.stderr)
        wait_for(lambda:unit_state(f'hoh-m4-guardian-{exec_id}.service') in ('inactive','failed',''),10,'the guardian died')
        barrier.write_text('');_,err=p.communicate(timeout=60)
        rec=self.record()
        self.assertEqual(rec['cleanup']['by'],'wrapper',rec);self.assertEqual(rec['cleanup']['verdict']['status'],'NOISE',rec['cleanup'])
        # C5FIX3-R-300/351: the recorded verdict is frozen; the wrapper's re-read is recorded beside it.
        self.assertEqual(rec['cleanup']['declared_rebind'],{'changes':[],'verdict':'frozen'},rec['cleanup'])
        self.assertEqual((p.returncode,rec['result'],rec['reason']),(78,'SKIPPED','MEASUREMENT_NOISE'),err)
    def test_a_cleanup_proof_that_keeps_failing_keeps_both_locks_until_it_holds(self):
        # M4T03A-201 / DC-M4T03A (1), M4T03A-203: a registered cgroup whose cgroup.kill this user may not write (the test
        # took the write bit) and whose process ignores SIGTERM can never be proven empty. Past the cleanup deadline
        # both the guardian and the wrapper keep failing: competitors get 78 the whole time, each records the failure,
        # the wrapper reports and records every overdue pass, and nobody releases until the test ends the process.
        if os.geteuid()==0:self.skipTest('root writes cgroup.kill whatever its mode')
        stub=lifecycle.Scoped([sys.executable,'-c','import signal,time\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\ntime.sleep(600)'],
                              f'hoh-m4-t201-{os.getpid()}-{time.monotonic_ns()}.scope',300)
        self.assertIsNotNone(stub.cgroup);stub.release()
        kill_file=lifecycle.cgroup_dir(stub.cgroup)/'cgroup.kill';mode=os.stat(kill_file).st_mode&0o777
        self.addCleanup(lambda:(lifecycle.send_child(stub.child,signal.SIGKILL),stub.child.wait(timeout=30)))
        os.chmod(kill_file,0o444);self.addCleanup(lambda:kill_file.exists() and os.chmod(kill_file,mode))
        item=json.dumps({'kind':'cgroup','path':stub.cgroup,'role':'stubborn'});ready=self.dir/'ready'
        err=open(self.dir/'wrapper.stderr','w');self.addCleanup(err.close)
        p=subprocess.Popen(CLI+['exclusive','--fixture-locks',str(self.locks),'--wait-cap','2','--out',str(self.out),'--cleanup-s','3','--proof-s','1','--',
                                'bash','-c',f"{sys.executable} {PKG} register '{item}' > /dev/null && echo ok > {ready}"],
                           stdout=subprocess.DEVNULL,stderr=err,start_new_session=True)
        self.addCleanup(lambda:p.poll() is None and (os.killpg(p.pid,signal.SIGKILL),p.wait()))
        self.ready_files(ready,p=p)
        end=time.monotonic()+30
        while not (self.out/'wrapper-cleanup-failed.json').exists():
            self.assertIsNone(p.poll(),'the wrapper ended without a proof')
            self.assertFalse((self.out/'guardian/released.json').exists(),'the guardian released without a proof')
            self.assertLess(time.monotonic(),end,'the wrapper\'s own cleanup never failed past the deadline');time.sleep(0.05)
        end=time.monotonic()+6
        while time.monotonic()<end:
            self.assertFalse(free(self.ls.slot) or free(self.ls.measure),'a lock went without a proof')
            self.assertIsNone(p.poll(),'the wrapper ended without a proof');time.sleep(0.25)
        comp=subprocess.run(CLI+['exclusive','--fixture-locks',str(self.locks),'--wait-cap','1','--out',str(self.dir/'competitor'),'--','true'],
                            capture_output=True,text=True,timeout=30)
        self.assertEqual(comp.returncode,78,comp.stderr)
        self.assertTrue((self.out/'guardian/cleanup-failed.json').exists())
        self.assertFalse((self.out/'guardian/released.json').exists());self.assertFalse((self.out/'wrapper-cleanup.json').exists())
        rec=json.loads((self.out/'wrapper.json').read_text()) if (self.out/'wrapper.json').exists() else {}
        self.assertNotIn('released',rec);self.assertNotIn('exit',rec)
        overdue=(self.out/'wrapper-cleanup-overdue.jsonl').read_text().splitlines()
        self.assertGreaterEqual(len(overdue),4);self.assertIn('still populated',json.loads(overdue[-1])['problems'][0])
        self.assertGreaterEqual((self.dir/'wrapper.stderr').read_text().count('cleanup still unproven'),1)
        # The test ends the stubborn process itself; the next passes prove the cgroup empty and only then release.
        os.chmod(kill_file,mode);self.assertEqual(lifecycle.send_child(stub.child,signal.SIGKILL),'signalled');stub.child.wait(timeout=10)
        p.wait(timeout=60);rec=self.record()
        self.assertTrue(rec['proof_ok'],rec);self.assertEqual(rec['cleanup']['by'],'wrapper')
        wait_for(lambda:(self.out/'guardian/released.json').exists(),40,'the guardian proved and released too')
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))
    def test_a_held_registry_is_busy_within_the_admission_budget(self):
        # M4T03F1-002: the registry wait is part of the 2 s admission budget: with the registry held past it, exclusive
        # ends MEASUREMENT_BUSY (78) while it is still held, waited_s the real wait, nothing started, no lock kept.
        fd=os.open(self.ls.registry,os.O_RDWR|os.O_CREAT|os.O_CLOEXEC,0o644);self.addCleanup(os.close,fd)
        fcntl.flock(fd,fcntl.LOCK_EX);marker=self.dir/'started';t=time.monotonic()
        r=self.wrap('touch',str(marker),timeout=20)
        elapsed=time.monotonic()-t;rec=self.record();busy=self.record('busy.json')
        self.assertEqual((r.returncode,rec['reason']),(78,'MEASUREMENT_BUSY'),r.stderr)
        self.assertLess(elapsed,10);self.assertGreaterEqual(busy['waited_s'],1.9);self.assertLess(busy['waited_s'],elapsed)
        self.assertEqual([x['lock'] for x in busy['admission']],['registry'])
        self.assertFalse(marker.exists());self.assertNotIn('guardian',rec);self.assertFalse((self.out/'guardian').exists())
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))
    def test_an_unregistered_host_runs_nothing(self):
        # M4T03A-005 (Q4): without the lock policy `exclusive` is a FAIL: exit 1, no workload, no guardian.
        self.ls.conf.unlink();marker=self.dir/'started'
        r=self.wrap('touch',str(marker))
        rec=self.record()
        self.assertEqual((r.returncode,rec['reason']),(1,'MEASUREMENT_FACILITY_MISSING'),r.stderr)
        self.assertFalse(marker.exists());self.assertNotIn('guardian',rec);self.assertFalse((self.out/'guardian').exists())
    def test_the_allow_set_is_declared_item_by_item(self):
        # M4T03A-004: formal takes it from the frozen environment only; the CLI seam is component-only and recorded so.
        # A complete reference otherwise, old_schema_producer included (C5-FIX3: the admission checks it first).
        env=self.dir/'environment.json';marker=self.dir/'started';osp=__import__('reference').pin_values()
        limits={'debug_integration':1,'release_build':1,'fixture_verify':1,'backfill':1,'measure':1}
        r=self.wrap('touch',str(marker),extra=['--formal','--environment',str(env),'--declared-cgroup','/system.slice/a.service'])
        self.assertEqual(r.returncode,64,r.stderr);self.assertFalse(marker.exists())
        r=subprocess.run(CLI+['exclusive','--out',str(self.dir/'o-machine'),'--declared-cgroup','/system.slice/a.service','--','touch',str(marker)],
                         capture_output=True,text=True,timeout=30)
        self.assertEqual(r.returncode,64,r.stderr);self.assertFalse(marker.exists())
        for broad in ('/user.slice/user-1000.slice','/user.slice/user-1000.slice/user@1000.service','/user.slice/user-1000.slice/session-c1.scope'):
            with self.subTest(broad=broad):
                r=self.wrap('touch',str(marker),extra=['--declared-cgroup',broad])
                self.assertEqual(r.returncode,64,r.stderr);self.assertFalse(marker.exists())
                env.write_text(json.dumps({'m4_reference':{'phase_limits':limits,'declared_cgroups':[broad],
                                                         'fixture':'a'*64,'fixture_root':str(self.dir/'fixture'),
                                                         'old_schema_producer':osp}}))
                r=self.wrap('touch',str(marker),extra=['--formal','--environment',str(env)])
                self.assertEqual(r.returncode,1,r.stderr);self.assertIn('declared_cgroups',r.stderr)
                self.assertFalse(marker.exists());self.assertNotIn('guardian',self.record())
                import shutil;shutil.rmtree(self.out)
        env.write_text(json.dumps({'m4_reference':{'phase_limits':limits,'fixture':'a'*64,
                                                 'fixture_root':str(self.dir/'fixture'),'old_schema_producer':osp}}))
        r=self.wrap('touch',str(marker),extra=['--formal','--environment',str(env)])
        self.assertEqual(r.returncode,1,r.stderr);self.assertIn('declared_cgroups missing',r.stderr);self.assertFalse(marker.exists())
        import shutil;shutil.rmtree(self.out)
        r=self.wrap('true',extra=['--declared-cgroup','/system.slice/systemd-journald.service'])
        rec=self.record()
        self.assertEqual(rec['declared_cgroups'],{'source':'cli (component)','cgroups':['/system.slice/systemd-journald.service']})
        self.assertFalse(rec['gate'])
    def test_a_workload_runs_inside_a_verified_context_and_the_guardian_proves_cleanup(self):
        probe=f'import subprocess,sys;sys.exit(subprocess.run([sys.executable,{str(PKG)!r},"verify-inherited"]).returncode)'
        r=self.wrap(sys.executable,'-c',probe)
        rec=self.record();self.assertEqual(r.returncode,self.expected_exit(rec),r.stderr+r.stdout)
        ctx=json.loads(r.stdout);self.assertFalse(ctx['gate']);self.assertIsNotNone(ctx['guardian'])
        self.assertTrue(rec['proof_ok']);self.assertEqual(rec.get('cleanup_reason',rec['reason']),'normal')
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
        self.assertEqual(r.returncode,self.expected_exit(self.record()),r.stderr)
        reply=json.loads(r.stdout.splitlines()[0]);v=reply['verdict']
        self.assertIn(v['status'],('OK','NOISE'));self.assertGreaterEqual(v['windows'],2)
        self.assertNotIn('observation_gap',v['classes']);self.assertNotIn('lock_coverage_unverifiable',v['classes'])
        self.assertIn(f'verdict-exit={78 if v["status"]=="NOISE" else 0}',r.stdout)
        rows=(self.out/'guardian/noise-samples.jsonl').read_text().splitlines();self.assertGreaterEqual(len(rows),2)
    def test_a_guardian_that_died_before_the_hello_leaves_no_socket(self):
        # M4T03A-303: the hello fails because the guardian was SIGKILLed after it bound its socket; nothing started,
        # the wrapper's copies go, and the dead guardian's socket is removed by the wrapper.
        import argparse,wrapper
        exec_id=f't{os.getpid()}-{time.monotonic_ns()}';marker=self.dir/'started';real=wrapper.start_guardian
        def dying(*args):
            info=real(*args)
            k=subprocess.run(['systemctl','--user','kill','-s','KILL',info['unit']],capture_output=True,text=True,timeout=15)
            self.assertEqual(k.returncode,0,k.stderr)
            wait_for(lambda:unit_state(info['unit']) in ('inactive','failed',''),10,'the guardian died')
            return info
        wrapper.start_guardian=dying;self.addCleanup(setattr,wrapper,'start_guardian',real)
        sock=Path(os.environ.get('XDG_RUNTIME_DIR',f'/run/user/{os.getuid()}'),'hoh-m4',f'{exec_id}.sock')
        self.addCleanup(lambda:sock.unlink(missing_ok=True))
        a=argparse.Namespace(exec_id=exec_id,out=str(self.out),fixture_locks=str(self.locks),barrier=None,work_s=None,
                             cleanup_s=None,scope_max_s=None,proof_s=None,declared_cgroup=None,formal=False,wait_cap=2.0,
                             environment=str(self.dir/'environment.json'),cpus=[0])
        said=[];code=wrapper.exclusive(a,['touch',str(marker)],said.append)
        self.assertEqual(code,1,said);self.assertFalse(marker.exists())
        self.assertFalse(sock.exists(),f'the dead guardian\'s socket {sock} is left behind')
        self.assertTrue(free(self.ls.slot) and free(self.ls.measure))
    def test_an_inherited_slot_or_measurement_lock_descriptor_is_refused_at_once(self):
        # M4T03A-213: `flock <slot> m4measure exclusive ...` hands the wrapper the descriptor that holds the slot, so its
        # own exclusive request could only wait out the budget; it says why and exits 64 instead, starting nothing.
        for lock in (self.ls.slot,self.ls.measure):
            with self.subTest(lock=lock.name):
                out=self.dir/f'o-{lock.name}';marker=self.dir/'started';t=time.monotonic()
                r=subprocess.run(['flock',str(lock),*CLI,'exclusive','--fixture-locks',str(self.locks),'--wait-cap','2','--out',str(out),
                                  '--','touch',str(marker)],capture_output=True,text=True,timeout=60)
                self.assertEqual(r.returncode,64,r.stderr);self.assertLess(time.monotonic()-t,1.5)
                self.assertIn('inherited',r.stderr);self.assertFalse(marker.exists())
                self.assertEqual(json.loads((out/'wrapper.json').read_text())['reason'],'INHERITED_LOCK_DESCRIPTOR')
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
    def test_dry_run_success_never_becomes_measurement_evidence(self):
        # M4T03F2-L02: real phase/guardian/wrapper, fixture locks, no fixture_verify PASS.
        limits=json.dumps({p:5 for p in phases.PHASES})
        script=(f'{sys.executable} {PKG} phase measure --dry-run-limits {limits!r} -- true; echo phase-exit=$?; '
                f'{sys.executable} {PKG} teardown --group release; '
                f'{sys.executable} {PKG} verdict --final; echo verdict-exit=$?; exit 0')
        r=self.wrap('bash','-c',script)
        self.assertEqual(r.returncode,78,r.stdout+r.stderr)
        self.assertIn('phase-exit=0',r.stdout)
        self.assertIn('verdict-exit=78',r.stdout)
        rec=self.record()
        self.assertEqual((rec['result'],rec['reason']),('SKIPPED','DRY_RUN_LIMITS'),rec)
        self.assertTrue(rec['proof_ok']);self.assertIn('released',rec)
        verdict=rec['cleanup']['verdict']
        self.assertEqual(verdict['status'],'NON_MEASUREMENT')
        self.assertEqual(verdict['dry_run_phases'],['measure'])
        phase=self.record('m4/phases/measure.json')
        self.assertEqual((phase['status'],phase['formal'],phase['dry_run']),('PASS',False,True))
        final=self.record('m4/admission/record.json')['record']['verdict']
        self.assertEqual(final,verdict)

    def test_a_phase_over_its_limit_is_phase_timeout_and_later_phases_are_refused(self):
        limits=json.dumps({'debug_integration':1,'release_build':1,'fixture_verify':1,'backfill':1,'measure':1})
        script=(f'{sys.executable} {PKG} phase measure --dry-run-limits {limits!r} -- sleep 30; echo first=$?; '
                f'{sys.executable} {PKG} phase backfill --dry-run-limits {limits!r} -- true; echo second=$?')
        t=time.monotonic();r=self.wrap('bash','-c',script,extra=['--scope-max-s','30'])
        self.assertLess(time.monotonic()-t,40)
        self.assertIn('first=1',r.stdout);self.assertIn('second=1',r.stdout);self.assertIn('PHASE_TIMEOUT',r.stderr)
        rec=json.loads((self.out/'m4/phases/measure.json').read_text())
        diag=f'rec={rec!r}\nwrapper stderr:\n{r.stderr}'
        # DC-M4T03B (4): the phase's own scope ends no later than the work scope (30 s here), not at limit + 60 s.
        self.assertTrue(rec['scope']['unit'].startswith('hoh-m4-phase-'),diag);self.assertLessEqual(rec['scope']['runtime_max_s'],30,diag)
        self.assertEqual((rec['reason'],rec['phase'],rec['limit_seconds']),('PHASE_TIMEOUT','measure',1),diag)
        # The runner stops its phase through the leader's pidfd: SIGTERM reaches `sleep 30`, no cgroup.kill is needed.
        # CR046I-703: surface rec and the wrapper's stderr instead of a bare KeyError when stop_signals is absent.
        self.assertIn('stop_signals',rec,diag)
        self.assertEqual([(s['signal'],[x['result'] for x in s['sent'] if x['role']=='leader']) for s in rec['stop_signals']],
                         [('SIGTERM',['signalled'])],diag)
        self.assertGreaterEqual(rec['elapsed_seconds'],1,diag);self.assertFalse(rec['formal'],diag)
        self.assertEqual(json.loads((self.out/'m4/phases/backfill.json').read_text())['reason'],'PHASE_REFUSED')
        self.assertNotEqual(r.returncode,0);self.assertTrue(self.record()['cleanup']['timeouts'])
    def test_cr046i_703_phase_timeout_missing_stop_signals_includes_wrapper_stderr(self):
        # CR046I-703: when measure.json lacks stop_signals, the failure names stop_signals and the wrapper's stderr.
        from unittest import mock
        import types
        def fake_wrap(*a,**kw):
            (self.out/'m4/phases').mkdir(parents=True,exist_ok=True)
            (self.out/'m4/phases/measure.json').write_text(json.dumps({
                'scope':{'unit':'hoh-m4-phase-fake.scope','runtime_max_s':20},
                'reason':'PHASE_TIMEOUT','phase':'measure','limit_seconds':1,
            }))
            return types.SimpleNamespace(returncode=1,stdout='first=1\nsecond=1\n',
                                         stderr='PHASE_TIMEOUT\nwrapper-stderr-marker-703\n')
        with mock.patch.object(self,'wrap',side_effect=fake_wrap),self.assertRaises(AssertionError) as cm:
            self.test_a_phase_over_its_limit_is_phase_timeout_and_later_phases_are_refused()
        msg=str(cm.exception)
        self.assertIn('stop_signals',msg,msg);self.assertIn('wrapper-stderr-marker-703',msg,msg)
    def test_the_guardian_enforces_the_limit_of_a_phase_whose_runner_died(self):
        limits=json.dumps({'debug_integration':1,'release_build':1,'fixture_verify':1,'backfill':1,'measure':1})
        marker=self.dir/'sleeper'
        script=(f'{sys.executable} {PKG} phase measure --dry-run-limits {limits!r} -- bash -c "echo \\$\\$ > {marker}; exec sleep 60" & '
                f'pr=$!; while [ ! -s {marker} ]; do sleep 0.05; done; sleep 0.3; kill -9 $pr; sleep 9; echo workload-done')
        r=self.wrap('bash','-c',script)
        # The cleanup that PHASE_TIMEOUT starts ends every registered process, the workload included (DC-M4T03A 3).
        self.assertNotIn('workload-done',r.stdout,r.stderr)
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
        p=self.wrap('bash','-c',script,extra=['--scope-max-s','120'],wait=False);self.addCleanup(lambda:p.poll() is None and p.kill())
        end=time.monotonic()+30
        while not ready.exists():
            self.assertLess(time.monotonic(),end,'workload never got ready');self.assertIsNone(p.poll());time.sleep(0.1)
        man=json.loads((self.out/'guardian/manifest.json').read_text())['manifest']
        scope=next(x for x in man['scopes'] if x['role']=='outer');self.assertTrue(scope['cgroup'].endswith('/'+scope['name']),scope)
        props=subprocess.run(['systemctl','--user','show',scope['name'],'-p','RuntimeMaxUSec,TimeoutStopUSec,Delegate'],capture_output=True,text=True).stdout
        props=dict(l.split('=',1) for l in props.splitlines() if '=' in l)
        self.assertRegex(props['RuntimeMaxUSec'],r'^(1min [0-9]+s|2min|[0-9]+s)$','the outer scope ends no later than the work scope (120 s)')
        # M4T03A-503: its stop is bounded like every other scope's (SIGKILL after 5 s), not the manager's 90 s default.
        self.assertEqual((props['TimeoutStopUSec'],props['Delegate']),('5s','yes'),props)
        self.assertFalse(free(self.ls.slot))
        work=next(x for x in man['processes'] if x['role']=='workload');self.addCleanup(self.kill_ids,[(work['pid'],work['start'])])
        os.kill(p.pid,signal.SIGKILL);p.wait()  # the wrapper only: the guardian ends the rest (M4T03A-101)
        killed=time.monotonic()
        while not free(self.ls.measure):
            self.assertLess(time.monotonic()-killed,35,'locks still held 35 s after the kill');time.sleep(0.1)
        wait_for(lambda:(self.out/'guardian/released.json').exists(),10,'the guardian recorded its release')
        cleanup=json.loads((self.out/'guardian/cleanup.json').read_text())
        self.assertTrue(cleanup['ok'],cleanup);self.assertEqual(cleanup['trigger']['reason'],'runner_died')
        self.assertLessEqual(cleanup['proof_s'],30)
        rows={r['name']:r for r in cleanup['steps']['scopes']}
        self.assertIn(rows[scope['name']]['result'],('removed','empty'))
        self.assertFalse(Path('/sys/fs/cgroup',scope['cgroup'].lstrip('/')).exists())

def alive(pid,start):
    # FLK-20: a zombie has ended (it cannot run and holds no cgroup membership); reaping it is its parent's or the
    # subreaper's job, which under load can lag the cleanup's proof by a moment. Only a running process is alive; X is
    # the zombie that is being reaped right now (FLA-R-104).
    try:
        f=proc.stat_fields(pid);return f[19]==start and f[0] not in ('Z','X')
    except (OSError,IndexError):return False

class ExitDeadFrames(unittest.TestCase):
    """FLA-R-104: state X is EXIT_DEAD, the last moment of a reap (Z -> X -> gone): that process has ended, as a zombie has."""
    def test_flar104_alive_takes_exit_dead_as_ended(self):
        from unittest import mock
        for state,start,want in (('X','7',False),('Z','7',False),('S','7',True),('S','8',False)):
            with self.subTest(state=state,start=start),mock.patch.object(proc,'stat_fields',return_value=[state]+['0']*18+[start]):
                self.assertIs(alive(123,'7'),want)
    def test_flar104_the_child_poll_tests_ended_takes_exit_dead_as_ended(self):
        from unittest import mock
        for state,start,want in (('X','7',True),('Z','7',True),('S','7',False),('S','8',True)):
            frame=f'123 (a ) name) {state} {"0 "*18}{start} 0\n'.encode()
            with self.subTest(state=state,start=start),mock.patch('builtins.open',mock.mock_open(read_data=frame)):
                self.assertIs(T10S1ChildPoll.ended(123,'7'),want)

def guardian_said(state):
    """FLAKE-84: what a guardian left in its state directory, for the failure's message: the last 2000 characters at most
    of its output (a traceback), its log and its cleanup's record, which go with the test's directory. No value of an
    environment variable (8 characters or more) is in it, each has its variable's name instead."""
    values=sorted(((v,k) for k,v in os.environ.items() if len(v)>=8),key=lambda x:-len(x[0]));said=''
    for name in ('guardian.out','guardian.jsonl','cleanup.json'):
        try:text=(state/name).read_text(errors='replace') or '(empty)'
        except OSError:text='(absent)'
        for value,key in values:text=text.replace(value,f'<${key}>')
        said+=f'\n--- {name}: {text[-2000:]}'
    return said

def proc_state(pid,start):
    """The /proc state letter of the process (pid, start); None once that process is gone (no pid, or another start)."""
    try:
        f=proc.stat_fields(pid)
    except (OSError,IndexError):return None
    return f[0] if f[19]==start else None

def outliving(ids,until):
    """The processes of `ids` (pid, start) still alive at the monotonic time `until`, each as (pid, start, its /proc
    state): read every 10 ms from the first read on, so an end that lags the caller's proof is waited for, and a process
    that outlives `until` is reported then, not later."""
    while True:
        left=[(pid,start,proc_state(pid,start)) for pid,start in ids if alive(pid,start)]
        if not left or time.monotonic()>=until:return left
        time.sleep(0.01)

class Outliving(unittest.TestCase):
    """FLAKE-15 / S4FIX1-NOTE-3: the check after a cleanup's proof waits, up to its bound, for a process whose end lags
    the proof, and reports one that outlives the bound, with its /proc state, at the bound and not later."""
    def child(self,argv):
        p=subprocess.Popen(argv);self.addCleanup(lambda:p.poll() is None and (p.kill(),p.wait()))
        wait_for(lambda:proc_state(p.pid,locks.start_time(p.pid)) is not None,5,'child')
        return p,(p.pid,locks.start_time(p.pid))
    def test_flake15_a_process_whose_exit_lags_the_proof_is_waited_for_within_the_bound(self):
        p,ident=self.child(['sleep','0.3'])
        t=time.monotonic();left=outliving([ident],t+5)
        self.assertEqual(left,[],'a process ending 0.3 s later is waited for, not read once')
        self.assertLess(time.monotonic()-t,5)
    def test_flake15_a_process_that_outlives_the_bound_is_reported_with_its_state_at_the_bound(self):
        p,ident=self.child(['sleep','600'])
        t=time.monotonic();left=outliving([ident],t+0.5);took=time.monotonic()-t
        self.assertEqual([x[:2] for x in left],[ident]);self.assertIn(left[0][2],('S','R'),left)
        self.assertGreaterEqual(took,0.5,'polled until the bound');self.assertLess(took,3,'reported at the bound')

def transient_scope(cgroup):
    """Whether a cgroup path ends in a transient scope systemd-run made for a command without --unit: systemd 256+ names
    it run-p<pid>-i<invocation>.scope, 255 run-r<hex>.scope, older run-u<n>.scope (CI runners lag this machine)."""
    leaf=(cgroup or '').rsplit('/',1)[-1]
    return re.fullmatch(r'run-[0-9a-z-]+\.scope',leaf) is not None


def wait_for(cond,limit,what):
    end=time.monotonic()+limit
    while not cond():
        if time.monotonic()>end:raise AssertionError(f'{what}: not within {limit} s')
        time.sleep(0.05)

def wait_guardian(cond,limit,what,ended,said,*,death_is_failure):
    """R-155: an unexpected end fails at once. A timeout does too. Both include what the guardian said.
    ended() is the caller's choice: the wrapper, the guardian unit, or only the wrapper after the guardian is already dead."""
    end=time.monotonic()+limit
    while not cond():
        if death_is_failure and ended():
            raise AssertionError(f'{what}: the guardian died\n{said()}')
        if time.monotonic()>end:
            raise AssertionError(f'{what}: not within {limit} s\n{said()}')
        time.sleep(0.05)

class Cleanup(unittest.TestCase):
    """DC-M4T03A (3)/(4), DC-M4T03B: cleanup ends every registered process by pidfd (TERM, then KILL after a bounded
    grace) and every registered cgroup through cgroup.kill, never signals another identity, never uses killpg, and proves
    a registered scope empty only by its matching cgroup (gone, empty, or replaced by another inode) or by systemd
    confirming no such unit."""
    def setUp(self):
        self.m=lifecycle.Manifest(dict(os.environ));self.addCleanup(self.m.close)
        orig=lifecycle.KILL_GRACE if hasattr(lifecycle,'KILL_GRACE') else None
        lifecycle.KILL_GRACE=0.5
        self.addCleanup(setattr,lifecycle,'KILL_GRACE',orig)
        def no_killpg(*a):raise AssertionError(f'os.killpg{a}: a PGID is not an identity')
        real=lifecycle.os.killpg;lifecycle.os.killpg=no_killpg;self.addCleanup(setattr,lifecycle.os,'killpg',real)
    def spawn(self,code,**kw):
        p=subprocess.Popen([sys.executable,'-c',code],**kw);self.addCleanup(lambda:p.poll() is None and (p.kill(),p.wait()))
        return p
    def test_a_registered_process_that_ignores_sigterm_is_killed_and_proven_ended(self):
        p=self.spawn('import signal,time,sys\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\nprint("up",flush=True)\ntime.sleep(600)',stdout=subprocess.PIPE)
        self.addCleanup(p.stdout.close);p.stdout.readline();start=locks.start_time(p.pid)
        self.m.register({'kind':'process','pid':p.pid,'start':start,'role':'workload'})
        t=time.monotonic();r=self.m.cleanup(time.monotonic()+10);p.wait(timeout=5)
        self.assertTrue(r['ok'],r);self.assertLess(time.monotonic()-t,5)
        row=r['steps']['processes'][0];self.assertEqual((row['result'],row['signals']),('ended',['SIGTERM','SIGKILL']))
    def test_another_identity_is_never_signalled(self):
        p=self.spawn('import time;time.sleep(600)')
        wait_for(lambda:Path(f'/proc/{p.pid}/stat').exists(),5,'child')
        self.m.register({'kind':'process','pid':p.pid,'start':str(int(locks.start_time(p.pid))+1),'role':'stale'})
        r=self.m.cleanup(time.monotonic()+3)
        self.assertIsNone(p.poll());self.assertEqual(r['steps']['processes'][0]['signals'],[])
    def test_no_group_and_no_cgroup_without_an_object_or_around_the_guardian_is_registered(self):
        # DC-M4T03B (3): membership is a cgroup, never a PGID; a cgroup is recorded by its inode, so one that does not
        # exist records nothing; a cgroup containing the guardian or the runner would end them too.
        with self.assertRaisesRegex(ValueError,'unknown registration kind'):
            self.m.register({'kind':'group','pgid':os.getpid(),'leader_pid':os.getpid(),'leader_start':locks.start_time(os.getpid())})
        with self.assertRaisesRegex(ValueError,'does not exist'):
            self.m.register({'kind':'cgroup','path':f'/no-such-cgroup-m4t03-{os.getpid()}','role':'x'})
        own=lifecycle.Manifest({},['/user.slice/u/app.slice/hoh-m4-guardian-x.service']);self.addCleanup(own.close)
        for path in ('/','/user.slice/u','/user.slice/u/app.slice/hoh-m4-guardian-x.service'):
            with self.subTest(path=path),self.assertRaisesRegex(ValueError,'contains'):
                own.register({'kind':'cgroup','path':path,'role':'x'})
            with self.subTest(scope=path),self.assertRaisesRegex(ValueError,'contains'):
                own.register({'kind':'scope','name':'x.scope','cgroup':path,'role':'x'})
    def test_every_spelling_of_a_protected_cgroup_or_its_ancestor_is_refused(self):
        # M4T03A-500: a path is compared after normalisation and by device and inode, never as a string: dot, dot-dot,
        # trailing and doubled slashes of the guardian's or the runner's cgroup (or of a cgroup above it) are refused.
        mine=lifecycle.cgroup_of(os.getpid());self.assertTrue(mine.startswith('/')and mine!='/',mine)
        own=lifecycle.Manifest({},[mine]);self.addCleanup(own.close)
        parent,base=mine.rsplit('/',1);parent=parent or '/'
        spellings=[mine+'/.',f'{parent}/./{base}',f'{mine}/../{base}',mine+'/',mine+'//','/'+mine,mine.replace('/','//'),
                   mine.lstrip('/'),parent+'/',parent+'/.',f'{mine}/..','//']
        for path in spellings:
            with self.subTest(path=path),self.assertRaisesRegex(ValueError,'contains'):
                own.register({'kind':'cgroup','path':path,'role':'x'})
            with self.subTest(scope=path),self.assertRaisesRegex(ValueError,'contains'):
                own.register({'kind':'scope','name':'x.scope','cgroup':path,'role':'x'})
        self.assertEqual((own.cgroups,own.scopes),([],[]))
    def test_a_cgroup_removed_between_open_and_read_is_removed_not_an_error(self):
        # FLK-19: cgroupfs answers ENODEV for a file of a cgroup that was removed after the file was opened; the bundle
        # once failed in cleanup's settled() with that OSError while a scope's last process exited. A removed cgroup
        # is 'removed' (populated: None), whichever of the two answers the kernel gives.
        import errno
        from unittest import mock
        mine=lifecycle.cgroup_of(os.getpid());st=os.stat(lifecycle.cgroup_dir(mine))
        gone=OSError(errno.ENODEV,'No such device')
        with mock.patch.object(lifecycle.os,'read',side_effect=gone):
            self.assertEqual(lifecycle.cgroup_state(mine,(st.st_dev,st.st_ino)),'removed')
        with mock.patch.object(lifecycle.Path,'read_text',side_effect=gone):
            self.assertIsNone(lifecycle.populated(mine))
        other=OSError(errno.EIO,'Input/output error')
        with mock.patch.object(lifecycle.os,'read',side_effect=other),self.assertRaises(OSError):
            lifecycle.cgroup_state(mine,(st.st_dev,st.st_ino))
    def test_a_cgroup_is_recorded_by_device_and_inode_and_another_device_is_another_object(self):
        # M4T03A-504 (ADR-021): the identity is the pair; the same inode number on another device is not the cgroup.
        mine=lifecycle.cgroup_of(os.getpid());st=os.stat(lifecycle.cgroup_dir(mine))
        self.assertEqual(lifecycle.cgroup_id(mine),(st.st_dev,st.st_ino))
        self.assertEqual(lifecycle.cgroup_state(mine,(st.st_dev,st.st_ino)),'populated')
        other=(st.st_dev+1,st.st_ino)
        self.assertEqual(lifecycle.cgroup_state(mine,other),'replaced')
        self.assertEqual(lifecycle.cgroup_kill(mine,other),'replaced')
        self.assertEqual(lifecycle.cgroup_signal(mine,other,0),'replaced')
        m=lifecycle.Manifest({});self.addCleanup(m.close)
        rec=m.register({'kind':'cgroup','path':mine+'/','role':'x'})
        self.assertEqual((rec['path'],rec['dev'],rec['ino']),(mine,st.st_dev,st.st_ino))
        self.assertEqual(lifecycle.Manifest.restore({},m.describe()).held_cgroups()[0]['id'],(st.st_dev,st.st_ino))
    def scoped(self,argv,tag):
        unit=f'hoh-m4-t{tag}-{os.getpid()}-{time.monotonic_ns()}.scope'
        g=lifecycle.Scoped(argv,unit,120)
        def stop():
            if g.child.poll() is None:
                try:g.release()
                except OSError:pass
            subprocess.run(['systemctl','--user','stop',unit],capture_output=True,timeout=30);g.child.wait(timeout=30)
        self.addCleanup(stop)
        self.assertIsNotNone(g.cgroup,f'{unit} never got its cgroup');return g,unit
    @unittest.skipUnless(os.environ.get('XDG_RUNTIME_DIR') and Path(os.environ.get('XDG_RUNTIME_DIR',''),'systemd/private').exists() or os.environ.get('CI'),
                         'needs a systemd user manager (CI provides one: then this never skips)')
    def test_the_descendants_of_a_scope_whose_leader_died_end_through_its_cgroup(self):
        # M4T03A-300/301 / DC-M4T03B (2): a forked child that ignores SIGTERM and a setsid one outlive their leader;
        # the registered scope's cgroup ends both and is proven empty or removed.
        d=tmpdir(self);pids=d/'pids'
        code=(f'import os,signal,subprocess,time\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\n'
              f'a=subprocess.Popen(["sleep","600"]).pid\nb=subprocess.Popen(["setsid","sleep","600"]).pid\n'
              f'open("{pids}.part","w").write(f"{{a}} {{b}}");os.rename("{pids}.part","{pids}")\ntime.sleep(600)\n')
        g,unit=self.scoped([sys.executable,'-c',code],'cg')
        self.m.register({'kind':'scope','name':unit,'cgroup':g.cgroup,'role':'work'})
        g.release();wait_for(pids.exists,10,'members')
        ids=[(int(x),locks.start_time(int(x))) for x in pids.read_text().split()]
        self.addCleanup(self.kill_ids,ids)
        send=lifecycle.send_child(g.child,signal.SIGKILL);g.child.wait(timeout=10)
        self.assertEqual(send,'signalled');self.assertTrue(all(alive(*i) for i in ids))
        t=time.monotonic();r=self.m.cleanup(time.monotonic()+10)
        # FLAKE-15 / S4FIX1-NOTE-3: the proof is the scope's cgroup (removed, or populated 0). A killed member leaves it
        # at its last switch-out and is reaped after that by its parent or subreaper, so under load one read at once
        # after the proof found a member still alive (2026-12-04, zombies already counted as ended). The members are
        # read until the test's own 8 s bound instead: over 300 runs at load 2.3-6.6 (half with the members starved on
        # one busy CPU) the cleanup took 0.501-0.559 s and every member was gone or a zombie at the first read.
        self.assertTrue(r['ok'],r);self.assertEqual(outliving(ids,t+8),[],ids);self.assertLess(time.monotonic()-t,8)
        row=r['steps']['scopes'][0];self.assertIn(row['result'],('removed','empty'),row)
        self.assertEqual(row['actions'][0]['SIGTERM']['signalled'],2,row);self.assertEqual(row['actions'][1],{'cgroup.kill':'killed'},row)
    @unittest.skipUnless(os.environ.get('XDG_RUNTIME_DIR') and Path(os.environ.get('XDG_RUNTIME_DIR',''),'systemd/private').exists() or os.environ.get('CI'),
                         'needs a systemd user manager (CI provides one: then this never skips)')
    def test_a_cgroup_of_another_inode_at_the_registered_path_is_proven_and_never_touched(self):
        # DC-M4T03B (2), ADR-021: the registered object was deleted; the newcomer at its path is not ours.
        g,unit=self.scoped(['true'],'re')
        self.m.register({'kind':'scope','name':unit,'cgroup':g.cgroup,'role':'work'})
        self.m.register({'kind':'cgroup','path':g.cgroup,'role':'attempt'})
        g.release();g.child.wait(timeout=10)
        wait_for(lambda:lifecycle.cgroup_ino(g.cgroup) is None,10,'the first scope gone')
        newcomer=lifecycle.Scoped(['sleep','600'],unit,120);self.addCleanup(lambda:(subprocess.run(['systemctl','--user','stop',unit],capture_output=True,timeout=30),newcomer.child.wait(timeout=30)))
        self.assertEqual(newcomer.cgroup,g.cgroup);newcomer.release()
        r=self.m.cleanup(time.monotonic()+5)
        self.assertTrue(r['ok'],r)
        self.assertEqual([x['result'] for x in r['steps']['scopes']+r['steps']['cgroups']],['replaced','replaced'],r['steps'])
        self.assertIsNone(newcomer.child.poll(),'the newcomer was touched')
    def kill_ids(self,ids):
        for pid,start in ids:
            if alive(pid,start):sigkill_gone_ok(pid)
    @unittest.skipUnless(os.environ.get('XDG_RUNTIME_DIR') and Path(os.environ.get('XDG_RUNTIME_DIR',''),'systemd/private').exists() or os.environ.get('CI'),
                         'needs a systemd user manager (CI provides one: then this never skips)')
    def test_a_scope_registered_before_its_cgroup_proves_empty_only_when_systemd_confirms_no_such_unit(self):
        name=f'hoh-m4-manager-t{os.getpid()}-{time.monotonic_ns()}.scope'
        self.m.register({'kind':'scope','name':name,'role':'outer'})
        r=self.m.cleanup(time.monotonic()+5)
        self.assertTrue(r['ok'],r);self.assertEqual(r['steps']['scopes'][0]['result'],'not_loaded')
        broken=lifecycle.Manifest(dict(os.environ,XDG_RUNTIME_DIR=str(tmpdir(self))));self.addCleanup(broken.close)
        broken.register({'kind':'scope','name':name,'role':'outer'})
        r=broken.cleanup(time.monotonic()+2)
        self.assertFalse(r['ok'],r);self.assertEqual(r['steps']['scopes'][0]['result'],'unconfirmed')

class Bounded(unittest.TestCase):
    """M4T03A-501: a scope the workload starts ends no later than the work scope, or it does not start."""
    def test_the_bound_is_the_request_or_what_is_left_of_the_work_scope(self):
        now=time.time()
        self.assertEqual(lifecycle.bounded(3600,{}),3600)
        self.assertEqual(lifecycle.bounded(3600,{lifecycle.WORK_END_ENV:f'{now+12.9:.3f}'}),12)
        self.assertEqual(lifecycle.bounded(5,{lifecycle.WORK_END_ENV:f'{now+600:.3f}'}),5)
    def test_an_invalid_end_or_less_than_a_second_left_refuses_to_start(self):
        now=time.time()
        for end in ('not-a-time','',' ','nan','inf',f'{now+0.4:.3f}',f'{now-5:.3f}'):
            with self.subTest(end=end),self.assertRaises(lifecycle.BoundError):
                lifecycle.bounded(3600,{lifecycle.WORK_END_ENV:end})
    def test_the_outer_scope_refuses_to_start_without_a_valid_bound(self):
        d=tmpdir(self);marker=d/'ran'
        for end in ('not-a-time',f'{time.time()+0.4:.3f}'):
            with self.subTest(end=end):
                env=dict(os.environ,HOH_M4_WORK_SCOPE_END=end,HOH_M4_GUARDIAN=str(d/'no-guardian.sock'))
                r=subprocess.run(CLI+['outer-scope','--name','hoh-m4-manager-t501','--','touch',str(marker)],
                                 capture_output=True,text=True,env=env,timeout=30)
                self.assertEqual(r.returncode,1,r.stderr);self.assertIn('HOH_M4_WORK_SCOPE_END',r.stderr)
                self.assertNotIn('not registered',r.stderr);self.assertFalse(marker.exists())

class Gate(unittest.TestCase):
    """A gated child runs its command only once released, with the signal dispositions a plain spawn would give it."""
    def test_the_command_does_not_inherit_the_gates_ignored_signals(self):
        import proc
        g=proc.Gated(['grep','^SigIgn:','/proc/self/status'],stdout=subprocess.PIPE);g.release()
        out,_=g.child.communicate(timeout=10)
        mask=int(out.split()[1],16)
        self.assertFalse(mask&(1<<(signal.SIGPIPE-1)),f'SIGPIPE ignored: {out!r}')
        self.assertFalse(mask&(1<<(signal.SIGXFSZ-1)),f'SIGXFSZ ignored: {out!r}')
    def test_an_aborted_gate_runs_nothing(self):
        import proc
        d=tmpdir(self);g=proc.Gated(['touch',str(d/'ran')]);g.abort()
        self.assertEqual(g.child.wait(timeout=10),125);self.assertFalse((d/'ran').exists())

class FallbackVerdict(unittest.TestCase):
    """M4T03A-200: the wrapper's own cleanup keeps the noise verdict: the guardian's recorded one, else its samples
    judged with the hello's allow-set, else (no samples, no hello) lock coverage unverifiable, NOISE."""
    def setUp(self):
        import wrapper;self.w=wrapper;self.state=tmpdir(self)/'guardian';self.state.mkdir()
        self.hello={'op':'hello','cpus':[0],'declared_cgroups':['/system.slice/systemd-journald.service']}
    def write(self,windows,hello=True):
        (self.state/'manifest.json').write_text(json.dumps({'hello':self.hello if hello else None,'manifest':{}}))
        (self.state/'guardian.jsonl').write_text(json.dumps({'event':'hello','mono':0.5})+'\n' if hello else '')
        (self.state/'noise-samples.jsonl').write_text(''.join(json.dumps(x)+'\n' for x in windows))
    def test_the_guardians_recorded_verdict_wins(self):
        self.write([window(1.0)]);(self.state/'noise-verdict.json').write_text(json.dumps({'status':'NOISE','classes':['observation_gap']}))
        v,src,_=self.w.fallback_verdict(self.state,'/g',{},1.5)
        self.assertEqual((v['status'],v['classes'],src),('NOISE',['observation_gap'],'guardian noise-verdict.json'))
    def test_dry_run_survives_guardian_death_without_a_final_verdict(self):
        # M4T03F2-L02: quiet samples alone cannot promote a diagnostic phase after guardian death.
        self.write([window(1.0),window(2.0)])
        manifest=self.state/'manifest.json';record=json.loads(manifest.read_text())
        record['phases']={'measure':{'phase':'measure','dry_run':True,'status':'PASS'}}
        manifest.write_text(json.dumps(record))
        verdict,source,_=self.w.fallback_verdict(self.state,'/g',{},2.5)
        self.assertEqual(source,'wrapper: noise-samples.jsonl')
        self.assertEqual(verdict['status'],'NON_MEASUREMENT')
        self.assertEqual(verdict['reason'],'DRY_RUN_LIMITS')
        self.assertEqual(verdict['dry_run_phases'],['measure'])
    def test_without_it_the_samples_are_judged_with_the_hellos_allow_set(self):
        self.write([window(1.0,[JOURNAL,dict(OURS,cgroup='/g/x')]),window(2.0)])
        v,src,_=self.w.fallback_verdict(self.state,'/g',{'scopes':[],'cgroups':[]},2.5)
        self.assertEqual((v['status'],src),('OK','wrapper: noise-samples.jsonl'),v)
        self.write([window(1.0,[STRANGER]),window(2.0)])
        v,_,_=self.w.fallback_verdict(self.state,'/g',{'scopes':[],'cgroups':[]},2.5)
        self.assertEqual(v['classes'],['unregistered_workload'])
        self.write([window(1.0)])  # the guardian died after its last sample: the rest was not observed
        v,_,_=self.w.fallback_verdict(self.state,'/g',{},5.0);self.assertEqual(v['classes'],['observation_gap'])
    def test_no_samples_or_no_hello_is_lock_coverage_unverifiable(self):
        for windows,hello in (([],True),([window(1.0)],False)):
            with self.subTest(hello=hello):
                self.write(windows,hello)
                v,_,_=self.w.fallback_verdict(self.state,'/g',{},1.5)
                self.assertEqual((v['status'],v['reason'],v['classes']),('NOISE','MEASUREMENT_NOISE',['lock_coverage_unverifiable']))
        for f in self.state.iterdir():f.unlink()
        v,_,_=self.w.fallback_verdict(self.state,'/g',{},1.5);self.assertEqual(v['classes'],['lock_coverage_unverifiable'])

class OwnCleanup(unittest.TestCase):
    """M4T03A-204: in the wrapper's own cleanup a pass that raises (EMFILE reopening pidfds, say) is a failed pass:
    recorded and retried, the locks kept; it never ends the wrapper with a traceback."""
    def test_a_raising_pass_is_recorded_and_retried(self):
        import argparse,wrapper
        r=wrapper.Run.__new__(wrapper.Run);d=tmpdir(self);said=[]
        r.a=argparse.Namespace(barrier=None);r.deadlines={'proof_s':1.0,'cleanup_mono':0.0};r.out=d;r.say=said.append;r.guardian_fd=None
        calls=[]
        class Proven:
            def cleanup(self,deadline):
                calls.append('cleanup')
                if calls.count('cleanup')==1:raise OSError(24,'Too many open files')
                return {'ok':True,'problems':[],'steps':{}}
            def describe(self):return {}
            def close(self):pass
        def restored():
            calls.append('restore')
            if calls.count('restore')==1:raise OSError(24,'Too many open files')
            return Proven()
        r.restored_manifest=restored
        res=r.own_cleanup('normal')
        self.assertTrue(res['ok']);self.assertEqual(res['passes_failed'],2)
        rows=[json.loads(x) for x in (d/'wrapper-cleanup-overdue.jsonl').read_text().splitlines()]
        self.assertEqual([x['pass'] for x in rows],[1,2]);self.assertTrue(all('OSError' in x['problems'][0] for x in rows),rows)
        self.assertTrue((d/'wrapper-cleanup-failed.json').exists());self.assertIn('cleanup still unproven',said[0])

    def guardian_wait(self,d,said):
        # A guardian that is alive and busy with a proof that never holds: it takes the request and never answers.
        import socket,threading,wrapper
        srv=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM);srv.bind(str(d/'g.sock'));srv.listen(4);held=[];stop=threading.Event()
        def serve():
            try:
                while not stop.is_set():
                    c=srv.accept()[0]
                    if stop.is_set():
                        try:c.close()
                        except OSError:pass
                        return
                    held.append(c)
            except OSError:pass
        t=threading.Thread(target=serve,daemon=True);t.start()
        def close():
            stop.set()
            try:srv.shutdown(socket.SHUT_RDWR)
            except OSError:pass
            srv.close()
            t.join(5)
            for c in list(held):
                try:c.close()
                except OSError:pass
            if t.is_alive():self.fail(f'guardian_wait accept thread still alive after join: {t.name}')
        self.addCleanup(close)
        r=wrapper.Run.__new__(wrapper.Run)
        r.deadlines={'proof_s':0.5,'cleanup_mono':time.monotonic()+2.5};r.out=d;r.say=said.append;r.rec={}
        r.sock=d/'g.sock';r.state=d/'guardian';r.guardian_alive=lambda:True
        return r
    def test_a_guardian_proof_still_failing_before_the_deadline_is_polled_recorded_and_reported(self):
        # M4T03A-400: while the guardian lives and its proof keeps failing, the wrapper waits at most proof_s at a time
        # for its answer, records every unproven wait and reports on stderr; past the cleanup deadline it cleans up itself.
        d=tmpdir(self);said=[];r=self.guardian_wait(d,said);t0=time.monotonic()
        self.assertIsNone(r.guardian_cleanup('normal'))
        rows=[json.loads(x) for x in (d/'wrapper-guardian-unproven.jsonl').read_text().splitlines()]
        self.assertGreaterEqual(len(rows),4,rows);self.assertEqual([x['wait'] for x in rows],list(range(1,len(rows)+1)))
        monos=[x['mono'] for x in rows];gaps=[b-a for a,b in zip([t0]+monos,monos)]
        self.assertLessEqual(max(gaps),0.5+0.25,gaps)
        self.assertTrue(any('still unproven' in x for x in said),said)
    def test_a_failed_pass_that_cannot_be_recorded_is_reported_and_retried(self):
        # M4T03A-401: the records of failed passes are written inside try/except: a write that fails (disk full, EIO;
        # here a directory in the file's place) is reported on stderr and the cleanup keeps retrying, never released.
        import argparse,wrapper
        d=tmpdir(self);said=[]
        for name in ('wrapper-cleanup-failed.json','wrapper-cleanup-overdue.jsonl','wrapper-guardian-unproven.jsonl'):
            (d/name).mkdir()
        r=wrapper.Run.__new__(wrapper.Run)
        r.a=argparse.Namespace(barrier=None);r.deadlines={'proof_s':1.0,'cleanup_mono':0.0};r.out=d;r.say=said.append;r.guardian_fd=None
        passes=[]
        class Proven:
            def cleanup(self,deadline):
                passes.append(1);return {'ok':len(passes)>=3,'problems':[] if len(passes)>=3 else ['still populated'],'steps':{}}
            def describe(self):return {}
            def close(self):pass
        r.restored_manifest=Proven
        res=r.own_cleanup('normal')
        self.assertTrue(res['ok']);self.assertEqual(res['passes_failed'],2)
        self.assertTrue(any('could not record' in x for x in said),said)
        said.clear();r=self.guardian_wait(d,said)
        self.assertIsNone(r.guardian_cleanup('normal'))
        self.assertTrue(any('could not record' in x for x in said),said)
    def test_the_guardian_records_every_failed_pass_and_keeps_retrying_when_a_record_fails(self):
        # M4T03A-400/401 in the guardian: each failed pass is logged; a failed-pass record that cannot be written is
        # reported, and the passes go on until the proof holds.
        import guardian
        d=tmpdir(self);g=guardian.Guardian(d,d/'g.sock');(d/'cleanup-failed.json').mkdir()
        g.hello={'deadlines':{'proof_s':0.2,'cleanup_mono':time.monotonic()+60},'declared_cgroups':[]}
        passes=[]
        class M:
            scopes=[];cgroups=[];units=[]
            def cleanup(self,deadline):
                passes.append(1);return {'ok':len(passes)>=3,'problems':[] if len(passes)>=3 else ['still populated'],'steps':{}}
            def describe(self):return {}
        g.manifest=M();g.sample_start=time.monotonic()
        g.start_cleanup('normal')
        self.assertTrue(g.proof['ok']);self.assertEqual(len(passes),3)
        events=[json.loads(x) for x in (d/'guardian.jsonl').read_text().splitlines()]
        self.assertEqual([e['pass'] for e in events if e['event']=='cleanup_unproven'],[1,2])
    def test_flake68_fix2b_guardian_wait_cleanup_leaves_no_thread(self):
        # DC-FLAKE68 Amendment 2 B2: guardian_wait's cleanup stops and joins its accept thread.
        import socket
        before=set(threading.enumerate())
        d=tmpdir(self);said=[];self.guardian_wait(d,said)
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as cli:
            cli.connect(str(d/'g.sock'))
        time.sleep(0.05)
        self.doCleanups()
        leaked=[t.name for t in threading.enumerate() if t not in before]
        self.assertEqual(leaked,[],f'guardian_wait leaked threads: {leaked}')
    def test_flake68_fix2b_guardian_wait_alive_thread_fails_cleanup_by_name(self):
        # DC-FLAKE68 Amendment 2 B1: a guardian_wait accept thread still alive after join fails the test naming it.
        import socket
        from unittest import mock
        before=set(threading.enumerate());gate=threading.Event();in_accept=threading.Event();real_socket=socket.socket
        class StuckSock(real_socket):
            def accept(self):
                in_accept.set();gate.wait(5);raise OSError('test gate released')
        d=tmpdir(self);said=[];captured=[];real_join=threading.Thread.join
        with mock.patch.object(self,'addCleanup',lambda fn,*a,**kw:captured.append((fn,a,kw))):
            with mock.patch.object(socket,'socket',StuckSock):
                self.guardian_wait(d,said)
        self.assertTrue(in_accept.wait(2),'guardian_wait serve thread did not enter accept')
        (gw_fn,gw_args,gw_kw),=captured
        try:
            with mock.patch.object(threading.Thread,'join',lambda th,timeout=None:None):
                with self.assertRaises(AssertionError) as cm:
                    gw_fn(*gw_args,**gw_kw)
            self.assertIn('serve',str(cm.exception))
        finally:
            gate.set()
            for t in list(threading.enumerate()):
                if t not in before:real_join(t,5)
        leaked=[t.name for t in threading.enumerate() if t not in before]
        self.assertEqual(leaked,[],f'guardian_wait alive-thread test leaked: {leaked}')

class GuardianHello(unittest.TestCase):
    """M4T03A-112: a refused hello leaves no lock descriptor open in the guardian."""
    def test_a_hello_for_a_gone_runner_closes_the_received_descriptors(self):
        import guardian
        d=tmpdir(self);ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        held=locks.acquire_exclusive(ls,cap=2.0);self.addCleanup(held.close)
        fds=[os.dup(held.slot_fd),os.dup(held.measure_fd)]
        gone=subprocess.Popen(['true']);gone.wait()
        g=guardian.Guardian(d/'state',d/'sock')
        msg={'op':'hello','exec_id':'x','runner':{'pid':gone.pid,'start':'1'},'deadlines':{},
             'locks':{r['lock']:{'path':r['path'],'dev':r['dev'],'ino':r['ino']} for r in held.records}}
        reply=g.handle(msg,fds)
        self.assertFalse(reply['ok'])
        for fd in fds:
            with self.assertRaises(OSError):os.fstat(fd)
        self.assertEqual(g.lock_fds,[])
    def test_a_guardian_that_never_got_a_hello_removes_its_socket(self):
        import guardian
        d=tmpdir(self);g=guardian.Guardian(d/'state',d/'sock');g.term=True
        old=signal.getsignal(signal.SIGTERM);self.addCleanup(signal.signal,signal.SIGTERM,old)
        self.assertEqual(g.serve(),1);self.assertFalse((d/'sock').exists())

def environment_limits_problem(path):
    """None, or why an environment file's phase limits are not acceptable. Before C5 nothing is prefilled (CR-028 C5: no
    guessed numbers); after C5, ADR-042 decision 7 merges the five measured limits only together with the whole frozen
    reference (fixture identity, old_schema_producer, declared_cgroups, wrapper_reserve_seconds, hard_match). hard_match
    holds every key reference.compare reads (HARD_KEYS), each with a value, and no other key (SPLAN-R-100)."""
    import reference
    if not path.exists():return None
    ref=json.loads(path.read_text()).get('m4_reference') or {}
    if 'phase_limits' not in ref:return None
    try:phases.load_limits(path);phases.load_declared(path)
    except phases.LimitsError as exc:return str(exc)
    missing=reference.fixture_missing(ref)
    if missing:return 'phase_limits without the frozen reference: '+', '.join(missing)
    reserve=ref.get('wrapper_reserve_seconds')
    if isinstance(reserve,bool) or not isinstance(reserve,int) or not 0<reserve<300:return 'wrapper_reserve_seconds'
    hard=ref.get('hard_match')
    if not isinstance(hard,dict) or set(hard)!=set(reference.HARD_KEYS) or any(v is None for v in hard.values()):
        return 'hard_match'
    return None

class Limits(unittest.TestCase):
    """C5: five positive integer limits, sum <= 3000, fixture_verify/backfill <= 600; before C5 nothing is prefilled,
    after it the limits stand only with the whole frozen reference."""
    ok={'debug_integration':900,'release_build':600,'fixture_verify':600,'backfill':600,'measure':300}
    def test_valid_limits(self):self.assertEqual(phases.validate(dict(self.ok)),self.ok)
    def test_missing_extra_and_bad_values(self):
        for bad in (None,{},{**self.ok,'extra':1},{k:v for k,v in self.ok.items() if k!='measure'},
                    {**self.ok,'measure':0},{**self.ok,'measure':True},{**self.ok,'measure':1.5},
                    {**self.ok,'backfill':601},{**self.ok,'fixture_verify':601},{**self.ok,'debug_integration':901}):
            with self.assertRaises(phases.LimitsError,msg=bad):phases.validate(bad)
    def test_the_repository_environment_limits_are_absent_or_frozen_whole(self):
        self.assertIsNone(environment_limits_problem(ROOT/'.hoh-dev/environment.json'))
    def test_limits_without_the_whole_frozen_reference_are_refused(self):
        import reference
        d=tmpdir(self)
        hard={k:1 for k in reference.HARD_KEYS}
        whole={'phase_limits':dict(self.ok),'declared_cgroups':[],'wrapper_reserve_seconds':30,'hard_match':hard,
               'old_schema_producer':reference.pin_values(),'fixture':'0'*64,'fixture_root':str(d)}
        cases={'none':({},None),'whole':(whole,None)}
        # PK2A-R-101: a whole hard_match in ADR-042's value shapes (docs/adr/ADR-042.md:1936-1955; reference.observe,
        # mount, release_profile): strings, a list of objects, a nested object, lists, a zero swap limit and lto off are
        # values, not missing ones.
        shaped={'cpu_family':'6','cpu_model':'85','physical_memory_bytes':17179869184,
                'topology':[{'cpu':c,'physical_package_id':'0','core_id':str(c),'thread_siblings_list':str(c)}
                            for c in range(4)],
                'mount_source':'/dev/mapper/vg-root','fs_type':'ext4',
                'backend_class':{'stack':'dm-0','name':'vg-root','members':[{'vendor':'ATA','model':'QEMU HARDDISK',
                                                                               'type':'0'}]},
                'build_profile':'release','release_opt_level':3,'release_lto':False,
                'allowed_cpus':[0,1,2,3],'memory_max':8589934592,'memory_swap_max':0,'cpu_quota':'400%'}
        self.assertEqual(set(shaped),set(reference.HARD_KEYS))
        cases['whole, hard_match in ADR-042 shapes']=({**whole,'hard_match':shaped},None)
        for drop in ('declared_cgroups','wrapper_reserve_seconds','hard_match','old_schema_producer','fixture','fixture_root'):
            cases['without '+drop]=({k:v for k,v in whole.items() if k!=drop},drop)
        cases['guessed limits only']=({'phase_limits':dict(self.ok)},'')
        cases['a sixth phase']=({**whole,'phase_limits':{**self.ok,'extra':1}},'')
        cases['reserve 300']=({**whole,'wrapper_reserve_seconds':300},'wrapper_reserve_seconds')
        # SPLAN-R-100: hard_match is the whole key set reference.compare reads (HARD_KEYS), each with a value (compare
        # takes None as missing): a guessed shell, {}, a missing, a None or an extra key is refused; so are a reserve of
        # 0, a bool and a float.
        for key in reference.HARD_KEYS:
            cases['hard_match without '+key]=({**whole,'hard_match':{k:v for k,v in hard.items() if k!=key}},'hard_match')
        cases['hard_match {}']=({**whole,'hard_match':{}},'hard_match')
        cases['a guessed hard_match shell']=({**whole,'hard_match':{'cpu_model':'1'}},'hard_match')
        cases['hard_match with a None']=({**whole,'hard_match':{**hard,'cpu_model':None}},'hard_match')
        cases['hard_match with an extra key']=({**whole,'hard_match':{**hard,'guessed':1}},'hard_match')
        cases['hard_match as a list of its keys']=({**whole,'hard_match':list(reference.HARD_KEYS)},'hard_match')
        cases['reserve 0']=({**whole,'wrapper_reserve_seconds':0},'wrapper_reserve_seconds')
        cases['reserve True']=({**whole,'wrapper_reserve_seconds':True},'wrapper_reserve_seconds')
        cases['reserve 1.5']=({**whole,'wrapper_reserve_seconds':1.5},'wrapper_reserve_seconds')
        for name,(ref,expected) in cases.items():
            with self.subTest(name):
                env=d/'environment.json';env.write_text(json.dumps({'m4_reference':ref}))
                problem=environment_limits_problem(env)
                if expected is None:self.assertIsNone(problem)
                else:self.assertIsNotNone(problem);self.assertIn(expected,problem)
    def test_a_phase_outside_a_wrapper_is_lock_coverage_noise(self):
        d=tmpdir(self);env=dict(os.environ,HOH_EVIDENCE_DIR=str(d));env.pop('HOH_M4_LOCKS',None)
        r=subprocess.run(CLI+['phase','measure','--','true'],capture_output=True,text=True,env=env)
        self.assertEqual(r.returncode,78,r.stderr)
        rec=json.loads((d/'m4/phases/measure.json').read_text())
        self.assertEqual((rec['reason'],rec['classes']),('MEASUREMENT_NOISE',['lock_coverage_unverifiable']))

def window(mono,tasks=(),cover=True):return {'mono':mono,'wall':mono,'lock_coverage':cover,'tasks':list(tasks)}
def anchoring(stack,anchors=None):
    """{directory descriptor: pid} of each process directory admission.sample opens while `stack` is open (DC-NG-ANCHOR:
    every read of a sampled process is relative to its /proc directory), so a fake of an anchored reader, which takes
    that descriptor, finds the process it reads."""
    from unittest.mock import patch
    import contextlib
    anchors={} if anchors is None else anchors;real=admission.proc_dir
    @contextlib.contextmanager
    def proc_dir(p):
        with real(p) as d:
            anchors[d]=p
            yield d
    stack.enter_context(patch.object(admission,'proc_dir',side_effect=proc_dir))
    return anchors
def held_dir(test,pid):
    """The /proc directory descriptor of `pid` (proc.proc_dir), held until `test` ends."""
    import contextlib
    stack=contextlib.ExitStack();test.addCleanup(stack.close)
    return stack.enter_context(proc.proc_dir(pid))
TREE={'tree_cgroups':['/user.slice/m/hoh-m4-manager-x.scope'],'declared_cgroups':['/system.slice/systemd-journald.service'],
      'guardian_cgroup':'/user.slice/m/app.slice/hoh-m4-guardian-x.service','runner_cgroup':'/user.slice/session-1.scope'}
KERNEL={'pid':2,'tid':2,'start':'0','comm':'kworker/0:1','cgroup':'/','kthread':True,'runner_descendant':False}
OURS={'pid':10,'tid':10,'start':'5','comm':'hoh','cgroup':'/user.slice/m/hoh-m4-manager-x.scope/h/x','kthread':False,'runner_descendant':False}
CHILD={'pid':11,'tid':11,'start':'6','comm':'systemd-run','cgroup':'/user.slice/session-1.scope','kthread':False,'runner_descendant':True,'runner_child':True}
GUARDIAN={'pid':13,'tid':13,'start':'2','comm':'systemctl','cgroup':'/user.slice/m/app.slice/hoh-m4-guardian-x.service','kthread':False,'runner_descendant':False}
# M4T03A-502: a descendant of the runner that left the registered tree (a self-made sibling cgroup, the guardian's or the
# runner's own cgroup below its direct children) escapes the cleanup, so it is load nobody registered.
MOVED=[dict(CHILD,pid=20,comm='rustc',cgroup='/user.slice/m/app.slice/hoh-m4-sib-1',runner_child=False),
       dict(CHILD,pid=21,comm='rustc',cgroup='/user.slice/m/app.slice/hoh-m4-sib-2',runner_child=True),
       dict(CHILD,pid=22,comm='rustc',runner_child=False),dict(CHILD,pid=23,comm='rustc',runner_child=None),
       dict(GUARDIAN,pid=24,comm='rustc',runner_descendant=True),dict(CHILD,pid=25,cgroup='/user.slice/session-1.scope/x')]
JOURNAL={'pid':12,'tid':12,'start':'1','comm':'systemd-journal','cgroup':'/system.slice/systemd-journald.service','kthread':False,'runner_descendant':False}
STRANGER={'pid':99,'tid':99,'start':'7','comm':'rustc','cgroup':'/user.slice/other.scope','kthread':False,'runner_descendant':False}

class Noise(unittest.TestCase):
    """The admission component: three noise classes, never the product's own load (M4A-1502 NOISE)."""
    def test_allowed_tasks_are_not_noise(self):
        v=admission.evaluate([window(1.0,[KERNEL,OURS,CHILD,JOURNAL,GUARDIAN]),window(2.0),window(3.0)],0.5,3.5,TREE)
        self.assertEqual((v['status'],v['classes']),('OK',[]))
    def test_a_runner_descendant_outside_the_registered_tree_is_unregistered_load(self):
        for t in MOVED:
            with self.subTest(task=t):
                self.assertEqual(admission.classify(t,TREE),'unregistered')
                v=admission.evaluate([window(1.0,[t]),window(2.0)],0.5,2.5,TREE)
                self.assertEqual((v['status'],v['classes']),('NOISE',['unregistered_workload']))
    def test_c5f2_a_scope_proven_at_its_first_sight_joins_the_tree_and_no_other_does(self):
        # C5F-2 (ADR-042 decision 4 amendment): the first sight of a transient scope decides once. Only a complete look
        # at a loaded transient scope whose every process descends from the runner (pid and start time) and which the
        # guardian registered puts it in the tree; its host may have been reparented since (runner_descendant False).
        cg='/user.slice/m/app.slice/run-p40-i1.scope'
        host={'pid':40,'tid':41,'start':'9','comm':'tokio-rt-worker','cgroup':cg+'/attempt-x','kthread':False,'runner_descendant':False}
        tree=dict(TREE,runner={'pid':30,'start':'3'})
        member={'pid':40,'start':'9','cgroup':cg,'chain':[[39,'8'],[30,'3']]}
        unit={'LoadState':'loaded','ActiveState':'active','ControlGroup':cg,'Transient':'yes'}
        def seen(**over):
            return {'cgroup':cg,'mono':0.9,'state':'observed','dev':50,'ino':7,'registered':True,'unit':unit,'members':[member],**over}
        def verdict(*sights,t=tree):
            seen_host=dict(host,idents={cg:[50,7]})  # the task's own reading of the scope's identity (C5FIX-102)
            w=window(1.0,[seen_host]);w['scopes']=list(sights)
            return admission.evaluate([w,window(2.0,[seen_host])],0.5,2.5,t)
        v=verdict(seen())
        self.assertEqual((v['status'],v['scopes']['adopted'],v['scopes']['unproven']),('OK',1,0),v)
        unproven={
            'not_a_descendant':seen(members=[dict(member,chain=[[39,'8'],[1,'1']])]),
            'the_runners_pid_reused':seen(members=[dict(member,chain=[[39,'8'],[30,'2']])]),
            'one_of_two_not_a_descendant':seen(members=[member,dict(member,pid=41,chain=[[1,'1']])]),
            'the_runner_itself':seen(members=[dict(member,pid=30,start='3',chain=[[1,'1']])]),
            'a_process_outside':seen(members=[dict(member,cgroup='/user.slice/m/app.slice/other.scope')]),
            'incomplete':seen(state='incomplete'),
            'no_process':seen(members=[]),
            'no_identity':seen(ino=None),
            'not_transient':seen(unit=dict(unit,Transient='no')),
            'another_cgroup':seen(unit=dict(unit,ControlGroup=cg+'x')),
            'not_loaded':seen(unit=dict(unit,LoadState='not-found')),
            'not_registered':seen(registered=False,registration_error='replaced'),
        }
        for name,sight in unproven.items():
            with self.subTest(case=name):
                self.assertFalse(admission.scope_proof(sight,tree['runner'])['proven'])
                v=verdict(sight)
                self.assertEqual((v['status'],v['classes'],v['scopes']['unproven']),('NOISE',['unregistered_workload'],1),v)
        self.assertIn('reused',admission.scope_proof(unproven['the_runners_pid_reused'],tree['runner'])['why'])
        # The first sight decides: a later proven look at the same cgroup changes nothing, nor does a later bad one.
        self.assertEqual(verdict(unproven['not_a_descendant'],seen())['status'],'NOISE')
        self.assertEqual(verdict(seen(),unproven['not_a_descendant'])['status'],'OK')
        # Without the runner's identity nothing is proven.
        self.assertEqual(verdict(seen(),t=TREE)['status'],'NOISE')
    def test_declared_cgroups_are_single_services_or_scopes(self):
        ok=['/system.slice/systemd-journald.service','/init.scope','/user.slice/user-1000.slice/user@1000.service/app.slice/x.service']
        self.assertEqual(admission.validate_declared(ok),ok)
        for bad in ('/','/user.slice','/system.slice/','/user.slice/user-1000.slice/user@1000.service','/a/session-3.scope',
                    'system.slice/x.service','/a/../x.service','/x.service/','/x.mount',None,['/x.service','/x.service']):
            with self.subTest(bad=bad),self.assertRaises(admission.DeclaredError):
                admission.validate_declared(bad if isinstance(bad,list) else [bad])
        with self.assertRaises(admission.DeclaredError):admission.validate_declared('/x.service')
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
        tree={'tree_cgroups':[],'runner_cgroup':lifecycle.cgroup_of(os.getpid())}
        self.assertEqual((seen['runner_descendant'],seen['runner_child']),(True,True),seen)
        self.assertEqual(admission.classify(seen,tree),'measurement')
        self.assertEqual(admission.classify(dict(seen,runner_descendant=False,runner_child=False),tree),'unregistered')
        # M4T03A-502: a grandchild in the runner's own cgroup is not one of the runner's own helpers.
        spin.kill();spin.wait()
        code=f'import os,subprocess,sys,time\np=subprocess.Popen([sys.executable,"-c","import os\\nos.sched_setaffinity(0,{{{cpu}}})\\nwhile True:pass"])\nprint(p.pid,flush=True)\ntime.sleep(600)'
        mid=subprocess.Popen([sys.executable,'-c',code],stdout=subprocess.PIPE,text=True)
        grand=int(mid.stdout.readline());gstart=locks.start_time(grand)
        self.addCleanup(lambda:(alive(grand,gstart) and sigkill_gone_ok(grand),mid.kill(),mid.wait(),mid.stdout.close()))
        seen=None;end=time.monotonic()+10
        while seen is None and time.monotonic()<end:
            w=admission.sample({cpu},me,True);seen=next((t for t in w['tasks'] if t['pid']==grand),None)
        self.assertIsNotNone(seen,'the grandchild was never sampled runnable')
        self.assertEqual((seen['runner_descendant'],seen['runner_child']),(True,False),seen)
        self.assertEqual(admission.classify(seen,tree),'unregistered')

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
    def test_a_record_without_its_gate_flag_and_mode_is_refused(self):
        # M4T03A-008: the T10 merger keys on gate; every subcase says gate (bool) and mode (gate/component).
        ev=tmpdir(self);env=dict(os.environ,HOH_EVIDENCE_DIR=str(ev))
        for bad in ({},{'gate':False},{'mode':'component'},{'gate':'false','mode':'component'},{'gate':True,'mode':'live'}):
            with self.subTest(bad=bad):
                inp=ev/'in.json';inp.write_text(json.dumps(bad))
                r=subprocess.run(CLI+['subrecord','--name','noise','--record',str(inp)],env=env,capture_output=True,text=True)
                self.assertEqual(r.returncode,1,r.stderr);self.assertIn('gate',r.stderr);self.assertFalse((ev/'m4/noise/record.json').exists())
    def test_a_file_outside_the_evidence_dir_or_a_changed_file_is_refused(self):
        ev=tmpdir(self);other=tmpdir(self);(other/'x').write_text('x');inp=ev/'in.json';inp.write_text('{"gate":false,"mode":"component"}')
        env=dict(os.environ,HOH_EVIDENCE_DIR=str(ev))
        r=subprocess.run(CLI+['subrecord','--name','busy','--record',str(inp),'--raw',str(other/'x')],env=env,capture_output=True,text=True)
        self.assertEqual(r.returncode,1)
        raw=ev/'m4/noise';raw.mkdir(parents=True);(raw/'a').write_text('a')
        subprocess.run(CLI+['subrecord','--name','noise','--record',str(inp),'--raw',str(raw/'a')],env=env,check=True,capture_output=True)
        (raw/'a').write_text('changed')
        r=subprocess.run(CLI+['collect','--evidence',str(ev)],capture_output=True,text=True)
        self.assertEqual(r.returncode,1);self.assertIn('sha256',r.stderr)

FIXTURE=PKG/'fixture'

HELPER='m4-sqlite'
HELPER_STORE_COMMANDS=('readback','select','backup','integrity')
# The helper's one subcommand that opens no store (scripts/product/m4measure/sqlite-helper/src/main.rs:72; the store
# subcommands: main.rs:73 backup, :77 integrity, :80 readback, :94 select).
HELPER_OTHER_COMMANDS=('version',)

def fixture_db_opens(source):
    """M4T03F1-108: the m4-sqlite argvs of `source` that open a store, each as (line, subcommand, its -- flags, why it is
    unreadable or ''); and those of them that open it other than with --immutable alone: integrity, any --readonly, or
    no --immutable. PK2A-R-100 (DC-PK2A-108): the helper's argv is found by its executable, a list or tuple headed by a
    path naming m4-sqlite (a constant or a path join `a / b` with such a constant); its second element must be a store
    subcommand or the helper's other subcommand as a constant (the other subcommand opens no store: no row). Every
    string constant naming m4-sqlite is the head of such an argv, or a bad row: a helper path bound to a name or built in
    a call. Exempt: the helper's bare name as a label (a dict key, an index, a row of a for loop's literal table, as
    prepare.py's binaries) and a bare string statement (a docstring). LOW15-R-102: an argv the guard cannot read whole is
    bad too, not unseen: a tuple helper argv, a store subcommand outside an argv list (a variable command word, a tuple
    argv; a dict key is no argv), such a list bound to a name (append), joined to another or a bare expression statement
    (PK2A-R-151: no call's direct argument, so no launch), or holding an element other than a constant, a name, an
    attribute or a path join (a concatenated, formatted or starred flag). It classifies the argvs it reads and does not
    carry completeness (DC-PK2A-108 Amendment 1, PK2A-R-150): not seen are, for example, a flag held in a variable, and
    a helper path from a label (a subscript, a dict key, a for table's row, a docstring) heading an argv whose
    subcommand is no constant. Completeness is fixture_launch_problems': fixture/*.py pinned by FIXTURE_SHA256, their
    launches by LAUNCH_CENSUS, and prepare.py's one store open by fixture_store_problems."""
    import ast
    tree=ast.parse(source)
    parent={child:node for node in ast.walk(tree) for child in ast.iter_child_nodes(node)}
    keys={k for node in ast.walk(tree) if isinstance(node,ast.Dict) for k in node.keys if k is not None}
    def path(e):
        if isinstance(e,ast.BinOp):return isinstance(e.op,ast.Div) and path(e.left) and path(e.right)
        return isinstance(e,(ast.Name,ast.Attribute)) or isinstance(e,ast.Constant) and isinstance(e.value,str)
    def leaves(e):return leaves(e.left)+leaves(e.right) if isinstance(e,ast.BinOp) else [e]
    def names(e):return isinstance(e,ast.Constant) and isinstance(e.value,str) and HELPER in e.value
    def label(e):
        if not (isinstance(e,ast.Constant) and e.value==HELPER):return False
        p=parent[e];g=parent.get(p);f=parent.get(g)
        return (e in keys or isinstance(p,ast.Subscript) and p.slice is e or isinstance(p,ast.Tuple) and
                isinstance(g,(ast.Tuple,ast.List)) and isinstance(f,ast.For) and f.iter is g)
    found,bad,listed,heads=[],[],set(),set()
    def add(row,flags):
        found.append(row)
        if row[3] or row[1]=='integrity' or '--readonly' in flags or '--immutable' not in flags:bad.append(row)
    for node in ast.walk(tree):
        if not isinstance(node,(ast.List,ast.Tuple)) or not node.elts:continue
        words=[e.value for e in node.elts if isinstance(e,ast.Constant) and isinstance(e.value,str)]
        flags=[w for w in words if w.startswith('--')]
        odd=next((e for e in node.elts if not (isinstance(e,ast.Constant) or path(e))),None)
        bound='' if isinstance(parent[node],(ast.Call,ast.keyword)) else f'bound or joined ({type(parent[node]).__name__})'
        head=node.elts[0]
        if path(head) and not label(head) and any(names(c) for c in leaves(head)):
            heads.update(leaves(head));listed.update(node.elts)
            sub=node.elts[1] if len(node.elts)>1 else None
            command=sub.value if isinstance(sub,ast.Constant) and isinstance(sub.value,str) else None
            whys=['not in an argv list (Tuple)'] if isinstance(node,ast.Tuple) else []
            whys+=[bound] if bound else []
            if command not in HELPER_STORE_COMMANDS+HELPER_OTHER_COMMANDS:
                whys.append('subcommand not a known constant ('+(repr(sub.value) if isinstance(sub,ast.Constant) else
                                                                  type(sub).__name__)+')')
            whys+=[f'unreadable element ({type(odd).__name__})'] if odd else []
            if command in HELPER_OTHER_COMMANDS and not whys:continue
            add((node.lineno,command,flags,'; '.join(whys)),flags)
            continue
        command=next((w for w in words if w in HELPER_STORE_COMMANDS),None)
        if command is None or not isinstance(node,ast.List):continue
        listed.update(node.elts)
        why=bound or (f'unreadable element ({type(odd).__name__})' if odd else '')
        add((node.lineno,command,flags,why),flags)
    for node in ast.walk(tree):
        if isinstance(node,ast.Constant) and node.value in HELPER_STORE_COMMANDS and node not in listed|keys:
            row=(node.lineno,node.value,[],f'not in an argv list ({type(parent[node]).__name__})');found.append(row);bad.append(row)
        elif names(node) and node not in heads and not label(node) and not isinstance(parent[node],ast.Expr):
            top=node
            while isinstance(parent[top],ast.BinOp) and isinstance(parent[top].op,ast.Div):top=parent[top]
            row=(node.lineno,None,[],f'helper path outside an argv head ({type(parent[top]).__name__})')
            found.append(row);bad.append(row)
    found.sort(key=lambda r:r[0]);bad.sort(key=lambda r:r[0])
    return found,bad

# M4T03F1-108, DC-PK2A-108 Amendment 1 (PK2A-R-150): the closed world of fixture/. (A1) The sha256 of every *.py under
# fixture/ (the name set too). A mismatch: re-review every launch site of that file and every value its argvs receive for
# M4T03F1-108, then update LAUNCH_CENSUS and FIXTURE_SHA256 in the same commit as the change.
FIXTURE_SHA256={'build.py':'a623ae8706dbe2020dd5df11e402f697a528ed2fac6f34283bcaad6f3ca43c92',
                'disk.py':'da7ce59d32cb7dc0405f5cf5bc220a84d495d85a482002f48f757b01028ba08a',
                'pin.py':'f2c6e776560a7a510796fdcbc227de307dc05f86057465f5d7135942443068c7',
                'prepare.py':'abce939fa8ecdef62779edcea605866917a282d20f0edf6fed8de59e85633ca5'}
# (A2) A process launch is every call whose callee's last name is one of LAUNCHERS or starts with one of
# LAUNCHER_PREFIXES.
LAUNCHERS=('run','Popen','call','check_call','check_output','system','popen','getoutput','getstatusoutput')
LAUNCHER_PREFIXES=('exec','spawn','posix_spawn','fork')
# Every launch of fixture/*.py as (file, enclosing def qualname, the callee, the first argument, role), reviewed on the
# pinned bytes. helper-store: the one store open (prepare.run's readback, A3); helper-other: the helper's cargo build and
# its 'version' (main.rs:72: no store); boundary: build.Children.run's Popen, through which every children.run goes;
# the others by the tool they start (toolchain's argv is rustc -vV and cargo -V; cli-entry: main's call of prepare.run).
LAUNCH_CENSUS=(
    ('build.py','Children.run','subprocess.Popen','argv','boundary'),
    ('build.py','blobs','subprocess.run',"['git', '-C', str(repo), 'ls-tree', '-r', '-z', commit, '--', rel]",'git'),
    ('build.py','blobs','subprocess.run',"['git', '-C', str(repo), 'cat-file', 'blob', blob]",'git'),
    ('build.py','build_helper','children.run','list(HELPER_ARGV)','helper-other'),
    ('build.py','build_helper','children.run',"[binary, 'version']",'helper-other'),
    ('prepare.py','git','subprocess.run',"['git', '-C', str(REPO), *args]",'git'),
    ('prepare.py','unpack','children.run',"['git', '-C', REPO, 'archive', '--format=tar', '-o', archive, PIN['commit']]",
     'git'),
    ('prepare.py','unpack','children.run',"['tar', '-x', '-f', archive, '-C', old]",'tar'),
    ('prepare.py','unpack','children.run',"['git', 'init', '--quiet', '--bare', index]",'git'),
    ('prepare.py','unpack','children.run',"[*tree_of, 'add', '--all', '--force', '.']",'git'),
    ('prepare.py','unpack','children.run',"[*tree_of, 'write-tree']",'git'),
    ('prepare.py','build_old','children.run','list(OLD_ARGV)','cargo'),
    ('prepare.py','toolchain','children.run','argv','rustc, cargo'),
    ('prepare.py','toolchain','children.run',"[cc, '--version']",'cc'),
    ('prepare.py','run','children.run','argv','driver'),
    ('prepare.py','run','children.run',"[root / 'bin/m4-sqlite', 'readback', '--fixture', '--immutable', root / DB, "
     "'--ranges', ranges, '--objects', root / OBJECTS]",'helper-store'),
    ('prepare.py','main','run','Path(os.path.abspath(a.root))','cli-entry'))

def fixture_sources():
    """(A1) Every *.py under fixture/ by its path relative to fixture/, its text decoded from its bytes unchanged."""
    return {p.relative_to(FIXTURE).as_posix():p.read_bytes().decode() for p in sorted(FIXTURE.rglob('*.py'))}

def fixture_launches(name,source):
    """(A2) Every process launch of one fixture/ source in source order, each ((file, enclosing def qualname, the
    callee, the first argument), the call): every call whose callee's last name is in LAUNCHERS or starts with one of
    LAUNCHER_PREFIXES (callee and argument as ast.unparse gives them; '' for no positional argument)."""
    import ast
    out=[]
    def visit(node,scope):
        for child in ast.iter_child_nodes(node):
            if isinstance(child,(ast.FunctionDef,ast.AsyncFunctionDef,ast.ClassDef)):
                visit(child,scope+[child.name]);continue
            if isinstance(child,ast.Call):
                f=child.func
                last=f.id if isinstance(f,ast.Name) else f.attr if isinstance(f,ast.Attribute) else ''
                if last in LAUNCHERS or last.startswith(LAUNCHER_PREFIXES):
                    first=ast.unparse(child.args[0]) if child.args else ''
                    out.append(((name,'.'.join(scope) or '<module>',ast.unparse(f),first),child))
            visit(child,scope)
    visit(ast.parse(source),[])
    return out

def fixture_store_problems(source):
    """(A3) prepare.py's store opens as fixture_db_opens reads them: exactly one found row, the argv of the census's
    helper-store launch (readback with --immutable and no --readonly), and no bad row; else one problem."""
    found,bad=fixture_db_opens(source)
    store={row[:4] for row in LAUNCH_CENSUS if row[4]=='helper-store'}
    lines={call.args[0].lineno for row,call in fixture_launches('prepare.py',source) if row in store and call.args}
    ok=[r for r in found if r[0] in lines and r[1]=='readback' and '--immutable' in r[2] and '--readonly' not in r[2]]
    if bad or len(found)!=1 or len(ok)!=1:
        return [f'store: prepare.py opens the root store other than once by the helper-store launch with readback '
                f'--immutable alone: found {found}, bad {bad}']
    return []

def fixture_launch_problems(sources):
    """M4T03F1-108, DC-PK2A-108 Amendment 1: the problems of fixture/'s sources ({name relative to fixture/: text}),
    fail closed on any change: (A1) a name or sha256 other than FIXTURE_SHA256's, (A2) a launch added to or removed
    from LAUNCH_CENSUS (as a multiset), (A3) fixture_store_problems of prepare.py. [] when fixture/ is as reviewed."""
    import hashlib
    from collections import Counter
    problems=[]
    for name in sorted(set(sources)|set(FIXTURE_SHA256)):
        if name not in FIXTURE_SHA256:why='a .py under fixture/ that FIXTURE_SHA256 does not pin'
        elif name not in sources:why='pinned by FIXTURE_SHA256, no .py under fixture/'
        else:
            got=hashlib.sha256(sources[name].encode()).hexdigest()
            if got==FIXTURE_SHA256[name]:continue
            why=f'sha256 {got}, not the pinned {FIXTURE_SHA256[name]}'
        problems.append(f'digest: {name}: {why}: re-review every launch site of {name} and every value its argvs '
                        'receive for M4T03F1-108, then update LAUNCH_CENSUS and FIXTURE_SHA256 in the same commit as '
                        'the change')
    rows=Counter(row for name in sorted(sources) for row,_ in fixture_launches(name,sources[name]))
    census=Counter(row[:4] for row in LAUNCH_CENSUS)
    problems+=[f'census: added launch {row!r}: not in LAUNCH_CENSUS' for row in sorted((rows-census).elements())]
    problems+=[f'census: removed launch {row!r}: in LAUNCH_CENSUS, not in fixture/' for row in
               sorted((census-rows).elements())]
    problems+=fixture_store_problems(sources.get('prepare.py',''))
    return problems

# PK2A-R-100 (DC-PK2A-108): helper argvs the 108 guard reads as bad rows beside the valid readback, each (name, source,
# why); PK2A-R-150: each amended into prepare.py is a census row added and a digest mismatch.
HELPER_BESIDE=[('concatenated subcommand',"children.run([root / 'bin/m4-sqlite', 'sel' + 'ect', '--readonly', root / DB,"
                " 'SELECT 1'])",'subcommand not a known constant (BinOp)'),
               ('starred subcommand',"children.run([root / 'bin/m4-sqlite', *'select --readonly'.split(), root / DB,"
                " 'SELECT 1'])",'subcommand not a known constant (Starred)'),
               ('variable subcommand',"children.run([root / 'bin/m4-sqlite', mode, '--immutable', root / DB, 'SELECT 1'])",
                'subcommand not a known constant (Name)'),
               ('unknown subcommand',"children.run([root / 'bin/m4-sqlite', 'vacuum', '--immutable', root / DB])",
                "subcommand not a known constant ('vacuum')"),
               ('tuple, computed subcommand',"children.run((root / 'bin/m4-sqlite', 'sel' + 'ect', '--readonly', root / DB,"
                " 'SELECT 1'))",'subcommand not a known constant (BinOp)'),
               ('helper path bound to a name',"helper = root / 'bin/m4-sqlite'\n"
                "children.run([helper, 'sel' + 'ect', '--readonly', root / DB, 'SELECT 1'])",
                'helper path outside an argv head (Assign)'),
               ('helper name bound to a name',"name = 'm4-sqlite'\n"
                "children.run([root / 'bin' / name, 'sel' + 'ect', '--readonly', root / DB, 'SELECT 1'])",
                'helper path outside an argv head (Assign)'),
               ('helper path built in a call',"children.run([str(root / 'bin/m4-sqlite'), 'sel' + 'ect', '--readonly',"
                " root / DB, 'SELECT 1'])",'helper path outside an argv head (Call)')]

class FixturePrepare(unittest.TestCase):
    """The preparation command of the prebuilt fixture (docs/adr/ADR-042.md decision 3 "准备命令", slice F1): pure
    checks of its source, no build and no fixture."""
    def test_m4t03f1_108_the_fixture_root_store_is_opened_only_immutable(self):
        # M4T03F1-108: m4-sqlite's integrity and select --readonly leave -wal/-shm beside a WAL store (the F1 review's
        # sidecar probe), --immutable leaves nothing; the fixture root's store opened any other way changes the root.
        # prepare.py is the one code that opens the root's store: every m4-sqlite call there passes --immutable. The
        # corpus proves the guard sees the other forms.
        corpus=[("[root / 'bin/m4-sqlite', 'readback', '--fixture', '--readonly', root / DB]",False),
                ("[helper, 'integrity', root / DB]",False),
                ("[root / 'bin/m4-sqlite', 'select', root / DB, 'SELECT 1']",False),
                ("[root / 'bin/m4-sqlite', 'select', '--immutable', '--readonly', root / DB, 'SELECT 1']",False),
                ("[root / 'bin/m4-sqlite', 'backup', '--immutable', root / DB, out]",True),
                ("[root / 'bin/m4-sqlite', 'select', '--immutable', root / DB, 'SELECT 1']",True)]
        # PK2A-R-151: a corpus row is an argv, read as a call's direct argument (a bare list expression launches nothing:
        # the last escaping row).
        for src,ok in corpus:
            with self.subTest(src=src):
                found,bad=fixture_db_opens(f'children.run({src})')
                self.assertEqual((len(found),len(bad)),(1,0 if ok else 1),(found,bad))
        # LOW15-R-102: an argv the guard cannot read whole is one bad row that says why, not an unseen call: a variable
        # command word, a tuple argv, a list bound to a name (append) or joined to another, a concatenated or formatted
        # flag, a starred element beside the valid readback.
        call="children.run([root / 'bin/m4-sqlite', 'readback', '--fixture', '--immutable', {}root / DB])"
        # PK2A-R-100 (DC-PK2A-108): the first form is two bad rows, the stray subcommand and the argv headed by the
        # helper whose subcommand is a variable. PK2A-R-151: the last form, a bare list expression, launches nothing (an
        # expression statement is no argv parent).
        escaping=[("cmd = 'readback'\nchildren.run([root / 'bin/m4-sqlite', cmd, '--fixture', '--readonly', root / DB])",
                   ('not in an argv list (Assign)','subcommand not a known constant (Name)')),
                  ("children.run((root / 'bin/m4-sqlite', 'readback', '--fixture', '--readonly', root / DB))",
                   'not in an argv list (Tuple)'),
                  ("argv = [root / 'bin/m4-sqlite', 'readback', '--fixture', '--immutable', root / DB]\n"
                   "argv.append('--readonly')\nchildren.run(argv)",'bound or joined (Assign)'),
                  ("children.run([root / 'bin/m4-sqlite', 'readback', '--fixture', '--immutable'] + ['--readonly', root / DB])",
                   'bound or joined (BinOp)'),
                  (call.format("'--read' + 'only', "),'unreadable element (BinOp)'),
                  (call.format("f'--{mode}', "),'unreadable element (JoinedStr)'),
                  (call.format("*extra, "),'unreadable element (Starred)'),
                  (call.format("*('--readonly',), "),'unreadable element (Starred)'),
                  ("[root / 'bin/m4-sqlite', 'select', '--immutable', root / DB, 'SELECT 1']",'bound or joined (Expr)')]
        for src,whys in escaping:
            whys=(whys,) if isinstance(whys,str) else whys
            with self.subTest(src=src):
                found,bad=fixture_db_opens(src)
                self.assertEqual((len(found),len(bad)),(len(whys),len(whys)),(found,bad))
                for why,row in zip(whys,bad):self.assertIn(why,row[3],bad)
        found,bad=fixture_db_opens(call.format(''));self.assertEqual((len(found),len(bad)),(1,0),(found,bad))
        self.assertEqual(fixture_db_opens("manifest = {'readback': readback}"),([],[]),'a dict key is no argv')
        # PK2A-R-100 (DC-PK2A-108): the helper's argv is found by its executable, a list headed by a path naming
        # m4-sqlite, so a subcommand that is no constant cannot hide it (the review's two forms); a tuple headed by it
        # is a helper argv too; and every constant naming m4-sqlite is the head of such an argv: a helper path bound to
        # a name or built in a call is a bad row. Each beside the valid readback: one more found row, one bad row.
        for name,src,why in HELPER_BESIDE:
            with self.subTest(name):
                found,bad=fixture_db_opens(call.format('')+'\n'+src)
                self.assertEqual((len(found),len(bad)),(2,1),(found,bad))
                self.assertIn(why,bad[0][3],bad)
        # Not a store opened, so no row: the helper's one other subcommand (scripts/product/m4measure/sqlite-helper/
        # src/main.rs:72), its name as a label (a dict key, an index, a row of a for loop's table: prepare.py's
        # binaries) and prose in a docstring.
        quiet=[('version',"children.run([root / 'bin/m4-sqlite', 'version'])"),
               ('dict key and index',"binaries = {'m4-sqlite': {}}\nbinaries['m4-sqlite'].update(argv=argv)"),
               ('a row of a for table',"for name, src in (('hoh', a), ('m4-sqlite', b)):\n    dest = root / 'bin' / name"),
               ('docstring','"""Reads the store back with the m4-sqlite helper."""')]
        for name,src in quiet:
            with self.subTest(name):
                found,bad=fixture_db_opens(call.format('')+'\n'+src)
                self.assertEqual((len(found),len(bad)),(1,0),(found,bad))
        # DC-PK2A-108 Amendment 1 (A3): the real prepare.py opens the store exactly once, by the census's helper-store
        # launch: readback, --immutable, no --readonly, no bad row.
        found,bad=fixture_db_opens((FIXTURE/'prepare.py').read_text())
        self.assertEqual(bad,[])
        flags=['--fixture','--immutable','--ranges','--objects']
        self.assertEqual([r[1:] for r in found],[('readback',flags,'')],found)
        self.assertEqual(fixture_store_problems((FIXTURE/'prepare.py').read_text()),[])
    def test_m4t03f1_108_the_fixture_launches_are_a_closed_world(self):
        """M4T03F1-108, DC-PK2A-108 Amendment 1 (PK2A-R-150): the launches of fixture/*.py are a closed world.

        fixture_db_opens classifies the helper argvs it can read; it does not prove there is no other. (A1)
        FIXTURE_SHA256 pins every *.py under fixture/ (the name set too), (A2) LAUNCH_CENSUS is the reviewed list of
        their process launches, (A3) its one helper-store launch is the only store open of prepare.py, readback with
        --immutable and no --readonly. A new launch is a census row added and a digest mismatch; an argv value changed
        outside any launch is a digest mismatch alone (A1's role).
        Limits: launches outside fixture/ (fixture_verify, release: build.Children on clones) and the Rust driver
        m4_fixture.rs (the writer) are outside M4T03F1-108; the census recognises a launch by its callee's last name
        (LAUNCHERS), so its completeness over the pinned bytes rests on the review that pinned them (they import no
        asyncio, multiprocessing or pty, and every callee there is a name or an attribute), and any later edit is caught
        by A1."""
        import textwrap
        sources=fixture_sources()
        marker='    calls, pragmas = batches(report)'
        self.assertEqual(sources['prepare.py'].count(marker),1)
        def amended(snippet):
            # The snippet in prepare.run, right before the readback (the review's insertion point, exemptions.py).
            src=sources['prepare.py'].replace(marker,textwrap.indent(snippet,'    ')+'\n'+marker)
            return dict(sources,**{'prepare.py':src})
        def has(problems,prefix):return any(p.startswith(prefix) for p in problems)
        with self.subTest('the real sources'):
            self.assertEqual(fixture_launch_problems(sources),[])
        with self.subTest('the census'):
            self.assertEqual([r[:3] for r in LAUNCH_CENSUS if r[4]=='helper-store'],[('prepare.py','run','children.run')])
            for row in LAUNCH_CENSUS:
                if row[4]=='helper-other':self.assertEqual(fixture_db_opens(f'children.run({row[3]})'),([],[]),row)
        # PK2A-R-150: the review's ten forms (exemptions.py): five helper paths, each with a constant select --readonly
        # and with a table dispatching integrity and select --readonly; four of them the 108 guard accepts.
        checks=("checks = {'integrity': [root / DB], 'select': ['--readonly', root / DB, 'SELECT 1']}\n"
                "for command, args in checks.items():\n"
                "    build.checked(children.run([EXE, command, *args],\n"
                "                               stdout=logs / (command + '.stdout'), stderr=logs / (command + '.stderr')),"
                " command)")
        direct=("build.checked(children.run([EXE, 'select', '--readonly', root / DB, 'SELECT 1'],\n"
                "                           stdout=logs / 'extra.out', stderr=logs / 'extra.err'), 'extra')")
        forms=[('inline','',"root / 'bin/m4-sqlite'"),
               ('index','',"root / binaries['m4-sqlite']['path']"),
               ('dict-key-index',"paths = {'m4-sqlite': binaries['m4-sqlite']['path']}\nexe = root / paths['m4-sqlite']\n",
                'exe'),
               ('for-row',"for name, target in (('m4-sqlite', root / DB),):\n    ","root / 'bin' / name"),
               ('docstring','def tool():\n    """m4-sqlite"""\n',"root / 'bin' / tool.__doc__")]
        new=[(f'R-150 {form}-{cmd}',prefix+template.replace('EXE',exe).replace('\n','\n    ' if form=='for-row' else '\n'))
             for form,prefix,exe in forms for cmd,template in (('constant',direct),('mapping',checks))]
        new+=[(f'R-100 beside: {name}',src) for name,src,_ in HELPER_BESIDE]
        # Every launcher name, as a call of the helper's name.
        new+=[(f'launcher {callee}',f"{callee}('m4-sqlite')") for callee in
              ('subprocess.run','subprocess.Popen','subprocess.call','subprocess.check_call','subprocess.check_output',
               'os.system','os.popen','subprocess.getoutput','subprocess.getstatusoutput','os.execv','os.spawnv',
               'os.posix_spawn','os.fork','pty.fork','os.forkpty')]
        for name,snippet in new:
            with self.subTest(name):
                problems=fixture_launch_problems(amended(snippet))
                self.assertTrue(has(problems,'census: added launch'),problems)
                self.assertTrue(has(problems,'digest: prepare.py:'),problems)
        with self.subTest('an argv value changed outside any launch'):
            old="ranges = root / 'report' / 'ranges.txt'"
            self.assertEqual(sources['prepare.py'].count(old),1)
            problems=fixture_launch_problems(dict(sources,**{'prepare.py':sources['prepare.py'].replace(
                old,"ranges = root / 'report' / 'other.txt'")}))
            self.assertEqual(len(problems),1,problems);self.assertTrue(has(problems,'digest: prepare.py:'),problems)
        with self.subTest('a .py added to fixture/'):
            problems=fixture_launch_problems(dict(sources,**{'extra.py':'X = 1\n'}))
            self.assertEqual(len(problems),1,problems);self.assertTrue(has(problems,'digest: extra.py:'),problems)
        with self.subTest('a pinned .py gone'):
            problems=fixture_launch_problems({k:v for k,v in sources.items() if k!='pin.py'})
            self.assertEqual(len(problems),1,problems);self.assertTrue(has(problems,'digest: pin.py:'),problems)
        with self.subTest('A3: a second store open, --immutable'):
            problems=fixture_launch_problems(amended("children.run([root / 'bin/m4-sqlite', 'select', '--immutable',"
                                                     " root / DB, 'SELECT 1'])"))
            self.assertTrue(has(problems,'store:'),problems)
        with self.subTest('a launch of the census repeated'):
            # The census is a multiset: the driver's launch (prepare.run, children.run(argv)) once more is a row added.
            problems=fixture_launch_problems(amended("children.run(argv, stdout=logs / 'again.out',"
                                                     " stderr=logs / 'again.err')"))
            self.assertTrue(has(problems,"census: added launch ('prepare.py', 'run', 'children.run', 'argv')"),problems)
        with self.subTest('A3: the readback by a launch other than the census row'):
            src=sources['prepare.py'];old="rb_row = build.checked(children.run([root / 'bin/m4-sqlite', 'readback',"
            self.assertEqual(src.count(old),1)
            problems=fixture_launch_problems(dict(sources,**{'prepare.py':src.replace(
                old,"rb_row = build.checked(subprocess.run([root / 'bin/m4-sqlite', 'readback',")}))
            for prefix in ('census: added launch','census: removed launch','digest: prepare.py:','store:'):
                self.assertTrue(has(problems,prefix),problems)
        with self.subTest('R-151: a bare list in place of the readback'):
            readback=("    rb_row = build.checked(children.run([root / 'bin/m4-sqlite', 'readback', '--fixture', '--immutable',"
                      " root / DB,\n")
            src=sources['prepare.py'];tail="'the readback')\n"
            start=src.index(readback);end=src.index(tail,start)+len(tail)
            orphan=("    [root / 'bin/m4-sqlite', 'readback', '--fixture', '--immutable', root / DB, '--ranges', ranges,"
                    " '--objects', root / OBJECTS]\n    rb_row = {'stdout': logs / 'readback.stdout'}\n")
            problems=fixture_launch_problems(dict(sources,**{'prepare.py':src[:start]+orphan+src[end:]}))
            for prefix in ('census: removed launch','digest: prepare.py:','store:'):
                self.assertTrue(has(problems,prefix),problems)
    def test_fixture_prepare_imports_stay_in_fixture(self):
        # Every module of fixture/ imports only the standard library and modules of fixture/ itself, and none reaches
        # around that (no sys.path change, no importlib, no __import__).
        import ast
        own={p.stem for p in FIXTURE.glob('*.py')}
        self.assertIn('prepare',own)
        for path in sorted(FIXTURE.glob('*.py')):
            tree=ast.parse(path.read_text(),str(path))
            for node in ast.walk(tree):
                if isinstance(node,ast.Import):names=[a.name for a in node.names]
                elif isinstance(node,ast.ImportFrom):
                    self.assertEqual(node.level,0,f'{path.name}: a relative import');names=[node.module or '']
                else:
                    if isinstance(node,ast.Attribute) and node.attr=='path' and isinstance(node.value,ast.Name) \
                            and node.value.id=='sys':
                        self.fail(f'{path.name}:{node.lineno}: sys.path')
                    if isinstance(node,ast.Name) and node.id in ('__import__','importlib'):
                        self.fail(f'{path.name}:{node.lineno}: {node.id}')
                    continue
                for name in names:
                    top=name.split('.')[0]
                    self.assertNotEqual(top,'importlib',f'{path.name}: importlib')
                    self.assertTrue(top in sys.stdlib_module_names or top in own,
                                    f'{path.name}:{node.lineno}: imports {name}, neither standard library nor fixture/')
    def test_fixture_prepare_default_params_match_ac_064_01(self):
        # The command's default parameters, against the locked scale: AC-064-01 (given/then) and the fixture paragraph
        # and budget row of CR-028 §5.1 (both locked). Every number found must equal the default; each parameter must
        # be found at least once.
        import re
        sys.path.insert(0,str(FIXTURE))
        try:
            import prepare
        finally:
            sys.path.remove(str(FIXTURE))
        reqs=json.loads((ROOT/'contracts/requirements.json').read_text())
        found=[]
        def walk(o):
            if isinstance(o,dict):
                if o.get('id')=='AC-064-01':found.append(o['given']+'\n'+o['then'])
                for v in o.values():walk(v)
            elif isinstance(o,list):
                for v in o:walk(v)
        walk(reqs)
        self.assertEqual(len(found),1)
        cr=(ROOT/'docs/cr/CR-028-m4-detailed-spec.md').read_text()
        lines=[l for l in cr.splitlines() if l.startswith('fixture_build') or l.startswith('| 百万事件夹具')]
        self.assertEqual(len(lines),2,lines)
        text=found[0]+'\n'+'\n'.join(lines)
        num=lambda v:int(v.replace(',',''))  # noqa: E731
        seen={k:[] for k in ('runs','iterations','events','objects','object_bytes','batch_rows','batch_bytes')}
        for r,i in re.findall(r'(\d+)\s*Run\s*×\s*(\d+)\s*(?:轮|iteration)',text):
            seen['runs'].append(int(r));seen['iterations'].append(int(i))
        for e in re.findall(r'([\d,]{7,})\s*(?:条[^\d\n]{0,16})?事件',text):seen['events'].append(num(e))
        for o,kib in re.findall(r'([\d,]{5,})\s*×\s*(\d+)\s*KiB',text):
            seen['objects'].append(num(o));seen['object_bytes'].append(int(kib)*1024)
        for rows,mib in re.findall(r'≤\s*(\d+)\s*行\s*/\s*(\d+)\s*MiB',text):
            seen['batch_rows'].append(int(rows));seen['batch_bytes'].append(int(mib)*1048576)
        for key,values in seen.items():
            self.assertTrue(values,f'{key}: not stated in the locked text')
            self.assertEqual(set(values),{prepare.DEFAULT[key]},key)
        self.assertEqual(set(prepare.DEFAULT),set(seen))

def compared_reference(mismatch=False):
    import reference
    hard=dict.fromkeys(reference.HARD_KEYS,1)
    spec=dict(fixture='a'*64,old_schema_producer=reference.pin_values(),fixture_root=str(ROOT),
              phase_limits={'fixture_verify':40},hard_match=hard)
    return reference.compare(spec,dict(hard,cpu_model=2) if mismatch else hard)


# Synthetic decisions for the other delivered round in tests of SSE and admission.
BLOCKS=('message','task','tool','diff','test','evidence','decision','handoff')


# TEST-015-03's evaluated release row (M4-T07 S5b), synthetic as the rows above.
PASTE_ROW={'test_id':'TEST-015-03','subscenario':'paste_rss','path':'direct','status':'PASS'}


def block_evaluation():
    return dict(status='PASS',kinds={k:dict(status='PASS') for k in BLOCKS})


class ReleaseDerivation(unittest.TestCase):
    """ADR-042 R1: independent collector decisions, synthetic data, never live acceptance."""
    def setUp(self):
        self.ev=tmpdir(self)
        self.env=dict(os.environ,HOH_EVIDENCE_DIR=str(self.ev),HOH_M4_EXEC_ID='r1-fixture')
        self.env.pop('HOH_M4_LOCKS',None)

    def test_early_failure_writes_all_three_artifacts(self):
        r=subprocess.run(CLI+['collect','--evidence',str(self.ev)],env=self.env,capture_output=True,text=True)
        self.assertEqual(r.returncode,0,r.stderr)
        self.assertEqual((self.ev/'m4-samples.jsonl').read_bytes(),b'')
        self.assertEqual(json.loads((self.ev/'m4-environment.json').read_text())['match'],'not_compared')
        summary=json.loads((self.ev/'m4-measurements.json').read_text())
        self.assertEqual(len(summary['samples']),8)
        self.assertTrue(all(s['reason']=='not_executed' for s in summary['samples']))

    def test_environment_mismatch_merge_preserves_failure(self):
        rows=[{'schema_version':'1.0','test_id':'TEST-064-05','name':'debug','status':'PASS'}]
        verdict={'status':'MISMATCH','reason':'REFERENCE_ENV_MISMATCH','mismatches':['cpu_model']}
        merged,rc=admission.merge(rows,['TEST-064-05'],verdict=verdict)
        self.assertEqual(rc,78);self.assertEqual(merged[0]['status'],'SKIPPED')
        self.assertEqual(json.loads(merged[0]['detail'])['reason'],'REFERENCE_ENV_MISMATCH')
        rows[0]['status']='FAIL'
        merged,rc=admission.merge(rows,['TEST-064-05'],verdict=verdict)
        self.assertEqual(rc,1);self.assertEqual(merged[0]['status'],'FAIL')

    def derive(self,debug=None,release=None,**kw):
        import importlib
        self.assertTrue((PKG/'derive.py').is_file(),'the independent release derivation is missing')
        d=importlib.import_module('derive')
        if debug is None:
            debug=[{'schema_version':'1.0','test_id':tid,'name':n,'status':'PASS'}
                   for tid,req in d.REQUIRED.items() for n in req['debug']]
        if release is None:
            release=[{'test_id':'TEST-064-05','subscenario':s,'path':p,'status':'PASS'}
                     for s in ('sse_fast','sse_slow','sse_reconnect','sse_conflict') for p in ('service','scope')]
            # TEST-015-03 is delivered since M4-T07 S5b: complete release rows hold its row too.
            release.append(dict(PASTE_ROW))
        opts={'wrapped':True,'reference':compared_reference(),'t05':block_evaluation(),'t10':t10_evaluation(),'teardown':{'ok':True},'admission_record':{'ok':True,'verdict':{'status':'OK'}}}
        opts.update(kw)
        return d.derive(debug,release,**opts)

    def reasons(self,rows):
        return [json.loads(r['detail'])['reason'] for r in rows if r.get('detail')]

    def test_dry_run_limits_never_derive_measurement_pass(self):
        # M4T03F2-L02: even otherwise complete, passing observations remain diagnostic.
        for name in phases.PHASES:
            for flags in ({'formal':False},{'dry_run':True}):
                with self.subTest(phase=name,flags=flags):
                    record={'phase':name,'status':'PASS',**flags}
                    rows,code=self.derive(phases=[record])
                    self.assertEqual(code,78)
                    self.assertTrue(all(r['status']=='SKIPPED' for r in rows),rows)
                    self.assertEqual(set(self.reasons(rows)),{'DRY_RUN_LIMITS'})
                    rows,code=self.derive(release=[],phases=[record])
                    self.assertEqual(code,78)
                    self.assertNotIn('SUBSCENARIO_MISSING',self.reasons(rows))
        admission_record={'ok':True,'verdict':{'status':'NON_MEASUREMENT','reason':'DRY_RUN_LIMITS',
                                              'dry_run_phases':['measure']}}
        rows,code=self.derive(admission_record=admission_record)
        self.assertEqual(code,78);self.assertTrue(all(r['status']=='SKIPPED' for r in rows))
        failed={'test_id':'TEST-064-05','subscenario':'sse_fast','path':'service','status':'FAIL','reason':'LATENCY'}
        rows,code=self.derive(release=[failed],phases=[{'phase':'measure','status':'PASS','formal':False}])
        self.assertEqual(code,1);self.assertIn('LATENCY',self.reasons(rows))
        self.assertFalse(any(r['status']=='PASS' for r in rows))
        rows,code=self.derive(phases=[{'phase':'measure','status':'PASS','formal':False}],teardown=None)
        self.assertEqual(code,1);self.assertIn('CLEANUP_UNPROVEN',self.reasons(rows))
        rows,code=self.derive(phases=[{'phase':'measure','status':'PASS','formal':False}],
                              admission_record={'ok':True})
        self.assertEqual(code,1);self.assertIn('ADMISSION_UNPROVEN',self.reasons(rows))

    def test_debug_and_release_are_both_required(self):
        rows,code=self.derive(debug=[])
        self.assertEqual(code,1);self.assertIn('DEBUG_ROW_MISSING',self.reasons(rows))
        rows,code=self.derive(release=[])
        self.assertEqual(code,1);self.assertIn('SUBSCENARIO_MISSING',self.reasons(rows))
        rows,code=self.derive()
        self.assertEqual((code,self.reasons(rows),{r['status'] for r in rows}),(0,[],{'PASS'}))   # every obligation is delivered

    def test_missing_or_ignored_required_debug_is_failure(self):
        import importlib
        self.assertTrue((PKG/'derive.py').is_file(),'the independent release derivation is missing')
        d=importlib.import_module('derive')
        debug=[{'schema_version':'1.0','test_id':t,'name':n,'status':'PASS'}
               for t,q in d.REQUIRED.items() for n in q['debug']]
        for variant in ('missing','ignored','infrastructure_only'):
            rows=[dict(r) for r in debug]
            if variant=='missing':rows=rows[1:]
            elif variant=='ignored':rows[0]['status']='SKIPPED'
            else:rows=[r for r in rows if r['test_id']=='TEST-064-01']
            out,code=self.derive(debug=rows)
            self.assertEqual(code,1);self.assertIn('DEBUG_ROW_MISSING',self.reasons(out))

    def test_noise_precedes_missing_release_but_preserves_failures(self):
        noise={'ok':True,'verdict':{'status':'NOISE','classes':['unregistered_workload']}}
        rows,code=self.derive(release=[],admission_record=noise)
        self.assertEqual(code,78);self.assertNotIn('SUBSCENARIO_MISSING',self.reasons(rows))
        rows,code=self.derive(release=[{'test_id':'TEST-064-05','subscenario':'sse_fast','path':'service','status':'FAIL','reason':'LATENCY'}],admission_record=noise)
        self.assertEqual(code,1);self.assertIn('LATENCY',self.reasons(rows))

    def test_unwrapped_and_mismatch_subrecord_scope(self):
        rows,code=self.derive(release=[],wrapped=False,teardown=None,admission_record=None)
        self.assertEqual(code,78)
        self.assertFalse({'CLEANUP_UNPROVEN','ADMISSION_UNPROVEN','SUBSCENARIO_MISSING'} & set(self.reasons(rows)))
        ref=compared_reference(mismatch=True)
        rows,code=self.derive(release=[],reference=ref)
        self.assertEqual(code,78);self.assertIn('REFERENCE_ENV_MISMATCH',self.reasons(rows))
        rows,code=self.derive(release=[],reference=ref,teardown=None)
        self.assertEqual(code,1);self.assertIn('CLEANUP_UNPROVEN',self.reasons(rows))
        rows,code=self.derive(admission_record=None)
        self.assertEqual(code,1);self.assertIn('ADMISSION_UNPROVEN',self.reasons(rows))

    def test_phase_failure_is_not_hidden_by_not_delivered(self):
        # M4T03R1-101: the previous loop also asserted that a non-timeout backfill failure
        # suppressed SUBSCENARIO_MISSING. That locked in the wrong attribution (derive.py blamed
        # failed[0]). A backfill failure that does not time out does not skip measure, so an empty
        # release stays SUBSCENARIO_MISSING. Failures that do skip measure still must not.
        for phase,cause in [('release_build','BUILD_FAILED'),('measure','PHASE_TIMEOUT'),('debug_integration','InheritError')]:
            with self.subTest(phase=phase):
                rows,code=self.derive(release=[],phases=[{'phase':phase,'status':'FAIL','reason':cause}])
                self.assertEqual(code,1)
                self.assertTrue(any(r['name']=='m4_measure::phase_'+phase and r['status']=='FAIL' for r in rows))
                self.assertNotIn('SUBSCENARIO_MISSING',self.reasons(rows))
        rows,code=self.derive(release=[],phases=[{'phase':'backfill','status':'FAIL','reason':'BACKFILL_KILL_MISSED'}])
        self.assertEqual(code,1)
        self.assertTrue(any(r['name']=='m4_measure::phase_backfill' and r['status']=='FAIL' for r in rows))
        self.assertIn('SUBSCENARIO_MISSING',self.reasons(rows))
        gap=next(r for r in rows if r['name'].endswith('sse_fast[service]'))
        self.assertEqual(json.loads(gap['detail'])['reason'],'SUBSCENARIO_MISSING')
        self.assertNotIn('phase',json.loads(gap['detail']))
        rows,code=self.derive(release=[],phases=[{'phase':'backfill','status':'FAIL','reason':'PHASE_TIMEOUT'}])
        self.assertEqual(code,1);self.assertNotIn('SUBSCENARIO_MISSING',self.reasons(rows));self.assertIn('PHASE_TIMEOUT',self.reasons(rows))
        rows,code=self.derive(debug=[],phases=[{'phase':'debug_integration','status':'FAIL','reason':'PHASE_REFUSED'}])
        self.assertEqual(code,1);self.assertIn('DEBUG_ROW_MISSING',self.reasons(rows))

    def test_non_timeout_backfill_leaves_a_measure_gap_as_subscenario_missing(self):
        # M4T03R1-101: backfill FAIL BACKFILL_KILL_MISSED, measure PASS, only sse_fast[service] absent.
        release=[{'test_id':'TEST-064-05','subscenario':s,'path':p,'status':'PASS'}
                 for s in ('sse_fast','sse_slow','sse_reconnect','sse_conflict') for p in ('service','scope')
                 if not (s=='sse_fast' and p=='service')]
        phases=[{'phase':'backfill','status':'FAIL','reason':'BACKFILL_KILL_MISSED'},{'phase':'measure','status':'PASS'}]
        rows,code=self.derive(release=release,phases=phases)
        self.assertEqual(code,1)
        gap=next(r for r in rows if r['name'].endswith('sse_fast[service]'))
        detail=json.loads(gap['detail'])
        self.assertEqual(detail['reason'],'SUBSCENARIO_MISSING')
        self.assertNotIn('phase',detail)
        self.assertTrue(any(r['name']=='m4_measure::phase_backfill' and r['status']=='FAIL' for r in rows))

    def test_duplicate_release_rows_all_fail(self):
        row={'test_id':'TEST-064-05','subscenario':'sse_fast','path':'service','status':'PASS'}
        rows,code=self.derive(release=[row,row])
        self.assertEqual(code,1)
        dup=[r for r in rows if 'sse_fast[service]' in r['name']]
        self.assertEqual(len(dup),2)
        self.assertTrue(all(r['status']=='FAIL' and json.loads(r['detail'])['reason']=='DUPLICATE_ROW' for r in dup))

    def test_fixture_verify_failure_is_not_skipped_and_keeps_the_first_cause(self):
        failed={'phase':'fixture_verify','status':'FAIL','reason':'FIXTURE_MISSING',
                'mismatches':[{'code':'FIXTURE_MISSING','field':'manifest','expected':'regular file',
                               'actual':'/missing/manifest.json'}]}
        later=[{'phase':p,'status':'not_executed','reason':'PHASE_FAILED_EARLIER',
                'cause_phase':'fixture_verify'} for p in ('backfill','measure')]
        rows,code=self.derive(release=[],phases=[failed,*later])
        self.assertEqual(code,1)
        fixture=[r for r in rows if r['name']=='m4_measure::phase_fixture_verify']
        self.assertEqual(len(fixture),1)
        self.assertEqual((fixture[0]['test_id'],fixture[0]['status']),('TEST-064-01','FAIL'))
        detail=json.loads(fixture[0]['detail'])
        self.assertEqual(detail['cause'],'FIXTURE_MISSING')
        self.assertIn('/missing/manifest.json',fixture[0]['detail'])
        release=[r for r in rows if r['name'].startswith('m4_measure::test_064_05_')]
        self.assertEqual(len(release),8)
        for r in release:
            self.assertEqual(r['status'],'FAIL')
            self.assertEqual(json.loads(r['detail']),{'reason':'PHASE_FAILED','phase':'fixture_verify'})
        self.assertEqual(failed['reason'],'FIXTURE_MISSING')
        self.assertTrue(all(p['status']=='not_executed' and p['cause_phase']=='fixture_verify' for p in later))

    def test_fixture_verify_detail_aggregates_every_code_and_binds_the_record(self):
        ref={'path':'m4/fixture/record.json','sha256':'a'*64}
        mismatches=[{'code':code,'field':f'files/{n}','expected':'expected-'+'x'*200,
                     'actual':'actual-'+'y'*200} for n in range(100)
                    for code in ('FIXTURE_HASH_MISMATCH','FIXTURE_SHAPE','FIXTURE_ROOT_CHANGED')]
        rows,exit_code=self.derive(release=[],phases=[{'phase':'fixture_verify','status':'FAIL',
            'reason':mismatches[0]['code'],'mismatches':mismatches,'fixture_record':ref}])
        self.assertEqual(exit_code,1)
        row=next(r for r in rows if r['name']=='m4_measure::phase_fixture_verify')
        self.assertLessEqual(len(row['detail']),4096)
        detail=json.loads(row['detail'])
        self.assertIn('record',detail)
        self.assertEqual(detail['record'],ref)
        self.assertEqual([(c['code'],c['count']) for c in detail['counts']],
                         [(c,100) for c in ('FIXTURE_HASH_MISMATCH','FIXTURE_SHAPE','FIXTURE_ROOT_CHANGED')])
        self.assertTrue(all(c['first']['field']=='files/0' and 'expected' in c['first'] and 'actual' in c['first']
                            for c in detail['counts']))

    def test_duplicate_rows_are_not_failures_when_admission_skips(self):
        # M4T03R1-102: DUPLICATE_ROW only when admission holds. NOISE and REFERENCE_ENV_MISMATCH
        # keep existing release FAILs and let admission.merge skip the rest (exit 78 when none fail).
        row={'test_id':'TEST-064-05','subscenario':'sse_fast','path':'service','status':'PASS'}
        noise={'ok':True,'verdict':{'status':'NOISE','classes':['unregistered_workload']}}
        rows,code=self.derive(release=[row,dict(row)],admission_record=noise)
        self.assertEqual(code,78)
        self.assertNotIn('DUPLICATE_ROW',self.reasons(rows))
        dup=[r for r in rows if 'sse_fast[service]' in r['name']]
        self.assertGreaterEqual(len(dup),1)
        self.assertTrue(all(r['status']=='SKIPPED' for r in dup),dup)
        fail=dict(row,status='FAIL',reason='LATENCY')
        rows,code=self.derive(release=[fail,dict(row)],admission_record=noise)
        self.assertEqual(code,1)
        self.assertIn('LATENCY',self.reasons(rows))
        self.assertNotIn('DUPLICATE_ROW',self.reasons(rows))
        ref=compared_reference(mismatch=True)
        rows,code=self.derive(release=[row,dict(row)],reference=ref)
        self.assertEqual(code,78)
        self.assertNotIn('DUPLICATE_ROW',self.reasons(rows))
        self.assertIn('REFERENCE_ENV_MISMATCH',self.reasons(rows))

    def test_collector_evaluates_latency_and_clock_instead_of_driver_claim(self):
        import importlib
        self.assertTrue((PKG/'derive.py').is_file(),'the independent release derivation is missing')
        d=importlib.import_module('derive')
        samples=[{'seq':n,'marker':n,'emit_mono_ns':n*1000000000,'receive_mono_ns':n*1000000000+600000000,
                  'latency_ns':600000000} for n in range(10000)]
        facts={'status':'PASS','committed_seqs':list(range(10000)),'received_seqs':list(range(10000)),
               'inputs':[{'accepted_seq':n,'queued_seq':n+100,'rejected_seq':n+200} for n in range(100)],
               'kinds':{'tool':1,'decision':1,'acceptance':1},'clock':{'agent_boot_id':'boot','driver_boot_id':'boot',
               'agent_time_ns':1,'driver_time_ns':1},'auth':{'valid':200,'missing':403,'wrong':403,'host':403}}
        result=d.evaluate('sse_fast',samples,facts)
        self.assertEqual(result['status'],'FAIL');self.assertEqual(result['reason'],'LATENCY')
        samples[0]['receive_mono_ns']=-1
        self.assertEqual(d.evaluate('sse_fast',samples,facts)['reason'],'CLOCK_ORDER')

class ReferenceComparison(unittest.TestCase):
    def module(self):
        import importlib
        self.assertTrue((PKG/'reference.py').is_file(),'reference comparison is missing')
        return importlib.import_module('reference')

    def test_null_is_incomplete_and_mismatch_is_78(self):
        r=self.module()
        hard={k:1 for k in r.HARD_KEYS}
        ref={'hard_match':hard,'old_schema_producer':r.pin_values(),'fixture':'a'*64,
             'fixture_root':str(tmpdir(self)),'phase_limits':{'fixture_verify':600}}
        observation={k:1 for k in r.PREFLIGHT_KEYS}
        self.assertEqual(r.compare(ref,observation)['match'],'hard')
        ref['hard_match']=dict(hard,cpu_model=None)
        self.assertEqual(r.compare(ref,observation)['reason'],'REFERENCE_INCOMPLETE')
        ref['hard_match']=dict(hard,cpu_model=2)
        result=r.compare(ref,observation)
        self.assertEqual(result['match'],'mismatch');self.assertEqual(result['exit'],78)
        self.assertEqual(r.compare(ref,observation,feasibility=True)['match'],'not_compared')

    def test_pin_and_cargo_defaults(self):
        r=self.module();d=tmpdir(self);(d/'Cargo.toml').write_text('[workspace]\nmembers=[]\n')
        self.assertEqual(r.release_profile(d),{'build_profile':'release','release_opt_level':3,'release_lto':False})
        self.assertEqual(r.pin_values()['commit'],'cc2c2df6fb2d5dccfdefc0af5d4170093f2223c2')
        self.assertEqual(r.verify_helper_lock(ROOT),[])

    def test_merge_preserves_preflight_fields(self):
        r=self.module();d=tmpdir(self);ref=d/'ref.json';env=d/'env.json'
        ref.write_text(json.dumps({'hard_match':{'cpu_model':2}}));env.write_text('{"other":1}')
        r.merge(ref,env)
        self.assertEqual(json.loads(env.read_text()),{'other':1,'m4_reference':{'hard_match':{'cpu_model':2}}})

    def test_preflight_mounts_the_measurement_root_parent(self):
        # M4T03R1-104: mount HOH_M4_OUT's parent. Fall back to the evidence directory only when
        # that directory is the measurement root, or when no measurement root is set.
        from unittest.mock import patch
        r=self.module();d=tmpdir(self);out=d/'measure-root';out.mkdir()
        env=d/'environment.json';env.write_text('{"m4_reference":{}}')
        seen={}
        def observe(repo, root):
            seen['root']=Path(root).resolve();return {},{}
        def once(evidence, updates):
            evidence.mkdir()
            seen.clear()
            with patch.dict(os.environ,updates,clear=False):
                r.preflight(env,evidence,lambda *_:None)
            return seen['root']
        with patch.object(r,'observe',observe):
            self.assertEqual(once(d/'ev-parent',{'HOH_M4_OUT':str(out)}),out.resolve().parent)
            ev=d/'ev-root'
            self.assertEqual(once(ev,{'HOH_M4_OUT':str(ev)}),ev.resolve())
            saved=os.environ.pop('HOH_M4_OUT',None)
            try:self.assertEqual(once(d/'ev-unset',{}), (d/'ev-unset').resolve())
            finally:
                if saved is not None:os.environ['HOH_M4_OUT']=saved

class BlockBackend(unittest.TestCase):
    """Fake sysfs trees for reference.block_backend. A plain disk or partition stays the disk's
    device class. A device-mapper or md device with slaves is a stack. The CI shape (dm-0 over a
    partition and a whole disk) is null on the pre-fix walk."""
    def module(self):
        import importlib
        return importlib.import_module('reference')
    def sysfs(self):
        root=tmpdir(self)/'sys';(root/'dev'/'block').mkdir(parents=True);return root
    def plain(self,model,vendor=None,typ=None):
        return {'vendor':vendor,'model':model,'type':typ}
    def link(self,path,target):
        path.parent.mkdir(parents=True,exist_ok=True)
        path.symlink_to(os.path.relpath(target,path.parent))
    def dev(self,root,number,target):
        self.link(root/'dev'/'block'/number,target)
    def slave(self,stack,name,target):
        self.link(stack/'slaves'/name,target)
    def disk(self,root,rel,model,rotational='0',vendor=None,typ=None):
        base=root/rel;base.mkdir(parents=True,exist_ok=True)
        (base/'device').mkdir(exist_ok=True);(base/'device'/'model').write_text(model+'\n')
        if vendor is not None:(base/'device'/'vendor').write_text(vendor+'\n')
        if typ is not None:(base/'device'/'type').write_text(typ+'\n')
        (base/'queue').mkdir(exist_ok=True);(base/'queue'/'rotational').write_text(str(rotational)+'\n')
        return base
    def stack_dev(self,root,name,rotational='0',mapper=None,level=None):
        base=root/'devices'/'virtual'/'block'/name;base.mkdir(parents=True,exist_ok=True)
        (base/'queue').mkdir(exist_ok=True);(base/'queue'/'rotational').write_text(str(rotational)+'\n')
        if mapper is not None:
            (base/'dm').mkdir(exist_ok=True);(base/'dm'/'name').write_text(mapper+'\n')
        if level is not None:
            (base/'md').mkdir(exist_ok=True);(base/'md'/'level').write_text(level+'\n')
        return base
    def nest(self,root,levels):
        disk=self.disk(root,'devices/pci/sda','DISK',rotational='0',vendor='V',typ='0')
        child=disk
        for i in range(levels):
            node=self.stack_dev(root,f'dm-{i}',rotational='1' if i==levels-1 else '0',mapper=f'n{i}')
            self.slave(node,child.name,child);child=node
        self.dev(root,'252:0',child)
    def test_a_partition_of_a_plain_disk_is_the_parent(self):
        r=self.module();root=self.sysfs()
        disk=self.disk(root,'devices/pci/sda','QEMU HARDDISK',rotational='1',vendor='QEMU',typ='0')
        part=disk/'sda2';part.mkdir();(part/'queue').mkdir();(part/'queue'/'rotational').write_text('0\n')
        self.dev(root,'8:2',part)
        self.assertEqual(r.block_backend(root,'8:2'),(self.plain('QEMU HARDDISK','QEMU','0'),'1'))
    def test_mount_reads_the_given_sysfs_root(self):
        r=self.module();root=self.sysfs()
        _source,fs,dev=r._mount_fields(Path('/'))
        disk=self.disk(root,'devices/pci/sentinel','SENTINEL-MODEL',rotational='0',vendor='SENTINEL',typ='0')
        self.dev(root,dev,disk)
        info,rotational=r.mount(Path('/'),root)
        self.assertEqual(info['fs_type'],fs)
        self.assertEqual(info['backend_class'],self.plain('SENTINEL-MODEL','SENTINEL','0'))
        self.assertEqual(rotational,'0')
    def test_ci_device_mapper_over_a_partition_and_a_whole_disk(self):
        # Slave names sort nvme0n1p1 before nvme1n1. Canonical JSON sorts the EC2 disk first.
        r=self.module();root=self.sysfs()
        nvme0=self.disk(root,'devices/pci/nvme0n1','Amazon Elastic Block Store',rotational='0')
        part=nvme0/'nvme0n1p1';part.mkdir();(part/'queue').mkdir();(part/'queue'/'rotational').write_text('9\n')
        nvme1=self.disk(root,'devices/pci/nvme1n1','Amazon EC2 NVMe Instance Storage',rotational='0')
        dm=self.stack_dev(root,'dm-0',rotational='1',mapper='cow-root')
        self.slave(dm,'nvme0n1p1',part);self.slave(dm,'nvme1n1',nvme1)
        self.dev(root,'252:0',dm)
        elastic={'vendor':None,'model':'Amazon Elastic Block Store','type':None}
        ec2={'vendor':None,'model':'Amazon EC2 NVMe Instance Storage','type':None}
        backend,rotational=r.block_backend(root,'252:0')
        self.assertEqual(rotational,'1')
        self.assertEqual(backend,{'stack':'dm-0','name':'cow-root','members':[ec2,elastic]})
    def test_nested_device_mapper_over_a_disk(self):
        r=self.module();root=self.sysfs();self.nest(root,2)
        disk=self.plain('DISK','V','0')
        inner={'stack':'dm-0','name':'n0','members':[disk]}
        self.assertEqual(r.block_backend(root,'252:0'),({'stack':'dm-1','name':'n1','members':[inner]},'1'))
    def test_a_member_without_a_device_is_null(self):
        r=self.module();root=self.sysfs()
        orphan=root/'devices'/'virtual'/'block'/'loop0';orphan.mkdir(parents=True)
        (orphan/'queue').mkdir();(orphan/'queue'/'rotational').write_text('0\n')
        dm=self.stack_dev(root,'dm-0',rotational='1',mapper='bad')
        self.slave(dm,'loop0',orphan);self.dev(root,'252:0',dm)
        self.assertEqual(r.block_backend(root,'252:0'),(None,'1'))
    def test_a_device_mapper_without_slaves_is_null(self):
        r=self.module();root=self.sysfs()
        dm=self.stack_dev(root,'dm-0',rotational='1',mapper='empty');(dm/'slaves').mkdir()
        self.dev(root,'252:0',dm)
        self.assertEqual(r.block_backend(root,'252:0'),(None,None))
    def test_a_loop_device_is_null(self):
        r=self.module();root=self.sysfs()
        loop=root/'devices'/'virtual'/'block'/'loop0';loop.mkdir(parents=True)
        (loop/'queue').mkdir();(loop/'queue'/'rotational').write_text('1\n')
        self.dev(root,'7:0',loop)
        self.assertEqual(r.block_backend(root,'7:0'),(None,None))
    def test_eight_stack_levels_resolve_and_a_ninth_is_null(self):
        r=self.module();root=self.sysfs();self.nest(root,8)
        backend,rotational=r.block_backend(root,'252:0')
        self.assertEqual(rotational,'1');node=backend
        for i in range(7,-1,-1):
            self.assertEqual(node['stack'],f'dm-{i}');self.assertEqual(node['name'],f'n{i}')
            self.assertEqual(len(node['members']),1);node=node['members'][0]
        self.assertEqual(node,self.plain('DISK','V','0'))
        root=self.sysfs();self.nest(root,9)
        backend,rotational=r.block_backend(root,'252:0')
        self.assertIsNone(backend);self.assertEqual(rotational,'1')
    def test_md_level_is_the_name_and_a_missing_name_is_null(self):
        r=self.module();root=self.sysfs()
        disk=self.disk(root,'devices/pci/sda','DISK',vendor='V',typ='0')
        md=self.stack_dev(root,'md0',rotational='0',level='raid1')
        self.slave(md,'sda',disk);self.dev(root,'9:0',md)
        backend,rotational=r.block_backend(root,'9:0')
        self.assertEqual(backend,{'stack':'md0','name':'raid1','members':[self.plain('DISK','V','0')]})
        self.assertEqual(rotational,'0')
        root=self.sysfs()
        disk=self.disk(root,'devices/pci/sda','DISK',vendor='V',typ='0')
        dm=self.stack_dev(root,'dm-0',rotational='0')
        self.slave(dm,'sda',disk);self.dev(root,'252:0',dm)
        backend,_rot=r.block_backend(root,'252:0')
        self.assertEqual(backend['stack'],'dm-0');self.assertIsNone(backend['name'])
    def test_sysfs_symlink_loop_in_slaves_is_null(self):
        # M4T03CI-100, sysfs_probe case 02: slaves/a -> b -> a. Python 3.12 resolve() raises
        # RuntimeError; the read fails closed to a null backend and this stack's rotational.
        r=self.module();root=self.sysfs()
        dm=self.stack_dev(root,'dm-0',rotational='1',mapper='loop')
        slaves=dm/'slaves';slaves.mkdir();(slaves/'a').symlink_to('b');(slaves/'b').symlink_to('a')
        self.dev(root,'252:0',dm)
        self.assertEqual(r.block_backend(root,'252:0'),(None,'1'))
    def test_sysfs_unreadable_slave_is_null(self):
        # M4T03CI-100, sysfs_probe case 09: the slave directory is mode 000. Python 3.12
        # Path.exists() raises PermissionError while walking that slave.
        r=self.module();root=self.sysfs()
        hidden=self.disk(root,'devices/private/unreadable','disk',vendor='vendor',typ='0')
        dm=self.stack_dev(root,'dm-0',rotational='1',mapper='stack')
        self.slave(dm,'unreadable',hidden);self.dev(root,'252:0',dm)
        self.addCleanup(hidden.chmod,0o755);hidden.chmod(0)
        self.assertEqual(r.block_backend(root,'252:0'),(None,'1'))
    def test_sysfs_unreadable_slaves_directory_is_null(self):
        # M4T03CI-100, sysfs_probe case 14: slaves/ is mode 000, so iterdir() raises
        # PermissionError on 3.12 and 3.14. The top device's rotational is kept.
        r=self.module();root=self.sysfs()
        disk=self.disk(root,'devices/pci/good','disk',vendor='vendor',typ='0')
        dm=self.stack_dev(root,'dm-0',rotational='1',mapper='stack')
        self.slave(dm,'good',disk);slaves=dm/'slaves'
        self.addCleanup(slaves.chmod,0o755);slaves.chmod(0)
        self.dev(root,'252:0',dm)
        self.assertEqual(r.block_backend(root,'252:0'),(None,'1'))
    def test_members_follow_canonical_order_when_enumeration_is_reversed(self):
        # M4T03CI-101: inject slaves/ in the reverse of the canonical member order. Readdir is
        # not the oracle. Removing members.sort(key=_canonical) leaves the injected order.
        from unittest.mock import patch
        r=self.module();root=self.sysfs()
        earlier=self.disk(root,'devices/pci/sda','A-model',vendor='V',typ='0')
        later=self.disk(root,'devices/pci/sdb','B-model',vendor='V',typ='0')
        dm=self.stack_dev(root,'dm-0',rotational='1',mapper='ordered')
        self.slave(dm,'earlier',earlier);self.slave(dm,'later',later);self.dev(root,'252:0',dm)
        member_a=self.plain('A-model','V','0');member_b=self.plain('B-model','V','0')
        self.assertLess(r._canonical(member_a),r._canonical(member_b))
        seen=[]
        original=r.Path.iterdir
        def iterdir(path):
            entries=list(original(path))
            if path.name=='slaves':
                entries.sort(key=lambda entry: 0 if entry.name=='later' else 1)
                seen.extend(entry.name for entry in entries)
            return iter(entries)
        with patch.object(r.Path,'iterdir',iterdir):
            backend,rotational=r.block_backend(root,'252:0')
        self.assertEqual(seen,['later','earlier'])
        self.assertEqual(rotational,'1')
        self.assertEqual(backend,{'stack':'dm-0','name':'ordered','members':[member_a,member_b]})

class GroupTeardown(unittest.TestCase):
    def guardian(self):
        import guardian
        d=tmpdir(self);(d/'state').mkdir();g=guardian.Guardian(d/'state',d/'sock')
        g.hello={'exec_id':'r1','deadlines':{'work_mono':time.monotonic()+10,'cleanup_mono':time.monotonic()+30,
                  'segment_deadline_mono':time.monotonic()+20},'declared_cgroups':[]}
        g.manifest=lifecycle.Manifest({});g.sample_start=time.monotonic()
        self.addCleanup(g.manifest.close)
        return g

    def test_ack_is_once_and_freezes_registration(self):
        g=self.guardian();reply=g.handle({'op':'teardown','group':'release'},[])
        self.assertTrue(reply['ok'],reply)
        self.assertTrue((g.state/'teardown-ack.json').exists())
        ack=json.loads((g.state/'teardown-ack.json').read_text())
        self.assertEqual(ack['guardian']['pid'],os.getpid())
        self.assertEqual(ack['segment_deadline_mono'],g.hello['deadlines']['segment_deadline_mono'])
        self.assertFalse(g.handle({'op':'teardown','group':'release'},[])['ok'])
        self.assertEqual(g.handle({'op':'register','item':{}},[])['error'],'teardown_started')
        self.assertEqual(g.handle({'op':'phase_start','phase':'measure'},[])['error'],'teardown_started')
        g.teardown_thread.join(5)
        self.assertTrue(g.handle({'op':'teardown_status'},[])['proof']['ok'])
        self.assertIsNone(g.trigger)

    def test_late_request_cannot_extend_work_deadline(self):
        g=self.guardian();g.hello['deadlines']['work_mono']=time.monotonic()-1
        reply=g.handle({'op':'teardown','group':'release'},[])
        self.assertEqual(reply.get('error'),'teardown_after_work_deadline')
        self.assertFalse((g.state/'teardown-ack.json').exists())

    def test_facility_cleanup_does_not_invalidate_finished_group_proof(self):
        g=self.guardian();self.assertTrue(g.handle({'op':'teardown','group':'release'},[])['ok'])
        g.teardown_thread.join(5)
        self.assertTrue(g.teardown_proof['ok'])
        g.start_cleanup('normal')
        self.assertTrue(g.teardown_proof['ok'],'post-seal facilities must not invalidate the proven release group')

    def test_final_verdict_freezes_window(self):
        g=self.guardian();reply=g.handle({'op':'teardown','group':'release'},[])
        self.assertTrue(reply['ok'],reply);g.teardown_thread.join(5)
        first=g.handle({'op':'verdict','final':True},[])
        self.assertTrue(first['ok']);self.assertIn('window_end_mono',first)
        g.windows.append({'mono':time.monotonic()+100,'lock_coverage':False,'tasks':[]})
        self.assertEqual(g.handle({'op':'verdict'},[])['verdict'],first['verdict'])

    def test_group_teardown_follows_the_decision_4_order(self):
        # M4T03R1-001: product cancel, then host/client/driver units, then the outer scope through
        # the real manager, then drop-ins/slice/roots. cgroup.kill of the outer scope is a fallback
        # after that stop. The private manager is not signalled before the host unit stops.
        from unittest.mock import patch
        events=[]
        child=subprocess.Popen(['sleep','60']);self.addCleanup(lambda:child.poll() is None and child.kill());self.addCleanup(child.wait)
        fd=os.pidfd_open(child.pid)
        g=self.guardian()
        from fixture import disk as disk_mod
        root=disk_mod.DISK_PARENT/'m4spec-low18-order'
        attempt,outer='/hoh-m4-attempt','/hoh-m4-outer.scope'
        g.manifest.processes.append({'pid':child.pid,'start':locks.start_time(child.pid),'role':'outer-scope-main','fd':fd,'group':'release'})
        g.manifest.cgroups.append({'path':attempt,'dev':1,'ino':1,'role':'attempt','group':'release'})
        # DC-LOW24-CLEANUP-3 E1 (fix 5c): a group unit is registered with its InvocationID and stopped by name only while
        # the manager shows it loaded with that id (ours_to_stop); the order assertions are unchanged.
        g.manifest.units.append({'name':'hoh-m4-host.service','runtime_dir':'/run/user/test','role':'host','group':'release',
                                 'cgroup':'/hoh-m4-host.service','dev':1,'ino':2,'invocation_id':'host-invocation'})
        g.manifest.scopes.append({'name':'hoh-m4-manager-x.scope','cgroup':outer,'dev':1,'ino':3,'role':'outer','group':'release'})
        # The path need not exist: remove_root is mocked. It is an allow-listed name with an identity so the
        # refusal checks still reach the mock (DC-LOW18-ROOTS); the order assertions are unchanged.
        g.manifest.roots.append({'path':str(root),'group':'release','dev':1,'ino':1})
        killed=set()
        def fake_send(pfd,sig):
            events.append(('signal',signal.Signals(sig).name))
            if sig==signal.SIGKILL and child.poll() is None:os.kill(child.pid,signal.SIGKILL)
            return 'signalled'
        def fake_state(path,ident):
            return 'populated' if path==attempt and path not in killed else 'empty'
        def fake_kill(path,ident):
            events.append(('cgroup.kill',path));killed.add(path);return 'killed'
        def fake_csignal(path,ident,sig):
            events.append(('cgroup_signal',path,signal.Signals(sig).name));return {'signalled':0,'ended':0,'skipped':0}
        def fake_systemctl(self,args,runtime_dir):
            events.append(('systemctl',tuple(args)));return {'argv':list(args),'exit':0,'stderr':''}
        def fake_remove(path, identity=None):
            events.append(('remove_root',str(path)));return 'removed'
        def fake_shown(self,name,*args,**kw):
            # Fix 3 fake extension (DC-PK1-LIFE P2, PK1-R-301): a scope's stop is proven only by the answer read after
            # it, so the fake manager answers a unit it was asked to stop as gone.
            if any(e[0]=='systemctl' and e[1][0]=='stop' and e[1][-1]==name for e in events):
                return dict(GroupTeardown.shown,LoadState='not-found',ActiveState='inactive',SubState='dead',InvocationID='')
            return GroupTeardown.shown
        with patch.object(lifecycle,'send',fake_send),patch.object(lifecycle,'cgroup_state',fake_state), \
             patch.object(lifecycle,'cgroup_kill',fake_kill),patch.object(lifecycle,'cgroup_signal',fake_csignal), \
             patch.object(lifecycle.Manifest,'systemctl',fake_systemctl),patch.object(lifecycle,'remove_root',fake_remove), \
             patch.object(lifecycle.Manifest,'scope_state',fake_shown):
            reply=g.handle({'op':'teardown','group':'release'},[])
            self.assertTrue(reply['ok'],reply);g.teardown_thread.join(12)
        self.assertFalse(g.teardown_thread.is_alive(),'group teardown did not finish')
        proof=g.teardown_proof
        self.assertEqual(proof['steps'].get('order'),['product_cancel','stop_units','stop_outer','remove'],events)
        def at(pred):
            return next(i for i,e in enumerate(events) if pred(e))
        host=at(lambda e:e[0]=='systemctl' and 'hoh-m4-host.service' in e[1])
        outer_stop=at(lambda e:e[0]=='systemctl' and 'hoh-m4-manager-x.scope' in e[1])
        self.assertLess(host,outer_stop,events)
        self.assertFalse(any(e[0]=='signal' for e in events[:host]),events)
        self.assertFalse(any(e[0]=='cgroup.kill' and e[1]==outer for e in events[:outer_stop]),events)
        self.assertLess(at(lambda e:e[0]=='cgroup.kill' and e[1]==attempt),host,events)
        self.assertGreater(at(lambda e:e[0]=='remove_root'),outer_stop,events)

    def test_teardown_fails_while_a_phase_scope_is_populated(self):
        # M4T03R1-002: a sealed teardown is not ok while any registered phase scope is still populated.
        unit=f'hoh-m4-r1fix-phase-{os.getpid()}.scope'
        started=subprocess.Popen(['systemd-run','--user','--scope','--quiet','--collect',f'--unit={unit}','--','sleep','30'])
        self.addCleanup(started.wait)
        self.addCleanup(lambda:started.poll() is None and started.kill())
        self.addCleanup(lambda:subprocess.run(['systemctl','--user','stop',unit],capture_output=True,text=True,timeout=20))
        cg=''
        end=time.monotonic()+10
        while not cg and time.monotonic()<end:
            cg=subprocess.run(['systemctl','--user','show',unit,'-p','ControlGroup','--value'],capture_output=True,text=True,timeout=15).stdout.strip()
            time.sleep(0.05)
        ident=lifecycle.cgroup_id(cg)
        self.assertTrue(cg and ident,(cg,ident))
        g=self.guardian()
        g.manifest.scopes.append({'name':unit,'cgroup':cg,'dev':ident[0],'ino':ident[1],'role':'phase','phase':'measure'})
        self.assertTrue(g.handle({'op':'teardown','group':'release'},[])['ok'])
        g.teardown_thread.join(5)
        proof=g.teardown_proof
        self.assertFalse(proof['ok'],proof)
        self.assertEqual(proof.get('reason'),'PHASE_SCOPE_POPULATED',proof)

    # DC-LOW24-CLEANUP-3 E1 (fix 5c): what a group unit's registration records and what its manager shows while that
    # invocation runs; group_teardown and the full cleanup stop it by name only then (ours_to_stop).
    shown={'exit':0,'LoadState':'loaded','ActiveState':'active','SubState':'running','InvocationID':'host-invocation'}
    def _host_unit(self,g):
        g.manifest.units.append({'name':'hoh-m4-host.service','runtime_dir':'/run/user/test','role':'host','group':'release',
                                 'cgroup':'/hoh-m4-host.service','dev':1,'ino':2,'invocation_id':'host-invocation'})
        g.persist()

    def test_failed_group_stop_keeps_the_group_in_the_manifest(self):
        # M4T03R1-003 / M5: forget_group runs only after a proof. A timed-out stop leaves the unit registered.
        from unittest.mock import patch
        g=self.guardian();self._host_unit(g)
        def fake_state(path,ident):
            return 'populated' if path=='/hoh-m4-host.service' else 'empty'
        def fake_systemctl(self,args,runtime_dir):
            return {'argv':list(args),'exit':None,'stderr':'timeout'}
        with patch.object(lifecycle,'cgroup_state',fake_state),patch.object(lifecycle.Manifest,'systemctl',fake_systemctl), \
             patch.object(lifecycle.Manifest,'scope_state',return_value=self.shown):
            self.assertTrue(g.handle({'op':'teardown','group':'release'},[])['ok'])
            g.teardown_thread.join(5)
        proof=g.teardown_proof
        self.assertFalse(proof['ok'],proof)
        self.assertTrue(any(u['name']=='hoh-m4-host.service' for u in g.manifest.units),g.manifest.units)
        disk=json.loads((g.state/'manifest.json').read_text())
        self.assertTrue(any(u['name']=='hoh-m4-host.service' for u in disk['manifest']['units']),disk['manifest']['units'])

    def test_full_cleanup_names_the_trigger_and_does_not_overlap_the_group_stop(self):
        # M4T03R1-003 / M10: the full cleanup joins the running group stop before its own pass, and names the trigger.
        import threading
        from unittest.mock import patch
        g=self.guardian();self._host_unit(g)
        # DC-LOW24-CLEANUP-3 E1: the full cleanup must see the recorded invocation before the second stop.
        g.manifest.units[0]['invocation_id']='host-invocation'
        shown={'exit':0,'LoadState':'loaded','ActiveState':'active','SubState':'running','InvocationID':'host-invocation'}
        entered,release=threading.Event(),threading.Event();spans=[];calls={'n':0}
        def fake_systemctl(self,args,runtime_dir):
            calls['n']+=1;n=calls['n'];spans.append((n,'start',time.monotonic()))
            try:
                if n==1:
                    entered.set();release.wait(8)
                    return {'argv':list(args),'exit':None,'stderr':'timeout'}
                return {'argv':list(args),'exit':0,'stderr':''}
            finally:
                spans.append((n,'end',time.monotonic()))
        def fake_state(path,ident):
            return 'populated' if calls['n']<2 else 'empty'
        th=None
        try:
            with patch.object(lifecycle,'cgroup_state',fake_state),patch.object(lifecycle.Manifest,'systemctl',fake_systemctl), \
                 patch.object(lifecycle.Manifest,'scope_state',return_value=shown):
                self.assertTrue(g.handle({'op':'teardown','group':'release'},[])['ok'])
                self.assertTrue(entered.wait(5),'the group stop did not reach systemctl')
                th=threading.Thread(target=lambda:g.start_cleanup('runner_died'),daemon=True);th.start()
                time.sleep(0.3)
                self.assertEqual([s[0] for s in spans if s[1]=='start'],[1],spans)
                release.set();th.join(12)
            self.assertFalse(th.is_alive(),'the full cleanup did not finish')
            self.assertFalse(g.teardown_proof['ok'],g.teardown_proof)
            self.assertEqual(g.teardown_proof.get('reason'),'runner_died',g.teardown_proof)
            blob=(g.state/'guardian.jsonl').read_text()
            for name in ('cleanup-failed.json','cleanup.json','teardown.json'):
                path=g.state/name
                if path.exists():blob+=path.read_text()
            self.assertNotIn('concurrent cleanup',blob)
            starts=[s for s in spans if s[1]=='start'];ends=[s for s in spans if s[1]=='end']
            self.assertLessEqual(ends[0][2],starts[1][2],spans)
        finally:
            release.set()
            if th is not None:th.join(12)

    def test_failed_group_stop_at_the_segment_deadline_is_cleanup_unproven(self):
        # M4T03R1-003: a group stop that fails as the segment deadline passes is CLEANUP_UNPROVEN, not an unnamed timeout.
        from unittest.mock import patch
        g=self.guardian()
        g.hello['deadlines']['work_mono']=time.monotonic()+30
        g.hello['deadlines']['segment_deadline_mono']=time.monotonic()+0.4
        self._host_unit(g)
        def fake_systemctl(self,args,runtime_dir):
            time.sleep(0.5);return {'argv':list(args),'exit':None,'stderr':'timeout'}
        def fake_state(path,ident):
            return 'populated' if path=='/hoh-m4-host.service' else 'empty'
        with patch.object(lifecycle,'cgroup_state',fake_state),patch.object(lifecycle.Manifest,'systemctl',fake_systemctl), \
             patch.object(lifecycle.Manifest,'scope_state',return_value=self.shown):
            self.assertTrue(g.handle({'op':'teardown','group':'release'},[])['ok'])
            g.teardown_thread.join(5)
        proof=g.teardown_proof
        self.assertFalse(proof['ok'],proof)
        self.assertEqual(proof.get('reason'),'CLEANUP_UNPROVEN',proof)

class R1CollectionIntegrity(unittest.TestCase):
    def test_old_run_and_symlinked_parent_are_rejected(self):
        import collect
        from unittest.mock import patch
        old,new=tmpdir(self),tmpdir(self)
        with patch.dict(os.environ,{'HOH_M4_EXEC_ID':'old'}):
            record=collect.subrecord(old,'noise',{'gate':False,'mode':'component'},[])
        with patch.dict(os.environ,{'HOH_M4_EXEC_ID':'new'}):
            collect.begin(new)
            dest=new/'m4/noise';dest.mkdir(parents=True)
            shutil.copy(record,dest/'record.json')
            with self.assertRaisesRegex(collect.CollectError,'old run'):collect.collect(new)
        outside=tmpdir(self);(outside/'raw').write_text('x')
        (new/'linked').symlink_to(outside,target_is_directory=True)
        with self.assertRaisesRegex(collect.CollectError,'symlink'):collect.relative(new,new/'linked/raw')

    def test_release_sample_sha_mismatch_and_duplicate_records_fail(self):
        import collect
        ev=tmpdir(self);collect.begin(ev);p=ev/'samples/fast.jsonl';p.parent.mkdir();p.write_text('{}\n')
        from proc import sha256_file
        record={'rows':[{'path':'service','subscenario':'sse_fast','samples':{'path':'samples/fast.jsonl','sha256':sha256_file(p)},'facts':{}}]}
        collect.bound_json(ev,ev/'m4/sse/service.json',record)
        p.write_text('changed')
        with self.assertRaisesRegex(collect.CollectError,'sha256'):collect.collect(ev)
        self.assertFalse((ev/'m4-measurements.json').exists())

    def test_wrapper_ack_must_match_guardian_and_exec(self):
        import wrapper
        from unittest.mock import Mock
        from proc import write_json
        d=tmpdir(self)
        r=object.__new__(wrapper.Run);r.state=d;r.guardian={'pid':12,'start':'34'};r.exec_id='current';r.rec={}
        r.deadlines={'work_mono':10,'segment_deadline_mono':20}
        ack={'guardian':r.guardian,'exec_id':'old','teardown_started_mono':9,'segment_deadline_mono':20}
        write_json(d/'teardown-ack.json',ack);self.assertEqual(r.work_deadline(),10)
        ack['exec_id']='current';write_json(d/'teardown-ack.json',ack);self.assertEqual(r.work_deadline(),20)
        ack['teardown_started_mono']=10;write_json(d/'teardown-ack.json',ack);self.assertEqual(r.work_deadline(),10)

    def test_feasibility_is_not_formal_and_missing_fixture_starts_nothing(self):
        d=tmpdir(self);ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        env=d/'environment.json';env.write_text('{}');marker=d/'started'
        common=CLI+['exclusive','--fixture-locks',str(d/'locks'),'--environment',str(env)]
        p=subprocess.run(common+['--out',str(d/'out'),'--feasibility','--','touch',str(marker)],capture_output=True,text=True)
        self.assertEqual(p.returncode,1,p.stderr);self.assertIn('REFERENCE_INCOMPLETE',p.stderr);self.assertFalse(marker.exists())
        p=subprocess.run(common+['--out',str(d/'other'),'--feasibility','--formal','--','true'],capture_output=True,text=True)
        self.assertEqual(p.returncode,2);self.assertTrue(free(ls.slot) and free(ls.measure))

@unittest.skipUnless(os.environ.get('XDG_RUNTIME_DIR') and Path(os.environ.get('XDG_RUNTIME_DIR',''),'systemd/private').exists() or os.environ.get('CI'),
                     'needs a systemd user manager (CI provides one: then this never skips)')
class ScopeWatch(unittest.TestCase):
    """C5F-2: the guardian's watch of the real manager's slices and its one look at a new transient scope."""
    def test_c5f2_a_new_scope_is_listed_once_and_its_look_proves_only_the_real_ancestry(self):
        import scopes, select
        probe=subprocess.run(['systemd-run','--user','--scope','--quiet','--collect','--','cat','/proc/self/cgroup'],
                             capture_output=True,text=True,timeout=30)
        self.assertEqual(probe.returncode,0,probe.stderr)
        root=scopes.manager_root(probe.stdout.split('::',1)[1].strip())
        self.assertIsNotNone(root,probe.stdout)
        w=scopes.Watch(root);self.addCleanup(w.close)
        self.assertEqual(w.mode,'inotify')
        self.assertFalse(w.pending,'a scope that existed when the watch began is never first seen')
        p=subprocess.Popen(['systemd-run','--user','--scope','--quiet','--collect','--','sleep','600'])
        self.addCleanup(lambda:(p.kill(),p.wait()))
        end=time.monotonic()+10;path=None
        while path is None:
            self.assertLess(time.monotonic(),end,'the new scope was not announced')
            select.select([w.fileno()],[],[],0.1);w.drain()
            own=lifecycle.cgroup_of(p.pid)  # the scope systemd-run made for this command, whatever its name
            path=next((c for c,_ in w.pending if transient_scope(own) and c.endswith('/'+own.rsplit('/',1)[-1])),None)
        end=time.monotonic()+5
        while (seen:=scopes.look(path,os.getpid()))['state']!='observed':
            self.assertLess(time.monotonic(),end,seen);time.sleep(0.01)
        self.assertEqual([m['pid'] for m in seen['members']],[p.pid])
        self.assertEqual(seen['members'][0]['chain'][0],[os.getpid(),proc.start_time(os.getpid())])
        self.assertEqual((seen['dev'],seen['ino']),lifecycle.cgroup_id(path))
        unit=lifecycle.Manifest(dict(os.environ)).scope_state(path.rsplit('/',1)[1])
        seen.update(cgroup=path,registered=True,unit={k:unit.get(k) for k in ('LoadState','ActiveState','ControlGroup','Transient')})
        me={'pid':os.getpid(),'start':proc.start_time(os.getpid())}
        self.assertEqual(admission.scope_proof(seen,me),{'proven':True,'why':None})
        other=subprocess.Popen(['sleep','600']);self.addCleanup(lambda:(other.kill(),other.wait()))
        self.assertFalse(admission.scope_proof(seen,{'pid':other.pid,'start':proc.start_time(other.pid)})['proven'])
        self.assertIn('reused',admission.scope_proof(seen,dict(me,start='1'))['why'])
        w.rescan();self.assertEqual([k for k in w.pending if k[0]==path],[(path,lifecycle.cgroup_id(path))],
                                    'a rescan never lists a scope twice')
        p.kill();p.wait()
        wait_for(lambda:scopes.look(path,os.getpid())['state']=='gone',10,'the scope went with its process')

class C5Fix1(unittest.TestCase):
    """C5-FIX fix round 1 (C5FIX-100..104, 200..206): one complete look, one snapshot, identities by inode, the
    registration durable before anything else, the final verdict with every sight, one temporary name per writer."""
    def fake_root(self):
        from unittest.mock import patch
        root=tmpdir(self)/'cg';root.mkdir()
        p=patch.object(lifecycle,'CGROUP_ROOT',root);p.start();self.addCleanup(p.stop)
        return root
    def sleeper(self):
        p=subprocess.Popen(['sleep','600']);self.addCleanup(lambda:(p.kill(),p.wait()))
        return p.pid
    def scope_dir(self,root,rel,pids=()):
        d=root/rel.lstrip('/');d.mkdir(parents=True)
        (d/'cgroup.procs').write_text(''.join(f'{x}\n' for x in pids))
        return d
    def test_c5fix_100_a_member_list_that_cannot_be_read_makes_the_look_incomplete(self):
        # C5FIX-100: an unreadable cgroup.procs, or a child cgroup the walk cannot enter, hides processes: the look is
        # incomplete (never observed), so scope_proof cannot prove the scope from the processes it happened to read.
        import scopes
        root=self.fake_root();pid=self.sleeper()
        d=self.scope_dir(root,'/u.slice/a.scope',[pid])
        self.assertEqual(scopes.look('/u.slice/a.scope',os.getpid())['state'],'observed')
        sub=self.scope_dir(root,'/u.slice/a.scope/sub',[pid]);sub.chmod(0);self.addCleanup(sub.chmod,0o755)
        self.assertEqual(scopes.look('/u.slice/a.scope',os.getpid())['state'],'incomplete','an unwalkable child cgroup')
        sub.chmod(0o755);(d/'cgroup.procs').chmod(0);self.addCleanup((d/'cgroup.procs').chmod,0o644)
        self.assertEqual(scopes.look('/u.slice/a.scope',os.getpid())['state'],'incomplete','an unreadable cgroup.procs')
    def test_c5fix_101_a_member_that_moved_during_its_look_makes_it_incomplete(self):
        # C5FIX-101: the member's cgroup is read again after the two ancestry passes; a process that left the scope
        # between those reads is not in one snapshot with its chain, so the look is incomplete.
        import scopes
        from unittest.mock import patch
        root=self.fake_root();pid=self.sleeper();self.scope_dir(root,'/u.slice/b.scope',[pid])
        def moved_after_both_passes():
            # C5FIX-304: the process leaves the scope only once both ancestry passes ran, so the test holds only if the
            # second cgroup read comes after them (one moved before the passes would still read the scope).
            passes,real=[0],scopes.lineage
            def lineage(p,runner):
                passes[0]+=1;return real(p,runner)
            return {'lineage':lineage,'cgroup_of':lambda p:'/u.slice/park' if passes[0]>=2 else '/u.slice/b.scope'}
        for look in (lambda:scopes.member(pid,os.getpid()),lambda:scopes.look('/u.slice/b.scope',os.getpid())['state']):
            fakes=moved_after_both_passes()
            with patch.object(scopes,'lineage',side_effect=fakes['lineage']),patch.object(scopes,'cgroup_of',side_effect=fakes['cgroup_of']):
                self.assertIn(look(),(None,'incomplete'))
    def test_c5fix_102_a_new_inode_at_an_adopted_path_is_not_the_measurements(self):
        # C5FIX-102/200: a first sight decides for its (path, dev, ino); a task is adopted only when its own sample read
        # that inode at the path, so another cgroup made at the path later is never the tree's.
        cg='/user.slice/m/app.slice/run-p40-i1.scope';runner={'pid':30,'start':'3'};tree=dict(TREE,runner=runner)
        host={'pid':40,'tid':41,'start':'9','comm':'tokio-rt-worker','cgroup':cg+'/attempt-x','kthread':False,'runner_descendant':False}
        unit={'LoadState':'loaded','ActiveState':'active','ControlGroup':cg,'Transient':'yes'}
        def seen(ino,chain=([39,'8'],[30,'3'])):
            return {'cgroup':cg,'mono':0.9,'state':'observed','dev':50,'ino':ino,'registered':True,'unit':unit,
                    'members':[{'pid':40,'start':'9','cgroup':cg,'chain':list(chain)}]}
        def w(mono,ino,sights=()):
            x=window(mono,[dict(host,idents={cg:[50,ino]} if ino else {})]);x['scopes']=list(sights);return x
        self.assertEqual(admission.evaluate([w(1.0,7,[seen(7)]),w(2.0,7)],0.5,2.5,tree)['status'],'OK')
        v=admission.evaluate([w(1.0,7,[seen(7)]),w(2.0,8)],0.5,2.5,tree)
        self.assertEqual((v['status'],v['counts']['unregistered_workload']),('NOISE',1),v)
        self.assertEqual(admission.evaluate([w(1.0,None,[seen(7)]),w(2.0,7)],0.5,2.5,tree)['status'],'NOISE',
                         'a task without its own reading of the identity is adopted by nothing')
        # Each inode at the path has its own first sight: an unproven one does not decide for a later proven one.
        stranger=seen(7,chain=([39,'8'],[1,'1']))
        self.assertEqual(admission.evaluate([w(1.0,7,[stranger]),w(2.0,8,[seen(8)]),w(2.4,8)],0.5,2.5,tree)['status'],'NOISE')
        early=window(1.0);early['scopes']=[stranger]
        self.assertEqual(admission.evaluate([early,w(2.0,8,[seen(8)]),w(2.4,8)],0.5,2.5,tree)['status'],'OK')
        v=admission.evaluate([w(1.0,7,[stranger]),w(2.0,8,[seen(8)])],0.5,2.5,tree)
        self.assertEqual((v['scopes']['adopted'],v['scopes']['unproven']),(1,1),v)
    def test_c5fix_200_the_watch_lists_a_new_inode_at_a_known_path_again(self):
        # C5FIX-200: Watch keys what it listed by (path, dev, ino): a scope made at the path of one it listed before (the
        # old cgroup gone or moved away) is a new candidate.
        import scopes
        root=self.fake_root();(root/'user@1.service/app.slice').mkdir(parents=True)
        w=scopes.Watch('/user@1.service');self.addCleanup(w.close)
        path='/user@1.service/app.slice/s.scope';d=root/path.lstrip('/')
        listed=lambda:[k[0] if isinstance(k,tuple) else k for k in w.pending]  # noqa: E731
        d.mkdir();first=lifecycle.cgroup_id(path);w.drain();w.rescan()
        self.assertEqual(listed(),[path])
        w.pending.clear()
        d.rename(root/'user@1.service/app.slice/old');d.mkdir();second=lifecycle.cgroup_id(path)
        self.assertNotEqual(first,second);w.drain();w.rescan()
        self.assertEqual(listed(),[path],'a new inode at a known path is a new candidate')
        self.assertEqual(list(w.pending),[(path,second)])
        w.rescan();self.assertEqual(len(w.pending),1,'listed once')
    def guardian_with_scope(self,root,path,pid,chain):
        import guardian,scopes
        g=guardian.Guardian(tmpdir(self),tmpdir(self)/'sock')
        g.hello={'declared_cgroups':[],'runner':{'pid':30,'start':'3'},'exec_id':'x1','cpus':[0]}
        g.manifest=lifecycle.Manifest({});g.sample_start=time.monotonic()
        (root/'user@1.service/app.slice').mkdir(parents=True,exist_ok=True)
        g.watch=scopes.Watch('/user@1.service');self.addCleanup(g.watch.close)
        self.scope_dir(root,path,[pid]);g.watch.drain();g.watch.rescan()
        ident=lifecycle.cgroup_id(path)
        sight={'state':'observed','dev':ident[0],'ino':ident[1],
               'members':[{'pid':pid,'start':'9','cgroup':path,'chain':chain}]}
        return g,sight
    def test_c5fix_201_a_first_sight_registration_is_durable_before_its_log(self):
        # C5FIX-201: the registration is persisted right after register, before the log and the other sights: a
        # guardian that dies there (here its log raises, as on ENOSPC) leaves a manifest the wrapper's cleanup reads.
        import scopes
        from unittest.mock import patch
        root=self.fake_root();path='/user@1.service/app.slice/run-p40-i1.scope'
        g,sight=self.guardian_with_scope(root,path,self.sleeper(),[[39,'8'],[30,'3']])
        unit={'exit':0,'LoadState':'loaded','ActiveState':'active','ControlGroup':path,'Transient':'yes'}
        at_log=[]
        def log(event,**_):  # what is on disk when the sight is logged; then the log fails, as on ENOSPC
            if event=='scope_first_sight':
                man=g.state/'manifest.json'
                at_log.append(json.loads(man.read_text())['manifest']['scopes'] if man.exists() else None)
                raise OSError(28,'No space left on device')
        with patch.object(scopes,'look',return_value=dict(sight)),patch.object(g.manifest,'scope_states',return_value={'run-p40-i1.scope':unit}),\
                patch.object(g,'log',side_effect=log):
            g.first_sights()  # C5FIX-357: a record that cannot be written never ends the guardian
        self.assertEqual(len(at_log),1,at_log)
        self.assertIsNotNone(at_log[0],'the registration was not persisted before the log')
        self.assertEqual([(s['name'],s['role'],s['ino']) for s in at_log[0]],[('run-p40-i1.scope','descendant',sight['ino'])])
    def test_c5fix_203_the_manager_is_asked_only_about_scopes_whose_processes_all_descend(self):
        # C5FIX-203: a scope whose look already fails the ancestry costs no systemctl call in the serve loop.
        import scopes
        from unittest.mock import patch
        root=self.fake_root();path='/user@1.service/app.slice/run-p41-i1.scope'
        g,sight=self.guardian_with_scope(root,path,self.sleeper(),[[39,'8'],[1,'1']])
        with patch.object(scopes,'look',return_value=dict(sight)),patch.object(g.manifest,'scope_states',return_value={}) as ask:
            g.first_sights()
        ask.assert_not_called()
        rows=[json.loads(x) for x in g.events.read_text().splitlines()]
        sight_row=next(r for r in rows if r['event']=='scope_first_sight')
        self.assertEqual(sight_row['proof'],{'proven':False,'why':f'process {sight["members"][0]["pid"]} is not a descendant of the runner'})
    def test_c5fix_202_scopes_still_pending_at_the_cleanup_trigger_are_recorded(self):
        # C5FIX-202: a scope still young (empty) when the cleanup starts leaves a record, never silence.
        root=self.fake_root();path='/user@1.service/app.slice/run-p42-i1.scope'
        g,_=self.guardian_with_scope(root,path,self.sleeper(),[])
        (root/path.lstrip('/')/'cgroup.procs').write_text('')
        g.hello['deadlines']={'cleanup_mono':time.monotonic()+60,'proof_s':5}
        g.start_cleanup('requested')
        rows=[json.loads(x) for x in g.events.read_text().splitlines()]
        unseen=[r for r in rows if r['event']=='scope_unseen_at_cleanup']
        self.assertEqual([r['cgroup'] for r in unseen],[path],rows)
        self.assertTrue(g.proof['ok'],g.proof)
    def test_c5fix_205_the_final_verdict_takes_the_sights_no_window_carried_yet(self):
        # C5FIX-205: a first sight made after the last noise window still decides in the final verdict.
        import guardian
        cg='/user.slice/m/app.slice/run-p40-i1.scope'
        g=guardian.Guardian(tmpdir(self),tmpdir(self)/'sock');g.hello={'declared_cgroups':[],'runner':{'pid':30,'start':'3'}}
        g.manifest=lifecycle.Manifest({});g.sample_start=0.5
        host={'pid':40,'tid':41,'start':'9','comm':'w','cgroup':cg,'idents':{cg:[50,7]},'kthread':False,'runner_descendant':False}
        g.windows=[window(1.0,[host]),window(2.0)]
        g.sights=[{'cgroup':cg,'state':'observed','dev':50,'ino':7,'registered':True,
                   'unit':{'LoadState':'loaded','ActiveState':'active','ControlGroup':cg,'Transient':'yes'},
                   'members':[{'pid':40,'start':'9','cgroup':cg,'chain':[[30,'3']]}]}]
        self.assertEqual(g.verdict(2.5)['status'],'OK')
    def test_c5fix_206_each_writer_thread_has_its_own_temporary_file(self):
        # C5FIX-206: the serve loop and the teardown worker may persist at once; one temporary name each.
        from unittest.mock import patch
        d=tmpdir(self);parts=[];real=os.replace
        def spy(src,dst):parts.append(str(src));real(src,dst)
        with patch.object(proc.os,'replace',side_effect=spy):
            proc.write_json(d/'m.json',{'a':1})
            t=threading.Thread(target=proc.write_json,args=(d/'m.json',{'a':2}));t.start();t.join()
        self.assertEqual(len(set(parts)),2,parts)
    def test_c5fix_103_a_cgroup_path_is_compared_in_its_normal_form(self):
        # C5FIX-103: `..` in a recorded cgroup never places a process inside a scope it is not in.
        cg='/user.slice/m/app.slice/run-p40-i1.scope'
        self.assertFalse(admission.within(cg+'/../../../system.slice/x.service',[cg]))
        self.assertTrue(admission.within(cg+'/./attempt',[cg+'/']))
        seen={'cgroup':cg,'state':'observed','dev':50,'ino':7,'registered':True,
              'unit':{'LoadState':'loaded','ActiveState':'active','ControlGroup':cg,'Transient':'yes'},
              'members':[{'pid':40,'start':'9','cgroup':cg+'/../../../system.slice/x.service','chain':[[30,'3']]}]}
        self.assertFalse(admission.scope_proof(seen,{'pid':30,'start':'3'})['proven'])
    def test_c5fix_104_the_verdict_counts_unregistered_load_by_cgroup_in_full(self):
        # C5FIX-104: the evidence list is cut at 20; the per-cgroup count is complete, so no assertion reads a cut list.
        tasks=[dict(STRANGER,pid=100+i,tid=100+i,cgroup=f'/user.slice/s{i}.scope') for i in range(25)]
        v=admission.evaluate([window(1.0,tasks),window(2.0)],0.5,2.5,TREE)
        self.assertEqual(len(v['evidence']['unregistered_workload']),20)
        self.assertEqual(v['unregistered_by_cgroup'],{f'/user.slice/s{i}.scope':1 for i in range(25)})

class C5Fix2(unittest.TestCase):
    """C5-FIX2: (a) a transient service proven by the measurement's mark in its unit environment, read through the
    manager; (c) a task's identity held across the reads that attribute it. (b), the CPU isolation, left m4measure
    (DC-C5-ISO): tests/bundle/test_measure_isolation.py and C5FixRound2."""
    fake_root=C5Fix1.fake_root
    scope_dir=C5Fix1.scope_dir
    sleeper=C5Fix1.sleeper
    def service_sight(self,**over):
        cg='/user.slice/m/app.slice/hoh-test-1-2.service'
        return {'cgroup':cg,'kind':'service','state':'observed','dev':50,'ino':9,'registered':True,
                'unit':{'LoadState':'loaded','ActiveState':'active','ControlGroup':cg,'Transient':'yes','marked':True},
                'members':[{'pid':70,'start':'4','cgroup':cg,'chain':[[1,'1']]}],**over}
    def test_c5fix2_a_a_service_is_proven_by_the_mark_alone(self):
        runner={'pid':30,'start':'3'};seen=self.service_sight();cg=seen['cgroup']
        self.assertEqual(admission.scope_proof(seen,runner),{'proven':True,'why':None})
        for name,bad in {'unmarked':dict(seen['unit'],marked=False),'not_transient':dict(seen['unit'],Transient='no'),
                         'another_cgroup':dict(seen['unit'],ControlGroup=cg+'x'),'not_loaded':dict(seen['unit'],LoadState='not-found')}.items():
            with self.subTest(case=name):
                self.assertFalse(admission.scope_proof(self.service_sight(unit=bad),runner)['proven'])
        self.assertIn('mark',admission.scope_proof(self.service_sight(unit=dict(seen['unit'],marked=False)),runner)['why'])
        self.assertFalse(admission.scope_proof(self.service_sight(registered=False),runner)['proven'])
        self.assertFalse(admission.scope_proof(self.service_sight(state='incomplete'),runner)['proven'])
        self.assertFalse(admission.scope_proof(self.service_sight(ino=None),runner)['proven'])
        # A scope is never proven by a mark: its processes' ancestry is its only proof.
        scope=self.service_sight(kind='scope',cgroup=cg[:-8]+'.scope',unit=dict(seen['unit'],ControlGroup=cg[:-8]+'.scope'),
                                 members=[{'pid':70,'start':'4','cgroup':cg[:-8]+'.scope','chain':[[1,'1']]}])
        self.assertFalse(admission.scope_proof(scope,runner)['proven'])
        host={'pid':70,'tid':70,'start':'4','comm':'hoh-db-writer','cgroup':cg+'/x','idents':{cg:[50,9]},'kthread':False,'runner_descendant':False}
        w=window(1.0,[host]);w['scopes']=[seen]
        self.assertEqual(admission.evaluate([w,window(2.0)],0.5,2.5,dict(TREE,runner=runner))['status'],'OK')
    def test_c5fix2_a_the_guardian_reads_the_mark_through_the_manager_and_records_no_environment(self):
        import guardian
        from unittest.mock import patch
        root=self.fake_root();(root/'user@1.service/app.slice').mkdir(parents=True)
        g=guardian.Guardian(tmpdir(self),tmpdir(self)/'sock')
        g.hello={'declared_cgroups':[],'runner':{'pid':30,'start':'3'},'exec_id':'x1','cpus':[0]}
        g.manifest=lifecycle.Manifest({});g.sample_start=time.monotonic()
        import scopes
        g.watch=scopes.Watch('/user@1.service');self.addCleanup(g.watch.close)
        pid=self.sleeper();base='/user@1.service/app.slice/'
        for name in ('hoh-test-1-1.service','hoh-test-1-2.service','other.service'):
            self.scope_dir(root,base+name,[pid])
        g.watch.drain();g.watch.rescan()
        self.assertEqual(sorted(k[0] for k in g.watch.pending),[base+n for n in ('hoh-test-1-1.service','hoh-test-1-2.service','other.service')])
        def unit(name,env):
            return {'exit':0,'LoadState':'loaded','ActiveState':'active','ControlGroup':base+name,'Transient':'yes','Environment':env}
        answer={'hoh-test-1-1.service':unit('hoh-test-1-1.service','A=1 HOH_M4_ORIGIN=outer\\ x1'),
                'hoh-test-1-2.service':unit('hoh-test-1-2.service','HOH_M4_ORIGIN=x10 SECRET=s3cr3t'),
                'other.service':unit('other.service','SECRET=s3cr3t')}
        answer['hoh-test-1-1.service']['Environment']='A=1 "HOH_M4_ORIGIN=outer x1"'
        with patch.object(g.manifest,'scope_states',side_effect=lambda names,**_:{n:answer[n] for n in names}):
            g.first_sights()
        rows=[json.loads(x) for x in g.events.read_text().splitlines()]
        sights={r['scope']:r for r in rows if r['event']=='scope_first_sight'}
        self.assertTrue(sights['hoh-test-1-1.service']['proof']['proven'],sights)
        self.assertFalse(sights['hoh-test-1-2.service']['proof']['proven'],'a token that only starts with the exec id')
        self.assertFalse(sights['other.service']['proof']['proven'])
        self.assertNotIn('s3cr3t',g.events.read_text());self.assertNotIn('Environment',g.events.read_text())
        self.assertEqual([(s['name'],s['role']) for s in g.manifest.scopes],[('hoh-test-1-1.service','descendant')])
    def busy(self):
        p=subprocess.Popen([sys.executable,'-c','while True: pass']);self.addCleanup(lambda:(p.kill(),p.wait()))
        return p.pid
    def sampled(self,pid,patches,tries=50,anchors=None):
        from unittest.mock import patch
        cpus=set(range(os.cpu_count() or 1));anchors={} if anchors is None else anchors
        for _ in range(tries):
            seen=[]
            real=admission.stat_at
            def spy(d,t=None):
                f=real(d,t)
                if anchors.get(d)==pid and f[0]=='R':seen.append(t)
                return f
            import contextlib
            with contextlib.ExitStack() as stack:
                anchoring(stack,anchors)
                stack.enter_context(patch.object(admission,'stat_at',side_effect=spy))
                for k,v in patches.items():stack.enter_context(patch.object(admission,k,side_effect=v))
                w=admission.sample(cpus,(os.getpid(),proc.start_time(os.getpid())),True)
            if seen:return w
            time.sleep(0.02)
        self.fail(f'{pid} was never runnable in {tries} samples')
    def test_c5fix2_c_a_task_whose_identity_changed_between_the_reads_is_unregistered(self):
        pid=self.busy();real=proc.start_at;calls={'n':0};anchors={}
        def changed(d):
            if anchors.get(d)==pid:
                calls['n']+=1;return str(calls['n'])
            return real(d)
        w=self.sampled(pid,{'start_at':changed},anchors=anchors)
        t=next(t for t in w['tasks'] if t['pid']==pid)
        self.assertEqual(t['identity'],'lost',t)
        tree=dict(TREE,tree_cgroups=[t['cgroup']])
        self.assertEqual(admission.classify(t,tree),'unregistered','a task whose identity was not held is never the tree\'s')
        self.assertEqual(admission.classify(dict(t,identity='held'),tree),'measurement')
    def test_c5fix2_c_a_task_read_with_its_identity_held_keeps_its_cgroup(self):
        pid=self.busy();w=self.sampled(pid,{})
        t=next(t for t in w['tasks'] if t['pid']==pid)
        self.assertEqual((t['identity'],t['cgroup'],t['runner_child']),('held',proc.cgroup_of(pid),True),t)

class C5FixRound2(unittest.TestCase):
    """C5-FIX fix round 2 (lead's DC-C5-ISO; C5FIX-355, 356, 357, 360, 304): the sampler fails closed, a registered
    service is stopped through its manager, a first-sight persist failure keeps the guardian serving, units listed after
    the cleanup trigger are recorded, and m4measure only observes the CPU isolation an operator applied."""
    fake_root=C5Fix1.fake_root
    scope_dir=C5Fix1.scope_dir
    sleeper=C5Fix1.sleeper
    busy=C5Fix2.busy
    def race(self,pid,after,anchors):
        """A /proc race of `pid` (C5FIX-355): its process reads normally until one of its tasks has been read runnable,
        then `after` holds: 'gone' (every later read of the process fails, as for one that ended: ESRCH through its
        directory, whose descriptors `anchors` maps to their pids) or 'sleeping' (its tasks read S). Returns the patches
        for admission and the read log of `pid`."""
        import errno
        state={'R':False};log=[]
        real_stat,real_start,real_cg,real_up,real_idents=(admission.stat_at,admission.start_at,admission.cgroup_at,
                                                         admission.lineage_at,admission.idents)
        def ended():return ProcessLookupError(errno.ESRCH,'No such process')
        def stat(d,t=None):
            p=anchors.get(d)
            if p==pid and state['R'] and after=='gone':raise ended()
            f=real_stat(d,t)
            if p==pid:
                log.append('state')
                if state['R'] and after=='sleeping':return ['S']+f[1:]
                if f[0]=='R':state['R']=True
            return f
        def start(d):
            if anchors.get(d)==pid:
                log.append('start')
                if state['R'] and after=='gone':raise ended()
            return real_start(d)
        def cgroup(d):
            if anchors.get(d)==pid:
                log.append('cgroup')
                if state['R'] and after=='gone':raise ended()
            return real_cg(d)
        def up(d,s):
            if anchors.get(d)==pid and state['R'] and after=='gone':return None  # its stat unreadable: no ancestry
            return real_up(d,s)
        def idents(cg):
            if cg==proc.cgroup_of(pid):log.append('idents')
            return real_idents(cg)
        return {'stat_at':stat,'start_at':start,'cgroup_at':cgroup,'lineage_at':up,'idents':idents},log,state
    def sample_race(self,pid,after,tries=50):
        from unittest.mock import patch
        import contextlib
        cpus=set(range(os.cpu_count() or 1))
        for _ in range(tries):
            anchors={};fakes,log,state=self.race(pid,after,anchors)
            with contextlib.ExitStack() as stack:
                anchoring(stack,anchors)
                for k,v in fakes.items():stack.enter_context(patch.object(admission,k,side_effect=v))
                w=admission.sample(cpus,(os.getpid(),proc.start_time(os.getpid())),True)
            if state['R']:return w,log
            time.sleep(0.02)
        self.fail(f'{pid} was never runnable in {tries} samples')
    def test_c5fix_355_a_task_seen_runnable_whose_process_ended_right_after_is_unregistered_load(self):
        # C5FIX-355 (fail closed, as the baseline counted a task whose cgroup it could no longer read): a task seen R on
        # a measured CPU is one observation; its process gone before the reads that close its identity bracket makes it
        # unregistered load with that reason, never a silent drop.
        pid=self.busy();w,_=self.sample_race(pid,'gone')
        mine=[t for t in w['tasks'] if t['pid']==pid]
        self.assertTrue(mine,f'the runnable task of {pid} was dropped: {w}')
        self.assertEqual({(t['identity'],t['lost']) for t in mine},{('lost','gone')},mine)
        tree=dict(TREE,tree_cgroups=[proc.cgroup_of(pid)],runner_cgroup=proc.cgroup_of(pid))
        v=admission.evaluate([w,window(w['mono']+1)],w['mono']-0.5,w['mono']+1.5,tree)
        rows=[r for r in v['evidence'].get('unregistered_workload',[]) if r['pid']==pid]
        self.assertEqual((v['status'],[r['lost'] for r in rows][:1]),('NOISE',['gone']),v)
    def test_c5fix_355_a_task_seen_runnable_is_never_dropped_by_a_second_state_read(self):
        # C5FIX-355: one state read per task decides; a task that sleeps right after it was read runnable stays in the
        # window (the two-pass sampler dropped it when a re-read was not R).
        pid=self.busy();w,_=self.sample_race(pid,'sleeping')
        mine=[t for t in w['tasks'] if t['pid']==pid]
        self.assertTrue(mine,f'the runnable task of {pid} was dropped: {w}')
        self.assertEqual({t['identity'] for t in mine},{'held'},mine)
    def test_c5fix_355_the_identity_bracket_is_read_around_the_state_read(self):
        # C5FIX-355: start time, cgroup and unit identities before the state read, and again after it; a process whose
        # first reads fail had no state read at all (it was never seen runnable). C5-FIX3, NOISE-GONE-01: right after
        # the first start time read a pidfd is opened and the start time is read once more, binding the pidfd whose exit
        # record may close the bracket, before any state is read.
        pid=self.busy();_,log=self.sample_race(pid,'sleeping')
        first,last=log.index('state'),len(log)-1-log[::-1].index('state')
        own=[x for x in log if x!='idents']  # the unit identities are read per cgroup: possibly first for another pid
        self.assertEqual(own,['start','start','cgroup']+['state']*own.count('state')+['cgroup','start'],log)
        self.assertIn('idents',log[:first],'the unit identities are read before the state')
        self.assertIn('idents',log[last+1:],'and again after it')
        from unittest.mock import patch
        import contextlib, errno
        real,states,anchors=proc.start_at,[],{}
        def gone(d):
            if anchors.get(d)==pid:raise ProcessLookupError(errno.ESRCH,'No such process')
            return real(d)
        def stat(d,t=None):
            if anchors.get(d)==pid:states.append(t)
            return proc.stat_at(d,t)
        with contextlib.ExitStack() as stack:
            anchoring(stack,anchors)
            stack.enter_context(patch.object(admission,'start_at',side_effect=gone))
            stack.enter_context(patch.object(admission,'stat_at',side_effect=stat))
            w=admission.sample(set(range(os.cpu_count() or 1)),None,True)
        self.assertEqual(states,[],'a state was read for a process whose identity could not be read first')
        self.assertNotIn(pid,[t['pid'] for t in w['tasks']])
    def service_manifest(self,root,invocation='inv-a'):
        path='/user@1.service/app.slice/hoh-test-1-1.service';d=root/path.lstrip('/')
        if not d.exists():self.scope_dir(root,path)
        (d/'cgroup.events').write_text('populated 0\nfrozen 0\n')
        m=lifecycle.Manifest({'XDG_RUNTIME_DIR':'/run/user/x'});self.addCleanup(m.close)
        m.register({'kind':'scope','name':'hoh-test-1-1.service','cgroup':path,'role':'descendant',
                    'expect':list(lifecycle.cgroup_id(path)),'invocation_id':invocation,'mark':'x1'})
        return m
    def run_service_cleanup(self,m,answers):
        """Manifest.cleanup with the manager answering `answers` in turn (the last one repeats) and every systemctl
        call recorded."""
        from unittest.mock import patch
        calls,asked=[],[]
        def show(name,runtime_dir=None,props=lifecycle.PROPS,bound_s=None):
            asked.append((name,props));a=answers[min(len(asked)-1,len(answers)-1)]
            return {'exit':0,**a}
        def systemctl(args,rt):
            calls.append(list(args));return {'argv':args,'exit':0,'stderr':''}
        with patch.object(m,'scope_state',side_effect=show),patch.object(m,'systemctl',side_effect=systemctl):
            proof=m.cleanup(time.monotonic()+5)
        return proof,calls,asked
    # FLAKE-48/54 (AC-064-01 cleanup component). A collected transient service has no main process or control group.
    # Drafted by the previous session (Codex attempt 3d0b32f3) and reviewed here. The retry case and the readback
    # case are kept. The no-proof case no longer expects a new proof failure: a not-loaded unit that is not proven
    # gone stays stopped False / not_loaded, which is the fault the row carries today, while an emptied cgroup and a
    # not-found readback still let the pass prove (the flake fails the caller's stopped check with cleanup ok).
    collected={'LoadState':'not-found','ActiveState':'inactive','SubState':'dead','InvocationID':'',
               'ControlGroup':'','MainPID':'0'}
    def test_flake48_a_retry_after_the_manager_collected_the_stopped_service(self):
        root=self.fake_root();m=self.service_manifest(root);s=m.scopes[0]
        running={'LoadState':'loaded','ActiveState':'active','SubState':'running','InvocationID':'inv-a'}
        # The stop succeeded, but a readback fault costs the first pass its proof. Retry the very same manifest.
        first,calls,_=self.run_service_cleanup(m,[running,{'exit':None,'error':'timeout'},self.collected])
        self.assertEqual(calls,[['stop','--no-block',s['name']]])
        self.assertEqual(first['steps']['scopes'][0]['manager']['result'],'stop_queued')
        self.assertFalse(first['ok']);self.assertTrue(any('unit show' in p for p in first['problems']))
        directory=lifecycle.cgroup_dir(s['cgroup'])
        for state in ('empty','removed'):
            with self.subTest(cgroup=state):
                if state=='removed':directory.rename(directory.with_name('retired'))
                proof,calls,asked=self.run_service_cleanup(m,[self.collected])
                self.assertEqual(calls,[]);self.assertTrue(proof['ok'],proof['problems'])
                row=proof['steps']['scopes'][0];manager=row['manager']
                self.assertEqual(row['result'],state);self.assertEqual(manager['readback_result'],'stopped')
                self.assertEqual((manager['stopped'],manager['result']),(True,'gone_before_stop'))
                self.assertNotIn('stop',manager)
                self.assertTrue({'ControlGroup','MainPID'}<=set(asked[0][1].split(',')))
    def test_flake48_not_found_without_process_proof_is_not_stopped(self):
        from unittest.mock import patch
        root=self.fake_root();m=self.service_manifest(root)
        events=lifecycle.cgroup_dir(m.scopes[0]['cgroup'])/'cgroup.events'
        def drain(*args):
            # Even a later successful drain cannot prove the instance was gone before the signal.
            events.chmod(0o600);events.write_text('populated 0\n')
            return {'signalled':0,'ended':0,'skipped':0}
        for case,answer in [('populated',self.collected),('unreadable',self.collected),
                            ('main pid',dict(self.collected,MainPID='42')),
                            ('unknown pid',{k:v for k,v in self.collected.items() if k!='MainPID'}),
                            ('control group',dict(self.collected,ControlGroup='/still-there')),
                            ('invocation',dict(self.collected,InvocationID='inv-a'))]:
            with self.subTest(case=case),patch.object(lifecycle,'cgroup_signal',side_effect=drain):
                if case=='populated':events.write_text('populated 1\n')
                if case=='unreadable':events.chmod(0)
                proof,calls,_=self.run_service_cleanup(m,[answer,self.collected])
                row=proof['steps']['scopes'][0];manager=row['manager']
                self.assertEqual(calls,[]);self.assertEqual(row['result'],'empty')
                self.assertFalse(manager['stopped']);self.assertEqual(manager['result'],'not_loaded')
                self.assertNotIn('stop',manager)
                if case=='unreadable':
                    # FL48-R-101, DC-LOW24-CLEANUP-2 D1. This cell used to require a silent pass (proof ok, no stop
                    # problem). That pinned dropping the cgroup read's error because the later drain reads the cgroup
                    # again. D1 forbids that drop: the error is this object's stop fault and the proof is not ok.
                    self.assertFalse(proof['ok'])
                    self.assertTrue(any(' stop:' in p and 'EACCES' in p for p in proof['problems']),proof['problems'])
                else:
                    self.assertTrue(proof['ok'],proof['problems'])
                    self.assertFalse(any(' stop:' in p for p in proof['problems']),proof['problems'])
    def test_flake48_collected_service_still_needs_a_readback_without_restart(self):
        from unittest.mock import patch
        m=self.service_manifest(self.fake_root())
        restarting={'LoadState':'loaded','ActiveState':'activating','SubState':'auto-restart','InvocationID':'inv-a'}
        with patch.object(lifecycle,'SCOPE_STOP_S',0.05):
            proof,calls,_=self.run_service_cleanup(m,[self.collected,restarting])
        self.assertEqual(calls,[]);self.assertFalse(proof['ok'])
        self.assertEqual(proof['steps']['scopes'][0]['manager']['readback_result'],'unconfirmed')
        self.assertTrue(any('restart' in p for p in proof['problems']))
    def test_flake48_r100_a_unit_collected_between_show_and_stop(self):
        # FL48-R-100, the review's PROBE a. The show answered loaded. The unit was collected before `systemctl stop`,
        # which exits 5 ("Unit ... not loaded"). A gone instance is stopped (`gone_before_stop`). A live instance
        # stays a stop failure: it is never marked stopped.
        from unittest.mock import patch
        name='hoh-test-1-1.service'
        loaded={'LoadState':'loaded','ActiveState':'deactivating','SubState':'stop-sigterm','InvocationID':'inv-a',
                'Environment':'HOH_M4_ORIGIN=x1','MainPID':'0','ControlGroup':''}
        def run(answers,populate=False):
            m=self.service_manifest(self.fake_root())
            if populate:(lifecycle.cgroup_dir(m.scopes[0]['cgroup'])/'cgroup.events').write_text('populated 1\nfrozen 0\n')
            seen_n=[0];stops=[]
            def show(unit,runtime_dir=None,props=lifecycle.PROPS,bound_s=None):
                answer=answers[min(seen_n[0],len(answers)-1)];seen_n[0]+=1
                return {'exit':0,**answer}
            def systemctl(args,rt):
                stops.append(list(args))
                return {'argv':list(args),'exit':5,'stderr':f'Failed to stop {name}: Unit {name} not loaded.'}
            with patch.object(m,'scope_state',side_effect=show),patch.object(m,'systemctl',side_effect=systemctl):
                proof=m.cleanup(time.monotonic()+5)
            return proof,proof['steps']['scopes'][0]['manager'],stops
        with self.subTest(instance='gone'):
            proof,manager,stops=run([loaded,self.collected])
            self.assertEqual(stops,[['stop','--no-block',name]])
            self.assertEqual(manager['stop']['exit'],5)
            self.assertIn('not loaded',manager['stop']['stderr'])
            self.assertEqual((manager['stopped'],manager['result']),(True,'gone_before_stop'))
            self.assertEqual(manager['readback_result'],'stopped')
            self.assertTrue(proof['ok'],proof['problems'])
        with self.subTest(instance='still loaded'):
            live=dict(loaded,ActiveState='active',SubState='running',MainPID='77',ControlGroup='/still')
            _proof,manager,stops=run([loaded,live])
            self.assertEqual(stops,[['stop','--no-block',name]])
            self.assertEqual((manager['stopped'],manager['result']),(False,'stop_failed'))
        with self.subTest(instance='populated cgroup'):
            _proof,manager,_stops=run([loaded,self.collected],populate=True)
            self.assertEqual((manager['stopped'],manager['result']),(False,'stop_failed'))
    def test_flake48_r101_a_failed_cgroup_read_is_a_stop_problem(self):
        # FL48-R-101, DC-LOW24-CLEANUP-2 D1. EMFILE, EIO and a close error of service_instance_gone's cgroup read are
        # that object's stop fault. The proof is not ok, so the pass retries. The error is not dropped because a
        # later step would record it.
        import errno
        from unittest.mock import patch
        for where,code in (('open',errno.EMFILE),('open',errno.EIO),('close',errno.EIO)):
            with self.subTest(where=where,code=errno.errorcode[code]):
                m=self.service_manifest(self.fake_root())
                real_open,real_close,left=os.open,os.close,[1]
                events_fd=set()
                def opener(path,flags,*a,**kw):
                    if path=='cgroup.events':
                        if where=='open' and left[0]:
                            left[0]-=1;raise OSError(code,os.strerror(code))
                        fd=real_open(path,flags,*a,**kw);events_fd.add(fd);return fd
                    return real_open(path,flags,*a,**kw)
                def closer(fd):
                    real_close(fd)
                    if where=='close' and fd in events_fd and left[0]:
                        left[0]-=1;raise OSError(code,os.strerror(code))
                    events_fd.discard(fd)
                with patch.object(lifecycle.os,'open',opener),patch.object(lifecycle.os,'close',closer):
                    proof,calls,_=self.run_service_cleanup(m,[self.collected])
                self.assertEqual(left,[0],'the cgroup read was not reached')
                self.assertEqual(calls,[])
                self.assertFalse(proof['ok'],proof['problems'])
                self.assertTrue(any(' stop:' in p and errno.errorcode[code] in p for p in proof['problems']),
                                proof['problems'])
                manager=proof['steps']['scopes'][0]['manager']
                if where=='close':
                    # The read completed empty. The close is its own fault and does not hide that observation (D2).
                    self.assertEqual((manager['stopped'],manager['result']),(True,'gone_before_stop'))
                else:
                    self.assertEqual((manager['stopped'],manager['result']),(False,'not_loaded'))
    def test_flake48_r102_the_readback_text_is_the_first_stopped_answer(self):
        # FL48-R-102: the readback returns on the manager's first answer that the unit is stopped with no pending
        # restart. It does not claim the window stays free of a new instance.
        for doc in (lifecycle.__doc__, lifecycle.Manifest.stop_service.__doc__):
            self.assertIn("manager's first answer", doc)
            self.assertNotIn('no new instance', doc)
    def test_flake48_r103_a_replaced_cgroup_is_gone_before_stop(self):
        # FL48-R-103: the replaced branch. The registered inode is gone and another cgroup sits at the path.
        root=self.fake_root();m=self.service_manifest(root);s=m.scopes[0]
        directory=lifecycle.cgroup_dir(s['cgroup'])
        directory.rename(directory.with_name('retired'))
        self.scope_dir(root,s['cgroup'])
        proof,calls,_=self.run_service_cleanup(m,[self.collected])
        row=proof['steps']['scopes'][0];manager=row['manager']
        self.assertEqual(calls,[])
        self.assertEqual(row['result'],'replaced')
        self.assertEqual((manager['stopped'],manager['result']),(True,'gone_before_stop'))
        self.assertTrue(proof['ok'],proof['problems'])
    def test_flake48_r103_a_missing_cgroup_identity_is_not_gone(self):
        # FL48-R-103: without a cgroup path, dev or ino the instance is not gone, and no cgroup read is made.
        m=self.service_manifest(self.fake_root())
        state={'exit':0,**self.collected}
        for drop in (('cgroup','dev','ino'),('dev','ino'),('ino',)):
            with self.subTest(drop=drop):
                rec=dict(m.scopes[0])
                for key in drop:rec[key]=None
                gone,seen=m.service_instance_gone(rec,state)
                self.assertFalse(gone)
                self.assertIsNone(seen)
    def test_flake48_r104_the_row_records_the_facts_the_decision_used(self):
        # FL48-R-104: ControlGroup, MainPID and the cgroup read are on the row. ADR-042 decision 10 lists the same
        # read properties.
        from unittest.mock import patch
        proof,calls,_=self.run_service_cleanup(self.service_manifest(self.fake_root()),[self.collected])
        manager=proof['steps']['scopes'][0]['manager']
        self.assertEqual(calls,[])
        self.assertEqual((manager['stopped'],manager['result']),(True,'gone_before_stop'))
        self.assertEqual(manager['seen']['ControlGroup'],'')
        self.assertEqual(manager['seen']['MainPID'],'0')
        self.assertEqual(manager['cgroup_read'],'empty')
        name='hoh-test-1-1.service'
        first={'LoadState':'loaded','ActiveState':'deactivating','SubState':'stop-sigterm','InvocationID':'inv-a',
               'Environment':'HOH_M4_ORIGIN=x1','MainPID':'9','ControlGroup':'/running'}
        m=self.service_manifest(self.fake_root());stops=[]
        def show(unit,runtime_dir=None,props=lifecycle.PROPS,bound_s=None):
            show.n+=1
            return {'exit':0,**(first if show.n==1 else self.collected)}
        show.n=0
        def systemctl(args,rt):
            stops.append(list(args))
            return {'argv':list(args),'exit':5,'stderr':f'Failed to stop {name}: Unit {name} not loaded.'}
        with patch.object(m,'scope_state',side_effect=show),patch.object(m,'systemctl',side_effect=systemctl):
            proof=m.cleanup(time.monotonic()+5)
        manager=proof['steps']['scopes'][0]['manager']
        self.assertEqual(stops,[['stop','--no-block',name]])
        self.assertEqual((manager['stopped'],manager['result']),(True,'gone_before_stop'))
        self.assertEqual(manager['seen']['ControlGroup'],'')
        self.assertEqual(manager['seen']['MainPID'],'0')
        self.assertEqual(manager['cgroup_read'],'empty')
        self.assertTrue(proof['ok'],proof['problems'])
        adr=(ROOT/'docs/adr/ADR-042.md').read_text()
        block=adr[adr.index('10. **登记的 service'):adr.index('11. **状态目录')]
        self.assertIn('ControlGroup',block);self.assertIn('MainPID',block)
    def test_flake48_r105_a_retry_prints_passes_failed_and_the_first_problems(self):
        # FL48-R-105: output only. When a retry happened the guardian prints passes_failed and the first pass's
        # problems. This does not change the assertions of the existing retry record.
        import guardian,io
        from contextlib import redirect_stdout
        d=tmpdir(self);g=guardian.Guardian(d,d/'g.sock')
        g.hello={'deadlines':{'proof_s':0.2,'cleanup_mono':time.monotonic()+60},'declared_cgroups':[]}
        passes=[]
        class M:
            scopes=[];cgroups=[];units=[]
            def cleanup(self,deadline):
                passes.append(1)
                if len(passes)==1:return {'ok':False,'problems':['still populated'],'steps':{}}
                return {'ok':True,'problems':[],'steps':{}}
            def describe(self):return {}
        g.manifest=M();g.sample_start=time.monotonic()
        buf=io.StringIO()
        with redirect_stdout(buf):g.start_cleanup('normal')
        text=buf.getvalue()
        self.assertIn('passes_failed=True',text)
        self.assertIn('still populated',text)
        self.assertIn("first_pass_problems=['still populated']",text)
        self.assertTrue(g.proof['ok']);self.assertEqual(len(passes),2)
    def test_c5fix_356_a_registered_service_is_stopped_through_its_manager_guarded_by_its_invocation(self):
        # C5FIX-356: a marked service the guardian registered is stopped through the manager before its processes are
        # signalled (a cgroup kill alone lets Restart= bring it back), guarded by the InvocationID of its first sight, and
        # proven only when the manager answers it unloaded, or inactive/failed with no restart pending.
        root=self.fake_root();name='hoh-test-1-1.service'
        running={'LoadState':'loaded','ActiveState':'active','SubState':'running','InvocationID':'inv-a','Environment':'HOH_M4_ORIGIN=x1'}
        dead={'LoadState':'loaded','ActiveState':'inactive','SubState':'dead','InvocationID':'inv-a','Environment':'HOH_M4_ORIGIN=x1'}
        proof,calls,_=self.run_service_cleanup(self.service_manifest(root),[running,dead])
        self.assertIn(['stop','--no-block',name],calls,calls);self.assertTrue(proof['ok'],proof)
        restart=dict(running,ActiveState='activating',SubState='auto-restart')
        proof,calls,_=self.run_service_cleanup(self.service_manifest(root),[running,restart])
        self.assertFalse(proof['ok'],proof);self.assertTrue(any('restart' in p for p in proof['problems']),proof)
        gone={'LoadState':'not-found','ActiveState':'inactive','SubState':'dead','InvocationID':'','Environment':''}
        proof,calls,_=self.run_service_cleanup(self.service_manifest(root),[running,gone])
        self.assertTrue(proof['ok'],proof)
    def test_c5fix_356_another_invocation_is_stopped_only_when_the_manager_answers_this_measurements_mark(self):
        root=self.fake_root();name='hoh-test-1-1.service'
        theirs={'LoadState':'loaded','ActiveState':'active','SubState':'running','InvocationID':'inv-b','Environment':'A=1'}
        proof,calls,_=self.run_service_cleanup(self.service_manifest(root),[theirs])
        self.assertNotIn(['stop','--no-block',name],calls,'a unit of another origin at the name is never stopped')
        self.assertTrue(proof['ok'],'the registered invocation is over: its cgroup object is empty')
        restarted=dict(theirs,Environment='"HOH_M4_ORIGIN=outer x1"')
        dead=dict(restarted,ActiveState='inactive',SubState='dead')
        proof,calls,_=self.run_service_cleanup(self.service_manifest(root),[restarted,dead])
        self.assertIn(['stop','--no-block',name],calls,'the same unit restarted carries the mark: it is stopped')
        self.assertTrue(proof['ok'],proof)
    def test_c5fix_356_the_first_sight_registers_a_service_with_its_invocation_and_mark(self):
        import guardian,scopes
        from unittest.mock import patch
        root=self.fake_root();(root/'user@1.service/app.slice').mkdir(parents=True)
        g=guardian.Guardian(tmpdir(self),tmpdir(self)/'sock')
        g.hello={'declared_cgroups':[],'runner':{'pid':30,'start':'3'},'exec_id':'x1','cpus':[0]}
        g.manifest=lifecycle.Manifest({});g.sample_start=time.monotonic()
        g.watch=scopes.Watch('/user@1.service');self.addCleanup(g.watch.close)
        path='/user@1.service/app.slice/hoh-test-1-1.service';self.scope_dir(root,path,[self.sleeper()])
        g.watch.drain();g.watch.rescan()
        unit={'exit':0,'LoadState':'loaded','ActiveState':'active','ControlGroup':path,'Transient':'yes',
              'InvocationID':'inv-a','Environment':'HOH_M4_ORIGIN=x1'}
        with patch.object(g.manifest,'scope_states',return_value={'hoh-test-1-1.service':unit}):g.first_sights()
        self.assertEqual([(s['name'],s.get('invocation_id'),s.get('mark')) for s in g.manifest.scopes],
                         [('hoh-test-1-1.service','inv-a','x1')])
    def test_c5fix_357_a_persist_failure_at_a_first_sight_keeps_the_guardian_serving_and_is_retried(self):
        # C5FIX-357: ENOSPC/EIO while persisting a first-sight registration never ends the guardian (the registration
        # would live only in its memory); it is said on stderr and retried until the manifest holds it.
        import scopes
        from unittest.mock import patch
        root=self.fake_root();path='/user@1.service/app.slice/run-p40-i1.scope'
        g,sight=C5Fix1.guardian_with_scope(self,root,path,self.sleeper(),[[39,'8'],[30,'3']])
        unit={'exit':0,'LoadState':'loaded','ActiveState':'active','ControlGroup':path,'Transient':'yes'}
        real,fails=g.persist,[2]
        def persist():
            if fails[0]:
                fails[0]-=1;raise OSError(28,'No space left on device')
            real()
        with patch.object(scopes,'look',return_value=dict(sight)),patch.object(g.manifest,'scope_states',return_value={'run-p40-i1.scope':unit}),\
                patch.object(g,'persist',side_effect=persist):
            g.first_sights()  # never raises
            self.assertEqual([s['name'] for s in g.manifest.scopes],['run-p40-i1.scope'])
            g.persist_pending()  # the serve loop's retry: still ENOSPC, still serving
            self.assertFalse((g.state/'manifest.json').exists())
            g.persist_pending()
        persisted=json.loads((g.state/'manifest.json').read_text())['manifest']['scopes']
        self.assertEqual([s['name'] for s in persisted],['run-p40-i1.scope'])
        rows=[json.loads(x) for x in g.events.read_text().splitlines()]
        self.assertTrue(any(r['event']=='scope_first_sight' and r['registered'] for r in rows),rows)
    def test_c5fix_360_units_created_after_the_cleanup_trigger_are_recorded_until_its_kill_step(self):
        # C5FIX-360: the watch keeps listing after the trigger; a unit cgroup a registered process makes before the
        # cleanup's kill step is recorded (it is never registered: nothing is after the trigger).
        from unittest.mock import patch
        root=self.fake_root();path='/user@1.service/app.slice/run-p42-i1.scope'
        g,_=C5Fix1.guardian_with_scope(self,root,path,self.sleeper(),[])
        g.watch.pending.clear()
        g.hello['deadlines']={'cleanup_mono':time.monotonic()+60,'proof_s':5}
        late='/user@1.service/app.slice/run-p43-i1.scope'
        def cleanup(deadline):  # a registered process makes a scope during the pass, before its kill step
            self.scope_dir(root,late,[])
            return {'ok':True,'problems':[],'steps':{}}
        with patch.object(g.manifest,'cleanup',side_effect=cleanup):g.start_cleanup('requested')
        rows=[json.loads(x) for x in g.events.read_text().splitlines()]
        listed=[r for r in rows if r['event']=='unit_listed_after_trigger']
        self.assertEqual([r['cgroup'] for r in listed],[late],rows)
        self.assertEqual([s['name'] for s in g.manifest.scopes if s.get('role')=='descendant'],[])
    def test_dc_c5_iso_the_wrapper_only_observes_the_cpus_of_the_units_outside_the_measurement(self):
        # DC-C5-ISO: m4measure never changes AllowedCPUs; it reads, from cgroupfs, the AllowedCPUs (cpuset.cpus) and the
        # effective CPUs of system.slice, every login session scope and the user manager's slices other than app.slice.
        import isolation
        root=self.fake_root()
        (root/'cpuset.cpus.effective').write_text('0-11\n')
        for rel,cpus in (('system.slice','4-11'),('user.slice/user-1000.slice/session-c1.scope',None),
                         ('user.slice/user-1000.slice/user@1000.service/session.slice',''),
                         ('user.slice/user-1000.slice/user@1000.service/app.slice',None)):
            d=root/rel;d.mkdir(parents=True)
            if cpus is not None:(d/'cpuset.cpus').write_text(cpus+'\n');(d/'cpuset.cpus.effective').write_text((cpus or '0-11')+'\n')
        obs=isolation.observe([0,1,2,3])
        rows={u['unit']:u for u in obs['units']}
        self.assertEqual(sorted(rows),['session-c1.scope','session.slice','system.slice'])
        self.assertEqual((rows['system.slice']['allowed'],rows['system.slice']['effective'],rows['system.slice']['on_measured']),
                         ('4-11','4-11',False))
        self.assertEqual((rows['session-c1.scope']['allowed'],rows['session-c1.scope']['effective'],
                          rows['session-c1.scope']['on_measured']),(None,'0-11',True))
        self.assertEqual(obs['measured'],'0-3');self.assertEqual(obs['on_measured'],['session-c1.scope','session.slice'])
    def test_dc_c5_iso_no_m4measure_module_changes_a_units_cpus(self):
        # DC-C5-ISO: no set-property in the wrapper, the guardian or the cleanup (any m4measure module).
        for f in sorted(PKG.glob('*.py')):
            with self.subTest(module=f.name):
                self.assertNotIn('set-property',f.read_text())

class C5FixRound3(unittest.TestCase):
    """C5-FIX fix round 3 (C5FIX-401, 402, 357): an identity read that fails is never an identity held; a first-sight
    registration is logged, and adopted by the wrapper's own verdict, only once the persisted manifest holds it; a state
    directory where every write fails (ENOSPC, EIO) does not end the guardian."""
    fake_root=C5Fix1.fake_root
    scope_dir=C5Fix1.scope_dir
    sleeper=C5Fix1.sleeper
    def test_c5fix_401_a_unit_identity_read_that_fails_before_and_after_is_lost_changed(self):
        # C5FIX-401: the identity of a unit cgroup on the task's path that cannot be read (EACCES, EIO) on both sides of
        # the bracket is not an identity held: the task is lost=changed, so a tree cgroup path alone never attributes it.
        from unittest.mock import patch
        cg='/user.slice/m/app.slice/run-p40-i1.scope';pid=os.getpid();start=proc.start_time(pid)
        def denied(path):raise PermissionError(13,'Permission denied',path)
        w=window(1.0)
        with proc.proc_dir(pid) as d:
            with patch.object(admission,'cgroup_at',return_value=cg),patch.object(lifecycle,'cgroup_id',side_effect=denied):
                units=admission.idents(cg)
                admission.observe(w,d,pid,start,cg,units,[(pid,proc.stat_fields(pid,pid))],None)
        t=w['tasks'][0]
        self.assertEqual((t['identity'],t.get('lost')),('lost','changed'),t)
        v=admission.evaluate([w,window(2.0)],0.5,2.5,dict(TREE,tree_cgroups=[cg]))
        self.assertEqual((v['status'],v['lost']),('NOISE',{'changed':1}),v)
    def provable(self,path):
        import scopes
        from unittest.mock import patch
        root=self.fake_root()
        g,sight=C5Fix1.guardian_with_scope(self,root,path,self.sleeper(),[[39,'8'],[30,'3']])
        unit={'exit':0,'LoadState':'loaded','ActiveState':'active','ControlGroup':path,'Transient':'yes'}
        return g,[patch.object(scopes,'look',return_value=dict(sight)),
                  patch.object(g.manifest,'scope_states',return_value={path.rsplit('/',1)[1]:unit})]
    def events(self,g):
        return [json.loads(x) for x in g.events.read_text().splitlines()] if g.events.exists() else []
    def test_c5fix_402_a_first_sight_registration_is_logged_only_once_the_manifest_holds_it(self):
        # C5FIX-402: while the persist of a first-sight registration fails, its scope_first_sight line (registered=true)
        # is not written: the wrapper's own cleanup would not reach a scope that line lets its verdict adopt. The line
        # follows the persist that succeeds, with the manifest then on disk holding the scope.
        import contextlib
        from unittest.mock import patch
        g,patches=self.provable('/user@1.service/app.slice/run-p40-i1.scope')
        real,fails,at_line=g.persist,[2],[]
        def persist():
            if fails[0]:
                fails[0]-=1;raise OSError(28,'No space left on device')
            real()
        real_log=g.log
        def log(event,**data):
            if event=='scope_first_sight':
                man=g.state/'manifest.json'
                at_line.append([s['name'] for s in json.loads(man.read_text())['manifest']['scopes']] if man.exists() else None)
            real_log(event,**data)
        with contextlib.ExitStack() as stack:
            for x in patches:stack.enter_context(x)
            stack.enter_context(patch.object(g,'persist',side_effect=persist))
            stack.enter_context(patch.object(g,'log',side_effect=log))
            g.first_sights()
            self.assertEqual([r for r in self.events(g) if r['event']=='scope_first_sight'],[],'logged before it was persisted')
            g.persist_pending()
            self.assertEqual([r for r in self.events(g) if r['event']=='scope_first_sight'],[])
            g.persist_pending()
        rows=[r for r in self.events(g) if r['event']=='scope_first_sight']
        self.assertEqual([(r['scope'],r['registered']) for r in rows],[('run-p40-i1.scope',True)],rows)
        self.assertEqual(at_line,[['run-p40-i1.scope']])
    def test_c5fix_402_the_wrappers_own_verdict_adopts_only_a_registration_the_persisted_manifest_holds(self):
        # C5FIX-402: a sight the guardian recorded as registered (in a window or its log) while its manifest did not yet
        # hold it is not adopted by the wrapper's fallback verdict: the wrapper's cleanup works from that manifest.
        import wrapper
        state=tmpdir(self)/'guardian';state.mkdir()
        cg='/user.slice/m/app.slice/run-p40-i1.scope'
        sight={'cgroup':cg,'scope':'run-p40-i1.scope','state':'observed','dev':50,'ino':7,'registered':True,
               'unit':{'LoadState':'loaded','ActiveState':'active','ControlGroup':cg,'Transient':'yes'},
               'members':[{'pid':40,'start':'9','cgroup':cg,'chain':[[30,'3']]}]}
        host={'pid':40,'tid':41,'start':'9','comm':'w','cgroup':cg,'idents':{cg:[50,7]},'kthread':False,'runner_descendant':False}
        hello={'op':'hello','cpus':[0],'declared_cgroups':[],'runner':{'pid':30,'start':'3'}}
        for carried in ('window','log'):
            with self.subTest(carried=carried):
                w1=window(1.0,[host]);w1['scopes']=[sight] if carried=='window' else []
                (state/'manifest.json').write_text(json.dumps({'hello':hello,'manifest':{}}))
                lines=[{'event':'hello','mono':0.5}]+([dict(sight,event='scope_first_sight')] if carried=='log' else [])
                (state/'guardian.jsonl').write_text(''.join(json.dumps(x)+'\n' for x in lines))
                (state/'noise-samples.jsonl').write_text(''.join(json.dumps(x)+'\n' for x in (w1,window(2.0))))
                v,_,_=wrapper.fallback_verdict(state,'/g',{'scopes':[],'cgroups':[]},2.5)
                self.assertEqual((v['status'],v['scopes']['adopted']),('NOISE',0),v)
                held={'name':'run-p40-i1.scope','cgroup':cg,'dev':50,'ino':7,'role':'descendant'}
                v,_,_=wrapper.fallback_verdict(state,'/g',{'scopes':[held],'cgroups':[]},2.5)
                self.assertEqual((v['status'],v['scopes']['adopted']),('OK',1),v)
    def test_c5fix_402_no_noise_verdict_file_adopts_a_registration_not_yet_persisted(self):
        # C5FIX-402: the wrapper's fallback takes the guardian's noise-verdict.json first; it is written only while every
        # registration is on disk, and once the persist succeeds.
        import contextlib
        from unittest.mock import patch
        g,patches=self.provable('/user@1.service/app.slice/run-p41-i1.scope')
        g.hello['deadlines']={'cleanup_mono':time.monotonic()+60,'proof_s':5}
        real,fails=g.persist,[1]
        def persist():
            if fails[0]:
                fails[0]-=1;raise OSError(28,'No space left on device')
            real()
        verdict=g.state/'noise-verdict.json'
        with contextlib.ExitStack() as stack:
            for x in patches:stack.enter_context(x)
            stack.enter_context(patch.object(g,'persist',side_effect=persist))
            g.first_sights()
            self.assertTrue(g.unpersisted)
            at_pass=[]
            def cleanup(deadline):  # never raises: a raising pass is retried forever
                at_pass.append(verdict.exists());return {'ok':True,'problems':[],'steps':{}}
            stack.enter_context(patch.object(g.manifest,'cleanup',side_effect=cleanup))
            fails[0]=10**6;g.start_cleanup('requested')
            self.assertEqual(at_pass,[False],'noise-verdict.json written while a registration was not persisted')
            self.assertFalse(verdict.exists())
            fails[0]=0;g.persist_pending()
        self.assertTrue(verdict.exists(),'written once the manifest holds every registration')
    def test_c5fix_357_a_state_directory_where_every_write_fails_does_not_end_the_guardian(self):
        # C5FIX-357: under ENOSPC/EIO every write in the state directory fails, not only the persist: the samples, the log,
        # the records; none ends the guardian, which keeps the registration in memory, retries the persist, cleans up
        # itself, and persists once the writes succeed again.
        import contextlib,guardian
        from unittest.mock import patch
        g,patches=self.provable('/user@1.service/app.slice/run-p42-i1.scope')
        g.hello.update(deadlines={'cleanup_mono':time.monotonic()+60,'proof_s':5,'work_mono':time.monotonic()+60},
                       locks={n:{'path':'x','dev':1,'ino':1} for n in ('slot','measure')})
        def full(*_a,**_k):raise OSError(28,'No space left on device')
        with contextlib.ExitStack() as stack:
            for x in patches:stack.enter_context(x)
            for name in ('append_jsonl','write_json'):stack.enter_context(patch.object(guardian,name,side_effect=full))
            stack.enter_context(patch.object(guardian,'holds_lock',return_value=True))
            stack.enter_context(patch.object(admission,'sample',side_effect=lambda *a:window(time.monotonic())))
            stack.enter_context(patch.object(g.manifest,'cleanup',return_value={'ok':True,'problems':[],'steps':{}}))
            g.first_sights()
            self.assertEqual([s['name'] for s in g.manifest.scopes],['run-p42-i1.scope'])
            g.take_sample()
            g.persist_pending()
            g.record_timeout('measure',10,11.0,by='guardian')
            g.start_cleanup('phase_timeout')
            self.assertTrue(g.proof['ok'],g.proof)
            g.release()
            self.assertTrue(g.unpersisted)
        g.persist_pending()
        persisted=json.loads((g.state/'manifest.json').read_text())['manifest']['scopes']
        self.assertEqual([s['name'] for s in persisted],['run-p42-i1.scope'])

class C5Fix3(unittest.TestCase):
    """C5-FIX3 (lead's DC-C5-NESTED, C5 step 2 attempt 4): the feasibility admission requires every reference field a
    phase reads (C5-REF-OSP), and feasibility reads no frozen limit but fixture_verify's; a task whose process was reaped
    right after it was read runnable is attributed by the kernel's exit record of its cgroup, or stays lost."""
    def c5_reference(self,**changes):
        import reference
        ref={'fixture':'a'*64,'fixture_root':'/fixture','phase_limits':{'fixture_verify':600},
             'old_schema_producer':reference.pin_values()}
        ref.update(changes)
        return {k:v for k,v in ref.items() if v is not None}
    def test_c5fix3_d_a_reference_without_a_valid_old_schema_producer_is_incomplete_at_admission(self):
        # C5-REF-OSP: attempt 4's reference had no old_schema_producer; fixture_verify read it at step 4 (a KeyError,
        # FIXTURE_PROVENANCE after release_build) instead of the admission refusing it before any phase.
        import reference
        self.assertEqual(reference.fixture_missing(self.c5_reference()),[])
        for bad in (None,'',{},dict(reference.pin_values(),commit='0'*40),[reference.pin_values()]):
            with self.subTest(old_schema_producer=bad):
                missing=reference.fixture_missing(self.c5_reference(old_schema_producer=bad) if bad is not None
                                                  else {k:v for k,v in self.c5_reference().items() if k!='old_schema_producer'})
                self.assertEqual([m.split()[0] for m in missing],['old_schema_producer'],missing)
                hard={k:1 for k in reference.HARD_KEYS}
                for feasibility in (False,True):
                    result=reference.compare(dict(self.c5_reference(),hard_match=hard,**({'old_schema_producer':bad} if bad is not None else {}))
                                             if bad is not None else
                                             {k:v for k,v in dict(self.c5_reference(),hard_match=hard).items() if k!='old_schema_producer'},
                                             hard,feasibility=feasibility)
                    self.assertEqual((result.get('reason'),result['exit']),('REFERENCE_INCOMPLETE',1),result)
    def test_c5fix3_d_the_feasibility_wrapper_refuses_a_reference_without_old_schema_producer_before_the_workload(self):
        d=tmpdir(self);ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        ref={k:v for k,v in self.c5_reference().items() if k!='old_schema_producer'}
        env=d/'environment.json';env.write_text(json.dumps({'m4_reference':ref}));marker=d/'started'
        p=subprocess.run(CLI+['exclusive','--fixture-locks',str(d/'locks'),'--environment',str(env),'--out',str(d/'out'),
                              '--feasibility','--','touch',str(marker)],capture_output=True,text=True,timeout=60)
        self.assertEqual(p.returncode,1,p.stderr);self.assertIn('REFERENCE_INCOMPLETE',p.stderr)
        self.assertIn('old_schema_producer',p.stderr);self.assertFalse(marker.exists())
        self.assertTrue(free(ls.slot) and free(ls.measure))
    def release_backfill(self,environment,feasibility,work_left=1000.0):
        """release.run('backfill') with the inherited context and the backfill itself stood in: the budget it gets."""
        from unittest.mock import patch
        import release, backfill
        got=[];said=[]
        def phase(evidence,limit_s,say):
            got.append(limit_s);return 0
        env={'HOH_M4_WORK_MONO':str(time.monotonic()+work_left),'HOH_M4_FEASIBILITY':'1' if feasibility else '0'}
        with patch.dict(os.environ,env),patch.object(release.locks,'verify_inherited',return_value={'exec_id':'c5f3d','gate':False}), \
             patch.object(release,'root',return_value=tmpdir(self)),patch.object(backfill,'release_phase',side_effect=phase):
            rc=release.entry('backfill',environment,tmpdir(self),said.append)
        return rc,got,said
    def test_c5fix3_d_the_feasibility_backfill_reads_no_frozen_limit_of_its_own(self):
        # The same class as C5-REF-OSP: under feasibility (ADR-042 decision 7: no frozen limit but fixture_verify's) the
        # backfill phase read phase_limits.backfill through load_limits, which needs all five: RELEASE_FAILED at once on
        # the C5 reference. It now gets the budget its phase scope got: the cap, within the work time left.
        d=tmpdir(self);env=d/'environment.json';env.write_text(json.dumps({'m4_reference':self.c5_reference()}))
        rc,got,said=self.release_backfill(env,True)
        self.assertEqual(rc,0,said);self.assertEqual(len(got),1,said)
        self.assertLessEqual(got[0],phases.CAPPED['backfill']);self.assertGreater(got[0],phases.CAPPED['backfill']-60)
        rc,got,said=self.release_backfill(env,True,work_left=120.0)
        self.assertEqual(rc,0,said);self.assertLessEqual(got[0],120.0);self.assertGreater(got[0],60.0)
        # A formal measurement keeps its frozen limit, and needs all five.
        rc,got,said=self.release_backfill(env,False)
        self.assertEqual((rc,got),(1,[]),said);self.assertIn('phase_limits',' '.join(said))
        formal=dict(self.c5_reference(),phase_limits={p:100 for p in phases.PHASES})
        env.write_text(json.dumps({'m4_reference':formal}))
        rc,got,said=self.release_backfill(env,False)
        self.assertEqual((rc,got),(0,[100]),said)
    def exit_records(self):
        """Whether this kernel keeps a reaped process's cgroup for its pidfd (PIDFD_INFO_EXIT, Linux 6.15+), probed here
        independently of admission: <linux/pidfd.h> PIDFD_GET_INFO = _IOWR(0xFF, 11, struct pidfd_info of 72 bytes),
        mask bits PIDFD_INFO_CGROUPID 1<<2 and PIDFD_INFO_EXIT 1<<3."""
        import struct
        child=subprocess.Popen(['true']);fd=os.pidfd_open(child.pid)
        try:
            cg=proc.cgroup_of(child.pid);ino=lifecycle.cgroup_id(cg)[1] if cg else None;child.wait()
            buf=bytearray(72);struct.pack_into('=Q',buf,0,(1<<3)|(1<<2))
            try:fcntl.ioctl(fd,(3<<30)|(72<<16)|(0xFF<<8)|11,buf)
            except OSError:return False
            mask,cgroupid=struct.unpack_from('=QQ',buf,0)
            return bool(mask&(1<<3)) and bool(mask&(1<<2)) and ino is not None and cgroupid==ino
        finally:os.close(fd)
    def test_c5fix3_c_a_task_reaped_right_after_its_state_read_is_attributed_by_its_exit_record(self):
        # Attempt 4's sample '?' (pid 279037, 5 ms old, in the outer run's own debug_integration phase scope, read R on
        # CPU 1, runner_descendant true, then gone before the closing cgroup read; its comm read failed too): a process
        # of a registered cgroup reaped between its state read and its closing reads was unregistered load. Here a busy
        # child of this test is read R and reaped during its ancestry read; the kernel's exit record of its cgroup
        # closes the bracket where it keeps one, else the task stays lost=gone (fail closed, as the rule says).
        from unittest.mock import patch
        import contextlib
        cpus=set(range(os.cpu_count() or 1));me=(os.getpid(),proc.start_time(os.getpid()))
        real_up=admission.lineage_at
        for _ in range(50):
            child=subprocess.Popen([sys.executable,'-c','while True: pass'])
            self.addCleanup(lambda c=child:c.poll() is None and (c.kill(),c.wait()))
            wait_for(lambda:proc.stat_fields(child.pid)[0]=='R',10,'the busy child runs')
            cg=proc.cgroup_of(child.pid);reaped=[];anchors={}
            def up(d,s,child=child,anchors=anchors):
                out=real_up(d,s)
                if anchors.get(d)==child.pid and not reaped:child.kill();child.wait();reaped.append(child.pid)
                return out
            with contextlib.ExitStack() as stack:
                anchoring(stack,anchors)
                stack.enter_context(patch.object(admission,'lineage_at',side_effect=up))
                w=admission.sample(cpus,me,True)
            if reaped:break
            child.kill();child.wait()
        else:
            self.fail('the busy child was never read runnable')
        [t]=[t for t in w['tasks'] if t['pid']==reaped[0]]
        self.assertTrue(t['runner_descendant'],t);self.assertEqual(t['comm'],'?',t)
        tree=dict(TREE,tree_cgroups=[cg],runner=None)
        mine=dict(w,tasks=[t])  # the other runnable tasks of this shared machine are not this test's
        v=admission.evaluate([mine,window(w['mono']+1)],w['mono']-0.5,w['mono']+1.5,tree)
        if self.exit_records():
            self.assertEqual((t['identity'],t.get('closing'),t.get('lost')),('held','exit',None),t)
            self.assertEqual(v['status'],'OK',v)
        else:  # no exit record on this kernel: the rule as before
            self.assertEqual((t['identity'],t.get('lost')),('lost','gone'),t)
            self.assertEqual(v['status'],'NOISE',v)
    def reaped_observe(self,exit_cgroup,bound=True,units_after=None):
        """admission.observe of this process with its closing cgroup read failing (as for a reaped process), the kernel's
        exit record answering `exit_cgroup(leaf)` and a pidfd bound before the states (NOISE-GONE-01) or none."""
        from unittest.mock import patch
        import errno
        pid=os.getpid();start=proc.start_time(pid);cg=proc.cgroup_of(pid)
        units,leaf=admission.idents(cg),lifecycle.cgroup_id(cg)
        w=window(1.0);fd=os.pidfd_open(pid);self.addCleanup(os.close,fd)
        with proc.proc_dir(pid) as d:
            with patch.object(admission,'cgroup_at',side_effect=ProcessLookupError(errno.ESRCH,'No such process')), \
                 patch.object(admission,'exit_cgroup',side_effect=lambda fd:exit_cgroup(leaf)), \
                 patch.object(admission,'idents',side_effect=lambda c:units_after if units_after is not None else units):
                admission.observe(w,d,pid,start,cg,units,[(pid,proc.stat_fields(pid,pid))],None,leaf,fd if bound else None)
        return w['tasks'][0]
    def test_c5fix3_c_the_exit_record_closes_the_bracket_only_for_its_own_cgroup_and_a_bound_pidfd(self):
        t=self.reaped_observe(lambda leaf:leaf[1])
        self.assertEqual((t['identity'],t.get('closing'),t.get('lost')),('held','exit',None),t)
        t=self.reaped_observe(lambda leaf:leaf[1]+1)  # reaped in another cgroup: it moved after its first reads
        self.assertEqual((t['identity'],t.get('lost'),t.get('closing')),('lost','changed',None),t)
        t=self.reaped_observe(lambda leaf:None)  # no exit record (an older kernel, or not reaped)
        self.assertEqual((t['identity'],t.get('lost')),('lost','gone'),t)
        t=self.reaped_observe(lambda leaf:leaf[1],bound=False)  # no pidfd bound by its start time
        self.assertEqual((t['identity'],t.get('lost')),('lost','gone'),t)
        t=self.reaped_observe(lambda leaf:leaf[1],units_after={})  # a unit cgroup on its path is gone or replaced
        self.assertEqual((t['identity'],t.get('lost')),('lost','changed'),t)
    def test_c5fix3_c_a_pidfd_binds_only_the_process_of_that_start_time(self):
        from unittest.mock import patch
        child=subprocess.Popen(['sleep','30']);self.addCleanup(lambda:child.poll() is None and (child.kill(),child.wait()))
        start=proc.start_time(child.pid);cg=proc.cgroup_of(child.pid);units,leaf=admission.idents(cg),lifecycle.cgroup_id(cg)
        d=held_dir(self,child.pid)
        self.assertTrue(admission.bound(d,start))
        self.assertFalse(admission.bound(d,str(int(start)+1)),'another start time is another process')
        child.kill();child.wait()
        # DC-NG-ANCHOR A2/A3: the binding read of a reaped process raises, and the classifier calls it gone (no binding,
        # no state read, no observation).
        with self.assertRaises(OSError) as caught:admission.bound(d,start)
        self.assertEqual(admission.unread(caught.exception),'gone','a reaped pid binds nothing')
        # Reaped before its pidfd was opened: no pidfd, no exit record, lost=gone whatever the kernel keeps.
        with patch.object(admission,'exit_cgroup',side_effect=AssertionError('no pidfd to ask')):
            self.assertEqual(admission.closing_reads(d,child.pid,start,cg,units,None,leaf,None),(False,False,'gone',None))

class C5Fix3Fix1(unittest.TestCase):
    """C5-FIX3 fix round 1 (C5FIX3-R-100..103): an ancestry that could not be read for the bound process is unknown,
    never 'not a descendant', so an exit-record bracket never lets an escaped runner descendant through the guardian's or
    a declared cgroup; an observed cgroup or unit change is decided before the start time is read again; exit_cgroup and
    reaped are checked directly against the kernel's answers."""
    def reaped_after_binding(self,tree_of):
        """sample() of this process's busy child (a descendant of the runner, this process) that is reaped after its
        pidfd was bound and its states read (NOISE-GONE-01: the binding comes before the states), before any ancestry
        read: the task and the verdict of a tree built by `tree_of(cgroup)`."""
        from unittest.mock import patch
        import contextlib
        cpus=set(range(os.cpu_count() or 1));me=(os.getpid(),proc.start_time(os.getpid()))
        real_up=admission.lineage_at
        for _ in range(50):
            child=subprocess.Popen([sys.executable,'-c','while True: pass'])
            self.addCleanup(lambda c=child:c.poll() is None and (c.kill(),c.wait()))
            wait_for(lambda:proc.stat_fields(child.pid)[0]=='R',10,'the busy child runs')
            cg=proc.cgroup_of(child.pid);reaped=[];anchors={}
            def up(d,s,child=child,anchors=anchors):
                if anchors.get(d)==child.pid and not reaped:child.kill();child.wait();reaped.append(child.pid)
                return real_up(d,s)
            with contextlib.ExitStack() as stack:
                anchoring(stack,anchors)
                stack.enter_context(patch.object(admission,'lineage_at',side_effect=up))
                w=admission.sample(cpus,me,True)
            if reaped:break
            child.kill();child.wait()
        else:
            self.fail('the busy child was never read runnable')
        [t]=[t for t in w['tasks'] if t['pid']==reaped[0]]
        mine=dict(w,tasks=[t])  # the other runnable tasks of this shared machine are not this test's
        return t,admission.evaluate([mine,window(w['mono']+1)],w['mono']-0.5,w['mono']+1.5,tree_of(cg))
    def test_c5fix3_r100_an_escaped_descendant_reaped_before_its_ancestry_read_stays_load(self):
        # C5FIX3-R-100 (the reviewer's case): a descendant of the runner that moved into the guardian's cgroup (same user,
        # writable: M4T03A-502) or a declared cgroup, reaped between the pidfd binding and the ancestry read. The failed
        # ancestry read became runner_descendant=False and the exit record closed the bracket: classify let it through
        # as the guardian's or a declared service (OK), where the baseline counted it (lost=gone, NOISE).
        for name,tree_of in (('guardian',lambda cg:dict(TREE,tree_cgroups=[],guardian_cgroup=cg,runner=None)),
                             ('declared',lambda cg:dict(TREE,tree_cgroups=[],declared_cgroups=[cg],runner=None))):
            with self.subTest(cgroup=name):
                t,v=self.reaped_after_binding(tree_of)
                self.assertIsNone(t['runner_descendant'],f'an ancestry never read is unknown, not False: {t}')
                self.assertEqual(v['status'],'NOISE',(t,v))
        # In a tree cgroup the cgroup attributes the task, whatever its ancestry: the exit record closes it there.
        t,v=self.reaped_after_binding(lambda cg:dict(TREE,tree_cgroups=[cg],runner=None))
        self.assertEqual(v['status'],'OK' if t['identity']=='held' else 'NOISE',(t,v))
    def test_c5fix3_r100_an_unknown_ancestry_is_load_outside_the_tree_cgroups(self):
        for task in (dict(GUARDIAN,runner_descendant=None),dict(JOURNAL,runner_descendant=None),
                     dict(CHILD,runner_descendant=None,runner_child=None),dict(STRANGER,runner_descendant=None)):
            with self.subTest(task=task['comm']):
                self.assertEqual(admission.classify(task,TREE),'unregistered')
        self.assertEqual(admission.classify(dict(OURS,runner_descendant=None),TREE),'measurement')
    def test_c5fix3_r100_the_ancestry_is_read_only_for_the_bound_process(self):
        # One read of the process's own stat gives its parent and its start time: a pid reaped and reused since is never
        # read for it, and a chain cut by a failed read is unknown, never shorter.
        from unittest.mock import patch
        me,start=os.getpid(),proc.start_time(os.getpid())
        self.assertEqual(proc.lineage(me,start),proc.ancestors(me))
        self.assertIsNone(proc.lineage(me,str(int(start)+1)),'another start time is another process')
        child=subprocess.Popen(['true']);cstart=proc.start_time(child.pid);child.wait()
        self.assertIsNone(proc.lineage(child.pid,cstart),'a reaped pid has no ancestry')
        real,parent=proc.stat_fields,os.getppid()
        def cut(p,t=None):
            if p==parent:raise FileNotFoundError(f'/proc/{p}/stat')
            return real(p,t)
        with patch.object(proc,'stat_fields',side_effect=cut):
            self.assertIsNone(proc.lineage(me,start),'a chain cut by a failed read is unknown')
        # DC-NG-ANCHOR: the sampler's form reads that stat through the process's directory, the chain above as lineage.
        d=held_dir(self,me)
        self.assertEqual(proc.lineage_at(d,start),proc.ancestors(me))
        self.assertIsNone(proc.lineage_at(d,str(int(start)+1)),'another start time is another process')
        with patch.object(proc,'stat_fields',side_effect=cut):
            self.assertIsNone(proc.lineage_at(d,start),'a chain cut by a failed read is unknown')
        runner=(parent,proc.start_time(parent))
        with patch.object(admission,'lineage_at',return_value=None):
            self.assertEqual(admission.closing_reads(d,me,start,proc.cgroup_of(me),admission.idents(proc.cgroup_of(me)),
                                                     runner,None,None)[:2],(None,None))
    def mismatch_then_reaped(self,again,units_again):
        """closing_reads of this process whose closing cgroup read gives `again` and unit identities `units_again`, then
        whose start time read fails (reaped right then), with an exit record naming the cgroup read before."""
        from unittest.mock import patch
        import errno
        pid=os.getpid();start=proc.start_time(pid);cg=proc.cgroup_of(pid)
        units,leaf=admission.idents(cg),lifecycle.cgroup_id(cg)
        def start_at(d):raise ProcessLookupError(errno.ESRCH,'No such process')  # reaped: ESRCH through its directory
        first=[units_again]  # the closing read's answer; a read again later (reaped) answers as before the states
        with proc.proc_dir(pid) as d:
            with patch.object(admission,'cgroup_at',return_value=again), \
                 patch.object(admission,'idents',side_effect=lambda c:first.pop() if first else units), \
                 patch.object(admission,'start_at',side_effect=start_at), \
                 patch.object(admission,'exit_cgroup',return_value=leaf[1]):
                return admission.closing_reads(d,pid,start,cg,units,None,leaf,-1)[2:]
    def test_c5fix3_r101_an_observed_change_is_decided_before_the_start_time_read(self):
        # C5FIX3-R-101: the closing reads saw the process in another cgroup (a migration) or a unit identity that could
        # not be read (C5FIX-401), then the start time read failed: the change was discarded and the exit record of the
        # cgroup read before closed the bracket.
        cg=proc.cgroup_of(os.getpid());units=admission.idents(cg)
        self.assertEqual(self.mismatch_then_reaped(cg,units),(None,'exit'),'control: no change seen, reaped: exit record')
        other=cg.rsplit('/',1)[0]+'/elsewhere.scope'
        self.assertEqual(self.mismatch_then_reaped(other,admission.idents(other)),('changed',None))
        self.assertEqual(self.mismatch_then_reaped(cg,{p:None for p in units} or {cg:None}),('changed',None))
        self.assertEqual(self.mismatch_then_reaped(cg,{}),('changed',None))
    def info(self,mask,cgroupid=77,raises=None):
        """exit_cgroup with the kernel's PIDFD_GET_INFO answer stood in: `mask` and `cgroupid` written into the
        caller's struct, or OSError(`raises`); returns (result, the ioctl calls)."""
        import struct
        from unittest.mock import patch
        calls=[]
        def ioctl(fd,request,buf):
            calls.append((fd,request,len(buf),struct.unpack_from('=Q',buf,0)[0]))
            if raises is not None:raise OSError(raises,os.strerror(raises))
            struct.pack_into('=QQ',buf,0,mask,cgroupid)
            return 0
        with patch.object(admission.fcntl,'ioctl',side_effect=ioctl):
            return admission.exit_cgroup(5),calls
    def test_c5fix3_r102_exit_cgroup_answers_only_an_exit_record_with_its_cgroup(self):
        # C5FIX3-R-102 (mutant M2: the PIDFD_INFO_EXIT bit not checked): a live or zombie process answers its cgroup id
        # without PIDFD_INFO_EXIT; only a reaped one has an exit record.
        import errno
        cg,ex=admission.PIDFD_INFO_CGROUPID,admission.PIDFD_INFO_EXIT
        got,calls=self.info(cg|ex)
        self.assertEqual(got,77)
        # C5FIX3-R-103: the request is _IOWR(0xFF, 11) of the first published struct size (PIDFD_INFO_SIZE_VER0, 64:
        # mask, cgroupid ... exit_code), which every kernel with PIDFD_GET_INFO takes; it asks for EXIT and CGROUPID.
        self.assertEqual(calls,[(5,(3<<30)|(64<<16)|(0xFF<<8)|11,64,ex|cg)])
        for mask in (cg|1,cg,ex,1|2,0):
            with self.subTest(mask=hex(mask)):
                self.assertIsNone(self.info(mask)[0])
        for code in (errno.ENOTTY,errno.ESRCH,errno.EREMOTE,errno.EINVAL,errno.EFAULT):
            with self.subTest(errno=errno.errorcode[code]):
                self.assertIsNone(self.info(cg|ex,raises=code)[0])
    def test_c5fix3_r102_exit_cgroup_of_a_live_a_zombie_and_a_reaped_process(self):
        child=subprocess.Popen(['sleep','30']);self.addCleanup(lambda:child.poll() is None and (child.kill(),child.wait()))
        fd=os.pidfd_open(child.pid);self.addCleanup(os.close,fd)
        ino=lifecycle.cgroup_id(proc.cgroup_of(child.pid))[1]
        self.assertIsNone(admission.exit_cgroup(fd),'a live process has no exit record')
        child.kill()
        wait_for(lambda:proc.stat_fields(child.pid)[0]=='Z',10,'the child is a zombie')
        self.assertIsNone(admission.exit_cgroup(fd),'a zombie is not reaped: no exit record yet')
        child.wait()
        self.assertIn(admission.exit_cgroup(fd),(None,ino),'reaped: its cgroup at the reap where the kernel keeps it')
    def test_c5fix3_r102_reaped_fails_closed_without_a_leaf_or_with_unknown_unit_identities(self):
        # Mutant M3 (the None-in-units check dropped from reaped): unit identities unknown before and after compare
        # equal, yet an unknown identity is never one equal to another unknown one (C5FIX-401).
        from unittest.mock import patch
        cg=proc.cgroup_of(os.getpid());units,leaf=admission.idents(cg),lifecycle.cgroup_id(cg)
        unknown={p:None for p in units} or {cg:None}
        def run(units_before,units_after,leaf=leaf,exited=leaf[1]):
            with patch.object(admission,'exit_cgroup',return_value=exited), \
                 patch.object(admission,'idents',return_value=units_after):
                return admission.reaped(3,cg,units_before,leaf)
        self.assertEqual(run(units,units),(None,'exit'),'control')
        self.assertEqual(run(units,units,leaf=None),('gone',None),'no identity of its cgroup read before: no match')
        self.assertEqual(run(unknown,unknown),('changed',None))
        self.assertEqual(run(units,unknown),('changed',None))
        self.assertEqual(run(unknown,units),('changed',None))
        self.assertEqual(run(units,units,exited=None),('gone',None))
        self.assertEqual(admission.reaped(None,cg,units,leaf),('gone',None),'no bound pidfd')
    def test_c5fix3_r200_the_release_form_component_cases_write_a_complete_reference(self):
        # C5FIX3-R-200: R2's ignored release-form cases (m4_setup_release_paths, m4_measure_release_paths: ADR-042
        # decision 1's evidence) wrote an m4_reference without old_schema_producer, which release release_build now
        # refuses (REFERENCE_INCOMPLETE) before its build; neither pre-pr nor CI runs them, so nothing saw it.
        import importlib.util, reference
        spec=importlib.util.spec_from_file_location('m4_r2_case',ROOT/'crates/hoh-app/tests/m4measure/r2.py')
        r2=importlib.util.module_from_spec(spec);spec.loader.exec_module(r2)
        self.assertEqual(reference.fixture_missing(r2.release_reference(tmpdir(self))),[])
    def test_c5fix3_r204_a_wrapper_that_is_not_feasibility_drops_an_inherited_feasibility_mark(self):
        # C5FIX3-R-204: a nested wrapper without --feasibility (a test inside a feasibility run) kept the outer run's
        # HOH_M4_FEASIBILITY=1, so its phases took the feasibility limits instead of their own.
        from unittest.mock import patch
        import wrapper
        run=object.__new__(wrapper.Run)
        run.a=type('Args',(),{'environment':'/e/environment.json','feasibility':False})()
        run.rec,run.guardian,run.exec_id={'started':{'mono':1.0}},{'pid':1,'start':'1'},'x1'
        run.sock,run.out,run.ls,run.held,run.deadlines=Path('/s'),Path('/o'),None,None,{'work_mono':2.0}
        with patch.object(wrapper.locks,'export_context',return_value='ctx'), \
             patch.dict(os.environ,{'HOH_M4_FEASIBILITY':'1'}):
            self.assertNotIn('HOH_M4_FEASIBILITY',run.workload_env())
            run.a.feasibility=True
            self.assertEqual(run.workload_env()['HOH_M4_FEASIBILITY'],'1')

class NoiseGone01(unittest.TestCase):
    """NOISE-GONE-01 (S5b-4 step 2, .hoh-dev/m4t05/s5b4-c5/run/run-1.log: one unregistered_workload in 2036 windows, a
    77 ms old process of the debug phase's own registered scope, comm '?', lost 'gone'): the pidfd whose exit record
    closes the bracket of a reaped process was opened and bound after its tasks' states were read, so a process reaped
    between its state read and pidfd_open (ESRCH), or before bound() read its start time, had no exit record and was
    unregistered load. The pidfd is opened and bound before the states are read and held through the closing reads;
    every other case stays fail closed."""
    exit_records=C5Fix3.exit_records
    def busy(self):
        child=subprocess.Popen([sys.executable,'-c','while True: pass'])
        self.addCleanup(lambda c=child:c.poll() is None and (c.kill(),c.wait()))
        wait_for(lambda:proc.stat_fields(child.pid)[0]=='R',10,'the busy child runs')
        return child
    @staticmethod
    def reap(child,reaped):
        child.kill();child.wait();reaped.append(child.pid)
    def after_state_read(self,child,reaped):
        """Reaps the child right after its state was read runnable."""
        real=admission.stat_at
        def stat(d,t=None):
            f=real(d,t)
            if self.anchors.get(d)==child.pid and f[0]=='R' and not reaped:self.reap(child,reaped)
            return f
        return [(admission,'stat_at',stat)]
    def after_pidfd_open(self,child,reaped):
        """Reaps the child right after a pidfd of it was opened, before its start time is read again."""
        real=os.pidfd_open
        def pidfd_open(p,*a):
            fd=real(p,*a)
            if p==child.pid and not reaped:self.reap(child,reaped)
            return fd
        return [(admission.os,'pidfd_open',pidfd_open)]
    def after_binding(self,child,reaped):
        """Reaps the child right after bound() read its start time again."""
        real=admission.bound
        def bound(d,s):
            ok=real(d,s)
            if self.anchors.get(d)==child.pid and not reaped:self.reap(child,reaped)
            return ok
        return [(admission,'bound',bound)]
    def reused(self,child,reaped):
        """The child's pid names another process from the open of its pidfd on (every start time read after it differs),
        and the child is reaped right after its state was read runnable."""
        real_open,real_start=os.pidfd_open,admission.start_at;opened=[]
        def pidfd_open(p,*a):
            fd=real_open(p,*a)
            if p==child.pid:opened.append(fd)
            return fd
        def start(d):
            s=real_start(d)
            return str(int(s)+1) if self.anchors.get(d)==child.pid and opened else s
        return self.after_state_read(child,reaped)+[(admission.os,'pidfd_open',pidfd_open),(admission,'start_at',start)]
    @staticmethod
    def held_fds(stack,held):
        """Wraps the pidfd opens and closes installed now: `held['open']` the pidfds open, `held['overlap']` the pids whose
        pidfd was opened while another was open, `held['opened']` the pids a pidfd was opened for."""
        from unittest.mock import patch
        inner_open,inner_close=os.pidfd_open,os.close
        def pidfd_open(p,*a):
            if held['open']:held['overlap'].append(p)
            fd=inner_open(p,*a);held['open'].add(fd);held['opened'].append(p)
            return fd
        def close(fd):
            held['open'].discard(fd);return inner_close(fd)
        stack.enter_context(patch.object(admission.os,'pidfd_open',side_effect=pidfd_open))
        stack.enter_context(patch.object(admission.os,'close',side_effect=close))
    def sample_reaping(self,fakes_of,held=None,tries=50):
        """admission.sample over every CPU, this process the runner, with the fakes `fakes_of(child, reaped)` patched for
        a busy child of this test, which they reap at their point (listing it in `reaped`); retried with a new child
        until one was reaped. Returns the child's tasks in the window, the window and the child's cgroup."""
        from unittest.mock import patch
        import contextlib
        cpus=set(range(os.cpu_count() or 1));me=(os.getpid(),proc.start_time(os.getpid()))
        for _ in range(tries):
            child=self.busy();cg=proc.cgroup_of(child.pid);reaped=[]
            with contextlib.ExitStack() as stack:
                self.anchors=anchoring(stack)  # the fakes of the anchored readers find the child by its directory
                for target,name,fake in fakes_of(child,reaped):
                    stack.enter_context(patch.object(target,name,side_effect=fake))
                if held is not None:self.held_fds(stack,held)
                w=admission.sample(cpus,me,True)
            if reaped:return [t for t in w['tasks'] if t['pid']==child.pid],w,cg
            child.kill();child.wait()
        self.fail(f'no busy child was reaped at its point in {tries} samples')
    @staticmethod
    def verdict(mine,w,cg):
        """The verdict over the child's tasks only (the other runnable tasks of this shared machine are not this
        test's), its cgroup a registered tree cgroup."""
        tree=dict(TREE,tree_cgroups=[cg],runner=None)
        return admission.evaluate([dict(w,tasks=mine),window(w['mono']+1)],w['mono']-0.5,w['mono']+1.5,tree)
    def test_noisegone01_a_task_reaped_between_its_state_read_and_the_pidfd_open_is_held_by_its_exit_record(self):
        # The S5b-4 sample: read R, then reaped before pidfd_open could open its pidfd (ESRCH): no exit record closed its
        # bracket and the task of a registered cgroup was unregistered load (lost=gone, comm '?').
        if not self.exit_records():self.skipTest('this kernel keeps no exit record of a reaped process (PIDFD_INFO_EXIT)')
        mine,w,cg=self.sample_reaping(self.after_state_read)
        self.assertEqual([(t['identity'],t.get('closing'),t.get('lost'),t['comm']) for t in mine],
                         [('held','exit',None,'?')],mine)
        v=self.verdict(mine,w,cg)
        self.assertEqual((v['status'],v['counts']['unregistered_workload']),('OK',0),v)
    def test_noisegone01_a_process_reaped_between_its_pidfd_open_and_its_binding_is_never_load(self):
        # Reaped after its pidfd was opened, before the start time read again could bind it: no state of it is read
        # after that (it was never seen runnable), so it is no observation at all, whatever the kernel keeps.
        mine,w,cg=self.sample_reaping(self.after_pidfd_open)
        self.assertEqual(mine,[],'a process reaped before its pidfd was bound had no state read')
        v=self.verdict(mine,w,cg)
        self.assertEqual((v['status'],v['counts']['unregistered_workload']),('OK',0),v)
    def test_noisegone01_the_pidfd_is_opened_and_bound_before_any_state_is_read(self):
        # The start time, a pidfd opened, the start time read again (bound), the cgroup, the states; then the closing
        # reads, and the pidfd closed before the next process is read.
        from unittest.mock import patch
        import contextlib
        cpus=set(range(os.cpu_count() or 1))
        for _ in range(50):
            child=self.busy();pid=child.pid;log=[];fds=set()
            real_open,real_close=os.pidfd_open,os.close
            def pidfd_open(p,*a,pid=pid,log=log,fds=fds):
                fd=real_open(p,*a)
                if p==pid:log.append('open');fds.add(fd)
                return fd
            def close(fd,log=log,fds=fds):
                if fd in fds:log.append('close');fds.discard(fd)
                return real_close(fd)
            anchors={}
            def named(name,real,pid=pid,log=log,anchors=anchors):
                def read(d,*a):
                    if anchors.get(d)==pid:log.append(name)
                    return real(d,*a)
                return read
            with contextlib.ExitStack() as stack:
                anchoring(stack,anchors)
                for target,name,fake in ((admission,'start_at',named('start',admission.start_at)),
                                         (admission,'cgroup_at',named('cgroup',admission.cgroup_at)),
                                         (admission,'stat_at',named('state',admission.stat_at)),
                                         (admission.os,'pidfd_open',pidfd_open),(admission.os,'close',close)):
                    stack.enter_context(patch.object(target,name,side_effect=fake))
                w=admission.sample(cpus,None,True)
            child.kill();child.wait()
            if any(t['pid']==pid for t in w['tasks']):break
        else:
            self.fail('the busy child was never read runnable')
        self.assertEqual(log,['start','open','start','cgroup']+['state']*log.count('state')+['cgroup','start','close'])
    def test_noisegone01_without_an_exit_record_a_task_reaped_after_its_state_read_stays_load(self):
        # Fail closed as before: a bound pidfd without an exit record (an older kernel) holds nothing.
        def no_record(child,reaped):
            return self.after_state_read(child,reaped)+[(admission,'exit_cgroup',lambda fd:None)]
        mine,w,cg=self.sample_reaping(no_record)
        self.assertEqual([(t['identity'],t.get('lost'),t.get('closing')) for t in mine],[('lost','gone',None)],mine)
        v=self.verdict(mine,w,cg)
        self.assertEqual((v['status'],v['lost']),('NOISE',{'gone':1}),v)
    def test_noisegone01_a_pidfd_not_bound_by_the_start_time_closes_no_bracket(self):
        # A pid that names another process once its pidfd was opened (its start time read again differs): that pidfd may
        # be another process's, so the exit record behind it closes nothing and the reaped task stays lost=gone.
        if not self.exit_records():self.skipTest('this kernel keeps no exit record: no pidfd could close the bracket')
        mine,w,cg=self.sample_reaping(self.reused)
        self.assertEqual([(t['identity'],t.get('lost'),t.get('closing')) for t in mine],[('lost','gone',None)],mine)
        v=self.verdict(mine,w,cg)
        self.assertEqual((v['status'],v['lost']),('NOISE',{'gone':1}),v)
    def test_noisegone01_every_pidfd_is_closed_before_the_next_process_is_read(self):
        # One pidfd per process per window, closed on every path before the next process is read: a process reaped after
        # its states, one whose pidfd is not bound, one gone right after its binding, every other process of this
        # machine, and a read that raises.
        def pidfds():
            out=0
            for n in os.listdir('/proc/self/fd'):
                try:out+='pidfd' in os.readlink(f'/proc/self/fd/{n}')
                except OSError:pass
            return out
        from unittest.mock import patch
        import contextlib
        for name,fakes_of in (('reaped after its states',self.after_state_read),('not bound',self.reused),
                              ('gone after its binding',self.after_binding)):
            with self.subTest(path=name):
                before=pidfds();held={'open':set(),'overlap':[],'opened':[]}
                mine,_,_=self.sample_reaping(fakes_of,held=held)
                if name=='gone after its binding':  # NG-R-151: no state of it read, so no observation of it
                    self.assertEqual(mine,[],'a process reaped right after its binding is no observation')
                self.assertGreater(len(held['opened']),1,held['opened'])
                self.assertEqual((held['open'],held['overlap'],pidfds()),(set(),[],before),held['opened'])
        child=self.busy();real=admission.cgroup_at;anchors={}
        def broken(d):
            if anchors.get(d)==child.pid:raise RuntimeError('a read that raises')
            return real(d)
        for name,fakes in (('every process',[]),('a read that raises',[(admission,'cgroup_at',broken)])):
            with self.subTest(path=name):
                before=pidfds();held={'open':set(),'overlap':[],'opened':[]}
                with contextlib.ExitStack() as stack:
                    anchoring(stack,anchors)
                    for target,attr,fake in fakes:stack.enter_context(patch.object(target,attr,side_effect=fake))
                    self.held_fds(stack,held)
                    try:admission.sample(set(range(os.cpu_count() or 1)),None,True)
                    except RuntimeError:self.assertTrue(fakes,'only the broken read raises')
                    else:self.assertFalse(fakes,'the broken read raised nothing')
                self.assertIn(child.pid,held['opened'])
                self.assertEqual((held['open'],held['overlap'],pidfds()),(set(),[],before),held['opened'])

class NoiseGone01Lead(unittest.TestCase):
    """Lead check of NOISE-GONE-01: lead mutant L1 (a failed pidfd_open, e.g. EMFILE, skips the process instead of
    reading it without a pidfd) passed the whole module, so its runnable load went uncounted (fail open) with no test
    failing. A busy child of this test whose pidfd cannot be opened is still read: its runnable task is an observation
    of its own cgroup, and alive through its closing reads its bracket holds without an exit record."""
    def test_noisegone01_lead_a_process_whose_pidfd_cannot_be_opened_is_still_an_observation(self):
        from unittest.mock import patch
        import errno
        child=NoiseGone01.busy(self);cg=proc.cgroup_of(child.pid)
        cpus=set(range(os.cpu_count() or 1));me=(os.getpid(),proc.start_time(os.getpid()))
        real=os.pidfd_open;refused=[]
        def pidfd_open(p,*a):
            if p==child.pid:
                refused.append(p);raise OSError(errno.EMFILE,'injected: no descriptor left')
            return real(p,*a)
        mine=[]
        for _ in range(50):
            with patch.object(admission.os,'pidfd_open',side_effect=pidfd_open):
                w=admission.sample(cpus,me,True)
            mine=[t for t in w['tasks'] if t['pid']==child.pid]
            if mine:break
        self.assertTrue(refused,'the child\'s pidfd_open was never reached')
        self.assertTrue(mine,'a process whose pidfd could not be opened was never an observation (fail open)')
        self.assertEqual({(t['identity'],t.get('lost'),t['cgroup']) for t in mine},{('held',None,cg)},mine)


class NoiseGone01Anchor(unittest.TestCase):
    """DC-NG-ANCHOR (NOISE-GONE-01 round 1: NG-R-100..104, NG-R-150, NG-R-151): the pidfd bound before the states named
    the process found at /proc/<pid>, but every later read of it went through the number, so after a reap and a reuse
    of the pid they answered the successor (a successor's runnable state closed by the bound process's exit record: OK;
    a registered task's closing start read from its successor: NOISE), and every OSError of the first reads was taken as
    'gone' (descriptor exhaustion silently dropped a runnable task). Every read of a sampled process now goes through
    its /proc directory, one classifier tells gone (ENOENT, ESRCH) from unreadable, and the directory, the pidfd and the
    task directory of one process are closed before the next process's directory is opened. Each test routes the
    sampler's reads through `reads`, by name (bcfcd1eb3's readers) or relative to the directory (the anchored readers,
    where they exist), so one test runs on both."""
    exit_records=C5Fix3.exit_records
    busy=NoiseGone01.busy
    reap=staticmethod(NoiseGone01.reap)
    verdict=staticmethod(NoiseGone01.verdict)
    @staticmethod
    def reads(stack,pids,on,opened=None,listing=None,in_proc=False):
        """Routes each read admission.sample makes of a process in `pids` to `on(pid, kind, read, how, *args)`: by name
        (`how` 'name': start_time, cgroup_of, stat_fields, comm_of, lineage and os.listdir of /proc/<pid>/task, the
        readers of bcfcd1eb3; also proc's own when `in_proc`) or relative to the process's /proc directory (`how`
        'anchor': DC-NG-ANCHOR's readers, where admission has them). `kind` is 'start', 'cgroup', 'tasks', 'state' (a
        task's stat, `args` its tid), 'comm' or 'lineage'; `read()` makes the real read. `opened(pid)` is called before
        the sampler opens the directory of a process in `pids`; `listing` replaces the /proc listing. Returns the
        anchors {directory descriptor: pid} the sampler opened."""
        from unittest.mock import patch
        anchors={}
        def by_name(kind,real):
            def read(p,*a):
                return on(p,kind,lambda:real(p,*a),'name',*a) if p in pids else real(p,*a)
            return read
        def anchored(kind,real):
            def read(d,*a):
                p=anchors.get(d)
                return on(p,kind,lambda:real(d,*a),'anchor',*a) if p in pids else real(d,*a)
            return read
        real_listdir=os.listdir
        def listdir(path='.'):
            if listing is not None and path=='/proc':return [str(p) for p in listing]
            for p in pids:
                if isinstance(path,str) and path==f'/proc/{p}/task':
                    return on(p,'tasks',lambda:real_listdir(path),'name')
            return real_listdir(path)
        names=(('start','start_time'),('cgroup','cgroup_of'),('state','stat_fields'),('comm','comm_of'),('lineage','lineage'))
        for target in (admission,proc) if in_proc else (admission,):
            for kind,name in names:
                if hasattr(target,name):
                    stack.enter_context(patch.object(target,name,side_effect=by_name(kind,getattr(target,name))))
        for kind,name in (('start','start_at'),('cgroup','cgroup_at'),('state','stat_at'),('comm','comm_at'),
                          ('lineage','lineage_at'),('tasks','tasks_at')):
            if hasattr(admission,name):
                stack.enter_context(patch.object(admission,name,side_effect=anchored(kind,getattr(admission,name))))
        if hasattr(admission,'proc_dir'):
            import contextlib
            real_dir=admission.proc_dir
            @contextlib.contextmanager
            def proc_dir(p):
                if p in pids and opened:opened(p)
                with real_dir(p) as d:
                    anchors[d]=p
                    yield d
            stack.enter_context(patch.object(admission,'proc_dir',side_effect=proc_dir))
        elif opened:  # bcfcd1eb3 opens no directory: its first read of the process stands for it
            first=set()
            inner=on
            def on(p,kind,read,how,*a):
                if p not in first:first.add(p);opened(p)
                return inner(p,kind,read,how,*a)
        stack.enter_context(patch.object(admission.os,'listdir',side_effect=listdir))
        return anchors
    def sample(self,pids,on,runner=True,**kw):
        """admission.sample over every CPU with the reads of `pids` routed to `on` (`reads`); this process the runner."""
        from unittest.mock import patch
        import contextlib
        cpus=set(range(os.cpu_count() or 1));me=(os.getpid(),proc.start_time(os.getpid())) if runner else None
        with contextlib.ExitStack() as stack:
            for target,name,fake in kw.pop('fakes',()):stack.enter_context(patch.object(target,name,side_effect=fake))
            self.reads(stack,pids,on,**kw)
            return admission.sample(cpus,me,True)
    @staticmethod
    def dressed(state,start,cpu=0):
        """A stat of this (user) process dressed as another one's task: `state`, start time `start`, last CPU `cpu`."""
        f=list(proc.stat_fields(os.getpid()));f[0]=state;f[19]=start;f[36]=str(cpu)
        return f
    @staticmethod
    def runnable(out,cpus):
        return out[0]=='R' and int(out[36]) in cpus
    def test_noisegone01_a_successor_at_the_pid_is_never_read_for_the_bound_process(self):
        # NG-R-100 critical (= NG-R-150): the child is bound, its cgroup and task list read; reaped, its pid then names
        # an unregistered runnable successor Y (another start and cgroup) to every read by name, Y gone before the
        # closing reads. bcfcd1eb3 read Y's state by the number and closed it on the child's exit record: held/exit,
        # Y's start, OK. Through the child's directory no read answers Y.
        import errno
        for _ in range(20):
            child=self.busy();pid=child.pid;cg=proc.cgroup_of(pid);start=proc.start_time(pid)
            ystart=str(int(start)+7);ycg=cg.rsplit('/',1)[0]+'/ng-r-100-y.scope';phase=['X']
            def on(p,kind,read,how,*a,child=child,ystart=ystart,ycg=ycg,phase=phase):
                if how=='anchor' or phase[0]=='X':
                    out=read()
                    if kind=='tasks' and phase[0]=='X':self.reap(child,[]);phase[0]='Y'
                    return out
                if phase[0]=='gone':  # Y ended too: each reader's answer for a process gone
                    if kind=='cgroup':return ''
                    if kind=='lineage':return None
                    raise ProcessLookupError(errno.ESRCH,'No such process')
                if kind=='start':return ystart
                if kind=='cgroup':return ycg
                if kind=='tasks':return [str(p)]
                if kind=='comm':return 'ng-r-100-y'
                if kind=='lineage':return None
                if not a:return self.dressed('R',ystart)  # proc's own stat read of the process (start_time)
                phase[0]='gone'  # Y read runnable once, then gone before the closing reads
                return self.dressed('R',ystart)
            w=self.sample({pid},on,in_proc=True,listing=[pid])  # another process may have started at ystart (FLAKE-112)
            if phase[0]!='X':break
        else:
            self.fail('the child\'s task list was never read')
        self.assertEqual([t for t in w['tasks'] if t['start']==ystart],[],'an observation carries the successor\'s start')
        self.assertEqual([t for t in w['tasks'] if t['pid']==pid and t.get('closing')=='exit'],[],
                         'the child\'s exit record closed a bracket after its reap')
    def test_noisegone01_a_registered_task_reaped_and_its_pid_reused_is_held_by_its_exit_record(self):
        # NG-R-102 high: the child of a registered cgroup is read runnable and reaped right after; its pid then names a
        # live successor in the same cgroup with another start to every read by name. bcfcd1eb3's closing start read
        # answered the successor: lost=changed, NOISE. Through the directory the closing reads find it reaped and its
        # exit record closes the bracket.
        if not self.exit_records():self.skipTest('this kernel keeps no exit record of a reaped process (PIDFD_INFO_EXIT)')
        cpus=set(range(os.cpu_count() or 1))
        for _ in range(50):
            child=self.busy();pid=child.pid;cg=proc.cgroup_of(pid);ystart=str(int(proc.start_time(pid))+7);phase=['X']
            def on(p,kind,read,how,*a,child=child,cg=cg,ystart=ystart,phase=phase):
                if how=='anchor' or phase[0]=='X':
                    out=read()
                    if kind=='state' and phase[0]=='X' and a and a[0]==p and self.runnable(out,cpus):
                        self.reap(child,[]);phase[0]='Y'
                    return out
                if kind=='start':return ystart
                if kind=='cgroup':return cg
                if kind=='tasks':return [str(p)]
                if kind=='comm':return 'ng-r-102-y'
                if kind=='lineage':return None  # its stat answers another start than the one asked for
                return self.dressed('S',ystart)
            w=self.sample({pid},on)
            if phase[0]=='Y':break
            child.kill();child.wait()
        else:
            self.fail('the busy child was never read runnable')
        mine=[t for t in w['tasks'] if t['pid']==pid]
        self.assertEqual([(t['identity'],t.get('closing'),t.get('lost')) for t in mine],[('held','exit',None)],mine)
        v=self.verdict(mine,w,cg)
        self.assertEqual((v['status'],v['counts']['unregistered_workload']),('OK',0),v)
    @staticmethod
    def pidfds_of(pid,held):
        """Fakes of os.pidfd_open and os.close keeping `held` the pidfds of `pid` open now."""
        real_open,real_close=os.pidfd_open,os.close
        def pidfd_open(p,*a):
            fd=real_open(p,*a)
            if p==pid:held.add(fd)
            return fd
        def close(fd):
            held.discard(fd);return real_close(fd)
        return [(admission.os,'pidfd_open',pidfd_open),(admission.os,'close',close)]
    def test_noisegone01_an_unreadable_binding_read_closes_the_pidfd_before_the_next_read(self):
        # NG-R-101 high (R3a): the binding read fails EMFILE. bcfcd1eb3 passed None on but kept the pidfd open through
        # every later read of the process. The pidfd is closed before the next read, and the busy child is still an
        # observation, unbound: alive through its closing reads its bracket holds.
        import errno
        for _ in range(50):
            child=self.busy();pid=child.pid;held=set();late=[];starts=[0]
            def on(p,kind,read,how,*a,held=held,late=late,starts=starts):
                if starts[0]>=2 and held:late.append(kind)
                if kind=='start':
                    starts[0]+=1
                    if starts[0]==2:raise OSError(errno.EMFILE,'injected: no descriptor left')
                return read()
            w=self.sample({pid},on,fakes=self.pidfds_of(pid,held))
            mine=[t for t in w['tasks'] if t['pid']==pid]
            self.assertGreaterEqual(starts[0],2,'the binding read was never reached')
            self.assertEqual(late,[],'reads of the process made while its unbound pidfd was open')
            if mine:break
            child.kill();child.wait()
        else:
            self.fail('the busy child was never read runnable')
        self.assertEqual({(t['identity'],t.get('lost'),t.get('closing')) for t in mine},{('held',None,None)},mine)
    def test_noisegone01_an_unreadable_cgroup_or_task_list_is_one_unreadable_observation(self):
        # NG-R-101 high (R3b): EMFILE on the first cgroup read, then on the task-list read. bcfcd1eb3 took any OSError
        # there as 'gone' and dropped the process (fail open): one observation lost=unreadable each, NOISE.
        import errno
        for kind in ('cgroup','tasks'):
            with self.subTest(read=kind):
                child=self.busy();pid=child.pid;cg=proc.cgroup_of(pid);hit=[]
                def on(p,k,read,how,*a,kind=kind,hit=hit):
                    if k==kind and not hit:
                        hit.append(k);raise OSError(errno.EMFILE,'injected: no descriptor left')
                    return read()
                w=self.sample({pid},on)
                self.assertEqual(hit,[kind],'the read was never reached')
                mine=[t for t in w['tasks'] if t['pid']==pid]
                self.assertEqual([(t['identity'],t.get('lost')) for t in mine],[('lost','unreadable')],mine)
                v=self.verdict(mine,w,cg)
                self.assertEqual((v['status'],v['lost']),('NOISE',{'unreadable':1}),v)
    @staticmethod
    def open_fds():
        """The descriptors open in this process now, from /proc/self/fd (the listing's own one excluded: closed by the
        time it is checked)."""
        out=set()
        for n in os.listdir('/proc/self/fd'):
            try:fcntl.fcntl(int(n),fcntl.F_GETFD)
            except OSError:continue
            out.add(int(n))
        return out
    def test_noisegone01_descriptor_exhaustion_never_hides_a_busy_process(self):
        # NG-R-101 high (R3c, the reviewer's fd.py): this test lowers its own RLIMIT_NOFILE soft limit so that exactly k
        # descriptors are free when sample() starts, the /proc listing narrowed to a busy child. With k=1 bcfcd1eb3's
        # pidfd took the last one, the binding and cgroup reads failed EMFILE and the child vanished (OK). The child is
        # counted for every k: an observation, NOISE.
        import resource
        from unittest.mock import patch
        child=self.busy();pid=child.pid;cpus=set(range(os.cpu_count() or 1));real=os.listdir
        def listdir(path='.'):
            return [str(pid)] if path=='/proc' else real(path)
        for k in (1,2,3):
            with self.subTest(free=k):
                prior=resource.getrlimit(resource.RLIMIT_NOFILE)
                with patch.object(admission.os,'listdir',side_effect=listdir):
                    used=self.open_fds()
                    limit=[n for n in range(max(used)+k+2) if n not in used][k-1]+1
                    self.assertEqual(len([n for n in range(limit) if n not in used]),k)
                    try:
                        resource.setrlimit(resource.RLIMIT_NOFILE,(limit,prior[1]))
                        w=admission.sample(cpus,None,True)
                    finally:
                        resource.setrlimit(resource.RLIMIT_NOFILE,prior)
                self.assertEqual(self.open_fds(),used,'a descriptor of the sample stayed open')
                mine=[t for t in w['tasks'] if t['pid']==pid]
                self.assertTrue(mine,f'the busy child was silently absent with {k} descriptor(s) free')
                v=admission.evaluate([dict(w,tasks=mine),window(w['mono']+1)],w['mono']-0.5,w['mono']+1.5,{})
                self.assertEqual(v['status'],'NOISE',v)
    def failed_open_then_reaped(self,fakes=()):
        """sample() with the child's pidfd_open failing EMFILE, the child read runnable and reaped right after its state
        read: the child's tasks, the window and its cgroup."""
        import errno
        cpus=set(range(os.cpu_count() or 1));real=os.pidfd_open
        for _ in range(50):
            child=self.busy();pid=child.pid;cg=proc.cgroup_of(pid);reaped=[]
            def pidfd_open(p,*a,pid=pid):
                if p==pid:raise OSError(errno.EMFILE,'injected: no descriptor left')
                return real(p,*a)
            def on(p,kind,read,how,*a,child=child,reaped=reaped):
                out=read()
                if kind=='state' and not reaped and a and a[0]==p and self.runnable(out,cpus):self.reap(child,reaped)
                return out
            # Only the child is sampled: another process reaped meanwhile asks its own exit record (FLAKE-119).
            w=self.sample({pid},on,fakes=[(admission.os,'pidfd_open',pidfd_open),*fakes],listing=[pid])
            if reaped:return [t for t in w['tasks'] if t['pid']==pid],w,cg
            child.kill();child.wait()
        self.fail('the busy child was never read runnable')
    def test_noisegone01_without_a_pidfd_a_task_reaped_after_its_state_read_asks_no_exit_record(self):
        # NG-R-103 high (R4): STOP-1's adaptation called closing_reads(..., None) directly, so a sampler passing a
        # descriptor (fd 0, Codex's MD) after a failed pidfd_open went unseen. Through sample(): pidfd_open fails, the
        # child is read runnable and reaped before its closing reads: no exit record is asked for, lost=gone.
        asked=[]
        def exit_cgroup(fd):
            asked.append(fd);raise AssertionError(f'no pidfd to ask, asked {fd}')
        mine,w,cg=self.failed_open_then_reaped([(admission,'exit_cgroup',exit_cgroup)])
        self.assertEqual(asked,[],'an exit record was asked for without a pidfd')
        self.assertEqual([(t['identity'],t.get('lost'),t.get('closing')) for t in mine],[('lost','gone',None)],mine)
    def test_noisegone01_a_failed_pidfd_open_then_a_reap_is_lost_gone_not_unreadable(self):
        # NG-R-151 low (R6, agy's probe P4): EMFILE on pidfd_open, the child reaped after its state read: its closing
        # reads find it gone (not unreadable) and no exit record without a pidfd: lost=gone, NOISE.
        mine,w,cg=self.failed_open_then_reaped()
        self.assertEqual([(t['identity'],t.get('lost')) for t in mine],[('lost','gone')],mine)
        v=self.verdict(mine,w,cg)
        self.assertEqual((v['status'],v['lost']),('NOISE',{'gone':1}),v)
    def test_noisegone01_the_first_process_descriptors_are_closed_before_the_second_directory_is_opened(self):
        # NG-R-104 high (R5): the test of bcfcd1eb3 checked only at the next pidfd_open, so Codex's MC (the close
        # delayed past the next process's first start read) passed. The /proc listing is two processes in a fixed
        # order: when the second one's directory is opened (bcfcd1eb3: its first read), no descriptor opened for the
        # first (directory, pidfd, a task directory, a file below it) is open, on each path through the first.
        import errno
        from unittest.mock import patch
        import contextlib
        a,b=(subprocess.Popen(['sleep','30']) for _ in range(2))
        for c in (a,b):self.addCleanup(lambda c=c:c.poll() is None and (c.kill(),c.wait()))
        def failing(kind,nth=1,exc=None):
            seen=[0]
            def on(p,k,read,how,*args):
                if p==a.pid and k==kind:
                    seen[0]+=1
                    if seen[0]==nth:raise exc or OSError(errno.EMFILE,'injected: no descriptor left')
                return read()
            return on
        paths={'alive':lambda p,k,read,how,*args:read(),'binding read unreadable':failing('start',2),
               'cgroup unreadable':failing('cgroup'),'task list unreadable':failing('tasks'),
               'state read gone':failing('state',exc=ProcessLookupError(errno.ESRCH,'No such process')),
               'a read that raises':failing('cgroup',exc=RuntimeError('a read that raises'))}
        for name,on in paths.items():
            with self.subTest(path=name):
                mine,dirs,at_second=set(),set(),[]
                real_pidfd,real_open,real_close=os.pidfd_open,os.open,os.close
                def pidfd_open(p,*args):
                    fd=real_pidfd(p,*args)
                    if p==a.pid:mine.add(fd)
                    return fd
                def os_open(path,flags,mode=0o777,*,dir_fd=None):
                    fd=real_open(path,flags,mode,dir_fd=dir_fd)
                    if (dir_fd is None and os.fspath(path)==f'/proc/{a.pid}') or (dir_fd is not None and dir_fd in dirs):
                        mine.add(fd)
                        if dir_fd is None or flags&os.O_DIRECTORY:dirs.add(fd)
                    return fd
                def close(fd):
                    mine.discard(fd);dirs.discard(fd);return real_close(fd)
                def second(p):
                    if p==b.pid:at_second.append(sorted(mine))
                with contextlib.ExitStack() as stack:
                    for target,attr,fake in ((admission.os,'pidfd_open',pidfd_open),(admission.os,'open',os_open),
                                             (admission.os,'close',close)):
                        stack.enter_context(patch.object(target,attr,side_effect=fake))
                    self.reads(stack,{a.pid,b.pid},on,opened=second,listing=[a.pid,b.pid])
                    try:admission.sample(set(range(os.cpu_count() or 1)),None,True)
                    except RuntimeError:self.assertEqual(name,'a read that raises')
                    else:self.assertNotEqual(name,'a read that raises','the broken read raised nothing')
                if name!='a read that raises':
                    self.assertEqual(at_second,[[]],'descriptors of the first process open at the second one')
                self.assertEqual(mine,set(),'descriptors of the first process left open')
    def test_noisegone01_no_read_of_a_sampled_process_is_made_by_name(self):
        # R7a (DC-NG-ANCHOR A1): during sample() of a busy child, every open, listing or stat by name of a path below
        # /proc/<child>/ (builtins.open, io.open, os.open without dir_fd, os.listdir, os.scandir, os.stat, pathlib
        # reads, which go through io.open) is recorded: only the open of the directory itself is allowed.
        import builtins, io
        from unittest.mock import patch
        import contextlib
        child=self.busy();pid=child.pid;below=f'/proc/{pid}/';cpus=set(range(os.cpu_count() or 1))
        me=(os.getpid(),proc.start_time(os.getpid()))
        for _ in range(50):
            named=[]
            def spy(name,real):
                def call(path,*a,**k):
                    if k.get('dir_fd') is None and isinstance(path,(str,bytes,os.PathLike)):
                        p=os.fsdecode(path)
                        if p.startswith(below):named.append((name,p))
                    return real(path,*a,**k)
                return call
            with contextlib.ExitStack() as stack:
                for target,attr in ((builtins,'open'),(io,'open'),(os,'open'),(os,'listdir'),(os,'scandir'),(os,'stat'),
                                    (os,'lstat')):
                    stack.enter_context(patch.object(target,attr,side_effect=spy(f'{target.__name__}.{attr}',getattr(target,attr))))
                w=admission.sample(cpus,me,True)
            if any(t['pid']==pid for t in w['tasks']):break
        else:
            self.fail('the busy child was never read runnable')
        self.assertEqual(named,[],'reads of the sampled process by name')
    def test_noisegone01_every_anchored_read_of_a_reaped_process_is_gone(self):
        # R7b (DC-NG-ANCHOR kernel facts, the lead's probe_anchor.log): the directory of a child with two threads,
        # opened while it ran; once the child is reaped each read the sampler makes relative to it fails, and the
        # classifier calls it gone (ESRCH), never unreadable.
        code='import threading,time\nthreading.Thread(target=time.sleep,args=(60,),daemon=True).start()\ntime.sleep(60)'
        child=subprocess.Popen([sys.executable,'-c',code]);self.addCleanup(lambda:child.poll() is None and (child.kill(),child.wait()))
        wait_for(lambda:len(os.listdir(f'/proc/{child.pid}/task'))==2,10,'the child runs two threads')
        d=held_dir(self,child.pid)
        start=proc.start_at(d);tids=proc.tasks_at(d)
        self.assertEqual(sorted(tids),sorted(int(t) for t in os.listdir(f'/proc/{child.pid}/task')))
        self.assertTrue(admission.bound(d,start))
        child.kill();child.wait()
        reads={'start':lambda:proc.start_at(d),'stat':lambda:proc.stat_at(d),'cgroup':lambda:proc.cgroup_at(d),
               'tasks':lambda:proc.tasks_at(d),'comm':lambda:proc.comm_at(d),'binding':lambda:admission.bound(d,start),
               **{f'task {t} stat':lambda t=t:proc.stat_at(d,t) for t in tids},
               **{f'task {t} comm':lambda t=t:proc.comm_at(d,t) for t in tids}}
        for name,read in reads.items():
            with self.subTest(read=name):
                with self.assertRaises(OSError) as caught:read()
                self.assertEqual(admission.unread(caught.exception),'gone',caught.exception)
        self.assertIsNone(proc.lineage_at(d,start),'a reaped process has no ancestry')
    def test_noisegone01_a_main_thread_read_with_another_start_is_lost_changed(self):
        # R8 (DC-NG-ANCHOR A4, a guard): the main thread's stat (tid == pid) carries the process's start; read with
        # another one (injected at the state reader) its observation is lost=changed, never held.
        cpus=set(range(os.cpu_count() or 1))
        for _ in range(50):
            child=self.busy();pid=child.pid;cg=proc.cgroup_of(pid)
            def on(p,kind,read,how,*a):
                out=read()
                if kind=='state' and a and a[0]==p:out=list(out);out[19]=str(int(out[19])+1)
                return out
            w=self.sample({pid},on)
            mine=[t for t in w['tasks'] if t['pid']==pid and t['tid']==pid]
            if mine:break
            child.kill();child.wait()
        else:
            self.fail('the busy child was never read runnable')
        self.assertEqual([(t['identity'],t.get('lost')) for t in mine],[('lost','changed')],mine)
        v=self.verdict(mine,w,cg)
        self.assertEqual((v['status'],v['lost']),('NOISE',{'changed':1}),v)
    def test_noisegone01_the_errno_classifier(self):
        # R9 (DC-NG-ANCHOR A3): one classifier for every anchored read: ENOENT and ESRCH are gone; any other OSError and
        # a stat that does not parse are unreadable, never gone.
        import errno
        from unittest.mock import patch
        for code in (errno.ENOENT,errno.ESRCH):
            with self.subTest(errno=errno.errorcode[code]):
                self.assertEqual(admission.unread(OSError(code,os.strerror(code))),'gone')
        for code in (errno.EMFILE,errno.ENFILE,errno.ENOMEM,errno.EACCES,errno.EIO):
            with self.subTest(errno=errno.errorcode[code]):
                self.assertEqual(admission.unread(OSError(code,os.strerror(code))),'unreadable')
        d=held_dir(self,os.getpid())
        for name,raw in (('no command name',b'1 S 0 0'),('not ASCII',b'1 (x) \xff R'),('too short',b'1 (x) R 0')):
            with self.subTest(stat=name):
                with patch.object(proc,'read_at',return_value=raw):
                    with self.assertRaises((ValueError,IndexError)) as caught:proc.start_at(d)
                self.assertEqual(admission.unread(caught.exception),'unreadable')


class NoiseGone01Lead2(unittest.TestCase):
    """Lead check 2 of DC-NG-ANCHOR (A4: an unreadable read is one observation lost 'unreadable', fail closed, and a
    closing read that is unreadable asks no exit record): lead mutants L2 (an unreadable closing read goes to the exit
    record, read 'gone'), L3 (an unreadable task state is skipped) and L4 (an unreadable process directory is skipped)
    each passed the whole module. Each cell routes the sampler's anchored reads of a busy child of this test through
    NoiseGone01Anchor's `reads` and injects the fault into one read."""
    busy=NoiseGone01.busy
    reads=staticmethod(NoiseGone01Anchor.reads)
    sample=NoiseGone01Anchor.sample
    verdict=staticmethod(NoiseGone01.verdict)
    def test_noisegone01_lead_an_unreadable_closing_read_is_lost_unreadable_and_asks_no_exit_record(self):
        # L2: the closing cgroup read (the second cgroup read) or the closing start read (the third start read: the
        # first, the binding, the closing) fails EIO while the child is alive and its pidfd bound.
        import errno
        for kind,nth in (('cgroup',2),('start',3)):
            with self.subTest(read=kind):
                for _ in range(50):
                    child=self.busy();pid=child.pid;cg=proc.cgroup_of(pid);count=[0];asked=[]
                    def on(p,k,read,how,*a,kind=kind,nth=nth,count=count):
                        if k==kind:
                            count[0]+=1
                            if count[0]==nth:raise OSError(errno.EIO,'injected: unreadable')
                        return read()
                    real_exit=admission.exit_cgroup
                    def exit_cgroup(fd,asked=asked,real_exit=real_exit):
                        asked.append(fd);return real_exit(fd)
                    # Only the child is sampled: another process reaped meanwhile asks its own (FLAKE-119).
                    w=self.sample({pid},on,fakes=[(admission,'exit_cgroup',exit_cgroup)],listing=[pid])
                    mine=[t for t in w['tasks'] if t['pid']==pid]
                    if mine and count[0]>=nth:break
                    child.kill();child.wait()
                else:
                    self.fail('the busy child was never read runnable through its closing reads')
                self.assertEqual(asked,[],'an exit record was asked after an unreadable closing read')
                self.assertEqual({(t['identity'],t.get('lost'),t.get('closing')) for t in mine},
                                 {('lost','unreadable',None)},mine)
                v=self.verdict(mine,w,cg)
                self.assertEqual((v['status'],v['lost']),('NOISE',{'unreadable':len(mine)}),v)
    def test_noisegone01_lead_an_unreadable_task_state_is_one_unreadable_observation_of_that_task(self):
        # L3: the child's (only) task state read fails EIO: one observation of that task lost 'unreadable', never a
        # skipped task; a task state read gone (ENOENT: the thread exited) is skipped.
        import errno
        for code,expect in ((errno.EIO,'unreadable'),(errno.ENOENT,None)):
            with self.subTest(errno=errno.errorcode[code]):
                child=self.busy();pid=child.pid;cg=proc.cgroup_of(pid);hit=[]
                def on(p,k,read,how,*a,code=code,hit=hit):
                    if k=='state' and not hit:
                        hit.append(a);raise OSError(code,'injected')
                    return read()
                w=self.sample({pid},on)
                self.assertEqual(hit,[(pid,)],'the task state read was never reached')
                mine=[t for t in w['tasks'] if t['pid']==pid]
                if expect is None:
                    self.assertEqual(mine,[],'a task gone at its state read is an observation')
                    continue
                self.assertEqual([(t['identity'],t.get('lost'),t['tid'],t['cgroup']) for t in mine],
                                 [('lost','unreadable',pid,cg)],mine)
                v=self.verdict(mine,w,cg)
                self.assertEqual((v['status'],v['lost']),('NOISE',{'unreadable':1}),v)
    def test_noisegone01_lead_an_unreadable_process_directory_is_one_unreadable_observation(self):
        # L4: opening /proc/<pid> fails EMFILE: one observation lost 'unreadable' (the process may run); ENOENT and
        # ESRCH (gone before its directory opened) are no observation.
        import errno
        for code,expect in ((errno.EMFILE,[('lost','unreadable')]),(errno.ENOENT,[]),(errno.ESRCH,[])):
            with self.subTest(errno=errno.errorcode[code]):
                child=self.busy();pid=child.pid;cg=proc.cgroup_of(pid);tried=[]
                def opened(p,code=code,tried=tried):
                    tried.append(p);raise OSError(code,'injected')
                w=self.sample({pid},lambda p,k,read,how,*a:read(),opened=opened)
                self.assertEqual(tried,[pid],'the directory open was never reached')
                mine=[t for t in w['tasks'] if t['pid']==pid]
                self.assertEqual([(t['identity'],t.get('lost')) for t in mine],expect,mine)
                if expect:
                    v=self.verdict(mine,w,cg)
                    self.assertEqual((v['status'],v['lost']),('NOISE',{'unreadable':1}),v)


class C5Fix3UserManager(unittest.TestCase):
    """Lead decision 2026-12-05 (C5-FIX3, option (ii)): m4_reference.declared_cgroups may name the user manager's own
    init.scope (user@UID.service/init.scope, CR-028 section 5.1's measurement/system-necessary service, declared item
    by item). It is admitted only for user@UID.service's MainPID, bound at admission by (MainPID, start time,
    InvocationID, the manager's Version, comm, cmdline), read in a bracket (the managers, /proc, the managers again):
    any other process in init.scope stays load, and a change of the binding at cleanup voids the run. The exe is not
    part of it: the manager holds CAP_WAKE_ALARM, so /proc/<pid>/exe is refused to its own user (ptrace read check).
    Tests through seams only: no manager is asked here."""
    UID=os.getuid()
    UNIT=f'user@{UID}.service'
    MANAGER=f'/user.slice/user-{UID}.slice/user@{UID}.service'
    SCOPE=MANAGER+'/init.scope'
    def answers(self,*changes,now=None):
        """A manager_answer stand-in: the first answer (the admission's, with `now` applied: the managers' state at a
        later reading), then each of `changes` applied to it in turn (the last repeats); records the units asked."""
        base={'MainPID':'981','InvocationID':'inv-a','ControlGroup':self.MANAGER,'Version':'259.9-0ubuntu0.1',**(now or {})}
        seq=[base]+[dict(base,**c) for c in changes];asked=[]
        def answer(unit):
            asked.append(unit);return dict(seq[min(len(asked)-1,len(seq)-1)])
        return answer,asked
    def process(self,**changes):
        seen={'start':'523','cgroup':self.SCOPE,'comm':'systemd','cmdline':['/usr/lib/systemd/systemd','--user','']}
        seen.update(changes)
        return lambda pid:dict(seen) if pid==981 else (_ for _ in ()).throw(admission.DeclaredError(f'no {pid}'))
    def bound(self):
        answer,_=self.answers()
        return admission.bind_manager(self.SCOPE,answer=answer,process=self.process())
    def test_c5fix3_um_the_declared_init_scope_is_bound_to_the_managers_main_process_at_admission(self):
        answer,asked=self.answers()
        b=admission.bind_manager(self.SCOPE,answer=answer,process=self.process())
        self.assertEqual(b,{'cgroup':self.SCOPE,'unit':self.UNIT,'pid':981,'start':'523','invocation_id':'inv-a',
                            'version':'259.9-0ubuntu0.1','comm':'systemd',
                            'cmdline':['/usr/lib/systemd/systemd','--user','']})
        self.assertEqual(asked,[self.UNIT,self.UNIT],'the managers are asked before and after the process reads')
        self.assertEqual(admission.bind_declared(['/system.slice/systemd-journald.service',self.SCOPE],
                                                 answer=answer,process=self.process()),{self.SCOPE:b})
        self.assertEqual(admission.bind_declared(['/system.slice/systemd-journald.service']),{},
                         'nothing to bind: no manager is asked')
        def unreadable(pid):raise admission.DeclaredError(f'the user manager process {pid} cannot be read')
        refused={'no MainPID':(self.answers(now={'MainPID':'0'})[0],self.process()),
                 'MainPID changed while read':(self.answers({'MainPID':'982'})[0],self.process()),
                 'InvocationID changed while read':(self.answers({'InvocationID':'inv-b'})[0],self.process()),
                 'Version changed while read':(self.answers({'Version':'260'})[0],self.process()),
                 'no InvocationID':(self.answers(now={'InvocationID':''})[0],self.process()),
                 'no Version':(self.answers(now={'Version':''})[0],self.process()),
                 'another ControlGroup':(self.answers(now={'ControlGroup':'/user.slice/x.service'})[0],self.process()),
                 'MainPID outside init.scope':(self.answers()[0],self.process(cgroup=self.MANAGER+'/app.slice/a.service')),
                 'process unreadable':(self.answers()[0],unreadable)}
        for why,(answer,process) in refused.items():
            with self.subTest(why=why):
                with self.assertRaises(admission.DeclaredError):
                    admission.bind_manager(self.SCOPE,answer=answer,process=process)
        other=f'/user.slice/user-{self.UID+1}.slice/user@{self.UID+1}.service/init.scope'
        answer,asked=self.answers()
        with self.assertRaises(admission.DeclaredError):admission.bind_manager(other,answer=answer,process=self.process())
        self.assertEqual(asked,[],'another user\'s manager: its Version is not readable here, nothing asked')
        with self.assertRaises(admission.DeclaredError):
            admission.bind_manager(self.MANAGER+'/app.slice/a.service',answer=answer,process=self.process())
    def test_c5fix3_um_only_the_bound_main_process_in_init_scope_is_declared(self):
        b=self.bound();tree=dict(TREE,declared_cgroups=[self.SCOPE,*TREE['declared_cgroups']],
                                 declared_bindings={self.SCOPE:b})
        main={'pid':981,'tid':981,'start':'523','process_start':'523','comm':'systemd','cgroup':self.SCOPE,
              'kthread':False,'runner_descendant':False,'runner_child':False,'identity':'held'}
        self.assertEqual(admission.classify(main,tree),'declared')
        self.assertEqual(admission.classify(dict(main,tid=990,start='600'),tree),'declared','a thread of the manager')
        for why,task in (('(sd-pam), another process in init.scope',dict(main,pid=982,tid=982,comm='(sd-pam)')),
                         ('the pid with another start time',dict(main,process_start='524')),
                         ('no process start read',{k:v for k,v in main.items() if k!='process_start'}),
                         ('the main pid with its bracket lost',dict(main,identity='lost',lost='changed'))):
            with self.subTest(why=why):
                self.assertEqual(admission.classify(task,tree),'unregistered')
        self.assertEqual(admission.classify(main,dict(tree,declared_bindings={})),'unregistered',
                         'a declared manager scope without its binding admits nobody')
        self.assertEqual(admission.classify(JOURNAL,tree),'declared','another declared service as before')
        # The sampler reads the process start of a task in a user manager's init.scope (a thread's own start differs).
        from unittest.mock import patch
        pid=os.getpid();start=proc.start_time(pid);w=window(1.0)
        with proc.proc_dir(pid) as d:
            with patch.object(admission,'cgroup_at',return_value=self.SCOPE),patch.object(admission,'idents',return_value={}):
                admission.observe(w,d,pid,start,self.SCOPE,{},[(pid,proc.stat_fields(pid,pid))],None,None)
        self.assertEqual(w['tasks'][0]['process_start'],start,w)
    def test_c5fix3_um_a_change_of_the_binding_at_cleanup_voids_the_run(self):
        b=self.bound()
        answer,_=self.answers()
        self.assertEqual(admission.rebind({self.SCOPE:b},answer=answer,process=self.process()),[])
        for why,answer,process in (('MainPID',self.answers(now={'MainPID':'1981'})[0],
                                    lambda pid:dict(self.process()(981),start='9000')),
                                   ('InvocationID',self.answers(now={'InvocationID':'inv-b'})[0],self.process()),
                                   ('Version',self.answers(now={'Version':'260'})[0],self.process()),
                                   ('changed while read',self.answers({'InvocationID':'inv-b'})[0],self.process()),
                                   ('start',self.answers()[0],self.process(start='524')),
                                   ('comm',self.answers()[0],self.process(comm='systemd-x')),
                                   ('cmdline',self.answers()[0],self.process(cmdline=['/x'])),
                                   ('unreadable',(lambda unit:(_ for _ in ()).throw(admission.DeclaredError('bus gone'))),
                                    self.process())):
            with self.subTest(changed=why):
                changes=admission.rebind({self.SCOPE:b},answer=answer,process=process)
                self.assertTrue(changes,why)
                v=admission.evaluate([window(1.0),window(2.0)],0.5,2.5,dict(TREE,declared_changes=changes))
                self.assertEqual((v['status'],v['classes']),('NOISE',['declared_identity_changed']),v)
        self.assertEqual(admission.rebind({}),[],'nothing bound: no manager is asked')
    def test_c5fix3_um_the_guardian_reads_the_binding_again_at_cleanup(self):
        import guardian
        from unittest.mock import patch
        b=self.bound()
        for changed,status in ((None,'OK'),({'InvocationID':'inv-b'},'NOISE'),({'MainPID':'0'},'NOISE')):
            with self.subTest(changed=changed):
                d=tmpdir(self);g=guardian.Guardian(d,d/'g.sock')
                g.hello={'deadlines':{'proof_s':0.2,'cleanup_mono':time.monotonic()+60},'declared_cgroups':[self.SCOPE],
                         'declared_bindings':{self.SCOPE:b},'runner':{'pid':1,'start':'1'}}
                class M:
                    scopes=[];cgroups=[];units=[]
                    def cleanup(self,deadline):return {'ok':True,'problems':[],'steps':{}}
                    def describe(self):return {}
                g.manifest=M();g.sample_start=time.monotonic()
                answer,asked=self.answers(now=changed)
                with patch.object(admission,'manager_answer',side_effect=answer), \
                     patch.object(admission,'manager_process',side_effect=self.process()):
                    g.start_cleanup('normal')
                self.assertEqual(asked[:1],[self.UNIT])
                self.assertEqual(g.final_verdict['status'],status,g.final_verdict)
                if changed:self.assertEqual(g.final_verdict['classes'],['declared_identity_changed'])
    def test_c5fix3_um_the_wrappers_own_cleanup_judges_with_the_binding(self):
        import wrapper
        from unittest.mock import patch
        b=self.bound();state=tmpdir(self)/'guardian';state.mkdir()
        hello={'op':'hello','cpus':[0],'declared_cgroups':[self.SCOPE],'declared_bindings':{self.SCOPE:b}}
        main={'pid':981,'tid':981,'start':'523','process_start':'523','comm':'systemd','cgroup':self.SCOPE,
              'kthread':False,'runner_descendant':False,'runner_child':False,'identity':'held'}
        for task,changed,status in ((main,None,'OK'),(dict(main,pid=982,comm='(sd-pam)'),None,'NOISE'),
                                    (main,{'Version':'260'},'NOISE')):
            with self.subTest(task=task['comm'],changed=changed):
                (state/'manifest.json').write_text(json.dumps({'hello':hello,'manifest':{}}))
                (state/'guardian.jsonl').write_text(json.dumps({'event':'hello','mono':0.5})+'\n')
                (state/'noise-samples.jsonl').write_text(json.dumps(window(1.0,[task]))+'\n'+json.dumps(window(2.0))+'\n')
                answer,_=self.answers(now=changed)
                with patch.object(admission,'manager_answer',side_effect=answer), \
                     patch.object(admission,'manager_process',side_effect=self.process()):
                    v,_,_=wrapper.fallback_verdict(state,'/g',{'scopes':[],'cgroups':[]},2.5)
                self.assertEqual(v['status'],status,v)
    def test_c5fix3_um_the_feasibility_admission_takes_its_allow_set_from_the_environment_and_binds_it(self):
        # The feasibility path read no declared cgroup on the machine locks (the CLI seam is refused there): it now takes
        # m4_reference.declared_cgroups when the environment names them, validated and bound before the guardian.
        import reference
        d=tmpdir(self);ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        ref={'fixture':'a'*64,'fixture_root':'/fixture','phase_limits':{'fixture_verify':600},
             'old_schema_producer':reference.pin_values()}
        other=f'/user.slice/user-{self.UID+1}.slice/user@{self.UID+1}.service/init.scope'
        for n,(declared,want) in enumerate(((['/user.slice/user-1.slice'],'declared_cgroups'),([other],'DECLARED_BINDING'))):
            with self.subTest(declared=declared):
                env=d/f'environment-{n}.json';env.write_text(json.dumps({'m4_reference':dict(ref,declared_cgroups=declared)}))
                marker=d/f'started-{n}'
                p=subprocess.run(CLI+['exclusive','--fixture-locks',str(d/'locks'),'--environment',str(env),'--out',
                                      str(d/f'out-{n}'),'--feasibility','--','touch',str(marker)],
                                 capture_output=True,text=True,timeout=60)
                self.assertEqual(p.returncode,1,p.stderr);self.assertIn(want,p.stderr);self.assertFalse(marker.exists())
                rec=json.loads((d/f'out-{n}/wrapper.json').read_text());self.assertNotIn('guardian',rec)
                self.assertTrue(free(ls.slot) and free(ls.measure))
        p=subprocess.run(CLI+['exclusive','--fixture-locks',str(d/'locks'),'--environment',str(env),'--out',str(d/'out-x'),
                              '--feasibility','--declared-cgroup','/system.slice/a.service','--','touch',str(d/'x')],
                         capture_output=True,text=True,timeout=60)
        self.assertEqual(p.returncode,64,p.stderr);self.assertFalse((d/'x').exists())
    # Fix round 2 (lead decision 2026-12-05 13:30, C5FIX3-R-300/301/302, R-350..353): the measured window ends at
    # verdict --final. The binding is read at admission and at verdict --final; the final verdict is frozen once
    # written, so a later change is recorded (the cleanup record, wrapper.json) and never recomputes it.
    def final_guardian(self,b):
        """A guardian with its teardown proven, one quiet window sampled and the binding `b` in its hello."""
        import guardian
        d=tmpdir(self);g=guardian.Guardian(d,d/'g.sock');now=time.monotonic()
        g.hello={'exec_id':'fix2','deadlines':{'work_mono':now+30,'proof_s':0.2,'cleanup_mono':now+60},
                 'declared_cgroups':[self.SCOPE],'declared_bindings':{self.SCOPE:b},'runner':{'pid':1,'start':'1'}}
        class M:
            scopes=[];cgroups=[];units=[]
            def cleanup(self,deadline):return {'ok':True,'problems':[],'steps':{}}
            def describe(self):return {}
        g.manifest=M();g.sample_start=now-1.0;g.windows=[window(now-0.5)];g.teardown_proof={'ok':True}
        return g,d
    def test_c5fix3_r350_verdict_final_reads_the_binding_again_and_a_change_voids_the_run(self):
        # R-350 / A-301 (mutants N16, M10): the reply of verdict --final is the sealed admission subrecord.
        from unittest.mock import patch
        b=self.bound()
        for changed,want in ((None,('OK',[])),({'InvocationID':'inv-b','MainPID':'1981'},('NOISE',['declared_identity_changed'])),
                             ({'Version':'260'},('NOISE',['declared_identity_changed']))):
            with self.subTest(changed=changed):
                g,d=self.final_guardian(b);answer,asked=self.answers(now=changed)
                with patch.object(admission,'manager_answer',side_effect=answer), \
                     patch.object(admission,'manager_process',side_effect=self.process()):
                    reply=g.handle({'op':'verdict','final':True},[])
                self.assertTrue(reply['ok'],reply);self.assertEqual(asked[:1],[self.UNIT],'read again at verdict --final')
                self.assertEqual((reply['verdict']['status'],reply['verdict']['classes']),want,reply)
                self.assertEqual(json.loads((d/'noise-verdict.json').read_text()),reply['verdict'])
    def test_c5fix3_r351_a_change_after_the_final_verdict_is_recorded_and_never_recomputes_it(self):
        # R-351 / A-300 (M9 in its new meaning: a cleanup that recomputes the frozen verdict is caught).
        from unittest.mock import patch
        b=self.bound();g,d=self.final_guardian(b);same,_=self.answers()
        with patch.object(admission,'manager_answer',side_effect=same), \
             patch.object(admission,'manager_process',side_effect=self.process()):
            final=g.handle({'op':'verdict','final':True},[])['verdict']
        self.assertEqual(final['status'],'OK',final)
        restarted,asked=self.answers(now={'InvocationID':'inv-b','MainPID':'1981'})
        with patch.object(admission,'manager_answer',side_effect=restarted), \
             patch.object(admission,'manager_process',side_effect=self.process()):
            g.start_cleanup('normal')
        self.assertEqual(asked[:1],[self.UNIT],'the cleanup reads the binding again')
        self.assertEqual(g.final_verdict,final,'the final verdict is frozen: the cleanup reply carries it unchanged')
        self.assertEqual(json.loads((d/'noise-verdict.json').read_text()),final)
        rebind=g.proof['declared_rebind']
        self.assertEqual(rebind['verdict'],'frozen',rebind);self.assertTrue(rebind['changes'],rebind)
        self.assertEqual(json.loads((d/'cleanup.json').read_text())['declared_rebind'],rebind)
        # Without a final verdict the cleanup's read is the window's end: it judges (as before).
        g,d=self.final_guardian(b);restarted,_=self.answers(now={'InvocationID':'inv-b'})
        with patch.object(admission,'manager_answer',side_effect=restarted), \
             patch.object(admission,'manager_process',side_effect=self.process()):
            g.start_cleanup('guardian_sigterm')
        self.assertEqual((g.final_verdict['status'],g.final_verdict['classes']),('NOISE',['declared_identity_changed']))
        self.assertEqual(g.proof['declared_rebind']['verdict'],'judged',g.proof['declared_rebind'])
    def test_c5fix3_r300_the_wrappers_fallback_keeps_a_final_verdict_and_records_a_later_change(self):
        # A-300 (now the documented behaviour), A-302 (the fallback's re-read guarded): an existing noise-verdict.json is
        # the frozen final verdict; the binding is read again for the record only. Without one it judges with the read.
        import wrapper
        from unittest.mock import patch
        b=self.bound();state=tmpdir(self)/'guardian';state.mkdir()
        hello={'op':'hello','cpus':[0],'declared_cgroups':[self.SCOPE],'declared_bindings':{self.SCOPE:b}}
        (state/'manifest.json').write_text(json.dumps({'hello':hello,'manifest':{}}))
        (state/'guardian.jsonl').write_text(json.dumps({'event':'hello','mono':0.5})+'\n')
        (state/'noise-samples.jsonl').write_text(json.dumps(window(1.0))+'\n'+json.dumps(window(2.0))+'\n')
        def broken(unit):raise RuntimeError('bus closed')  # not a DeclaredError: the guard still holds
        frozen={'status':'OK','reason':None,'classes':[],'windows':2}
        for answer,why in ((self.answers(now={'InvocationID':'inv-b'})[0],'invocation_id changed'),(broken,'RuntimeError')):
            with self.subTest(why=why):
                (state/'noise-verdict.json').write_text(json.dumps(frozen))
                with patch.object(admission,'manager_answer',side_effect=answer), \
                     patch.object(admission,'manager_process',side_effect=self.process()):
                    v,src,rebind=wrapper.fallback_verdict(state,'/g',{'scopes':[],'cgroups':[]},2.5)
                self.assertEqual((v,src),(frozen,'guardian noise-verdict.json'))
                self.assertEqual(rebind['verdict'],'frozen',rebind);self.assertTrue(rebind['changes'],rebind)
                self.assertIn(why,' '.join(rebind['changes']))
                (state/'noise-verdict.json').unlink()
                with patch.object(admission,'manager_answer',side_effect=answer), \
                     patch.object(admission,'manager_process',side_effect=self.process()):
                    v,src,rebind=wrapper.fallback_verdict(state,'/g',{'scopes':[],'cgroups':[]},2.5)
                self.assertEqual((v['status'],v['classes'],src),('NOISE',['declared_identity_changed'],
                                                                 'wrapper: noise-samples.jsonl'),v)
                self.assertEqual(rebind['verdict'],'judged',rebind);self.assertTrue(rebind['changes'],rebind)
    def test_low18_r451_a_binding_read_that_raises_voids_the_run_at_verdict_final(self):
        # C5FIX3-R-451 (R3-M10): Guardian.rebind goes through admission.reread, so a read that raises something other
        # than a DeclaredError is a reason (fail closed) and never escapes handle() (the serve loop catches only OSError
        # and ValueError, so the guardian would end).
        from unittest.mock import patch
        b=self.bound();g,d=self.final_guardian(b)
        def broken(unit):raise RuntimeError('bus closed (low18)')
        with patch.object(admission,'manager_answer',side_effect=broken), \
             patch.object(admission,'manager_process',side_effect=self.process()):
            reply=g.handle({'op':'verdict','final':True},[])
        self.assertTrue(reply['ok'],reply)
        self.assertEqual((reply['verdict']['status'],reply['verdict']['classes']),('NOISE',['declared_identity_changed']),reply)
        self.assertIn('RuntimeError',' '.join(g.declared_changes),g.declared_changes)
    def test_c5fix3_r302_the_manager_is_asked_with_the_users_runtime_dir(self):
        # A-302: `systemctl --user` finds the user manager's bus through XDG_RUNTIME_DIR; without it (a minimal
        # environment) the question failed. manager_answer defaults it like wrapper.real_manager_env.
        from unittest.mock import patch
        seen=[]
        def run(argv,**kw):
            seen.append((argv,(kw.get('env') or os.environ).get('XDG_RUNTIME_DIR')))
            return subprocess.CompletedProcess(argv,0,'MainPID=981\nVersion=259\n','')
        env={k:v for k,v in os.environ.items() if k not in ('XDG_RUNTIME_DIR','DBUS_SESSION_BUS_ADDRESS')}
        with patch.dict(os.environ,env,clear=True),patch.object(admission.owned,'run',side_effect=run):
            admission.manager_answer(self.UNIT)
        self.assertEqual([x[1] for x in seen],[f'/run/user/{self.UID}']*2,seen)
        with patch.dict(os.environ,{'XDG_RUNTIME_DIR':'/run/user/elsewhere'}),patch.object(admission.owned,'run',side_effect=run):
            seen.clear();admission.manager_answer(self.UNIT)
        self.assertEqual([x[1] for x in seen],['/run/user/elsewhere']*2,'a set XDG_RUNTIME_DIR is kept')
    def test_c5fix3_r302_the_feasibility_admission_reads_the_reference_inside_its_error_handling(self):
        # A-302: the feasibility path read the reference a second time outside the LimitsError handling: a reference
        # that becomes unreadable between the reads ended the wrapper with a traceback, both locks held until its exit.
        import argparse,reference,wrapper
        from unittest.mock import patch
        d=tmpdir(self);ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls);marker=d/'started'
        ref={'fixture':'a'*64,'fixture_root':'/fixture','phase_limits':{'fixture_verify':600},
             'old_schema_producer':reference.pin_values(),'declared_cgroups':[self.SCOPE]}
        env=d/'environment.json';env.write_text(json.dumps({'m4_reference':ref}))
        reads=[]
        def once(path):
            reads.append(path)
            if len(reads)>1:raise phases.LimitsError(f'frozen environment {path}: gone')
            return dict(ref)
        a=argparse.Namespace(exec_id=None,out=str(d/'out'),fixture_locks=str(d/'locks'),barrier=None,work_s=None,
                             cleanup_s=None,scope_max_s=None,proof_s=None,declared_cgroup=None,formal=False,
                             feasibility=True,wait_cap=2.0,environment=str(env),cpus=[0])
        said=[]
        with patch.object(phases,'reference',side_effect=once):
            code=wrapper.exclusive(a,['touch',str(marker)],said.append)
        self.assertEqual(code,1,said);self.assertFalse(marker.exists())
        rec=json.loads((d/'out/wrapper.json').read_text())
        self.assertEqual(rec['result'],'FAIL',rec);self.assertNotIn('guardian',rec)
        self.assertTrue(free(ls.slot) and free(ls.measure))
    def test_c5fix3_r353_a_manager_threads_sample_carries_its_process_start(self):
        # R-353 (N12): a thread of a process in a user manager's init.scope is matched by the process's start time,
        # which the sampler records as process_start; the thread's own start stays in `start`.
        from unittest.mock import patch
        pid=os.getpid();start=proc.start_time(pid);time.sleep(0.05)  # a later tick than the process's start
        ready,done=threading.Event(),threading.Event();tid=[]
        t=threading.Thread(target=lambda:(tid.append(threading.get_native_id()),ready.set(),done.wait(10)))
        t.start();self.addCleanup(t.join);self.addCleanup(done.set);ready.wait(10)
        f=proc.stat_fields(pid,tid[0]);self.assertNotEqual(f[19],start,'the thread started on a later tick')
        w=window(1.0)
        with proc.proc_dir(pid) as d:
            with patch.object(admission,'cgroup_at',return_value=self.SCOPE),patch.object(admission,'idents',return_value={}):
                admission.observe(w,d,pid,start,self.SCOPE,{},[(tid[0],f)],None,None)
        task=w['tasks'][0]
        self.assertEqual((task['tid'],task['start'],task['process_start']),(tid[0],f[19],start),task)
    def test_c5fix3_r353_an_uppercase_fixture_digest_is_refused_at_admission(self):
        # R-353 (N15): the fixture identity is 64 lowercase hex digits (ADR-042 item 18, decision 7); an uppercase
        # one would pass the admission and fail only at fixture_verify, after release_build.
        import reference
        valid={'old_schema_producer':reference.pin_values(),'fixture':'a'*64,'fixture_root':'/fixture',
               'phase_limits':{'fixture_verify':600}}
        self.assertEqual(reference.fixture_missing(valid),[])
        # C5FIX3-R-451 (R3-M9): 65 hex digits too, so a prefix match (re.match for re.fullmatch) is caught.
        for bad in ('A'*64,'aB'*32,'a'*63,'g'*64,'a'*65):
            with self.subTest(fixture=bad):
                self.assertEqual(reference.fixture_missing(dict(valid,fixture=bad)),['fixture'])

class GroupProof(unittest.TestCase):
    def test_failed_unit_stop_is_not_a_cleanup_proof(self):
        from unittest.mock import patch
        m=lifecycle.Manifest({});self.addCleanup(m.close)
        m.units=[{'name':'owned.service','runtime_dir':'/missing','role':'host','group':'release'}]
        with patch.object(m,'systemctl',return_value={'exit':1,'stderr':'manager unavailable'}):
            proof=m.cleanup(time.monotonic()+5)
        self.assertFalse(proof['ok'],'failed stop of a unit with no cgroup proof must fail closed')

    def test_group_snapshot_refuses_an_identity_also_registered_as_work(self):
        m=lifecycle.Manifest({});self.addCleanup(m.close)
        m.register({'kind':'process','pid':os.getpid(),'start':locks.start_time(os.getpid()),'role':'workload'})
        m.register({'kind':'process','pid':os.getpid(),'start':locks.start_time(os.getpid()),'group':'release'})
        with self.assertRaisesRegex(ValueError,'outside the group'):
            snapshot=m.group_snapshot('release')
            snapshot.close()

    def test_c5f2_the_tree_takes_a_descendant_scope_through_its_first_sight_only(self):
        # A scope the guardian registered at its first sight (role descendant) is not in the tree list: the windows carry
        # that sight, and evaluate decides from it; the runner's identity goes with the tree.
        import guardian
        g=guardian.Guardian(tmpdir(self),tmpdir(self)/'sock');g.hello={'declared_cgroups':[],'runner':{'pid':30,'start':'3'}}
        g.manifest=lifecycle.Manifest({})
        g.manifest.scopes=[{'name':'run-p1-i1.scope','cgroup':'/a/run-p1-i1.scope','role':'descendant'},
                           {'name':'w.scope','cgroup':'/a/w.scope','role':'work'}]
        t=g.tree();self.assertEqual((t['tree_cgroups'],t['runner']),(['/a/w.scope'],{'pid':30,'start':'3'}))
    def test_completed_group_keeps_its_sampling_history(self):
        import guardian
        g=guardian.Guardian(tmpdir(self),tmpdir(self)/'sock');g.hello={'declared_cgroups':[]}
        g.manifest=lifecycle.Manifest({});g.retired_tree_cgroups=['/owned/release.scope']
        sample={'mono':1,'lock_coverage':True,'tasks':[{'cgroup':'/owned/release.scope','runner_descendant':True}]}
        self.assertEqual(admission.evaluate([sample],0,2,g.tree())['status'],'OK')

def seen_starting(active, _load):
    """R-253: only a unit that is active, activating or deactivating has been seen to start."""
    return active in ('active', 'activating', 'deactivating')

class SeenStarting(unittest.TestCase):
    def test_r253_only_active_activating_or_deactivating_count(self):
        self.assertFalse(seen_starting('inactive', 'loaded'))
        self.assertFalse(seen_starting('failed', 'loaded'))
        self.assertTrue(seen_starting('active', 'not-found'))
        self.assertTrue(seen_starting('activating', ''))
        self.assertTrue(seen_starting('deactivating', 'not-found'))
        self.assertFalse(seen_starting('', 'not-found'))

class IntegrationDispatch(unittest.TestCase):
    """Real cargo entry point and M4 components, synthetic cargo stdout; no nested cargo."""
    def block_backed_root(self):
        # M4T03R1-L01: tempfile's default directory is /tmp when TMPDIR is unset. On this VM /tmp is
        # tmpfs, reference.observe() records backend_class null, and the wrapped run reports
        # REFERENCE_INCOMPLETE. That product result stays. This fixture tree moves to the first of
        # TMPDIR (when set) and the checkout parent whose observe() has a non-null backend_class.
        import reference
        candidates=[]
        if os.environ.get('TMPDIR'):candidates.append(Path(os.environ['TMPDIR']))
        candidates.append(ROOT.parent)
        seen=set();rejected=[]
        for parent in candidates:
            try:resolved=parent.resolve()
            except OSError as exc:
                rejected.append(f'{parent}: {exc}');continue
            if resolved in seen:continue
            seen.add(resolved)
            if not resolved.is_dir():
                rejected.append(f'{resolved}: not a directory');continue
            try:hard,_=reference.observe(ROOT,resolved)
            except (OSError,ValueError) as exc:
                rejected.append(f'{resolved}: {exc}');continue
            if hard.get('backend_class') is None:
                rejected.append(f'{resolved}: backend_class is null (fs_type={hard.get("fs_type")})');continue
            path=Path(tempfile.mkdtemp(prefix='m4t03-r1-integ-',dir=resolved))
            return _register_scratch(self,path)
        detail='; '.join(rejected) if rejected else 'no candidates'
        raise RuntimeError('IntegrationDispatch requires a block-backed directory whose reference.observe() '
                           'backend_class is set; refusing to skip or to use tmpfs: '+detail)

    def fixture(self):
        import derive,reference
        d=self.block_backed_root();product=d/'repo/scripts/product';product.mkdir(parents=True)
        for name in ('cargo-tests.sh','test_results.py','m4shared.sh'):
            shutil.copy(ROOT/'scripts/product'/name,product/name)
        shutil.copytree(PKG,product/'m4measure',ignore=shutil.ignore_patterns('__pycache__'))
        _user_writable(product)  # BUNDLE-SCRATCH-RO: a read-only checkout's modes come with the copy
        (d/'repo/Cargo.toml').write_text('[workspace]\nmembers=[]\n')
        bin_=d/'bin';bin_.mkdir()
        names=[n for q in derive.REQUIRED.values() for n in q['debug']]
        log='running '+str(len(names))+' tests\n'+''.join('test '+n+' ... ok\n' for n in names)
        log+='test result: ok. '+str(len(names))+' passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s\n'
        cargo=bin_/'cargo';cargo.write_text('#!'+sys.executable+'\nimport os,sys\nprint('+repr(log)+',end="")\nsys.exit(int(os.getenv("R1_CARGO_EXIT","0")))\n');cargo.chmod(0o755)
        ev=d/'evidence';ev.mkdir()
        env=dict(os.environ,PATH=str(bin_)+':'+os.environ['PATH'],HOH_EVIDENCE_DIR=str(ev),PYTHONDONTWRITEBYTECODE='1')
        for k in ('HOH_M4_LOCKS','HOH_M4_EXEC_ID','HOH_M4_GUARDIAN'):env.pop(k,None)
        # Unwrapped shared-lock guard uses this fixture host, never the machine lock.
        guard=product/'m4shared.sh';guard.write_text(': # fixture host: no registered D4 lock\n')
        hard,_=reference.observe(d/'repo',ev)
        hard.update(allowed_cpus=[0,1,2,3],memory_max=8589934592,memory_swap_max=0,cpu_quota='400%')
        ref={'hard_match':hard,'old_schema_producer':reference.pin_values(),'phase_limits':{p:10 for p in phases.PHASES},
             'fixture':'a'*64,'fixture_root':str(d/'missing-fixture')}
        frozen=d/'environment.json';frozen.write_text(json.dumps({'m4_reference':ref}))
        return d,product,ev,env,frozen,ref

    def said(self,d,p):
        """What a failure about the wrapped run `p` says: its output and its guardian's own files (FLAKE-84)."""
        return p.stdout+p.stderr+guardian_said(d/'wrapper/guardian')

    def measurements(self,d,ev,p):
        """A wrapped run that failed (exit 1) after it wrote its measurements: their record."""
        said=self.said(d,p)
        self.assertEqual(p.returncode,1,said)
        self.assertTrue((ev/'m4-measurements.json').is_file(),said)
        return json.loads((ev/'m4-measurements.json').read_text())

    def guardian_killed(self,cut):
        """A wrapped run whose guardian is SIGKILLed by its unit while release_build, here a stub that waits, runs (as
        M4T03A-100). FLFB1b-1: the workload has two endings, and timing chose between them. The wrapper's own cleanup
        sends it SIGTERM twice at once, through its pidfd and again as a member of its scope (lifecycle.cleanup, steps 1
        and 2). At the first bash starts cargo-tests.sh's EXIT trap; a second one inside the trap ends bash there, before
        the collect that writes m4-measurements.json; but two that bash had not handled yet are one pending signal, and
        the trap runs to its end. Here the test chooses: the wrapper waits at its cleanup's barrier, the test sends the
        SIGTERM that starts the trap, and the barrier opens when the trap is at its collect, which does not write (`cut`),
        or has ended. Returns the fixture's directory, the evidence directory, the exec id and the finished run."""
        d,product,ev,env,frozen,ref=self.fixture()
        ref['phase_limits']['release_build']=900;frozen.write_text(json.dumps({'m4_reference':ref}))  # no PHASE_TIMEOUT here
        building,collecting,barrier=d/'building',d/'collecting',d/'barrier'
        main=product/'m4measure/__main__.py'
        source=main.read_text()
        self.assertIn('def cmd_release(',source);self.assertIn('def cmd_collect(',source)
        stub=f'''
_real_release = cmd_release
def cmd_release(a):
    if a.phase == 'release_build':
        import time
        Path({str(building)!r}).touch()
        time.sleep(600)
    return _real_release(a)
'''
        if cut:stub+=f'''
def cmd_collect(a):
    import time
    Path({str(collecting)!r}).touch()
    time.sleep(600)
    return 1
'''
        main.write_text(source.replace("if __name__ == '__main__':",stub+"\nif __name__ == '__main__':"))
        ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        exec_id=f't{os.getpid()}-{time.monotonic_ns()}';state=d/'wrapper/guardian'
        unit=f'hoh-m4-guardian-{exec_id}.service'
        p=subprocess.Popen(CLI+['exclusive','--exec-id',exec_id,'--fixture-locks',str(d/'locks'),'--out',str(d/'wrapper'),
                           '--barrier',str(barrier),
                           '--environment',str(frozen),'--','bash',str(product/'cargo-tests.sh'),'integration'],
                           env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True)
        def end():  # a failed test's run: cancelled, with its own cleanup, else killed
            if p.poll() is not None:return
            barrier.touch();p.terminate()
            try:p.communicate(timeout=60)
            except subprocess.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.communicate()
        self.addCleanup(end)
        def started():
            try:events=[json.loads(l) for l in (state/'guardian.jsonl').read_text().splitlines()]
            except (OSError,ValueError):return False
            return any((e['event'],e.get('phase'))==('phase_start','release_build') for e in events)
        def workload():
            try:return json.loads((d/'wrapper/wrapper.json').read_text()).get('workload')
            except (OSError,ValueError):return None
        def wrapper_dead():
            return p.poll() is not None
        # A unit that has not been started is ActiveState=inactive, LoadState=not-found.
        # That is not a death. Death is the wrapper ending, or a unit we have seen up then gone.
        seen_up={'v':False}
        def guardian_dead():
            r=subprocess.run(['systemctl','--user','show',unit,'-p','ActiveState','-p','LoadState'],capture_output=True,text=True)
            props=dict(l.split('=',1) for l in r.stdout.splitlines() if '=' in l)
            active,load=props.get('ActiveState',''),props.get('LoadState','')
            if seen_starting(active, load):
                seen_up['v']=True
            if not seen_up['v']:
                return False
            return active in ('inactive','failed','') or load=='not-found'
        def early_ended():
            return wrapper_dead() or guardian_dead()
        def said():
            return guardian_said(state)
        wait_guardian(started,60,'release_build started',early_ended,said,death_is_failure=True)
        wait_guardian(lambda:building.exists() and workload(),60,'the stub runs, the wrapper recorded its workload',early_ended,said,death_is_failure=True)
        work=workload();held=lifecycle.verify(lifecycle.Claim(work['pid'],work['start'],work['cgroup']),'the stub')
        bash=held if isinstance(held,lifecycle.Verified) else None  # Q-N1: send takes only what verify held
        self.assertIsNotNone(bash,work);self.addCleanup(os.close,bash)
        k=subprocess.run(['systemctl','--user','kill','-s','KILL',unit],capture_output=True,text=True,timeout=15)
        self.assertEqual(k.returncode,0,k.stderr)
        wait_guardian(lambda:unit_state(unit) in ('inactive','failed',''),10,'the guardian died',early_ended,said,death_is_failure=False)
        self.assertEqual(lifecycle.send(bash,signal.SIGTERM),'signalled')
        if cut:wait_guardian(collecting.exists,60,'the EXIT trap reached its collect',wrapper_dead,said,death_is_failure=True)
        else:wait_guardian(lambda:lifecycle.ended(bash),60,'the EXIT trap ran to its end',wrapper_dead,said,death_is_failure=True)
        self.assertIsNone(p.poll(),'the wrapper waits at the barrier');barrier.touch()
        out,err=p.communicate(timeout=90)
        return d,ev,exec_id,subprocess.CompletedProcess(p.args,p.returncode,out,err)

    def says_the_guardian_died(self,d,exec_id,p,said):
        """What a guardian's death leaves whatever the workload's ending: exit 1, the wrapper's record of it, the cleanup
        proven by the wrapper, and a failure text with the death and the guardian's own files."""
        rec=json.loads((d/'wrapper/wrapper.json').read_text())
        self.assertEqual((p.returncode,rec['exec_id'],rec['exit'],rec['result'],rec['reason'],rec['cleanup']['by'],rec['proof_ok']),
                         (1,exec_id,1,'FAIL','guardian_died','wrapper',True),rec)
        self.assertIn('guardian_died',said)
        for name in ('guardian.out','guardian.jsonl','cleanup.json'):self.assertIn(f'--- {name}',said)
        # The guardian logs registrations and first sights after phase_start, as many as come before it is killed: that
        # line may be before the 2000 characters said, so the log has it and the text has the log's very end.
        log=(d/'wrapper/guardian/guardian.jsonl').read_text()
        events=[json.loads(l) for l in log.splitlines(True) if l.endswith('\n')]  # a SIGKILL may cut the last line
        self.assertIn(('phase_start','release_build'),[(e['event'],e.get('phase')) for e in events])
        self.assertIn(log.rstrip()[-60:],said,'the last lines of guardian.jsonl')
        self.assertTrue(said.endswith(guardian_said(d/'wrapper/guardian')),said)
        self.assertIn('cleanup.json: (absent)',said,'a killed guardian proves no cleanup')

    def test_flake84_a_guardian_that_died_is_said_with_its_own_files(self):
        # FLAKE-84: the guardian's service ended while release_build ran, so the wrapper ended the workload and no
        # m4-measurements.json came; why it ended was only in its state directory, gone with the test's. The failure
        # here is forced, and so is that ending: the workload is ended inside its EXIT trap, before the collect writes.
        d,ev,exec_id,p=self.guardian_killed(cut=True)
        self.assertFalse((ev/'m4-measurements.json').exists())
        with self.assertRaises(AssertionError) as failed:
            self.measurements(d,ev,p)
        self.says_the_guardian_died(d,exec_id,p,str(failed.exception))

    def test_flake84_the_measurements_after_a_guardian_died_hold_no_proof(self):
        # FLFB1b-1, the other ending: the EXIT trap ran to its end, so the measurements are there. ADR-042 decision 4:
        # the teardown's proof and the final verdict are the guardian's answers (steps 2 and 3), a missing one is a FAIL
        # (steps 3 and 5), and the sealed file names its run by the exec id alone (step 5), under which wrapper.json says
        # the death.
        import derive
        d,ev,exec_id,p=self.guardian_killed(cut=False)
        summary=self.measurements(d,ev,p)
        self.says_the_guardian_died(d,exec_id,p,self.said(d,p))
        self.assertEqual(summary['post_seal'],{'exec_id':exec_id})
        self.assertEqual({'teardown','admission'}&set(summary['subcases']),set(),'a dead guardian proves nothing')
        self.assertEqual([summary['window_end_mono']]+[summary['totals'][k] for k in ('work_seconds','teardown_seconds')],[None]*3)
        self.assertEqual([(x['phase'],x['status']) for x in summary['phases']],
                         [('debug_integration','PASS')]+[(x,'not_executed') for x in phases.PHASES[1:]])
        rows=[r for r in map(json.loads,(ev/'test-results.jsonl').read_text().splitlines()) if r['name'].startswith('m4_measure::')]
        for tid in derive.REQUIRED:
            failed={json.loads(r['detail'])['reason'] for r in rows if (r['test_id'],r['status'])==(tid,'FAIL')}
            self.assertLessEqual({'CLEANUP_UNPROVEN','ADMISSION_UNPROVEN'},failed,tid)
        self.assertNotIn('PASS',{r['status'] for r in rows})
        self.assertEqual(json.loads((ev/'m4/derive.json').read_text())['exit'],1)

    def test_flake84_the_guardians_files_are_said_by_their_end_without_environment_values(self):
        from unittest import mock
        d=tmpdir(self);(d/'cleanup.json').write_text('')
        (d/'guardian.out').write_text('the first line\n'+'x'*5000+'\nvalue-never-said\nOSError: the last line\n')
        with mock.patch.dict(os.environ,{'HOH_FLAKE84_PROBE':'value-never-said'}):said=guardian_said(d)
        self.assertIn('OSError: the last line',said);self.assertNotIn('the first line',said)
        self.assertFalse('value-never-said' in said,'an environment variable\'s value is said')
        self.assertIn('<$HOH_FLAKE84_PROBE>',said)
        self.assertIn('--- guardian.jsonl: (absent)',said);self.assertIn('--- cleanup.json: (empty)',said)
        self.assertLess(len(said),2200)

    def test_unwrapped_debug_only_is_78_and_failure_is_1(self):
        for failure in (False,True):
            with self.subTest(failure=failure):
                d,product,ev,env,_f,_r=self.fixture()
                if failure:env['R1_CARGO_EXIT']='101'
                p=subprocess.run(['bash',str(product/'cargo-tests.sh'),'integration'],env=env,capture_output=True,text=True,timeout=30)
                self.assertEqual(p.returncode,1 if failure else 78,p.stderr)
                self.assertTrue((ev/'m4-environment.json').exists());self.assertEqual((ev/'m4-samples.jsonl').read_bytes(),b'')
                summary=json.loads((ev/'m4-measurements.json').read_text())
                self.assertTrue(all(p['status']=='not_executed' for p in summary['phases'][1:]))

    def test_low18_r157_a_refused_start_leaves_old_evidence_byte_identical(self):
        # LOW18-R-157: begin refuses an old execution marker, but the EXIT trap still derived and collected, so the
        # previous evidence was rewritten under the old identity. A refused start leaves those bytes untouched.
        d,product,ev,env,_f,_r=self.fixture()
        (ev/'.m4-run.json').write_text(json.dumps({'exec_id':'prior','nonce':'synthetic','started':{'wall':'t','mono':0}}))
        previous=b'{"test_id":"TEST-064-01","name":"prior_test","status":"PASS","detail":""}\n'
        (ev/'test-results.jsonl').write_bytes(previous)
        before={f.relative_to(ev):f.read_bytes() for f in ev.rglob('*') if f.is_file()}
        p=subprocess.run(['bash',str(product/'cargo-tests.sh'),'integration'],env=env,capture_output=True,text=True,timeout=60)
        self.assertEqual(p.returncode,1,p.stderr)
        self.assertIn('old execution',p.stderr)
        now={f.relative_to(ev):f.read_bytes() for f in ev.rglob('*') if f.is_file()}
        self.assertEqual(before,now,(sorted(str(f) for f in now if f not in before or before[f]!=now[f]),p.stderr[-500:]))

    def test_wrapped_mismatch_still_runs_debug_then_empty_group_teardown(self):
        d,product,ev,env,frozen,ref=self.fixture()
        ref['hard_match']['cpu_model']='different';frozen.write_text(json.dumps({'m4_reference':ref}))
        ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        p=subprocess.run(CLI+['exclusive','--fixture-locks',str(d/'locks'),'--out',str(d/'wrapper'),
                         '--environment',str(frozen),'--','bash',str(product/'cargo-tests.sh'),'integration'],
                         env=env,capture_output=True,text=True,timeout=45)
        self.assertEqual(p.returncode,78,p.stdout+p.stderr)
        summary=json.loads((ev/'m4-measurements.json').read_text())
        self.assertEqual(summary['phases'][0]['status'],'PASS')
        self.assertEqual(summary['phases'][0]['selector'],['--test','*'])
        # Every debug name of derive.REQUIRED: 20 with T10's (S4), and 25 since TEST-015-03 is delivered (M4-T07 S5b),
        # and TEST-012-01's own mismatch case (M4-T04).
        self.assertEqual(summary['phases'][0]['tests']['count'],46)
        results=map(json.loads,(ev/'test-results.jsonl').read_text().splitlines())
        blocks=[r for r in results if r['name'].startswith('m4_measure::test_012_01_blocks_')]
        self.assertEqual([(r['status'],json.loads(r['detail'])['reason']) for r in blocks],
                         [('SKIPPED','REFERENCE_ENV_MISMATCH')]*8)
        self.assertEqual(summary['subcases']['teardown']['record']['objects'],[])
        self.assertTrue(summary['subcases']['admission']['record']['ok'])
        self.assertEqual(json.loads((ev/'m4-environment.json').read_text())['match'],'mismatch')

    def test_wrapped_release_build_failure_stops_later_phases_and_collects(self):
        d,product,ev,env,frozen,_ref=self.fixture()
        ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        p=subprocess.run(CLI+['exclusive','--fixture-locks',str(d/'locks'),'--out',str(d/'wrapper'),
                         '--environment',str(frozen),'--','bash',str(product/'cargo-tests.sh'),'integration'],
                         env=env,capture_output=True,text=True,timeout=45)
        summary=self.measurements(d,ev,p)
        self.assertEqual(summary['phases'][1]['status'],'FAIL')
        self.assertTrue(all(p['reason']=='PHASE_FAILED_EARLIER' for p in summary['phases'][2:]))
        self.assertTrue(summary['subcases']['teardown']['record']['ok'])
        self.assertIn('PHASE_FAILED phase=release_build',p.stderr)

    def test_fixture_verify_fail_ends_the_work(self):
        d,product,ev,env,frozen,_ref=self.fixture()
        # Only the build and later workloads are stubs in this isolated checkout. The fixture phase, phase runner,
        # dispatcher loop, guardian, teardown, final verdict, derivation and collection are the production code.
        main=product/'m4measure/__main__.py'
        source=main.read_text()
        if 'def cmd_release(' in source:
            stub='''
_real_release = cmd_release
def cmd_release(a):
    if a.phase == 'release_build':
        return 0
    if a.phase in ('backfill', 'measure'):
        Path(os.environ['HOH_EVIDENCE_DIR'], 'wrong-start-' + a.phase).write_text('started')
        return 0
    return _real_release(a)
'''
            source=source.replace("if __name__ == '__main__':",stub+"\nif __name__ == '__main__':")
            main.write_text(source)
        ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        p=subprocess.run(CLI+['exclusive','--fixture-locks',str(d/'locks'),'--out',str(d/'wrapper'),
                         '--environment',str(frozen),'--','bash',str(product/'cargo-tests.sh'),'integration'],
                         env=env,capture_output=True,text=True,timeout=90)
        self.assertEqual(p.returncode,1,p.stdout+p.stderr)
        summary=json.loads((ev/'m4-measurements.json').read_text())
        records={r['phase']:r for r in summary['phases']}
        self.assertIn('fixture_verify',records,summary)
        first=records['fixture_verify']
        self.assertEqual((first['status'],first['reason']),('FAIL','FIXTURE_MISSING'),p.stderr)
        for phase in ('backfill','measure'):
            self.assertFalse((ev/('wrong-start-'+phase)).exists())
            self.assertEqual((records[phase]['status'],records[phase]['reason'],records[phase]['cause_phase']),
                             ('not_executed','PHASE_FAILED_EARLIER','fixture_verify'))
        events=[json.loads(l) for l in (d/'wrapper/guardian/guardian.jsonl').read_text().splitlines()]
        starts=[e['phase'] for e in events if e['event']=='phase_start']
        self.assertNotIn('backfill',starts);self.assertNotIn('measure',starts)
        registered=[e.get('item',{}) for e in events if e['event']=='register']
        self.assertFalse(any(i.get('phase') in ('backfill','measure') for i in registered))
        self.assertTrue(summary['subcases']['teardown']['record']['ok'])
        self.assertTrue(summary['subcases']['admission']['record']['ok'])
        self.assertTrue((ev/'m4/derive.json').is_file())
        rows=[json.loads(l) for l in (ev/'test-results.jsonl').read_text().splitlines()]
        fixture=next(r for r in rows if r['name']=='m4_measure::phase_fixture_verify')
        self.assertEqual((fixture['status'],fixture['test_id']),('FAIL','TEST-064-01'))
        self.assertIn('FIXTURE_MISSING',fixture['detail'])
        wrapper=json.loads((d/'wrapper/wrapper.json').read_text())
        self.assertTrue(wrapper['proof_ok']);self.assertTrue(wrapper['released'])
        dest=os.environ.get('HOH_M4_F2_SELFTEST_OUT')
        if dest:
            shutil.copytree(ev,Path(dest)/'fail-ends-work')
            (Path(dest)/'fail-ends-work/stdout').write_text(p.stdout)
            (Path(dest)/'fail-ends-work/stderr').write_text(p.stderr)

    def test_backfill_fail_names_its_cause_in_the_test_064_01_row(self):
        # R3-002: a backfill FAIL carries its cause from m4/backfill/phase.json into the phase record and the
        # TEST-064-01 row (cause was null). The build and fixture_verify are stubs (fixture_verify writes a PASS
        # record and nothing else); backfill is the production phase, which then has no recorded fixture.
        d,product,ev,env,frozen,_ref=self.fixture()
        main=product/'m4measure/__main__.py'
        source=main.read_text()
        self.assertIn('def cmd_release(',source)
        stub='''
_real_release = cmd_release
def cmd_release(a):
    if a.phase == 'release_build':
        return 0
    if a.phase == 'fixture_verify':
        import collect
        ev = Path(os.environ['HOH_EVIDENCE_DIR'])
        collect.subrecord(ev, 'fixture', {'status': 'PASS', 'mismatches': [], 'gate': False, 'mode': 'component'}, [])
        return 0
    if a.phase == 'measure':
        return 0
    return _real_release(a)
'''
        main.write_text(source.replace("if __name__ == '__main__':",stub+"\nif __name__ == '__main__':"))
        ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        p=subprocess.run(CLI+['exclusive','--fixture-locks',str(d/'locks'),'--out',str(d/'wrapper'),
                         '--environment',str(frozen),'--','bash',str(product/'cargo-tests.sh'),'integration'],
                         env=env,capture_output=True,text=True,timeout=90)
        records={r['phase']:r for r in self.measurements(d,ev,p)['phases']}
        self.assertEqual(records['fixture_verify']['status'],'PASS',records)
        backfill=records['backfill']
        self.assertEqual((backfill['status'],backfill['reason']),('FAIL','BACKFILL_FACILITY'),backfill)
        self.assertIn('m4/fixture.json',backfill['detail'])
        rows=[json.loads(l) for l in (ev/'test-results.jsonl').read_text().splitlines()]
        row=next(r for r in rows if r['name']=='m4_measure::phase_backfill')
        self.assertEqual((row['status'],row['test_id']),('FAIL','TEST-064-01'))
        detail=json.loads(row['detail'])
        self.assertEqual((detail['reason'],detail['phase'],detail['cause']),('PHASE_FAILED','backfill','BACKFILL_FACILITY'))

    def test_low18_r1_007_a_phase_timeout_makes_the_dispatcher_record_every_later_phase_timeout_earlier(self):
        # M4T03R1-007: cargo-tests.sh's PHASE_TIMEOUT_EARLIER branch (it reads the failed phase's record) had no test;
        # m4measure.rs covers the guardian's refusal only. release_build is a stub that outlives its 1 s limit; the later
        # phases are recorded by the dispatcher itself (their phase files), never started.
        d,product,ev,env,frozen,ref=self.fixture()
        ref['phase_limits']=dict(ref['phase_limits'],release_build=1);frozen.write_text(json.dumps({'m4_reference':ref}))
        main=product/'m4measure/__main__.py'
        source=main.read_text()
        self.assertIn('def cmd_release(',source)
        stub='''
_real_release = cmd_release
def cmd_release(a):
    if a.phase == 'release_build':
        import time
        time.sleep(30)
        return 0
    if a.phase in ('fixture_verify', 'backfill', 'measure'):
        Path(os.environ['HOH_EVIDENCE_DIR'], 'wrong-start-' + a.phase).write_text('started')
        return 0
    return _real_release(a)
'''
        main.write_text(source.replace("if __name__ == '__main__':",stub+"\nif __name__ == '__main__':"))
        ls=locks.LockSet.fixture(d/'locks');locks.fixture_init(ls)
        p=subprocess.run(CLI+['exclusive','--fixture-locks',str(d/'locks'),'--out',str(d/'wrapper'),
                         '--environment',str(frozen),'--','bash',str(product/'cargo-tests.sh'),'integration'],
                         env=env,capture_output=True,text=True,timeout=120)
        records={r['phase']:r for r in self.measurements(d,ev,p)['phases']}
        self.assertEqual((records['release_build']['status'],records['release_build']['reason']),('FAIL','PHASE_TIMEOUT'),
                         records['release_build'])
        for phase in ('fixture_verify','backfill','measure'):
            self.assertFalse((ev/('wrong-start-'+phase)).exists(),phase)
            self.assertEqual((records[phase]['status'],records[phase]['reason'],records[phase].get('cause_phase')),
                             ('not_executed','PHASE_TIMEOUT_EARLIER','release_build'),records[phase])
            written=json.loads((ev/'m4/phases'/(phase+'.json')).read_text())
            self.assertEqual((written['status'],written['reason']),('not_executed','PHASE_TIMEOUT_EARLIER'),written)

def _user_writable(top):
    """Give the user write permission on `top` and everything beneath it (symbolic links are left alone)."""
    for path in [top]+[os.path.join(d,n) for d,dirs,files in os.walk(top) for n in dirs+files]:
        if not os.path.islink(path):os.chmod(path,os.stat(path).st_mode|0o200)

class ScratchReadOnlyCheckout(unittest.TestCase):
    """BUNDLE-SCRATCH-RO: in a read-only checkout (a frozen review worktree) IntegrationDispatch.fixture's copy of
    scripts/product kept the checkout's modes, r-x directories, so its scratch's rmtree(ignore_errors=True) left
    m4t03-r1-integ-* behind without a word. The checkout here is a read-only copy of the files the fixture copies."""
    def test_bundle_scratch_ro_a_read_only_checkout_leaves_no_fixture_scratch_behind(self):
        from unittest import mock
        this=sys.modules[__name__]
        base=IntegrationDispatch.block_backed_root(self);made=[]
        checkout=base/'checkout';product=checkout/'scripts/product';product.mkdir(parents=True)
        for name in ('cargo-tests.sh','test_results.py','m4shared.sh'):shutil.copy(ROOT/'scripts/product'/name,product/name)
        shutil.copytree(PKG,product/'m4measure',ignore=shutil.ignore_patterns('__pycache__'))
        shutil.copy(ROOT/'Cargo.toml',checkout/'Cargo.toml')
        for path in [checkout]+[os.path.join(d,n) for d,dirs,files in os.walk(checkout) for n in dirs+files]:
            os.chmod(path,os.stat(path).st_mode&~0o222)
        def restore():  # before base's own removal (registered earlier, run later); a scratch left elsewhere goes too
            for top in [base]+made:
                if top.exists():_user_writable(top)
            for top in made:shutil.rmtree(top,ignore_errors=True)
        self.addCleanup(restore)
        case=IntegrationDispatch('test_unwrapped_debug_only_is_78_and_failure_is_1');before=list(_SCRATCH_DIRS);failed=None
        with mock.patch.object(this,'ROOT',checkout),mock.patch.object(this,'PKG',product/'m4measure'):
            try:case.fixture()
            except OSError as exc:failed=exc
        made.extend(p for p in _SCRATCH_DIRS if p not in before)
        case.doCleanups()
        self.assertEqual(len(made),1,made)
        self.assertFalse(made[0].exists(),f'the fixture\'s scratch {made[0].name} is left behind (the fixture: {failed})')
        self.assertIsNone(failed,'the fixture writes into its copy of a read-only checkout')

class SampleEvaluation(unittest.TestCase):
    def test_thresholds_completeness_pending_and_self_report(self):
        import copy,derive
        samples=[{'seq':n,'marker':n,'emit_mono_ns':n*1000000000,'receive_mono_ns':n*1000000000+500000000,
                  'latency_ns':500000000} for n in range(10000)]
        facts={'status':'PASS','committed_seqs':list(range(10000)),'received_seqs':list(range(10000)),
               'inputs':[{'accepted_seq':n,'queued_seq':n+100,'rejected_seq':n+200} for n in range(100)],
               'kinds':{'tool':1,'decision':1,'acceptance':1},'clock':{'agent_boot_id':'boot','driver_boot_id':'boot',
               'agent_time_ns':1,'driver_time_ns':1},'auth':{'valid':200,'missing':403,'wrong':403,'host':403}}
        self.assertEqual(derive.evaluate('sse_fast',samples,facts)['status'],'PASS')
        self.assertEqual(derive.evaluate('sse_fast',samples[:999],facts)['reason'],'SAMPLE_COUNT')
        self.assertEqual(derive.evaluate('sse_fast',samples,dict(facts,status='FAIL'))['reason'],'SELF_REPORT_MISMATCH')
        missing=copy.deepcopy(facts);missing['received_seqs'].pop()
        self.assertEqual(derive.evaluate('sse_fast',samples,missing)['reason'],'INCOMPLETE_SEQS')
        slow=dict(facts,paused_mono=10,resumed_mono=40,load_started_mono=0,eof=False,rst=False,
                  max_pending_items=500,max_pending_bytes=1048576,oversized_events=0)
        self.assertEqual(derive.evaluate('sse_slow',samples,slow)['status'],'PASS')
        # M4T03R1-103: slow samples must be a subset of received_seqs, same as sse_fast SAMPLE_SEQ.
        # Ordering and the pending bounds stay in force; p95 is not judged on the slow stream.
        alien=[{**s,'seq':100000+s['seq']} for s in samples]
        self.assertEqual(derive.evaluate('sse_slow',alien,slow),{'status':'FAIL','reason':'SAMPLE_SEQ'})
        reversed_slow=dict(slow,received_seqs=list(reversed(slow['received_seqs'])))
        self.assertEqual(derive.evaluate('sse_slow',samples,reversed_slow)['reason'],'SLOW_STREAM')
        self.assertEqual(derive.evaluate('sse_slow',samples,dict(slow,max_pending_items=501))['reason'],'PENDING_BOUND')
        self.assertEqual(derive.evaluate('sse_slow',samples,dict(slow,max_pending_bytes=1048577))['reason'],'PENDING_BOUND')
        self.assertEqual(derive.evaluate('sse_slow',samples,dict(slow,resumed_mono=39))['reason'],'SLOW_STREAM')
        conflict=dict(facts,after=1,last_event_id=2,http_status=409,code='CONFLICT')
        self.assertEqual(derive.evaluate('sse_conflict',[],conflict)['status'],'PASS')
        self.assertEqual(derive.evaluate('sse_conflict',[],dict(conflict,http_status=200))['status'],'FAIL')

class TerminalLatencyJudgement(unittest.TestCase):
    """M4-T10 S0 (a): p95 of outer-terminal clock samples per terminal size (AC-015-05, AC-064-02; p95 = ascending rank
    ceil(0.95 N) from 1, CR-028 §5.1 and ADR-042 decision 2). Synthetic records: a component judgement, never a
    release measurement."""
    MS=1_000_000
    RENDERER={'pid':4242,'start_time':777}
    TIMER={'pid':5151,'start_time':888}

    def samples(self,kind='input',latencies=None,sizes=('80x24','180x40'),**over):
        latencies=[self.MS]*1000 if latencies is None else latencies
        out=[]
        for size in sizes:
            for n,lat in enumerate(latencies):
                s={'kind':kind,'size':size,'id':f'{size}/{n}','start_mono_ns':n*10**9,'visible_mono_ns':n*10**9+lat,
                   'latency_ns':lat,'clock':'outer_pty','timer':{'pid':5151,'start_time':888}}
                s.update(over);out.append(s)
        return out

    def judge(self,kind,samples,renderer=RENDERER,sent=None,timer=None):
        import judge
        if timer is None:timer=self.TIMER
        if sent is None:sent=self.sent_of(samples if isinstance(samples,list) else [])
        return judge.terminal_p95(kind,samples,renderer,sent,timer)

    def test_p95_rank_is_nearest_rank_ceil(self):
        import judge,math
        for n in range(1,200001):
            if judge.p95_rank(n)!=math.ceil(n*.95):
                self.fail(f'rank of {n}: {judge.p95_rank(n)} != ceil(0.95*{n})')
        self.assertEqual(judge.p95([7]),7)
        self.assertEqual(judge.p95([5,1,4,2,3]),5)  # ceil(4.75) = 5: the largest of five
        self.assertEqual(judge.p95(list(range(1,21))),19)
        self.assertEqual(judge.p95(list(range(1000,0,-1))),950)
        with self.assertRaises(ValueError):judge.p95([])
        limit=100*self.MS
        at=[limit+1]*50+[limit]*950   # rank 950 is the last sample at the limit
        self.assertEqual(self.judge('input',self.samples(latencies=at))['status'],'PASS')
        over=[limit+1]*51+[limit]*949  # rank 950 is the first sample over it
        decision=self.judge('input',self.samples(latencies=over))
        self.assertEqual((decision['status'],decision['reason']),('FAIL','LATENCY'))
        self.assertEqual(decision['sizes']['80x24'],{'count':1000,'p95_ns':limit+1})

    def test_under_count_per_size_is_failure(self):
        ok=self.samples()
        self.assertEqual(self.judge('input',ok)['status'],'PASS')
        decision=self.judge('input',[s for s in ok if s['id']!='80x24/999'])
        self.assertEqual((decision['status'],decision['reason']),('FAIL','SAMPLE_COUNT'))
        self.assertEqual((decision['counts'],decision['minimum']),({'80x24':999,'180x40':1000},1000))
        decision=self.judge('event',self.samples('event',latencies=[self.MS]*999))
        self.assertEqual((decision['reason'],decision['counts']),('SAMPLE_COUNT',{'80x24':999,'180x40':999}))
        one_size=self.samples(sizes=('80x24',),latencies=[self.MS]*2000)
        self.assertEqual(self.judge('input',one_size)['counts'],{'80x24':2000,'180x40':0})
        # AC-015-05 Given: both sizes, each >= 1000, for event as well as input (R-104). One size does not cover the other.
        one_event=self.samples('event',sizes=('80x24',),latencies=[self.MS]*1500)
        self.assertEqual((self.judge('event',one_event)['reason'],self.judge('event',one_event)['counts']),
                         ('SAMPLE_COUNT',{'80x24':1500,'180x40':0}))
        self.assertEqual(self.judge('event',[])['reason'],'SAMPLE_COUNT')
        dup=[dict(s,id='80x24/0') if s['id']=='80x24/1' else s for s in ok]
        decision=self.judge('input',dup)
        self.assertEqual((decision['reason'],decision['size']),('DUPLICATE_SAMPLE','80x24'))

    def test_renderer_clock_is_refused(self):
        for over,why in (({'clock':'renderer'},'label'),({'clock':None},'label'),
                         ({'timer':dict(self.RENDERER)},'identity'),({'timer':None},'identity')):
            with self.subTest(over=over):
                samples=self.samples();samples[1500].update(over)
                decision=self.judge('input',samples)
                self.assertEqual((decision['status'],decision['reason'],decision['why']),('FAIL','RENDERER_CLOCK',why))
        samples=self.samples();del samples[3]['clock']
        self.assertEqual(self.judge('input',samples)['reason'],'RENDERER_CLOCK')
        # R-106: a timer that is not the outer timer is CLOCK_SOURCE. Pid reuse of the renderer (same pid, other
        # start_time) is another process; it passes only when that identity is the outer timer the caller passed.
        decision=self.judge('input',self.samples(timer={'pid':4242,'start_time':778}))
        self.assertEqual((decision.get('status'),decision.get('reason')),('FAIL','CLOCK_SOURCE'))
        for renderer in (None,{},{'pid':4242},{'pid':True,'start_time':777}):
            with self.subTest(renderer=renderer):
                self.assertEqual(self.judge('input',self.samples(),renderer)['reason'],'OBSERVATION_INVALID')

    def test_input_and_event_limits(self):
        self.assertEqual(self.judge('input',self.samples())
                         ,{'status':'PASS','kind':'input','limit_ns':100*self.MS,
                           'sizes':{'80x24':{'count':1000,'p95_ns':self.MS},'180x40':{'count':1000,'p95_ns':self.MS}}})
        self.assertEqual(self.judge('input',self.samples(latencies=[100*self.MS]*1000))['status'],'PASS')
        decision=self.judge('input',self.samples(latencies=[100*self.MS+1]*1000))
        self.assertEqual((decision['reason'],decision['limit_ns']),('LATENCY',100*self.MS))
        self.assertEqual(self.judge('event',self.samples('event',latencies=[100*self.MS+1]*1000))['status'],'PASS')
        self.assertEqual(self.judge('event',self.samples('event',latencies=[500*self.MS]*1000))['status'],'PASS')
        decision=self.judge('event',self.samples('event',latencies=[500*self.MS+1]*1000))
        self.assertEqual((decision['reason'],decision['limit_ns']),('LATENCY',500*self.MS))
        mixed=self.samples(sizes=('80x24',))+self.samples(sizes=('180x40',),latencies=[100*self.MS+1]*1000)
        decision=self.judge('input',mixed)
        self.assertEqual(decision['reason'],'LATENCY')
        self.assertEqual(decision['sizes'],{'80x24':{'count':1000,'p95_ns':self.MS},'180x40':{'count':1000,'p95_ns':100*self.MS+1}})
        self.assertEqual(self.judge('render',self.samples('render'))['reason'],'KIND_UNKNOWN')
        self.assertEqual(self.judge('input',self.samples('event'))['reason'],'SAMPLE_INVALID')

    def test_malformed_samples_fail(self):
        cases=[({'latency_ns':True},'SAMPLE_INVALID'),({'latency_ns':1.0},'SAMPLE_INVALID'),({'size':'100x30'},'SAMPLE_INVALID'),
               ({'id':True},'SAMPLE_INVALID'),({'id':None},'SAMPLE_INVALID'),({'timer':{'pid':5151}},'RENDERER_CLOCK'),
               ({'start_mono_ns':5*10**9,'visible_mono_ns':0,'latency_ns':-5*10**9},'CLOCK_ORDER'),({'latency_ns':7},'LATENCY_INVALID')]
        for over,reason in cases:
            with self.subTest(over=over):
                samples=self.samples();samples[3].update(over)
                self.assertEqual(self.judge('input',samples)['reason'],reason)
        missing=self.samples();del missing[3]['visible_mono_ns']
        self.assertEqual(self.judge('input',missing)['reason'],'OBSERVATION_INVALID')
        self.assertEqual(self.judge('input',self.samples()+['x'])['reason'],'SAMPLE_INVALID')
        self.assertEqual(self.judge('input',None)['reason'],'OBSERVATION_INVALID')

    def sent_of(self,samples):
        sent={size:[] for size in ('80x24','180x40')}
        if not isinstance(samples,list):return sent
        for s in samples:
            if isinstance(s,dict) and s.get('size') in sent and s.get('id') not in sent[s['size']]:
                sent[s['size']].append(s['id'])
        return sent

    def test_sent_ids_must_match_seen_and_both_floors_hold(self):
        """R-103: sent ids per size that differ from the seen ids are SAMPLE_LOST (lost slowest sample, extra unknown
        id). The 1000 floor holds on sent and on seen, per size, for event as well as input (R-104, AC-015-05 Given)."""
        import judge
        def decide(kind,samples,sent):
            try:
                return judge.terminal_p95(kind,samples,self.RENDERER,sent,self.TIMER)
            except TypeError as exc:
                self.fail('expected FAIL SAMPLE_LOST or SAMPLE_COUNT from sent ids per size; '
                          'terminal_p95 does not take sent ids (%s)'%exc)
        with self.subTest('lost slowest'):
            fast=self.samples(latencies=[self.MS]*1000)
            sent={size:self.sent_of(fast)[size]+['%s/slow'%size] for size in ('80x24','180x40')}
            decision=decide('input',fast,sent)
            self.assertEqual((decision.get('status'),decision.get('reason')),('FAIL','SAMPLE_LOST'),decision)
            self.assertGreater(decision.get('missing',0),0)
        with self.subTest('unknown id'):
            extra=self.samples()
            extra.append(dict(extra[0],id='80x24/extra',start_mono_ns=10**15,visible_mono_ns=10**15+self.MS,latency_ns=self.MS))
            decision=decide('input',extra,self.sent_of(self.samples()))
            self.assertEqual((decision.get('status'),decision.get('reason'),decision.get('unknown')),
                             ('FAIL','SAMPLE_LOST',1),decision)
        with self.subTest('floor on both'):
            short=self.samples(latencies=[self.MS]*999)
            decision=decide('input',short,self.sent_of(short))
            self.assertEqual((decision.get('reason'),decision.get('counts')),
                             ('SAMPLE_COUNT',{'80x24':999,'180x40':999}),decision)
        with self.subTest('event floor per size'):
            one=self.samples('event',sizes=('80x24',),latencies=[self.MS]*1000)
            decision=decide('event',one,self.sent_of(one))
            self.assertEqual(decision.get('reason'),'SAMPLE_COUNT',decision)
            self.assertEqual(decision.get('counts'),{'80x24':1000,'180x40':0})

    def test_every_sample_timer_equals_the_outer_timer(self):
        """R-106: the caller passes the outer timer's (pid, start_time). Every sample's timer equals it, else
        CLOCK_SOURCE: a per-sample changing timer, or any other process. Renderer identity is still RENDERER_CLOCK."""
        import judge
        def decide(samples,timer):
            try:
                return judge.terminal_p95('input',samples,self.RENDERER,self.sent_of(samples),timer)
            except TypeError as exc:
                self.fail('expected FAIL CLOCK_SOURCE unless every sample timer equals the outer timer; '
                          'terminal_p95 does not take that identity (%s)'%exc)
        with self.subTest('changing timer'):
            changing=self.samples()
            changing[0]['timer']={'pid':9999,'start_time':1}
            changing[1]['timer']={'pid':9998,'start_time':2}
            decision=decide(changing,self.TIMER)
            self.assertEqual((decision.get('status'),decision.get('reason')),('FAIL','CLOCK_SOURCE'),decision)
        with self.subTest('another process'):
            other=self.samples(timer={'pid':8888,'start_time':8})
            decision=decide(other,self.TIMER)
            self.assertEqual((decision.get('reason'),decision.get('sample')),('CLOCK_SOURCE',0),decision)
        with self.subTest('pid reuse is the outer timer'):
            reused={'pid':4242,'start_time':778}
            samples=self.samples(timer=reused)
            decision=decide(samples,reused)
            self.assertEqual(decision.get('status'),'PASS',decision)
        with self.subTest('renderer is not clock source'):
            samples=self.samples()
            samples[4]['timer']=dict(self.RENDERER)
            decision=decide(samples,self.TIMER)
            self.assertEqual((decision.get('reason'),decision.get('why')),('RENDERER_CLOCK','identity'),decision)


class RssJudgement(unittest.TestCase):
    """M4-T10 S0 (b): AC-064-02 RSS bounds from recorded VmRSS ticks (CR-028 §5.1 观测与计数: host and TUI recorded
    separately, idle host+TUI <= 150 MiB, active each <= 256 MiB, VmRSS from /proc/<pid>/status and never
    memory.current). Coverage per phase is derived from the table 活动60s、idle10s，100ms采样 (lead ruling R-101/R-102):
    span >= duration - interval, every adjacent gap <= 2 intervals, mean interval <= 1.05 intervals. Synthetic records."""
    MIB=1024  # KiB per MiB: /proc/<pid>/status reports VmRSS in kB
    STEP=100_000_000

    def ticks(self,idle=(70*1024,70*1024),active=(200*1024,200*1024),n_idle=100,n_active=600,idle_step=STEP,active_step=STEP):
        out,t=[],10**9
        for phase,(host,tui),n,step in (('idle',idle,n_idle,idle_step),('active',active,n_active,active_step)):
            for _ in range(n):
                out.append({'phase':phase,'t_mono_ns':t,'source':'proc_status_vmrss',
                            'host':{'pid':300,'start_time':30,'vm_rss_kib':host},'tui':{'pid':400,'start_time':40,'vm_rss_kib':tui}})
                t+=step
        return out

    def judge(self,ticks):
        import judge
        return judge.rss_bounds(ticks)

    def test_idle_total_and_active_each_are_not_swapped(self):
        M=self.MIB
        self.assertEqual(self.judge(self.ticks()),{'status':'PASS',
            'idle':{'count':100,'span_ns':9_900_000_000,'max_gap_ns':self.STEP,'max_total_kib':140*M,'max_host_kib':70*M,'max_tui_kib':70*M},
            'active':{'count':600,'span_ns':59_900_000_000,'max_gap_ns':self.STEP,'max_host_kib':200*M,'max_tui_kib':200*M},
            'identities':{'host':[[300,30]],'tui':[[400,40]]}})
        self.assertEqual(self.judge(self.ticks(idle=(75*M,75*M)))['status'],'PASS')
        decision=self.judge(self.ticks(idle=(75*M,75*M+1)))
        self.assertEqual((decision['status'],decision['reason'],decision['max_total_kib']),('FAIL','RSS_IDLE',150*M+1))
        self.assertEqual(self.judge(self.ticks(idle=(140*M,20*M)))['reason'],'RSS_IDLE')
        ticks=self.ticks();ticks[50]['tui']['vm_rss_kib']=81*M
        self.assertEqual(self.judge(ticks)['reason'],'RSS_IDLE')
        self.assertEqual(self.judge(self.ticks(active=(256*M,256*M)))['status'],'PASS')
        decision=self.judge(self.ticks(active=(10*M,256*M+1)))
        self.assertEqual((decision['reason'],decision['role'],decision['max_kib']),('RSS_ACTIVE','tui',256*M+1))
        self.assertEqual(self.judge(self.ticks(active=(256*M+1,10*M)))['role'],'host')

    def test_memory_current_is_not_rss(self):
        for source in ('cgroup_memory_current','memory.current',None):
            with self.subTest(source=source):
                ticks=self.ticks();ticks[0]['source']=source
                self.assertEqual(self.judge(ticks)['reason'],'RSS_SOURCE')
        ticks=self.ticks();del ticks[699]['source']
        self.assertEqual(self.judge(ticks)['reason'],'RSS_SOURCE')

    def test_missing_or_malformed_ticks_fail(self):
        for role in ('host','tui'):
            with self.subTest(role=role):
                ticks=self.ticks();del ticks[10][role]
                decision=self.judge(ticks)
                self.assertEqual((decision['reason'],decision['role']),('RSS_SAMPLE_MISSING',role))
                ticks=self.ticks();ticks[10][role]=None
                self.assertEqual(self.judge(ticks)['reason'],'RSS_SAMPLE_MISSING')
        for field,value in (('vm_rss_kib','1024'),('vm_rss_kib',True),('vm_rss_kib',0),('vm_rss_kib',-1),('pid',0),('start_time',None)):
            with self.subTest(field=field,value=value):
                ticks=self.ticks();ticks[10]['host'][field]=value
                self.assertEqual(self.judge(ticks)['reason'],'SAMPLE_INVALID')
        ticks=self.ticks();ticks[10]['t_mono_ns']=ticks[9]['t_mono_ns']
        self.assertEqual(self.judge(ticks)['reason'],'SAMPLE_INVALID')
        ticks=self.ticks();ticks[10]['phase']='warm'
        self.assertEqual(self.judge(ticks)['reason'],'SAMPLE_INVALID')
        self.assertEqual(self.judge(self.ticks()+['x'])['reason'],'SAMPLE_INVALID')
        self.assertEqual(self.judge([])['reason'],'RSS_COVERAGE')
        self.assertEqual(self.judge(None)['reason'],'OBSERVATION_INVALID')

    def test_coverage_follows_the_sampling_plan(self):
        # R-101: the tick-count minimum is retired. 99 idle ticks at 102 ms (span 9.996 s) and 599 active ticks at
        # 102 ms (span 60.996 s) meet span, gap and rate.
        decision=self.judge(self.ticks(n_idle=99,idle_step=102_000_000))
        self.assertEqual((decision.get('status'),(decision.get('idle') or {}).get('count'),
                          (decision.get('idle') or {}).get('span_ns')),('PASS',99,9_996_000_000),decision)
        decision=self.judge(self.ticks(n_active=599,active_step=102_000_000))
        self.assertEqual((decision.get('status'),(decision.get('active') or {}).get('count'),
                          (decision.get('active') or {}).get('span_ns')),('PASS',599,60_996_000_000),decision)
        decision=self.judge(self.ticks(idle_step=50_000_000))  # 100 ticks over 4.95 s: span fails
        self.assertEqual((decision['reason'],decision['phase'],decision.get('part'),decision['span_ns']),
                         ('RSS_COVERAGE','idle','span',4_950_000_000))
        decision=self.judge(self.ticks(active_step=99_000_000))  # 600 ticks over 59.301 s
        self.assertEqual((decision['reason'],decision['phase'],decision.get('part')),('RSS_COVERAGE','active','span'))
        missing=self.judge(self.ticks(n_active=0))
        self.assertEqual((missing['reason'],missing.get('part'),missing.get('phase')),('RSS_COVERAGE','span','active'))
        self.assertEqual(self.judge(self.ticks(n_idle=0)).get('part'),'span')

    def _rows(self,phase,times,rss):
        host,tui=rss
        return [{'phase':phase,'t_mono_ns':t,'source':'proc_status_vmrss',
                 'host':{'pid':300,'start_time':30,'vm_rss_kib':host},
                 'tui':{'pid':400,'start_time':40,'vm_rss_kib':tui}} for t in times]

    def _pair(self,idle_times,active_times):
        return self._rows('idle',idle_times,(70*self.MIB,70*self.MIB))+self._rows('active',active_times,(200*self.MIB,200*self.MIB))

    def test_full_phase_sampler_at_100_5ms_active_and_102ms_idle_passes(self):
        """Reviewer P8 after R-101: a sampler that runs the whole phase at 102 ms idle and 100.5 ms active passes.
        The retired tick-count gate (idle >= 100, active >= 600) rejected both."""
        def elapsed(interval,duration):
            return [k*interval for k in range(100000) if k*interval<duration]
        idle,active=elapsed(102_000_000,10_000_000_000),elapsed(100_500_000,60_000_000_000)
        self.assertEqual((len(idle),len(active)),(99,598))
        decision=self.judge(self._pair(idle,[20_000_000_000+t for t in active]))
        self.assertEqual((decision.get('status'),(decision.get('idle') or {}).get('count'),
                          (decision.get('active') or {}).get('count')),('PASS',99,598),decision)

    def test_sampling_hole_is_coverage_gap(self):
        """Reviewer P3 after R-102: a 9.9 s idle hole and a 59.9 s active hole are RSS_COVERAGE part=gap.
        Count and span still hold, which is why the old gate passed them."""
        hole_idle=list(range(0,98))+[9_900_000_000,9_900_000_001]
        steady_active=[10**15+i*self.STEP for i in range(600)]
        decision=self.judge(self._pair(hole_idle,steady_active))
        self.assertEqual((decision.get('status'),decision.get('reason'),decision.get('part'),decision.get('phase')),
                         ('FAIL','RSS_COVERAGE','gap','idle'),decision)
        self.assertGreater(decision.get('max_gap_ns') or 0,2*self.STEP)
        hole_active=list(range(20_000_000_000,20_000_000_000+598))+[79_900_000_000,79_900_000_001]
        steady_idle=[i*self.STEP for i in range(100)]
        decision=self.judge(self._pair(steady_idle,hole_active))
        self.assertEqual((decision.get('status'),decision.get('reason'),decision.get('part'),decision.get('phase')),
                         ('FAIL','RSS_COVERAGE','gap','active'),decision)
        self.assertGreater(decision.get('max_gap_ns') or 0,2*self.STEP)

    def test_gap_limit_is_two_intervals_both_sides(self):
        """Every adjacent gap <= 2 x 100 ms. Exactly 200 ms passes; 200 ms + 1 ns is RSS_COVERAGE part=gap."""
        def times(extra):
            out=[0]
            for i in range(99):
                out.append(out[-1]+(200_000_000+extra if i==40 else 100_000_000))
            return out
        active=[10**15+i*self.STEP for i in range(600)]
        exact=self.judge(self._pair(times(0),active))
        self.assertEqual(exact.get('status'),'PASS',exact)
        over=self.judge(self._pair(times(1),active))
        self.assertEqual((over.get('status'),over.get('reason'),over.get('part'),over.get('phase')),
                         ('FAIL','RSS_COVERAGE','gap','idle'),over)

    def test_rate_limit_is_one_point_zero_five_intervals_both_sides(self):
        """Mean interval <= 1.05 x 100 ms, i.e. (count-1)*21*interval >= span*20. Equality passes; +1 ns is part=rate."""
        step=105_000_000
        exact_times=[i*step for i in range(100)]
        over_times=exact_times[:-1]+[exact_times[-1]+1]
        active=[10**15+i*self.STEP for i in range(600)]
        exact=self.judge(self._pair(exact_times,active))
        self.assertEqual(exact.get('status'),'PASS',exact)
        over=self.judge(self._pair(over_times,active))
        self.assertEqual((over.get('status'),over.get('reason'),over.get('part'),over.get('phase')),
                         ('FAIL','RSS_COVERAGE','rate','idle'),over)

    def test_host_restart_is_a_new_identity(self):
        ticks=self.ticks()
        for t in ticks[400:]:t['host']=dict(t['host'],pid=301,start_time=31)
        decision=self.judge(ticks)
        self.assertEqual(decision['status'],'PASS')
        self.assertEqual(decision['identities'],{'host':[[300,30],[301,31]],'tui':[[400,40]]})


class CoalesceJudgement(unittest.TestCase):
    """M4-T10 S0 (c): AC-015-05 coalescing windows from recorded window records: each closes at 50 ms or 16 KiB,
    whichever first; tool/decision/acceptance counts complete; no lost keys or duplicate submits (CR-028 §5.1 table
    最长50 ms或16 KiB先到). Synthetic records."""
    MS=1_000_000

    def windows(self,n=30,duration=10*MS,size=4096):
        out=[]
        for i in range(n):
            opened=i*100*self.MS
            out.append({'opened_mono_ns':opened,'closed_mono_ns':opened+duration,'bytes':size,
                        'key_events':{'tool':int(i%3==0),'decision':int(i%3==1),'acceptance':int(i%3==2)}})
        return out

    def facts(self,**over):
        keys=[f'k{i}' for i in range(50)]
        f={'key_events':{'tool':10,'decision':10,'acceptance':10},'keys_sent':keys,'keys_seen':list(keys),
           'submits_sent':['s0','s1'],'submits_committed':['s0','s1']}
        f.update(over);return f

    def judge(self,windows,facts):
        import judge
        return judge.coalesce_windows(windows,facts)

    def test_each_window_closes_at_fifty_ms_or_sixteen_kib(self):
        self.assertEqual(self.judge(self.windows(),self.facts()),{'status':'PASS','windows':30,'max_duration_ns':10*self.MS,
            'max_bytes':4096,'key_events':{'tool':10,'decision':10,'acceptance':10},'keys':50,'submits':2})
        self.assertEqual(self.judge(self.windows(duration=50*self.MS,size=16384),self.facts())['status'],'PASS')
        w=self.windows();w[7]['closed_mono_ns']=w[7]['opened_mono_ns']+50*self.MS+1
        decision=self.judge(w,self.facts())
        self.assertEqual((decision['reason'],decision['window'],decision['duration_ns']),('WINDOW_TIME',7,50*self.MS+1))
        w=self.windows(duration=self.MS);w[8]['bytes']=16385
        decision=self.judge(w,self.facts())
        self.assertEqual((decision['reason'],decision['window'],decision['bytes']),('WINDOW_BYTES',8,16385))

    def test_window_records_are_present_and_ordered(self):
        self.assertEqual(self.judge([],self.facts())['reason'],'WINDOWS_MISSING')
        def closed_first(w):w[4]['closed_mono_ns']=w[4]['opened_mono_ns']-1
        def overlap(w):
            w[3]['opened_mono_ns']=w[2]['closed_mono_ns']-1;w[3]['closed_mono_ns']=w[3]['opened_mono_ns']+self.MS
        def bool_bytes(w):w[5]['bytes']=True
        def negative_bytes(w):w[5]['bytes']=-1
        def no_kind(w):del w[6]['key_events']['decision']
        def bool_count(w):w[6]['key_events']['tool']=True
        def not_a_record(w):w[6]='x'
        for change in (closed_first,overlap,bool_bytes,negative_bytes,no_kind,bool_count,not_a_record):
            with self.subTest(change=change.__name__):
                w=self.windows();change(w)
                self.assertEqual(self.judge(w,self.facts())['reason'],'WINDOW_INVALID')
        touching=self.windows(duration=100*self.MS)  # the next window opens when the previous one closes
        self.assertEqual(self.judge(touching,self.facts())['reason'],'WINDOW_TIME')
        touching=self.windows(duration=50*self.MS)
        for i,w in enumerate(touching):w['opened_mono_ns'],w['closed_mono_ns']=i*50*self.MS,(i+1)*50*self.MS
        self.assertEqual(self.judge(touching,self.facts())['status'],'PASS')
        self.assertEqual(self.judge(None,self.facts())['reason'],'OBSERVATION_INVALID')

    def test_key_event_counts_are_complete(self):
        w=self.windows();w[0]['key_events']['tool']=0
        decision=self.judge(w,self.facts())
        self.assertEqual((decision['reason'],decision['kind'],decision['expected'],decision['seen']),('KEY_EVENT_COUNT','tool',10,9))
        w=self.windows();w[1]['key_events']['decision']=2
        self.assertEqual(self.judge(w,self.facts())['seen'],11)
        w=self.windows()
        for x in w:x['key_events']['acceptance']=0
        decision=self.judge(w,self.facts(key_events={'tool':10,'decision':10,'acceptance':0}))  # the boundary was never inserted
        self.assertEqual((decision['reason'],decision['kind'],decision['expected']),('KEY_EVENT_COUNT','acceptance',0))
        self.assertEqual(self.judge(self.windows(),self.facts(key_events={'tool':10,'decision':10}))['reason'],'OBSERVATION_INVALID')

    def test_no_lost_keys_or_duplicate_submits(self):
        keys=[f'k{i}' for i in range(50)]
        cases=[({'keys_seen':keys[:-1]},'KEY_LOST'),({'keys_seen':keys+['k3']},'KEY_DUPLICATE'),
               ({'keys_seen':keys+['zz']},'KEY_UNEXPECTED'),({'submits_committed':['s0']},'SUBMIT_LOST'),
               ({'submits_committed':['s0','s1','s1']},'DUPLICATE_SUBMIT'),({'submits_committed':['s0','s1','s9']},'SUBMIT_UNEXPECTED'),
               ({'keys_sent':[],'keys_seen':[]},'OBSERVATION_INVALID'),({'keys_sent':keys+['k0']},'OBSERVATION_INVALID'),
               ({'submits_sent':['s0','s0']},'OBSERVATION_INVALID'),({'keys_seen':keys[:-1]+[True]},'OBSERVATION_INVALID')]
        for over,reason in cases:
            with self.subTest(over=over):
                self.assertEqual(self.judge(self.windows(),self.facts(**over))['reason'],reason)
        # R-105: the S3 load submits at least once. Empty submits_sent is SUBMITS_MISSING, not a vacuous pass.
        decision=self.judge(self.windows(),self.facts(submits_sent=[],submits_committed=[]))
        self.assertEqual((decision.get('status'),decision.get('reason')),('FAIL','SUBMITS_MISSING'))
        decision=self.judge(self.windows(),self.facts(submits_sent=[],submits_committed=['s0']))
        self.assertEqual(decision.get('reason'),'SUBMITS_MISSING')


class MeasuredRowShape(unittest.TestCase):
    """M4-T10 S0 (d): the evaluated release row the T05/T07/T10 sub-cases will produce, in collect.py's shape (the
    decision of derive.result plus test_id, subscenario, path) with the samples' digests, and its m4-measurements.json
    `samples` descriptors (ADR-042 decision 5)."""
    REF={'path':'m4/tui/input-80x24.jsonl','sha256':'0'*63+'a','lines':2000}

    def test_row_carries_the_decision_and_the_sample_digests(self):
        import derive,judge
        row=judge.measured_row('TEST-015-05','input_p95','80x24',derive.result('PASS',kind='input',limit_ns=100_000_000),[self.REF])
        self.assertEqual(row,{'status':'PASS','kind':'input','limit_ns':100_000_000,'test_id':'TEST-015-05',
                              'subscenario':'input_p95','path':'80x24','samples':[self.REF]})
        self.assertEqual(judge.descriptors(row),[{'subscenario':'input_p95','path':'80x24','file':self.REF['path'],
                                                  'sha256':self.REF['sha256'],'lines':2000,'reason':None}])
        failed=judge.measured_row('TEST-064-02','rss','idle',derive.result('FAIL','RSS_IDLE',max_total_kib=1),[self.REF])
        self.assertEqual((failed['status'],failed['reason'],failed['max_total_kib'],failed['samples']),('FAIL','RSS_IDLE',1,[self.REF]))
        self.assertEqual(judge.descriptors(failed)[0]['reason'],'RSS_IDLE')
        early=judge.measured_row('TEST-064-02','rss','idle',derive.result('FAIL','RSS_COVERAGE'),[])
        self.assertEqual(judge.descriptors(early),[{'subscenario':'rss','path':'idle','file':None,'sha256':None,'lines':0,
                                                    'reason':'RSS_COVERAGE'}])
        self.assertEqual(json.loads(json.dumps(row)),row)

    def test_pass_without_sample_digests_is_failure(self):
        import derive,judge
        row=judge.measured_row('TEST-015-05','input_p95','80x24',derive.result('PASS'),[])
        self.assertEqual((row['status'],row['reason'],row['samples']),('FAIL','SAMPLE_DIGEST_MISSING',[]))
        bad=[dict(self.REF,path='/abs/x.jsonl'),dict(self.REF,path='m4/../x.jsonl'),dict(self.REF,path=''),
             dict(self.REF,sha256='A'*64),dict(self.REF,sha256='0'*63),dict(self.REF,lines=True),dict(self.REF,lines=-1),
             {'path':self.REF['path'],'sha256':self.REF['sha256']},dict(self.REF,extra=1),'x']
        for ref in bad:
            with self.subTest(ref=ref):
                row=judge.measured_row('TEST-015-05','input_p95','80x24',derive.result('PASS'),[self.REF,ref])
                self.assertEqual((row['status'],row['reason']),('FAIL','SAMPLE_REF_INVALID'))
        with self.subTest('failed reason kept off the cause key'):
            row=judge.measured_row('TEST-015-05','input_p95','80x24',derive.result('FAIL','LATENCY'),[bad[0]])
            self.assertEqual((row['status'],row['reason'],row.get('failed_reason')),('FAIL','SAMPLE_REF_INVALID','LATENCY'))
            self.assertNotIn('cause',row)
        with self.subTest('original cause survives'):
            # R-108: a FAIL decision's own cause stays; the judgement reason is kept under failed_reason.
            kept=judge.measured_row('TEST-064-02','rss','idle',
                                    derive.result('FAIL','RSS_IDLE',cause='original-cause',max_total_kib=1),[bad[0]])
            self.assertEqual((kept['status'],kept['reason'],kept.get('cause'),kept.get('failed_reason')),
                             ('FAIL','SAMPLE_REF_INVALID','original-cause','RSS_IDLE'))
        with self.subTest('trailing newline sha256'):
            # R-107: fullmatch rejects a trailing newline; SHA256.match would accept it.
            newline=dict(self.REF,sha256='a'*64+'\n')
            row=judge.measured_row('TEST-015-05','input_p95','80x24',derive.result('PASS'),[newline])
            self.assertEqual((row.get('status'),row.get('reason')),('FAIL','SAMPLE_REF_INVALID'))
            self.assertIsNone(judge.SHA256.fullmatch('a'*64+'\n'))
            self.assertTrue(judge.SHA256.match('a'*64+'\n'))

    def test_row_refuses_foreign_ids_tokens_and_statuses(self):
        import derive,judge
        with self.assertRaises(ValueError):
            judge.measured_row('TEST-064-05','sse_fast','service',derive.result('PASS'),[self.REF])
        for sub,path in (('Input','80x24'),('input_p95',''),('input p95','80x24'),('input_p95','80x24]'),(None,'80x24')):
            with self.subTest(sub=sub,path=path),self.assertRaises(ValueError):
                judge.measured_row('TEST-015-05',sub,path,derive.result('PASS'),[self.REF])
        for decision in ({'status':'SKIPPED'},{'status':'PASS','reason':'X'},{'status':'FAIL'},
                         {'status':'PASS','test_id':'TEST-015-05'},{'status':'PASS','samples':[]},None):
            with self.subTest(decision=decision),self.assertRaises(ValueError):
                judge.measured_row('TEST-015-05','input_p95','80x24',decision,[self.REF])


# DC-T10-S4 R2. Independent inventory for the integration fixtures, in result-file order.
T10_C, T10_A1, T10_A2 = 'TEST-015-05', 'TEST-064-01', 'TEST-064-02'
T10_DEBUG = {
    T10_C: [],
    T10_A1: [
        'test_064_01_busy', 'test_064_01_noise', 'test_064_01_cleanup',
        'test_064_01_inputs_pages_fixed_h', 'test_064_01_inputs_cursor_binding', 'test_064_01_inputs_generation_410',
        'test_064_01_inputs_empty_and_last_page',
        'ui_queries::cr044_fanout::test_064_01_cr044_host_sigkill_at_each_fanout_sub_batch_103_302',
        'test_064_01_migration_003_rolls_back_and_reopens', 'test_064_01_newer_database_refused_78_unchanged'],
    T10_A2: ['test_064_02_rss_a_host_gives_back_what_large_answers_took',
             't10tx_pty::test_064_02_retained_descriptors_and_body_bytes'],
}
T10_RELEASE = {
    T10_C: [['tui-block', k] for k in ('input', 'event', 'keys', 'windows', 'start_identity')],
    T10_A1: [['fixture', 'fixture'], ['fixture', 'old_binary'],
             ['scale', 'backfill'], ['scale', 'rebuild_control'], ['scale', 'query_p95'], ['scale', 'paging'],
             ['scale', 'explain'], ['enospc', 'range'], ['enospc', 'disk'], ['enospc', 'rotation'],
             ['enospc', 'reference'], ['tui-block', 'virtual'], ['tui-block', 'slow']],
    T10_A2: [['tui-block', k] for k in ('input', 'rss', 'markers', 'anchors', 'cache')],
}


def t10_evaluation():
    return {(t, sub, path): {'status': 'PASS'} for t, pairs in T10_RELEASE.items() for sub, path in pairs}


def t10_names():
    return [(t, f'm4_measure::{t.lower().replace("-", "_")}_{s}[{p}]') for t, s, p in t10_evaluation()]


class S0DeriveUnchanged(unittest.TestCase):
    """Keep earlier rows byte-identical. S4 replaces only T10's debug inventory and three placeholders; M4-T07 S5b
    delivered TEST-015-03: its debug names and its paste RSS row stand here in place of its placeholder."""
    DELIVERED_015_03=tuple('test_015_03_'+n for n in (
        'a_later_session_of_an_attempt_moves_no_delivered_text_at_its_h',
        'a_non_send_input_command_padded_with_json_whitespace_to_3_mib_is_400_before_any_write',
        'a_prompt_text_that_would_overflow_its_frame_or_the_context_budget_is_carried_as_a_file',
        'a_refused_request_keeps_the_draft_and_writes_nothing',
        'a_session_of_two_runs_has_the_delivered_texts_of_both',
        'a_text_sent_from_this_terminal_is_the_block_a_reopened_one_and_the_focus_show',
        'an_8_mib_send_input_is_read_to_its_limit_and_one_byte_more_is_400',
        'an_attempts_timeline_has_a_text_from_its_delivery_on_and_keeps_its_pages',
        'an_open_focus_gets_each_delivered_text_once_as_a_reopened_one_shows_it',
        'an_unreadable_file_or_a_digest_mismatch_rejects_a_prompt_carried_input_explicitly',
        'an_unreadable_file_or_a_digest_mismatch_rejects_the_input_explicitly',
        'each_adapter_sends_inline_up_to_256_kib_and_a_reference_for_1_mib',
        'equal_segments_at_two_offsets_are_shown_and_exported_by_offset',
        'focus_expands_the_accepted_text_of_a_file_delivery_for_each_adapter',
        'legal_paste_ctrl_c_and_slash_are_data',
        'low_space_before_the_file_keeps_an_accepted_input_queued_with_the_diagnostic',
        'paste_of_exactly_one_mib_waits_for_enter_and_one_byte_more_is_refused',
        'paste_split_at_utf8_crlf_and_marker_boundaries',
        'the_prompt_carries_an_inline_text_as_itself_and_a_file_text_as_its_reference_once_after_low_space',
        'the_same_text_twice_is_two_blocks_in_workspace_and_focus_and_a_replay_adds_none',
        'two_inputs_with_the_same_text_keep_two_blocks_and_a_replayed_input_id_keeps_one',
        'unfinished_64_mib_paste_holds_at_most_the_limit',
        'unfinished_paste_then_signal_exits_without_sending',
        'workspace_expands_the_accepted_text_of_a_file_delivery_for_each_adapter',
        'worst_case_escaping_under_256_kib_goes_to_a_file_and_quotes_stay_inline'))
    WRAPPED={'wrapped':True,'reference':compared_reference(),'t05':block_evaluation(),'t10':t10_evaluation(),'teardown':{'ok':True},'admission_record':{'ok':True,'verdict':{'status':'OK'}}}
    BASELINE=[('TEST-064-05','test_064_05_uncommitted_invisible','PASS',None),
              ('TEST-064-05','test_064_05_byte_bounded_batches','PASS',None),
              ('TEST-064-05','test_064_05_conflict_409','PASS',None),
              ('TEST-064-05','test_064_05_env_mismatch_skipped_78','PASS',None),
              ('TEST-012-01','t05::test_012_01_parametric_block_producer_markers_and_frame_bounds','PASS',None),
              ('TEST-012-01','t05::test_012_01_eight_kinds_product_pty_retained_bounds_and_draft','PASS',None),
              ('TEST-012-01','t05::test_012_01_t05_driver_captures_replays_and_restores_socket','PASS',None),
              ('TEST-012-01','t05::test_012_01_seventh_role_and_eight_product_blocks','PASS',None),
              ('TEST-012-01','test_012_01_env_mismatch_skipped_78','PASS',None),
              *(('TEST-015-03',n,'PASS',None) for n in DELIVERED_015_03),
              *((t,n,'PASS',None) for t,names in T10_DEBUG.items() for n in names),
              ('TEST-064-05','m4_measure::test_064_05_sse_fast[service]','PASS',None),
              ('TEST-064-05','m4_measure::test_064_05_sse_fast[scope]','PASS',None),
              ('TEST-064-05','m4_measure::test_064_05_sse_slow[service]','PASS',None),
              ('TEST-064-05','m4_measure::test_064_05_sse_slow[scope]','PASS',None),
              ('TEST-064-05','m4_measure::test_064_05_sse_reconnect[service]','PASS',None),
              ('TEST-064-05','m4_measure::test_064_05_sse_reconnect[scope]','PASS',None),
              ('TEST-064-05','m4_measure::test_064_05_sse_conflict[service]','PASS',None),
              ('TEST-064-05','m4_measure::test_064_05_sse_conflict[scope]','PASS',None),
              *(('TEST-012-01',f'm4_measure::test_012_01_blocks_{k}[t05-blocks]','PASS',None) for k in BLOCKS),
              ('TEST-015-03','m4_measure::test_015_03_paste_rss[direct]','PASS',None),
              *((t,n,'PASS',None) for t,n in t10_names())]

    def inputs(self):
        import derive
        debug=[{'schema_version':'1.0','test_id':t,'name':n,'status':'PASS'} for t,q in derive.REQUIRED.items() for n in q['debug']]
        release=[{'test_id':'TEST-064-05','subscenario':s,'path':p,'status':'PASS'} for s in derive.SSE for p in derive.PATHS]
        return debug,release+[dict(PASTE_ROW)]

    def test_s0_derive_rows_match_the_main_baseline(self):
        import derive
        self.assertNotIn(None,[q['release'] for q in derive.REQUIRED.values()])
        debug,release=self.inputs()
        rows,code=derive.derive(debug,release,**self.WRAPPED)
        self.assertEqual(code,0)
        self.assertEqual([(r['test_id'],r['name'],r['status'],r.get('detail')) for r in rows],self.BASELINE)
        noise=lambda was:json.dumps({'reason':'MEASUREMENT_NOISE','classes':['lock_coverage_unverifiable'],'was':was},separators=(',',':'))
        rows,code=derive.derive(debug,release,wrapped=False,t05=block_evaluation(),t10=t10_evaluation())
        self.assertEqual(code,78)
        self.assertEqual([(r['test_id'],r['name'],r['status'],r.get('detail')) for r in rows],
                         [(t,n,'SKIPPED',noise(s)) for t,n,s,_ in self.BASELINE])

    def test_s0_judged_pass_rows_never_reach_a_release_pass(self):
        import derive,judge
        debug,release=self.inputs()
        ref={'path':'m4/tui/samples.jsonl','sha256':'0'*64,'lines':1000}
        judged=[judge.measured_row(t,'s0_probe','80x24',derive.result('PASS'),[ref]) for t in judge.OWNED]
        self.assertEqual([r['status'] for r in judged],['PASS']*5)
        for kw in (self.WRAPPED,{'wrapped':False}):
            with self.subTest(wrapped=kw['wrapped']):
                rows=derive.derive(debug,release+judged,**kw)
                self.assertEqual(rows,derive.derive(debug,release,**kw))
                self.assertEqual([r for r in rows[0] if 's0_probe' in r['name']],[])

    def test_owned_keeps_the_same_five_ids_without_064_05(self):
        """R-110/Q12: the S0 helper still accepts T05 ids. Only T05's dedicated evaluation pays its rows."""
        import derive,judge
        bound={t for t,q in derive.REQUIRED.items() if q['release'] is None}-{'TEST-064-05'}
        self.assertEqual(bound,set())   # every obligation is delivered
        self.assertEqual(set(judge.OWNED),{'TEST-012-01','TEST-015-03',*T10_DEBUG})
        self.assertNotIn('TEST-064-05',judge.OWNED)

class FixtureVerification(unittest.TestCase):
    """F2 independent constants and entry contracts; component inputs, never release acceptance."""
    def test_fixture_verify_replaces_the_budgeted_build_phase(self):
        self.assertEqual(phases.PHASES,('debug_integration','release_build','fixture_verify','backfill','measure'))
        self.assertEqual(phases.CAPPED,{'fixture_verify':600,'backfill':600})
        limits={p:100 for p in phases.PHASES}
        self.assertEqual(phases.validate(limits),limits)
        with self.assertRaises(phases.LimitsError):
            phases.validate(dict(limits,fixture_verify=601))

    def test_feasibility_with_non_object_phase_limits_is_reference_incomplete(self):
        # M4T03F2-101: a non-object m4_reference.phase_limits on the feasibility path is REFERENCE_INCOMPLETE with a
        # phase record and nothing started, never an uncaught AttributeError.
        from unittest.mock import patch
        for bad in (None,[],'600',600):
            with self.subTest(phase_limits=bad):
                d=tmpdir(self);env=d/'environment.json';out=d/'out'
                env.write_text(json.dumps({'m4_reference':{'phase_limits':bad}}))
                marker=d/'started';said=[]
                with patch.dict(os.environ,{'HOH_EVIDENCE_DIR':str(out),'HOH_M4_OUT':str(out),'HOH_M4_LOCKS':'component',
                                           'HOH_M4_FEASIBILITY':'1','HOH_M4_WORK_MONO':str(time.monotonic()+60)}), \
                     patch.object(phases.locks,'verify_inherited',return_value={'exec_id':'f2fix1','gate':False}):
                    os.environ.pop('HOH_M4_EXEC_ID',None)
                    rc=phases.run_phase('fixture_verify',['touch',str(marker)],env,None,said.append)
                self.assertEqual(rc,1,said)
                rec=json.loads((out/'m4/phases/fixture_verify.json').read_text())
                self.assertEqual((rec['status'],rec['started']),('FAIL',None),rec)
                self.assertIn('REFERENCE_INCOMPLETE',rec['detail'])
                self.assertFalse(marker.exists())

    def test_guardian_starts_backfill_and_measure_only_after_fixture_verify_passed(self):
        # M4T03F2-004: fail closed. Unless fixture_verify ended PASS (it never ran, its runner died before phase_end,
        # or it failed), the guardian refuses backfill and measure. A dry run (formal=false) carries its own limits.
        import guardian
        def make():
            d=tmpdir(self);(d/'state').mkdir();g=guardian.Guardian(d/'state',d/'sock')
            now=time.monotonic()
            g.hello={'exec_id':'f2fix1','declared_cgroups':[],
                     'deadlines':{'work_mono':now+30,'cleanup_mono':now+60,'segment_deadline_mono':now+50}}
            g.manifest=lifecycle.Manifest({});g.sample_start=now;self.addCleanup(g.manifest.close)
            return g
        def start(g,phase,**extra):
            return g.handle({'op':'phase_start','phase':phase,'limit_seconds':5,'started_mono':time.monotonic(),**extra},[])
        def end(g,phase,status):
            self.assertTrue(g.handle({'op':'phase_end','phase':phase,'status':status,'elapsed_s':1},[])['ok'])
        for verified in (None,'runner died before phase_end','FAIL'):
            for phase in ('backfill','measure'):
                with self.subTest(fixture_verify=verified,phase=phase):
                    g=make()
                    if verified:
                        self.assertTrue(start(g,'fixture_verify')['ok'])
                        if verified=='FAIL':
                            end(g,'fixture_verify','FAIL')
                    reply=start(g,phase)
                    self.assertFalse(reply['ok'],reply)
                    self.assertIn('fixture_verify',reply['error'])
                    self.assertNotIn(phase,g.phases)
        g=make();self.assertTrue(start(g,'fixture_verify')['ok']);end(g,'fixture_verify','PASS')
        self.assertTrue(start(g,'backfill')['ok'])
        end(g,'backfill','FAIL')  # a non-timeout backfill failure does not suppress measure
        self.assertTrue(start(g,'measure')['ok'])
        self.assertTrue(start(make(),'measure',dry_run=True)['ok'])

    def test_scripts_pass_only_known_phase_keys(self):
        # M4T03F2-104: after a phase rename no script may still pass the old key (phases.validate refuses it at run
        # time). Python literals naming at least two phases, and shell `phase <name> --` / `for phase in` lists.
        import ast,re
        known=set(phases.PHASES)
        bad=[]
        for rel in subprocess.check_output(['git','-C',str(ROOT),'ls-files','--','scripts','crates'],text=True).split():
            path=ROOT/rel
            if rel.endswith('.py'):
                for node in ast.walk(ast.parse(path.read_text(),rel)):
                    items=node.keys if isinstance(node,ast.Dict) else node.elts if isinstance(node,(ast.Tuple,ast.List,ast.Set)) else []
                    names=[k.value for k in items if isinstance(k,ast.Constant) and isinstance(k.value,str)]
                    if len(known.intersection(names))>=2:
                        bad+=[f'{rel}:{node.lineno}: {n}' for n in names if n not in known]
            elif rel.endswith('.sh'):
                for n,line in enumerate(path.read_text().splitlines(),1):
                    names=re.findall(r'\bphase\s+([a-z_]+)\s+--',line)
                    for listed in re.findall(r'\bfor phase in ([a-z_ ]+);',line):
                        names+=listed.split()
                    bad+=[f'{rel}:{n}: {name}' for name in names if name not in known]
        self.assertEqual(bad,[])

    def test_fixture_verify_constants_match_ac_064_01(self):
        import importlib
        self.assertTrue((PKG/'fixture_verify.py').is_file(),'the independent fixture verifier is missing')
        v=importlib.import_module('fixture_verify')
        # The lead applies CR-042's locked AC separately. The pre-amendment AC gives the same scale through its
        # referenced CR-028 paragraph; accept either adopted spelling, never the preparation command's defaults.
        reqs=json.loads((ROOT/'contracts/requirements.json').read_text())['requirements']
        ac=next(a for r in reqs for a in r['acceptance'] if a['id']=='AC-064-01')
        text=ac['given']+'\n'+ac['then']
        if '10,000' not in text:
            text+='\n'+'\n'.join(l for l in (ROOT/'docs/cr/CR-028-m4-detailed-spec.md').read_text().splitlines()
                                  if l.startswith('fixture_build') or l.startswith('| 百万事件夹具'))
        self.assertRegex(text,r'100\s*Run\s*×\s*10\s*轮')
        for pattern in (r'1,000,000',r'10,000\s*×\s*16\s*KiB',r'≤\s*500\s*行\s*/\s*1\s*MiB'):
            self.assertRegex(text,pattern)
        self.assertEqual(v.EXPECT_FULL,{'runs':100,'iterations':10,'events':1000000,'objects':10000,
                                       'object_bytes':16384,'batch_rows':500,'batch_bytes':1048576})

    def test_fixture_reference_is_required_even_for_feasibility(self):
        import reference
        hard={k:1 for k in reference.HARD_KEYS}
        valid={'hard_match':hard,'old_schema_producer':reference.pin_values(),'fixture':'a'*64,
               'fixture_root':'/fixture','phase_limits':{'fixture_verify':600}}
        for feasibility in (False,True):
            for key in ('fixture','fixture_root','phase_limits'):
                ref={k:v for k,v in valid.items() if k!=key}
                result=reference.compare(ref,hard,feasibility=feasibility)
                self.assertEqual((result.get('reason'),result['exit']),('REFERENCE_INCOMPLETE',1),(key,result))
            for bad in (0,601,True,None):
                result=reference.compare(dict(valid,phase_limits={'fixture_verify':bad}),hard,feasibility=feasibility)
                self.assertEqual(result['exit'],1,result)

    def test_fixture_verify_cli_has_no_expect_override(self):
        p=subprocess.run(CLI+['release','fixture_verify','--help'],capture_output=True,text=True)
        self.assertEqual(p.returncode,0,p.stderr)
        self.assertNotIn('--expect',p.stdout)
        self.assertNotIn('--step-callback',p.stdout)
        for option in ('--expect','--expected','--params','--step-callback'):
            p=subprocess.run(CLI+['release','fixture_verify',option,'{}'],capture_output=True,text=True)
            self.assertNotEqual(p.returncode,0)

    def test_release_root_is_under_the_project_disk_parent_whatever_tmpdir(self):
        # M4T03F2-102: the release root is always created under disk.DISK_PARENT. TMPDIR (a tmpfs, empty, or another
        # on-disk directory) never chooses its parent, so it is never under /tmp or inside the candidate checkout.
        import importlib
        from unittest.mock import patch
        release=importlib.import_module('release')
        from fixture import disk
        elsewhere=tmpdir(self)
        for value in ('/tmp','',str(elsewhere)):
            with self.subTest(TMPDIR=value):
                ev=tmpdir(self)/'evidence'
                with patch.dict(os.environ,{'TMPDIR':value}), \
                     patch.object(release.client,'from_env',return_value={'ok':True}) as register:
                    os.environ.pop('HOH_M4_EXEC_ID',None)
                    path=release.root(ev)
                self.addCleanup(path.rmdir)
                self.assertEqual(path.parent,disk.DISK_PARENT)
                self.assertTrue(path.name.startswith('m4-release-'),path)
                self.assertEqual(register.call_args.args[0]['item'],{'kind':'root','path':str(path),'group':'release'})

    def test_release_build_builds_the_measured_hoh_with_the_delivered_binary_cargo_arguments(self):
        """D-R2-1 (integration): the measured hoh is built exactly as scripts/product/release-exe.sh builds the
        delivered binary: its cargo build arguments, nothing else but --offline (the check has no network; it changes
        no compilation input). The example's build stays a separate invocation."""
        import importlib,re,shlex
        release=importlib.import_module('release')
        script=(ROOT/'scripts/product/release-exe.sh').read_text()
        builds=re.findall(r'cargo build ([^)|"]*)',script)
        self.assertEqual(len(builds),1,builds)
        delivered=[a for a in shlex.split(builds[0]) if not a.startswith('--message-format')]
        self.assertEqual(release.CANDIDATE_ARGV,['cargo','build',*delivered,'--offline'])
        self.assertNotIn('--example',release.CANDIDATE_ARGV)
        self.assertEqual(release.EXAMPLE_ARGV,['cargo','build','--release','--locked','--offline','-p','hoh-app',
                                               '--example','m4_measure'])

    def test_release_build_builds_candidate_and_helper_without_an_old_build(self):
        import importlib
        from unittest.mock import patch
        self.assertTrue((PKG/'release.py').is_file(),'the release dispatcher is missing')
        release=importlib.import_module('release')
        from fixture import build
        root=tmpdir(self);work=root/'work';work.mkdir();ev=root/'evidence';ev.mkdir()
        calls=[]
        def run(_children,argv,**kw):
            calls.append((list(argv),kw))
            target=Path(kw['env']['CARGO_TARGET_DIR'])/'release'
            (target/'examples').mkdir(parents=True,exist_ok=True)
            if '--example' not in argv:
                (target/'hoh').write_bytes(b'component candidate binary')
            if '--example' in argv:
                (target/'examples/m4_measure').write_bytes(b'component measurement binary')
            kw['stdout'].write_bytes(b'component build stdout');kw['stderr'].write_bytes(b'')
            return {'exit':0,'elapsed_s':0.01}
        helper={'binary':str(work/'helper-binary'),'sha256':'a'*64,'sqlite_version':'3.54.1','sqlite_sourceid':'source',
                'argv':['cargo','build','--release','--locked','--offline']}
        with patch.object(build.Children,'run',run),patch.object(build,'build_helper',return_value=helper) as helper_build:
            result=release.build_release(ROOT,work,ev)
        # Lead decision D-R2-1 (ADR-042 decision 3): the measured hoh is built alone, as the delivered binary is
        # (release-exe.sh's cargo arguments); the example in an invocation of its own, so its dev-dependency features
        # never reach hoh.
        self.assertEqual([c[0] for c in calls],[
            ['cargo','build','--workspace','--release','--locked','--offline'],
            ['cargo','build','--release','--locked','--offline','-p','hoh-app','--example','m4_measure']])
        for _argv,kw in calls:self.assertEqual(set(kw['env']),set(build.KEPT_ENV))
        self.assertEqual(calls[0][1]['env'],calls[1][1]['env'])
        helper_build.assert_called_once()
        self.assertEqual(set(result),{'candidate','helper'})
        import hashlib
        hoh=result['candidate']['binaries']['hoh']
        self.assertEqual(hoh['sha256'],hashlib.sha256(b'component candidate binary').hexdigest())
        self.assertEqual(hoh['plain_build_sha256'],hoh['sha256'])
        self.assertEqual(result['candidate']['argv'],calls[0][0]);self.assertEqual(result['candidate']['example_argv'],calls[1][0])
        self.assertNotIn('old',json.loads((ev/'m4/builds.json').read_text())['builds'])

    def test_release_build_fails_when_the_example_build_changes_hoh(self):
        """D-R2-1: the measured hoh must stay the delivered-binary build's bytes; a later invocation that rewrote it fails."""
        import importlib
        from unittest.mock import patch
        release=importlib.import_module('release')
        from fixture import build
        root=tmpdir(self);work=root/'work';work.mkdir();ev=root/'evidence';ev.mkdir()
        def run(_children,argv,**kw):
            target=Path(kw['env']['CARGO_TARGET_DIR'])/'release'
            (target/'examples').mkdir(parents=True,exist_ok=True)
            (target/'hoh').write_bytes(b'plain' if '--example' not in argv else b'unified')
            (target/'examples/m4_measure').write_bytes(b'example')
            kw['stdout'].write_bytes(b'');kw['stderr'].write_bytes(b'')
            return {'exit':0,'elapsed_s':0.01}
        with patch.object(build.Children,'run',run),patch.object(build,'build_helper') as helper_build:
            with self.assertRaisesRegex(build.BuildError,'plain'):
                release.build_release(ROOT,work,ev)
        helper_build.assert_not_called()

    def test_release_build_fails_when_the_example_build_changes_the_measured_hoh(self):
        # D-R2-1: the measured hoh's sha256 must equal the delivered-binary build's; an example build that rewrites
        # it (as one combined invocation's feature unification would) fails the phase and records no builds.
        import importlib
        from unittest.mock import patch
        release=importlib.import_module('release')
        from fixture import build
        root=tmpdir(self);work=root/'work';work.mkdir();ev=root/'evidence';ev.mkdir()
        def run(_children,argv,**kw):
            target=Path(kw['env']['CARGO_TARGET_DIR'])/'release'
            (target/'examples').mkdir(parents=True,exist_ok=True)
            if '--example' not in argv:(target/'hoh').write_bytes(b'plain hoh')
            if '--example' in argv:
                (target/'examples/m4_measure').write_bytes(b'example')
                (target/'hoh').write_bytes(b'hoh with the example features')
            kw['stdout'].write_bytes(b'');kw['stderr'].write_bytes(b'')
            return {'exit':0,'elapsed_s':0.01}
        with patch.object(build.Children,'run',run),patch.object(build,'build_helper') as helper_build:
            with self.assertRaises(build.BuildError) as e:release.build_release(ROOT,work,ev)
        self.assertIn('plain delivered-binary build',str(e.exception))
        helper_build.assert_not_called()
        self.assertFalse((ev/'m4/builds.json').exists())

class DryRunAdmission(unittest.TestCase):
    """M4T03F2-L02: synthetic quiet window, real guardian state transitions; not measurement evidence."""
    def test_guardian_final_verdict_remembers_dry_run_after_phase_end(self):
        import guardian
        from unittest.mock import patch
        d=tmpdir(self);state=d/'state';state.mkdir();g=guardian.Guardian(state,d/'sock')
        now=time.monotonic()
        g.hello={'exec_id':'f2pick-l02','declared_cgroups':[],'deadlines':{'work_mono':now+30}}
        g.manifest=lifecycle.Manifest({});self.addCleanup(g.manifest.close);g.sample_start=now
        self.assertTrue(g.handle({'op':'phase_start','phase':'measure','limit_seconds':5,
                                  'started_mono':now,'dry_run':True},[])['ok'])
        self.assertTrue(g.handle({'op':'phase_end','phase':'measure','status':'PASS','elapsed_s':1},[])['ok'])
        g.teardown_proof={'ok':True}
        with patch.object(guardian.admission,'evaluate',return_value={'status':'OK','classes':[]}):
            reply=g.handle({'op':'verdict','final':True},[])
        self.assertTrue(reply['ok'])
        verdict=reply['verdict']
        self.assertEqual(verdict['status'],'NON_MEASUREMENT')
        self.assertEqual(verdict['reason'],'DRY_RUN_LIMITS')
        self.assertEqual(verdict['dry_run_phases'],['measure'])
        self.assertTrue(json.loads((state/'manifest.json').read_text())['phases']['measure']['dry_run'])
        self.assertEqual(json.loads((state/'noise-verdict.json').read_text()),verdict)
        self.assertEqual(g.handle({'op':'verdict','final':True},[])['verdict'],verdict)

class PrepareForward(unittest.TestCase):
    """Pins the argv of a forwarded signal. systemd 255 rejects --kill-whom=cgroup."""
    def test_forward_pins_kill_whom_all(self):
        import prepare_wrap
        from unittest import mock
        out=tmpdir(self)
        w=prepare_wrap.Wrap(out,locks.LockSet.fixture(out/'locks'),['true'],None,lambda text:None)
        unit=w.unit
        cgroup='/app.slice/'+unit
        invocation='inv-1'
        w.rec['scope']={'name':unit,'cgroup':cgroup,'invocation_id':invocation}
        show={'exit':0,'Id':unit,'ControlGroup':cgroup,'InvocationID':invocation,'LoadState':'loaded'}
        seen=[]
        def fake_systemctl(args,env):
            seen.append(list(args))
            return {'argv':['systemctl','--user',*args],'exit':0,'stderr':''}
        with mock.patch.object(prepare_wrap,'show',return_value=show), \
                mock.patch.object(prepare_wrap,'systemctl',side_effect=fake_systemctl):
            for sig in (signal.SIGTERM,signal.SIGINT,signal.SIGHUP):
                self.assertTrue(w.forward(sig,time.monotonic()))
        self.assertEqual(seen,[
            ['kill','--kill-whom=all','--signal=SIGTERM',unit],
            ['kill','--kill-whom=all','--signal=SIGINT',unit],
            ['kill','--kill-whom=all','--signal=SIGHUP',unit],
        ])

class PrepareReap(unittest.TestCase):
    """M4T03F1-003, fault injection (no process, scope or systemd call; `show` and `systemctl` are replaced): the
    preparation wrapper's reaping proof takes "not ours to stop" only from a successful read of the unit, not loaded or
    loaded as another invocation; a failed or timed-out `systemctl --user show` proves nothing, so the pass fails, the
    lock stays and the wrapper reaps again."""
    UNIT='hoh-m4-prepare-fxbundle-test.scope'
    def setUp(self):
        import prepare_wrap
        self.pw=prepare_wrap
    def tracked(self):
        # A cgroup that does not exist: no process left, the cgroup gone.
        return self.pw.Tracked('/hoh-m4-prepare-bundle-absent.scope',(1,2),None)
    def state(self,load,invocation,**kw):
        return {'exit':0,'Id':self.UNIT,'LoadState':load,'ActiveState':kw.get('active','active'),
                'ControlGroup':kw.get('cgroup','/app.slice/x' if invocation else ''),'InvocationID':invocation}
    def reap_pass(self,state):
        from unittest import mock
        with mock.patch.object(self.pw,'show',return_value=state),mock.patch.object(self.pw,'SETTLE_S',0.2), \
                mock.patch.object(self.pw,'systemctl',return_value={'exit':0}) as stop:
            return self.pw.reap_pass(self.tracked(),self.UNIT,'ours',{},0),stop
    def test_an_unreadable_unit_is_unproven(self):
        for state in ({'exit':None,'error':'timeout: systemctl show'},{'exit':1,'error':'Failed to connect to bus'},{'exit':0}):
            with self.subTest(state=state):
                proof,stop=self.reap_pass(state)
                self.assertFalse(proof['ok'],proof);self.assertIn('unproven',' '.join(proof['problems']))
                stop.assert_not_called()
    def test_not_loaded_or_another_invocation_is_proven(self):
        for state in (self.state('not-found','',active='inactive'),self.state('loaded','theirs')):
            with self.subTest(state=state):
                proof,stop=self.reap_pass(state)
                self.assertTrue(proof['ok'],proof);stop.assert_not_called()
    def test_our_invocation_or_a_loaded_unit_without_one_is_unproven(self):
        proof,stop=self.reap_pass(self.state('loaded','ours'));self.assertFalse(proof['ok'],proof);stop.assert_called_once()
        proof,stop=self.reap_pass(self.state('loaded','',active='inactive'))
        self.assertFalse(proof['ok'],proof);stop.assert_not_called()
    def test_the_wrapper_keeps_reaping_until_the_unit_reads_back(self):
        # The first pass cannot read the unit: recorded in unproven.jsonl, the lock kept, a second pass; that one reads
        # it not loaded and proves.
        from unittest import mock
        out=tmpdir(self);w=self.pw.Wrap(out,locks.LockSet.fixture(out/'locks'),['true'],None,lambda text:None)
        passes=[];real=self.pw.reap_pass
        def counting(*args,**kw):
            passes.append(time.monotonic());return real(*args,**kw)
        def show(unit,env):
            return {'exit':None,'error':'timeout'} if len(passes)<2 else self.state('not-found','',active='inactive')
        with mock.patch.object(self.pw,'reap_pass',side_effect=counting),mock.patch.object(self.pw,'show',side_effect=show), \
                mock.patch.object(self.pw,'SETTLE_S',0.2),mock.patch.object(self.pw,'systemctl',return_value={'exit':0}):
            proof=w.reap(self.tracked(),'ours')
        self.assertTrue(proof['ok'],proof);self.assertEqual(proof['passes'],2)
        rows=[json.loads(l) for l in (out/'unproven.jsonl').read_text().splitlines()]
        self.assertEqual([(r['step'],r['pass']) for r in rows],[('reap',1)]);self.assertIn('unproven',' '.join(rows[0]['problems']))


class BackfillLogReader(unittest.TestCase):
    """ADR-042 decision 3 (M4T03R-502, -601): the byte-stream reader of a rotating host.log, pure data over real files:
    the test plays the product's rotation (unlink the oldest, rename down, new host.log; a write cut at the boundary)
    with real rename, unlink and descriptors. Synthetic, never measurement evidence."""
    BOOT='0b2c7d4e-1111-4222-8333-944455556666'
    def setUp(self):
        import backfill_log
        self.bl=backfill_log;self.dir=tmpdir(self)
    def ident(self,pid):return (pid,str(1000+pid),self.BOOT)
    def line(self,kind,pid,g=2,t=0,h=1000,ready=False):
        i=self.ident(pid)
        return (f'ui.backfill.{kind} host_pid={i[0]} host_start_time={i[1]} boot_id={i[2]} generation={g} '
                f'indexed_through={t} target_watermark={h} index_ready={"true" if ready else "false"}\n').encode()
    def product(self,limit,count):
        d,state=self.dir,{'bytes':0}
        log=d/'host.log'
        if log.exists():state['bytes']=log.stat().st_size
        def rotate():
            (d/f'host.log.{count-1}').unlink(missing_ok=True)
            for n in range(count-2,0,-1):
                if (d/f'host.log.{n}').exists():os.rename(d/f'host.log.{n}',d/f'host.log.{n+1}')
            os.rename(log,d/'host.log.1');log.write_bytes(b'');state['bytes']=0
        def emit(data):
            while data:
                if state['bytes']==limit:rotate()
                n=min(len(data),limit-state['bytes'])
                with log.open('ab') as f:f.write(data[:n])
                state['bytes']+=n;data=data[n:]
        return emit,rotate
    def reader(self,limit,count):
        r=self.bl.HostLog(self.dir,limit,count);self.addCleanup(r.close);return r
    def parsed(self,r):
        return self.bl.records(r.lines(),r.locate)
    def test_two_rotations_between_polls_are_filled_in(self):
        emit,_=self.product(64,4);r=self.reader(64,4)
        first=b'a'*40;emit(first);r.poll()
        more=b''.join(bytes([65+i])*10 for i in range(14));emit(more)
        r.poll()
        self.assertEqual(r.rotations,2,r.summary());self.assertEqual(r.stream(),first+more)
        self.assertEqual([s['bytes'] for s in r.summary()['segments']],[64,64,len(first+more)-128])
    def test_a_deleted_intermediate_segment_is_a_gap(self):
        emit,_=self.product(64,3);r=self.reader(64,3)
        emit(b'a'*10);r.poll();emit(b'b'*(54+64*3))
        with self.assertRaises(self.bl.LogError) as e:r.poll()
        self.assertEqual(e.exception.code,'BACKFILL_LOG_GAP')
    def test_a_short_rotated_segment_or_a_replaced_inode_is_replaced(self):
        emit,rotate=self.product(64,3);r=self.reader(64,3)
        emit(b'a'*10);r.poll();rotate();emit(b'b'*5)
        with self.assertRaises(self.bl.LogError) as e:r.poll()
        self.assertEqual(e.exception.code,'BACKFILL_LOG_REPLACED');self.assertIn('not 64',str(e.exception))
        for name in ('host.log','host.log.1','host.log.2'):(self.dir/name).unlink(missing_ok=True)
        emit,_=self.product(64,3);r=self.reader(64,3);emit(b'c'*10);r.poll()
        (self.dir/'host.log').unlink();(self.dir/'host.log').write_bytes(b'c'*10)
        with self.assertRaises(self.bl.LogError) as e:r.poll()
        self.assertEqual(e.exception.code,'BACKFILL_LOG_REPLACED')
        r=self.reader(64,3);r.poll()
        os.truncate(self.dir/'host.log',3)
        with self.assertRaises(self.bl.LogError) as e:r.poll()
        self.assertEqual(e.exception.code,'BACKFILL_LOG_REPLACED');self.assertIn('shrank',str(e.exception))
    def test_one_torn_line_at_the_kill_boundary_is_accepted_and_any_other_is_unattributed(self):
        killed,restarted=self.ident(11),self.ident(12)
        cut=self.line('progress',11,t=600)[:30]
        good=self.line('begin',11)+self.line('progress',11,t=500)+cut+self.line('begin',12,t=600)+self.line('progress',12,t=1000)
        emit,_=self.product(1<<20,2);emit(good);r=self.reader(1<<20,2);r.poll()
        found,torn=self.parsed(r)
        self.assertEqual(len(torn),1);self.assertEqual(torn[0]['bytes'],30);self.assertFalse(torn[0]['whole_line'])
        self.assertEqual([(x.kind,x.identity[0]) for x in found],[('begin',11),('progress',11),('begin',12),('progress',12)])
        self.assertEqual(self.bl.attribute(found,torn,[killed,restarted],[(killed,restarted)]),[])
        (self.dir/'host.log').unlink();self.addCleanup(lambda:None)
        bad=self.line('begin',11)+cut+self.line('progress',11,t=500)+self.line('begin',12,t=600)
        emit,_=self.product(1<<20,2);emit(bad);r=self.reader(1<<20,2);r.poll()
        found,torn=self.parsed(r)
        codes=[c for c,_ in self.bl.attribute(found,torn,[killed,restarted],[(killed,restarted)])]
        self.assertEqual(codes,['BACKFILL_LOG_UNATTRIBUTED'])
        (self.dir/'host.log').unlink()
        whole=self.line('begin',11)+b'x ui.backfill.progress host_pid=11 broken\n'+self.line('begin',12)
        emit,_=self.product(1<<20,2);emit(whole);r=self.reader(1<<20,2);r.poll()
        found,torn=self.parsed(r)
        self.assertEqual(torn,[{'offset':len(self.line('begin',11)),'bytes':41,'whole_line':True}])
        stranger=self.ident(99)
        found[1].identity=stranger
        codes=[c for c,_ in self.bl.attribute(found,[],[killed,restarted],[(killed,restarted)])]
        self.assertIn('BACKFILL_LOG_UNATTRIBUTED',codes)
    def test_a_first_attach_holds_both_segments_and_restores_a_begin_across_them(self):
        limit=512;emit,_=self.product(limit,2)
        emit(b'#'*(limit-20)+b'\n');emit(self.line('begin',11)+self.line('progress',11,t=500))
        self.assertTrue((self.dir/'host.log.1').exists())
        r=self.reader(limit,2);r.poll()
        self.assertEqual([s['name'] for s in r.summary()['attach']],['host.log.1','host.log'])
        found,torn=self.parsed(r)
        self.assertEqual(torn,[]);self.assertEqual([x.kind for x in found],['begin','progress'])
        begin=found[0]
        self.assertEqual(begin.offset,limit-19);self.assertEqual(begin.segment,r.held[0].id)
        self.assertEqual(self.bl.attribute(found,torn,[self.ident(11)],[]),[])
    def test_a_rotation_during_the_first_enumeration_enumerates_again(self):
        limit=64;emit,rotate=self.product(limit,3)
        emit(b'a'*limit);emit(b'b'*10)
        real=self.bl.HostLog._open;calls=[]
        def racing(this,name):
            calls.append(name)
            seg=real(this,name)
            if calls.count('host.log.1')==1 and name=='host.log.1':
                emit(b'b'*(limit-10)+b'c'*5)  # the product rotates once while the reader enumerates
            return seg
        from unittest import mock
        r=self.reader(limit,3)
        with mock.patch.object(self.bl.HostLog,'_open',racing):r.poll()
        self.assertGreaterEqual(r.attach_retries,1)
        self.assertEqual([s['name'] for s in r.summary()['attach']],['host.log.2','host.log.1','host.log'])
        self.assertEqual(r.stream(),b'a'*limit+b'b'*limit+b'c'*5)
    def test_a_segment_deleted_before_the_first_attach_loses_its_begin(self):
        limit=200;emit,_=self.product(limit,2)
        emit(self.line('begin',11));emit(b'#'*(2*limit-len(self.line('begin',11))-1)+b'\n')
        emit(self.line('progress',11,t=500))
        r=self.reader(limit,2);r.poll()
        found,torn=self.parsed(r)
        codes=[c for c,_ in self.bl.attribute(found,torn,[self.ident(11)],[])]
        self.assertEqual(codes,['BACKFILL_LOG_ORDER'])
    def test_a_held_segment_the_product_deletes_is_still_read(self):
        limit=128;emit,_=self.product(limit,2);r=self.reader(limit,2)
        begin=self.line('begin',11);emit(begin);r.poll()
        emit(b'#'*(limit-len(begin)));emit(b'x'*limit);r.poll();emit(b'y'*10)
        r.poll()
        segs=r.summary()['segments']
        self.assertTrue(segs[0]['deleted_while_held'],segs);self.assertEqual(segs[0]['bytes'],limit)
        self.assertTrue(r.reread().startswith(begin))
    def rotation_case(self,limit,count,chunks,kills=True,attach_early=False,pids=(11,12)):
        """`chunks` emitted by the product's rotation in turn (the reader polling after each when `attach_early`), then
        the record a subcase writes from the stopped clone's reread (backfill.log_fields) and attribute's codes."""
        import backfill
        self.dir=tmpdir(self);emit,_=self.product(limit,count);r=self.reader(limit,count)
        for c in chunks:
            emit(c)
            if attach_early:r.poll()
        r.poll()
        hosts=[self.ident(p) for p in pids];k=[(hosts[0],hosts[1])] if kills else []
        found,torn=backfill.records_of(r)
        codes=[c for c,_ in self.bl.attribute(found,torn,hosts,k)]
        return codes,dict(backfill.log_fields(r,found,torn,hosts,k),status='FAIL' if codes else 'PASS')
    def resume_variant(self):
        import importlib.util
        spec=importlib.util.spec_from_file_location('m4_r3_resume',ROOT/'crates/hoh-app/tests/m4_backfill/resume.py')
        resume=importlib.util.module_from_spec(spec);spec.loader.exec_module(resume);return resume
    def refused(self,variant,rec,forced,limit):
        checks=self.resume_variant().rotation_checks(variant,rec,forced,limit)
        return {c for c,ok in checks.items() if not ok}
    def test_flake22_one_kill_boundary_tear_passes_the_rotation_variants(self):
        # FLAKE-22: the SIGKILL may cut the killed host's last write(2) at a page boundary of host.log (no rotation
        # involved): one torn fragment between its last record and the restarted host's first, which ADR-042 accepts.
        # The rotation variants must accept it too; what they refuse is a tear at a segment boundary (below).
        limit=2048;head=b'#'*(limit-20)+b'\n'
        tear=self.line('progress',11,t=600)[:30]
        first=[head,self.line('begin',11)+self.line('progress',11,t=500)+tear,
               self.line('begin',12,t=600)+self.line('progress',12,t=1000)]
        codes,rec=self.rotation_case(limit,2,first)
        self.assertEqual(codes,[]);self.assertEqual([t['bytes'] for t in rec['torn']],[30])
        self.assertEqual(self.refused('first_attach_after_rotation',rec,[(0,len(head))],limit),set(),rec)
        # The rotation variant: the second prefill follows the kill, so the torn line runs into a '#' line.
        filler=lambda used:b'#'*(limit-20-used)+b'\n'
        killed=self.line('begin',11)+self.line('progress',11,t=500)+tear
        tail=len(killed)-19
        chunks=[head,killed,filler(tail),self.line('begin',12,t=600)+self.line('progress',12,t=1000)]
        codes,rec=self.rotation_case(limit,2,chunks,attach_early=True)
        self.assertEqual(codes,[]);self.assertEqual([t['whole_line'] for t in rec['torn']],[True])
        self.assertEqual(self.refused('rotation',rec,[(0,len(head)),(1,tail+len(filler(tail)))],limit),set(),rec)
    def test_flake22_a_tear_at_a_rotation_or_a_torn_crossing_begin_stays_refused(self):
        limit=2048;head=b'#'*(limit-20)+b'\n';begin=self.line('begin',11);forced=[(0,len(head))]
        restarted=self.line('begin',12,t=600)+self.line('progress',12,t=1000)
        torn_checks={'no_torn_at_a_segment_boundary','torn_only_at_the_kill_boundary'}
        lost_begin={'every_identity_one_begin','crossing_begins_are_records','killed_begin_crosses'}
        with self.subTest('the crossing begin cut at the boundary, its tail lost'):
            codes,rec=self.rotation_case(limit,2,[head,begin[:19],self.line('progress',11,t=500),restarted])
            self.assertEqual(rec['torn'],[{'offset':len(head),'bytes':19,'whole_line':False}])
            self.assertEqual(set(codes),{'BACKFILL_LOG_ORDER','BACKFILL_LOG_UNATTRIBUTED'})
            self.assertEqual(self.refused('first_attach_after_rotation',rec,forced,limit),torn_checks|lost_begin)
        with self.subTest('the crossing begin parsed as a torn line'):
            broken=begin[:19]+begin[19:].replace(b'generation=2',b'generation=x')
            codes,rec=self.rotation_case(limit,2,[head,broken,self.line('progress',11,t=500),restarted])
            self.assertEqual(rec['torn'],[{'offset':len(head),'bytes':len(broken)-1,'whole_line':True}])
            self.assertEqual(self.refused('first_attach_after_rotation',rec,forced,limit),torn_checks|lost_begin)
        with self.subTest('the killed host\'s last write cut at a rotation: attribute accepts it, the variant does not'):
            body=begin+self.line('progress',11,t=500);tear=self.line('progress',11,t=600)[:30]
            fill=b'#'*(limit-(len(body)-19)-len(tear)-1)+b'\n'
            codes,rec=self.rotation_case(limit,3,[head,body,fill,tear,restarted])
            self.assertEqual(codes,[]);self.assertEqual(rec['torn'],[{'offset':2*limit-30,'bytes':30,'whole_line':False}])
            self.assertEqual(self.refused('first_attach_after_rotation',rec,forced,limit),
                             {'no_torn_at_a_segment_boundary','first_attach_two_segments'})
        with self.subTest('two tears at the kill boundary'):
            tear=self.line('progress',11,t=600)[:30]
            codes,rec=self.rotation_case(limit,2,[head,begin+self.line('progress',11,t=500)+tear+b'\n'+tear,restarted])
            self.assertEqual(codes,['BACKFILL_LOG_UNATTRIBUTED']);self.assertEqual(len(rec['torn']),2)
            self.assertEqual(self.refused('first_attach_after_rotation',rec,forced,limit),{'torn_only_at_the_kill_boundary'})
    def test_flake22_a_diagnostic_cut_before_its_newline_is_the_kill_boundary_tear(self):
        # FLAKE-22's observed mechanism: the killed host's diagnostic `writeln!(stderr(), ..)` writes its text and its
        # newline in two write(2) calls; a SIGKILL between them leaves the text unterminated in front of the restarted
        # host's begin. One torn fragment inside attribute()'s kill boundary: accepted by attribute() and the variant.
        limit=2048;head=b'#'*(limit-20)+b'\n'
        diag=b'hoh: origin_miss run=r1 reason=unreachable'
        codes,rec=self.rotation_case(limit,2,[head,self.line('begin',11)+self.line('progress',11,t=500)+diag,
                                             self.line('begin',12,t=600)+self.line('progress',12,t=1000)])
        self.assertEqual(codes,[]);self.assertEqual([(t['bytes'],t['whole_line']) for t in rec['torn']],[(len(diag),False)])
        self.assertEqual(self.refused('first_attach_after_rotation',rec,[(0,len(head))],limit),set(),rec)
    def test_flake22_begins_follow_the_identities_of_a_saved_record(self):
        # FLAKE22-R-101: record.json is written with sort_keys, so `offsets` comes back in key order ('100/1100' sorts
        # before '99/1099'); the variant pairs each forced rotation with the identity started at it, in start order.
        import json as _json
        limit=2048;head=b'#'*(limit-20)+b'\n'
        codes,rec=self.rotation_case(limit,2,[head,self.line('begin',99)+self.line('progress',99,t=500),
                                             self.line('begin',100,t=600)+self.line('progress',100,t=1000)],pids=(99,100))
        self.assertEqual(codes,[])
        rec['identities']=[{'pid':p,'start_time':str(1000+p),'boot_id':self.BOOT} for p in (99,100)]
        saved=_json.loads(_json.dumps(rec,sort_keys=True))
        self.assertEqual(list(saved['offsets']),['100/1100','99/1099'])
        self.assertEqual(self.refused('first_attach_after_rotation',saved,[(0,len(head))],limit),set(),saved)
    def test_flake22_boundary_cases_of_the_rotation_checks(self):
        # FLAKE22-R-100: the arithmetic of each check at its edges (mutants M6, M7 and M9 of the review).
        limit=2048;head=b'#'*(limit-20)+b'\n';forced=[(0,len(head))]
        restarted=self.line('begin',12,t=600)+self.line('progress',12,t=1000)
        def lines_of(data):
            out,at=[],0
            while (end:=data.find(b'\n',at))>=0:out.append((at,data[at:end]));at=end+1
            return out
        with self.subTest('a begin that starts at the segment end does not cross it'):
            codes,rec=self.rotation_case(limit,2,[head,b'#'*18+b'\n',self.line('begin',11)+self.line('progress',11,t=500),
                                                 restarted])
            self.assertEqual(codes,[]);self.assertEqual(rec['offsets']['11/1011']['begin'],limit)
            self.assertEqual(self.refused('first_attach_after_rotation',rec,forced,limit),
                             {'crossing_begins_are_records','killed_begin_crosses'})
        with self.subTest('a begin before where the prefill ended is not the forced one'):
            codes,rec=self.rotation_case(limit,2,[head,self.line('begin',11)+self.line('progress',11,t=500),restarted])
            self.assertEqual(codes,[])
            self.assertEqual(self.refused('first_attach_after_rotation',rec,[(0,len(head)+1)],limit),
                             {'crossing_begins_are_records'})
        with self.subTest('a tear that starts exactly at a rotation'):
            body=self.line('begin',11)+self.line('progress',11,t=500);tear=self.line('progress',11,t=600)[:30]
            fill=b'#'*(limit-(len(body)-19)-1)+b'\n'
            codes,rec=self.rotation_case(limit,3,[head,body,fill,tear,restarted])
            self.assertEqual(codes,[]);self.assertEqual(rec['torn'],[{'offset':2*limit,'bytes':30,'whole_line':False}])
            self.assertEqual(self.refused('first_attach_after_rotation',rec,forced,limit),
                             {'no_torn_at_a_segment_boundary','first_attach_two_segments'})
        with self.subTest('a negative segment order is refused, not read from the end'):
            # Three segments, the begin crossing the second's end: (-2, at) would name that segment from the end.
            codes,rec=self.rotation_case(limit,3,[b'#'*(limit-1)+b'\n',head,
                                                 self.line('begin',11)+self.line('progress',11,t=500),restarted])
            self.assertEqual(codes,[]);self.assertEqual(rec['offsets']['11/1011']['begin'],limit+len(head))
            self.assertEqual(self.refused('first_attach_after_rotation',rec,[(1,len(head))],limit),
                             {'first_attach_two_segments'})
            self.assertEqual(self.refused('first_attach_after_rotation',rec,[(-2,len(head))],limit),
                             {'crossing_begins_are_records','first_attach_two_segments'})
        with self.subTest('kill_boundaries ignores an identity outside the clone'):
            r_found,_=self.bl.records(lines_of(self.line('begin',11)+self.line('progress',11,t=500)+self.line('begin',13,t=600)))
            self.assertEqual(self.bl.kill_boundaries(r_found,[self.ident(11),self.ident(12)],
                                                     [(self.ident(11),self.ident(13))]),
                             [(len(self.line('begin',11)),None)])
        with self.subTest('attribute reads one-shot kills and torn once each'):
            found,torn=self.bl.records(lines_of(self.line('begin',11)+b'cut'+self.line('begin',12,t=600)))
            hosts=[self.ident(11),self.ident(12)]
            self.assertEqual(self.bl.attribute(found,iter(torn),hosts,iter([(hosts[0],hosts[1])])),[])
            self.assertEqual([c for c,_ in self.bl.attribute(found,iter(torn+torn),hosts,iter([(hosts[0],hosts[1])]))],
                             ['BACKFILL_LOG_UNATTRIBUTED'])
    def test_the_resume_checkpoint_criteria(self):
        k,n=self.ident(11),self.ident(12)
        def rec(kind,who,t,h=1000,ready=False,g=2):
            return self.bl.Record(0,kind,who,g,t,h,ready)
        found=[rec('begin',k,0),rec('progress',k,500),rec('progress',k,700),rec('begin',n,900),rec('progress',n,1000,ready=True)]
        bad,v=self.bl.checkpoint(found,k,n,500)
        self.assertEqual(bad,[]);self.assertEqual((v['P_last'],v['T_r'],v['unobserved']),(700,900,200))
        bad,_=self.bl.checkpoint(found[:3]+[rec('begin',n,1000,ready=True)],k,n,500)
        self.assertIn('BACKFILL_KILL_MISSED',[c for c,_ in bad])
        bad,_=self.bl.checkpoint(found[:3]+[rec('begin',n,0)],k,n,500)
        self.assertIn('BACKFILL_CHECKPOINT',[c for c,_ in bad])
        bad,_=self.bl.checkpoint(found[:3]+[rec('begin',n,900,g=3)],k,n,500)
        self.assertIn('BACKFILL_CHECKPOINT',[c for c,_ in bad])
        bad,_=self.bl.checkpoint(found[:3]+[rec('begin',n,900)],k,n,800)
        self.assertIn('BACKFILL_CHECKPOINT',[c for c,_ in bad])


class BackfillRelease(unittest.TestCase):
    """ADR-042 decision 3: the release backfill phase uses the two verified clones on the private manager's service path
    (slice R2). Until that path is present it fails explicitly and starts no substitute workload. Synthetic records."""
    def evidence(self):
        import collect
        from unittest import mock
        ev=tmpdir(self)
        env=mock.patch.dict(os.environ,{k:v for k,v in os.environ.items() if k!='HOH_M4_EXEC_ID'},clear=True)
        env.start();self.addCleanup(env.stop)
        collect.begin(ev);(ev/'m4/fixture').mkdir(parents=True)
        def put(rel,data):
            p=ev/rel;p.write_text(json.dumps(data));return {'path':rel,'sha256':collect.sha256_file(p)}
        clones=[{'name':n,'root':str(ev/'clones'/n)} for n in ('backfill-normal','backfill-kill')]
        record=put('m4/fixture/record.json',{'record':{'status':'PASS','clones':clones}})
        manifest=put('m4/fixture/manifest.json',{'readback':{'iterations':[['run-1',1,'c',
            'repair',1,2,'i']],'max_seq':2}})
        collect.bound_json(ev,ev/'m4/fixture.json',{'fixture':{'record':record,'manifest':manifest,
                                                             'root':'/prepared/fixture-root'}})
        collect.bound_json(ev,ev/'m4/builds.json',{'builds':{'helper':{'binary':str(ev/'no-helper')},
            'candidate':{'binaries':{'hoh':{'path':str(ev/'no-hoh')},'m4_measure':{'path':str(ev/'no-m4')}}}}})
        (ev/'m4/fixture/ranges.txt').write_text('0 2\n')
        return ev
    @staticmethod
    def service(started=None,fail_start=None):
        """A stand-in for private.Backfill: the release phase's service path without a manager (synthetic). The phase's
        ENOSPC round finds no facility, whatever this checkout has recorded (S2D1-R-115)."""
        import enospc_round,types
        from unittest import mock
        absent=mock.patch.object(enospc_round,'INFRA',Path('/nonexistent/test-infra.json'))
        absent.start();unittest.addModuleCleanup(absent.stop)
        class Service:
            def __init__(self,parent,exec_id,hoh,projects,trace2_for=None):
                self.args=(parent,exec_id,hoh,[str(p) for p in projects]);self.records={'fake':True}
                # M4-T10 S1 (DC-T10S1-CHILDREN rule 1a): the round's private root and the normal clone's git trace2
                # target, never written here (the subcase is stood in).
                self.trace2_for=None if trace2_for is None else str(trace2_for)
                self.p=types.SimpleNamespace(root=Path(parent)/'t10s1-fake-private-root')
                self.trace2=None if trace2_for is None else self.p.root/'r/hoh-m4-git-trace2.jsonl'
                if started is not None:started.append(self)
            def start(self):
                if fail_start:raise fail_start
            def launch(self,name,project,run):return ('launch',name,str(project),run)
        return Service
    def phase_summary(self,ev):
        import collect
        return collect.read_bound(ev,ev/'m4/backfill/phase.json')['backfill_phase']
    def test_a_failed_clone_names_its_cause_in_the_phase_summary(self):
        # R3-002: the phase record (and the TEST-064-01 row) take the first failing clone's cause, never null.
        import backfill,collect,types
        from unittest import mock
        ev=self.evidence()
        fake=types.SimpleNamespace(Backfill=self.service())
        def sub(name,project,launch,**kw):
            bad=name=='backfill-kill'
            return {'clone':name,'status':'FAIL' if bad else 'PASS','reason':'BACKFILL_KILL_MISSED' if bad else None,
                    'failures':[{'code':'BACKFILL_KILL_MISSED'}] if bad else [],'index':{'digest':'d'},'host_down':True,'resources_ended':True}
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase',side_effect=sub):
            self.assertEqual(backfill.release_phase(ev,500,lambda t:None),1)
        summary=self.phase_summary(ev)
        self.assertEqual((summary['status'],summary['reason']),('FAIL','BACKFILL_KILL_MISSED'))
        self.assertEqual([(c['clone'],c['status'],c['reason']) for c in summary['clones']],
                         [('backfill-normal','PASS',None),('backfill-kill','FAIL','BACKFILL_KILL_MISSED')])
        for c in summary['clones']:
            self.assertEqual(c['record']['sha256'],collect.sha256_file(ev/c['record']['path']))
    def test_a_failure_before_any_clone_names_its_cause(self):
        import backfill,types
        from unittest import mock
        ev=self.evidence()
        error=ValueError('the private manager did not answer');error.reason='ENVELOPE_SETUP'
        fake=types.SimpleNamespace(Backfill=self.service(fail_start=error))
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase') as sub:
            with self.assertRaises(ValueError):backfill.release_phase(ev,500,lambda t:None)
        sub.assert_not_called()
        summary=self.phase_summary(ev)
        self.assertEqual((summary['status'],summary['reason']),('FAIL','ENVELOPE_SETUP'))
        self.assertIn('did not answer',summary['detail']);self.assertEqual(summary['clones'],[])
    def test_both_clones_run_in_series_on_one_budget_and_are_bound(self):
        import backfill,collect,types
        from unittest import mock
        ev=self.evidence();calls=[];started=[]
        fake=types.SimpleNamespace(Backfill=self.service(started))
        def sub(name,project,launch,**kw):
            calls.append((name,launch,kw['kill_it'],kw['deadline']))
            return {'clone':name,'status':'PASS','reason':None,'failures':[],'index':{'digest':'d'},'host_down':True,'resources_ended':True}
        # Clones of no probe and no facility: their release clauses are test_m4measure_s4_facts.py's (S2D-R8).
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase',side_effect=sub),\
             mock.patch.object(backfill.scale_judge,'unpassed',return_value=[]):
            self.assertEqual(backfill.release_phase(ev,500,lambda t:None),0)
        self.assertEqual([(c[0],c[2]) for c in calls],[('backfill-normal',False),('backfill-kill',True)])
        self.assertEqual(calls[0][3],calls[1][3]);self.assertEqual(calls[0][1][3],'run-1')
        # One service (one private manager round) for both clones: the measured release hoh, both clone projects.
        self.assertEqual(len(started),1)
        self.assertEqual(started[0].args[2:],(str(ev/'no-hoh'),[str(ev/'clones'/n/'project') for n in ('backfill-normal','backfill-kill')]))
        for n in ('backfill-normal','backfill-kill'):
            self.assertEqual(collect.read_bound(ev,ev/'m4/backfill'/f'{n}.json')['backfill']['status'],'PASS')
        self.assertEqual(collect.read_bound(ev,ev/'m4/backfill/private.json')['private'],{'fake':True})
        self.assertEqual((self.phase_summary(ev)['status'],self.phase_summary(ev)['reason']),('PASS',None))
    def test_unequal_index_digests_fail_the_phase(self):
        import backfill,types
        from unittest import mock
        ev=self.evidence();digests=iter(['a','b'])
        fake=types.SimpleNamespace(Backfill=self.service())
        def sub(name,project,launch,**kw):
            return {'clone':name,'status':'PASS','reason':None,'failures':[],'index':{'digest':next(digests)},
                    'host_down':True,'resources_ended':True}
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase',side_effect=sub):
            self.assertEqual(backfill.release_phase(ev,500,lambda t:None),1)
        self.assertEqual(self.phase_summary(ev)['reason'],'BACKFILL_INVARIANT')

    def test_a_unit_whose_main_pid_is_not_the_announced_host_fails_the_identity(self):
        import backfill
        ident=(41,'1041','b')
        self.assertEqual(backfill.unit_mismatch(ident,{'Id':'hoh-host@x.service','MainPID':'41'}),[])
        bad=backfill.unit_mismatch(ident,{'Id':'hoh-host@x.service','MainPID':'42'})
        self.assertEqual([b['code'] for b in bad],['BACKFILL_IDENTITY'])
        self.assertEqual([b['code'] for b in backfill.unit_mismatch(ident,{})],['BACKFILL_IDENTITY'])

    def test_an_unplanned_restart_or_a_host_outside_the_slice_fails_the_identity(self):
        # R3 service path: the unit's NRestarts at the first ready is 0 and after the kill 1. A host that crashed and
        # was restarted by Restart=on-failure before its first ready is not a clean first ready (observed: a moved
        # project's first start failing with a UNIQUE event_id, restarted 5 s later). Pure data.
        import backfill
        ident=(41,'1041','b');unit={'Id':'hoh-host@x.service','MainPID':'41','NRestarts':'0','in_slice':True,'affinity_ok':True}
        self.assertEqual(backfill.unit_mismatch(ident,unit,restarts=0),[])
        self.assertEqual(backfill.unit_mismatch(ident,dict(unit,NRestarts='1'),restarts=1),[])
        bad=backfill.unit_mismatch(ident,dict(unit,NRestarts='1'),restarts=0)
        self.assertEqual([b['code'] for b in bad],['BACKFILL_IDENTITY']);self.assertIn('restart',bad[0]['detail'])
        self.assertEqual([b['code'] for b in backfill.unit_mismatch(ident,dict(unit,in_slice=False),restarts=0)],['BACKFILL_IDENTITY'])
        self.assertEqual([b['code'] for b in backfill.unit_mismatch(ident,dict(unit,affinity_ok=False),restarts=0)],
                         ['REFERENCE_ENV_MISMATCH'])
        # A launch that reads no restart count (a test's own) is judged on MainPID alone, as before.
        self.assertEqual(backfill.unit_mismatch(ident,{'MainPID':'41'},restarts=0),[])

    def test_an_early_end_still_stops_its_host_before_the_next_clone(self):
        import backfill,types
        from unittest import mock
        project=tmpdir(self)/'p';(project/'.hoh').mkdir(parents=True);stops=[]
        launch=backfill.Launch(client=lambda ledger:types.SimpleNamespace(poll=lambda:0,result=lambda:(0,'')),
                               unit=lambda pid:{'MainPID':str(pid)},stop=lambda:stops.append(1) or {'exit':0})
        ready={'identity':(os.getpid(),'1','b'),'host':{},'ready_mono':backfill.mono()}
        with mock.patch.object(backfill,'wait_ready',return_value=ready):
            rec=backfill.subcase('backfill-kill',project,launch,kill_it=True,out=None,deadline=backfill.mono()+0.3)
        self.assertEqual(rec['reason'],'BACKFILL_KILL_MISSED',rec);self.assertEqual(stops,[1])


# ---- ADR-042 R2 (decision 10): the lifecycle experiment's interval criteria, pure data. ----
class LifecycleChecks(unittest.TestCase):
    """lifecycle_checks: proof within 30 s of the ending and of the trigger, the trigger not before the ending; a
    negative difference is LIFECYCLE_ORDER, never clamped. normal_delayed is the expected-failure negative."""
    @classmethod
    def setUpClass(cls):
        sys.path.insert(0,str(ROOT/'scripts/dev'))
        import m4_lifecycle_experiment as experiment
        cls.x=experiment
    def test_within_both_bounds_passes(self):
        r=self.x.lifecycle_checks(ending_mono=100.0,trigger_mono=101.0,proof_mono=110.0)
        self.assertEqual(r['status'],'PASS',r);self.assertEqual(r['failed'],[]);self.assertIsNone(r['reason'])
        self.assertTrue(r['checks']['proof_within_30s_of_ending'] and r['checks']['proof_within_30s_of_trigger'])
    def test_a_late_trigger_fails_only_the_ending_bound(self):
        # proof - ending = 45 while proof - trigger = 5: the old upper-bound check of the trigger alone would pass.
        r=self.x.lifecycle_checks(ending_mono=100.0,trigger_mono=140.0,proof_mono=145.0)
        self.assertEqual(r['status'],'FAIL',r);self.assertEqual(r['failed'],['proof_within_30s_of_ending'])
        self.assertTrue(r['checks']['proof_within_30s_of_trigger'])
        self.assertEqual(r['differences']['proof_minus_ending_s'],45.0)
    def test_a_proof_before_the_ending_is_lifecycle_order(self):
        r=self.x.lifecycle_checks(ending_mono=100.0,trigger_mono=95.0,proof_mono=99.0)
        self.assertEqual(r['status'],'FAIL');self.assertEqual(r['reason'],'LIFECYCLE_ORDER',r)
        self.assertFalse(r['checks']['proof_within_30s_of_ending'])
        # Never clamped to zero: the negative difference is kept as observed.
        self.assertEqual(r['differences']['proof_minus_ending_s'],-1.0)
    def test_a_trigger_before_the_ending_is_lifecycle_order(self):
        r=self.x.lifecycle_checks(ending_mono=100.0,trigger_mono=98.0,proof_mono=105.0)
        self.assertEqual(r['reason'],'LIFECYCLE_ORDER',r);self.assertFalse(r['checks']['proof_within_30s_of_trigger'])
    def test_an_unmeasured_endpoint_fails(self):
        for missing in ('ending_mono','trigger_mono','proof_mono'):
            args={'ending_mono':1.0,'trigger_mono':2.0,'proof_mono':3.0};args[missing]=None
            r=self.x.lifecycle_checks(**args)
            self.assertEqual(r['status'],'FAIL',missing);self.assertEqual(r['reason'],'LIFECYCLE_UNMEASURED')
    def test_normal_delayed_passes_only_when_exactly_the_ending_bound_fails(self):
        late=self.x.lifecycle_checks(ending_mono=100.0,trigger_mono=140.0,proof_mono=145.0)
        self.assertTrue(self.x.delayed_negative(late,{'cleanup_proof_ok':True}))
        on_time=self.x.lifecycle_checks(ending_mono=100.0,trigger_mono=101.0,proof_mono=105.0)
        self.assertFalse(self.x.delayed_negative(on_time,{'cleanup_proof_ok':True}))
        both=self.x.lifecycle_checks(ending_mono=100.0,trigger_mono=101.0,proof_mono=145.0)
        self.assertFalse(self.x.delayed_negative(both,{'cleanup_proof_ok':True}))
        # Another failing check (no proof at all) is not the expected failure either.
        self.assertFalse(self.x.delayed_negative(late,{'cleanup_proof_ok':False}))


# ---- ADR-042 R2 (decision 1): pure parts of the private manager and the scope path's systemd-run forwarder. ----
class R2Barrier(unittest.TestCase):
    """private.check_barrier: a readback with any item missing is CLIENT_IDENTITY_UNREAD, outside the slice too; an
    affinity wider than 0-3 is REFERENCE_ENV_MISMATCH (category envelope); the client is then never released."""
    @classmethod
    def setUpClass(cls):
        import private
        cls.p=private
    def read(self,**kw):
        r={'Id':'hoh-m4-client-x-1.service','MainPID':42,'ControlGroup':'/a/s.slice/c.service','InvocationID':'f'*32,
           'Slice':'s.slice','start_time':'7','cgroup':'/a/s.slice/c.service','Cpus_allowed_list':'0-3'}
        r.update(kw);return r
    def test_a_complete_readback_inside_the_slice_passes(self):
        self.p.check_barrier(self.read(),'/a/s.slice')
        self.p.check_barrier(self.read(Cpus_allowed_list='1,2'),'/a/s.slice')
    def test_an_unread_item_is_client_identity_unread(self):
        for key in ('MainPID','InvocationID','start_time','Cpus_allowed_list'):
            with self.assertRaises(self.p.SetupError) as c:self.p.check_barrier(self.read(**{key:''}),'/a/s.slice')
            self.assertEqual(c.exception.reason,'CLIENT_IDENTITY_UNREAD',key)
    def test_outside_the_slice_is_client_identity_unread(self):
        with self.assertRaises(self.p.SetupError) as c:
            self.p.check_barrier(self.read(cgroup='/a/other.service',ControlGroup='/a/other.service'),'/a/s.slice')
        self.assertEqual(c.exception.reason,'CLIENT_IDENTITY_UNREAD')
    def test_a_wider_affinity_is_an_envelope_mismatch(self):
        with self.assertRaises(self.p.SetupError) as c:self.p.check_barrier(self.read(Cpus_allowed_list='0-4'),'/a/s.slice')
        self.assertEqual((c.exception.reason,c.exception.category),('REFERENCE_ENV_MISMATCH','envelope'))
    def test_cpu_lists_and_the_unit_instance(self):
        self.assertEqual(self.p.cpu_list('0-3'),{0,1,2,3});self.assertEqual(self.p.cpu_list('0,2-3,7'),{0,2,3,7})
        with self.assertRaises(ValueError):self.p.cpu_list('x')
        d=tmpdir(self)
        # hoh_core::unit::instance: SHA-256 of the canonical path, first 8 bytes in hex.
        import hashlib
        self.assertEqual(self.p.instance(d),hashlib.sha256(os.fsencode(str(d.resolve()))).digest()[:8].hex())

class R2Forwarder(unittest.TestCase):
    """systemd-run-forward: only this project's real host start is placed in the slice under taskset; every other call,
    probes included, reaches the real tool unchanged; each call is recorded with the real tool's hash."""
    @classmethod
    def setUpClass(cls):
        import importlib.machinery,importlib.util
        loader=importlib.machinery.SourceFileLoader('systemd_run_forward',str(PKG/'systemd-run-forward'))
        spec=importlib.util.spec_from_loader('systemd_run_forward',loader)
        cls.f=importlib.util.module_from_spec(spec);loader.exec_module(cls.f)
    def setUp(self):
        self.d=tmpdir(self);(self.d/'p').mkdir();self.hoh=self.d/'hoh';self.hoh.write_text('');self.real=self.d/'real'
        self.real.write_text('#!/bin/sh\nprintf "%s\\n" "$$" "$@" > "$OUT"\n');self.real.chmod(0o755)
        self.cfg={'real':str(self.real),'taskset':'/usr/bin/taskset','hoh':str(self.hoh),'project':str(self.d/'p'),
                  'exec_id':'E1','slice':'hoh-m4-E1.slice','log':str(self.d/'forward.jsonl')}
        (self.d/'cfg.json').write_text(json.dumps(self.cfg))
    def host(self):
        return ['--user','--scope','-p','Delegate=yes','--quiet','--collect','--expand-environment=no','--',
                str(self.hoh),'__host',str(self.d/'p')]
    def test_the_host_start_is_placed_in_the_slice_under_taskset(self):
        out,host=self.f.rewrite(self.host(),self.cfg,2)
        self.assertTrue(host)
        self.assertEqual(out,['--user','--scope','-p','Delegate=yes','--quiet','--collect','--expand-environment=no',
                              '--unit=hoh-m4-host-E1-2','--slice=hoh-m4-E1.slice','-p','MemoryMax=8589934592','-p',
                              'MemorySwapMax=0','-p','CPUQuota=400%','--','/usr/bin/taskset','-c','0-3',str(self.hoh),
                              '__host',str(self.d/'p')])
    def test_probes_help_and_other_commands_are_unchanged(self):
        other=self.d/'q';other.mkdir()
        for args in (['--version'],['--help'],['--user','--scope','--',str(self.hoh),'__host',str(other)],
                     ['--user','--scope','--','/bin/true','__host',str(self.d/'p')],
                     ['--user','--',str(self.hoh),'__host',str(self.d/'p')]):
            self.assertEqual(self.f.rewrite(args,self.cfg,1),(args,False),args)
    def test_the_real_tool_is_execed_and_each_call_recorded(self):
        out=self.d/'out.txt'
        for args in (['--version'],self.host(),self.host()):
            p=subprocess.Popen([sys.executable,str(PKG/'systemd-run-forward'),str(self.d/'cfg.json'),*args],
                               env=dict(os.environ,OUT=str(out)))
            self.assertEqual(p.wait(),0)
            said=out.read_text().splitlines()
            # exec: the real tool runs as the very process that was started (pid continuity).
            self.assertEqual(int(said[0]),p.pid)
        rows=[json.loads(l) for l in (self.d/'forward.jsonl').read_text().splitlines()]
        self.assertEqual([r['host_start'] for r in rows],[False,True,True])
        self.assertEqual([r['n'] for r in rows],[None,1,2])
        self.assertEqual(rows[0]['argv_out'],['--version'])
        self.assertIn('--unit=hoh-m4-host-E1-2',rows[2]['argv_out'])
        import hashlib
        self.assertTrue(all(r['real_sha256']==hashlib.sha256(self.real.read_bytes()).hexdigest() for r in rows))


# ---- ADR-042 R2 (decision 1): the guardian's envelope sampling of the common slice. ----
class R2Envelope(unittest.TestCase):
    """envelope.judge on synthetic scans: a PID wider than the allowed CPUs, a cgroup whose effective limits are wider
    than the envelope, a child cgroup of the slice that stays unregistered over two samples, and a process seen in the
    slice that is later alive outside it are each REFERENCE_ENV_MISMATCH (envelope); nothing is exempt."""
    ENV={'allowed_cpus':[0,1,2,3],'memory_max':8589934592,'memory_swap_max':0,'cpu_quota':'400%'}
    S='/u/hoh-m4-x.slice'
    @classmethod
    def setUpClass(cls):
        import envelope
        cls.e=envelope
    def scan(self,pids=(),children=('host',),limits=None):
        top={'cgroup':self.S,'limits':{'memory.max':'8589934592','memory.swap.max':'0','cpu.max':'400000 100000'}}
        cgs=[top]+[{'cgroup':f'{self.S}/{c}','limits':(limits or {}).get(c,{'memory.max':'max','memory.swap.max':'max','cpu.max':'max 100000'})} for c in children]
        return {'cgroups':cgs,'pids':[dict(pid=p,start=str(p),cgroup=f'{self.S}/{c}',cpus=cpus) for p,c,cpus in pids]}
    def state(self):
        return {'seen':{},'pending':{}}
    def test_a_quiet_registered_slice_has_no_violation(self):
        st=self.state()
        for _ in range(3):
            v=self.e.judge(self.ENV,self.S,self.scan(pids=[(10,'host','0-3'),(11,'host','2')]),{f'{self.S}/host'},st,alive=lambda p,s:True,cgroup_of=lambda p:f'{self.S}/host')
            self.assertEqual(v,[])
    def test_a_wider_affinity_is_a_violation(self):
        v=self.e.judge(self.ENV,self.S,self.scan(pids=[(10,'host','0-4')]),{f'{self.S}/host'},self.state())
        self.assertEqual([x['kind'] for x in v],['affinity']);self.assertEqual(v[0]['cpus'],'0-4')
    def test_a_wider_effective_limit_is_a_violation(self):
        scan=self.scan();scan['cgroups'][0]['limits']['memory.max']='max'
        v=self.e.judge(self.ENV,self.S,scan,{f'{self.S}/host'},self.state())
        self.assertIn('limit',[x['kind'] for x in v])
    def test_an_unregistered_child_is_a_violation_after_its_grace(self):
        st=self.state();scan=self.scan(children=('host','stray.service'));reg={f'{self.S}/host'}
        self.assertEqual(self.e.judge(self.ENV,self.S,scan,reg,st,mono=100.0),[])
        self.assertEqual(self.e.judge(self.ENV,self.S,scan,reg,st,mono=101.0),[])
        v=self.e.judge(self.ENV,self.S,scan,reg,st,mono=102.0)
        self.assertEqual([(x['kind'],x['cgroup']) for x in v],[('unregistered_cgroup',f'{self.S}/stray.service')])
        # Registered within the grace (a unit between its start and its registration): no violation.
        st=self.state();self.e.judge(self.ENV,self.S,scan,reg,st,mono=100.0)
        self.assertEqual(self.e.judge(self.ENV,self.S,scan,reg|{f'{self.S}/stray.service'},st,mono=103.0),[])
    def test_a_process_that_left_the_slice_is_an_escape(self):
        st=self.state()
        self.e.judge(self.ENV,self.S,self.scan(pids=[(10,'host','0-3')]),{f'{self.S}/host'},st)
        v=self.e.judge(self.ENV,self.S,self.scan(),{f'{self.S}/host'},st,alive=lambda p,s:True,cgroup_of=lambda p:'/elsewhere')
        self.assertEqual([(x['kind'],x['pid']) for x in v],[('escape',10)])
        # Ended processes did not escape.
        st=self.state();self.e.judge(self.ENV,self.S,self.scan(pids=[(10,'host','0-3')]),{f'{self.S}/host'},st)
        self.assertEqual(self.e.judge(self.ENV,self.S,self.scan(),{f'{self.S}/host'},st,alive=lambda p,s:False,cgroup_of=lambda p:''),[])
    def test_the_guardian_verdict_is_an_envelope_mismatch(self):
        import guardian
        d=tmpdir(self);g=guardian.Guardian(d,d/'sock')
        g.hello={'declared_cgroups':[],'cpus':[0,1,2,3]};g.sample_start=time.monotonic()-1;g.runner_cgroup='/r'
        g.manifest=lifecycle.Manifest({},[])
        reply=g.register_envelope({'kind':'slice','cgroup':self.S,'envelope':self.ENV,'group':'release'})
        self.assertTrue(reply['ok'],reply)
        self.assertEqual(g.verdict(time.monotonic())['status'],'OK')
        g.envelope_violations.append({'kind':'affinity','pid':1,'cpus':'0-11','mono':time.monotonic()})
        v=g.verdict(time.monotonic())
        self.assertEqual((v['status'],v['reason'],v['category']),('MISMATCH','REFERENCE_ENV_MISMATCH','envelope'))
        merged,code=admission.merge([{'schema_version':'1.0','test_id':'TEST-064-05','name':'x','status':'PASS'}],['TEST-064-05'],verdict=v)
        self.assertEqual((merged[0]['status'],code),('SKIPPED',78));self.assertIn('REFERENCE_ENV_MISMATCH',merged[0]['detail'])
    def test_an_invalid_slice_registration_is_refused(self):
        import guardian
        d=tmpdir(self);g=guardian.Guardian(d,d/'sock');g.manifest=lifecycle.Manifest({},[])
        self.assertFalse(g.register_envelope({'kind':'slice','cgroup':'relative','envelope':self.ENV})['ok'])
        self.assertFalse(g.register_envelope({'kind':'slice','cgroup':self.S,'envelope':{}})['ok'])


class R2Load(unittest.TestCase):
    """ADR-042 decision 1 负载生产者 and step 15 (R2): the claude fixture's load turn and its verifier turn, with a
    stub m4_measure and a stub run-check; product+synthetic fixture behaviour, not measurement evidence."""
    FIXTURE=PKG/'fixtures/claude'
    RECORDINGS=ROOT/'tests/fixtures/protocol/claude/2.1.318'
    def setup_dirs(self):
        d=tmpdir(self);state=d/'state';project=d/'project';state.mkdir();project.mkdir()
        git=['git','-c','user.name=t','-c','user.email=t@example.invalid','-C',str(project)]
        subprocess.run(git+['init','-q'],check=True);(project/'a').write_text('a\n')
        subprocess.run(git+['add','a'],check=True);subprocess.run(git+['commit','-qm','init'],check=True)
        stub=d/'m4_measure'
        stub.write_text('#!/usr/bin/env python3\nimport json,sys\na=sys.argv[1:]\n'
            'open(sys.argv[0]+".argv","w").write(json.dumps(a))\n'
            'r=a[a.index("--record")+1];open(r,"a").write(json.dumps({"ident":json.loads(a[a.index("--ident")+1])})+"\\n")\n'
            'for k in (1,2,3): print(json.dumps({"type":"assistant","stub":k,"session_id":a[a.index("--session")+1]}),flush=True)\n')
        stub.chmod(0o755)
        return d,state,project,stub
    def turn(self,state,project,stub,prompt,env=None):
        return subprocess.run([sys.executable,str(self.FIXTURE),str(state),str(self.RECORDINGS),str(stub),'load','-p'],
                              input=prompt,capture_output=True,text=True,cwd=project,env=env or dict(os.environ),timeout=60)
    def ident(self,d,role):
        return (f'\n#### 本次 Attempt\n- run_id：R1\n- task_id：T1\n- attempt_id：A1\n- role：{role}\n- role_epoch：1\n'
                f'- 输出文件（TaskResult 与发出的消息，每行一个 JSON 对象）：{d/"out.jsonl"}\n')
    def test_the_developer_load_runs_the_agent_in_this_session_then_commits_and_completes(self):
        d,state,project,stub=self.setup_dirs()
        p=self.turn(state,project,stub,self.ident(d,'developer'))
        self.assertEqual(p.returncode,0,p.stderr)
        frames=[json.loads(l) for l in p.stdout.splitlines()]
        session=frames[0]['session_id']
        self.assertEqual((frames[0]['type'],frames[0].get('subtype')),('system','init'))
        self.assertEqual([f.get('stub') for f in frames[1:4]],[1,2,3],'the agent lines follow the init frame')
        self.assertTrue(all(f['session_id']==session for f in frames if 'session_id' in f))
        self.assertEqual(frames[-1]['type'],'result');self.assertEqual(frames[-1]['result'],'fixture load done')
        argv=json.loads(Path(str(stub)+'.argv').read_text())
        self.assertEqual(argv[:8],['agent','--rate','100','--count','10000','--bytes','8192','--setsid-descendant'])
        self.assertEqual(argv[argv.index('--session')+1],session)
        self.assertEqual(json.loads((state/'developer.jsonl').read_text())['ident']['run_id'],'R1')
        out=[json.loads(l) for l in (d/'out.jsonl').read_text().splitlines()]
        self.assertEqual([(o['status'],o['role']) for o in out],[('COMPLETED','developer')])
        log=subprocess.run(['git','-C',str(project),'log','--format=%s'],capture_output=True,text=True,check=True).stdout
        self.assertEqual(log.splitlines()[0],'m4 load work A1')
        self.assertEqual(subprocess.run(['git','-C',str(project),'status','--porcelain'],capture_output=True,text=True).stdout,'')
    def test_a_spec_review_whose_role_prose_names_the_verified_task_is_no_verification(self):
        d,state,project,stub=self.setup_dirs()
        prompt='身份头给出被验证的任务（不是本Task）、被测候选的六项身份。\n'+self.ident(d,'reviewer')+'m4 load\n'
        p=self.turn(state,project,stub,prompt,env=dict(os.environ,HOH_RUN_CHECK=str(d/'absent')))
        self.assertEqual(p.returncode,0,p.stderr)
        final=[json.loads(l) for l in p.stdout.splitlines()][-1]['result']
        self.assertEqual(json.loads(final.split('```hoh-report\n',1)[1].split('\n```',1)[0])['scope'],['REQ-901'])
        self.assertFalse((state/'checks.jsonl').exists())
    def test_a_verifier_runs_the_check_and_reports_pass_over_the_in_scope_acs(self):
        d,state,project,stub=self.setup_dirs()
        check=d/'run-check';check.write_text('#!/bin/sh\necho "$@" > "$0.argv"\nexit 0\n');check.chmod(0o755)
        prompt=(self.ident(d,'qa').replace('- role：qa\n','- role：qa\n- 被验证的任务（不是本 Task）：T0\n')
                +'\n#### 验收标准（in-scope AC，原文）\n- AC-901-01：given: fixture\n')
        p=self.turn(state,project,stub,prompt,env=dict(os.environ,HOH_RUN_CHECK=str(check)))
        self.assertEqual(p.returncode,0,p.stderr)
        self.assertEqual(Path(str(check)+'.argv').read_text().split(),['m4-check'])
        final=[json.loads(l) for l in p.stdout.splitlines()][-1]['result']
        report=json.loads(final.split('```hoh-report\n',1)[1].split('\n```',1)[0])
        self.assertEqual(report,{'role':'qa','status':'PASS','scope':['AC-901-01'],'findings':[]})
        self.assertEqual(json.loads((d/'out.jsonl').read_text())['status'],'COMPLETED')


class R2Measure(unittest.TestCase):
    """ADR-042 decisions 1, 2 and 10 (R2): the measure phase's records of the driver and the units; derive's step-14
    input fate. Pure data, not measurement evidence."""
    def fast(self):
        samples=[{'seq':n,'marker':n,'emit_mono_ns':n,'receive_mono_ns':n+1,'latency_ns':1} for n in range(10000)]
        facts={'status':'PASS','committed_seqs':list(range(10000)),'received_seqs':list(range(10000)),
               'inputs':[{'accepted_seq':n,'queued_seq':n+100,'rejected_seq':n+200} for n in range(100)],
               'input_fate_missing':[],'kinds':{'tool':1,'decision':1,'acceptance':1},
               'clock':{'agent_boot_id':'b','driver_boot_id':'b','agent_time_ns':1,'driver_time_ns':1},
               'auth':{'valid':200,'missing':403,'wrong':403,'host':403}}
        return samples,facts
    def test_an_input_without_its_fate_is_input_fate_missing(self):
        import derive
        samples,facts=self.fast()
        self.assertEqual(derive.evaluate('sse_fast',samples,facts)['status'],'PASS')
        v=derive.evaluate('sse_fast',samples,dict(facts,input_fate_missing=['m4-steer-0/input']))
        self.assertEqual((v['status'],v['reason']),('FAIL','INPUT_FATE_MISSING'))
    def test_the_sse_record_binds_the_driver_samples_and_rows(self):
        import collect,derive,measure
        d=tmpdir(self);ev=d/'evidence';ev.mkdir();drv=d/'driver';drv.mkdir()
        samples,facts=self.fast()
        (drv/'sse_fast.jsonl').write_text(''.join(json.dumps(dict(x,subscenario='sse_fast',path='service'))+'\n' for x in samples))
        (drv/'result.json').write_text(json.dumps({'auth':facts['auth'],'rows':[
            {'subscenario':'sse_fast','path':'service','facts':facts,'samples_file':str(drv/'sse_fast.jsonl')},
            {'subscenario':'sse_conflict','path':'service','facts':{'auth':facts['auth'],'after':1,'last_event_id':2,
             'http_status':409,'code':'CONFLICT','status':'PASS'}}]}))
        from unittest import mock
        with mock.patch.dict(os.environ,{},clear=False):
            os.environ.pop('HOH_M4_EXEC_ID',None)
            rec=measure.sse_record(ev,'service',{'driver':{'result':str(drv/'result.json'),'exit':0}})
            collect.bound_json(ev,ev/'m4/sse/service.json',rec)
            rows,descriptors,_raw=collect.release_data(ev)
        self.assertEqual(rec['rows'][0]['samples']['path'],'samples/sse_fast-service.jsonl')
        self.assertEqual({(r['subscenario'],r['status']) for r in rows},{('sse_fast','PASS'),('sse_conflict','PASS')})
        self.assertEqual(next(x for x in descriptors if x['subscenario']=='sse_fast' and x['path']=='service')['lines'],10000)
        # A failed auth assertion opens no stream: every subscenario of the path derives AUTH_SHAPE.
        (drv/'result.json').write_text(json.dumps({'auth':dict(facts['auth'],host=200)}))
        failed=measure.sse_record(ev,'scope',{'driver':{'result':str(drv/'result.json'),'exit':1}})
        self.assertEqual([derive.evaluate(r['subscenario'],[],r['facts'])['reason'] for r in failed['rows']],['AUTH_SHAPE']*4)
    def test_the_units_record_reports_other_units_that_changed(self):
        import measure
        before={'units':{'a.service':'active/running','hoh-host@x.service':'active/running'},'hosts':[[1,'5']]}
        after={'units':{'a.service':'inactive/dead','hoh-host@x.service':'active/running'},'hosts':[]}
        rec=measure.units_record(before,after)
        self.assertEqual((rec['gate'],rec['mode']),(False,'component'))
        self.assertEqual(rec['changed_other_units'],{'a.service':['active/running','inactive/dead']})
        self.assertEqual(rec['hoh_host_units_before'],['hoh-host@x.service'])
        self.assertEqual(rec['old_hosts_before'],[[1,'5']])


# ---- ADR-042 decision 3 backfill, lead decision D-R3-1 (R3B-001): the clone runs as the fixture's own project. ----
class CloneProject(unittest.TestCase):
    """clone_project.py on synthetic stores: the projects table of contracts/sql/001_initial.sql, the helper's select
    stood in by a read-only script. Not the fixture, not the candidate host."""
    HELPER=("#!/usr/bin/env python3\nimport json,sqlite3,sys\n"
            "if sys.argv[1]=='integrity':\n"
            # The helper's `integrity <db>`: PRAGMA integrity_check read-only; each call logs the projects rows it saw.
            " c=sqlite3.connect('file:'+sys.argv[2]+'?mode=ro',uri=True)\n"
            " rows=[list(r) for r in c.execute('PRAGMA integrity_check')]\n"
            " open(sys.argv[0]+'.calls','a').write(json.dumps(c.execute('SELECT repo_path FROM projects').fetchall())+'\\n')\n"
            " print(json.dumps({'integrity_check':rows,'ok':rows==[['ok']]}));sys.exit(0 if rows==[['ok']] else 1)\n"
            "_,cmd,mode,db,sql=sys.argv\n"
            "assert cmd=='select' and mode in ('--readonly','--immutable')\n"
            "c=sqlite3.connect('file:'+db+'?mode=ro',uri=True);cur=c.execute(sql)\n"
            "print(json.dumps({'columns':[d[0] for d in cur.description],'rows':[list(r) for r in cur.fetchall()]}))\n")
    # A helper whose integrity_check of the clone is not ok (a stand-in for a damaged store); its select is HELPER's.
    DAMAGED=("#!/usr/bin/env python3\nimport json,os,sys\n"
             "if sys.argv[1]=='integrity':\n"
             " print(json.dumps({'integrity_check':[['*** in database main ***'],['Page 2: btreeInitPage() returns error code 11']],"
             "'ok':False}));sys.exit(1)\n"
             "os.execv(%r,[%r]+sys.argv[1:])\n")
    def store(self,rows):
        import sqlite3
        root=tmpdir(self);helper=root/'helper';helper.write_text(self.HELPER);helper.chmod(0o755)
        project=root/'clone/project';(project/'.hoh').mkdir(parents=True)
        ddl=next(l for l in (ROOT/'contracts/sql/001_initial.sql').read_text().splitlines()
                 if l.startswith('CREATE TABLE projects('))
        c=sqlite3.connect(project/'.hoh/state.db');c.execute('PRAGMA journal_mode=wal');c.execute(ddl)
        c.executemany('INSERT INTO projects(project_id,repo_path,host_epoch,created_at) VALUES (?,?,?,?)',rows)
        c.commit();c.close()
        return root,helper,project
    def projects(self,project):
        import sqlite3
        c=sqlite3.connect(f'file:{project}/.hoh/state.db?mode=ro',uri=True)
        try:return c.execute('SELECT project_id,repo_path,host_epoch FROM projects ORDER BY rowid').fetchall()
        finally:c.close()
    def test_rebind_moves_the_one_project_row_to_the_clone_path_in_one_recorded_update(self):
        import clone_project
        _root,helper,project=self.store([('p-fixture','/prepared/R/project',1,'now')])
        rec=clone_project.rebind(helper,project)
        here=os.path.realpath(project)
        self.assertEqual(self.projects(project),[('p-fixture',here,1)])
        self.assertEqual(rec['project_id'],'p-fixture');self.assertEqual(rec['changes'],1)
        self.assertEqual(rec['before'],{'project_id':'p-fixture','repo_path':'/prepared/R/project','host_epoch':1})
        self.assertEqual(rec['after'],{'project_id':'p-fixture','repo_path':here,'host_epoch':1})
        self.assertEqual(rec['statement'],clone_project.UPDATE)
        self.assertEqual(rec['parameters'],[here,'p-fixture','/prepared/R/project'])
        self.assertTrue(rec['engine'].startswith('python sqlite3 '))
    def test_rebind_refuses_a_store_without_exactly_one_project_and_writes_nothing(self):
        import clone_project
        for rows in ([],[('p-fixture','/prepared/R/project',1,'now'),('p-new','/clone/project',1,'now')]):
            _root,helper,project=self.store(rows)
            with self.assertRaises(clone_project.ProjectError) as e:clone_project.rebind(helper,project)
            self.assertEqual(e.exception.code,'BACKFILL_CLONE_PROJECT')
            self.assertIn(f'{len(rows)} projects rows',str(e.exception))
            self.assertEqual(self.projects(project),[r[:3] for r in rows])
    def test_rebind_never_writes_under_the_fixture_root(self):
        import clone_project
        root,helper,project=self.store([('p-fixture','/prepared/R/project',1,'now')])
        with self.assertRaises(clone_project.ProjectError) as e:clone_project.rebind(helper,project,fixture_root=root/'clone')
        self.assertIn('never written',str(e.exception))
        self.assertEqual(self.projects(project),[('p-fixture','/prepared/R/project',1)])
    def test_rebind_runs_integrity_check_through_the_helper_after_the_update(self):
        # Lead decision D-R23-2: after the UPDATE and before the host start, the helper's read-only integrity_check.
        import clone_project
        _root,helper,project=self.store([('p-fixture','/prepared/R/project',1,'now')])
        rec=clone_project.rebind(helper,project)
        self.assertEqual(rec['integrity'],{'integrity_check':[['ok']],'ok':True})
        self.assertIsInstance(rec['integrity_s'],float)
        # The one integrity call saw the rewritten row: it ran after the UPDATE.
        calls=[json.loads(l) for l in Path(f'{helper}.calls').read_text().splitlines()]
        self.assertEqual(calls,[[[os.path.realpath(project)]]])
    def test_rebind_fails_a_clone_whose_integrity_check_is_not_ok_and_keeps_the_record(self):
        import backfill,clone_project
        root,plain,project=self.store([('p-fixture','/prepared/R/project',1,'now')])
        helper=root/'helper-damaged';helper.write_text(self.DAMAGED%(str(plain),str(plain)));helper.chmod(0o755)
        with self.assertRaises(clone_project.ProjectError) as e:clone_project.rebind(helper,project)
        self.assertEqual(e.exception.code,'BACKFILL_CLONE_PROJECT');self.assertIn('integrity_check',str(e.exception))
        self.assertEqual(e.exception.record['integrity']['ok'],False)
        self.assertEqual(e.exception.record['after']['repo_path'],os.path.realpath(project))
        # In the subcase: the record keeps the project row, no client (no host) is started.
        _root2,_h,project2=self.store([('p-fixture','/prepared/R/project',1,'now')])
        clients=[]
        launch=backfill.Launch(client=lambda ledger:clients.append(1),unit=lambda pid:{},stop=lambda:{})
        rec=backfill.subcase('backfill-normal',project2,launch,kill_it=False,out=None,helper=helper,rebind=True)
        self.assertEqual((rec['status'],rec['reason']),('FAIL','BACKFILL_CLONE_PROJECT'),rec)
        self.assertEqual(clients,[]);self.assertEqual(rec['project_row']['integrity']['ok'],False)
    def test_rebind_records_header_bytes_18_19_and_the_page_count_before_and_after(self):
        import clone_project,sqlite3
        _root,helper,project=self.store([('p-fixture','/prepared/R/project',1,'now')])
        db=project/'.hoh/state.db'
        def seen():
            c=sqlite3.connect(f'file:{db}?mode=ro',uri=True)
            try:page_size,page_count=c.execute('PRAGMA page_size').fetchone()[0],c.execute('PRAGMA page_count').fetchone()[0]
            finally:c.close()
            head=db.read_bytes()[:100]
            return {'write_version':head[18],'read_version':head[19],'page_size':page_size,'page_count':page_count,
                    'file_bytes':db.stat().st_size}
        before=seen()
        self.assertEqual((before['write_version'],before['read_version']),(2,2))
        rec=clone_project.rebind(helper,project)
        self.assertEqual(rec['header'],{'before':before,'after':seen()})
    def test_after_start_fails_a_second_project_and_a_host_of_another_project(self):
        import clone_project,sqlite3
        _root,helper,project=self.store([('p-fixture','/prepared/R/project',1,'now')])
        rec=clone_project.rebind(helper,project)
        self.assertEqual(clone_project.after_start(helper,project,rec,host={'project_id':'p-fixture','host_epoch':2}),[])
        bad=clone_project.after_start(helper,project,rec,host={'project_id':'p-new','host_epoch':1})
        self.assertEqual([b['code'] for b in bad],['BACKFILL_CLONE_PROJECT'])
        self.assertIn('host.json names project p-new',bad[0]['detail'])
        # What begin_host does for a path it does not know: a second project row.
        c=sqlite3.connect(project/'.hoh/state.db')
        c.execute("INSERT INTO projects(project_id,repo_path,host_epoch,created_at) VALUES ('p-new','/x',1,'now')")
        c.commit();c.close()
        bad=clone_project.after_start(helper,project,rec,host={'project_id':'p-fixture','host_epoch':2})
        self.assertEqual([b['code'] for b in bad],['BACKFILL_CLONE_PROJECT'])
        self.assertEqual([[r['project_id'] for r in a['rows']] for a in rec['after_start']],
                         [['p-fixture'],['p-fixture'],['p-fixture','p-new']])
    def test_subcase_rebinds_before_the_first_client_and_fails_two_projects_without_starting_one(self):
        import backfill,types
        _root,helper,project=self.store([('p-fixture','/prepared/R/project',1,'now'),('p-new','/clone/project',1,'now')])
        clients=[]
        launch=backfill.Launch(client=lambda ledger:clients.append(1),unit=lambda pid:{},stop=lambda:{})
        rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,helper=helper,rebind=True)
        self.assertEqual((rec['status'],rec['reason']),('FAIL','BACKFILL_CLONE_PROJECT'),rec)
        self.assertEqual(clients,[]);self.assertNotIn('project_row',rec)
    def test_subcase_records_the_rebind_and_checks_the_started_host(self):
        import backfill,types
        from unittest import mock
        _root,helper,project=self.store([('p-fixture','/prepared/R/project',1,'now')])
        stops=[]
        launch=backfill.Launch(client=lambda ledger:types.SimpleNamespace(poll=lambda:0,result=lambda:(0,'')),
                               unit=lambda pid:{'MainPID':str(pid)},stop=lambda:stops.append(1) or {'exit':0})
        ready={'identity':(os.getpid(),'1','b'),'host':{'project_id':'p-other','host_epoch':1},'ready_mono':backfill.mono()}
        # Complete on the host.log index_ready=true event instead of waiting for an artificial 0.3 s deadline
        # that raced four Python helper spawns under load (FLAKE-12).
        (project/'.hoh/host.log').write_text(''.join(
            f'ui.backfill.{k} host_pid={os.getpid()} host_start_time=1 boot_id=b generation=1 indexed_through={t} '
            f'target_watermark=1 index_ready={r}\n' for k,t,r in (('begin',0,'false'),('progress',1,'true'))))
        with mock.patch.object(backfill,'wait_ready',return_value=ready):
            rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,helper=helper,rebind=True)
        self.assertEqual(rec['project_row']['after']['repo_path'],os.path.realpath(project))
        self.assertEqual([b['code'] for b in rec['failures']],['BACKFILL_CLONE_PROJECT'],rec['failures'])
        self.assertEqual(rec['project_row']['after_start'][0]['host_project_id'],'p-other');self.assertEqual(stops,[1])
    def test_the_release_phase_rebinds_each_clone_outside_the_fixture_root(self):
        import backfill,types
        from unittest import mock
        ev=BackfillRelease.evidence(self);calls=[]
        fake=types.SimpleNamespace(Backfill=BackfillRelease.service())
        def sub(name,project,launch,**kw):
            calls.append((name,kw['rebind'],kw['fixture_root'],kw['helper']))
            return {'clone':name,'status':'PASS','reason':None,'failures':[],'index':{'digest':'d'},'host_down':True,'resources_ended':True}
        # Clones of no probe and no facility: their release clauses are test_m4measure_s4_facts.py's (S2D-R8).
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase',side_effect=sub),\
             mock.patch.object(backfill.scale_judge,'unpassed',return_value=[]):
            self.assertEqual(backfill.release_phase(ev,500,lambda t:None),0)
        self.assertEqual(calls,[(n,True,'/prepared/fixture-root',str(ev/'no-helper'))
                                for n in ('backfill-normal','backfill-kill')])


# ---- ADR-042 decision 3 backfill invariants, lead decision D-R23-1 (R23-001): the outbox compared row by row. ----
class OutboxInvariants(unittest.TestCase):
    """candidate_readback's per-row outbox and receipt comparison of an upgraded clone and the clone step's per-row
    before snapshot, on synthetic stores of the old schema (contracts/sql/001 and 002). The helper's select is stood
    in by CloneProject's read-only script; the stand-in readback is fixture_fields of the store before the "host"
    (m4_candidate_readback_matches_fixture_readback ties the two on the real fixture). The "host" is one SQL write per
    case: the runner's ACK of a runtime notice (crates/hoh-core/src/persistence/runner.rs RunnerJob::Ack) or a
    mutation. Not the fixture, not the candidate host."""
    NOTICE='R/notice'
    def store(self):
        import sqlite3,candidate_readback
        root=tmpdir(self);helper=root/'helper';helper.write_text(CloneProject.HELPER);helper.chmod(0o755)
        project=root/'clone/project';(project/'.hoh/objects').mkdir(parents=True)
        db=project/'.hoh/state.db'
        c=sqlite3.connect(db)
        for name in ('001_initial.sql','002_spec_drafting.sql'):c.executescript((ROOT/'contracts/sql'/name).read_text())
        c.execute("INSERT INTO projects(project_id,repo_path,host_epoch,created_at) VALUES ('p-fixture','/prepared/R/project',1,'t')")
        c.execute("INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES ('R','p-fixture','FAILED','AUTO','t')")
        for seq,kind in enumerate(('decision.applied','schedule.round','schedule.round','candidate_ready'),1):
            c.execute('INSERT INTO events(seq,project_id,event_id,run_id,kind,payload_json,created_at) VALUES (?,?,?,?,?,?,?)',
                      (seq,'p-fixture',f'e{seq}','R',kind,'{}','t'))
        rows=[(self.NOTICE,1,'runtime','{"notice":"runtime","kind":"run.started","run_id":"R"}','PENDING'),
              ('R/m1',2,'developer','{"n":1}','ACKED'),('R/m2',3,'developer','{"n":2}','ACKED'),
              ('R/hcp',4,'reviewer','{"n":3}','PENDING')]
        c.executemany("INSERT INTO outbox(message_id,event_seq,run_id,recipient_role,role_epoch,payload_json,state) "
                      "VALUES (?,?,'R',?,1,?,?)",rows)
        c.execute("INSERT INTO receipts(consumer,message_id,applied_at,result_json) VALUES ('runner','R/m1','t','{}')")
        c.commit();c.close()
        readback=candidate_readback.fixture_fields(helper,db,project/'.hoh/objects',4,mode='--readonly')
        return helper,project,db,readback
    def write(self,db,*sql):
        import sqlite3
        c=sqlite3.connect(db)
        for s in sql:c.execute(s)
        c.commit();c.close()
    def settle(self,db):
        # What the candidate's runner does with a run.started notice it takes (RunnerJob::Ack).
        self.write(db,f"UPDATE outbox SET state='ACKED',next_retry_at=NULL WHERE message_id='{self.NOTICE}'")
    def disagree(self,db):
        """A run, the receipts and an outbox payload that are no longer the fixture's (test_m4measure_s4_facts.py)."""
        self.write(db,"UPDATE runs SET state='BLOCKED', blocked_reason='x'","DELETE FROM receipts",
                   "UPDATE outbox SET payload_json='{}' WHERE message_id='R/m2'")
    def check(self,helper,project,db,readback,before):
        import candidate_readback
        return candidate_readback.invariants(helper,db,project/'.hoh/objects',readback,None,mode='--readonly',
                                             before=before)
    def test_the_before_snapshot_is_per_row_and_tied_to_the_manifest_counts(self):
        import candidate_readback
        helper,project,db,readback=self.store()
        before,bad=candidate_readback.outbox_before(helper,db,readback)
        self.assertEqual(bad,[])
        self.assertEqual([r['message_id'] for r in before['outbox']],['R/hcp','R/m1','R/m2',self.NOTICE])
        self.assertEqual(before['outbox'][3],{'message_id':self.NOTICE,'event_seq':1,'run_id':'R','recipient_role':'runtime',
            'role_epoch':1,'payload_json':'{"notice":"runtime","kind":"run.started","run_id":"R"}','state':'PENDING',
            'attempt_count':0,'next_retry_at':None,'last_error':None,'kind':'decision.applied'})
        self.assertEqual(before['receipts'],[{'consumer':'runner','message_id':'R/m1','applied_at':'t','result_json':'{}'}])
        summary=candidate_readback.snapshot_summary(before)
        self.assertEqual((summary['outbox_rows'],summary['receipts']),(4,1))
        self.assertEqual(summary['counts'],readback['outbox_by_kind_recipient_state'])
        # A store whose outbox is not the manifest's (one row more than the counts say) is no fixture clone: FAIL.
        self.write(db,"INSERT INTO outbox(message_id,event_seq,run_id,recipient_role,role_epoch,payload_json,state) "
                      "VALUES ('R/extra',2,'R','qa',1,'{}','ACKED')")
        _before,bad=candidate_readback.outbox_before(helper,db,readback)
        self.assertEqual([(b['code'],b['field']) for b in bad],[('BACKFILL_INVARIANT','outbox_before.counts')])
        self.assertEqual(bad[0]['actual']['schedule.round/qa/ACKED'],1)
    def test_a_settled_runtime_notice_is_listed_apart_with_its_receipt(self):
        import candidate_readback
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db)
        self.write(db,f"INSERT INTO receipts(consumer,message_id,applied_at,result_json) VALUES ('runner','{self.NOTICE}','t2','{{}}')")
        bad,facts=self.check(helper,project,db,readback,before)
        self.assertEqual(bad,[])
        self.assertEqual(facts['outbox_settled'],[{'message_id':self.NOTICE,'reason':'runtime_notice_settled',
            'kind':'decision.applied','notice_kind':'run.started','run_id':'R','run_state':'FAILED',
            'before':{'state':'PENDING','attempt_count':0,'next_retry_at':None,'last_error':None},
            'after':{'state':'ACKED','attempt_count':0,'next_retry_at':None,'last_error':None},
            'receipts':[{'consumer':'runner','message_id':self.NOTICE,'applied_at':'t2','result_json':'{}'}]}])
        self.assertEqual(facts['outbox_rows_before'],4)
    def test_a_runtime_notice_not_settled_fails_with_its_own_reason(self):
        import candidate_readback
        for end in ('PENDING','DELIVERING','DEAD_LETTER'):
            with self.subTest(end=end):
                helper,project,db,readback=self.store()
                before,_=candidate_readback.outbox_before(helper,db,readback)
                if end!='PENDING':
                    self.write(db,f"UPDATE outbox SET state='{end}',attempt_count=1 WHERE message_id='{self.NOTICE}'")
                bad,facts=self.check(helper,project,db,readback,before)
                self.assertEqual([(b['code'],b['field'],b['actual']) for b in bad],
                                 [('BACKFILL_NOTICE_UNSETTLED',f'outbox.unsettled.{self.NOTICE}',end)])
                self.assertEqual(facts['outbox_settled'],[])
    def test_every_other_outbox_change_fails(self):
        import candidate_readback
        insert=("INSERT INTO outbox(message_id,event_seq,run_id,recipient_role,role_epoch,payload_json,state) "
                "VALUES ('R/new',2,'R','developer',1,'{}','ACKED')")
        cases={
            'non_runtime_pending_acked':(["UPDATE outbox SET state='ACKED' WHERE message_id='R/hcp'"],['outbox.changed.R/hcp']),
            'listed_payload':([f"UPDATE outbox SET payload_json='{{}}' WHERE message_id='{self.NOTICE}'"],
                              [f'outbox.changed.{self.NOTICE}']),
            'acked_payload':(["UPDATE outbox SET payload_json='{\"n\":9}' WHERE message_id='R/m1'"],['outbox.changed.R/m1']),
            'acked_delivery_column':(["UPDATE outbox SET attempt_count=attempt_count+1 WHERE message_id='R/m1'"],
                                     ['outbox.changed.R/m1']),
            'missing':(["DELETE FROM outbox WHERE message_id='R/m2'"],['outbox.missing.R/m2']),
            'new':([insert],['outbox.new.R/new']),
            # Same kind, recipient and state: the count rule ADR-042 had (counts by kind and state unchanged) passes it.
            'same_kind_state_swap':(["UPDATE outbox SET message_id='R/m3' WHERE message_id='R/m2'"],
                                    ['outbox.missing.R/m2','outbox.new.R/m3']),
        }
        for name,(sql,fields) in cases.items():
            with self.subTest(case=name):
                helper,project,db,readback=self.store()
                before,_=candidate_readback.outbox_before(helper,db,readback)
                self.settle(db);self.write(db,*sql)
                bad,facts=self.check(helper,project,db,readback,before)
                self.assertEqual([(b['code'],b['field']) for b in bad],[('BACKFILL_INVARIANT',f) for f in fields],bad)
                if name=='same_kind_state_swap':
                    # Apart from the settled notice's own kind, the counts are those of the manifest.
                    now=candidate_readback.fixture_fields(helper,db,project/'.hoh/objects',4,mode='--readonly')
                    other=lambda c:{k:v for k,v in c.items() if not k.startswith('decision.applied/')}
                    self.assertEqual(other(now['outbox_by_kind_recipient_state']),
                                     other(readback['outbox_by_kind_recipient_state']))
                if name!='listed_payload':
                    self.assertEqual([s['message_id'] for s in facts['outbox_settled']],[self.NOTICE])
    def test_an_unlisted_receipt_fails(self):
        import candidate_readback
        for message in ('R/m2','R/hcp'):
            with self.subTest(message=message):
                helper,project,db,readback=self.store()
                before,_=candidate_readback.outbox_before(helper,db,readback)
                self.settle(db)
                self.write(db,f"INSERT INTO receipts(consumer,message_id,applied_at,result_json) VALUES ('runner','{message}','t2','{{}}')")
                bad,facts=self.check(helper,project,db,readback,before)
                self.assertEqual([(b['code'],b['field']) for b in bad],[('BACKFILL_INVARIANT',f'receipts.new.runner/{message}')])
                self.assertEqual(facts['outbox_settled'][0]['receipts'],[])
        # A receipt the fixture had is kept as it was.
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db);self.write(db,"UPDATE receipts SET result_json='{\"x\":1}' WHERE message_id='R/m1'")
        bad,_=self.check(helper,project,db,readback,before)
        self.assertEqual([(b['code'],b['field']) for b in bad],[('BACKFILL_INVARIANT','receipts.changed.runner/R/m1')])
    def test_subcase_takes_the_snapshot_after_the_clone_step_and_before_the_first_client(self):
        import backfill,types
        from unittest import mock
        helper,project,db,readback=self.store()
        clients=[]
        def client(ledger):
            # The host settles its runtime notice at its first start: a snapshot taken after this would not be the
            # fixture's (its counts would differ from the manifest's).
            clients.append(1);self.settle(db)
            return types.SimpleNamespace(poll=lambda:0,result=lambda:(0,''))
        launch=backfill.Launch(client=client,unit=lambda pid:{'MainPID':str(pid)},stop=lambda:{'exit':0})
        ready={'identity':(os.getpid(),'1','b'),'host':{'project_id':'p-fixture','host_epoch':2},'ready_mono':backfill.mono()}
        # The host's begin and ready lines let subcase complete on the index_ready=true event without
        # waiting for a deadline; use subcase's default BACKFILL_S budget rather than a 3 s wall-clock
        # cap that raced 55 Python helper spawns under load (FLAKE-12).
        (project/'.hoh/host.log').write_text(''.join(
            f'ui.backfill.{k} host_pid={os.getpid()} host_start_time=1 boot_id=b generation=1 indexed_through={t} '
            f'target_watermark=1 index_ready={r}\n' for k,t,r in (('begin',0,'false'),('progress',1,'true'))))
        with mock.patch.object(backfill,'wait_ready',return_value=ready):
            rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,helper=helper,rebind=True,
                                 fixture_readback=readback)
        self.assertEqual(clients,[1])
        self.assertEqual(rec['project_row']['after']['repo_path'],os.path.realpath(project))
        self.assertEqual(rec['outbox_before']['counts'],readback['outbox_by_kind_recipient_state'])
        self.assertEqual([s['message_id'] for s in rec['invariants']['outbox_settled']],[self.NOTICE])
        self.assertFalse([b for b in rec['failures'] if b['code']=='BACKFILL_NOTICE_UNSETTLED' or
                          str(b.get('field','')).startswith('outbox')],rec['failures'])
    def test_subcase_with_a_snapshot_unlike_the_manifest_starts_no_host(self):
        import backfill,copy
        helper,project,db,readback=self.store()
        forged=copy.deepcopy(readback);forged['outbox_by_kind_recipient_state']['decision.applied/runtime/PENDING']=2
        clients=[]
        launch=backfill.Launch(client=lambda ledger:clients.append(1),unit=lambda pid:{},stop=lambda:{})
        rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,helper=helper,rebind=True,
                             fixture_readback=forged)
        self.assertEqual((rec['status'],rec['reason']),('FAIL','BACKFILL_INVARIANT'),rec)
        self.assertEqual(rec['failures'][0]['field'],'outbox_before.counts')
        self.assertEqual(clients,[]);self.assertIn('project_row',rec)


# ---- ADR-042 R2 decision 1, lead decision D-R3-2 (R3B-004, the FLK-21 class): the driver's exit file is whole. ----
class DriverExitFile(unittest.TestCase):
    """The launcher shell's exit record (private.EXIT_RECORD) against its reader (setup.Driver.wait and finish): a
    writer slow between creating and writing a file must never let the reader take an empty or partial driver.exit."""
    SLOW=('echo() { sleep 0.5; builtin echo "$@"; }; printf() { sleep 0.5; builtin printf "$@"; }; ')
    def test_a_slow_exit_write_is_never_read_partial(self):
        import private,setup
        d=tmpdir(self)/'driver';d.mkdir()
        # A command exiting 7, then the launcher's own record of it; every echo/printf writes 0.5 s after its file
        # was created (shell functions shadowing the builtins, the delay FLK-21's red used).
        writer=subprocess.Popen(['bash','-c',self.SLOW+'(exit 7); '+private.EXIT_RECORD],
                                env={'EXIT_FILE':str(d/'driver.exit'),'PATH':'/usr/bin:/bin'})
        self.addCleanup(writer.wait,30)
        import owned
        driver=setup.Driver.__new__(setup.Driver);driver.dir=d;driver.rec=None;driver.done=False
        driver.owner=owned.Owned('driver-test')
        driver.wait_exit(30)
        self.assertEqual(driver.finish()['exit'],7)
        self.assertEqual(writer.wait(30),0)
        self.assertEqual(sorted(p.name for p in d.iterdir()),['driver.exit'])


# ---- Review round 1 of the R2+R3 integration (M4T03R23-100..105): the reviewer's injections as bundle tests. ----
class R23LifecycleEdges(unittest.TestCase):
    """Pattern (a): a bound is judged by when its observation completed, every I/O timeout clamped to what is left;
    (b): cleanup is owned from the start, every early exit stops and waits; (c): a stop is checked and a host not
    proven ended blocks what follows. Synthetic: dummy processes and local servers, never measurement evidence."""
    BOOT='0b2c7d4e-1111-4222-8333-944455556666'
    def child(self,seconds=30):
        p=subprocess.Popen(['sleep',str(seconds)])
        def reap():
            if p.poll() is None:p.kill()
            p.wait(10)
        self.addCleanup(reap);return p
    def line(self,ident,kind,t,ready):
        return (f'ui.backfill.{kind} host_pid={ident[0]} host_start_time={ident[1]} boot_id={ident[2]} generation=1 '
                f'indexed_through={t} target_watermark=1000 index_ready={str(ready).lower()}\n')
    def test_a_ready_answer_completed_after_the_first_ready_bound_is_no_ready(self):
        # M4T03R23-100, the reviewer's injection: /healthz answers 200 but the answer completes at 30.2 s of a 30 s
        # bound. It must FAIL BACKFILL_FIRST_READY_BOUND (it passed with first_ready_s=30.2), and the host stops.
        import backfill,types
        from unittest import mock
        project=tmpdir(self);(project/'.hoh').mkdir();now=[100.0];host=self.child()
        ident=(host.pid,backfill.start_time(host.pid),backfill.boot_id())
        (project/'.hoh/host.log').write_text(self.line(ident,'begin',0,False)+self.line(ident,'progress',1000,True))
        timeouts=[]
        def health(port,dl):
            timeouts.append((dl.remaining(),130.0-now[0]));now[0]=130.2;return True
        stops=[]
        def stop():
            stops.append(1);host.terminate();host.wait(10);return {'exit':0}
        launch=backfill.Launch(lambda ledger:types.SimpleNamespace(poll=lambda:0,result=lambda:(0,'')),lambda pid:{'MainPID':str(pid)},stop)
        import deadline
        with mock.patch.object(deadline,'now',side_effect=lambda:now[0]),\
             mock.patch.object(backfill,'host_json',return_value={'pid':ident[0],'port':12345}),\
             mock.patch.object(backfill,'healthz',side_effect=health):
            rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,deadline=700)
        self.assertEqual((rec['status'],rec['reason']),('FAIL','BACKFILL_FIRST_READY_BOUND'),rec)
        self.assertNotIn('first_ready_s',rec)
        self.assertAlmostEqual(rec['first_ready_late_s'],30.2,places=6)
        self.assertTrue(all(t<=left for t,left in timeouts),timeouts)
        self.assertEqual(stops,[1]);self.assertTrue(rec['host_down'],rec)
    def test_a_real_ready_answer_slower_than_the_bound_is_refused_and_its_wait_clamped(self):
        # M4T03R23-100, the reviewer's real local HTTP experiment: the answer takes 0.15 s, the bound is 0.05 s.
        import backfill,http.server,threading
        from unittest import mock
        class Slow(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                time.sleep(0.15);self.send_response(200);self.end_headers()
            def log_message(self,*a):pass
        server=http.server.HTTPServer(('127.0.0.1',0),Slow);server.timeout=2
        thread=threading.Thread(target=server.handle_request);thread.start()
        def joined():
            thread.join(5);server.server_close()
        self.addCleanup(joined)
        real=backfill.healthz;asked=[]
        def spy(port,dl):
            asked.append((dl.remaining(),end-backfill.mono()));return real(port,dl)
        begin=backfill.mono();end=begin+0.05
        with mock.patch.object(backfill,'host_json',return_value={'pid':os.getpid(),'port':server.server_port}),\
             mock.patch.object(backfill,'healthz',side_effect=spy):
            rec=backfill.wait_ready(Path('.'),begin,0.05)
        self.assertIsNone(rec['ready_mono'],rec)
        self.assertTrue(asked and all(t<=left+1e-3 for t,left in asked),asked)
    def test_a_restart_ready_or_a_reconcile_after_its_bound_is_none(self):
        # M4T03R23-100: the restart's ready goes through the same function; kill->reconcile is judged by when the
        # SSE line was received, and its socket waits are clamped to the bound.
        import backfill,http.server,threading
        from unittest import mock
        import deadline
        now=[200.0]
        def health(port,dl):now[0]+=dl.remaining()+0.5;return True
        with mock.patch.object(deadline,'now',side_effect=lambda:now[0]),\
             mock.patch.object(backfill,'host_json',return_value={'pid':os.getpid(),'port':1}),\
             mock.patch.object(backfill,'healthz',side_effect=health):
            rec=backfill.wait_ready(Path('.'),200.0,0.4,not_pid=-1)
        self.assertIsNone(rec['ready_mono'],rec);self.assertIsNotNone(rec['late_mono'])
        class Late(http.server.BaseHTTPRequestHandler):
            protocol_version='HTTP/1.1'
            def do_GET(self):
                self.send_response(200);self.send_header('Content-Type','text/event-stream');self.end_headers()
                time.sleep(0.4)
                try:self.wfile.write(b'event: reconcile.completed\ndata: {}\n\n');self.wfile.flush()
                except OSError:pass
            def log_message(self,*a):pass
        server=http.server.HTTPServer(('127.0.0.1',0),Late);server.timeout=3
        thread=threading.Thread(target=server.handle_request);thread.start()
        def joined():
            thread.join(5);server.server_close()
        self.addCleanup(joined)
        begin=backfill.mono()
        got=backfill.sse_reconcile({'port':server.server_port,'token':'t'},0,deadline.Deadline(begin+0.15))
        self.assertIsNone(got)
        self.assertLess(backfill.mono()-begin,0.35)
    def test_a_client_ended_after_its_facility_bound_is_a_facility_failure(self):
        # M4T03R23-100 site: the client not ended within 120 s of t0 is a facility FAIL, judged when its end was seen.
        import backfill,types
        from unittest import mock
        now=[0.0]
        def poll():
            now[0]+=70.0;return 0 if now[0]>121 else None
        client=types.SimpleNamespace(poll=poll,result=lambda:(0,''))
        import deadline
        watch=backfill.ClientWatch();watch.watched=client
        with mock.patch.object(deadline,'now',side_effect=lambda:now[0]),mock.patch.object(backfill.time,'sleep'):
            rec=backfill.client_result(watch,0.0)
        self.assertTrue(rec['facility_fail'],rec)
    def test_a_failed_first_ready_stops_the_clone_and_waits_for_its_client(self):
        # M4T03R23-101, the reviewer's injection: the client was started, the first ready failed; the host's stop
        # was never called and the started child stayed alive. Cleanup is owned from the first client call.
        import backfill,types
        from unittest import mock
        project=tmpdir(self);(project/'.hoh').mkdir();children=[];stops=[];waited=[]
        def launched(ledger):
            children.append(self.child())
            def poll():
                waited.append(1);return children[0].poll()
            return types.SimpleNamespace(poll=poll,result=lambda:(children[0].returncode,''))
        def stop():
            stops.append(1)
            for c in children:
                if c.poll() is None:c.terminate()
                c.wait(5)
            return {'exit':0}
        launch=backfill.Launch(launched,lambda pid:{'MainPID':str(pid)},stop)
        with mock.patch.object(backfill,'wait_ready',return_value={'identity':None,'host':None,'ready_mono':None}):
            rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None)
        self.assertEqual((rec['status'],rec['reason']),('FAIL','BACKFILL_FIRST_READY_BOUND'),rec)
        # The host's stop ran while the client (ended only by it here) was not yet proven ended, and once more after
        # its end was proven (DC-R23d item 2: what a creator proven ended later could create is stopped again).
        self.assertEqual(stops,[1,1]);self.assertIsNotNone(children[0].poll())
        self.assertTrue(waited);self.assertIn('client',rec);self.assertTrue(rec['host_down'],rec)
    def test_a_client_call_that_fails_still_stops_the_host_it_may_have_started(self):
        # M4T03R23-101: responsibility is registered before the first step that can fail (the client call itself).
        import backfill
        project=tmpdir(self);(project/'.hoh').mkdir();stops=[]
        def client(ledger):raise backfill.LaunchError('CLIENT_IDENTITY_UNREAD','client 1 not released')
        # The client's end read back by its identity (as the private manager's launch does: its unit is gone).
        launch=backfill.Launch(client,lambda pid:{},lambda:stops.append(1) or {'exit':0},client_identity='u',
                               client_ended=lambda c:True)
        rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,deadline=backfill.mono()+5)
        self.assertEqual((rec['status'],rec['reason']),('FAIL','CLIENT_IDENTITY_UNREAD'),rec)
        self.assertEqual(stops,[1]);self.assertTrue(rec['host_down'])
        # Without a readback of the client's end, the host it may have started is stopped but never proven ended
        # (DC-R23d item 1: its absence may be "not yet created").
        stops.clear();launch=backfill.Launch(client,lambda pid:{},lambda:stops.append(1) or {'exit':0})
        FakeClock(self);rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,deadline=backfill.mono()+5)
        self.assertEqual(stops,[1]);self.assertFalse(rec['host_down'])
        host=next(r for r in rec['resources'] if r['kind']=='host')
        self.assertIsNone(host['ended']);self.assertIn('not proven ended',host['ended_unproven'])
    def test_a_host_still_alive_after_its_stop_fails_the_clone_and_blocks_the_next(self):
        # M4T03R23-102 in the backfill: a stop that returned but left the host running, or a stop that failed, is
        # BACKFILL_STOP; the phase starts no further clone.
        import backfill,types
        from unittest import mock
        project=tmpdir(self);(project/'.hoh').mkdir();host=self.child()
        ident=(host.pid,backfill.start_time(host.pid),backfill.boot_id())
        launch=backfill.Launch(lambda ledger:types.SimpleNamespace(poll=lambda:0,result=lambda:(0,'')),
                               lambda pid:{'MainPID':str(pid)},lambda:{'exit':0})
        ready={'identity':ident,'host':{},'ready_mono':backfill.mono()}
        with mock.patch.object(backfill,'wait_ready',return_value=ready):
            rec=backfill.subcase('backfill-kill',project,launch,kill_it=True,out=None,deadline=backfill.mono()+0.3)
        self.assertIn('BACKFILL_STOP',[b['code'] for b in rec['failures']],rec['failures'])
        self.assertFalse(rec['host_down'])
        def failing():raise backfill.LaunchError('BACKFILL_STOP',{'exit':1,'ActiveState':'active'})
        launch=backfill.Launch(lambda ledger:types.SimpleNamespace(poll=lambda:0,result=lambda:(0,'')),
                               lambda pid:{'MainPID':str(pid)},failing)
        with mock.patch.object(backfill,'wait_ready',return_value=dict(ready,identity=(os.getpid(),'1','b'))):
            rec=backfill.subcase('backfill-kill',project,launch,kill_it=True,out=None,deadline=backfill.mono()+0.3)
        self.assertEqual(rec['failures'][-1]['code'],'BACKFILL_STOP',rec['failures']);self.assertFalse(rec['host_down'])
        ev=BackfillRelease.evidence(self);calls=[]
        fake=types.SimpleNamespace(Backfill=BackfillRelease.service())
        def sub(name,project,launch,**kw):
            calls.append(name)
            return {'clone':name,'status':'FAIL','reason':'BACKFILL_STOP','failures':[{'code':'BACKFILL_STOP'}],
                    'host_down':False,'resources_ended':False}
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase',side_effect=sub):
            self.assertEqual(backfill.release_phase(ev,500,lambda t:None),1)
        self.assertEqual(calls,['backfill-normal'])
        summary=BackfillRelease.phase_summary(self,ev)
        self.assertEqual((summary['status'],summary['reason']),('FAIL','BACKFILL_STOP'))
        self.assertEqual(summary['not_started'],['backfill-kill'])
    def test_a_failed_service_host_stop_fails_measure_and_starts_no_scope_load(self):
        # M4T03R23-102, the reviewer's injection: stop_exit=1 with ActiveState=active; the scope path's load still
        # ran and measure.run returned 0. D-R2-4: path 1's host stops before path 2's load, proven.
        import measure,setup,private,backfill,collect,types
        from unittest import mock
        calls=[]
        class P:
            def __init__(self,*args):self.records={}
            def start(self):pass
            def start_slice(self):pass
            def systemctl(self,*args,**kw):
                calls.append(['systemctl',*args]);return types.SimpleNamespace(returncode=1,stderr='injected stop failure')
            def show(self,*args):return {'ActiveState':'active','SubState':'running','MainPID':str(os.getpid())}
        class Chain(setup.Chain):
            def __init__(self,p,path,*args,**kw):
                self.p=p;self.path=path;self.info={'pid':os.getpid()}
                self.host={'pid':os.getpid(),'start_time':backfill.start_time(os.getpid())}
                self.record={'status':'PASS','path':path}
            def run_load(self):calls.append(['run_load',self.path]);return self.record
            def host_unit(self):return 'owned-dummy.service'
        ev=tmpdir(self)
        builds={'candidate':{'binaries':{'hoh':{'path':'unused'},'m4_measure':{'path':'unused'}}},'helper':{'binary':'unused'}}
        env=mock.patch.dict(os.environ,{k:v for k,v in os.environ.items() if k!='HOH_M4_EXEC_ID'},clear=True)
        env.start();self.addCleanup(env.stop);collect.begin(ev)
        with mock.patch.object(collect,'read_bound',return_value={'builds':builds}),mock.patch.object(private,'Private',P),\
             mock.patch.object(setup,'Chain',Chain),mock.patch.object(measure.disk,'on_disk'),\
             mock.patch.object(measure,'real_state',return_value={'units':{},'hosts':[]}):
            with deadline.Handler(release.Interrupted):rc=measure.run(ev,lambda x:None,False)
        rec=json.loads((ev/'m4/setup/service.json').read_text())
        self.assertEqual(rc,1)
        self.assertEqual(calls,[['run_load','service'],['systemctl','stop','owned-dummy.service']])
        self.assertFalse(rec['host_stopped']['ok']);self.assertEqual((rec['status'],rec['reason']),('FAIL','HOST_STOP'))
        self.assertFalse((ev/'m4/setup/scope.json').exists())
    def test_a_rotation_between_the_listing_and_the_open_is_followed(self):
        # M4T03R23-104, the reviewer's rename experiment: a full, gapless stream rotated once more between the
        # follow's listing and its open was BACKFILL_LOG_REPLACED.
        import backfill_log
        from unittest import mock
        root=tmpdir(self);(root/'host.log').write_bytes(b'a'*32);reader=backfill_log.HostLog(root,32,5)
        self.addCleanup(reader.close);reader.poll()
        (root/'host.log').rename(root/'host.log.1');(root/'host.log').write_bytes(b'b'*32)
        original=reader._open;fired=[False]
        def rotate_before_open(name):
            if not fired[0]:
                fired[0]=True;(root/'host.log.1').rename(root/'host.log.2');(root/'host.log').rename(root/'host.log.1')
                (root/'host.log').write_bytes(b'c'*8)
            return original(name)
        with mock.patch.object(reader,'_open',side_effect=rotate_before_open):reader.poll()
        self.assertEqual(reader.stream(),b'a'*32+b'b'*32+b'c'*8)
        self.assertEqual(reader.rotations,2)
    def test_a_segment_replaced_between_the_listing_and_the_open_is_still_replaced(self):
        # M4T03R23-104: the newer segment the listing named is unlinked and a new host.log made (no rename): a lost
        # segment, never a rotation.
        import backfill_log
        from unittest import mock
        root=tmpdir(self);(root/'host.log').write_bytes(b'a'*32);reader=backfill_log.HostLog(root,32,5)
        self.addCleanup(reader.close);reader.poll()
        (root/'host.log').rename(root/'host.log.1');(root/'host.log').write_bytes(b'b'*32)
        # DC-R23c item 4: the replacement comes right after the reader's first contact with B (an open now; see
        # R23bHostLog): before it, B was never observed by this reader.
        def replace():
            (root/'host.log').unlink();(root/'host.log').write_bytes(b'c'*8)
        fired,a,b=R23bHostLog.after_first_contact(reader,lambda held:replace())
        with a,b:
            with self.assertRaises(backfill_log.LogError) as e:reader.poll()
        self.assertTrue(fired);self.assertEqual(e.exception.code,'BACKFILL_LOG_REPLACED')
    def test_a_short_middle_segment_leaves_no_descriptor_open(self):
        # M4T03R23-105, the reviewer's experiment: the new segments' _full check failed outside the cleanup that owns
        # them; after reader.close() two descriptors were still open.
        import backfill_log
        from unittest import mock
        root=tmpdir(self);(root/'host.log').write_bytes(b'a'*32);reader=backfill_log.HostLog(root,32,5);reader.poll()
        (root/'host.log').rename(root/'host.log.2');(root/'host.log.1').write_bytes(b'b'*5);(root/'host.log').write_bytes(b'c')
        opened=[];orig=reader._open
        def captured(n):
            seg=orig(n);opened.append(seg);return seg
        try:
            with mock.patch.object(reader,'_open',side_effect=captured):
                with self.assertRaises(backfill_log.LogError) as e:reader.poll()
        finally:reader.close()
        self.assertEqual(e.exception.code,'BACKFILL_LOG_REPLACED')
        leaked=[]
        for seg in opened:
            try:st=os.fstat(seg.fd)
            except OSError:continue
            if (st.st_dev,st.st_ino)==seg.id:leaked.append(seg.name);os.close(seg.fd)
        # host.log is opened first, at its first observation (DC-R23c item 4), then host.log.1 by the snapshot.
        self.assertEqual(sorted(s.name for s in opened),['host.log','host.log.1'])
        self.assertEqual(leaked,[])


class R23PatternSites(unittest.TestCase):
    """The other sites of the three patterns behind M4T03R23-100..102 (lead disposition: fix the class): every bound is
    judged when its observation completed; a failed constructor waits for what it started; a stop is checked and
    blocks what follows. Synthetic, never measurement evidence."""
    def test_a_lock_taken_only_after_its_deadline_is_no_admission(self):
        import locks
        from unittest import mock
        d=tmpdir(self);path=d/'slot.lock';path.write_text('');real=fcntl.flock
        def slow(fd,op):
            time.sleep(0.15);return real(fd,op)
        records=[]
        with mock.patch.object(locks.fcntl,'flock',side_effect=slow):
            fd=locks._take(path,os.O_RDWR|os.O_CLOEXEC,time.monotonic()+0.05,'slot',records)
        self.assertIsNone(fd,records);self.assertIsNone(records[0]['acquired_mono'])
        probe=os.open(path,os.O_RDWR);self.addCleanup(os.close,probe)
        fcntl.flock(probe,fcntl.LOCK_EX|fcntl.LOCK_NB)   # the late attempt left no lock behind
        reg=d/'registry';reg.write_text('');rfd=os.open(reg,os.O_RDWR);self.addCleanup(os.close,rfd)
        with mock.patch.object(locks.fcntl,'flock',side_effect=slow):
            with self.assertRaises(locks.RegistryBusy):locks._registry_lock(rfd,reg,time.monotonic()+0.05)
    def test_a_phase_end_first_seen_after_its_limit_is_late(self):
        import types
        deadline=time.monotonic()+0.05
        def poll():
            time.sleep(0.12);return 0
        rc,seen,late=phases.wait_end(types.SimpleNamespace(poll=poll),deadline)
        self.assertEqual(rc,0);self.assertGreater(seen,deadline);self.assertTrue(late)
        rc,seen,late=phases.wait_end(types.SimpleNamespace(poll=lambda:0),time.monotonic()+5)
        self.assertEqual((rc,late),(0,False))
    def test_a_group_proof_completed_after_the_segment_deadline_is_unproven(self):
        from unittest.mock import patch
        g=GroupTeardown.guardian(self)
        g.hello['deadlines']['segment_deadline_mono']=time.monotonic()+0.4
        GroupTeardown._host_unit(self,g)
        def late_but_proven(self,deadline,cancel=None):
            # Every step succeeded, the last one completing after the segment deadline.
            time.sleep(0.6);return {'ok':True,'problems':[],'steps':{}}
        with patch.object(lifecycle,'cgroup_state',lambda path,ident:'empty'),\
             patch.object(lifecycle.Manifest,'group_teardown',late_but_proven):
            self.assertTrue(g.handle({'op':'teardown','group':'release'},[])['ok'])
            g.teardown_thread.join(5)
        self.assertFalse(g.teardown_proof['ok'],g.teardown_proof)
        self.assertEqual(g.teardown_proof.get('reason'),'CLEANUP_UNPROVEN')
    def test_setup_waits_judge_an_observation_by_when_it_completed(self):
        import setup
        chain=setup.Chain.__new__(setup.Chain);chain.event_error=None;chain.events=[]
        def slow():
            time.sleep(0.15);return {'seen':True}
        with self.assertRaises(setup.StepFailed):chain.wait(9,'a slow observation',slow,seconds=0.05)
        d=tmpdir(self)/'driver';d.mkdir();(d/'ready.json').write_text('{"pid": 1}')
        driver=setup.Driver.__new__(setup.Driver);driver.dir=d
        real=Path.read_text
        def slow_read(path,*a,**k):
            if path.name=='ready.json':time.sleep(0.15)
            return real(path,*a,**k)
        from unittest import mock
        with mock.patch.object(Path,'read_text',slow_read):
            with self.assertRaises(setup.SetupError) as e:driver.wait_file('ready.json',0.05)
        self.assertEqual(e.exception.reason,'DRIVER_TIMEOUT')
    def test_a_failed_barrier_client_waits_for_its_thread(self):
        import private,backfill
        ended=[]
        class P:
            exec_id='t'
            def client(self,n,argv,cwd,poll,ledger):
                time.sleep(0.3);ended.append(1);raise private.SetupError('CLIENT_IDENTITY_UNREAD','no identity')
        view={}
        import owned
        from unittest import mock
        with mock.patch.object(private,'BARRIER_WAIT',0.05):
            with self.assertRaises(backfill.LaunchError):
                private.BarrierClient(P(),1,['hoh'],Path('.'),lambda:None,view,owned.Owned('t')).start()
        self.assertEqual(ended,[1]);self.assertTrue(view['thread_ended'],view)
    def test_a_unit_readback_proves_a_stop_only_when_the_unit_no_longer_runs(self):
        import private
        self.assertTrue(private.unit_gone({'LoadState':'not-found'}))
        self.assertTrue(private.unit_gone({'LoadState':'loaded','ActiveState':'inactive'}))
        self.assertFalse(private.unit_gone({'LoadState':'loaded','ActiveState':'deactivating'}))
        self.assertFalse(private.unit_gone({}))
    def test_a_driver_not_proven_stopped_blocks_the_next_path(self):
        import measure,setup,private,backfill,collect,types
        from unittest import mock
        calls=[]
        class P:
            def __init__(self,*args):self.records={}
            def start(self):pass
            def start_slice(self):pass
            def systemctl(self,*args,**kw):calls.append(['systemctl',*args]);return types.SimpleNamespace(returncode=0,stderr='')
            def show(self,*args):return {'ActiveState':'inactive','SubState':'dead','MainPID':'0'}
        class Chain(setup.Chain):
            def __init__(self,p,path,*args,**kw):
                self.p=p;self.path=path;self.info={'pid':1};self.host={'pid':1,'start_time':'no-such-start'}
                self.record={'status':'FAIL','path':path,'reason':'SETUP_STEP_FAILED',
                             'driver':{'stopped':[{'LoadState':'loaded','ActiveState':'active'}],'stop_ok':False}}
            def run_load(self):calls.append(['run_load',self.path]);return self.record
            def host_unit(self):return 'owned-dummy.service'
        ev=tmpdir(self)
        builds={'candidate':{'binaries':{'hoh':{'path':'unused'},'m4_measure':{'path':'unused'}}},'helper':{'binary':'unused'}}
        env=mock.patch.dict(os.environ,{k:v for k,v in os.environ.items() if k!='HOH_M4_EXEC_ID'},clear=True)
        env.start();self.addCleanup(env.stop);collect.begin(ev)
        with mock.patch.object(collect,'read_bound',return_value={'builds':builds}),mock.patch.object(private,'Private',P),\
             mock.patch.object(setup,'Chain',Chain),mock.patch.object(measure.disk,'on_disk'),\
             mock.patch.object(measure,'real_state',return_value={'units':{},'hosts':[]}),\
             mock.patch.object(measure,'sse_record',return_value={'rows':[]}):
            with deadline.Handler(release.Interrupted):rc=measure.run(ev,lambda x:None,False)
        self.assertEqual(rc,1);self.assertNotIn(['run_load','scope'],calls)
        rec=json.loads((ev/'m4/setup/service.json').read_text())
        self.assertEqual(rec['reason'],'DRIVER_STOP')
    def test_a_service_stop_without_a_host_is_checked_by_its_unit(self):
        import setup,types
        chain=setup.Chain.__new__(setup.Chain);chain.path='service';chain.host=None;chain.record={}
        chain.p=types.SimpleNamespace(systemctl=lambda *a,**k:types.SimpleNamespace(returncode=0,stderr=''),
                                      show=lambda *a:{'ActiveState':'inactive','SubState':'dead','MainPID':'0'})
        chain.host_unit=lambda:'hoh-host@x.service'
        self.assertTrue(chain.stop_host()['ok'])
        chain.p.show=lambda *a:{'ActiveState':'active','SubState':'running','MainPID':'5'}
        self.assertFalse(chain.stop_host()['ok'])


class R23RunCheckRows(unittest.TestCase):
    """M4T03R23-103: the lifecycle experiment's rows 4, 5 and 10 run tools/run_check.py with an experiment-only frozen
    candidate, and signal exact victims. Synthetic: a temporary repository and dummy processes, never the real candidate,
    never tests/check-plan.json, never measurement evidence."""
    @classmethod
    def setUpClass(cls):
        sys.path.insert(0,str(ROOT/'scripts/dev'))
        import m4_lifecycle_experiment as experiment
        cls.x=experiment
    def test_the_experiment_candidate_is_frozen_on_its_own_plan_and_verifies(self):
        parent=tmpdir(self);cand=self.x.frozen_candidate(parent)
        root=Path(cand['root']);self.assertTrue(root.is_relative_to(parent))
        self.assertEqual(list(cand['plan']['checks']),[self.x.CHECK_ID])
        argv=cand['plan']['checks'][self.x.CHECK_ID]['argv']
        self.assertEqual(argv[-1],str(self.x.DRIVER));self.assertIn('phase',argv)
        self.assertEqual(cand['candidate']['test_plan']['path'],'plan.json')
        for rel,h in cand['tools'].items():self.assertEqual(h['copied'],h['checkout'],rel)
        r=subprocess.run([sys.executable,str(root/'tools/candidate.py'),'verify',cand['candidate_file']],cwd=root,
                         capture_output=True,text=True,env=dict(os.environ,PYTHONDONTWRITEBYTECODE='1'))
        self.assertEqual(r.returncode,0,r.stderr)
        # run_check refuses any command but the planned one: the frozen plan is what runs.
        out=root/'.hoh-dev/evidence/refused'
        r=subprocess.run([sys.executable,str(root/'tools/run_check.py'),'--check-id',self.x.CHECK_ID,'--candidate-file',
                          cand['candidate_file'],'--out',str(out),'--','true'],cwd=root,capture_output=True,text=True,
                         env=dict(os.environ,PYTHONDONTWRITEBYTECODE='1'))
        self.assertEqual(r.returncode,1);self.assertIn('differs from the frozen check plan',r.stderr)
    def test_every_cell_output_is_absolute_whatever_the_cwd_of_the_workload(self):
        # M4T03R23-103's first real run: run_check runs its command in the candidate root, so a relative --out sent the
        # driver's ready file there and the rc cells never saw it.
        from unittest import mock
        d=tmpdir(self);seen=[]
        def fake_case(release,path,mode,out,root_parent,rc_cand=None):
            seen.append(out);return {'ok':True,'proof_s':0,'ending_to_proof_s':0,'checks':{},'mode':mode,'path':path}
        cwd=os.getcwd();os.chdir(d);self.addCleanup(os.chdir,cwd)
        argv=['m4_lifecycle_experiment.py','--hoh','h','--m4-measure','m','--helper','x','--out','rel/out',
              '--root-parent',str(d),'--paths','service','--modes','normal']
        with mock.patch.object(sys,'argv',argv),mock.patch.object(self.x,'case',side_effect=fake_case):
            self.assertEqual(self.x.main(),0)
        self.assertTrue(seen and all(Path(o).is_absolute() for o in seen),seen)
    def wrapper_record(self,d,child):
        start=proc.start_time(child.pid)
        (d/'wrapper.json').write_text(json.dumps({'workload':{'pid':child.pid,'start':start}}));return start
    def child(self,**kw):
        c=subprocess.Popen(['sleep','30'],**kw)
        def reap():
            if c.poll() is None:c.kill()
            c.wait(10)
        self.addCleanup(reap);return c
    def test_rcgkill_reads_the_group_before_its_signal_and_ends_every_member(self):
        d=tmpdir(self);leader=self.child(start_new_session=True);self.wrapper_record(d,leader)
        rec=self.x.signal_run_check('rcgkill',d,-1,d)
        self.assertTrue(rec['signalled'],rec);self.assertEqual(rec['pgid'],leader.pid)
        self.assertEqual([m['pid'] for m in rec['members']],[leader.pid])
        self.assertEqual(leader.wait(10),-signal.SIGKILL)
        self.assertEqual(json.loads((d/'rcgkill.json').read_text())['signal'],'SIGKILL')
    def test_rcgkill_refuses_a_group_this_process_or_the_wrapper_is_in(self):
        d=tmpdir(self);same=self.child();self.wrapper_record(d,same)   # in this test runner's own group
        rec=self.x.signal_run_check('rcgkill',d,-1,d)
        self.assertFalse(rec['signalled'],rec);self.assertIn('refused',rec);self.assertIsNone(same.poll())
        d=tmpdir(self);leader=self.child(start_new_session=True);self.wrapper_record(d,leader)
        rec=self.x.signal_run_check('rcgkill',d,leader.pid,d)   # the wrapper named as a member
        self.assertFalse(rec['signalled'],rec);self.assertIsNone(leader.poll())
    def test_rc_cancel_signals_run_check_alone_by_its_recorded_identity(self):
        d=tmpdir(self);run_check=self.child(start_new_session=True);self.wrapper_record(d,run_check)
        rec=self.x.signal_run_check('rc_cancel',d,-1,d)
        self.assertTrue(rec['signalled']);self.assertEqual(rec['signal'],'SIGTERM')
        self.assertEqual(run_check.wait(10),-signal.SIGTERM)
        d=tmpdir(self);other=self.child(start_new_session=True)
        (d/'wrapper.json').write_text(json.dumps({'workload':{'pid':other.pid,'start':'1'}}))   # not that process
        rec=self.x.signal_run_check('rc_cancel',d,-1,d)
        self.assertFalse(rec['signalled'],rec);self.assertIsNone(other.poll())


class R23PatternSitesMore(unittest.TestCase):
    """Two more sites of pattern (a) found while listing them (M4T03R23-100): the phase runner's residue grace, and the
    helper reads inside a backfill clone, clamped to the backfill budget. Synthetic, never measurement evidence."""
    def test_a_phase_scope_seen_empty_only_after_its_grace_did_not_empty_within_it(self):
        from unittest import mock
        def slow_empty(cgroup,ident):
            time.sleep(0.12);return 'empty'
        end=time.monotonic()+0.05
        with mock.patch.object(phases.lifecycle,'cgroup_state',side_effect=slow_empty):
            state,seen,emptied=phases.settle('/x',(1,2),end)
        self.assertEqual((state,emptied),('empty',False));self.assertGreater(seen,end)
        with mock.patch.object(phases.lifecycle,'cgroup_state',return_value='empty'):
            state,seen,emptied=phases.settle('/x',(1,2),time.monotonic()+5)
        self.assertEqual((state,emptied),('empty',True))
    def test_helper_reads_inside_the_backfill_budget_are_clamped_to_it(self):
        import candidate_readback
        d=tmpdir(self);helper=d/'slow-helper'
        helper.write_text('#!/bin/sh\nsleep 3\necho \'{"rows": []}\'\n');helper.chmod(0o755)
        t=time.monotonic()
        with candidate_readback.budget(time.monotonic()+0.3):
            with self.assertRaises(candidate_readback.ReadbackError):
                candidate_readback.select(helper,d/'state.db','SELECT 1',timeout=600)
        self.assertLess(time.monotonic()-t,2.5)
        with candidate_readback.budget(time.monotonic()-1):
            with self.assertRaises(candidate_readback.ReadbackError):candidate_readback.select(helper,d/'state.db','SELECT 1')
        self.assertIsNone(candidate_readback.budget_end())
    def test_the_backfill_subcase_reads_within_its_deadline(self):
        import backfill,candidate_readback
        from unittest import mock
        project=tmpdir(self)/'p';(project/'.hoh').mkdir(parents=True);seen=[]
        def before(helper,db,readback):
            seen.append(candidate_readback.budget_end());raise candidate_readback.ReadbackError('stop here')
        launch=backfill.Launch(client=lambda ledger:None,unit=lambda pid:{},stop=lambda:{})
        with mock.patch.object(candidate_readback,'outbox_before',side_effect=before):
            end=backfill.mono()+50
            rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,helper=Path('h'),
                                 fixture_readback={},deadline=end)
        self.assertEqual(seen,[end]);self.assertEqual(rec['status'],'FAIL')
        self.assertIsNone(candidate_readback.budget_end())


# ---- Fix round 2 (lead design correction DC-R23b): the shared primitives, and the round-2 reviewers' injections ----
# (Codex new-injections-v2.py: M4T03R23-300..304; Grok: M4T03R23-200, -201) as bundle tests. Synthetic.
class R23bPrimitives(unittest.TestCase):
    """deadline.Deadline (item 1) and owned.Owned (item 2) on their own."""
    def test_a_deadline_clamps_every_wait_and_counts_a_success_only_by_its_completion(self):
        import deadline
        from unittest import mock
        clock=[100.0]
        with mock.patch.object(deadline,'now',side_effect=lambda:clock[0]):
            d=deadline.Deadline.after(30)
            self.assertEqual((d.remaining(),d.remaining(5)),(30,5))
            clock[0]=129.5;self.assertEqual(d.remaining(),0.5);self.assertFalse(d.expired());self.assertFalse(d.reached())
            self.assertTrue(d.accept(130.0));self.assertFalse(d.accept(130.2));self.assertFalse(d.accept(None))
            self.assertAlmostEqual(d.late(130.2),0.2);self.assertIsNone(d.late(129))
            clock[0]=130.0;self.assertTrue(d.reached());self.assertFalse(d.expired())
            clock[0]=131.0;self.assertEqual(d.remaining(),0);self.assertEqual(d.remaining(floor=0.01),0.01)
            self.assertTrue(d.expired())
        self.assertTrue(deadline.within(10,40,30));self.assertFalse(deadline.within(10,40.1,30))
        self.assertFalse(deadline.within(None,1,30));self.assertFalse(deadline.within(1,None,30))
        self.assertTrue(deadline.ordered(1,1));self.assertFalse(deadline.before(1,1));self.assertFalse(deadline.ordered(None,1))
    def test_a_start_that_raises_partway_is_still_stopped_by_its_identity_newest_first(self):
        import owned
        order=[];o=owned.Owned('t')
        o.register('a','unit-a',stop=lambda:order.append('a'),ended=lambda:True)
        def partial():
            order.append('b-started');raise RuntimeError('registration refused after the start')
        with self.assertRaises(RuntimeError):
            o.own('b','unit-b',start=partial,stop=lambda:order.append('b'),ended=lambda:True)
        rows=o.close()
        self.assertEqual(order,['b-started','b','a'])
        self.assertEqual([(r['kind'],r['identity'],r['started'],r['ended']) for r in rows],
                         [('a','unit-a',False,True),('b','unit-b',False,True)])
        self.assertTrue(owned.all_ended(rows))
    def test_an_end_read_back_false_or_unknown_is_not_ended(self):
        import owned
        o=owned.Owned('t')
        def fails(what):
            def f():raise OSError(what)
            return f
        o.register('x','x',stop=lambda:None,ended=lambda:False)
        o.register('y','y',stop=fails('stop failed'),ended=fails('no readback'))
        o.register('z','z',stop=lambda:None,ended=lambda:'yes')
        rows=o.close()
        self.assertEqual([r['ended'] for r in rows],[False,None,None]);self.assertFalse(owned.all_ended(rows))
        self.assertIn('stop failed',rows[1]['stop_error']);self.assertIn('no readback',rows[1]['ended_error'])
        self.assertFalse(owned.all_ended(None))
    def test_an_interrupt_in_one_stop_still_stops_the_others_and_is_raised(self):
        import owned
        stopped=[];o=owned.Owned('t')
        o.register('a','a',stop=lambda:stopped.append('a'),ended=lambda:True)
        def interrupted():raise KeyboardInterrupt
        o.register('b','b',stop=interrupted,ended=lambda:True)
        with self.assertRaises(KeyboardInterrupt):o.close()
        # DC-R23c item 2: the stop of a still ran; every end is a fresh readback after all stops (here True for both),
        # and the interrupted stop is recorded.
        self.assertEqual(stopped,['a']);self.assertEqual([r['ended'] for r in o.rows()],[True,True])
        self.assertIn('KeyboardInterrupt',o.rows()[1]['stop_error'])
    def test_an_owned_child_is_terminated_and_waited_when_its_block_is_left_early(self):
        import owned
        with self.assertRaises(ValueError):
            with owned.Owned('t') as o:
                p=o.popen(['sleep','30'])
                raise ValueError('an early end')
        self.assertIsNotNone(p.poll());self.assertTrue(o.ended())


class R23bClone(unittest.TestCase):
    """M4T03R23-300 (a clone's client not ended blocks the next clone, and is stopped when the launch can) and 302 (the
    client's 120 s bound judged by its cached end, apart from the backfill's)."""
    def child(self,seconds=30):
        p=subprocess.Popen(['sleep',str(seconds)])
        def reap():
            if p.poll() is None:p.kill()
            p.wait(10)
        self.addCleanup(reap);return p
    def test_a_client_left_alive_after_an_early_exit_blocks_the_next_clone(self):
        # Codex's injection: the first ready fails and the client, a process apart from the host the launch stops, is
        # still running; the phase started the second clone beside it (host_down=True covered the host only).
        import backfill,types
        from unittest import mock
        project=tmpdir(self);(project/'.hoh').mkdir();p=self.child();stops=[]
        launch=backfill.Launch(lambda ledger:types.SimpleNamespace(poll=p.poll,result=lambda:(p.wait(),'')),lambda pid:{},
                               lambda:stops.append('host') or {'exit':0,'ActiveState':'inactive'})
        with mock.patch.object(backfill,'CLIENT_FACILITY_S',0.1),\
             mock.patch.object(backfill,'wait_ready',return_value={'identity':None,'host':None,'ready_mono':None}):
            rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None)
        self.assertEqual(stops,['host']);self.assertIsNone(p.poll(),'this launch has no way to stop its client')
        self.assertEqual(rec['status'],'FAIL')
        ev=BackfillRelease.evidence(self);calls=[]
        fake=types.SimpleNamespace(Backfill=BackfillRelease.service())
        def sub(name,project,launch,**kw):
            calls.append({'name':name,'prior_client_alive':p.poll() is None});return dict(rec,clone=name)
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase',side_effect=sub):
            self.assertEqual(backfill.release_phase(ev,500,lambda t:None),1)
        self.assertEqual([c['name'] for c in calls],['backfill-normal'])
        self.assertEqual(BackfillRelease.phase_summary(self,ev)['not_started'],['backfill-kill'])
    def test_an_early_exit_stops_the_client_by_its_identity_and_waits_for_its_end(self):
        import backfill,types
        from unittest import mock
        project=tmpdir(self);(project/'.hoh').mkdir();p=self.child();stopped=[]
        def client_stop(client):
            stopped.append(client is not None);p.terminate();p.wait(10);return {'exit':p.returncode}
        launch=backfill.Launch(lambda ledger:types.SimpleNamespace(poll=p.poll,result=lambda:(p.wait(),'')),lambda pid:{},
                               lambda:{'exit':0},client_identity='hoh-m4-client-x-1.service',client_stop=client_stop,
                               client_ended=lambda client:p.poll() is not None)
        with mock.patch.object(backfill,'wait_ready',return_value={'identity':None,'host':None,'ready_mono':None}):
            rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None)
        self.assertEqual(stopped,[True]);self.assertIsNotNone(p.poll())
        self.assertIs(rec['resources_ended'],True,rec['resources'])
        self.assertEqual([r['kind'] for r in rec['resources']],['descriptors','host','client'])
        self.assertEqual(rec['resources'][2]['identity'],'hoh-m4-client-x-1.service')
    def test_a_client_start_that_raises_partway_is_stopped_by_identity_and_an_unknown_end_blocks(self):
        import backfill
        project=tmpdir(self);(project/'.hoh').mkdir();stopped=[]
        def client(ledger):raise backfill.LaunchError('CLIENT_IDENTITY_UNREAD','client 1 not released')
        launch=backfill.Launch(client,lambda pid:{},lambda:{'exit':0},client_identity='hoh-m4-client-x-1.service',
                               client_stop=lambda c:stopped.append(c) or {},client_ended=lambda c:None)
        rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,deadline=backfill.mono()+5)
        self.assertEqual(stopped,[None]);self.assertIsNone(rec['resources_ended'] or None)
        self.assertEqual(rec['reason'],'CLIENT_IDENTITY_UNREAD')
        self.assertIn('BACKFILL_STOP',[b['code'] for b in rec['failures']])
    def test_a_client_that_ended_early_is_judged_by_its_cached_end_not_after_index_ready(self):
        # Codex's comparison: the client exited at once, index_ready was read 130 s after t0 (within the 600 s
        # backfill budget); the first client poll came after index_ready and judged the 120 s bound by it.
        import backfill,types
        from unittest import mock
        project=tmpdir(self);(project/'.hoh').mkdir();ident=(99999999,'1',backfill.boot_id());clock=[100.0]
        def line(kind,t,ready):
            return (f'ui.backfill.{kind} host_pid={ident[0]} host_start_time={ident[1]} boot_id={ident[2]} generation=1 '
                    f'indexed_through={t} target_watermark=1000 index_ready={str(ready).lower()}\n')
        (project/'.hoh/host.log').write_text(line('begin',0,False)+line('progress',1000,True))
        def ready(*a,**k):
            clock[0]=101.0;return {'identity':ident,'host':{},'ready_mono':101.0}
        original=backfill.records_of
        def records(log):
            clock[0]=230.0;return original(log)
        launch=backfill.Launch(lambda ledger:types.SimpleNamespace(poll=lambda:0,result=lambda:(0,'')),
                               lambda pid:{'MainPID':str(pid)},lambda:{'exit':0})
        with mock.patch('time.monotonic',side_effect=lambda:clock[0]),\
             mock.patch.object(backfill,'wait_ready',side_effect=ready),\
             mock.patch.object(backfill,'records_of',side_effect=records):
            rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,deadline=700)
        self.assertEqual((rec['status'],rec['reason']),('PASS',None),rec['failures'])
        self.assertEqual(rec['index_ready_s'],130.0)
        self.assertFalse(rec['client']['facility_fail'],rec['client'])
    def test_a_client_not_ended_within_its_own_bound_is_a_facility_failure_apart_from_the_backfill(self):
        import backfill,types
        from unittest import mock
        clock=[0.0];watch=backfill.ClientWatch()
        def poll():
            clock[0]+=50.0;return 0 if clock[0]>130 else None
        watch.watched=types.SimpleNamespace(poll=poll,result=lambda:(0,''))
        with mock.patch('time.monotonic',side_effect=lambda:clock[0]),mock.patch.object(backfill.time,'sleep'):
            rec=backfill.client_result(watch,0.0)
        self.assertTrue(rec['facility_fail'],rec);self.assertEqual(rec['ended_after_s'],150.0)


class R23bDriver(unittest.TestCase):
    """M4T03R23-301: the driver's two units are owned from before their systemd-run; a registration refused after the
    start still stops both by name; measure.run starts no further path unless the driver's end is read back True."""
    def fake(self,d,stops,children,state='not-found'):
        import private
        p=private.Private.__new__(private.Private);p.exec_id='r23b';p.slice='owned.slice';p.env=lambda *a:{}
        p.no_expansion=lambda:[];p.root=d
        def register(item):raise private.SetupError('SETUP_UNREGISTERED','injected refusal after unit start')
        p.register=register
        states={}
        def show(unit,*a):
            return {'InvocationID':'owned',**states.get(unit,{'LoadState':'loaded','ActiveState':'active'})}
        p.show=show
        def stop_unit(unit):
            stops.append(unit)
            if state=='not-found':
                for c in children:
                    if c.poll() is None:c.terminate()
                    c.wait(5)
            states[unit]={'LoadState':state} if state=='not-found' else {'LoadState':'loaded','ActiveState':state}
            return dict(states[unit])
        p.stop_unit=stop_unit
        return p
    def started(self,children):
        import types
        def run(argv,**kw):
            c=subprocess.Popen(['sleep','30']);children.append(c)
            def reap():
                if c.poll() is None:c.kill()
                c.wait(5)
            self.addCleanup(reap)
            return types.SimpleNamespace(returncode=0,stderr='')
        return run
    def driver(self,p,d):
        import setup,types
        import owned
        chain=types.SimpleNamespace(base=d,path='service',project=d,host={'pid':1,'start_time':'x'},after=0,agent=d,
                                    m4_measure='dummy',p=p,host_unit=lambda:'owned-host.service',
                                    ledger=owned.Owned('measure-service'))
        return setup.Driver(chain,1,1)
    def test_a_launcher_whose_registration_fails_after_its_start_is_stopped_by_name(self):
        # Codex's injection: systemd-run succeeded, the guardian refused the registration; Driver.rec stayed None and
        # finish() stopped nothing (stop_calls=[]), the launched process alive.
        import private
        from unittest import mock
        d=tmpdir(self);stops=[];children=[]
        driver=self.driver(self.fake(d,stops,children),d)
        with mock.patch.object(private.subprocess,'run',side_effect=self.started(children)):
            with self.assertRaises(private.SetupError) as e:driver.start()
        self.assertEqual(e.exception.reason,'SETUP_UNREGISTERED')
        rec=driver.finish()
        # DC-R23c item 2 (M4T03R23-401): the launcher, which can create the scope, is stopped first.
        self.assertEqual(stops,['hoh-m4-driver-r23b-service.service','hoh-m4-driver-r23b-service-run.scope'])
        self.assertIsNotNone(children[0].poll());self.assertIs(rec['stop_ok'],True)
    def test_a_driver_unit_read_back_running_after_its_stop_is_not_ended(self):
        import private
        from unittest import mock
        d=tmpdir(self);stops=[];children=[]
        driver=self.driver(self.fake(d,stops,children,state='active'),d)
        with mock.patch.object(private.subprocess,'run',side_effect=self.started(children)):
            with self.assertRaises(private.SetupError):driver.start()
        rec=driver.finish()
        self.assertEqual(len(stops),2);self.assertIs(rec['stop_ok'],False)
    def test_a_driver_whose_end_is_unknown_or_unread_blocks_the_next_path(self):
        import measure,setup,private,collect,types
        from unittest import mock
        for driver in ({'launch':None,'exit':None},{'stop_ok':None,'resources':[{'kind':'unit','ended':None}]},
                       {'stop_ok':False}):
            calls=[]
            class P:
                def __init__(self,*args):self.records={}
                def start(self):pass
                def start_slice(self):pass
            class Chain:
                def __init__(self,p,path,*a,**kw):self.path=path;self.info={}
                def run_load(self):
                    calls.append(self.path)
                    return {'path':self.path,'status':'FAIL','reason':'SETUP_UNREGISTERED','driver':driver}
                def stop_host(self):return {'ok':True}
            ev=tmpdir(self)
            builds={'candidate':{'binaries':{'hoh':{'path':'unused'},'m4_measure':{'path':'unused'}}},'helper':{'binary':'unused'}}
            env=mock.patch.dict(os.environ,{k:v for k,v in os.environ.items() if k!='HOH_M4_EXEC_ID'},clear=True)
            env.start();self.addCleanup(env.stop);collect.begin(ev)
            with mock.patch.object(collect,'read_bound',return_value={'builds':builds}),mock.patch.object(private,'Private',P),\
                 mock.patch.object(setup,'Chain',Chain),mock.patch.object(measure.disk,'on_disk'),\
                 mock.patch.object(measure,'real_state',return_value={'units':{},'hosts':[]}),\
                 mock.patch.object(measure,'sse_record',return_value={'rows':[]}):
                with deadline.Handler(release.Interrupted):rc=measure.run(ev,lambda x:None,False)
            self.assertEqual((rc,calls),(1,['service']),driver)
            self.assertEqual(json.loads((ev/'m4/setup/service.json').read_text())['reason'],'DRIVER_STOP')


class R23bCompletion(unittest.TestCase):
    """M4T03R23-303: a success that completed after its bound is no success, checked after the call returned."""
    def test_a_guardian_reply_completed_after_its_timeout_is_no_reply(self):
        import client
        from unittest import mock
        clock=[100.0]
        class Socket:
            def settimeout(self,v):pass
            def connect(self,p):pass
            def sendall(self,b):pass
            def recv(self,n):clock[0]=130.2;return b'{"ok":true}\n'
            def close(self):pass
        with mock.patch.object(client.socket,'socket',return_value=Socket()),\
             mock.patch('time.monotonic',side_effect=lambda:clock[0]):
            with self.assertRaises(client.GuardianError):client.request('/owned-dummy',{},timeout=30)
            clock[0]=100.0
            class Quick(Socket):
                def recv(self,n):clock[0]=129.9;return b'{"ok":true}\n'
            with mock.patch.object(client.socket,'socket',return_value=Quick()):
                self.assertEqual(client.request('/owned-dummy',{},timeout=30),{'ok':True})
    def test_a_helper_answer_completed_after_its_budget_is_refused(self):
        import candidate_readback,types
        from unittest import mock
        clock=[100.0]
        def ran(*a,**k):
            clock[0]=130.2;return types.SimpleNamespace(returncode=0,stdout='{"rows":[]}',stderr='')
        with mock.patch('time.monotonic',side_effect=lambda:clock[0]):
            with candidate_readback.budget(130),mock.patch.object(candidate_readback.subprocess,'run',side_effect=ran):
                with self.assertRaises(candidate_readback.ReadbackError):candidate_readback.select('helper','db','SELECT 1')


class R23bHostLog(unittest.TestCase):
    """M4T03R23-304: the snapshot's descriptors are held, identity is the fstat of the held descriptor, an observed
    segment's length never decreases; the true replacement is refused whether or not its inode is reused.

    DC-R23c item 4 (M4T03R23-402) moved the first observation of a new host.log from a stat to an open: a replacement
    before the reader's first contact with B is one the reader never observed (its stream is then a consistent
    rotation history without B, as for any polling reader). The replacements below come right after that first
    contact: the poll's stat of host.log on f5f24198, its open now."""
    class Reused:
        """os for backfill_log, except that stat and fstat report `alias` (a real (dev, ino)) as `as_ino`: the
        filesystem reusing the unlinked inode for the replacement, forced (what ext4 did in the reviewer's run). A
        kernel reuses only an inode nobody holds: `held` says whether this reader holds the original."""
        def __init__(self):self.alias={}
        def __getattr__(self,name):return getattr(os,name)
        def fix(self,st):
            ino=self.alias.get((st.st_dev,st.st_ino))
            return st if ino is None else os.stat_result((st.st_mode,ino,*tuple(st)[2:10]))
        def stat(self,*a,**k):return self.fix(os.stat(*a,**k))
        def fstat(self,fd):return self.fix(os.fstat(fd))
    def replaced(self,root,reused,held=False,size=8):
        """B (32 bytes at host.log) unlinked and C (`size` bytes) made in its place; with `reused`, C reported with B's
        inode unless the reader holds B (then no kernel could reuse it)."""
        before=os.stat(root/'host.log')
        (root/'host.log').unlink();(root/'host.log').write_bytes(b'c'*size)
        after=os.stat(root/'host.log')
        if reused is not None and not held:reused.alias[(after.st_dev,after.st_ino)]=before.st_ino
        return before,after
    @staticmethod
    def after_first_contact(reader,act):
        """Patches of the reader's _stat and _open that call `act(held)` once, right after the first call on host.log
        that showed an inode other than the active one (the reader's first contact with the new segment; `held`: that
        contact was an open, so the reader holds it)."""
        from unittest import mock
        active=reader.held[-1].id;fired=[];stat,opened=reader._stat,reader._open
        def check(name,ident,held):
            if name=='host.log' and ident is not None and ident!=active and not fired:fired.append(act(held))
        def st(name):
            r=stat(name);check(name,r[:2] if r else None,False);return r
        def op(name):
            seg=opened(name);check(name,seg.id,True);return seg
        return fired,mock.patch.object(reader,'_stat',side_effect=st),mock.patch.object(reader,'_open',side_effect=op)
    def test_a_replacement_that_reuses_the_listed_inode_is_replaced(self):
        import backfill_log
        from unittest import mock
        root=tmpdir(self);(root/'host.log').write_bytes(b'a'*32);reader=backfill_log.HostLog(root,32,5)
        self.addCleanup(reader.close);reader.poll()
        (root/'host.log').rename(root/'host.log.1');(root/'host.log').write_bytes(b'b'*32)
        shim=self.Reused()
        fired,a,b=self.after_first_contact(reader,lambda held:self.replaced(root,shim,held))
        with mock.patch.object(backfill_log,'os',shim),a,b:
            with self.assertRaises(backfill_log.LogError) as e:reader.poll()
        self.assertEqual(e.exception.code,'BACKFILL_LOG_REPLACED')
        self.assertTrue(fired)
    def test_a_replacement_between_the_listing_and_the_open_is_replaced_every_time(self):
        # The reviewer's real-disk experiment repeated: whether ext4 reuses the inode or not, never accepted.
        import backfill_log
        reuse=[]
        for attempt in range(20):
            root=tmpdir(self);(root/'host.log').write_bytes(b'a'*32);reader=backfill_log.HostLog(root,32,5)
            try:
                reader.poll()
                (root/'host.log').rename(root/'host.log.1');(root/'host.log').write_bytes(b'b'*32)
                fired,a,b=self.after_first_contact(reader,lambda held:self.replaced(root,None))
                with a,b:
                    with self.assertRaises(backfill_log.LogError,msg=f'attempt {attempt}') as e:reader.poll()
                self.assertEqual(e.exception.code,'BACKFILL_LOG_REPLACED')
                reuse.append(fired[0][0].st_ino==fired[0][1].st_ino)
            finally:
                reader.close()
        self.assertEqual(len(reuse),20)
    def test_a_replacement_after_the_open_cannot_take_the_held_inode(self):
        import backfill_log
        from unittest import mock
        root=tmpdir(self);(root/'host.log').write_bytes(b'a'*32);reader=backfill_log.HostLog(root,32,5)
        self.addCleanup(reader.close);reader.poll()
        (root/'host.log').rename(root/'host.log.1');(root/'host.log').write_bytes(b'b'*32)
        original=reader._open;fired=[]
        def replace_after_open(name):
            seg=original(name)
            if name=='host.log' and not fired:fired.append(self.replaced(root,None))
            return seg
        with mock.patch.object(reader,'_open',side_effect=replace_after_open):
            with self.assertRaises(backfill_log.LogError) as e:reader.poll()
        self.assertEqual(e.exception.code,'BACKFILL_LOG_REPLACED')
        before,after=fired[0]
        self.assertNotEqual(before.st_ino,after.st_ino,'a held inode is never reused')
    def test_the_held_snapshot_follows_two_rotations_and_leaves_no_descriptor(self):
        import backfill_log
        root=tmpdir(self);(root/'host.log').write_bytes(b'a'*32);reader=backfill_log.HostLog(root,32,5);reader.poll()
        (root/'host.log').rename(root/'host.log.1');(root/'host.log').write_bytes(b'b'*32)
        (root/'host.log.1').rename(root/'host.log.2');(root/'host.log').rename(root/'host.log.1')
        (root/'host.log').write_bytes(b'c'*3)
        reader.poll()
        self.assertEqual(reader.stream(),b'a'*32+b'b'*32+b'c'*3);self.assertEqual(reader.open_count(),3)
        self.assertEqual(reader.pending,{})
        fds=[s.fd for s in reader.held];reader.close();self.assertEqual(reader.open_count(),0)
        for fd in fds:
            with self.assertRaises(OSError):os.fstat(fd)


class R23bSetupStream(unittest.TestCase):
    """M4T03R23-200: setup steps 3 and 11 match on the SSE buffer only once it reached the HTTP snapshot's watermark
    (the projection can be ahead of this connection's stream). The SSE event arrives 0.3 s after the snapshot."""
    class Stop(Exception):pass
    def chain(self,snapshots,events,late):
        import setup,threading
        test=self
        class C(setup.Chain):
            def __init__(self):
                self.events=list(events);self.event_error=None;self.steps=[];self.record={};self.path='service'
                self.project=tmpdir(test)/'p';(self.project/'.hoh').mkdir(parents=True)
                (self.project/'.hoh/compat-manifest.json').write_text(json.dumps(
                    {'agents':{'claude':{'suite':{'status':'PASS'}}}}))
            def cli(self,step,text,resume=None):
                runs={3:'D',10:'L'}
                if step not in runs:raise test.Stop(step)
                return {'run_id':runs[step]}
            def get(self,path):
                if path.endswith('/team'):
                    return {'items':[{'agent':'claude','blocked_reason':None} for _ in range(6)]}
                return snapshots[path.rsplit('/',1)[1]]
            def fixture_rows(self,name):
                if name=='developer.jsonl':raise test.Stop(13)
                return []
        c=C()
        timer=threading.Timer(0.3,lambda:c.events.extend(late));timer.start();self.addCleanup(timer.cancel)
        return c
    def test_step_3_waits_for_the_question_the_blocked_snapshot_reflects(self):
        compat={'seq':5,'kind':'compat.suite_completed','run_id':None,'payload':{'agent':'claude','status':'PASS'}}
        question={'seq':10,'kind':'question.asked','run_id':'D','payload':{'reason':'no_spec'}}
        snap={'D':{'state':'BLOCKED','watermark':10,'revision':1,'projection':{'mode':'BUILD','questions':[{'q':1}]}}}
        c=self.chain(snap,[compat],[question])
        with self.assertRaises(self.Stop) as e:c.prove()
        self.assertEqual(e.exception.args,(4,));self.assertEqual([s['step'] for s in c.steps],[1,2,3])
    def test_step_11_waits_for_the_decision_the_running_snapshot_reflects(self):
        spec={'payload':{'spec_id':'S1','cause':'adopted'}}
        early=[{'seq':11,'kind':'spec.changed','run_id':'L','payload':{'spec_id':'S1','cause':'adopted'}},
               {'seq':12,'kind':'plan.imported','run_id':'L','payload':{}},
               {'seq':13,'kind':'spec_review.reported','run_id':'L','payload':{'state':'CURRENT','status':'PASS',
                                                                                 'reasons':[],'spec_id':'S1'}},
               {'seq':14,'kind':'decision.applied','run_id':'L','payload':{'kind':'create_tasks'}},
               {'seq':15,'kind':'readiness.passed','run_id':'L','payload':{}}]
        running={'seq':20,'kind':'decision.applied','run_id':'L','payload':{'kind':'run','run':{'from':'READY','to':'RUNNING'}}}
        snap={'L':{'state':'RUNNING','watermark':20,'revision':3,'projection':{'mode':'BUILD','questions':[]}}}
        c=self.chain(snap,early,[running])
        with self.assertRaises(self.Stop) as e:c.load([spec])
        self.assertEqual(e.exception.args,(13,));self.assertEqual([s['step'] for s in c.steps],[10,12,11])


class R23bReconnectWindow(unittest.TestCase):
    """M4T03R23-201: ADR-042 decision 2's reconnect disconnects in the middle of the load (around its count/2-th
    marker); derive.evaluate requires the marker within count/10 of count/2, as the driver's self-report does
    (crates/hoh-app/examples/m4_measure/parts.rs)."""
    def test_the_disconnect_marker_lies_around_the_middle_of_the_load(self):
        import derive
        facts={'status':'PASS','committed_seqs':list(range(10000)),'received_seqs':list(range(10000)),
               'last_seq':10100,'last_event_id':10100,'clock':{'agent_boot_id':'boot','driver_boot_id':'boot',
               'agent_time_ns':1,'driver_time_ns':1},'auth':{'valid':200,'missing':403,'wrong':403,'host':403}}
        for marker in (5000,4000,6000,5001):
            self.assertEqual(derive.evaluate('sse_reconnect',[],dict(facts,marker_at_disconnect=marker))['status'],
                             'PASS',marker)
        for marker in (0,1,3999,6001,9999,10000):
            self.assertEqual(derive.evaluate('sse_reconnect',[],dict(facts,marker_at_disconnect=marker)),
                             {'status':'FAIL','reason':'RECONNECT'},marker)


# ---- Fix round 3 (lead design correction DC-R23c): one ledger per path and per clone, dependency order and a fresh ----
# readback, one wait primitive; the round-3 reviewers' injections (Codex new-class-injections.py: M4T03R23-400..403;
# Pi: 501..503) as bundle tests. Synthetic; each test is written to reach its assertion on f5f24198 as well.
def owned_ledger(label):
    import owned
    try:
        return owned.Owned(label)
    except TypeError:
        return None


class R23cLedger(unittest.TestCase):
    """DC-R23c item 1 (M4T03R23-400): a callee's resources reach its path's ledger, on an exception too."""
    def test_a_setup_client_not_proven_stopped_blocks_the_next_path(self):
        # Codex's injection: Private.client's transient start fails late (systemd-run exit 1 after the unit's process
        # started); its stop reads the unit back running. The scope path then started beside the live client
        # (prior_clients_alive=[pid]).
        import measure,setup,private,collect,owned,types,inspect
        from unittest import mock
        d=tmpdir(self);children=[];calls=[];stops=[]
        takes_ledger='ledger' in inspect.signature(private.Private.client).parameters
        class P(private.Private):
            def __init__(self,*a):self.root=d;self.exec_id='r23c400';self.slice='owned.slice';self.records={};self.n=0
            def start(self):pass
            def start_slice(self):pass
            def env(self,*a):return {}
            def no_expansion(self):return []
            def show(self,unit,*a):return {'LoadState':'loaded','ActiveState':'active','SubState':'running'}
            def stop_unit(self,u):stops.append(u);return {'LoadState':'loaded','ActiveState':'active','SubState':'running'}
        class C(setup.Chain):
            def __init__(self,p,path,*a,**kw):
                self.p=p;self.path=path;self.project=d;self.record={'path':path};self.http_log=[];self.info={}
                self.host=None;self.ledger=kw.get('ledger')
            def prepare(self):
                calls.append({'path':self.path,'prior_clients_alive':[c.pid for c in children if c.poll() is None]})
                self.p.n+=1
                self.p.client(self.p.n,['dummy'],d,**({'ledger':self.ledger} if takes_ledger else {}))
            def cancel_runs(self):return []
            def close(self):pass
            def stop_host(self):return {'ok':True}
            def host_ended(self):return True
        def partial(argv,**kw):
            c=subprocess.Popen(['sleep','30']);children.append(c)
            def reap():
                if c.poll() is None:c.kill()
                c.wait(10)
            self.addCleanup(reap)
            return types.SimpleNamespace(returncode=1,stderr='injected late transient-unit failure')
        builds={'candidate':{'binaries':{'hoh':{'path':'unused'},'m4_measure':{'path':'unused'}}},'helper':{'binary':'unused'}}
        env=mock.patch.dict(os.environ,{k:v for k,v in os.environ.items() if k!='HOH_M4_EXEC_ID'},clear=True)
        env.start();self.addCleanup(env.stop);collect.begin(d/'evidence')
        with mock.patch.object(collect,'read_bound',return_value={'builds':builds}),mock.patch.object(private,'Private',P),\
             mock.patch.object(setup,'Chain',C),mock.patch.object(measure.disk,'on_disk'),\
             mock.patch.object(measure,'real_state',return_value={'units':{},'hosts':[]}),\
             mock.patch.object(owned,'run',side_effect=partial):
            with deadline.Handler(release.Interrupted):rc=measure.run(d/'evidence',lambda x:None,False)
        self.assertEqual(rc,1)
        self.assertEqual(calls,[{'path':'service','prior_clients_alive':[]}],'the scope path started beside the client')
        rec=json.loads((d/'evidence/m4/setup/service.json').read_text())
        self.assertEqual((rec['status'],rec['reason'],rec['cause']),('FAIL','PATH_STOP','CLIENT_IDENTITY_UNREAD'))
        self.assertEqual([(r['kind'],r['identity'],r['ended']) for r in rec['resources']],
                         [('host','service',True),('unit','hoh-m4-client-r23c400-1.service',False)])
        self.assertFalse((d/'evidence/m4/setup/scope.json').exists())
    def test_a_child_ledger_merges_its_rows_into_its_parent_on_an_exception_too(self):
        import owned
        top=owned.Owned('path')
        top.register('host','h',stop=lambda:None,ended=lambda:True)
        with self.assertRaises(RuntimeError):
            with top.child('client-1') as kid:
                kid.own('unit','u1',start=lambda:(_ for _ in ()).throw(RuntimeError('late failure')),stop=lambda:None,
                        ended=lambda:False)
        self.assertEqual([(r['identity'],r['ended']) for r in top.rows()],[('h',None),('u1',False)])
        rows=top.close()
        self.assertEqual([(r['identity'],r['ended']) for r in rows],[('h',True),('u1',False)])
        self.assertFalse(owned.all_ended(rows))
        # An open child is stopped by its parent's close.
        top=owned.Owned('path');stopped=[]
        kid=top.child('driver');kid.register('unit','d',stop=lambda:stopped.append('d'),ended=lambda:True)
        self.assertEqual(stopped,[]);self.assertTrue(owned.all_ended(top.close()));self.assertEqual(stopped,['d'])
        with self.assertRaises(RuntimeError):top.register('late','x',stop=None,ended=None)


class R23cOrder(unittest.TestCase):
    """DC-R23c item 2 (M4T03R23-401): the launcher, which can create its scope, is stopped first and read back ended
    before the scope is stopped; every end is a fresh readback after all stops; each stop runs after another raised."""
    def manager(self,d,create_on_scope_stop):
        """A fake private manager: the launcher creates its scope whenever the scope is stopped while the launcher is
        still active (`create_on_scope_stop='if-launcher'`), or after every scope stop (Codex's injection: 'always')."""
        import private
        p=private.Private.__new__(private.Private);p.exec_id='r23c-race';p.slice='owned.slice';p.root=d
        p.env=lambda *a:{};p.no_expansion=lambda:[];p.register=lambda item:None
        states={'scope':'not-found','unit':'active'};calls=[]
        def kind(u):return 'scope' if u.endswith('.scope') else 'unit'
        def show(u,*a):
            k=kind(u)
            return {'LoadState':'not-found'} if states[k]=='not-found' else \
                {'LoadState':'loaded','ActiveState':states[k],'SubState':'running'}
        def stop(u):
            calls.append(u)
            if kind(u)=='scope':
                result={'LoadState':'not-found'} if states['scope']=='not-found' else {'LoadState':'not-found'}
                launcher_alive=states['unit']=='active'
                states['scope']='not-found'
                if create_on_scope_stop=='always' or launcher_alive:
                    states['scope']='active'   # created between this stop's readback and the launcher's stop
                return result
            states['unit']='not-found';return {'LoadState':'not-found'}
        p.show=show;p.stop_unit=stop
        return p,states,calls
    def launch(self,p,d,owner):
        import owned,types
        from unittest import mock
        with mock.patch.object(owned,'run',return_value=types.SimpleNamespace(returncode=0,stderr='')):
            return p.launcher('service',['dummy'],d,d,owner)
    def test_the_launcher_is_stopped_first_so_its_scope_never_appears_after_its_stop(self):
        import owned
        d=tmpdir(self);p,states,calls=self.manager(d,'if-launcher');o=owned.Owned('driver-service')
        rec=self.launch(p,d,o);rows=o.close()
        self.assertEqual(calls,[rec['unit'],rec['scope']])
        self.assertEqual(states,{'scope':'not-found','unit':'not-found'})
        self.assertTrue(owned.all_ended(rows),rows)
    def test_a_scope_that_appears_after_its_stop_is_read_back_running_never_ended(self):
        # Codex's injection: after every scope stop the scope is created (here also with the launcher stopped first);
        # the earlier code judged ended from the stop's own readback and reported all ended while it ran.
        import owned
        d=tmpdir(self);p,states,calls=self.manager(d,'always');o=owned.Owned('driver-service')
        self.launch(p,d,o);rows=o.close()
        self.assertEqual(states['scope'],'active')
        self.assertFalse(owned.all_ended(rows),rows)
    def test_every_stop_runs_after_an_earlier_one_raised_and_a_fresh_readback_decides(self):
        import owned
        o=owned.Owned('t');log=[];state={'a':'running','b':'running','c':'running'}
        a=o.register('unit','a',stop=lambda:log.append('a') or state.update(a='gone'),ended=lambda:state['a']=='gone')
        def failing():
            log.append('b');raise OSError('injected stop failure')
        o.register('unit','b',stop=failing,ended=lambda:state['b']=='gone')
        # c reads back ended at its own stop, then comes back before the end: only a fresh readback sees it.
        def c_stop():
            log.append('c');state['c']='gone';return {'LoadState':'not-found'}
        o.register('unit','c',stop=c_stop,ended=lambda:state['c']=='gone',creates=[a])
        o.end(o.duties[-1]);self.assertIs(o.duties[-1].row['ended'],True)
        state['c']='running'
        FakeClock(self);rows=o.close()
        self.assertEqual(log,['c','b','a'])
        # DC-R23d item 1: a, which c can create, reads None (not proven ended) while c is not proven ended.
        self.assertEqual([r['ended'] for r in rows],[None,False,False]);self.assertIn('injected',rows[1]['stop_error'])
        self.assertIn('not proven ended',rows[0]['ended_unproven'])
    def test_a_creator_is_waited_for_before_what_it_created_is_stopped(self):
        import owned
        from unittest import mock
        o=owned.Owned('t');log=[];reads=[0]
        made=o.register('scope','s',stop=lambda:log.append('scope'),ended=lambda:True)
        def launcher_ended():
            reads[0]+=1;log.append(f'read-{reads[0]}');return reads[0]>=3
        o.register('unit','l',stop=lambda:log.append('launcher'),ended=launcher_ended,creates=[made],stop_s=5)
        with mock.patch.object(owned.Deadline,'sleep'):o.close()
        self.assertEqual(log[:5],['launcher','read-1','read-2','read-3','scope'])


class R23cWait(unittest.TestCase):
    """DC-R23c item 3 (M4T03R23-403): every bounded wait judges its success by when it completed, inside the primitive;
    Codex's two injections (the kill poll, Manifest.cleanup without a cancel event)."""
    def test_a_host_end_observed_after_the_kill_bound_is_no_end(self):
        import backfill,deadline
        from unittest import mock
        clock=[100.0]
        class Poll:
            def register(self,*a):pass
            def poll(self,ms):clock[0]=130.2;return [(999,1)]
        with mock.patch.object(backfill.os,'pidfd_open',return_value=999),mock.patch.object(backfill.os,'close'),\
             mock.patch.object(backfill,'start_time',return_value='1'),\
             mock.patch.object(backfill.signal,'pidfd_send_signal'),mock.patch('select.poll',return_value=Poll()),\
             mock.patch.object(deadline,'now',side_effect=lambda:clock[0]):
            with self.assertRaises(TimeoutError) as e:backfill.kill((123,'1','dummy'))
        self.assertIn('late',str(e.exception))
    def test_a_cleanup_readback_completed_after_its_deadline_is_not_proven_without_a_cancel_event(self):
        import lifecycle
        from unittest import mock
        m=lifecycle.Manifest.__new__(lifecycle.Manifest);m.real_env={};m.processes=[];m.cgroups=[];m.units=[];m.roots=[]
        m.scopes=[{'name':'r23c-dummy.scope','role':'work','cgroup':None}];m.systemctl=lambda *a:{'exit':0};clock=[100.0]
        def late_state(name):
            clock[0]=130.2;return {'exit':0,'LoadState':'not-found','ControlGroup':'','InvocationID':''}
        m.scope_state=late_state
        with mock.patch('time.monotonic',side_effect=lambda:clock[0]):rec=m.cleanup(130.0)
        self.assertIs(rec['ok'],False,rec)
        self.assertEqual(rec['steps']['scopes'][0]['result'],'late')
        # In time, the same readback proves it.
        clock[0]=100.0;m.scope_state=lambda name:{'exit':0,'LoadState':'not-found'}
        with mock.patch('time.monotonic',side_effect=lambda:clock[0]):rec=m.cleanup(130.0)
        self.assertIs(rec['ok'],True,rec)
    def test_a_group_teardown_whose_last_readback_came_after_its_deadline_is_unproven(self):
        import lifecycle
        from unittest import mock
        m=lifecycle.Manifest.__new__(lifecycle.Manifest);m.real_env={};m.processes=[];m.cgroups=[];m.units=[];m.scopes=[]
        from fixture import disk as disk_mod
        clock=[100.0]
        # Allow-listed name plus an identity, so the deadline injection still runs inside remove_root (the mock).
        # The assertions on ok / "after its deadline" are unchanged.
        m.roots=[{'path':str(disk_mod.DISK_PARENT/'m4spec-r23c-deadline'),'group':'release','dev':1,'ino':1}]
        m.protected_paths={}  # what __init__ sets when no protected path is declared (M4T03R1-006)
        m.legacy_manifest=False
        def late_removal(path, identity=None):
            clock[0]=130.2;return 'absent'
        with mock.patch('time.monotonic',side_effect=lambda:clock[0]),mock.patch.object(lifecycle,'remove_root',late_removal):
            rec=m.group_teardown(130.0)
        self.assertIs(rec['ok'],False,rec);self.assertIn('after its deadline',rec['problems'][0])
        clock[0]=100.0
        with mock.patch('time.monotonic',side_effect=lambda:clock[0]),\
             mock.patch.object(lifecycle,'remove_root',lambda path, identity=None:'absent'):
            self.assertIs(m.group_teardown(130.0)['ok'],True)
    def test_the_wait_primitives_take_the_completion_time_themselves(self):
        import deadline,threading
        from unittest import mock
        clock=[100.0]
        with mock.patch.object(deadline,'now',side_effect=lambda:clock[0]),mock.patch.object(deadline.time,'sleep'):
            d=deadline.Deadline.after(30)
            def late():
                clock[0]=130.2;return 'value'
            got=d.wait(late)
            self.assertEqual((got.ok,got.value,got.at),(False,'value',130.2));self.assertAlmostEqual(got.late,0.2)
            clock[0]=100.0;got=deadline.Deadline.after(30).call(lambda:'v')
            self.assertEqual((bool(got),got.value,got.late),(True,'v',None))
            seen=iter([None,None,'x']);clock[0]=100.0
            self.assertEqual(deadline.Deadline.after(30).wait(lambda:next(seen)).value,'x')
            # A wait ended by `until` is no success.
            self.assertFalse(deadline.Deadline.after(30).wait(lambda:None,until=lambda:True))
        ev=threading.Event();ev.set();self.assertTrue(deadline.Deadline.after(5).event(ev))
        th=threading.Thread(target=lambda:None);th.start();self.assertTrue(deadline.Deadline.after(5).join(th))
        child=subprocess.Popen(['true']);got=deadline.Deadline.after(10).exit(child)
        self.assertEqual((got.ok,got.value),(True,0))


def disk_tmpdir(test):
    """A temporary directory on the checkout's own filesystem (ext4 here, where an unheld inode is reused at once; /tmp
    is tmpfs, which never reuses one quickly): under target/ (ignored by git), removed at the end."""
    base=ROOT/'target'/'m4t03-r23c-tmp'
    try:
        base.mkdir(parents=True,exist_ok=True)
    except OSError:
        return tmpdir(test)
    path=Path(tempfile.mkdtemp(prefix='m4t03-r23c-',dir=base))
    return _register_scratch(test,path)


class R23cHostLog(unittest.TestCase):
    """DC-R23c item 4 (M4T03R23-402): a segment is held from its first observation; across failed snapshots the pending
    segments keep their identity, order and largest length; one that vanishes before the hand-over fails the follow.
    Codex's rotation-same-length (real disk, no inode shim) and the A+D+C injection."""
    def test_a_same_length_replacement_after_the_first_contact_is_refused_on_a_real_disk(self):
        # Codex's rotation-same-length.json: B (32 bytes) at host.log is replaced by C (32 bytes) right after the reader
        # first looked at it. f5f24198 looked by stat (unheld): ext4 reused B's inode and A+C was accepted, B lost.
        import backfill_log
        from unittest import mock
        root=disk_tmpdir(self);(root/'host.log').write_bytes(b'a'*32);reader=backfill_log.HostLog(root,32,5)
        self.addCleanup(reader.close);reader.poll()
        (root/'host.log').rename(root/'host.log.1');(root/'host.log').write_bytes(b'b'*32)
        fired,a,b=R23bHostLog.after_first_contact(reader,lambda held:R23bHostLog.replaced(self,root,None,size=32))
        try:
            with a,b:reader.poll()
            outcome=('accepted',reader.stream())
        except backfill_log.LogError as exc:
            outcome=(exc.code,None)
        self.assertTrue(fired)
        self.assertEqual(outcome[0],'BACKFILL_LOG_REPLACED',f'accepted {outcome[1]!r}: B lost; inode reused: '
                         f'{fired[0][0].st_ino==fired[0][1].st_ino}')
        self.assertNotEqual(fired[0][0].st_ino,fired[0][1].st_ino,'the reader held B: its inode was not reusable')
    def test_a_middle_segment_seen_by_a_failed_snapshot_that_vanishes_fails_the_follow(self):
        # Codex's A+D+C injection: A active, then A -> host.log.2, B (32) at host.log.1, C (8) at host.log. The snapshot
        # opens B; B is replaced by D before that snapshot is consistent; the retry listed A, D, C and f5f24198 accepted
        # it, closing B's pending descriptor (B lost). The replacement comes right after B's open.
        import backfill_log
        root=disk_tmpdir(self);(root/'host.log').write_bytes(b'a'*32);r=backfill_log.HostLog(root,32,5)
        self.addCleanup(r.close);r.poll()
        (root/'host.log').rename(root/'host.log.2');(root/'host.log.1').write_bytes(b'b'*32)
        (root/'host.log').write_bytes(b'c'*8)
        from unittest import mock
        original=r._open;fired=[]
        def replacing(name):
            seg=original(name)
            if name=='host.log.1' and not fired:
                (root/'host.log.1').unlink();(root/'host.log.1').write_bytes(b'd'*32);fired.append(seg.id)
            return seg
        try:
            with mock.patch.object(r,'_open',side_effect=replacing):r.poll()
            outcome=('accepted',r.stream())
        except backfill_log.LogError as exc:
            outcome=(exc.code,str(exc))
        self.assertTrue(fired)
        self.assertEqual(outcome[0],'BACKFILL_LOG_REPLACED',outcome)
    def test_pending_segments_keep_their_order_across_failed_snapshots(self):
        import backfill_log
        r=backfill_log.HostLog(tmpdir(self),32,5);root=r.dir;(root/'host.log').write_bytes(b'a'*32)
        self.addCleanup(r.close);r.poll()
        (root/'host.log').rename(root/'host.log.2');(root/'host.log.1').write_bytes(b'b'*32);(root/'host.log').write_bytes(b'c'*4)
        b=os.stat(root/'host.log.1');c=os.stat(root/'host.log')
        # A pass saw B before C (B older); a later listing shows them swapped: not a rotation.
        r.orders=[((b.st_dev,b.st_ino),(c.st_dev,c.st_ino))]
        (root/'host.log.1').rename(root/'swap');(root/'host.log').rename(root/'host.log.1');(root/'swap').rename(root/'host.log')
        with self.assertRaises(backfill_log.LogError) as e:r.poll()
        self.assertIn('another order',str(e.exception))
    def test_a_rotation_during_a_failed_snapshot_is_still_followed(self):
        # Legitimate: the host rotates while a snapshot is built (B, C seen; then B -> .2, C -> .1, E at host.log).
        import backfill_log
        from unittest import mock
        root=tmpdir(self);(root/'host.log').write_bytes(b'a'*32);r=backfill_log.HostLog(root,32,5)
        self.addCleanup(r.close);r.poll()
        (root/'host.log').rename(root/'host.log.2');(root/'host.log.1').write_bytes(b'b'*32);(root/'host.log').write_bytes(b'c'*32)
        original=r._stat;fired=[]
        def rotating(name):
            st=original(name)
            if name=='host.log' and len([1 for _ in fired])==0 and r.pending:
                fired.append(1)
                (root/'host.log.2').rename(root/'host.log.3');(root/'host.log.1').rename(root/'host.log.2')
                (root/'host.log').rename(root/'host.log.1');(root/'host.log').write_bytes(b'e'*5)
            return st
        with mock.patch.object(r,'_stat',side_effect=rotating):r.poll()
        self.assertTrue(fired);self.assertEqual(r.stream(),b'a'*32+b'b'*32+b'c'*32+b'e'*5);self.assertEqual(r.pending,{})


class R23cSetupStep1(unittest.TestCase):
    """M4T03R23-503 (Pi): setup step 1's negative `config.invalid` match waits until the SSE buffer reached the draft
    snapshot's watermark (a config.invalid behind the projection is seen). The event arrives 0.3 s late."""
    Stop=R23bSetupStream.Stop
    def test_step_1_sees_a_config_invalid_the_projection_already_reflects(self):
        import setup
        compat={'seq':5,'kind':'compat.suite_completed','run_id':None,'payload':{'agent':'claude','status':'PASS'}}
        invalid={'seq':8,'kind':'config.invalid','run_id':None,'payload':{'reason':'injected'}}
        snap={'D':{'state':'BLOCKED','watermark':8,'revision':1,'projection':{'mode':'BUILD','questions':[{'q':1}]}}}
        c=R23bSetupStream.chain(self,snap,[compat],[invalid])
        with self.assertRaises(setup.StepFailed) as e:c.prove()
        self.assertEqual(e.exception.step,1,e.exception)


class FakeClock:
    """CLOCK_MONOTONIC for owned.py and deadline.py as a counter: every reading advances it 1 ms, a pacing sleep by its
    step; nothing waits for real (DC-R23d item 7's deterministic tests)."""
    def __init__(self,test,start=1000.0):
        import owned,deadline
        from unittest import mock
        self.t=start
        for patch in (mock.patch.object(deadline,'now',side_effect=self.now),mock.patch.object(owned,'now',side_effect=self.now),
                      mock.patch.object(deadline.Deadline,'sleep',lambda dl,step:self.advance(dl.remaining(step)))):
            patch.start();test.addCleanup(patch.stop)
    def now(self):
        self.t+=0.001;return self.t
    def advance(self,step):
        self.t+=max(step,0.001)


class R23dCreator(unittest.TestCase):
    """DC-R23d items 1-3 (M4T03R23-600): absence is an end only after every creator was proven ended by a readback that
    completed before; close() keeps a creator's failed end-wait, still runs every other stop, makes one more bounded
    pass and stops again what a creator proven ended later could have created; the final readback reads creators
    first. Codex's creator-timeout-race as a fake manager: the launcher's stop transport times out, the scope is read
    before the launcher creates it, and appears after."""
    def manager(self,d,clock,*,launcher_ends_at=None):
        """A fake private manager. The launcher's `systemctl stop` times out (the stop job is never applied). With
        `launcher_ends_at=None` the launcher is held until the scope is read after its stop (the reviewer's gate): then
        it creates the scope and ends, and that read still answers 'not-found'. With a time, the launcher creates the
        scope and ends on its own at that moment of the clock."""
        import private
        p=private.Private.__new__(private.Private);p.exec_id='r23d-race';p.slice='owned.slice';p.root=d
        p.env=lambda *a:{};p.no_expansion=lambda:[];p.register=lambda item:None
        states={'scope':'not-found','unit':'active'};events=[]
        def kind(u):return 'scope' if u.endswith('.scope') else 'unit'
        def tick():
            if launcher_ends_at is not None and states['unit']=='active' and clock.t>=launcher_ends_at:
                states.update(scope='active',unit='not-found');events.append(('created-and-ended',clock.t))
        def state(k):
            return {'LoadState':'not-found'} if states[k]=='not-found' else \
                {'LoadState':'loaded','ActiveState':states[k],'SubState':'running'}
        def show(u,*a):
            tick();k=kind(u);before=state(k);events.append(('show',k,states[k]))
            if k=='scope' and launcher_ends_at is None and ('stop','scope') in [e[:2] for e in events] \
                    and states['unit']=='active':
                states.update(scope='active',unit='not-found');events.append(('created-and-ended',clock.t))
            return before
        def stop(u):
            tick();k=kind(u);events.append(('stop',k))
            if k=='unit':
                raise subprocess.TimeoutExpired(['systemctl','--user','stop',u],30)
            states['scope']='not-found';return {'LoadState':'not-found'}
        p.show=show;p.stop_unit=stop
        return p,states,events
    def launch(self,p,d,owner):
        import owned,types
        from unittest import mock
        with mock.patch.object(owned,'run',return_value=types.SimpleNamespace(returncode=0,stderr='')):
            return p.launcher('service',['dummy'],d,d,owner)
    def finish(self,owner,rec,d):
        import setup
        driver=object.__new__(setup.Driver);driver.dir=d;driver.rec=rec;driver.owner=owner
        return driver.finish()
    def test_a_scope_read_before_its_launcher_created_it_is_never_proven_ended(self):
        # Codex's creator-timeout-race.py on a fake manager: 51cd0bf2 returned stop_ok=True while the scope ran.
        import owned
        d=tmpdir(self);clock=FakeClock(self);p,states,events=self.manager(d,clock);o=owned.Owned('driver-service')
        rec=self.launch(p,d,o);out=self.finish(o,rec,d)
        self.assertEqual(states['scope'],'active',events)   # the race happened: created after its readback
        rows={r['identity']:r for r in out['resources']}
        self.assertIs(out['stop_ok'],False,out['resources'])
        self.assertIsNot(rows[rec['unit']]['ended'],True)
        self.assertIsNone(rows[rec['scope']]['ended'],rows[rec['scope']])
        self.assertIn('TimeoutExpired',rows[rec['unit']].get('stop_error',''))
        self.assertIn(('stop','scope'),[e[:2] for e in events])   # the other stop still ran
    def test_a_launcher_proven_ended_in_the_second_pass_has_its_scope_stopped_again(self):
        # The launcher's stop times out; it ends on its own 15 s later (after its 10 s end-wait), creating the scope
        # just before. close() proves it ended in its second pass, stops the scope again and reads it back: all ended.
        import owned
        d=tmpdir(self);clock=FakeClock(self);p,states,events=self.manager(d,clock,launcher_ends_at=clock.t+15)
        o=owned.Owned('driver-service');rec=self.launch(p,d,o);out=self.finish(o,rec,d)
        self.assertIn('created-and-ended',[e[0] for e in events])
        self.assertEqual(states,{'scope':'not-found','unit':'not-found'},events)
        self.assertIs(out['stop_ok'],True,out['resources'])
        self.assertEqual([e[:2] for e in events if e[0]=='stop'],[('stop','unit'),('stop','scope'),('stop','scope')])
    def test_a_launcher_never_proven_ended_leaves_its_scope_unknown_and_close_is_bounded(self):
        import owned
        d=tmpdir(self);clock=FakeClock(self);p,states,events=self.manager(d,clock,launcher_ends_at=clock.t+10**6)
        o=owned.Owned('driver-service');rec=self.launch(p,d,o);t0=clock.t;out=self.finish(o,rec,d)
        rows={r['identity']:r for r in out['resources']}
        self.assertIs(rows[rec['unit']]['ended'],False);self.assertIsNone(rows[rec['scope']]['ended'])
        self.assertIs(out['stop_ok'],False)
        self.assertLess(clock.t-t0,2*owned.STOP_S+1,'one end-wait and one more bounded pass')
    def test_absence_counts_only_after_every_creator_was_proven_ended_before_the_readback(self):
        import owned
        o=owned.Owned('t');state={'launcher':'active'};reads=[]
        made=o.register('scope','s',stop=lambda:None,ended=lambda:reads.append('scope') or True)
        maker=o.register('unit','l',stop=lambda:None,ended=lambda:reads.append('launcher') or state['launcher']=='gone',
                         creates=[made])
        o.readback()
        self.assertEqual(reads,['launcher','scope'],'creators are read back first (DC-R23d item 3)')
        self.assertIs(maker.row['ended'],False);self.assertIsNone(made.row['ended'],made.row)
        self.assertFalse(o.ended())
        state['launcher']='gone';o.readback()
        self.assertIs(maker.row['ended'],True);self.assertIs(made.row['ended'],True);self.assertTrue(o.ended())
    def test_a_creator_proof_completed_after_the_readback_started_does_not_count(self):
        # The creator is read back ended only while the scope's readback runs (a concurrent reader): not before it.
        import owned
        o=owned.Owned('t');box=[]
        made=o.register('scope','s',stop=lambda:None,ended=lambda:(o._read(box[0]),True)[1])
        box.append(o.register('unit','l',stop=lambda:None,ended=lambda:True,creates=[made]))
        o.readback()
        self.assertIs(box[0].row['ended'],True);self.assertIsNone(made.row['ended'],made.row)
    def test_a_created_resource_stopped_before_its_creator_was_proven_is_stopped_again_on_close(self):
        # Owned.end() of a created duty while its creator still runs (backfill's end(client), end(host) when the
        # client's readback is not yet True): close() stops it again once the creator is proven ended.
        import owned
        o=owned.Owned('t');log=[];state={'client':'running'}
        host=o.register('host','h',stop=lambda:log.append('host'),ended=lambda:True)
        def client_stop():
            log.append('client');state['client']='gone'
        client=o.register('client','c',stop=client_stop,ended=lambda:state['client']=='gone',creates=[host])
        state_before=dict(state);o.end(host)
        self.assertIsNone(host.row['ended'],'its creator is not proven ended')
        o.end(client);rows=o.close()
        self.assertEqual(log,['host','client','host'],(state_before,log))
        self.assertTrue(owned.all_ended(rows),rows)
    def test_a_child_ledger_created_by_a_client_counts_only_after_the_client_is_proven_ended(self):
        # The backfill's client creates its child ledger's unit: the child's rows are unknown until the client ended.
        import owned
        o=owned.Owned('clone');state={'client':'running','unit':'gone'}
        kid=o.child('client-x')
        o.register('client','c',stop=lambda:None,ended=lambda:state['client']=='gone',creates=[kid.place])
        kid.register('unit','u',stop=lambda:None,ended=lambda:state['unit']=='gone')
        o.readback()
        self.assertEqual([r['ended'] for r in o.rows()],[None,False])
        state['client']='gone';o.readback()
        self.assertEqual([r['ended'] for r in o.rows()],[True,True])


class R23dHostLog(unittest.TestCase):
    """DC-R23d item 4 (M4T03R23-601): the active inode back at host.log returns at once only without pending, observed or
    ordering state; otherwise the full snapshot and continuity checks run. Codex's log-boundaries.py, real files."""
    def test_an_observed_pending_segment_that_vanishes_when_the_old_active_returns_fails_the_follow(self):
        import backfill_log
        root=disk_tmpdir(self);(root/'host.log').write_bytes(b'a'*32);r=backfill_log.HostLog(root,32,5)
        self.addCleanup(r.close);r.poll()
        (root/'host.log').rename(root/'host.log.2');(root/'host.log.1').write_bytes(b'b'*32)
        r.poll()   # between two renames: A held, B pending and observed, no host.log
        self.assertTrue(r.pending,'the boundary did not observe a pending segment')
        (root/'host.log.1').unlink();(root/'host.log.2').rename(root/'host.log')
        try:
            r.poll();outcome=('accepted',r.stream())
        except backfill_log.LogError as exc:
            outcome=(exc.code,str(exc))
        self.assertEqual(outcome[0],'BACKFILL_LOG_REPLACED',f'B lost, accepted {outcome[1]!r}')
    def test_a_pending_segment_shortened_across_a_failed_snapshot_fails_the_follow(self):
        # Codex's second boundary (correctly refused on 51cd0bf2; kept as a regression).
        import backfill_log
        from unittest import mock
        root=disk_tmpdir(self);(root/'host.log').write_bytes(b'a'*32);r=backfill_log.HostLog(root,32,5)
        self.addCleanup(r.close);r.poll()
        (root/'host.log').rename(root/'host.log.2');(root/'host.log.1').write_bytes(b'b'*32);(root/'host.log').write_bytes(b'c'*24)
        original=r.snapshot;fired=[]
        def inconsistent_once():
            snap=original()
            if not fired:
                fired.append(1)
                with (root/'host.log').open('r+b') as f:f.truncate(8)
                return None
            return snap
        with mock.patch.object(r,'snapshot',side_effect=inconsistent_once):
            with self.assertRaises(backfill_log.LogError) as e:r.poll()
        self.assertEqual(e.exception.code,'BACKFILL_LOG_REPLACED')
    def test_the_active_inode_still_at_host_log_without_pending_state_reads_on(self):
        import backfill_log
        root=tmpdir(self);(root/'host.log').write_bytes(b'a'*10);r=backfill_log.HostLog(root,32,5)
        self.addCleanup(r.close);r.poll()
        with (root/'host.log').open('ab') as f:f.write(b'b'*5)
        r.poll();self.assertEqual(r.stream(),b'a'*10+b'b'*5);self.assertEqual(r.pending,{})


class R23dSettle(unittest.TestCase):
    """DC-R23d item 6 (M4T03R23-704): the two settle loops judge through the wait primitive, so a state first seen
    settled after the bound (or only read after it) is no settled state: the preparation's reap pass and Private.close."""
    def test_a_reap_pass_that_settles_only_after_its_bound_is_unproven(self):
        import prepare_wrap
        from unittest import mock
        clock=FakeClock(self);calls=[]
        settled={'exit':0,'Id':PrepareReap.UNIT,'LoadState':'not-found','ActiveState':'inactive','ControlGroup':'',
                 'InvocationID':''}
        def show(unit,env):
            calls.append(clock.t)
            if len(calls)>=2:   # the settle loop's read: it answers after the 30 s bound
                clock.advance(prepare_wrap.SETTLE_S+1)
            return settled
        with mock.patch.object(prepare_wrap,'show',side_effect=show),\
             mock.patch.object(prepare_wrap,'systemctl',return_value={'exit':0}):
            proof=prepare_wrap.reap_pass(prepare_wrap.Tracked('/hoh-m4-prepare-bundle-absent.scope',(1,2),None),
                                         PrepareReap.UNIT,'ours',{},0)
        self.assertFalse(proof['ok'],proof);self.assertIn('after its',' '.join(proof['problems']))
    def test_a_reap_pass_whose_settle_expired_stays_unproven_when_the_cgroup_reads_removed_after(self):
        # M4T03R23-800 (Codex's settle-last-read-v2): the settle wait expires with the cgroup still populated
        # (ok=False, value=False, late=None); the final readback then reads it removed. That readback only describes
        # what is left, it never clears the expired settle.
        import prepare_wrap,lifecycle
        from unittest import mock
        clock=FakeClock(self);shows=[];reads={'settling':False,'n':0}
        def show(unit,env):
            shows.append(clock.t)
            if len(shows)==2:   # the settle loop's first read: it answers after the 30 s bound
                reads['settling']=True;clock.advance(prepare_wrap.SETTLE_S+1)
            return {'exit':0,'Id':unit,'LoadState':'not-found','ActiveState':'inactive','ControlGroup':'',
                    'InvocationID':''}
        def cgroup_state(*a):
            if not reads['settling']:return 'populated'
            reads['n']+=1;return 'populated' if reads['n']==1 else 'removed'
        with mock.patch.object(prepare_wrap,'show',side_effect=show),\
             mock.patch.object(prepare_wrap,'systemctl',return_value={'exit':0}),\
             mock.patch.object(prepare_wrap,'DRAIN_S',0),\
             mock.patch.object(lifecycle,'cgroup_state',side_effect=cgroup_state),\
             mock.patch.object(lifecycle,'cgroup_kill',return_value='killed'),\
             mock.patch.object(lifecycle,'cgroup_signal',return_value='signalled'):
            proof=prepare_wrap.reap_pass(prepare_wrap.Tracked('/hoh-m4-prepare-bundle-absent.scope',(1,2),None),
                                         PrepareReap.UNIT,'ours',{},0)
        self.assertEqual(reads['n'],2,reads);self.assertEqual(proof['steps']['cgroup'],'removed',proof)
        self.assertFalse(proof['ok'],proof);self.assertIn('not settled within',' '.join(proof['problems']))
    def test_private_close_judges_the_outer_cgroup_gone_within_its_bound(self):
        import private,lifecycle,owned,types
        from unittest import mock
        clock=FakeClock(self);calls=[]
        p=private.Private.__new__(private.Private);p.child=None;p.cgroup='/hoh-m4-r23d.scope';p.scope='r23d.scope'
        p.real_env={};p.root=tmpdir(self)/'absent';p.root_id=(0,0)
        def cgroup_id(cg):
            calls.append(clock.t)
            if len(calls)<3:return 7   # the cgroup.kill step's two reads
            if len(calls)==3:
                clock.advance(private.MANAGER_WAIT+1)   # the first read of the settle loop answers after its bound
            return None
        with mock.patch.object(lifecycle,'cgroup_id',side_effect=cgroup_id),\
             mock.patch.object(lifecycle,'cgroup_kill',return_value='killed'),\
             mock.patch.object(owned,'run',return_value=types.SimpleNamespace(returncode=0)):
            out=p.close()
        self.assertFalse(out['ok'],out);self.assertIn('outer scope cgroup',' '.join(out['problems']))


class ScratchCleanup(unittest.TestCase):
    """LEAD-LOW-4: m4t03-sA-* scratch dirs live under TMPDIR or target/m4tmp and normal cleanup removes them."""
    def _normal_cleanup_removes(self, tmpdir_value):
        # atexit is unregistered in the child so only the addCleanup registered at creation can remove the scratch.
        env={k:v for k,v in os.environ.items() if k!='TMPDIR'}
        env['PYTHONPATH']=str(ROOT/'tests/bundle')
        env['PYTHONDONTWRITEBYTECODE']='1'
        if tmpdir_value is not None:env['TMPDIR']=str(tmpdir_value)
        code=(
            'import atexit,os,unittest\n'
            'import test_m4measure as m\n'
            'atexit.unregister(m._cleanup_scratch)\n'
            'class D(unittest.TestCase):\n'
            '    def runTest(self):\n'
            '        p=m.tmpdir(self)\n'
            '        print(p,flush=True)\n'
            'r=unittest.TextTestRunner(stream=open(os.devnull,"w"),verbosity=0).run(unittest.TestSuite([D()]))\n'
            'raise SystemExit(0 if r.wasSuccessful() else 1)\n'
        )
        proc=subprocess.run([sys.executable,'-c',code],env=env,capture_output=True,text=True)
        self.assertEqual(proc.returncode,0,proc.stderr)
        lines=[ln.strip() for ln in proc.stdout.splitlines() if ln.strip()]
        self.assertEqual(len(lines),1,proc.stdout)
        created=Path(lines[0])
        self.addCleanup(lambda path=created: shutil.rmtree(path,ignore_errors=True))
        if tmpdir_value is None:
            self.assertEqual(created.parent.resolve(),(ROOT/'target'/'m4tmp').resolve(),created)
        else:
            self.assertEqual(created.parent.resolve(),Path(tmpdir_value).resolve(),created)
        self.assertFalse(created.resolve().is_relative_to(Path('/tmp')),created)
        self.assertFalse(created.exists(),f'scratch dir {created} was left behind after normal cleanup')
        if tmpdir_value is not None:
            self.assertTrue(Path(tmpdir_value).is_dir(),f'holder {tmpdir_value} was removed')

    def test_lead_low_4_scratch_under_tmpdir_or_m4tmp_removed_by_normal_cleanup(self):
        """Scratch lands under TMPDIR when set, else target/m4tmp, and addCleanup removes it."""
        with self.subTest(TMPDIR='unset'):
            self._normal_cleanup_removes(None)
        holder_root=ROOT/'target'
        holder_root.mkdir(parents=True,exist_ok=True)
        holder=Path(tempfile.mkdtemp(prefix='m4low5-fix2-holder-',dir=holder_root))
        self.addCleanup(shutil.rmtree,holder,True)
        with self.subTest(TMPDIR='set'):
            self._normal_cleanup_removes(holder)

    def test_lead_low_5_101_atexit_removes_m4tmp_only_when_this_process_created_it(self):
        """LOW5-101: importing this module must not rmdir a pre-existing empty target/m4tmp."""
        root=_SCRATCH_ROOT
        aside=root.with_name(f'm4tmp-low101-{os.getpid()}')
        moved=False
        if root.exists():
            root.rename(aside)
            moved=True
        def restore():
            if root.exists():
                try:root.rmdir()
                except OSError:return
            if moved and aside.exists() and not root.exists():
                aside.rename(root)
        self.addCleanup(restore)
        root.parent.mkdir(parents=True,exist_ok=True)
        root.mkdir(exist_ok=False)
        env={k:v for k,v in os.environ.items() if k!='TMPDIR'}
        env['PYTHONPATH']=str(ROOT/'tests/bundle')
        env['PYTHONDONTWRITEBYTECODE']='1'
        imported=subprocess.run([sys.executable,'-c','import test_m4measure'],env=env,capture_output=True,text=True)
        self.assertEqual(imported.returncode,0,imported.stderr)
        self.assertTrue(root.is_dir(),'pre-existing empty target/m4tmp was removed on import+exit')
        root.rmdir()
        created=subprocess.run(
            [sys.executable,'-c','import test_m4measure as m\nm._scratch_parent()'],
            env=env,capture_output=True,text=True)
        self.assertEqual(created.returncode,0,created.stderr)
        self.assertFalse(root.exists(),'target/m4tmp created by this process was left behind at exit')

class R23FinalHostCreates(unittest.TestCase):
    """LEAD-LOW-6 (M4T03R23-902): measure.py's host duty is created by its path's clients (creates=)."""
    def _run_measure_with_client(self, *, client_ends_on_pass2: bool):
        import collect,measure,owned,private,setup,types
        from unittest import mock
        clock=FakeClock(self)
        d=tmpdir(self);(d/'evidence').mkdir()
        state={'client_ended':False,'host_alive':True,'host_stops':[],'client_polls':0,'paths':[]}

        class P(private.Private):
            def __init__(self,root,exec_id):
                self.root=d/'priv';self.root.mkdir(exist_ok=True);self.exec_id='r23f902';self.slice='s.slice'
                self.records={}
            def start(self):pass
            def start_slice(self):pass
            def env(self,*a):return {}
            def no_expansion(self):return []
            def show(self,unit,*a):
                state['client_polls']+=1
                if client_ends_on_pass2 and len(state['host_stops'])>=1:
                    state['client_ended']=True
                if state['client_ended']:
                    return {'LoadState':'not-found','ActiveState':'inactive','SubState':'dead'}
                clock.advance(2.0)
                return {'LoadState':'loaded','ActiveState':'active','SubState':'running'}
            def stop_unit(self,u):
                return {'LoadState':'loaded','ActiveState':'active','SubState':'running'}

        class C(setup.Chain):
            def run_load(self):
                state['paths'].append(self.path)
                if self.path=='service':
                    try:
                        self.cli(3,'m4 draft')
                    except private.SetupError as exc:
                        self.record.update(status='FAIL',**exc.record())
                else:
                    self.record.update(status='PASS')
                return self.record
            def stop_host(self):
                after_client=state['client_ended']
                state['host_stops'].append(after_client)
                if client_ends_on_pass2 and not after_client:
                    # A not-yet-ended client re-creates the host right after an early stop.
                    state['host_alive']=True
                    return {'ok':False,'note':'recreated by live client'}
                state['host_alive']=False
                return {'ok':True}
            def host_ended(self):
                return not state['host_alive']

        builds={'candidate':{'binaries':{'hoh':{'path':str(d/'hoh')},'m4_measure':{'path':str(d/'m4')}}},
                'helper':{'binary':str(d/'helper')}}
        env=mock.patch.dict(os.environ,{k:v for k,v in os.environ.items() if k!='HOH_M4_EXEC_ID'},clear=True)
        env.start();self.addCleanup(env.stop);collect.begin(d/'evidence')
        with mock.patch.object(collect,'read_bound',return_value={'builds':builds}),\
             mock.patch.object(private,'Private',P),mock.patch.object(setup,'Chain',C),\
             mock.patch.object(measure.disk,'on_disk'),\
             mock.patch.object(measure,'real_state',return_value={'units':{},'hosts':[]}),\
             mock.patch.object(owned,'run',return_value=types.SimpleNamespace(returncode=1,stderr='injected')):
            with deadline.Handler(release.Interrupted):rc=measure.run(d/'evidence',lambda x:None,False)
        rec=json.loads((d/'evidence/m4/setup/service.json').read_text())
        return rc,rec,state,d

    def test_m4t03r23_902_measure_re_stops_host_recreated_by_late_ending_client(self):
        rc,rec,state,_=self._run_measure_with_client(client_ends_on_pass2=True)
        self.assertEqual(state['host_stops'],[False,True],(state,rec))
        self.assertFalse(state['host_alive'],(state,rec))
        host_row=next(r for r in rec['resources'] if r['kind']=='host')
        self.assertIs(host_row['ended'],True,host_row)
        self.assertEqual(host_row.get('restop'),{'ok':True},host_row)
        self.assertNotEqual(rec.get('reason'),'HOST_STOP',rec)
        self.assertNotEqual(rec.get('reason'),'PATH_STOP',rec)

    def test_m4t03r23_902_measure_marks_host_unproven_when_client_never_ends(self):
        rc,rec,state,d=self._run_measure_with_client(client_ends_on_pass2=False)
        self.assertEqual(rc,1)
        self.assertEqual(state['paths'],['service'])
        self.assertFalse((d/'evidence/m4/setup/scope.json').exists())
        host_row=next(r for r in rec['resources'] if r['kind']=='host')
        self.assertIsNone(host_row['ended'],host_row)
        self.assertIn('ended_unproven',host_row,host_row)

# ---- M4-T10 S1 (release-scale TEST-064-01 clauses (1)-(5)): pure evaluators of scripts/product/m4measure/scale_judge.py.
# Synthetic facts in the C5 shapes (C5 step 2 attempt 11 records); never measurement evidence. No test name carries a
# reserved TEST id: S1 closes no AC.

def s1_fixture_facts():
    """C5-shaped fixture_verify facts (phase record, fixture record, retained raw files) that prove clause (1)."""
    files=[{'path':'bin/hoh','bytes':10,'sha256':'1'*64},{'path':'project/.hoh/config.toml','bytes':141,'sha256':'2'*64},
           {'path':'project/.hoh/state.db','bytes':4096,'sha256':'3'*64}]
    readback={'runs_by_state':{'FAILED':100},
              'iterations':[[f'run-{r}',n,f'c-{r}-{n}','repair',1000*r+10*n,1000*r+10*n+5,f'it-{r}-{n}'] for r in range(100) for n in range(1,11)],
              'iteration_rows_unclosed':[],'events_by_kind':{'adapter.item':936103,'attempt.tracking':3001,'other':60923},
              'max_seq':1000027,'artifacts_by_bytes':{'77':900,'16384':10000},
              'references':{'referenced_by_bytes':{'77':900,'16384':10000}},
              'objects':{'missing':[],'mismatched':[],'unregistered':[['x',1,'0'*64]]},
              'journal_mode_immutable':'delete','tasks_by_role_state':{'developer/READY':100,'qa/ACCEPTED':1000,'reviewer/ACCEPTED':1001}}
    manifest={'files':files,'readback':json.loads(json.dumps(readback))}
    listing=[{'path':f['path'],'type':'file','bytes':f['bytes'],'nlink':1} for f in files]+[{'path':'manifest.json','type':'file','bytes':5,'nlink':1}]
    record={'copied':[dict(f) for f in files if f['path'].startswith('project/')]}
    phase={'elapsed_seconds':11.835,'limit_seconds':40}
    facts={'reference_digest':'8'*64,'manifest_sha256':'8'*64,'manifest':manifest,'listings':[listing,[dict(r) for r in listing]],
           'readback':json.loads(json.dumps(readback)),'integrity':{'backfill-normal':[['ok']],'backfill-kill':[['ok']]}}
    return phase,record,facts

class T10S1FixtureClause(unittest.TestCase):
    """Clause (1): fixture_verify <= 600 s and its facts, judged from the raw files, never from record.status."""
    def judge(self,phase,record,facts):
        import scale_judge
        return scale_judge.fixture_clause(phase,record,facts)
    def test_s1_fixture_clause_passes_the_c5_shaped_facts(self):
        got=self.judge(*s1_fixture_facts())
        self.assertEqual(got['status'],'PASS',got)
        self.assertEqual(got['counts']['runs'],100);self.assertEqual(got['counts']['rounds_per_run'],[10])
    def test_s1_fixture_clause_fails_an_unlisted_wal_even_when_the_record_says_pass(self):
        phase,record,facts=s1_fixture_facts();record['status']='PASS';phase['status']='PASS'
        facts['listings'][1].append({'path':'project/.hoh/state.db-wal','type':'file','bytes':0,'nlink':1})
        got=self.judge(phase,record,facts)
        self.assertEqual((got['status'],got['reason'],got['path']),('FAIL','FIXTURE_UNLISTED','project/.hoh/state.db-wal'))
        for side in ('-shm','-journal'):
            phase,record,facts=s1_fixture_facts();facts['manifest']['files'].append({'path':'project/.hoh/state.db'+side,'bytes':0,'sha256':'4'*64})
            facts['listings'][0].append({'path':'project/.hoh/state.db'+side,'type':'file','bytes':0,'nlink':1})
            self.assertEqual(self.judge(phase,record,facts)['reason'],'FIXTURE_UNLISTED',side)
    def test_s1_fixture_clause_missing_record_is_fail_never_skipped(self):
        phase,record,facts=s1_fixture_facts()
        for args in ((None,record,facts),(phase,None,facts),(phase,record,None)):
            got=self.judge(*args)
            self.assertEqual((got['status'],got['reason']),('FAIL','FIXTURE_MISSING'))
    def test_s1_fixture_clause_elapsed_at_and_over_the_limit(self):
        for elapsed,limit,status in ((40,40,'PASS'),(40.001,40,'FAIL'),(600,600,'PASS'),(600.001,700,'FAIL'),(600.001,600,'FAIL')):
            phase,record,facts=s1_fixture_facts();phase.update(elapsed_seconds=elapsed,limit_seconds=limit)
            got=self.judge(phase,record,facts)
            self.assertEqual(got['status'],status,(elapsed,limit,got))
            if status=='FAIL':self.assertEqual(got['reason'],'FIXTURE_ELAPSED')
    def test_s1_fixture_clause_counts_need_100_runs_10_rounds_a_million_events_and_10000_16k_objects(self):
        def runs99(rb):rb['runs_by_state']={'FAILED':99}
        def events(rb):rb['events_by_kind']['other']=60895;rb['max_seq']=999999
        def events_count(rb):rb['events_by_kind']['other']=60895      # 999,999 events, max_seq still 1,000,027
        def events_seq(rb):rb['max_seq']=999999                       # 1,000,027 events, max_seq 999,999
        def objects(rb):rb['artifacts_by_bytes']['16384']=9999;rb['artifacts_by_bytes']['16383']=1
        def referenced(rb):rb['references']['referenced_by_bytes']['16384']=9999
        def rounds(rb):rb['iterations']=[i for i in rb['iterations'] if not (i[0]=='run-7' and i[1]==10)]
        def unclosed(rb):rb['iteration_rows_unclosed']=[['it','run-1',11]]
        def running(rb):rb['runs_by_state']={'FAILED':99,'RUNNING':1}
        for name,mutate,short in (('runs',runs99,'runs'),('events',events,'events'),('events_count',events_count,'events'),
                                  ('events_max_seq',events_seq,'events'),('objects',objects,'objects_16k'),
                                  ('referenced',referenced,'objects_16k_referenced'),('rounds',rounds,'rounds_per_run'),
                                  ('unclosed',unclosed,'unclosed_rounds'),('terminal',running,'terminal_runs')):
            with self.subTest(name):
                phase,record,facts=s1_fixture_facts();mutate(facts['readback']);mutate(facts['manifest']['readback'])
                got=self.judge(phase,record,facts)
                self.assertEqual((got['status'],got['reason']),('FAIL','FIXTURE_COUNTS'),got)
                self.assertIn(short,got['short'])
    def test_s1_fixture_clause_needs_ok_integrity_on_both_clones(self):
        for clone,rows in (('backfill-kill',None),('backfill-normal',[['ok ']]),('backfill-kill',[['ok'],['ok']]),('backfill-normal',[])):
            phase,record,facts=s1_fixture_facts()
            if rows is None:del facts['integrity'][clone]
            else:facts['integrity'][clone]=rows
            got=self.judge(phase,record,facts)
            self.assertEqual((got['status'],got['reason'],got['clone']),('FAIL','FIXTURE_INTEGRITY',clone))
    def test_s1_fixture_clause_digest_must_equal_the_reference_exactly(self):
        for ref,got in (('8'*64,'8'*63),('8'*64,'8'*64+'\n'),('a'*64,'A'*64),('A'*64,'A'*64),('8'*64+'\n','8'*64+'\n'),(None,None)):
            phase,record,facts=s1_fixture_facts();facts.update(reference_digest=ref,manifest_sha256=got)
            self.assertEqual(self.judge(phase,record,facts)['reason'],'FIXTURE_DIGEST',(ref,got))
    def test_s1_fixture_clause_item_hash_and_readback_come_from_the_raw_files(self):
        phase,record,facts=s1_fixture_facts();record['copied'][0]['sha256']='9'*64
        self.assertEqual(self.judge(phase,record,facts)['reason'],'FIXTURE_ITEM')
        phase,record,facts=s1_fixture_facts();facts['readback']['max_seq']=1000026
        self.assertEqual(self.judge(phase,record,facts)['reason'],'FIXTURE_READBACK')
        phase,record,facts=s1_fixture_facts();facts['readback']['journal_mode_immutable']='wal'
        self.assertEqual(self.judge(phase,record,facts)['status'],'PASS')

def s1_backfill_facts():
    """C5-shaped backfill facts (phase record, both clone records, manifest readback, recorded control Runs)."""
    _p,_r,f=s1_fixture_facts();readback=f['readback']
    heads={'rows':2101,'sha256':'5'*64}
    def clone(name,t0,stop,ready,integrity):
        return {'clone':name,'t0_mono':t0,'stop':{'mono':stop},'first_ready_s':1.4,'index_ready_s':ready,
                'index_ready_mono':t0+ready,'failures':[],
                'project_row':{'integrity_s':integrity},
                'invariants':{'events_after_upgrade_by_kind':{'reconcile.completed':1,'reconcile.started':1,'runner.diagnostic':3001}},
                'index':{'h':1000027,'digest':'a14e'+'0'*60,'complete':True,'tables':{'ui_task_heads':dict(heads)}}}
    normal=clone('backfill-normal',995030.113,995095.471,65.306,0.934)
    kill=clone('backfill-kill',995238.347,995309.408,70.992,0.868)
    kill['invariants']['events_after_upgrade_by_kind'].update({'reconcile.completed':2,'reconcile.started':2})
    kill.update(kill_mono=995239.715,kill_ready_s=5.767,kill_reconcile_s=5.801,P_seen=389,
                trigger={'offset':359,'generation':1,'indexed_through':389,'target_watermark':1000031},
                checkpoint={'P_seen':389,'g_kill':1,'P_last':389,'g_r':1,'T_r':389,'h_r':1000031,'ready_r':False,'unobserved':0})
    phase={'elapsed_seconds':373.538,'limit_seconds':430}
    return phase,{'backfill-normal':normal,'backfill-kill':kill},readback,[]

def s1_with_control(clones,run='ctl-1',kinds=None):
    kinds=kinds or {'run.created':1,'spec.changed':1,'run.cancelled':1}
    inv=clones['backfill-normal']['invariants']
    for k,v in kinds.items():inv['events_after_upgrade_by_kind'][k]=inv['events_after_upgrade_by_kind'].get(k,0)+v
    inv['control']={'runs':[run],'events_by_kind':dict(kinds),'rows':{'runs':1,'commands':3}}
    return [run]

class T10S1BackfillClause(unittest.TestCase):
    """Clause (2): both clones, kill/resume and the listed-apart events, from the clone records' facts."""
    def judge(self,*args):
        import scale_judge
        return scale_judge.backfill_clause(*args)
    def test_s1_backfill_clause_passes_the_c5_records(self):
        got=self.judge(*s1_backfill_facts())
        self.assertEqual(got['status'],'PASS',got)
        self.assertEqual(got['apart']['backfill-kill']['reconcile'],{'reconcile.completed':2,'reconcile.started':2})
        self.assertAlmostEqual(got['spans']['backfill-normal']['integrity_s'],0.934)
        phase,clones,rb,_=s1_backfill_facts();control=s1_with_control(clones)
        got=self.judge(phase,clones,rb,control)
        self.assertEqual(got['status'],'PASS',got)
        self.assertEqual(got['apart']['backfill-normal']['control'],{'run.created':1,'spec.changed':1,'run.cancelled':1})
    def test_s1_backfill_kill_point_at_h_or_zero_fails(self):
        # H is the fixture's (1000027); 1000029 lies below the rebuild's target but not below H.
        for through,target in ((0,1000031),(1000031,1000031),(1000032,1000031),(389,1000026),(1000027,1000031),(1000029,1000031),(-1,1000031)):
            phase,clones,rb,control=s1_backfill_facts()
            clones['backfill-kill']['trigger'].update(indexed_through=through,target_watermark=target)
            clones['backfill-kill']['checkpoint']['P_seen']=through
            got=self.judge(phase,clones,rb,control)
            self.assertEqual((got['status'],got['reason']),('FAIL','BACKFILL_KILL_POINT'),(through,target))
    def test_s1_backfill_resume_resetting_the_clock_fails(self):
        phase,clones,rb,control=s1_backfill_facts();kill=clones['backfill-kill']
        # Measured from the restarted host's ready (kill_mono + kill_ready_s), not from t0.
        kill['index_ready_s']=kill['index_ready_s']-(kill['kill_mono']-kill['t0_mono'])-kill['kill_ready_s']
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_CLOCK_RESET')
        # The read time itself before the restarted host was ready, or not recorded (a record before S1).
        for mono in ('before',None,'absent'):
            phase,clones,rb,control=s1_backfill_facts();kill=clones['backfill-kill']
            if mono=='before':kill['index_ready_mono']=kill['kill_mono']+kill['kill_ready_s'];kill['index_ready_s']=kill['index_ready_mono']-kill['t0_mono']
            elif mono is None:kill['index_ready_mono']=None
            else:del kill['index_ready_mono']
            self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_CLOCK_RESET',mono)
        for key,value in (('g_r',2),('T_r',388),('ready_r',True),('P_seen',390)):
            phase,clones,rb,control=s1_backfill_facts();clones['backfill-kill']['checkpoint'][key]=value
            self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_RESUME',key)
        for key in ('kill_reconcile_s','kill_ready_s'):
            phase,clones,rb,control=s1_backfill_facts();clones['backfill-kill'][key]=30.001
            self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_KILL_BOUND',key)
            clones['backfill-kill'][key]=30
            self.assertEqual(self.judge(phase,clones,rb,control)['status'],'PASS',key)
    def test_s1_backfill_total_counts_both_clones_and_integrity(self):
        phase,clones,rb,control=s1_backfill_facts();phase['elapsed_seconds']=430.001
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_ELAPSED')
        phase,clones,rb,control=s1_backfill_facts();phase.update(elapsed_seconds=600.001,limit_seconds=700)
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_ELAPSED')
        # Each clone's own span is far under 600 s; the two spans and both integrity checks exceed the phase's record.
        phase,clones,rb,control=s1_backfill_facts()
        listed=sum(c['stop']['mono']-c['t0_mono'] for c in clones.values())
        phase['elapsed_seconds']=listed+0.934+0.868-0.001
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_SPANS')
        phase['elapsed_seconds']=listed+0.934+0.868+0.001
        self.assertEqual(self.judge(phase,clones,rb,control)['status'],'PASS')
        phase,clones,rb,control=s1_backfill_facts();clones['backfill-kill']['first_ready_s']=30.001
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_FIRST_READY')
    def test_s1_backfill_an_unlisted_post_h_kind_fails(self):
        phase,clones,rb,control=s1_backfill_facts()
        clones['backfill-kill']['invariants']['events_after_upgrade_by_kind']['task.transition']=1
        got=self.judge(phase,clones,rb,control)
        self.assertEqual((got['reason'],got['clone'],got['kinds']),('BACKFILL_UNLISTED_KIND','backfill-kill',{'task.transition':1}))
    def test_s1_backfill_control_kinds_of_an_unrecorded_run_fail(self):
        # One control Run recorded; another Run's run.created after H is not listed apart by its kind.
        phase,clones,rb,_=s1_backfill_facts();control=s1_with_control(clones)
        clones['backfill-normal']['invariants']['events_after_upgrade_by_kind']['run.created']+=1
        got=self.judge(phase,clones,rb,control)
        self.assertEqual((got['reason'],got['kinds']),('BACKFILL_UNLISTED_KIND',{'run.created':1}))
        # The readback's control split must name exactly the recorded Runs, on the normal clone only.
        phase,clones,rb,_=s1_backfill_facts();s1_with_control(clones,run='ctl-other')
        self.assertEqual(self.judge(phase,clones,rb,['ctl-1'])['reason'],'BACKFILL_CONTROL_RUNS')
        phase,clones,rb,_=s1_backfill_facts();control=s1_with_control(clones)
        clones['backfill-kill']['invariants']['control']={'runs':['ctl-1'],'events_by_kind':{}}
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_CONTROL_RUNS')
    def test_s1_backfill_one_clone_digest_compared_with_itself_fails(self):
        phase,clones,rb,control=s1_backfill_facts();clones['backfill-kill']['index']['digest']='b'*64
        got=self.judge(phase,clones,rb,control)
        self.assertEqual((got['reason'],got['why']),('BACKFILL_INDEX','digests differ'))
        phase,clones,rb,control=s1_backfill_facts();clones['backfill-normal']['index']['h']=1000031
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_INDEX')
        phase,clones,rb,control=s1_backfill_facts();clones['backfill-kill']['index']['complete']=False
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_INDEX')
    def test_s1_backfill_heads_never_compared_with_the_tasks_table(self):
        # C5: the heads' states are not the tasks table's (developer/READY 100, ...): listed, never compared.
        phase,clones,rb,control=s1_backfill_facts()
        for c in clones.values():c['heads_histogram']={'FAILED':100,'ACCEPTED':2001}
        got=self.judge(phase,clones,rb,control)
        self.assertEqual(got['status'],'PASS',got)
        self.assertEqual(got['heads']['histogram']['backfill-normal'],{'FAILED':100,'ACCEPTED':2001})
        phase,clones,rb,control=s1_backfill_facts();clones['backfill-kill']['index']['tables']['ui_task_heads']['rows']=2100
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_HEADS')
        phase,clones,rb,control=s1_backfill_facts();clones['backfill-kill']['index']['tables']['ui_task_heads']['sha256']='6'*64
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_HEADS')
    def test_s1_backfill_diagnostics_must_equal_attempt_tracking(self):
        phase,clones,rb,control=s1_backfill_facts()
        clones['backfill-normal']['invariants']['events_after_upgrade_by_kind']['runner.diagnostic']=3000
        got=self.judge(phase,clones,rb,control)
        self.assertEqual((got['reason'],got['diagnostics'],got['attempt_tracking']),('BACKFILL_DIAGNOSTICS',3000,3001))
        phase,clones,rb,control=s1_backfill_facts();rb['events_by_kind']['attempt.tracking']=3002
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_DIAGNOSTICS')
    def test_s1_backfill_failures_of_a_clone_fail_the_clause(self):
        phase,clones,rb,control=s1_backfill_facts()
        clones['backfill-normal']['failures']=[{'code':'FIXTURE_NOT_QUIESCENT','field':'attempts'}]
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_CLONE_FAILURES')
        phase,clones,rb,control=s1_backfill_facts();del clones['backfill-kill']
        self.assertEqual(self.judge(phase,clones,rb,control)['reason'],'BACKFILL_CLONE_MISSING')

S1_REBUILDING={'state':'rebuilding','generation':None,'indexed_through':None}

S1_GIT=['git','--no-optional-locks','-c','core.fsmonitor=false']
S1_HEAD='6efd6f5986fba1ee4cf9cbacafcd844ef2e53641'
S1_EMPTY_TREE='4b825dc642cb6eb9a060e54bf8d69288fbee4904'
S1_READS=[['rev-parse','--verify','HEAD'],['rev-parse','--verify','HEAD^{tree}'],
          ['diff','--binary','--no-ext-diff','--no-textconv',S1_HEAD],['ls-files','-z','--others','--exclude-standard'],
          ['status','--porcelain','-z']]
# M4-T10 S1 fix round 2 (T10S1-R-302): the cancel workspace record of a clone that is no work tree (the release
# fixture's): HEAD unreadable, the diff against git's empty tree fails with 129, so the record ran the first three reads.
# Clause (3) needs the control Run CANCELLED with at least one such record persisted.
S1_RECORD={'head':None,'head_tree':None,
           'error':f'git diff --binary --no-ext-diff --no-textconv {S1_EMPTY_TREE}: exit status: 129'}

def s1_trace2_writes(path,records,after_ns):
    """What git appends to its trace2 target for the reads of `records` (DC-T10S1-CHILDREN rule 1a; each record's reads
    by scale_judge.workspace_reads), every start after `after_ns` (the window's CLOCK_REALTIME reading in ns), written
    by the test as git would: a start and its exit per read, pids no poll ever saw. Synthetic hosts run no git."""
    import scale_judge
    reads=[r for record in records for r in scale_judge.workspace_reads(record)]
    with open(path,'a') as f:
        for i,argv in enumerate(reads):
            us=after_ns//1000+1+i*20;sec,micro=divmod(us,1_000_000)
            stamp=time.strftime('%Y-%m-%dT%H:%M:%S',time.gmtime(sec))
            sid=time.strftime('%Y%m%dT%H%M%S',time.gmtime(sec-1))+f'.{micro:06d}Z-Hdeadbeef-P{0x750+i:08x}'
            f.write(json.dumps({'event':'start','sid':sid,'time':f'{stamp}.{micro:06d}Z','argv':argv})+'\n')
            f.write(json.dumps({'event':'exit','sid':sid,'time':f'{stamp}.{micro:06d}Z','code':0})+'\n')

def s1_polled(children,pid,**state):
    """One process the poller saw in the window (DC-T10S1-CHILDREN rule 1b), in `state` (argvs, own, empty, unreadable,
    first_ns, last_ns)."""
    entry={'pid':pid,'start_time':'5000','first_ns':1_100_000_000,'last_ns':1_110_000_000,'argvs':[],'own':False,
           'empty':False,'unreadable':False}
    entry.update(state);children['poll']['procs'].append(entry)

def s1_traced(children,pid,n,tail,seen=True,prefix=None):
    """One git of the host in git's trace2 stream (rule 1a): its start and exit `n` microseconds into the window's second,
    and (`seen`) the poller's sight of its pid."""
    sid=f'20261210T061200.{n:06d}Z-Hdeadbeef-P{pid:08x}';argv=(S1_GIT if prefix is None else prefix)+list(tail)
    children['trace2']['events']+=[{'event':'start','sid':sid,'time':f'2026-12-10T06:12:00.{100+n:06d}Z','argv':argv},
                                   {'event':'exit','sid':sid,'time':f'2026-12-10T06:12:00.{900+n:06d}Z','code':0}]
    if seen:s1_polled(children,pid,argvs=[argv])

def s1_children():
    """The children facts of one clean window (DC-T10S1-CHILDREN): opened at 1 s monotonic and 2026-12-10T06:12:00Z,
    the host ended at 3 s; the poller ended by its ledger (exit 0), the host in its source at the first poll and before
    the stop; the five reads of one workspace record of a repository traced and each pid polled."""
    children={'window':{'realtime_ns':1_796_883_120_000_000_000,'mono_ns':1_000_000_000},'host_ended_ns':3_000_000_000,
              'poll':{'source':'cgroup','polls':2000,'first_ns':900_000_000,'last_ns':3_000_100_000,'largest_gap_ns':2_000_000,
                      'host_at_first':True,'host_at_last':False,'errors':[],'error_count':0,'pid_max':4194304,'procs':[]},
              'poller':{'rows':[{'kind':'scale-children','started':True,'ended':True,'stop':{'exit':0}}],'ready':True},
              'prestop':{'host_present':True,'alive':[],'errors':[]},
              'trace2':{'path':'/r/hoh-m4-git-trace2.jsonl','bytes':1,'errors':[],'events':[
                  {'event':'version','sid':'20261210T061159.000000Z-Hdeadbeef-P00000700','time':'2026-12-10T06:11:59.000000Z'}]}}
    for i,tail in enumerate(S1_READS):s1_traced(children,0x710+i,i,tail)
    return children

def s1_rebuild_sequence():
    """The rebuild probes in answer order, the control Run's post-stop readback and the watch of the host's children
    (clause (3)): StartRun, PauseRun, the pause settling (PAUSE_REQUESTED r1 -> PAUSED r2), CancelRun at r2."""
    def g(run='fixture-run',status=200,ix=None,state='FAILED',revision=7):
        return {'op':'getRun','status':status,'code':None,'details_reason':None,'run_id':run,'command_id':None,
                'index_status':dict(S1_REBUILDING) if ix is None else ix,'state':state,'revision':revision,
                'expected_revision':None}
    def cmd(op,status=202,code=None,cid=None,expected=None):
        return {'op':op,'status':status,'code':code,'details_reason':None,'index_status':None,'run_id':'ctl-1',
                'command_id':cid or f'cmd-{op}','expected_revision':expected,'state':None,'revision':None,
                'start_ns':1_000_100_000,'end_ns':1_000_200_000}
    page=lambda op:{'op':op,'status':503,'code':'DB_BUSY','details_reason':'index_rebuilding','index_status':None,
                    'run_id':'fixture-run','command_id':None,'expected_revision':None,'state':None,'revision':None}
    seq=[g(),page('timeline_run'),page('timeline_project'),page('inputs'),cmd('StartRun',expected=0),
         g('ctl-1',state='CREATED',revision=0),cmd('PauseRun',expected=0),g('ctl-1',state='PAUSE_REQUESTED',revision=1),
         g('ctl-1',state='PAUSED',revision=2),cmd('CancelRun',expected=2),g()]
    persisted={'run_id':'ctl-1','state':'CANCELLED','commands':[['StartRun','cmd-StartRun'],['PauseRun','cmd-PauseRun'],
                                                               ['CancelRun','cmd-CancelRun']],
               'tasks':0,'attempts':0,'sessions':0,'leases':0,
               'workspace_records':[{'head':S1_HEAD,'head_tree':'a'*40,'diff_sha256':'d','host_log':'/p/.hoh/host.log'}],
               'runs':101,'fixture_runs':100,'fixture_run_ids':['fixture-run']+[f'run-{i}' for i in range(99)]}
    return seq,persisted,s1_children()

class T10S1RebuildControl(unittest.TestCase):
    """Clause (3): Pause/Cancel 202 (G2: one STALE retry at the revision read again; Cancel after the pause settled)
    and persisted, nothing dispatched, every host child a workspace git read that ended (G1), getRun 200 rebuilding,
    paging 503: judged by order, never a clock."""
    def judge(self,seq,persisted,children):
        import scale_judge
        return scale_judge.rebuild_control_clause(seq,persisted,children)
    def test_s1_rebuild_control_passes_a_complete_sequence(self):
        seq,persisted,children=s1_rebuild_sequence()
        got=self.judge(seq,persisted,children)
        self.assertEqual(got['status'],'PASS',got)
        self.assertEqual(len(got['children']['gits']),5)
        # One STALE_REVISION, a getRun of the Run, then 202 at the revision that getRun read: a bounded retry.
        seq,persisted,children=s1_rebuild_sequence()
        seq[9:10]=[dict(seq[9],status=409,code='STALE_REVISION',command_id='cmd-stale'),
                   dict(seq[8],state='PAUSED',revision=3),dict(seq[9],expected_revision=3)]
        self.assertEqual(self.judge(seq,persisted,children)['status'],'PASS')
        # No poll that saw a git is fine too (each lives well under a millisecond; trace2 names it).
        seq,persisted,children=s1_rebuild_sequence();children['poll']['procs']=[]
        self.assertEqual(self.judge(seq,persisted,children)['status'],'PASS')
    def test_s1_rebuild_control_409_pause_fails(self):
        for status,code in ((409,'ILLEGAL_TRANSITION'),(200,None),(204,None),(400,'QUERY_INVALID')):
            seq,persisted,children=s1_rebuild_sequence();seq[6].update(status=status,code=code)
            got=self.judge(seq,persisted,children)
            self.assertEqual((got['status'],got['reason'],got['op']),('FAIL','CONTROL_STATUS','PauseRun'),(status,code))
        seq,persisted,children=s1_rebuild_sequence();seq.insert(6,dict(seq[6],status=409,code='ILLEGAL_TRANSITION'))
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_STATUS')
    def test_s1_rebuild_control_cancel_retry_only_once_and_at_the_revision_read_again(self):
        stale=lambda e,**k:dict(e,status=409,code='STALE_REVISION',command_id='cmd-stale',**k)
        # Two STALE answers before the 202.
        seq,persisted,children=s1_rebuild_sequence()
        seq[9:10]=[stale(seq[9]),dict(seq[8],revision=3),stale(seq[9],expected_revision=3),dict(seq[8],revision=4),
                   dict(seq[9],expected_revision=4)]
        got=self.judge(seq,persisted,children)
        self.assertEqual((got['reason'],got['op']),('CONTROL_STATUS','CancelRun'),got)
        # The retry at a revision no getRun read after the 409.
        seq,persisted,children=s1_rebuild_sequence()
        seq[9:10]=[stale(seq[9]),dict(seq[8],revision=3),dict(seq[9],expected_revision=2)]
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_STATUS')
        # The retry without a getRun between.
        seq,persisted,children=s1_rebuild_sequence();seq[9:10]=[stale(seq[9]),dict(seq[9],expected_revision=2)]
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_STATUS')
        # A 409 of another code first.
        seq,persisted,children=s1_rebuild_sequence()
        seq[9:10]=[dict(stale(seq[9]),code='ILLEGAL_TRANSITION'),dict(seq[8],revision=3),dict(seq[9],expected_revision=3)]
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_STATUS')
    def test_s1_rebuild_control_cancel_before_the_pause_settled_fails(self):
        # Cancel sent at the revision the pause produced, before PAUSED or a moved revision was read.
        seq,persisted,children=s1_rebuild_sequence();del seq[8];seq[8]['expected_revision']=1
        got=self.judge(seq,persisted,children)
        self.assertEqual(got['reason'],'CONTROL_CANCEL_UNSETTLED',got)
        # Settled, but Cancel sent at an older revision than the last read.
        seq,persisted,children=s1_rebuild_sequence();seq[9]['expected_revision']=1
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_CANCEL_UNSETTLED')
        # No getRun between the pause and the cancel.
        seq,persisted,children=s1_rebuild_sequence();del seq[7:9]
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_CANCEL_UNSETTLED')
        # The revision moved without PAUSED: settled.
        seq,persisted,children=s1_rebuild_sequence();seq[8]['state']='PAUSE_REQUESTED'
        self.assertEqual(self.judge(seq,persisted,children)['status'],'PASS')
    def test_s1_rebuild_control_ready_before_cancel_is_window_missed(self):
        seq,persisted,children=s1_rebuild_sequence()
        seq[-1]['index_status']={'state':'ready','generation':2,'indexed_through':1000031}
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'REBUILD_WINDOW_MISSED')
        seq,persisted,children=s1_rebuild_sequence();del seq[-1]
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'REBUILD_WINDOW_MISSED')
        seq,persisted,children=s1_rebuild_sequence()
        for i in (0,5):seq[i]['index_status']={'state':'ready','generation':1,'indexed_through':5}
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'REBUILD_WINDOW_MISSED')
    def test_s1_rebuild_control_paging_200_or_other_reason_fails(self):
        for op_index,change in ((1,{'status':200,'code':None,'details_reason':None}),(2,{'details_reason':'busy'}),
                                (3,{'code':'INTERNAL'}),(1,{'status':500})):
            seq,persisted,children=s1_rebuild_sequence();seq[op_index].update(change)
            self.assertEqual(self.judge(seq,persisted,children)['reason'],'PAGING_STATUS',change)
        seq,persisted,children=s1_rebuild_sequence();del seq[3]
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'PAGING_STATUS')
    def test_s1_rebuild_control_index_status_with_a_generation_fails(self):
        for ix in ({'state':'rebuilding','generation':1,'indexed_through':None},
                   {'state':'rebuilding','generation':None,'indexed_through':389},{'state':'rebuilding'}):
            seq,persisted,children=s1_rebuild_sequence();seq[5]['index_status']=ix
            self.assertEqual(self.judge(seq,persisted,children)['reason'],'GETRUN_STATUS',ix)
        seq,persisted,children=s1_rebuild_sequence();seq[7]['status']=503
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'GETRUN_STATUS')
    def test_s1_rebuild_control_unpersisted_cancel_fails(self):
        for change in ({'state':'PAUSED'},{'commands':[['StartRun','cmd-StartRun'],['PauseRun','cmd-PauseRun']]},
                       {'run_id':'other'},{'commands':[['PauseRun','cmd-PauseRun'],['CancelRun','cmd-other']]}):
            seq,persisted,children=s1_rebuild_sequence();persisted.update(change)
            self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_NOT_PERSISTED',change)
        # M4-T10 S1 fix round 2 (T10S1-R-302, stricter): a Run still CANCEL_REQUESTED at the stopped clone did not end its
        # cancel (it has no workspace record: the children half would judge nothing); before this round it passed.
        seq,persisted,children=s1_rebuild_sequence();persisted['state']='CANCEL_REQUESTED'
        got=self.judge(seq,persisted,children)
        self.assertEqual((got['status'],got['reason'],got['state']),('FAIL','CONTROL_NOT_CANCELLED','CANCEL_REQUESTED'))
    def test_s1_rebuild_control_any_dispatch_row_fails(self):
        for key in ('tasks','attempts','sessions','leases'):
            for value in (1,None):
                seq,persisted,children=s1_rebuild_sequence();persisted[key]=value
                got=self.judge(seq,persisted,children)
                self.assertEqual(got['reason'],'CONTROL_DISPATCHED' if value==1 else 'CONTROL_DISPATCHED',(key,value,got))
            seq,persisted,children=s1_rebuild_sequence();del persisted[key]
            self.assertEqual(self.judge(seq,persisted,children)['reason'],'OBSERVATION_INVALID',key)
    def test_s1_rebuild_control_a_child_other_than_a_workspace_git_read_fails(self):
        # DC-T10S1-CHILDREN rules 3 and 4: a polled process no trace2 start names (its argvs listed), and a traced
        # git that is no read of the workspace record, each fail.
        base=['git','--no-optional-locks','-c','core.fsmonitor=false']
        for argv in (['codex','exec'],base+['fetch'],['/usr/bin/git']+base[1:]+['status','--porcelain','-z'],
                     base+['status','--porcelain'],base+['diff','--binary','--no-ext-diff','--no-textconv','HEAD'],
                     base+['diff','--binary','--no-ext-diff','--no-textconv','6EFD6F5986FBA1EE4CF9CBACAFCD844EF2E53641'],
                     ['hoh','__wal-probe'],None,[]):
            seq,persisted,children=s1_rebuild_sequence()
            s1_polled(children,9,argvs=[argv] if argv else [],empty=argv==[],unreadable=argv is None)
            got=self.judge(seq,persisted,children)
            self.assertEqual((got['reason'],got['child']['argvs']),('CONTROL_CHILD',[argv] if argv else []),argv)
            if argv and argv[0].endswith('git'):
                seq,persisted,children=s1_rebuild_sequence();s1_traced(children,0x7ff,50,argv[1:],prefix=argv[:1])
                self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_CHILD',argv)
    def test_s1_rebuild_control_a_child_still_running_or_unwatched_fails(self):
        # Rule 2: anything but the host alive at the read before the stop; rule 5: the observation's own validity.
        seq,persisted,children=s1_rebuild_sequence()
        children['prestop']['alive']=[{'pid':0x712,'start_time':'5000','cmdline':'git status'}]
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_CHILD')
        for change in ({'polls':0},{'polls':1},{'procs':None},{'first_ns':None}):
            seq,persisted,children=s1_rebuild_sequence();children['poll'].update(change)
            self.assertEqual(self.judge(seq,persisted,children)['reason'],'OBSERVATION_INVALID',change)
        for key in ('poll','trace2','prestop','window'):
            seq,persisted,children=s1_rebuild_sequence();children[key]=None
            self.assertEqual(self.judge(seq,persisted,children)['reason'],'OBSERVATION_INVALID',key)
        seq,persisted,_=s1_rebuild_sequence()
        self.assertEqual(self.judge(seq,persisted,None)['reason'],'OBSERVATION_INVALID')

S1_TIMER={'pid':4242,'start_time':777};S1_HOST={'pid':5151,'start_time':888}

def s1_samples(latency=10_000_000,n=100,ready_end=1_000):
    out=[]
    for f in ('run','iteration','attempt'):
        for limit in (100,500):
            for i in range(n):
                start=ready_end+1+i*100_000_000
                out.append({'filter':f,'limit':limit,'i':i,'start_ns':start,'end_ns':start+latency,'latency_ns':latency,
                            'status':200,'clock':'outer_http','timer':dict(S1_TIMER)})
    return out,{'index_status':{'state':'ready','generation':2,'indexed_through':1000031},'end_ns':ready_end}

def s1_set_latency(sample,latency):
    sample.update(end_ns=sample['start_ns']+latency,latency_ns=latency)

class T10S1QueryP95(unittest.TestCase):
    """Clause (5): per filter and limit >= 100 outer-HTTP samples after ready, nearest-rank p95 <= 500 ms."""
    def judge(self,samples,ready,timer=S1_TIMER,host=S1_HOST,truncated=False):
        import scale_judge
        return scale_judge.query_p95_clause(samples,ready,timer,host,truncated)
    def test_s1_query_p95_passes_at_the_nearest_rank_boundary(self):
        samples,ready=s1_samples()
        group=[s for s in samples if s['filter']=='attempt' and s['limit']==500]
        for s in group[:95]:s1_set_latency(s,500_000_000)
        for s in group[95:]:s1_set_latency(s,900_000_000)
        got=self.judge(samples,ready)
        self.assertEqual(got['status'],'PASS',got);self.assertEqual(got['p95_ns']['attempt/500'],500_000_000)
    def test_s1_query_p95_fails_one_over_at_rank_95(self):
        samples,ready=s1_samples()
        group=[s for s in samples if s['filter']=='iteration' and s['limit']==100]
        for s in group[:94]:s1_set_latency(s,1_000_000)
        for s in group[94:]:s1_set_latency(s,500_000_001)
        got=self.judge(samples,ready)
        self.assertEqual((got['status'],got['reason']),('FAIL','QUERY_P95'),got)
        self.assertEqual(got['p95_ns']['iteration/100'],500_000_001)
    def test_s1_query_p95_99_samples_is_short(self):
        samples,ready=s1_samples()
        samples=[s for s in samples if not (s['filter']=='run' and s['limit']==500 and s['i']==0)]
        got=self.judge(samples,ready)
        self.assertEqual((got['reason'],got['counts']['run/500']),('QUERY_SAMPLES_SHORT',99))
        samples,ready=s1_samples();samples=[s for s in samples if s['limit']!=500]
        self.assertEqual(self.judge(samples,ready)['reason'],'QUERY_SAMPLES_SHORT')
    def test_s1_query_p95_one_slow_filter_is_not_pooled_away(self):
        samples,ready=s1_samples(latency=1_000_000)
        for s in samples:
            if s['filter']=='run' and s['limit']==100 and s['i']>=90:s1_set_latency(s,2_000_000_000)
        got=self.judge(samples,ready)
        self.assertEqual((got['reason'],got['p95_ns']['run/100']),('QUERY_P95',2_000_000_000))
    def test_s1_query_p95_a_sample_before_ready_fails(self):
        samples,ready=s1_samples();samples[7]['start_ns']=ready['end_ns']-1;s1_set_latency(samples[7],1)
        self.assertEqual(self.judge(samples,ready)['reason'],'QUERY_BEFORE_READY')
        samples,ready=s1_samples();ready['index_status']=dict(S1_REBUILDING)
        self.assertEqual(self.judge(samples,ready)['reason'],'QUERY_BEFORE_READY')
        self.assertEqual(self.judge(samples,None)['reason'],'QUERY_BEFORE_READY')
    def test_s1_query_p95_host_timed_or_mixed_timer_fails(self):
        samples,ready=s1_samples()
        self.assertEqual(self.judge(samples,ready,timer=S1_HOST)['reason'],'CLOCK_SOURCE')
        # Every sample timed by the host itself and declared so: consistent, still never the outer clock.
        samples,ready=s1_samples()
        for s in samples:s['timer']=dict(S1_HOST)
        self.assertEqual(self.judge(samples,ready,timer=S1_HOST)['reason'],'CLOCK_SOURCE')
        samples,ready=s1_samples();samples[3]['timer']={'pid':4242,'start_time':778}
        self.assertEqual(self.judge(samples,ready)['reason'],'CLOCK_SOURCE')
        samples,ready=s1_samples();samples[3]['clock']='outer_pty'
        self.assertEqual(self.judge(samples,ready)['reason'],'CLOCK_SOURCE')
        self.assertEqual(self.judge(samples,ready,timer=None)['reason'],'CLOCK_SOURCE')
    def test_s1_query_p95_non_200_sample_fails(self):
        samples,ready=s1_samples();samples[150]['status']=503
        self.assertEqual(self.judge(samples,ready)['reason'],'QUERY_STATUS')
    def test_s1_query_p95_truncated_probe_never_passes(self):
        samples,ready=s1_samples()
        for flag in (True,None,'TRUNCATED'):
            self.assertEqual(self.judge(samples,ready,truncated=flag)['reason'],'PROBE_TRUNCATED',flag)

def s1_chains():
    """One chain per filter and limit, followed to next_cursor null, and the authoritative seqs (clause (4))."""
    chains,reference=[],{}
    for f,target,total in (('run','run-1',230),('iteration','run-1/iteration/2',150),('attempt','att-1',120)):
        seqs=list(range(1000,1000+3*total,3))
        for limit in (100,500):
            pages=[];n=0
            while True:
                part=seqs[n:n+limit];n+=limit
                last=n>=len(seqs)
                pages.append({'status':200,'seqs':part,'bytes':300*len(part)+40,'watermark':1000031,
                              'next_cursor':None if last else f'c{n}'})
                if last:break
            chains.append({'filter':f,'limit':limit,'target':target,'pages':pages,
                           'replay':{'status':200,'seqs':list(pages[-1]['seqs']),'watermark':1000031,'next_cursor':None}})
            reference[f'{f}:{target}:1000031']=list(seqs)
    errors=[{'route':r,'case':c,'status':s,'code':k} for (r,c),(s,k) in (
        (('project','limit0'),(400,'QUERY_INVALID')),(('project','limit501'),(400,'QUERY_INVALID')),
        (('run','limit0'),(404,'BAD_REQUEST')),(('run','limit501'),(404,'BAD_REQUEST')),
        (('run','unknown_run'),(404,'RUN_NOT_FOUND')),(('inputs','unknown_run'),(404,'RUN_NOT_FOUND')))]
    inputs=[{'run_id':f'run-{i}','status':200,'items':[],'next_cursor':None,'watermark':1000031,'run_watermark':1000031}
            for i in range(100)]
    return chains,reference,errors,inputs

S1_RUNS=[f'run-{i}' for i in range(100)]   # the fixture Runs of the manifest's readback (s1_chains' input pages)

class T10S1Paging(unittest.TestCase):
    """Clause (4), paging: <= limit, <= 256 KiB, H fixed, seq complete against the reference, error codes, inputs."""
    def judge(self,chains,reference,errors,inputs,truncated=False,runs=S1_RUNS):
        import scale_judge
        return scale_judge.paging_clause(chains,reference,errors,inputs,truncated,runs)
    def test_s1_paging_passes_a_complete_chain_set(self):
        got=self.judge(*s1_chains())
        self.assertEqual(got['status'],'PASS',got)
        self.assertEqual(self.judge(*s1_chains(),truncated=True)['reason'],'PROBE_TRUNCATED')
    def test_s1_paging_limit_plus_one_items_fails(self):
        chains,ref,errors,inputs=s1_chains();page=chains[0]['pages'][0]
        page['seqs'].append(page['seqs'][-1]+1);ref['run:run-1:1000031'].insert(100,page['seqs'][-1])
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_LIMIT')
    def test_s1_paging_duplicate_seq_at_a_page_boundary_fails(self):
        chains,ref,errors,inputs=s1_chains();pages=chains[0]['pages']
        pages[1]['seqs'].insert(0,pages[0]['seqs'][-1]);pages[1]['seqs'].pop()
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_ORDER')
    def test_s1_paging_gap_against_the_reference_fails(self):
        chains,ref,errors,inputs=s1_chains();ref['iteration:run-1/iteration/2:1000031'].insert(5,1004)
        got=self.judge(chains,ref,errors,inputs)
        self.assertEqual((got['reason'],got['missing']),('PAGING_INCOMPLETE',[1004]))
        chains,ref,errors,inputs=s1_chains();del ref['attempt:att-1:1000031']
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_INCOMPLETE')
    def test_s1_paging_watermark_drift_fails(self):
        chains,ref,errors,inputs=s1_chains();chains[0]['pages'][2]['watermark']=1000032
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_WATERMARK')
    def test_s1_paging_last_page_with_a_cursor_fails(self):
        chains,ref,errors,inputs=s1_chains();chains[1]['pages'][-1]['next_cursor']='more'
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_LAST_PAGE')
        chains,ref,errors,inputs=s1_chains();chains[0]['pages'][0]['next_cursor']=None
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_LAST_PAGE')
        chains,ref,errors,inputs=s1_chains();chains[0]['replay']['seqs']=chains[0]['replay']['seqs'][:-1]
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_REPLAY')
    def test_s1_paging_body_over_256_kib_fails(self):
        chains,ref,errors,inputs=s1_chains();chains[3]['pages'][0]['bytes']=262145
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_BYTES')
        chains[3]['pages'][0]['bytes']=262144
        self.assertEqual(self.judge(chains,ref,errors,inputs)['status'],'PASS')
    def test_s1_paging_new_and_old_route_error_codes_are_not_swapped(self):
        chains,ref,errors,inputs=s1_chains()
        for e in errors:
            if e['case']=='limit0':e.update(status=400 if e['route']=='run' else 404,code='QUERY_INVALID' if e['route']=='run' else 'BAD_REQUEST')
        got=self.judge(chains,ref,errors,inputs)
        self.assertEqual((got['reason'],got['route'],got['case']),('PAGING_ERROR_CODE','project','limit0'))
        # Each route alone answering the other's code fails on that route; the literal codes pass.
        for route,status,code in (('project',404,'BAD_REQUEST'),('run',400,'QUERY_INVALID')):
            chains,ref,errors,inputs=s1_chains()
            for e in errors:
                if (e['route'],e['case'])==(route,'limit0'):e.update(status=status,code=code)
            got=self.judge(chains,ref,errors,inputs)
            self.assertEqual((got['reason'],got['route'],got['case']),('PAGING_ERROR_CODE',route,'limit0'))
        self.assertEqual(self.judge(*s1_chains())['status'],'PASS')
        chains,ref,errors,inputs=s1_chains();errors=[e for e in errors if e['case']!='unknown_run' or e['route']!='inputs']
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_ERROR_CODE')
        chains,ref,errors,inputs=s1_chains();chains=[c for c in chains if not (c['filter']=='attempt' and c['limit']==500)]
        self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_MISSING')
    def test_s1_paging_nonempty_inputs_page_fails(self):
        for change in ({'items':[{'input_id':'i'}]},{'next_cursor':'x'},{'watermark':1000030},{'status':503}):
            chains,ref,errors,inputs=s1_chains();inputs[42].update(change)
            self.assertEqual(self.judge(chains,ref,errors,inputs)['reason'],'PAGING_INPUTS',change)
        chains,ref,errors,_=s1_chains()
        self.assertEqual(self.judge(chains,ref,errors,[])['reason'],'PAGING_INPUTS')

S1_REGISTER={'TimelineRun':{'sql':'SELECT ...','indexes':['ui4_events_run_seq','INTEGER PRIMARY KEY'],
             'searches':['SEARCH i USING INDEX ui4_events_run_seq (generation=? AND run_id=? AND seq>? AND seq<?)',
                         'SEARCH e USING INTEGER PRIMARY KEY (rowid=?)']}}
# T10S1-R-205: every statement one timeline request runs (scale_judge.EXPLAIN_REQUIRED), each with its own index.
S1_STATEMENTS=('AttemptRun','AttemptSessionAfter','AttemptSessionBefore','AttemptSessionBound','AttemptTurn','DeliveredInputs',
               'DeliveredPayload','IterationRange','IterationRun','LegacyIterationRun','RunExists','ServingGeneration','TailKind',
               'TailReconcile','TailResumed','TimelineAttempt','TimelineIteration','TimelineRun','Watermark')
S1_REGISTER.update({s:{'sql':f'SELECT {s}','indexes':[f'ix_{s}'],'searches':[f'SEARCH t USING INDEX ix_{s} (k=?)']}
                    for s in S1_STATEMENTS if s!='TimelineRun'})

class T10S1Explain(unittest.TestCase):
    """Clause (4), EXPLAIN: each registered statement's plan on the stopped clone names its indexes, no SCAN."""
    def judge(self,plans,register=S1_REGISTER):
        import scale_judge
        return scale_judge.explain_clause(plans,register)
    def plans(self):
        plans={s:list(e['searches']) for s,e in S1_REGISTER.items()}
        plans['TimelineRun'].append('SEARCH r USING INDEX x (generation=?) LEFT-JOIN')
        return plans
    def test_s1_explain_named_index_passes(self):
        got=self.judge(self.plans())
        self.assertEqual(got['status'],'PASS',got)
    def test_s1_explain_a_scan_fails(self):
        for line in ('SCAN i','SCAN events','SCAN i USING INDEX ui4_events_run_seq','SCAN e'):
            plans=self.plans();plans['TimelineRun'].append(line)
            self.assertEqual(self.judge(plans)['reason'],'EXPLAIN_SCAN',line)
    def test_s1_explain_another_index_fails(self):
        plans=self.plans();plans['TimelineRun'][0]=plans['TimelineRun'][0].replace('ui4_events_run_seq','ui_events_effective_kind_h')
        self.assertEqual(self.judge(plans)['reason'],'EXPLAIN_INDEX')
        reg=dict(S1_REGISTER,TimelineRun=dict(S1_REGISTER['TimelineRun'],indexes=['ui4_events_attempt_seq']))
        self.assertEqual(self.judge(self.plans(),reg)['reason'],'EXPLAIN_INDEX')
    def test_s1_explain_missing_statement_fails(self):
        self.assertEqual(self.judge({})['reason'],'EXPLAIN_MISSING')
        self.assertEqual(self.judge({'TimelineRun':[]})['reason'],'EXPLAIN_MISSING')
        self.assertEqual(self.judge(self.plans(),{})['reason'],'OBSERVATION_INVALID')

class RangeRows(unittest.TestCase):
    """DC-T10-BUDGET3: the events of 23,000 seq ranges read by 24 statements, with the numbers one statement each gave."""

    def setUp(self):
        import sqlite3
        self.db = sqlite3.connect(':memory:')
        self.addCleanup(self.db.close)
        self.db.create_function('octet_length', 1, lambda s: None if s is None else len(s.encode()))
        self.db.execute('CREATE TABLE events(seq INTEGER PRIMARY KEY, event_id TEXT, kind TEXT, payload_json TEXT)')
        self.db.executemany('INSERT INTO events VALUES (?,?,?,?)', [
            (n, f'e{n}', ('adapter.item', 'run.created', 'adapter.item')[n % 3], 'é' * (n % 5)) for n in range(1, 61) if n % 7])
        self.said = []

    def q(self, sql):
        self.said.append(sql)
        return [list(r) for r in self.db.execute(sql).fetchall()]

    def by_hand(self, before, after):
        rows = [(n, len(i.encode()) + len(k.encode()) + len(p.encode()), k) for n, i, k, p in self.db.execute(
            'SELECT * FROM events ORDER BY seq') if before < n <= after]
        items = [size for _n, size, kind in rows if kind == 'adapter.item']
        return [before, after, len(rows), sum(r[1] for r in rows), len(items), sum(items),
                rows[0][0] if rows else None, rows[-1][0] if rows else None]

    def test_every_range_has_its_own_numbers_in_the_order_asked(self):
        import candidate_readback as cr
        from unittest import mock
        # Adjacent, overlapping, repeated, the whole, one event, none (6 to 7, past the end, end before begin).
        ranges = [(0, 0), (0, 5), (5, 20), (3, 9), (3, 9), (0, 60), (0, 1000), (58, 59), (6, 7), (100, 200), (9, 4), (20, 41)]
        want = [self.by_hand(*r) for r in ranges]
        self.assertEqual([w[2] for w in want], [0, 5, 13, 5, 5, 52, 52, 1, 0, 0, 0, 18])
        for many in (1, 5, 12, 1000):   # the seam of two statements anywhere, and one statement
            with self.subTest(ranges_at_once=many), mock.patch.object(cr, 'RANGES_AT_ONCE', many):
                self.said.clear()
                self.assertEqual(cr.range_rows(self.q, ranges, 1000), want)
                self.assertEqual(len(self.said), -(-len(ranges) // many))
        self.assertEqual(cr.range_rows(self.q, [], 1000), [])

    def test_no_range_goes_past_the_last_seq_of_the_fixture(self):
        import candidate_readback as cr
        # Events after the fixture's last seq are the candidate's own (T10BUD3-R-101).
        self.assertEqual(cr.range_rows(self.q, [('0', '60'), (20, 41), (50, 60)], 40),
                         [self.by_hand(0, 40), self.by_hand(20, 40), [50, 40, 0, 0, 0, 0, None, None]])

    def test_a_statement_fits_one_argument_and_a_missing_range_is_an_error(self):
        import candidate_readback as cr
        last = 2 ** 63 - 1   # the longest seq there is
        cr.range_rows(self.q, [(last - n - 1, last - n) for n in range(cr.RANGES_AT_ONCE + 1)], last)
        self.assertEqual(len(self.said), 2)
        self.assertLess(max(len(sql.encode()) for sql in self.said), 128 * 1024)   # MAX_ARG_STRLEN
        for spoil, said in ((lambda rows: rows[:-1], '2 rows for 3 ranges'),
                            (lambda rows: rows + rows[-1:], '4 rows for 3 ranges'),
                            (lambda rows: rows[::-1], r'row 0 of 3 ranges is \[2, '),
                            # T10BUD3-R-100: a row that is none, too short, too long, without a count or with a text.
                            (lambda rows: [[]] + rows[1:], r'row 0 of 3 ranges is \[\]'),
                            (lambda rows: rows[:2] + [None], 'row 2 of 3 ranges is None'),
                            (lambda rows: rows[:1] + [rows[1][:6]] + rows[2:], 'row 1 of 3 ranges is'),
                            (lambda rows: rows[:1] + [rows[1] + [0]] + rows[2:], 'row 1 of 3 ranges is'),
                            (lambda rows: rows[:2] + [rows[2][:3] + [None] + rows[2][4:]], 'row 2 of 3 ranges is'),
                            (lambda rows: rows[:2] + [rows[2][:6] + ['41']], 'row 2 of 3 ranges is')):
            with self.subTest(said=said), self.assertRaisesRegex(cr.ReadbackError, said):
                cr.range_rows(lambda sql: spoil(self.q(sql)), [(0, 5), (5, 20), (20, 41)], 60)


class T10S1ReadbackExclusion(unittest.TestCase):
    """candidate_readback with the release probe's control Runs (exact recorded ids): their Run-owned rows counted apart,
    every other change still failing, an Attempt of theirs still not quiescent; with none, today's statements and
    results. Synthetic stores of OutboxInvariants; the helper's select stood in by CloneProject's read-only script."""
    UI=("CREATE TABLE ui_index_generations(generation INTEGER PRIMARY KEY,indexed_through INTEGER,target_watermark INTEGER,"
        "index_ready INTEGER,active INTEGER);"
        "CREATE TABLE ui_event_index(generation INTEGER,seq INTEGER,run_id TEXT,kind TEXT);"
        "CREATE TABLE ui_pending_runs(generation INTEGER,source_seq INTEGER,run_id TEXT);"
        "CREATE TABLE ui_task_heads(generation INTEGER,task_id TEXT,run_id TEXT,state TEXT);"
        "CREATE TABLE ui_object_metadata(object_sha256 TEXT,bytes INTEGER);")
    NOTICE=OutboxInvariants.NOTICE;write=OutboxInvariants.write;settle=OutboxInvariants.settle
    def store(self):
        import sqlite3
        helper,project,db,readback=OutboxInvariants.store(self)
        c=sqlite3.connect(db);c.executescript(self.UI)
        c.execute('INSERT INTO ui_index_generations VALUES (1,4,4,1,1)')
        c.executemany('INSERT INTO ui_event_index VALUES (1,?,?,?)',[(s,'R','k') for s in range(1,5)])
        c.execute("INSERT INTO ui_task_heads VALUES (1,'T1','R','FAILED')")
        c.commit();c.close()
        return helper,project,db,readback
    def control(self,db,run='CTL',seq=5):
        """What the probe's StartRun/PauseRun/CancelRun leave of one control Run after H (no Attempt)."""
        sql=[f"INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES ('{run}','p-fixture','CANCELLED','BUILD','t')"]
        for n,kind in enumerate(('run.created','run.pause_requested','run.cancelled')):
            sql.append(f"INSERT INTO events(seq,project_id,event_id,run_id,kind,payload_json,created_at) VALUES "
                       f"({seq+n},'p-fixture','{run}/e{n}','{run}','{kind}','{{}}','t')")
        for kind in ('StartRun','PauseRun','CancelRun'):
            sql.append(f"INSERT INTO commands(command_id,run_id,idempotency_key,kind,payload_json,payload_sha256,"
                       f"expected_revision,accepted_at) VALUES ('{run}-{kind}','{run}','{run}-{kind}','{kind}','{{}}',"
                       f"'{'0'*64}',0,'t')")
        sql.append(f"INSERT INTO outbox(message_id,event_seq,run_id,recipient_role,role_epoch,payload_json,state) "
                   f"VALUES ('{run}/notice',{seq},'{run}','runtime',1,'{{}}','ACKED')")
        sql.append(f"INSERT INTO receipts(consumer,message_id,applied_at,result_json) VALUES ('runner','{run}/notice','t','{{}}')")
        sql+= [f"INSERT INTO ui_event_index VALUES (1,{seq+n},'{run}','k')" for n in range(3)]
        sql+= [f"INSERT INTO ui_pending_runs VALUES (1,{seq},'{run}')",f"UPDATE ui_index_generations SET indexed_through={seq+2},target_watermark={seq+2}"]
        self.write(db,*sql)
    def run_all(self,helper,project,db,readback,before,**kw):
        import candidate_readback
        from unittest import mock
        seen=[];real=candidate_readback.select
        def spy(h,d,sql,*a,**k):
            seen.append(sql);return real(h,d,sql,*a,**k)
        with mock.patch.object(candidate_readback,'select',spy):
            inv=candidate_readback.invariants(helper,db,project/'.hoh/objects',readback,None,mode='--readonly',before=before,**kw)
            ix=candidate_readback.index_digest(helper,db,readback['max_seq'],mode='--readonly',**kw)
        return inv,ix,seen
    def test_s1_empty_exclusion_is_byte_identical_to_today(self):
        import candidate_readback
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db)
        self.control(db)
        today=self.run_all(helper,project,db,readback,before)
        empty=self.run_all(helper,project,db,readback,before,control_runs=frozenset())
        self.assertEqual(json.dumps(today,sort_keys=True,default=str),json.dumps(empty,sort_keys=True,default=str))
        (bad,facts),ix,sql=empty
        self.assertNotIn('control',facts);self.assertNotIn('control_rows',ix)
        self.assertFalse([s for s in sql if 'NOT IN' in s or "'CTL'" in s],sql)
        # Today's verdict on the same store: the control Run's rows fail it.
        self.assertIn(('BACKFILL_INVARIANT','runs_by_state.CANCELLED'),[(b['code'],b['field']) for b in bad])
        self.assertIn('outbox.new.CTL/notice',[b['field'] for b in bad])
    def test_s1_control_run_rows_are_listed_apart_and_judged_equal_digests(self):
        import candidate_readback
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db)
        plain=candidate_readback.index_digest(helper,db,readback['max_seq'],mode='--readonly')
        self.control(db)
        (bad,facts),ix,_sql=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        self.assertEqual(bad,[])
        self.assertEqual(facts['control'],{'runs':['CTL'],'events_by_kind':{'run.cancelled':1,'run.created':1,'run.pause_requested':1},
            'rows':{'runs':1,'tasks':0,'candidates':0,'independent_reports':0,'iterations':0,'commands':3,'outbox':1,
                    'receipts':1,'events':3},'outbox':['CTL/notice'],'objects':[]})
        self.assertEqual(facts['events_after_upgrade_by_kind'],{'run.cancelled':1,'run.created':1,'run.pause_requested':1})
        self.assertEqual(ix['control_rows'],{'ui_event_index':3,'ui_pending_runs':1,'ui_task_heads':0,'ui_object_metadata':0})
        self.assertEqual({k:v for k,v in ix.items() if k not in ('control_rows','active')},
                         {k:v for k,v in plain.items() if k!='active'})
    def test_s1_a_non_control_run_change_still_fails(self):
        import candidate_readback
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db)
        self.control(db);self.control(db,run='OTHER',seq=8)
        (bad,facts),ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        fields=[(b['code'],b['field']) for b in bad]
        self.assertIn(('BACKFILL_INVARIANT','runs_by_state.CANCELLED'),fields)
        self.assertIn(('BACKFILL_INVARIANT','outbox.new.OTHER/notice'),fields)
        self.assertIn(('BACKFILL_INVARIANT','receipts.new.runner/OTHER/notice'),fields)
        self.assertEqual(facts['control']['runs'],['CTL'])
        self.assertEqual(ix['control_rows']['ui_event_index'],3)
        # A fixture Run's own row changed is never hidden by a control Run.
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db);self.control(db)
        self.write(db,"UPDATE runs SET state='CANCELLED' WHERE run_id='R'")
        (bad,_f),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        self.assertIn('runs_by_state.FAILED',[b['field'] for b in bad])
    def test_s1_control_run_attempt_still_fails_quiescence(self):
        import candidate_readback
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db);self.control(db)
        self.write(db,
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES ('S','p-fixture','"+'0'*64+"',1)",
            "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES ('CT','CTL','S','RUNNING','developer',1,5)",
            "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES ('CA','CT','RUNNING',1,1,1)",
            "INSERT INTO events(seq,project_id,event_id,run_id,kind,payload_json,created_at) VALUES (9,'p-fixture','CTL/a','CTL','attempt.created','{}','t')")
        (bad,facts),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        quiet=[(b['code'],b['field']) for b in bad if b['code']=='FIXTURE_NOT_QUIESCENT']
        self.assertIn(('FIXTURE_NOT_QUIESCENT','attempts'),quiet)
        self.assertIn(('FIXTURE_NOT_QUIESCENT','events_after_upgrade'),quiet)
        self.assertIn(('FIXTURE_NOT_QUIESCENT','attempts_by_state.RUNNING'),quiet)
        self.assertEqual(facts['control']['rows']['tasks'],1)
    def test_s1_control_ids_are_exact_literals(self):
        import candidate_readback
        self.assertEqual(candidate_readback.sql_ids({"b","a'x"}),"'a''x', 'b'")
        for bad in ({''},{None},set()):
            with self.assertRaises(ValueError):candidate_readback.sql_ids(bad)

class S1FakeHost:
    """A stand-in for the release host's HTTP API (synthetic events; no product host): getRun with its index status,
    the run commands, both timeline routes and the inputs route, with CR-044's 503 while rebuilding. Pages hold at most
    PAGE items (a continuation cursor like the product's window), every request logged in order."""
    PAGE=4
    def __init__(self,case,ready_after=None,fail=False,delay=0.0):
        import http.server,threading,urllib.parse
        self.events=[];self.rebuilding=True;self.ready_after=ready_after;self.fail=fail;self.delay=delay
        self.log=[];self.control={};self.getruns=0;self.watermark=0;self.settle_after=1
        # M4-T10 S1 fix round 1 knobs, off by default: a delay of the control Run's getRun while its pause settles, paths
        # answered by a dropped connection, and a PauseRun that is always STALE.
        self.settle_delay=0.0;self.drop=set();self.always_stale=False;self.arrivals=[]
        seq=0
        for r in range(1,7):
            run=f'run-{r}'
            for n in (1,2):
                for k in range(5):
                    seq+=1;self.events.append((seq,run,'adapter.item',{'attempt_id':f'{run}/a{n}'} if k<3 else {}))
                seq+=1;self.events.append((seq,run,'iteration.completed',{'iteration':n}))
            seq+=1;self.events.append((seq,run,'run.failed',{}))
        self.watermark=seq
        host=self
        class H(http.server.BaseHTTPRequestHandler):
            def log_message(self,*a):pass
            def reply(self,status,body):
                data=json.dumps(body).encode();self.send_response(status)
                self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)))
                self.end_headers();self.wfile.write(data)
            def do_POST(self):
                body=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                host.log.append(('POST',body['kind']))
                if host.fail:return self.reply(500,{'code':'INTERNAL'})
                if body['kind']=='StartRun':
                    host.control['ctl-1']={'state':'CREATED','revision':0}
                    return self.reply(202,{'run_id':'ctl-1','command_id':body['command_id']})
                host.arrivals.append((time.monotonic(),'POST',body['kind']))
                run=host.control[body['run_id']]
                if body['kind']=='PauseRun' and host.always_stale:
                    run['revision']+=1;return self.reply(409,{'code':'STALE_REVISION'})
                if body['kind']=='PauseRun' and body['command_id'].endswith('-0'):
                    run['revision']+=1   # the runtime moved the Run meanwhile: one STALE_REVISION, then a 202
                if body['expected_revision']!=run['revision']:
                    return self.reply(409,{'code':'STALE_REVISION'})
                run['state']={'PauseRun':'PAUSE_REQUESTED','CancelRun':'CANCELLED'}[body['kind']];run['revision']+=1
                self.reply(202,{'command_id':body['command_id']})
            def do_GET(self):
                time.sleep(host.delay)
                url=urllib.parse.urlsplit(self.path);q=dict(urllib.parse.parse_qsl(url.query))
                parts=[urllib.parse.unquote(p) for p in url.path.split('/')]
                host.log.append(('GET',url.path,dict(q)))
                if host.fail:return self.reply(500,{'code':'INTERNAL'})
                if url.path in host.drop:
                    self.close_connection=True;return
                if len(parts)==4 and host.control.get(parts[3],{}).get('state')=='PAUSE_REQUESTED':time.sleep(host.settle_delay)
                known={e[1] for e in host.events}|set(host.control)
                busy={'code':'DB_BUSY','details':{'reason':'index_rebuilding'}}
                if len(parts)==4 and parts[2]=='runs':
                    run=parts[3]
                    if run not in known:return self.reply(404,{'code':'RUN_NOT_FOUND'})
                    host.getruns+=1
                    if host.ready_after is not None and host.getruns>host.ready_after:host.rebuilding=False
                    status=({'state':'rebuilding','generation':None,'indexed_through':None} if host.rebuilding else
                            {'state':'ready','generation':1,'indexed_through':host.watermark})
                    ctl=host.control.get(run,{'state':'FAILED','revision':7})
                    if ctl['state']=='PAUSE_REQUESTED' and host.settle_after is not None:
                        host.settle_after-=1
                        if host.settle_after<0:ctl.update(state='PAUSED',revision=ctl['revision']+1)
                    return self.reply(200,{'run_id':run,'state':ctl['state'],'revision':ctl['revision'],
                                           'watermark':host.watermark,'projection':{'ui':{'index_status':status}}})
                route='project' if parts[1:3]==['v1','timeline'] else 'inputs' if parts[-1]=='inputs' else 'run'
                run=None if route=='project' else parts[3]
                if run is not None and run not in known:return self.reply(404,{'code':'RUN_NOT_FOUND'})
                limit=int(q.get('limit','100'))
                if not 1<=limit<=500:
                    return self.reply(400,{'code':'QUERY_INVALID'}) if route=='project' else self.reply(404,{'code':'BAD_REQUEST'})
                if host.rebuilding:return self.reply(503,busy)
                mark=int(q.get('watermark',host.watermark))
                if route=='inputs':return self.reply(200,{'items':[],'next_cursor':None,'watermark':mark})
                after=int(q.get('cursor','0'))
                closes={}
                for s,r,k,p in host.events:
                    if k=='iteration.completed':closes.setdefault(r,[]).append(s)
                def iteration(s,r):
                    done=[c for c in closes.get(r,[]) if c<s]
                    return f'{r}/iteration/{len(done)+1}'
                rows=[e for e in host.events if e[0]>after and e[0]<=mark and (run is None or e[1]==run)
                      and ('iteration_id' not in q or iteration(e[0],e[1])==q['iteration_id'])
                      and ('attempt_id' not in q or e[3].get('attempt_id')==q['attempt_id'])]
                page=rows[:min(limit,host.PAGE)]
                more=len(rows)>len(page)
                self.reply(200,{'items':[{'seq':s,'kind':k} for s,_r,k,_p in page],
                                'next_cursor':str(page[-1][0]) if more else None,'watermark':mark})
        self.server=http.server.ThreadingHTTPServer(('127.0.0.1',0),H);self.server.daemon_threads=True
        self.thread=threading.Thread(target=self.server.serve_forever,daemon=True);self.thread.start()
        case.addCleanup(self.close)
        self.host={'port':self.server.server_address[1],'token':'t'}
    def close(self):
        self.server.shutdown();self.server.server_close();self.thread.join(5)
    def readback(self):
        its=[];atts=[]
        for r in sorted({e[1] for e in self.events}):
            closes=[s for s,rr,k,_p in self.events if rr==r and k=='iteration.completed']
            for n,c in enumerate(closes,1):
                its.append([r,n,f'CAND-{r}-{n}','repair',c-5,c,f'{r}/iteration/{n}'])
                atts.append([f'{r}/a{n}','developer',r,'SETTLED',3,0,c-5,c-3,None,None,None])
        runs=sorted({e[1] for e in self.events})
        return {'iterations':its,'fixture_attempts':atts,'max_seq':self.watermark,'runs_by_state':{'FAILED':len(runs)}}
    def store(self,case):
        """The stopped clone as the probe's helper reads it: the same events, the control Run and its commands, the
        registered attempts (sqlite3 file; the helper's select stood in by the test)."""
        import sqlite3
        db=tmpdir(case)/'state.db';c=sqlite3.connect(db)
        c.executescript("CREATE TABLE events(seq INTEGER PRIMARY KEY,run_id TEXT,kind TEXT,payload_json TEXT);"
                        "CREATE TABLE runs(run_id TEXT PRIMARY KEY,state TEXT);"
                        "CREATE TABLE commands(command_id TEXT PRIMARY KEY,run_id TEXT,kind TEXT,accepted_at TEXT);"
                        "CREATE TABLE tasks(task_id TEXT PRIMARY KEY,run_id TEXT);"
                        "CREATE TABLE attempts(attempt_id TEXT PRIMARY KEY,task_id TEXT,session_id TEXT);"
                        "CREATE TABLE leases(kind TEXT PRIMARY KEY,attempt_id TEXT);")
        c.executemany('INSERT INTO events VALUES (?,?,?,?)',[(s,r,k,json.dumps(p)) for s,r,k,p in self.events])
        for a in self.readback()['fixture_attempts']:
            c.execute('INSERT INTO tasks VALUES (?,?)',(a[0]+'/t',a[2]));c.execute('INSERT INTO attempts VALUES (?,?,?)',(a[0],a[0]+'/t','s'))
        c.execute("INSERT INTO runs VALUES ('ctl-1','CANCELLED')")
        c.executemany("INSERT INTO runs VALUES (?,'FAILED')",[(r,) for r in sorted({e[1] for e in self.events})])
        c.executemany("INSERT INTO commands VALUES (?,'ctl-1',?,?)",[('m4-scale-StartRun','StartRun','1'),
            ('m4-scale-PauseRun-1','PauseRun','2'),('m4-scale-CancelRun-0','CancelRun','3')])
        # M4-T10 S1 fix round 2 (T10S1-R-302): the control Run's cancel.workspace event, as the product writes it with
        # CANCELLED in one transaction (REQ-043); its record is the no-work-tree one.
        c.execute('INSERT INTO events VALUES (?,?,?,?)',(self.watermark+1,'ctl-1','cancel.workspace',json.dumps(S1_RECORD)))
        c.commit();c.close()
        return db

def s1_stats_tool(case,fake):
    """A stand-in for `m4_measure stats` (S4 R3.9): each request read from its input asked of the fake host again, which
    answers the page; one payload decoded for an item, no full scan."""
    tool=tmpdir(case)/'stats.py'
    tool.write_text("""import json,sys,urllib.parse,urllib.request
out=[]
for r in json.load(sys.stdin):
    run=urllib.parse.quote(r.pop('run_id'),safe='')
    with urllib.request.urlopen(f'http://127.0.0.1:%d/v1/runs/{run}/timeline?'+urllib.parse.urlencode(r),timeout=10) as got:
        page=json.load(got)
    out.append({'seqs':[i['seq'] for i in page['items']],'next_cursor':page['next_cursor'],'watermark':page['watermark'],
                'descriptors_decoded':len(page['items']),'fullscan_steps':0})
print(json.dumps(out))
"""%fake.host['port'])
    return [sys.executable,'-I',str(tool)]

class T10S1Probe(unittest.TestCase):
    """scale_probe.py, the release driver of clauses (3)-(5), against S1FakeHost (synthetic; no product host, no
    helper): only the release entry's normal clone gets a probe, its failures are recorded and never raised, queries
    start only after a ready getRun, its parts stop at their own bounds and record the truncation, and one scale
    subrecord binds its raw files."""
    REGISTER=dict({'TimelineRun':{'sql':'SELECT run','indexes':['ui4_events_run_seq'],
                                  'searches':['SEARCH i USING INDEX ui4_events_run_seq (generation=? AND run_id=? AND seq>? AND seq<?)']}},
                  **{s:{'sql':f'SELECT {s}','indexes':[f'ix_{s}'],'searches':[f'SEARCH t USING INDEX ix_{s} (k=?)']}
                     for s in S1_STATEMENTS if s!='TimelineRun'})
    def golden(self):
        p=tmpdir(self)/'timeline-register.json';p.write_text(json.dumps(self.REGISTER));return p
    def standin(self,script='exec sleep 60'):
        """A stand-in host process of this test (its own session, killed at cleanup): (pid, start time, boot id)."""
        import backfill
        proc=subprocess.Popen(['sh','-c',script],start_new_session=True,stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        def end():
            try:os.killpg(proc.pid,signal.SIGKILL)
            except ProcessLookupError:pass
            proc.wait(10)
        self.addCleanup(end)
        return (proc.pid,backfill.start_time(proc.pid),backfill.boot_id())
    def select(self,register):
        import sqlite3
        def fake(_helper,db,sql,_mode='--immutable',columns=False,timeout=None):
            if sql.startswith('EXPLAIN QUERY PLAN '):
                stmt=next(k for k,v in register.items() if v['sql']==sql[len('EXPLAIN QUERY PLAN '):])
                return [[n,0,0,line] for n,line in enumerate(register[stmt]['searches'])]
            c=sqlite3.connect(f'file:{db}?mode=ro',uri=True)
            try:return [list(r) for r in c.execute(sql)]
            finally:c.close()
        return fake
    def evidence(self):
        import collect
        from unittest import mock
        ev=tmpdir(self)
        env=mock.patch.dict(os.environ,{k:v for k,v in os.environ.items() if k not in ('HOH_M4_EXEC_ID','HOH_M4_LOCKS')},clear=True)
        env.start();self.addCleanup(env.stop)
        collect.begin(ev)
        return ev
    def probe(self,fake,end=None):
        """The normal clone's probe, its poller's directory and git's (empty) trace2 target as release_phase gives them
        (DC-T10S1-CHILDREN rule 1)."""
        import scale_probe
        from deadline import now
        p=scale_probe.Probe(end if end is not None else now()+1000,fake.readback(),golden=self.golden())
        work=tmpdir(self);trace=work/'hoh-m4-git-trace2.jsonl';trace.write_bytes(b'')
        p.observe(work/'scale',trace);p.stats=s1_stats_tool(self,fake)
        return p
    def record_gits(self,p):
        """M4-T10 S1 fix round 2 (T10S1-R-302): clause (3) passes only for a control Run that ended CANCELLED with its
        cancel workspace record, and the traced gits must then be exactly that record's reads (rule 3): once the window
        opened, git's trace2 target receives the store's record's reads (s1_trace2_writes; the stand-in host runs no
        git)."""
        s1_trace2_writes(p.trace2_path,[S1_RECORD],p.children['window']['realtime_ns'])
    def ledger(self):
        """The clone's ledger (backfill._subcase's `owner`): it owns the probe's poller; closed at cleanup."""
        import owned
        ledger=owned.Owned('t10s1-clone');self.addCleanup(ledger.close)
        return ledger
    def full_run(self,fake):
        import candidate_readback,scale_judge
        from unittest import mock
        p=self.probe(fake)
        with mock.patch.object(scale_judge,'QUERY_MIN_SAMPLES',5):
            p.rebuild(fake.host,self.standin(),None,self.ledger())
            self.record_gits(p)
            fake.rebuilding=False
            p.ready(fake.host,True)
            p.host_ended()
            with mock.patch.object(candidate_readback,'select',self.select(self.REGISTER)):
                p.stopped('no-helper',fake.store(self))
        return p
    def test_s1_probe_runs_only_on_the_normal_clone_of_the_release_entry(self):
        import backfill,collect,scale_probe,types
        from unittest import mock
        ev=BackfillRelease.evidence(self);seen={}
        fake=types.SimpleNamespace(Backfill=BackfillRelease.service())
        def sub(name,project,launch,**kw):
            seen[name]=kw.get('probe','absent')
            return {'clone':name,'status':'PASS','reason':None,'failures':[],'index':{'digest':'d'},'host_down':True,
                    'resources_ended':True}
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase',side_effect=sub):
            self.assertEqual(backfill.release_phase(ev,500,lambda t:None),1)
        self.assertIsInstance(seen['backfill-normal'],scale_probe.Probe)
        self.assertIsNone(seen['backfill-kill'])
        # The scale record lists the never-run probe's clauses as FAIL, and clauses (1) and (2) (R-108) as NOT_RUN
        # naming the source file not there yet; they fail the phase (S2D-R8, which ends Q11).
        scale=collect.read_bound(ev,ev/'m4/scale/record.json')['record']
        self.assertEqual({k:v['status'] for k,v in scale['clauses'].items()},
                         {'rebuild_control':'FAIL','query_p95':'FAIL','paging':'FAIL','decoded':'FAIL','explain':'FAIL',
                          'fixture':'NOT_RUN','backfill':'NOT_RUN'})
        self.assertEqual((scale['clauses']['fixture']['path'],scale['clauses']['backfill']['path']),
                         ('m4/fixture/listing-1.jsonl','m4/phases/backfill.json'))
        self.assertEqual(collect.read_bound(ev,ev/'m4/backfill/phase.json')['backfill_phase']['reason'],'RELEASE_CLAUSE')
    def test_s1_probe_records_and_never_raises_into_the_clone(self):
        import candidate_readback,scale_probe
        from deadline import now
        from unittest import mock
        fake=S1FakeHost(self,fail=True)
        p=self.probe(fake)
        with mock.patch.object(scale_probe,'PROBE_S',0.3):p.rebuild(fake.host,self.standin());p.ready(fake.host,True)
        self.assertEqual({e['status'] for e in p.sequence},{500})
        self.assertEqual(p.samples,[])
        # Missing manifest facts, a start time that is no number and a failing helper: recorded, never raised.
        broken=scale_probe.Probe(now()+1000,{},golden=self.golden())
        broken.rebuild(fake.host,(1,'not-a-number','b'));broken.ready(fake.host,True)
        def refuse(*a,**k):raise candidate_readback.ReadbackError('the helper refused')
        with mock.patch.object(candidate_readback,'select',refuse):broken.stopped('no-helper',Path('no.db'))
        self.assertEqual([f['part'] for f in broken.failures],['rebuild','ready','stopped'])
        self.assertIn('the helper refused',broken.failures[-1]['error'])
        self.assertEqual(broken.truncated,{'rebuild':False,'ready':False,'stopped':False})
        # An index that never got ready: no query at all.
        quiet=S1FakeHost(self);q=self.probe(quiet);q.ready(quiet.host,False)
        self.assertEqual(quiet.log,[]);self.assertEqual(q.failures[0]['part'],'ready')
    def test_s1_probe_samples_only_after_a_ready_getrun(self):
        import scale_judge
        from unittest import mock
        fake=S1FakeHost(self,ready_after=3);fake.rebuilding=True
        p=self.probe(fake)
        with mock.patch.object(scale_judge,'QUERY_MIN_SAMPLES',5):p.ready(fake.host,True)
        first=next(i for i,e in enumerate(fake.log) if e[0]=='GET' and e[1].endswith('/timeline'))
        self.assertEqual([e[1].count('/') for e in fake.log[:first]],[3]*first)   # getRuns only before it
        self.assertGreaterEqual(first,4)
        self.assertEqual(p.ready_getrun['index_status']['state'],'ready')
        self.assertTrue(all(s['start_ns']>=p.ready_getrun['end_ns'] for s in p.samples))
        self.assertEqual({(s['filter'],s['limit']) for s in p.samples},
                         {(f,n) for f in scale_judge.FILTERS for n in scale_judge.LIMITS})
        self.assertTrue(all(s['clock']=='outer_http' and s['timer']==p.timer for s in p.samples))
    def test_s1_probe_stops_at_its_own_deadline_and_records_truncation(self):
        import scale_probe
        from deadline import now
        from unittest import mock
        fake=S1FakeHost(self,delay=0.02);fake.rebuilding=False
        # Q15: never past the phase end minus the reserves, whatever PROBE_S says.
        end=now()+scale_probe.KILL_CLONE_RESERVE_S+scale_probe.NORMAL_READBACK_RESERVE_S+0.3
        p=self.probe(fake,end=end)
        self.assertLessEqual(p.bound('ready').end,end-(scale_probe.KILL_CLONE_RESERVE_S+scale_probe.NORMAL_READBACK_RESERVE_S)+1e-6)
        self.assertLessEqual(p.bound('stopped').end,end-scale_probe.KILL_CLONE_RESERVE_S+1e-6)
        started=now();p.ready(fake.host,True)
        self.assertLess(now()-started,0.3+2*0.02+1.0)
        self.assertTrue(p.truncated['ready'])
        # The PROBE_S cap on its own.
        with mock.patch.object(scale_probe,'PROBE_S',0.2):
            q=self.probe(fake);self.assertLessEqual(q.bound('ready').end,now()+0.2)
            started=now();q.ready(fake.host,True)
        self.assertLess(now()-started,0.2+1.0);self.assertTrue(q.truncated['ready'])
        raw=json.loads(json.dumps(q.raw()))
        raw['probe.json']['ran']={k:True for k in raw['probe.json']['ran']}
        got=scale_probe.clauses(raw)
        self.assertEqual((got['query_p95']['status'],got['query_p95']['reason']),('FAIL','PROBE_TRUNCATED'))
        self.assertEqual((got['paging']['status'],got['paging']['reason']),('FAIL','PROBE_TRUNCATED'))
    def test_s1_probe_writes_one_scale_subrecord_with_bound_raw_files(self):
        import collect,scale_judge,scale_probe
        from unittest import mock
        fake=S1FakeHost(self)
        p=self.full_run(fake)
        self.assertEqual(p.failures,[]);self.assertEqual(p.control,['ctl-1'])
        # T10S1-R-303 (RV-01): the real poller's facts record the poll gap (rule 5): above zero, below its stop wait.
        gap=p.children['poll']['largest_gap_ns']
        self.assertTrue(0<gap<int(scale_probe.POLLER_STOP_S*1e9),gap)
        ev=self.evidence()
        # T10S1-R-400: a REAL poller runs here, and a scheduling gap between two of its polls depends on the machine's
        # load: asserting the 50 ms bound (CHILD_GAP_MAX_NS) in this test would be a flake, not a check. The bound is
        # pinned without a patch by the synthetic facts of
        # T10S1Children.test_s1_children_an_invalid_observation_fails_as_such (a gap past it is OBSERVATION_INVALID,
        # the bound itself PASS) and by the unpatched runs on real hosts: the component's scale.children_gap
        # (crates/hoh-app/tests/m4_backfill/service.py) and the debug gate's children_accounted_for
        # (ui_queries::s1_control). The bound is not changed; under the patch the gap is still recorded and asserted.
        with mock.patch.object(scale_judge,'QUERY_MIN_SAMPLES',5),mock.patch.object(scale_judge,'CHILD_GAP_MAX_NS',10**12):
            scale_probe.finish(ev,p)
        rec=collect.read_subcases(ev)['scale']
        self.assertEqual(sorted(Path(f['path']).name for f in rec['files']),sorted(scale_probe.RAW))
        self.assertEqual((rec['record']['gate'],rec['record']['mode']),(False,'component'))
        self.assertEqual({k:(v['status'],v.get('reason')) for k,v in rec['record']['clauses'].items()},
                         dict({k:('PASS',None) for k in ('rebuild_control','query_p95','paging','decoded','explain')},
                              fixture=('NOT_RUN','SOURCE_MISSING'),backfill=('NOT_RUN','SOURCE_MISSING')),rec['record']['clauses'])
        self.assertEqual(rec['record']['control_runs'],['ctl-1'])
        # The reference is the events table's (Q9), never the pages: iteration 2 of run-1 is the events after its first close.
        ref=json.loads((ev/'m4/scale/reference-seqs.json').read_text())
        self.assertEqual(ref[f'iteration:run-1/iteration/2:{fake.watermark}'],[7,8,9,10,11,12])
        with self.assertRaises(collect.CollectError):scale_probe.finish(ev,p)

    def test_s1_probe_cancels_at_the_revision_read_after_the_pause_settled(self):
        # Lead ruling G2: Pause meets one STALE_REVISION and is sent again at the revision a getRun read; Cancel goes
        # out only once a getRun shows PAUSED, at that read's revision.
        fake=S1FakeHost(self);fake.settle_after=2
        p=self.probe(fake);p.rebuild(fake.host,self.standin(),None,self.ledger());p.host_ended()
        ops=[(e['op'],e['status'],e['state'],e['revision'],e['expected_revision']) for e in p.sequence if e['run_id']=='ctl-1']
        self.assertEqual(ops,[('StartRun',202,None,None,0),('getRun',200,'CREATED',0,None),('PauseRun',409,None,None,0),
                              ('getRun',200,'CREATED',1,None),('PauseRun',202,None,None,1),
                              ('getRun',200,'PAUSE_REQUESTED',2,None),('getRun',200,'PAUSE_REQUESTED',2,None),
                              ('getRun',200,'PAUSED',3,None),('CancelRun',202,None,None,3)],ops)
        self.assertEqual(p.failures,[])
        # A pause that never settles within SETTLE_S: Cancel is still sent (at the last read) and the clause says so.
        import scale_judge,scale_probe
        from unittest import mock
        fake=S1FakeHost(self);fake.settle_after=None
        with mock.patch.object(scale_probe,'SETTLE_S',0.2):p=self.probe(fake);p.rebuild(fake.host,self.standin(),None,self.ledger())
        p.host_ended()
        got=scale_judge.rebuild_control_clause(p.sequence,{'run_id':'ctl-1','state':'CANCELLED','commands':[],
                                               'tasks':0,'attempts':0,'sessions':0,'leases':0},p.children)
        self.assertEqual(got['reason'],'CONTROL_CANCEL_UNSETTLED',got)
    def test_s1_probe_watches_the_host_children_and_a_foreign_one_fails_the_clause(self):
        # Lead ruling G1 (DC-T10S1-CHILDREN rule 2): a child of the host that is not a workspace git read (here
        # `sleep 30`, as an agent would be) still alive at the read before the stop fails clause (3), its command line
        # listed; the poller's facts name it.
        import scale_judge,scale_probe
        from unittest import mock
        fake=S1FakeHost(self)
        ident=self.standin('sleep 30 & wait')
        p=self.probe(fake);p.rebuild(fake.host,ident,None,self.ledger())
        fake.rebuilding=False
        p.ready(fake.host,False)
        p.host_ended()
        facts=p.children
        self.assertEqual((facts['poll']['source'],facts['poll']['host_at_first']),('children',True))
        self.assertGreater(facts['poll']['polls'],1)
        # T10S1-R-303 (RV-01): the real poller records the poll gap (rule 5): above zero, below its stop wait.
        self.assertTrue(0<facts['poll']['largest_gap_ns']<int(scale_probe.POLLER_STOP_S*1e9),facts['poll'])
        self.assertEqual([c['argvs'] for c in facts['poll']['procs']],[[['sleep','30']]],facts['poll'])
        self.assertEqual([c['cmdline'] for c in facts['prestop']['alive']],['sleep\x0030\x00'])
        # M4-T10 S1 fix round 2 (T10S1-R-302): the control Run ended CANCELLED with its workspace record (before this
        # round the record list was empty and still passed); the stand-in host runs no git, so nothing is traced: the
        # process alive at the stop fails the clause before any git is compared.
        persisted={'run_id':'ctl-1','state':'CANCELLED','commands':[['PauseRun','m4-scale-PauseRun-1'],
                   ['CancelRun','m4-scale-CancelRun-0']],'tasks':0,'attempts':0,'sessions':0,'leases':0,
                   'workspace_records':[S1_RECORD],'runs':7,'fixture_runs':6,'fixture_run_ids':[f'run-{r}' for r in range(1,7)]}
        # T10S1-R-400: a REAL poller runs here, and a scheduling gap between two of its polls depends on the machine's
        # load: asserting the 50 ms bound (CHILD_GAP_MAX_NS) would be a flake, not a check. The bound is pinned without
        # a patch by T10S1Children.test_s1_children_an_invalid_observation_fails_as_such (synthetic facts), by the
        # component's scale.children_gap and by the debug gate's children_accounted_for (unpatched, real hosts).
        with mock.patch.object(scale_judge,'CHILD_GAP_MAX_NS',10**12):
            got=scale_judge.rebuild_control_clause(p.sequence,persisted,facts)
        self.assertEqual((got['reason'],got['child']['cmdline']),('CONTROL_CHILD','sleep\x0030\x00'),got)
        # The same watch with no child at all passes clause (3): the traced gits are then exactly the record's reads
        # (T10S1-R-302: written to git's trace2 target once the window opened; the stand-in runs none itself).
        fake=S1FakeHost(self);q=self.probe(fake);q.rebuild(fake.host,self.standin(),None,self.ledger())
        self.record_gits(q)
        q.ready(fake.host,False);q.host_ended()
        self.assertTrue(0<q.children['poll']['largest_gap_ns']<int(scale_probe.POLLER_STOP_S*1e9),q.children['poll'])
        with mock.patch.object(scale_judge,'CHILD_GAP_MAX_NS',10**12):
            self.assertEqual(scale_judge.rebuild_control_clause(q.sequence,persisted,q.children)['status'],'PASS')
        # The raw files carry the watch.
        self.assertEqual(json.loads(json.dumps(q.raw()))['children.json']['poll']['procs'],[])
        self.assertIn('children.json',scale_probe.RAW)
    def test_s1_clone_record_keeps_the_index_ready_read_time(self):
        # Clause (2)'s resume clock needs the read time itself: index_ready_mono = t0_mono + index_ready_s.
        import backfill,types
        from unittest import mock
        project=tmpdir(self);(project/'.hoh').mkdir();ident=(99999999,'1',backfill.boot_id());clock=[100.0]
        def line(kind,t,ready):
            return (f'ui.backfill.{kind} host_pid={ident[0]} host_start_time={ident[1]} boot_id={ident[2]} generation=1 '
                    f'indexed_through={t} target_watermark=1000 index_ready={str(ready).lower()}\n')
        (project/'.hoh/host.log').write_text(line('begin',0,False)+line('progress',1000,True))
        def ready(*a,**k):
            clock[0]=101.0;return {'identity':ident,'host':{},'ready_mono':101.0}
        original=backfill.records_of
        def records(log):
            clock[0]=230.0;return original(log)
        launch=backfill.Launch(lambda ledger:types.SimpleNamespace(poll=lambda:0,result=lambda:(0,'')),
                               lambda pid:{'MainPID':str(pid)},lambda:{'exit':0})
        with mock.patch('time.monotonic',side_effect=lambda:clock[0]),\
             mock.patch.object(backfill,'wait_ready',side_effect=ready),\
             mock.patch.object(backfill,'records_of',side_effect=records):
            rec=backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,deadline=700)
        self.assertEqual((rec['index_ready_s'],rec['index_ready_mono'],rec['t0_mono']),(130.0,230.0,100.0))

class T10S1DeriveUnchanged(unittest.TestCase):
    """S4 requires the bound scale record. A component with four bare labels cannot supply it."""
    def evidence(self,scale=None):
        import collect
        ev=tmpdir(self);collect.begin(ev)
        debug,_release=S0DeriveUnchanged.inputs(self)
        (ev/'test-results.jsonl').write_text(''.join(json.dumps(r)+'\n' for r in debug))
        if scale is not None:
            raw=ev/'m4/scale/probe.json';raw.parent.mkdir(parents=True);raw.write_text('{}\n')
            clauses={k:{'status':scale,'reason':None if scale=='PASS' else 'PROBE_TRUNCATED'}
                     for k in ('rebuild_control','query_p95','paging','explain')}
            collect.subrecord(ev,'scale',{'gate':False,'mode':'component','clauses':clauses},[raw])
        return ev
    def rows(self,ev):
        import collect
        code=collect.derive_files(ev,lambda t:None)
        return code,(ev/'test-results.jsonl').read_text()
    def env(self,**extra):
        from unittest import mock
        keep={k:v for k,v in os.environ.items() if k not in ('HOH_M4_EXEC_ID','HOH_M4_LOCKS')}
        return mock.patch.dict(os.environ,dict(keep,**extra),clear=True)
    def test_s4_required_release_and_debug_for_the_t10_rows(self):
        import derive
        for t,debug in T10_DEBUG.items():
            self.assertEqual(derive.REQUIRED[t],dict(owner='M4-T10',debug=debug,release=T10_RELEASE[t]))
        # S0's baseline inputs are REQUIRED's: the same debug names.
        debug,_=S0DeriveUnchanged.inputs(self)
        self.assertEqual(sorted((r['test_id'],r['name']) for r in debug),
                         sorted((t,n) for t,q in derive.REQUIRED.items() for n in q['debug']))
    def test_s4_derive_files_cannot_promote_partial_scale_records(self):
        for extra in ({},{'HOH_M4_LOCKS':'set'}):
            with self.subTest(wrapped=bool(extra)),self.env(**extra):
                for status in (None,'PASS','FAIL'):
                    code,text=self.rows(self.evidence(status))
                    rows=[json.loads(l) for l in text.splitlines() if 'test_064_01_scale[' in l]
                    self.assertEqual(len(rows),5)
                    self.assertFalse(any(r['status']=='PASS' for r in rows))
                    if extra:
                        self.assertEqual(code,1)
                        self.assertEqual([r['status'] for r in rows],['FAIL']*5)
    def test_s4_a_scale_component_is_sealed_but_not_promoted(self):
        import collect
        with self.env():
            ev=self.evidence('PASS')
            _code,text=self.rows(ev)
            scale=[json.loads(l) for l in text.splitlines() if 'test_064_01_scale[' in l]
            self.assertEqual(len(scale),5)
            self.assertNotIn('PASS',[r['status'] for r in scale])
            merged=collect.collect(ev)
        self.assertEqual(merged['subcases']['scale']['record']['clauses']['paging']['status'],'PASS')
        self.assertEqual(json.loads((ev/'m4-measurements.json').read_text())['subcases']['scale']['subcase'],'scale')

# ---- M4-T10 S1 fix round 1: DC-T10S1-CHILDREN (T10S1-R-101/-102/-103/-105/-111/-200/-204), red first. ----
class T10S1Children(unittest.TestCase):
    """DC-T10S1-CHILDREN rules 2-5 (scale_judge.children_clause, synthetic facts): every git the host started in the
    window is in git's trace2 stream and the traced gits are exactly the reads of the persisted workspace records (each
    with its exit, none starting a child); every pid the poller saw in the window is one of them; earlier starts and
    processes are apart; an invalid observation is OBSERVATION_INVALID, never PASS."""
    def judge(self,children,records=None):
        import scale_judge
        seq,persisted,_=s1_rebuild_sequence()
        if records is not None:persisted['workspace_records']=records
        return scale_judge.children_clause(seq,'ctl-1',persisted,children)
    def reason(self,children,records=None):
        got=self.judge(children,records);return (got['status'],got.get('reason'))
    def test_s1_children_five_reads_of_one_record_each_matched_by_pid_pass(self):
        got=self.judge(s1_children())
        self.assertEqual(got['status'],'PASS',got)
        self.assertEqual([g['argv'] for g in got['gits']],[S1_GIT+r for r in S1_READS])
        self.assertEqual((len(got['seen']),got['largest_gap_ns'],got['polls']),(5,2_000_000,2000))
        self.assertIn('poll gap',got['limit'])
        # Seen between fork and exec (the host's argv), only as an ended child, or unreadable: matched by pid.
        for state in ({'own':True},{'empty':True},{'unreadable':True}):
            children=s1_children();children['poll']['procs'][0].update(argvs=[],**state)
            self.assertEqual(self.reason(children),('PASS',None),state)
    def test_s1_children_reads_follow_each_record_a_failed_git_ends_them(self):
        # Not a work tree (the release fixture's clones): HEAD unreadable, the diff against git's empty tree fails.
        record={'head':None,'head_tree':None,
                'error':f'git diff --binary --no-ext-diff --no-textconv {S1_EMPTY_TREE}: exit status: 129'}
        children=s1_children();children['trace2']['events']=children['trace2']['events'][:1];children['poll']['procs']=[]
        for i,tail in enumerate(S1_READS[:2]+[S1_READS[2][:-1]+[S1_EMPTY_TREE]]):s1_traced(children,0x720+i,i,tail)
        self.assertEqual(self.reason(children,[record]),('PASS',None))
        self.assertEqual(self.reason(s1_children(),[record]),('FAIL','CONTROL_CHILD'))   # five traced, three ran
        for bad in ({'head':None,'error':'git fetch: exit status: 1'},{'head':None,'error':'spawn failed'},
                    {'head':None,'error':'git rev-parse --verify HEAD: exit status: 128'},
                    {'head':'HEAD','diff_sha256':'d'},'record'):
            self.assertEqual(self.reason(s1_children(),[bad]),('FAIL','CONTROL_CHILD'),bad)
        seq,persisted,_=s1_rebuild_sequence()
        self.assertEqual(self.reason(s1_children(),persisted['workspace_records']*2),('FAIL','CONTROL_CHILD'))
        self.assertEqual(self.reason(s1_children(),[]),('FAIL','CONTROL_CHILD'))
    def test_s1_children_another_git_or_process_in_the_window_fails(self):
        children=s1_children();s1_traced(children,0x730,7,['fetch'])
        self.assertEqual(self.reason(children),('FAIL','CONTROL_CHILD'))
        children=s1_children();children['trace2']['events']=[e for e in children['trace2']['events']
                                                              if not e['sid'].endswith('P00000714')]
        self.assertEqual(self.reason(children),('FAIL','CONTROL_CHILD'))   # one read fewer
        children=s1_children();children['trace2']['events']=[e for e in children['trace2']['events']
                                                              if not (e['event']=='exit' and e['sid'].endswith('P00000712'))]
        got=self.judge(children);self.assertEqual((got['reason'],got['why']),('CONTROL_CHILD','a traced git has no exit'))
        children=s1_children();children['trace2']['events'].append({'event':'child_start','sid':
            '20261210T061200.000002Z-Hdeadbeef-P00000712','time':'2026-12-10T06:12:00.000500Z','child_id':0,'argv':['sh']})
        got=self.judge(children);self.assertEqual((got['reason'],got['why']),('CONTROL_CHILD','a traced git started a child'))
        for state in ({'argvs':[['codex','exec']]},{'own':True},{'empty':True},{'unreadable':True}):
            children=s1_children();s1_polled(children,999,**state)
            got=self.judge(children)
            self.assertEqual((got['reason'],got['child']['pid']),('CONTROL_CHILD',999),state)
        children=s1_children();children['prestop']['alive']=[{'pid':0x714,'start_time':'5000','cmdline':'git'}]
        self.assertEqual(self.reason(children),('FAIL','CONTROL_CHILD'))
    def test_s1_children_earlier_starts_and_processes_are_apart(self):
        children=s1_children();children['trace2']['events'].append({'event':'start','sid':
            '20261210T061159.000000Z-Hdeadbeef-P00000600','time':'2026-12-10T06:11:59.999999Z','argv':['git','fetch']})
        got=self.judge(children)
        self.assertEqual((got['status'],[a['argv'] for a in got['apart']]),('PASS',[['git','fetch']]),got)
        children=s1_children()   # a start in the window reading's own microsecond is in the window
        children['trace2']['events']+=[{'event':'start','sid':'20261210T061200.000000Z-Hdeadbeef-P00000601',
            'time':'2026-12-10T06:12:00.000000Z','argv':['git','fetch']},{'event':'exit','sid':
            '20261210T061200.000000Z-Hdeadbeef-P00000601','time':'2026-12-10T06:12:00.000001Z','code':0}]
        self.assertEqual(self.reason(children),('FAIL','CONTROL_CHILD'))
        children=s1_children();s1_polled(children,998,argvs=[['hoh','__wal-probe']],first_ns=10,last_ns=999_999_999)
        self.assertEqual(self.reason(children),('PASS',None))
        s1_polled(children,997,argvs=[['hoh','__wal-probe']],first_ns=10,last_ns=1_000_000_000)
        self.assertEqual(self.reason(children),('FAIL','CONTROL_CHILD'))
    def test_s1_children_an_invalid_observation_fails_as_such(self):
        import scale_judge
        cases={'the poller was killed past its bound':lambda c:c['poller'].update(rows=[{'kind':'scale-children','ended':True,'stop':{'exit':-9}}]),
               'the poller did not end':lambda c:c['poller'].update(rows=[{'kind':'scale-children','ended':None,'open':True}]),
               'no poller row':lambda c:c['poller'].update(rows=None),
               'the poll reported an error':lambda c:c['poll'].update(errors=['children: EIO'],error_count=1),
               'errors beyond the listed ones':lambda c:c['poll'].update(error_count=51),
               'the host not in the source at the first poll':lambda c:c['poll'].update(host_at_first=False),
               'the host not in the source before the stop':lambda c:c['prestop'].update(host_present=False),
               'the read before the stop failed':lambda c:c['prestop'].update(errors=['task: EIO']),
               'a gap past CHILD_GAP_MAX_S':lambda c:c['poll'].update(largest_gap_ns=scale_judge.CHILD_GAP_MAX_NS+1),
               'the first poll after the window opened':lambda c:c['poll'].update(first_ns=1_000_000_001),
               'the last poll before the host ended':lambda c:c['poll'].update(last_ns=2_999_999_999),
               'one poll':lambda c:c['poll'].update(polls=1),
               'no trace2 stream':lambda c:c['trace2'].update(events=[],errors=['FileNotFoundError: no such file']),
               'a trace2 line that does not parse':lambda c:c['trace2']['errors'].append('line 9: EOF'),
               'a trace2 start without a pid':lambda c:c['trace2']['events'].append({'event':'start','sid':'x',
                   'time':'2026-12-10T06:12:00.000700Z','argv':['git']}),
               'no window':lambda c:c.update(window={}),'no host end':lambda c:c.update(host_ended_ns=None),
               # git-config(1) trace2.destinationDebug: a target git cannot open silently disables tracing.
               'git wrote no trace2 event while a record names its reads':lambda c:c['trace2'].update(events=[])}
        for why,change in cases.items():
            children=s1_children();change(children)
            self.assertEqual(self.reason(children),('FAIL','OBSERVATION_INVALID'),why)
        self.assertEqual(scale_judge.CHILD_GAP_MAX_S,0.050)
        children=s1_children();children['poll']['largest_gap_ns']=scale_judge.CHILD_GAP_MAX_NS
        self.assertEqual(self.reason(children),('PASS',None))
        # The window opens before StartRun is sent: a StartRun sent before the window reading is no valid window.
        seq,persisted,_=s1_rebuild_sequence();seq[4]['start_ns']=999_999_999
        self.assertEqual(scale_judge.children_clause(seq,'ctl-1',persisted,s1_children())['reason'],'OBSERVATION_INVALID')

class T10S1ChildPoll(unittest.TestCase):
    """DC-T10S1-CHILDREN rules 1b and 5 on real processes (stand-in hosts; no product host): the poller is a process of
    its own (child_poll.py) the probe starts through the clone's ledger before StartRun and ends, with a bounded wait
    whose outcome is recorded, only once the host ended: a child the host starts after the rebuild part (after
    CancelRun's 202) is seen; each git the host runs is named by git's trace2 start and matched by pid."""
    REGISTER=T10S1Probe.REGISTER;golden=T10S1Probe.golden;standin=T10S1Probe.standin;probe=T10S1Probe.probe
    ledger=T10S1Probe.ledger
    def persisted(self,records):
        return {'run_id':'ctl-1','state':'CANCELLED','commands':[['PauseRun','m4-scale-PauseRun-1'],
                ['CancelRun','m4-scale-CancelRun-0']],'tasks':0,'attempts':0,'sessions':0,'leases':0,
                'workspace_records':records,'runs':7,'fixture_runs':6,'fixture_run_ids':[f'run-{r}' for r in range(1,7)]}
    def run_host(self,after):
        """A stand-in host that, once the rebuild part returned (a trigger file), runs a cancel workspace record's gits
        outside a work tree (as the release fixture's clones are: rev-parse x2, the diff that fails with 129) with git's
        trace2 target, then `after`; the probe's facts once the host ended."""
        fake=S1FakeHost(self);p=self.probe(fake)
        work=tmpdir(self);repo=work/'not-a-repo';repo.mkdir();trigger=work/'go';os.mkfifo(trigger)
        git=' '.join(S1_GIT)
        reads='; '.join(f'GIT_CEILING_DIRECTORIES={work} GIT_TRACE2_EVENT={p.trace2_path} {git} {" ".join(shlex.quote(a) for a in tail)} >/dev/null 2>&1'
                          for tail in (S1_READS[0],S1_READS[1]))
        # The host waits on a FIFO with builtins only: no child of its own before the trigger.
        script=(f'cd {repo} && read go < {trigger}; {reads}; '
                f'GIT_CEILING_DIRECTORIES={work} GIT_TRACE2_EVENT={p.trace2_path} {git} diff --binary --no-ext-diff '
                f'--no-textconv {S1_EMPTY_TREE} >/dev/null 2>&1; {after}exec sleep 60')
        p.rebuild(fake.host,self.standin(script),None,self.ledger())
        end=time.monotonic()+10
        while True:
            try:fd=os.open(trigger,os.O_WRONLY|os.O_NONBLOCK);break
            except OSError:
                if time.monotonic()>end:raise
                time.sleep(0.005)
        os.write(fd,b'go\n');os.close(fd)
        time.sleep(0.8)
        fake.rebuilding=False
        p.ready(fake.host,False)
        p.host_ended()
        return p
    RECORD={'head':None,'head_tree':None,'error':f'git diff --binary --no-ext-diff --no-textconv {S1_EMPTY_TREE}: exit status: 129'}
    def test_s1_poller_sees_a_child_started_after_the_rebuild_part_and_trace2_names_the_gits(self):
        import scale_judge
        from unittest import mock
        p=self.run_host('sleep 0.3; ')
        facts=p.children
        self.assertEqual([(r['kind'],r['ended'],r['stop']) for r in facts['poller']['rows']],[('scale-children',True,{'exit':0})])
        self.assertTrue(facts['poller']['ready'])
        self.assertEqual((facts['poll']['errors'],facts['poll']['host_at_first']),([],True))
        self.assertGreaterEqual(facts['poll']['last_ns'],facts['host_ended_ns'])
        self.assertIn(['sleep','0.3'],[a for c in facts['poll']['procs'] for a in c['argvs']])
        starts=[e for e in facts['trace2']['events'] if e['event']=='start']
        self.assertEqual([e['argv'] for e in starts],[S1_GIT+S1_READS[0],S1_GIT+S1_READS[1],S1_GIT+S1_READS[2][:-1]+[S1_EMPTY_TREE]])
        self.assertEqual([e['code'] for e in facts['trace2']['events'] if e['event']=='exit'],[128,128,129])
        # T10S1-R-400: a REAL poller runs here, and a scheduling gap between two of its polls depends on the machine's
        # load: asserting the 50 ms bound (CHILD_GAP_MAX_NS) would be a flake, not a check. The bound is pinned without
        # a patch by T10S1Children.test_s1_children_an_invalid_observation_fails_as_such (synthetic facts), by the
        # component's scale.children_gap and by the debug gate's children_accounted_for (unpatched, real hosts).
        # T10S1-R-303 (RV-01): under the patch the gap is still recorded and asserted: above zero, below the stop wait.
        import scale_probe
        self.assertTrue(0<facts['poll']['largest_gap_ns']<int(scale_probe.POLLER_STOP_S*1e9),facts['poll'])
        with mock.patch.object(scale_judge,'CHILD_GAP_MAX_NS',10**12):
            got=scale_judge.children_clause(p.sequence,'ctl-1',self.persisted([self.RECORD]),facts)
        self.assertEqual((got['reason'],got['child']['argvs']),('CONTROL_CHILD',[['sleep','0.3']]),got)
    def test_s1_poller_facts_of_the_record_gits_alone_pass(self):
        import scale_judge
        from unittest import mock
        p=self.run_host('')
        # T10S1-R-400: a REAL poller runs here, and a scheduling gap between two of its polls depends on the machine's
        # load: asserting the 50 ms bound (CHILD_GAP_MAX_NS) would be a flake, not a check. The bound is pinned without
        # a patch by T10S1Children.test_s1_children_an_invalid_observation_fails_as_such (synthetic facts), by the
        # component's scale.children_gap and by the debug gate's children_accounted_for (unpatched, real hosts).
        # T10S1-R-303 (RV-01): under the patch the gap is still recorded and asserted: above zero, below the stop wait.
        import scale_probe
        self.assertTrue(0<p.children['poll']['largest_gap_ns']<int(scale_probe.POLLER_STOP_S*1e9),p.children['poll'])
        with mock.patch.object(scale_judge,'CHILD_GAP_MAX_NS',10**12):
            got=scale_judge.children_clause(p.sequence,'ctl-1',self.persisted([self.RECORD]),p.children)
        self.assertEqual(got['status'],'PASS',got)
        self.assertEqual(len(got['gits']),3)
        self.assertTrue(all(s['pid'] in [g['pid'] for g in got['gits']] for s in got['seen']),got)
    def test_s1_poller_takes_a_last_poll_after_its_stop_was_asked(self):
        # child_poll.py: on SIGTERM one more poll, then its facts; the last poll is never before the stop request.
        import backfill
        for _ in range(5):
            work=tmpdir(self);out,ready=work/'out.json',work/'ready.json'
            host=self.standin('exec sleep 60')
            # M4-T10 S1 fix round 2 (T10S1-R-301): the last argument is the poller's starter, this test's process.
            proc=subprocess.Popen([sys.executable,'-I',str(PKG/'child_poll.py'),str(host[0]),str(host[1]),'',str(out),
                                   str(ready),str(os.getpid())],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL)
            self.addCleanup(lambda p=proc:(p.poll() is None and p.kill(),p.wait(10)))
            end=time.monotonic()+10
            while not ready.exists() and time.monotonic()<end:time.sleep(0.005)
            asked=time.monotonic_ns();proc.terminate();self.assertEqual(proc.wait(10),0)
            facts=json.loads(out.read_text())
            self.assertGreaterEqual(facts['last_ns'],asked,facts)
            self.assertEqual((facts['host_at_first'],facts['host_at_last'],facts['errors']),(True,True,[]))
            self.assertGreaterEqual(facts['polls'],2)
            self.assertEqual(facts['ended_by'],'stop',facts)   # the SIGTERM this test sent, its starter alive
    def test_s1_poller_marks_the_hosts_own_argv_and_never_records_it_as_a_childs(self):
        # Between fork and exec a child shows the host's command line: `own`, not an argv (here a child that never execs).
        import child_poll
        host=self.standin(f'exec {shlex.quote(sys.executable)} -I -c "import os,time\nif os.fork()==0: time.sleep(60)\nelse: time.sleep(60)"')
        end=time.monotonic()+10
        while not Path(f'/proc/{host[0]}/task/{host[0]}/children').read_text().split() and time.monotonic()<end:
            time.sleep(0.005)   # the host is python (exec'd) and forked: only now is its own command line python's
        poll=child_poll.Poll(host[0],host[1],'')
        while time.monotonic()<end:
            poll.once()
            if poll.procs:break
            time.sleep(0.01)
        (entry,)=poll.procs.values()
        self.assertEqual((entry['own'],entry['argvs'],entry['empty']),(True,[],False),entry)
        self.assertTrue(poll.host_at_first)
    def test_s1_poller_walks_every_cgroup_below_the_unit_and_proves_the_host_there(self):
        import child_poll
        from unittest import mock
        root=tmpdir(self);unit=root/'u.slice/hoh-host@x.service';(unit/'sub/deeper').mkdir(parents=True)
        start=child_poll.start_time(os.getpid())
        (unit/'cgroup.procs').write_text(f'{os.getpid()}\n');(unit/'sub/cgroup.procs').write_text('4242\n')
        (unit/'sub/deeper/cgroup.procs').write_text('4343\n4444\n')
        with mock.patch.object(child_poll,'CGROUP_ROOT',str(root)):
            errors=[];self.assertEqual(child_poll.source(os.getpid(),start,'/u.slice/hoh-host@x.service',errors),({4242,4343,4444},True))
            self.assertEqual(errors,[])
            # The host absent from the unit's cgroup (a wrong ControlGroup) is a fact the clause turns into
            # OBSERVATION_INVALID; an unreadable cgroup.procs is an error, a vanished one is not.
            errors=[];self.assertEqual(child_poll.source(os.getpid(),start,'/u.slice/hoh-host@x.service/sub',errors),({4242,4343,4444},False))
            errors=[];self.assertEqual(child_poll.source(os.getpid(),start,'/u.slice/missing',errors),(set(),False));self.assertEqual(errors,[])
            # T10S1-R-303 (RV-02): in cgroup mode the host is proven by its pid AND its start time: the right pid with
            # another start time is not the host (the clause turns that fact into OBSERVATION_INVALID).
            errors=[];self.assertEqual(child_poll.source(os.getpid(),'not-the-start','/u.slice/hoh-host@x.service',errors),
                                       ({4242,4343,4444},False));self.assertEqual(errors,[])
            (unit/'sub/deeper/cgroup.procs').unlink();(unit/'sub/deeper/cgroup.procs').mkdir()
            errors=[];child_poll.source(os.getpid(),start,'/u.slice/hoh-host@x.service',errors)
            self.assertEqual(len(errors),1,errors)
    def test_s1_poller_that_ignores_its_stop_is_killed_within_its_bound_and_judged_invalid(self):
        import scale_judge,scale_probe
        from unittest import mock
        stub=tmpdir(self)/'stubborn.py'
        stub.write_text('import json,signal,sys,time\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\n'
                        "open(sys.argv[5],'w').write('{}')\ntime.sleep(20)\n")
        fake=S1FakeHost(self);p=self.probe(fake)
        with mock.patch.object(scale_probe,'POLLER',stub),mock.patch.object(scale_probe,'POLLER_STOP_S',0.3):
            p.rebuild(fake.host,self.standin(),None,self.ledger())
            started=time.monotonic();p.host_ended();took=time.monotonic()-started
        self.assertLess(took,0.3*2+2.0)
        (row,)=p.children['poller']['rows']
        self.assertEqual((row['ended'],row['stop']['exit']),(True,-signal.SIGKILL),row)
        self.assertEqual(scale_judge.children_clause(p.sequence,'ctl-1',self.persisted([]),p.children)['reason'],
                         'OBSERVATION_INVALID')

    # ---- M4-T10 S1 fix round 2: the poller's lifetime (T10S1-R-301, -304) and its start (T10S1-R-303 RV-05, RV-06, RV-09). ----
    # A helper of the test that starts one poller naming itself the starter (child_poll.py's last argument), writes its
    # pid, then waits to be killed.
    STARTER=('import json,subprocess,sys,time\n'
             'py,poller,host,start,cgroup,out,ready,child=sys.argv[1:9]\n'
             'p=subprocess.Popen([py,"-I",poller,host,start,cgroup,out,ready,str(__import__("os").getpid())],'
             'stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)\n'
             'open(child,"w").write(json.dumps({"pid":p.pid}))\n'
             'time.sleep(120)\n')
    @staticmethod
    def ended(pid,start):
        """The process `pid` with the start time `start` ended: gone, a zombie (its new parent's to reap, X while it
        does), or its pid is another process's."""
        try:
            with open(f'/proc/{pid}/stat','rb') as f:stat=f.read()
        except OSError:
            return True
        fields=stat[stat.rindex(b')')+1:].split()
        return fields[0] in (b'Z',b'X') or fields[19].decode()!=start
    def end_poller(self,pid,start,out):
        """The cleanup of a poller this test's helper started: ended by its read identity (pid, start time) and its own
        command line (the out path of this test's directory), never by a name."""
        def end():
            if self.ended(pid,start):return
            try:cmdline=Path(f'/proc/{pid}/cmdline').read_bytes()
            except OSError:return
            if str(out).encode() not in cmdline:return   # not this test's poller: the pid is another process's
            try:os.kill(pid,signal.SIGTERM)
            except ProcessLookupError:return   # it ended after the checks above (FLK5152-R-101)
            end=time.monotonic()+10
            while not self.ended(pid,start) and time.monotonic()<end:time.sleep(0.005)
        self.addCleanup(end)
    def test_s1_poller_ends_with_its_starter_and_writes_its_facts(self):
        # T10S1-R-301: the poller ends with the process that started it. The starter is a helper of this test (its own
        # child, killed through its Popen handle: unreaped, so its pid cannot be another's); the poller it started must
        # then end by itself within a bound, through its SIGTERM path: one last poll, its facts written. Before the fix
        # it was a 1 kHz orphan (the cleanup ends such a leftover by its identity).
        host=self.standin('exec sleep 60')
        work=tmpdir(self);out,ready,child=work/'out.json',work/'ready.json',work/'child.json'
        starter=subprocess.Popen([sys.executable,'-I','-c',self.STARTER,sys.executable,str(PKG/'child_poll.py'),str(host[0]),
                                  str(host[1]),'',str(out),str(ready),str(child)],stdin=subprocess.DEVNULL,
                                 stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        self.addCleanup(lambda p=starter:(p.poll() is None and p.kill(),p.wait(10)))
        end=time.monotonic()+10
        while not ready.exists() and time.monotonic()<end:time.sleep(0.005)
        self.assertTrue(ready.exists(),'the poller reported no first poll')
        pid=json.loads(child.read_text())['pid'];start=child_poll.start_time(pid)
        self.end_poller(pid,start,out)
        starter.kill();starter.wait(10)
        began=time.monotonic();ended=False
        while time.monotonic()-began<5:
            if self.ended(pid,start):ended=True;break
            time.sleep(0.002)
        self.assertTrue(ended,f'the poller {pid} outlived its starter')
        self.assertLess(time.monotonic()-began,5)
        facts=json.loads(out.read_text())
        self.assertGreaterEqual(facts['polls'],2,facts)   # the first poll and the one after the signal
        self.assertEqual((facts['errors'],facts['host_at_first'],facts['ended_by']),([],True,'starter ended'),facts)
    def test_s1_poller_whose_starter_is_already_gone_polls_not(self):
        # T10S1-R-301: started with a starter that is not its parent (pid 1 here), the poller exits at once: no first
        # poll reported, facts without a poll, its end named.
        host=self.standin('exec sleep 60');work=tmpdir(self);out,ready=work/'out.json',work/'ready.json'
        proc=subprocess.Popen([sys.executable,'-I',str(PKG/'child_poll.py'),str(host[0]),str(host[1]),'',str(out),
                               str(ready),'1'],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        self.addCleanup(lambda p=proc:(p.poll() is None and p.kill(),p.wait(10)))
        self.assertEqual(proc.wait(10),0)
        self.assertFalse(ready.exists())
        facts=json.loads(out.read_text())
        self.assertEqual((facts['polls'],facts['first_ns'],facts['ended_by']),(0,None,'starter ended'),facts)
    def test_s1_a_crashed_pollers_stderr_is_kept_in_its_work_directory(self):
        # T10S1-R-304: the poller's stderr goes to a file of its work directory and its tail into the probe's facts: a
        # crash's reason stays readable beside the exit code of its ledger row.
        import scale_probe
        from unittest import mock
        stub=tmpdir(self)/'crash.py'
        stub.write_text('import sys\nsys.stderr.write("child-poll stub: boom\\n")\nsys.exit(3)\n')
        fake=S1FakeHost(self);p=self.probe(fake)
        with mock.patch.object(scale_probe,'POLLER',stub),mock.patch.object(scale_probe,'POLLER_READY_S',0.3):
            p.rebuild(fake.host,self.standin(),None,self.ledger());p.host_ended()
        (row,)=p.children['poller']['rows']
        self.assertEqual((row['ended'],row['stop']),(True,{'exit':3}),row)
        self.assertEqual((p.work/'child-poll.stderr').read_text(),'child-poll stub: boom\n')
        self.assertEqual(p.children['poller']['stderr_tail'],'child-poll stub: boom\n')
    def test_s1_the_probe_starts_the_poller_in_isolated_mode_and_names_itself_its_starter(self):
        # T10S1-R-303 (RV-09; T10S1-R-301): the poller's argv as the probe starts it: this interpreter, -I, child_poll.py,
        # and as its last argument the probe's own process, the starter the poller ends with.
        import owned,scale_probe
        from unittest import mock
        argvs=[];real=owned.Owned.popen
        def spy(ledger,argv,**kw):
            argvs.append([str(a) for a in argv]);return real(ledger,argv,**kw)
        fake=S1FakeHost(self)
        with mock.patch.object(owned.Owned,'popen',spy):
            p=self.probe(fake);p.rebuild(fake.host,self.standin(),None,self.ledger());p.host_ended()
        (argv,)=argvs
        self.assertEqual(argv[:3],[sys.executable,'-I',str(scale_probe.POLLER)])
        self.assertEqual(argv[-1],str(os.getpid()))
        self.assertEqual(p.children['poll']['ended_by'],'stop')
    def test_s1_the_poller_polls_every_millisecond(self):
        # T10S1-R-303 (RV-05): the real poller's step is the 1 ms constant its facts record, and its polls follow: the
        # floor of 10 per second leaves room for a loaded machine (several hundred are usual); a 200 ms step gives five.
        p=self.run_host('');poll=p.children['poll']
        self.assertEqual(poll['poll_s'],0.001);self.assertEqual(poll['poll_s'],child_poll.CHILD_POLL_S)
        self.assertGreaterEqual((poll['polls']-1)*1e9/(poll['last_ns']-poll['first_ns']),10,poll)
    def test_s1_the_probe_polls_the_unit_cgroup_subtree(self):
        # T10S1-R-303 (RV-06): given the host unit's control group, the poller polls that cgroup subtree (the release
        # path), not the children of the host's threads; its facts name the source and the path. init.scope is PID 1's
        # own cgroup on a cgroup v2 system: one process, read only, not the stand-in host's (a fact the clause turns
        # into OBSERVATION_INVALID, rule 5).
        self.assertTrue(os.access('/sys/fs/cgroup/init.scope/cgroup.procs',os.R_OK))
        fake=S1FakeHost(self);p=self.probe(fake)
        p.rebuild(fake.host,self.standin(),'/init.scope',self.ledger());p.host_ended()
        poll=p.children['poll']
        self.assertEqual((poll['source'],poll['cgroup']),('cgroup','/init.scope'),poll)
        self.assertTrue(p.children['poller']['ready']);self.assertIs(poll['host_at_first'],False)
        self.assertEqual(poll['errors'],[])

class T10S1Trace2DropIn(unittest.TestCase):
    """DC-T10S1-CHILDREN rule 1a: git's trace2 target is set by the backfill NORMAL clone's instance drop-in only, a
    file in the round's private runtime directory; the kill clone's and every other drop-in keep the text before S1
    byte for byte; release_phase names the normal clone and the probe observes that file (synthetic: no manager)."""
    def before(self,p):
        return f'[Service]\nSlice={p.slice}\nCPUAffinity=0 1 2 3\nMemoryMax=8589934592\nMemorySwapMax=0\nCPUQuota=400%\n'
    def private(self):
        import private
        from unittest import mock
        p=private.Private(tmpdir(self),'t10s1f',register=lambda r:None)
        stub=mock.patch.object(p,'reload');stub.start();self.addCleanup(stub.stop)
        return p
    def test_s1_dropin_without_trace2_is_the_text_before_s1(self):
        p=self.private()
        rec=p.dropin(Path('/x/project'))
        self.assertEqual(rec['text'],self.before(p));self.assertEqual(Path(rec['file']).read_text(),self.before(p))
        self.assertNotIn('observation_aid',rec)
    def test_s1_dropin_with_trace2_adds_only_the_environment_line(self):
        import private
        p=self.private();target=p.runtime/'hoh-m4-git-trace2.jsonl'
        rec=p.dropin(Path('/x/project'),trace2=target)
        self.assertEqual(rec['text'],self.before(p)+f'Environment=GIT_TRACE2_EVENT={target}\n')
        self.assertEqual(rec['observation_aid']['GIT_TRACE2_EVENT'],str(target))
        for bad in ('relative/x.jsonl','/a b','/a%i','/a"b','/a\nb','/a$b'):
            with self.assertRaises(private.SetupError,msg=bad):p.dropin(Path('/x/project'),trace2=Path(bad) if bad.startswith('/') else bad)
    def backfill(self,observe,env=None):
        """private.Backfill.start with the manager stood in (the normal clone observed or not): show answers what the
        drop-ins say (or `env`)."""
        import private
        from unittest import mock
        parent=tmpdir(self);normal,kill=parent/'normal',parent/'kill'
        b=private.Backfill(parent,'t10s1f',Path('/x/hoh'),[normal,kill],register=lambda r:None,
                           trace2_for=normal if observe else None)
        p=b.p
        def show(unit,props):
            if props=='Environment':
                if env is not None:return {'Environment':env.get(unit,'')}
                text=(p.runtime/'systemd/user'/f'{unit}.d'/'m4.conf').read_text()
                return {'Environment':' '.join(l.split('=',1)[1] for l in text.splitlines() if l.startswith('Environment='))}
            return {'Id':unit,'LoadState':'loaded','Slice':p.slice,'ActiveState':'inactive'}
        for name,fn in (('start',lambda *a,**k:p.runtime.mkdir(parents=True,exist_ok=True)),('start_slice',lambda:None),
                        ('reload',lambda why:None),('install',lambda *a:{'installed':'/x/installed/hoh'}),('show',show)):
            stub=mock.patch.object(p,name,side_effect=fn);stub.start();self.addCleanup(stub.stop)
        return b,normal,kill
    def test_s1_backfill_sets_trace2_on_the_normal_clone_only(self):
        import private
        b,normal,kill=self.backfill(False);b.start()
        plain={Path(d['file']).parent.name:d['text'] for d in b.p.records['dropins']}
        self.assertNotIn('trace2',b.records);self.assertIsNone(b.trace2)
        self.assertEqual(sorted(plain.values()),[self.before(b.p)]*2)   # unobserved: both texts as before S1
        b,normal,kill=self.backfill(True);b.start()
        texts={Path(d['file']).parent.name:d['text'] for d in b.p.records['dropins']}
        self.assertEqual(len(texts),2)
        self.assertEqual(texts[private.host_unit(kill)+'.d'],self.before(b.p))
        self.assertEqual(texts[private.host_unit(normal)+'.d'],self.before(b.p)+f'Environment=GIT_TRACE2_EVENT={b.trace2}\n')
        self.assertEqual(b.trace2,b.p.runtime/'hoh-m4-git-trace2.jsonl')
        self.assertEqual((b.trace2.read_bytes(),oct(b.trace2.stat().st_mode&0o777)),(b'','0o600'))
        self.assertEqual(b.records['trace2']['environment'],{private.host_unit(normal):f'GIT_TRACE2_EVENT={b.trace2}',
                                                            private.host_unit(kill):''})
        self.assertTrue(str(b.trace2).startswith(str(b.p.root)+'/'))
    def test_s1_backfill_refuses_a_manager_that_does_not_show_the_target_or_a_foreign_project(self):
        import private
        parent=tmpdir(self)
        with self.assertRaises(private.SetupError):
            private.Backfill(parent,'t10s1f',Path('/x/hoh'),[parent/'a'],register=lambda r:None,trace2_for=parent/'b')
        b,normal,kill=self.backfill(True,env={})
        with self.assertRaises(private.SetupError):b.start()
    def test_s1_release_phase_names_the_normal_clone_and_the_probe_observes_its_target(self):
        import backfill,scale_probe,types
        from unittest import mock
        ev=BackfillRelease.evidence(self);started=[];seen={}
        fake=types.SimpleNamespace(Backfill=BackfillRelease.service(started))
        def sub(name,project,launch,**kw):
            seen[name]=kw.get('probe')
            return {'clone':name,'status':'PASS','reason':None,'failures':[],'index':{'digest':'d'},'host_down':True,
                    'resources_ended':True}
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase',side_effect=sub):
            backfill.release_phase(ev,500,lambda t:None)
        (service,)=started
        self.assertEqual(service.trace2_for,str(ev/'clones/backfill-normal/project'))
        probe=seen['backfill-normal']
        self.assertIsInstance(probe,scale_probe.Probe)
        self.assertEqual((probe.trace2_path,probe.work),(service.trace2,service.p.root/'scale'))

# ---- M4-T10 S1 fix round 1: deadlines (T10S1-R-201, -106). ----
class T10S1Deadlines(unittest.TestCase):
    """T10S1-R-201/-106: every probe request completes through its part's bound (deadline.py's call; each socket wait
    set to what is left of it, at most REQUEST_S), settle() waits through its own SETTLE_S bound and gives it to its
    reads, and a part whose bound passed is truncated whatever it returned. Synthetic servers; no product host."""
    REGISTER=T10S1Probe.REGISTER;golden=T10S1Probe.golden;standin=T10S1Probe.standin;probe=T10S1Probe.probe
    ledger=T10S1Probe.ledger
    def server(self,handler):
        import socket
        srv=socket.socket();srv.bind(('127.0.0.1',0));srv.listen(8);stop=threading.Event();workers=[];conns=[]
        def loop():
            while not stop.is_set():
                try:conn,_=srv.accept()
                except OSError:return
                if stop.is_set():
                    try:conn.close()
                    except OSError:pass
                    return
                conns.append(conn)
                w=threading.Thread(target=handler,args=(conn,stop),daemon=True);workers.append(w);w.start()
        t=threading.Thread(target=loop,daemon=True);t.start()
        def close():
            stop.set()
            try:srv.shutdown(socket.SHUT_RDWR)
            except OSError:pass
            srv.close()
            t.join(5)
            for c in list(conns):
                try:c.shutdown(socket.SHUT_RDWR)
                except OSError:pass
                try:c.close()
                except OSError:pass
            for w in list(workers):w.join(5)
            alive=[th.name for th in [t]+list(workers) if th.is_alive()]
            if alive:self.fail(f'T10S1Deadlines.server threads still alive after join: {alive}')
        self.addCleanup(close)
        return {'port':srv.getsockname()[1],'token':'t'}
    def test_s1_a_dribbling_answer_never_outlives_the_part_bound(self):
        import scale_probe
        from deadline import Deadline,now
        def dribble(conn,stop):
            with conn:
                conn.recv(65536)
                conn.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 200\r\n\r\n')
                for _ in range(60):   # one byte every 50 ms: each read answers well within any socket timeout
                    if stop.is_set():return
                    try:conn.sendall(b' ')
                    except OSError:return
                    time.sleep(0.05)
        host=self.server(dribble)
        bound=Deadline.after(0.4);started=now()
        got=scale_probe.exchange(host,'GET','/v1/runs/x',bound)
        self.assertLess(now()-started,0.4+0.25)
        self.assertIsNone(got['status'],got);self.assertTrue(got['error'])
    def test_s1_a_stalled_answer_ends_at_the_part_bound(self):
        import scale_probe
        from deadline import Deadline,now
        def stall(conn,stop):
            with conn:
                conn.recv(65536);stop.wait(30)
        host=self.server(stall)
        bound=Deadline.after(0.3);started=now()
        got=scale_probe.exchange(host,'GET','/v1/runs/x',bound)
        self.assertLess(now()-started,0.3+0.25)
        self.assertIsNone(got['status'])
    def bare(self,fake):
        """The probe without a poller directory (its children part records that and the rest runs)."""
        import scale_probe
        from deadline import now
        return scale_probe.Probe(now()+1000,fake.readback(),golden=self.golden())
    def test_s1_settle_waits_within_its_own_bound(self):
        import scale_probe
        from unittest import mock
        fake=S1FakeHost(self);fake.settle_delay=1.5;fake.settle_after=None
        with mock.patch.object(scale_probe,'SETTLE_S',0.3):
            p=self.bare(fake);p.rebuild(fake.host,self.standin())
        posts=[(t,kind) for t,method,kind in fake.arrivals if method=='POST']
        paused=[t for t,kind in posts if kind=='PauseRun'][-1];cancel=[t for t,kind in posts if kind=='CancelRun'][0]
        self.assertLess(cancel-paused,0.3+0.25,posts)
        seq=p.sequence
        first=[i for i,e in enumerate(seq) if e['op']=='CancelRun'][0];accepted=[i for i,e in enumerate(seq) if e['op']=='PauseRun'][-1]
        reads=seq[accepted+1:first]
        self.assertTrue(reads and all(e['op']=='getRun' and e['status'] is None for e in reads),reads)
    def test_s1_a_part_past_its_bound_is_truncated_whatever_it_returned(self):
        import scale_probe
        from deadline import now
        from unittest import mock
        p=scale_probe.Probe(now()+1000,{'iterations':[]})
        with mock.patch.object(scale_probe,'PROBE_S',0.05):
            p.run_part('ready',lambda bound:(time.sleep(0.1),True)[1])
            p.run_part('stopped',lambda bound:True)
        self.assertEqual((p.truncated['ready'],p.truncated['stopped']),(True,False))
        self.assertEqual(p.done,{'rebuild':False,'ready':True,'stopped':True})
        raw=json.loads(json.dumps(p.raw()));raw['probe.json']['ran']={k:True for k in raw['probe.json']['ran']}
        self.assertEqual(scale_probe.clauses(raw)['paging']['reason'],'PROBE_TRUNCATED')
    def test_s1_no_request_passes_its_part_deadline(self):
        import scale_judge,scale_probe
        from deadline import now
        from unittest import mock
        fake=S1FakeHost(self,delay=0.03);fake.rebuilding=False
        p=self.bare(fake);bounds=[];real=p.bound
        def bound(part):
            bounds.append(real(part));return bounds[-1]
        p.bound=bound
        with mock.patch.object(scale_probe,'PROBE_S',0.35),mock.patch.object(scale_judge,'QUERY_MIN_SAMPLES',5):
            p.ready(fake.host,True)
        (b,)=bounds
        self.assertTrue(p.truncated['ready'])
        answered=[s['end_ns'] for s in p.samples]
        self.assertTrue(answered)
        self.assertLessEqual(max(answered),int(b.end*1e9),(max(answered),b.end))
    def test_flake68_fix2b_server_cleanup_leaves_no_thread(self):
        # DC-FLAKE68 Amendment 2 B2: T10S1Deadlines.server's cleanup stops and joins its accept and handler threads.
        import socket
        before=set(threading.enumerate());entered=threading.Event()
        def hold(conn,stop):
            entered.set()
            with conn:
                conn.recv(65536);stop.wait(30)
        host=self.server(hold)
        with socket.create_connection(('127.0.0.1',host['port']),timeout=2) as cli:
            cli.sendall(b'GET / HTTP/1.1\r\n\r\n')
            self.assertTrue(entered.wait(2),'handler did not start')
        time.sleep(0.05)
        self.doCleanups()
        leaked=[t.name for t in threading.enumerate() if t not in before]
        self.assertEqual(leaked,[],f'T10S1Deadlines.server leaked threads: {leaked}')
    def test_flake68_fix2b_server_alive_thread_fails_cleanup_by_name(self):
        # DC-FLAKE68 Amendment 2 B1: a server thread still alive after join fails the test naming it.
        import socket
        from unittest import mock
        before=set(threading.enumerate());gate=threading.Event();in_accept=threading.Event();real_socket=socket.socket
        class StuckSock(real_socket):
            def accept(self):
                in_accept.set();gate.wait(5);raise OSError('test gate released')
        captured=[];real_join=threading.Thread.join
        with mock.patch.object(self,'addCleanup',lambda fn,*a,**kw:captured.append((fn,a,kw))):
            with mock.patch.object(socket,'socket',StuckSock):
                self.server(lambda conn,stop:None)
        self.assertTrue(in_accept.wait(2),'server accept thread did not enter accept')
        (srv_fn,srv_args,srv_kw),=captured
        try:
            with mock.patch.object(threading.Thread,'join',lambda th,timeout=None:None):
                with self.assertRaises(AssertionError) as cm:
                    srv_fn(*srv_args,**srv_kw)
            self.assertIn('loop',str(cm.exception))
        finally:
            gate.set()
            for t in list(threading.enumerate()):
                if t not in before:real_join(t,5)
        leaked=[t.name for t in threading.enumerate() if t not in before]
        self.assertEqual(leaked,[],f'T10S1Deadlines.server alive-thread test leaked: {leaked}')

# ---- M4-T10 S1 fix round 1: _ready and paging (T10S1-R-202). ----
class T10S1ReadyFailures(unittest.TestCase):
    """T10S1-R-202: a failed inputs or error-case request of the ready part is recorded (path, error) and leaves the part
    not done, so clauses (4) and (5) count as cut short; the paging clause needs exactly one input page per fixture Run
    of the manifest's readback (the count from the readback, never a literal). Synthetic host."""
    REGISTER=T10S1Probe.REGISTER;golden=T10S1Probe.golden
    def bare(self,fake):
        import scale_probe
        from deadline import now
        return scale_probe.Probe(now()+1000,fake.readback(),golden=self.golden())
    def ready(self,fake):
        import scale_judge
        from unittest import mock
        p=self.bare(fake);fake.rebuilding=False
        with mock.patch.object(scale_judge,'QUERY_MIN_SAMPLES',5):p.ready(fake.host,True)
        return p
    def test_s1_a_failed_inputs_request_is_recorded_and_cuts_the_part_short(self):
        import scale_probe
        fake=S1FakeHost(self);fake.drop={'/v1/runs/run-2/inputs'}
        p=self.ready(fake)
        self.assertEqual([(f['part'],f['path'].split('?')[0]) for f in p.failures],[('ready','/v1/runs/run-2/inputs')],p.failures)
        self.assertTrue(p.failures[0]['error'])
        self.assertEqual([i['run_id'] for i in p.inputs],['run-1'])
        raw=json.loads(json.dumps(p.raw()));raw['probe.json']['ran']={k:True for k in raw['probe.json']['ran']}
        raw['probe.json']['done']['stopped']=True
        got=scale_probe.clauses(raw)
        self.assertEqual((got['paging']['reason'],got['query_p95']['reason']),('PROBE_TRUNCATED','PROBE_TRUNCATED'))
    def test_s1_a_failed_error_case_request_is_recorded(self):
        fake=S1FakeHost(self);fake.drop={'/v1/timeline'}
        p=self.ready(fake)
        self.assertEqual([(f['part'],f['path']) for f in p.failures],[('ready','/v1/timeline?limit=0')],p.failures)
        self.assertEqual(p.inputs,[])
    def test_s1_the_probe_pages_the_inputs_of_every_fixture_run(self):
        fake=S1FakeHost(self);p=self.ready(fake)
        self.assertEqual([i['run_id'] for i in p.inputs],[f'run-{r}' for r in range(1,7)])
        self.assertEqual(p.failures,[])
    def test_s1_paging_needs_one_input_page_per_fixture_run(self):
        import scale_judge
        chains,ref,errors,inputs=s1_chains()
        self.assertEqual(scale_judge.paging_clause(chains,ref,errors,inputs,False,S1_RUNS)['status'],'PASS')
        for runs in (S1_RUNS+['run-100'],S1_RUNS[1:],S1_RUNS+['run-0'],[],None):
            got=scale_judge.paging_clause(chains,ref,errors,inputs,False,runs)
            self.assertEqual(got['reason'],'PAGING_INPUTS',runs and len(runs))
        for pages in (inputs[:1],inputs[:20],inputs+inputs[:1]):
            got=scale_judge.paging_clause(chains,ref,errors,pages,False,S1_RUNS)
            self.assertEqual(got['reason'],'PAGING_INPUTS',len(pages))

# ---- M4-T10 S1 fix round 1: EXPLAIN of every statement one timeline request runs (T10S1-R-205). ----
class T10S1ExplainSet(unittest.TestCase):
    """T10S1-R-205: the golden register holds every statement one timeline request runs (the page and its helper
    statements); explain_clause requires each of them and no temporary B-tree in any plan."""
    def judge(self,plans,register=S1_REGISTER):
        import scale_judge
        return scale_judge.explain_clause(plans,register)
    def plans(self):
        return {s:list(e['searches']) for s,e in S1_REGISTER.items()}
    def test_s1_explain_needs_every_statement_of_a_timeline_request(self):
        self.assertEqual(self.judge(self.plans())['status'],'PASS')
        for missing in ('Watermark','RunExists','ServingGeneration','TailKind','IterationRange','AttemptRun'):
            reg={s:e for s,e in S1_REGISTER.items() if s!=missing};plans={s:p for s,p in self.plans().items() if s!=missing}
            got=self.judge(plans,reg)
            self.assertEqual((got['reason'],got['statements']),('EXPLAIN_MISSING',[missing]),missing)
    def test_s1_explain_a_temporary_btree_fails(self):
        for stmt in ('TimelineRun','TailResumed'):
            for line in ('USE TEMP B-TREE FOR ORDER BY','USE TEMP B-TREE FOR GROUP BY','USE TEMP B-TREE FOR DISTINCT'):
                plans=self.plans();plans[stmt].append(line)
                got=self.judge(plans)
                self.assertEqual((got['reason'],got['statement']),('EXPLAIN_TEMP_BTREE',stmt),line)
    def test_s1_the_golden_register_holds_exactly_the_required_statements(self):
        import scale_judge
        golden=json.loads((PKG/'timeline-register.json').read_text())
        self.assertEqual(sorted(golden),sorted(scale_judge.EXPLAIN_REQUIRED))
        self.assertEqual(sorted(scale_judge.EXPLAIN_REQUIRED),sorted(S1_STATEMENTS))
        for stmt,entry in golden.items():
            self.assertTrue(entry['sql'] and entry['searches'] and all(s.startswith('SEARCH ') for s in entry['searches']),stmt)

# ---- M4-T10 S1 fix round 1: lows T10S1-R-104, -108, -109, -110, -206. ----
class T10S1Lows(unittest.TestCase):
    """The round's lows: the control Run is a new one (R-104); clauses (1) and (2) are in the scale record, a missing
    source NOT_RUN naming it (R-108); phase.json is written whatever the scale record's writes do (R-109); the command
    order is StartRun, every PauseRun try, CancelRun (R-206). Synthetic facts."""
    def judge(self,seq,persisted,children):
        import scale_judge
        return scale_judge.rebuild_control_clause(seq,persisted,children)
    def test_s1_the_control_run_is_a_new_run(self):
        seq,persisted,children=s1_rebuild_sequence()
        self.assertEqual(self.judge(seq,persisted,children)['status'],'PASS')
        for change in ({'runs':100},{'runs':102},{'runs':None},{'fixture_runs':None},
                       {'fixture_run_ids':['ctl-1']+persisted['fixture_run_ids'][1:]}):
            seq,persisted,children=s1_rebuild_sequence();persisted.update(change)
            got=self.judge(seq,persisted,children)
            self.assertEqual((got['status'],got['reason']),('FAIL','CONTROL_RUN_NOT_NEW'),change)
    def test_s1_the_stopped_part_reads_the_run_counts(self):
        import candidate_readback,scale_probe
        from deadline import now
        from unittest import mock
        fake=S1FakeHost(self);p=scale_probe.Probe(now()+1000,fake.readback(),golden=T10S1Probe.golden(self))
        p.control.append('ctl-1')
        with mock.patch.object(candidate_readback,'select',T10S1Probe.select(self,T10S1Probe.REGISTER)):
            p.stopped('no-helper',fake.store(self))
        self.assertEqual(p.failures,[])
        self.assertEqual((p.persisted['runs'],p.persisted['fixture_runs'],p.persisted['fixture_run_ids']),
                         (7,6,[f'run-{r}' for r in range(1,7)]))
        # M4-T10 S1 fix round 2 (T10S1-R-302): the fake store holds the control Run's cancel.workspace event (the
        # no-work-tree record), read back as it is; before this round the store had none and the list was empty.
        self.assertEqual(p.persisted['workspace_records'],[S1_RECORD])
    REGISTER=T10S1Probe.REGISTER
    def test_s1_pause_tries_come_after_start_and_before_cancel(self):
        seq,persisted,children=s1_rebuild_sequence()
        # A PauseRun try before StartRun (its accepted retry after it) is out of order.
        seq.insert(4,dict(seq[6],status=409,code='STALE_REVISION',command_id='cmd-early'))
        got=self.judge(seq,persisted,children)
        self.assertEqual((got['reason'],got.get('why')),('CONTROL_STATUS','command order'),got)
        # A PauseRun after the first CancelRun try.
        seq,persisted,children=s1_rebuild_sequence()
        seq[9:10]=[dict(seq[9],status=409,code='STALE_REVISION',command_id='cmd-stale'),dict(seq[8],revision=3),
                   dict(seq[9],expected_revision=3)]
        seq.insert(10,dict(seq[6],status=409,code='STALE_REVISION',command_id='cmd-late'))
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_STATUS')
    def test_s1_late_answers_fail_clause_3(self):
        seq,persisted,children=s1_rebuild_sequence();seq[7]['late']=True
        got=self.judge(seq,persisted,children)
        self.assertEqual((got['reason'],got['at']),('PROBE_TRUNCATED',[7]))
    def release_sources(self,ev):
        """Every source file of clauses (1) and (2) beside BackfillRelease's evidence."""
        import collect
        (ev/'m4/phases').mkdir(parents=True,exist_ok=True)
        (ev/'m4/phases/fixture_verify.json').write_text(json.dumps({'elapsed_seconds':100,'limit_seconds':600}))
        (ev/'m4/phases/backfill.json').write_text(json.dumps({'elapsed_seconds':200,'limit_seconds':600}))
        for n in (1,2):(ev/f'm4/fixture/listing-{n}.jsonl').write_text(json.dumps({'path':'state.db','type':'file'})+'\n')
        (ev/'m4/fixture/readback.stdout').write_text(json.dumps({'runs_by_state':{'FAILED':1}}))
        for c in ('backfill-normal','backfill-kill'):
            (ev/f'm4/fixture/{c}-integrity.stdout').write_text(json.dumps({'integrity_check':[['ok']]}))
            collect.bound_json(ev,ev/f'm4/backfill/{c}.json',{'backfill':{'clone':c,'status':'PASS'}})
    def test_s1_scale_record_judges_clauses_1_and_2_from_their_sources(self):
        import scale_judge,scale_probe
        from unittest import mock
        ev=BackfillRelease.evidence(self);probe=scale_probe.Probe(1000,{'iterations':[['run-1',1,'c','repair',1,2,'i']]})
        probe.control.append('ctl-1')
        got,sources=scale_probe.release_clauses(ev,probe)
        self.assertEqual({k:(v['status'],v.get('reason'),v.get('path')) for k,v in got.items()},
                         {'fixture':('NOT_RUN','SOURCE_MISSING','m4/fixture/listing-1.jsonl'),
                          'backfill':('NOT_RUN','SOURCE_MISSING','m4/backfill/backfill-normal.json')})
        self.release_sources(ev);seen={}
        def fixture(phase,record,facts):
            seen['fixture']=(phase,record,facts);return scale_judge.result('PASS')
        def backfill(phase,clones,readback,control):
            seen['backfill']=(phase,clones,readback,control);return scale_judge.result('FAIL','BACKFILL_INVARIANT')
        with mock.patch.object(scale_judge,'fixture_clause',side_effect=fixture),\
             mock.patch.object(scale_judge,'backfill_clause',side_effect=backfill):
            got,sources=scale_probe.release_clauses(ev,probe)
        self.assertEqual({k:(v['status'],v.get('reason')) for k,v in got.items()},
                         {'fixture':('PASS',None),'backfill':('FAIL','BACKFILL_INVARIANT')})
        phase,record,facts=seen['fixture']
        self.assertEqual((phase,record['status']),({'elapsed_seconds':100,'limit_seconds':600},'PASS'))
        self.assertEqual(sorted(facts),['integrity','listings','manifest','manifest_sha256','readback','reference_digest'])
        self.assertEqual(facts['integrity'],{'backfill-normal':[['ok']],'backfill-kill':[['ok']]})
        phase,clones,readback,control=seen['backfill']
        self.assertEqual((phase['elapsed_seconds'],sorted(clones),readback,control),
                         (200,['backfill-kill','backfill-normal'],probe.readback,['ctl-1']))
        self.assertIn('m4/phases/backfill.json',sources);self.assertIn('m4/fixture/manifest.json',sources)
    def test_s1_phase_record_is_written_when_both_scale_writes_fail(self):
        import backfill,collect,scale_probe,types
        from unittest import mock
        ev=BackfillRelease.evidence(self)
        fake=types.SimpleNamespace(Backfill=BackfillRelease.service())
        def sub(name,project,launch,**kw):
            return {'clone':name,'status':'PASS','reason':None,'failures':[],'index':{'digest':'d'},'host_down':True,
                    'resources_ended':True}
        with mock.patch.dict(sys.modules,{'private':fake}),mock.patch.object(backfill,'subcase',side_effect=sub),\
             mock.patch.object(scale_probe,'finish',side_effect=OSError('the scale record')),\
             mock.patch.object(scale_probe,'failed',side_effect=OSError('its note')):
            with self.assertRaises(OSError):backfill.release_phase(ev,500,lambda t:None)
        self.assertEqual(collect.read_bound(ev,ev/'m4/backfill/phase.json')['backfill_phase']['status'],'FAIL')
    NOTICE=OutboxInvariants.NOTICE;write=OutboxInvariants.write;settle=OutboxInvariants.settle
    store=T10S1ReadbackExclusion.store;control=T10S1ReadbackExclusion.control;run_all=T10S1ReadbackExclusion.run_all
    UI=T10S1ReadbackExclusion.UI
    def test_s1_own_outbox_rows_need_a_new_event_of_the_control_run(self):
        import candidate_readback
        for event_seq,why in ((2,'a fixture event (seq <= H)'),(8,"another Run's new event")):
            helper,project,db,readback=self.store()
            before,_=candidate_readback.outbox_before(helper,db,readback)
            self.settle(db);self.control(db);self.control(db,run='OTHER',seq=8)
            self.write(db,f"INSERT INTO outbox(message_id,event_seq,run_id,recipient_role,role_epoch,payload_json,state) "
                          f"VALUES ('CTL/forged',{event_seq},'CTL','runtime',1,'{{}}','ACKED')")
            (bad,facts),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
            self.assertIn(('BACKFILL_INVARIANT','outbox.new.CTL/forged'),[(b['code'],b['field']) for b in bad],why)
            self.assertEqual(facts['control']['outbox'],['CTL/notice'],why)

# ---- M4-T10 S1 fix round 1: one test per surviving reviewer mutant (T10S1-R-203, -107). ----
class T10S1MutantKillers(unittest.TestCase):
    """T10S1-R-203/-107: the behaviours the reviewers' surviving mutants changed, each pinned (the mutant each test
    kills is named in .hoh-dev/self-tests/m4t10/s1/fix1/mutants.tsv). Synthetic facts and hosts."""
    REGISTER=T10S1Probe.REGISTER;golden=T10S1Probe.golden;standin=T10S1Probe.standin;select=T10S1Probe.select
    def judge(self,seq,persisted,children):
        import scale_judge
        return scale_judge.rebuild_control_clause(seq,persisted,children)
    def bare(self,fake,end=None):
        import scale_probe
        from deadline import now
        return scale_probe.Probe(end if end is not None else now()+1000,fake.readback(),golden=self.golden())
    def test_s1_a_stale_retry_reads_the_control_runs_revision(self):
        # RM02: the getRun between a STALE_REVISION and the retry must be the control Run's, not a fixture Run's.
        seq,persisted,children=s1_rebuild_sequence()
        seq[9:10]=[dict(seq[9],status=409,code='STALE_REVISION',command_id='cmd-stale'),dict(seq[10],revision=3),
                   dict(seq[9],expected_revision=3)]
        got=self.judge(seq,persisted,children)
        self.assertEqual((got['reason'],got['op']),('CONTROL_STATUS','CancelRun'),got)
    def test_s1_the_pause_settles_on_the_control_runs_reads(self):
        # RM03: a fixture Run's PAUSED between the pause and the cancel does not settle the control Run's pause.
        seq,persisted,children=s1_rebuild_sequence()
        seq[7:9]=[dict(seq[0],state='PAUSED',revision=2)]
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'CONTROL_CANCEL_UNSETTLED')
    def test_s1_every_part_but_the_stopped_one_keeps_both_reserves(self):
        # RM06 (and P-M05): the rebuild and ready parts end before the normal readback's and the kill clone's reserves.
        import scale_probe
        from deadline import now
        both=scale_probe.KILL_CLONE_RESERVE_S+scale_probe.NORMAL_READBACK_RESERVE_S
        # The end is counted from the clock, a second after both reserves, so that PROBE_S cuts no part: a fixed end went by
        # the time since the machine started (FLAKE-143).
        self.assertLess(scale_probe.NORMAL_READBACK_RESERVE_S+1,scale_probe.PROBE_S)
        end=now()+both+1;p=scale_probe.Probe(end,{'iterations':[]})
        for part in ('rebuild','ready'):
            self.assertLessEqual(p.bound(part).end,end-both+1e-6,part)
        self.assertLessEqual(p.bound('stopped').end,end-scale_probe.KILL_CLONE_RESERVE_S+1e-6)
        self.assertGreater(p.bound('stopped').end,end-both+1e-6)
    def test_s1_a_record_head_that_is_no_lowercase_object_id_fails(self):
        # R-M01: a record's diff base is its head only when that head is an object id (lowercase hex); a record whose
        # head is anything else is not accounted for, even when the traced diff names the same text.
        import scale_judge
        seq,persisted,_=s1_rebuild_sequence()
        upper=S1_HEAD.upper();children=s1_children()
        for e in children['trace2']['events']:
            if e['event']=='start' and e['argv'][-1]==S1_HEAD:e['argv']=e['argv'][:-1]+[upper]
        record=dict(persisted['workspace_records'][0],head=upper)
        got=scale_judge.children_clause(seq,'ctl-1',dict(persisted,workspace_records=[record]),children)
        self.assertEqual((got['status'],got.get('reason')),('FAIL','CONTROL_CHILD'),got)
    def test_s1_a_command_is_retried_once_only(self):
        # RM07: one STALE_REVISION retry, never a second.
        fake=S1FakeHost(self);fake.always_stale=True
        p=self.bare(fake);p.rebuild(fake.host,self.standin())
        tries=[(e['status'],e['code']) for e in p.sequence if e['op']=='PauseRun']
        self.assertEqual(tries,[(409,'STALE_REVISION')]*2)
        self.assertEqual([e for e in p.sequence if e['op']=='CancelRun'],[])
    def test_s1_the_stopped_part_clamps_every_helper_call_to_its_bound(self):
        # RM08: candidate_readback's budget is the part's bound inside the stopped part.
        import candidate_readback,scale_probe
        from deadline import now
        fake=S1FakeHost(self);p=self.bare(fake,end=now()+1000);p.control.append('ctl-1')
        ends=[];real=self.select(self.REGISTER)
        def spy(*a,**k):
            ends.append(candidate_readback.budget_end());return real(*a,**k)
        from unittest import mock
        with mock.patch.object(candidate_readback,'select',spy):p.stopped('no-helper',fake.store(self))
        self.assertTrue(ends);self.assertEqual(p.failures,[])
        self.assertTrue(all(e is not None and e<=now()+scale_probe.PROBE_S for e in ends),ends)
    def test_s1_a_replay_with_a_cursor_after_the_last_page_fails(self):
        # RM09: the replay of the last page answers its next_cursor null too.
        import scale_judge
        chains,ref,errors,inputs=s1_chains();chains[2]['replay']['next_cursor']='more'
        self.assertEqual(scale_judge.paging_clause(chains,ref,errors,inputs,False,S1_RUNS)['reason'],'PAGING_REPLAY')
    def test_s1_a_part_that_never_ran_cuts_clauses_4_and_5_short(self):
        # RM10: clauses() counts a part that never ran as cut short, even with every recorded part done.
        import scale_probe
        from deadline import now
        p=scale_probe.Probe(now()+1000,{'iterations':[]})
        raw=json.loads(json.dumps(p.raw()))
        raw['probe.json']['done']={k:True for k in raw['probe.json']['done']}
        raw['probe.json']['ran']={'rebuild':True,'ready':True,'stopped':False}
        got=scale_probe.clauses(raw)
        self.assertEqual((got['query_p95']['reason'],got['paging']['reason']),('PROBE_TRUNCATED','PROBE_TRUNCATED'))
    def test_s1_a_sample_started_as_the_ready_getrun_ended_counts(self):
        # RM11: a sample whose start equals the ready getRun's end is after it (not before).
        import scale_judge
        samples,ready=s1_samples();samples[0]['start_ns']=ready['end_ns'];s1_set_latency(samples[0],10_000_000)
        got=scale_judge.query_p95_clause(samples,ready,S1_TIMER,S1_HOST,False)
        self.assertEqual(got['status'],'PASS',got)
    NOTICE=OutboxInvariants.NOTICE;write=OutboxInvariants.write;settle=OutboxInvariants.settle
    store=T10S1ReadbackExclusion.store;control=T10S1ReadbackExclusion.control;run_all=T10S1ReadbackExclusion.run_all
    UI=T10S1ReadbackExclusion.UI
    def test_s1_an_unclosed_iteration_row_of_the_control_run_is_apart(self):
        # C-M05: the control Run's own iterations row leaves iteration_rows_unclosed; a fixture Run's stays in it.
        import candidate_readback
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db);self.control(db)
        self.write(db,"INSERT INTO iterations(iteration_id,run_id,number) VALUES ('CTL/it1','CTL',1)")
        (bad,_f),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        self.assertNotIn('iteration_rows_unclosed',[b['field'].split('.')[0] for b in bad])
        self.write(db,"INSERT INTO iterations(iteration_id,run_id,number) VALUES ('R/it9','R',9)")
        (bad,_f),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        self.assertIn('iteration_rows_unclosed',[b['field'].split('.')[0] for b in bad])
    def test_s1_subcase_calls_every_probe_hook_and_gives_the_readback_the_control_runs(self):
        # B-M02/B-M03: _subcase calls the probe's rebuild (with the clone's ledger), ready, host_ended and stopped hooks,
        # and both readbacks take the probe's control Runs.
        import backfill,candidate_readback,types
        from unittest import mock
        helper,project,db,readback=self.store()
        calls=[];seen={}
        class Probe:
            def rebuild(self,host,ident,cgroup,ledger):calls.append(('rebuild',type(ledger).__name__))
            def ready(self,host,ok):calls.append(('ready',ok))
            def host_ended(self):calls.append(('host_ended',))
            def stopped(self,helper,db):calls.append(('stopped',))
            def control_runs(self):return frozenset({'CTL'})
        def client(ledger):
            self.settle(db);return types.SimpleNamespace(poll=lambda:0,result=lambda:(0,''))
        launch=backfill.Launch(client=client,unit=lambda pid:{'MainPID':str(pid)},stop=lambda:{'exit':0})
        ready={'identity':(os.getpid(),'1','b'),'host':{'project_id':'p-fixture','host_epoch':2},'ready_mono':backfill.mono()}
        (project/'.hoh/host.log').write_text(''.join(
            f'ui.backfill.{k} host_pid={os.getpid()} host_start_time=1 boot_id=b generation=1 indexed_through={t} '
            f'target_watermark=1 index_ready={r}\n' for k,t,r in (('begin',0,'false'),('progress',1,'true'))))
        real_inv,real_ix=candidate_readback.invariants,candidate_readback.index_digest
        def inv(*a,**k):
            seen['invariants']=k.get('control_runs');return real_inv(*a,**k)
        def ix(*a,**k):
            seen['index']=k.get('control_runs');return real_ix(*a,**k)
        with mock.patch.object(backfill,'wait_ready',return_value=ready),\
             mock.patch.object(candidate_readback,'invariants',side_effect=inv),\
             mock.patch.object(candidate_readback,'index_digest',side_effect=ix):
            backfill.subcase('backfill-normal',project,launch,kill_it=False,out=None,helper=helper,rebind=True,
                             fixture_readback=readback,probe=Probe())
        self.assertEqual(calls,[('rebuild','Owned'),('ready',True),('host_ended',),('stopped',)])
        self.assertEqual(seen,{'invariants':frozenset({'CTL'}),'index':frozenset({'CTL'})})

# ---- M4-T10 S1 fix round 2: clause (3) ends CANCELLED with its record (T10S1-R-302), the defensive guards (T10S1-R-404),
# and one test per surviving reviewer mutant of round 2 (T10S1-R-401: M-F01, F02, F04, F05, F06, F07, F12, F15, F16). ----
class T10S1Fix2(unittest.TestCase):
    """Fix round 2 of M4-T10 S1, synthetic facts and hosts: clause (3) needs the control Run CANCELLED with its cancel
    workspace record (T10S1-R-302, as the debug gate does); the defensive guards and the docstring (T10S1-R-404); the
    reviewer mutants that survived round 1's tests, each killed by one test here (T10S1-R-401; the table is
    .hoh-dev/self-tests/m4t10/s1/fix2/mutants.tsv)."""
    REGISTER=T10S1Probe.REGISTER;golden=T10S1Probe.golden;standin=T10S1Probe.standin;probe=T10S1Probe.probe
    ledger=T10S1Probe.ledger;select=T10S1Probe.select;full_run=T10S1Probe.full_run;record_gits=T10S1Probe.record_gits
    server=T10S1Deadlines.server
    def judge(self,seq,persisted,children):
        import scale_judge
        return scale_judge.rebuild_control_clause(seq,persisted,children)
    def bare(self,fake):
        import scale_probe
        from deadline import now
        return scale_probe.Probe(now()+1000,fake.readback(),golden=self.golden())
    def test_s1_clause_3_needs_the_control_run_cancelled_with_its_workspace_record(self):
        # T10S1-R-302 (as the debug gate's `cancelled`): a Run still CANCEL_REQUESTED at the stopped clone, or no cancel
        # workspace record, FAILs clause (3): with no record the children half judges nothing (none would pass, any git
        # would fail), and a Run that stayed CANCEL_REQUESTED never ran its cancel to its end (REQ-043: CANCELLED is
        # written with the record, in one transaction; only a live process group of the Run keeps CANCEL_REQUESTED, and
        # the control Run has no Attempt).
        seq,persisted,children=s1_rebuild_sequence()
        self.assertEqual(self.judge(seq,persisted,children)['status'],'PASS')
        for change,why in (({'state':'CANCEL_REQUESTED'},'still CANCEL_REQUESTED'),({'workspace_records':[]},'no record')):
            seq,persisted,children=s1_rebuild_sequence();persisted.update(change)
            got=self.judge(seq,persisted,children)
            self.assertEqual((got['status'],got['reason']),('FAIL','CONTROL_NOT_CANCELLED'),why)
            self.assertEqual((got['run_id'],got['state'],got['workspace_records']),
                             ('ctl-1',persisted['state'],len(persisted['workspace_records'])),got)
        for bad in (None,'record',{'head':S1_HEAD}):
            seq,persisted,children=s1_rebuild_sequence();persisted['workspace_records']=bad
            self.assertEqual(self.judge(seq,persisted,children)['reason'],'OBSERVATION_INVALID',bad)
        seq,persisted,children=s1_rebuild_sequence();del persisted['workspace_records']
        self.assertEqual(self.judge(seq,persisted,children)['reason'],'OBSERVATION_INVALID')
    def test_s1_clause_3_needs_as_many_fixture_run_ids_as_the_manifest_counts(self):
        # T10S1-R-404: the manifest's Run ids must be as many as its Run count (the list is what proves the control Run's
        # id no fixture Run's): a short or a long list, or none, proves nothing.
        _seq,persisted,_children=s1_rebuild_sequence()
        for ids in (persisted['fixture_run_ids'][:-1],persisted['fixture_run_ids']+['run-extra'],None,'runs'):
            seq,persisted,children=s1_rebuild_sequence();persisted['fixture_run_ids']=ids
            got=self.judge(seq,persisted,children)
            self.assertEqual((got['status'],got['reason']),('FAIL','CONTROL_RUN_NOT_NEW'),ids and len(ids))
    def test_s1_explain_refuses_a_register_entry_without_searches_or_indexes(self):
        # T10S1-R-404: a register entry that names no SEARCH line or no index (a tampered register) judges nothing.
        import scale_judge
        plans={s:list(e['searches']) for s,e in S1_REGISTER.items()}
        self.assertEqual(scale_judge.explain_clause(plans,S1_REGISTER)['status'],'PASS')
        for entry in ({'sql':'SELECT run','indexes':[],'searches':[]},
                      {'sql':'SELECT run','searches':['SEARCH t USING INDEX ix (k=?)']},
                      {'sql':'SELECT run','indexes':['ix']},
                      {'sql':'SELECT run','indexes':['ix'],'searches':['']},
                      dict(S1_REGISTER['TimelineRun'],searches=[None]),'entry'):
            got=scale_judge.explain_clause(plans,dict(S1_REGISTER,TimelineRun=entry))
            self.assertEqual((got['status'],got['reason'],got['statement']),('FAIL','OBSERVATION_INVALID','TimelineRun'),
                             (entry,got))
    def test_s1_every_socket_wait_is_clamped_to_what_is_left_of_the_part_bound(self):
        # M-F01, M-F16: the socket timeout is set again right before the headers are read and before each body chunk,
        # each time to what is left of the part's bound: never more than the time before, at most REQUEST_S. The socket
        # is wrapped after the request was written, so every clamp the exchange makes from there is seen here.
        import http.client,scale_probe
        from deadline import Deadline
        from unittest import mock
        timeouts=[]
        def chunked(conn,stop):
            with conn:
                conn.recv(65536)
                conn.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n')
                for part in (b'{',b'"x":1',b'}'):
                    if stop.is_set():return
                    try:conn.sendall(b'%x\r\n'%len(part)+part+b'\r\n')
                    except OSError:return
                    time.sleep(0.06)
                try:conn.sendall(b'0\r\n\r\n')
                except OSError:pass
        class Sock:
            def __init__(self,sock):self.sock=sock
            def settimeout(self,t):timeouts.append(t);return self.sock.settimeout(t)
            def __getattr__(self,name):return getattr(self.sock,name)
        class Conn(http.client.HTTPConnection):
            def request(self,method,url,body=None,headers=None,*,encode_chunked=False):
                super().request(method,url,body,headers,encode_chunked=encode_chunked)
                self.sock=Sock(self.sock)
        host=self.server(chunked)
        with mock.patch.object(http.client,'HTTPConnection',Conn):
            got=scale_probe.exchange(host,'GET','/v1/runs/x',Deadline.after(2.0))
        self.assertEqual((got['status'],got['body'],got.get('error')),(200,{'x':1},None),got)
        # one before the headers, one before each of the three chunks, one before the last (empty) read
        self.assertEqual(len(timeouts),3+2,got)
        self.assertEqual(timeouts,sorted(timeouts,reverse=True),timeouts)
        self.assertLessEqual(timeouts[0],scale_probe.REQUEST_S)
    def test_s1_an_answer_completed_after_its_bound_is_kept_and_late(self):
        # M-F02: an answer whose body arrives after its part's bound (within the floor of a socket wait, raised for
        # the test) is kept with its status and marked late; clause (3) fails on that entry.
        import scale_judge,scale_probe
        from deadline import Deadline
        from unittest import mock
        def late_body(conn,stop):
            with conn:
                conn.recv(65536);time.sleep(0.1)
                try:conn.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n')
                except OSError:return
                time.sleep(0.35)   # the headers before the bound (0.4 s), the body after it
                try:conn.sendall(b'{}')
                except OSError:pass
        host=self.server(late_body)
        with mock.patch.object(scale_probe,'READ_FLOOR_S',0.5):
            got=scale_probe.exchange(host,'GET','/v1/runs/x',Deadline.after(0.4))
        self.assertEqual((got['status'],got['late'],got['body']),(200,True,{}),got)
        self.assertIn('after its bound',got['error'])
        seq,persisted,children=s1_rebuild_sequence();seq[0].update(scale_probe.answer('getRun',got))
        self.assertEqual(scale_judge.rebuild_control_clause(seq,persisted,children)['reason'],'PROBE_TRUNCATED')
    def test_s1_a_stopped_part_that_did_not_complete_cuts_clauses_4_and_5_short(self):
        # M-F04: the stopped part not completed (its failure recorded), every other part whole, cuts clauses (4) and
        # (5) short: no PASS on the facts of a probe that did not finish.
        import scale_judge,scale_probe
        from unittest import mock
        fake=S1FakeHost(self);p=self.full_run(fake)
        raw=json.loads(json.dumps(p.raw()))
        with mock.patch.object(scale_judge,'QUERY_MIN_SAMPLES',5):
            self.assertEqual({k:v['status'] for k,v in scale_probe.clauses(raw).items()},
                             {'rebuild_control':'PASS','query_p95':'PASS','paging':'PASS','decoded':'PASS','explain':'PASS'})
            raw['probe.json']['done']['stopped']=False
            got=scale_probe.clauses(raw)
        self.assertEqual([(got[k]['status'],got[k]['reason']) for k in ('paging','query_p95')],
                         [('FAIL','PROBE_TRUNCATED')]*2,got)
    def test_s1_a_late_inputs_answer_is_recorded_and_cuts_the_ready_part_short(self):
        # M-F05: an input page answered after the part's bound (late) is a recorded failure like a dropped one: the part
        # ends there, its facts incomplete, so clauses (4) and (5) count it cut short.
        import scale_judge,scale_probe
        from unittest import mock
        real=scale_probe.exchange
        def late(host,method,path,bound,body=None):
            got=real(host,method,path,bound,body)
            if '/inputs?watermark=' in path:got.update(late=True,error='answered after its bound')   # the fixture Run pages
            return got
        fake=S1FakeHost(self);fake.rebuilding=False
        p=self.bare(fake)
        with mock.patch.object(scale_probe,'exchange',side_effect=late),mock.patch.object(scale_judge,'QUERY_MIN_SAMPLES',5):
            p.ready(fake.host,True)
        self.assertEqual([(f['part'],f['path'].split('?')[0]) for f in p.failures],[('ready','/v1/runs/run-1/inputs')],p.failures)
        self.assertEqual(p.inputs,[]);self.assertIs(p.done['ready'],False)
        raw=json.loads(json.dumps(p.raw()));raw['probe.json']['done']['stopped']=True
        got=scale_probe.clauses(raw)
        self.assertEqual([(got[k]['status'],got[k]['reason']) for k in ('paging','query_p95')],[('FAIL','PROBE_TRUNCATED')]*2)
    def test_s1_a_record_error_naming_a_rev_parse_is_no_way_a_record_ends(self):
        # M-F06: control.rs ignores a failed rev-parse (`.ok()`): a record whose error names one accounts for no reads,
        # traced or not (one, or two, rev-parses traced would be exactly what the mutant expects).
        import scale_judge
        seq,persisted,_=s1_rebuild_sequence()
        for n,tail in enumerate(S1_READS[:2]):
            children=s1_children();children['trace2']['events']=children['trace2']['events'][:1];children['poll']['procs']=[]
            for i in range(n+1):s1_traced(children,0x725+i,i,S1_READS[i])
            record=dict(S1_RECORD,error=f'git {" ".join(tail)}: exit status: 128')
            got=scale_judge.children_clause(seq,'ctl-1',dict(persisted,workspace_records=[record]),children)
            self.assertEqual((got['status'],got['reason'],got['why']),
                             ('FAIL','CONTROL_CHILD','a workspace record without its git reads'),(tail,got))
    def test_s1_a_record_whose_ls_files_or_status_failed_keeps_the_reads_before_it(self):
        # M-F07: a record with an error expects the reads up to the git its error names: four when ls-files failed, five
        # when status did (never a fixed three); one read fewer or one more traced is not that record.
        import scale_judge
        seq,persisted,_=s1_rebuild_sequence()
        for n in (4,5):
            children=s1_children();children['trace2']['events']=children['trace2']['events'][:1];children['poll']['procs']=[]
            for i in range(n):s1_traced(children,0x730+i,i,S1_READS[i])
            record={'head':S1_HEAD,'head_tree':'a'*40,'diff_sha256':'d',
                    'error':f'git {" ".join(S1_READS[n-1])}: exit status: 128'}
            got=scale_judge.children_clause(seq,'ctl-1',dict(persisted,workspace_records=[record]),children)
            self.assertEqual((got['status'],len(got.get('gits') or [])),('PASS',n),n)
            fewer=json.loads(json.dumps(children))
            fewer['trace2']['events']=[e for e in fewer['trace2']['events'] if not e['sid'].endswith(f'P{0x730+n-1:08x}')]
            self.assertEqual(scale_judge.children_clause(seq,'ctl-1',dict(persisted,workspace_records=[record]),fewer)['reason'],'CONTROL_CHILD')
            more=json.loads(json.dumps(children));s1_traced(more,0x73f,9,S1_READS[n] if n<5 else ['fetch'])
            self.assertEqual(scale_judge.children_clause(seq,'ctl-1',dict(persisted,workspace_records=[record]),more)['reason'],'CONTROL_CHILD')
    NOTICE=OutboxInvariants.NOTICE;write=OutboxInvariants.write;settle=OutboxInvariants.settle
    store=T10S1ReadbackExclusion.store;control=T10S1ReadbackExclusion.control;run_all=T10S1ReadbackExclusion.run_all
    UI=T10S1ReadbackExclusion.UI
    def test_s1_an_outbox_row_of_the_control_run_naming_an_old_event_stays_compared(self):
        # M-F12: only an outbox row whose event is new too (event_seq above H) leaves the comparison, even when the
        # events table says that old event is the control Run's: a row of the fixture's seq range is a change of a
        # fixture row's neighbour and fails the invariants.
        import candidate_readback
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db);self.control(db)
        self.write(db,"UPDATE events SET run_id='CTL' WHERE seq=2",
                   "INSERT INTO outbox(message_id,event_seq,run_id,recipient_role,role_epoch,payload_json,state) "
                   "VALUES ('CTL/old',2,'CTL','runtime',1,'{}','ACKED')")
        (bad,facts),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        self.assertIn(('BACKFILL_INVARIANT','outbox.new.CTL/old'),[(b['code'],b['field']) for b in bad],bad)
        self.assertEqual(facts['control']['outbox'],['CTL/notice'])
    def test_s1_an_accepted_pause_after_the_first_cancel_try_fails_as_command_order(self):
        # M-F15: the accepted PauseRun try, not only its first, comes before the first CancelRun try. The interleaved
        # sequence here passes each command's own tries (one STALE, a getRun, 202 at the revision read again); the
        # clause names it a command-order failure, not an unsettled pause.
        stale=lambda e,**k:dict(e,status=409,code='STALE_REVISION',command_id='cmd-stale',**k)
        seq,persisted,children=s1_rebuild_sequence()
        # Pause's first try (409), Cancel's first try (409), the getRun both retry at, Pause accepted, Cancel accepted.
        seq[6:10]=[stale(seq[6]),stale(seq[9]),dict(seq[8],revision=3),
                   dict(seq[6],command_id='cmd-PauseRun',expected_revision=3),
                   dict(seq[9],command_id='cmd-CancelRun',expected_revision=3)]
        got=self.judge(seq,persisted,children)
        self.assertEqual((got['status'],got['reason'],got['why']),('FAIL','CONTROL_STATUS','command order'),got)
        # The same tries in their order (both of Pause, then Cancel after a settling read) pass.
        seq,persisted,children=s1_rebuild_sequence()
        seq[6:10]=[stale(seq[6]),dict(seq[7],revision=3),dict(seq[6],expected_revision=3),
                   dict(seq[8],state='PAUSED',revision=4),dict(seq[9],expected_revision=4)]
        self.assertEqual(self.judge(seq,persisted,children)['status'],'PASS')

class T10S1ControlObjects(unittest.TestCase):
    """Fix round 3 of M4-T10 S1 (DC-T10S1-CTLOBJ, the formal C5's BACKFILL_INVARIANT on both clones): rule N, every
    exclusion of the control Runs by run_id keeps the rows whose run_id is NULL (the real fixture's seq 1,
    team.configured, has none); rule O, the objects the control Runs' own new events name by the product's fields
    (team.binding_blocked's probe_artifact_id and probe_sha256, crates/hoh-core/src/persistence/staffing.rs; resource.pinned's
    bundle_sha256, resources.rs) are counted apart from the artifacts readback and their ui_object_* rows from the
    index digest. Synthetic stores of T10S1ReadbackExclusion; not the fixture, not the candidate host. Fix round 4: an
    unnamed object the size of a probe, with its ui_object_metadata row, is still the artifacts invariant and an
    index-digest change (T10S1-R-501); a NULL artifact_id and a NULL object_sha256 stay when control objects exist
    (T10S1-R-502); a team.binding_* event with probe_artifact_id set and probe_sha256 missing or null fails
    control.objects.<id> (T10S1-R-503)."""
    maxDiff=None
    NOTICE=OutboxInvariants.NOTICE;write=OutboxInvariants.write;settle=OutboxInvariants.settle
    UI=T10S1ReadbackExclusion.UI;control=T10S1ReadbackExclusion.control;run_all=T10S1ReadbackExclusion.run_all
    H=6
    REFS="CREATE TABLE ui_object_references(owner_kind TEXT,owner_id TEXT,object_sha256 TEXT,artifact_id TEXT);"
    FIXTURE_OBJECT=b'{"fixture":"an object of the prepared store"}'
    def put(self,project,data):
        """An object as objects::put keeps it (crates/hoh-core/src/objects.rs relative_path): (sha256, path, bytes)."""
        import hashlib
        sha=hashlib.sha256(data).hexdigest();path=f'.hoh/objects/sha256/{sha[:2]}/{sha}'
        (project/path).parent.mkdir(parents=True,exist_ok=True);(project/path).write_bytes(data)
        return sha,path,len(data)
    def register(self,db,sha,path,size,metadata=True):
        """runner::register: the artifacts row (its id `<sha256>:<path>`) and its ui_object_metadata row."""
        sql=[f"INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES ('{sha}:{path}','{sha}','{path}',{size},"
             "'application/json')"]
        if metadata:sql.append(f"INSERT INTO ui_object_metadata VALUES ('{sha}',{size})")
        self.write(db,*sql)
        return f'{sha}:{path}'
    def event(self,db,seq,run,kind,payload):
        run_sql='NULL' if run is None else f"'{run}'"
        self.write(db,f"INSERT INTO events(seq,project_id,event_id,run_id,kind,payload_json,created_at) VALUES "
                      f"({seq},'p-fixture','e{seq}',{run_sql},'{kind}','{json.dumps(payload)}','t')")
    def store(self):
        """T10S1ReadbackExclusion's store with what the real fixture has besides: an event of no Run within H (seq 5,
        team.configured, its index row's run_id NULL), one registered object, an index of object references; H=6."""
        import sqlite3,candidate_readback
        helper,project,db,_=T10S1ReadbackExclusion.store(self)
        c=sqlite3.connect(db);c.executescript(self.REFS);c.commit();c.close()
        self.event(db,5,None,'team.configured',{})
        self.event(db,6,'R','run.result',{'state':'FAILED'})
        sha,path,size=self.put(project,self.FIXTURE_OBJECT);artifact=self.register(db,sha,path,size)
        self.write(db,"INSERT INTO ui_event_index VALUES (1,5,NULL,'team.configured')",
                   "INSERT INTO ui_event_index VALUES (1,6,'R','run.result')",
                   f"INSERT INTO ui_object_references VALUES ('fixture','R','{sha}','{artifact}')",
                   'UPDATE ui_index_generations SET indexed_through=6,target_watermark=6')
        readback=candidate_readback.fixture_fields(helper,db,project/'.hoh/objects',self.H,mode='--readonly')
        return helper,project,db,readback
    PROBES=(b'[{"agent":"codex","line":"codex:auth_missing","probe":null}]',
            b'[{"agent":"claude","line":"claude:auth_missing","probe":null}]')
    BUNDLE=b'{"resource_bundle":"the candidate\'s"}'
    def named(self,project,db,run='CTL',seq=10):
        """What the probe's control Run leaves of its own objects after H (the C5 record: team.binding_blocked 6,
        resource.pinned 6): each staffing judgment's evidence object put, registered with its ui_object_metadata row
        and named by its team.binding_blocked (probe_artifact_id, probe_sha256; two roles name the first probe), the
        resource bundle put and named by resource.pinned (bundle_sha256, no artifacts row). Returns the expected
        facts['control']['objects']."""
        out=[]
        for n,data in enumerate(self.PROBES):
            sha,path,size=self.put(project,data);artifact=self.register(db,sha,path,size)
            seqs=[seq+2*n,seq+2*n+1] if n==0 else [seq+2*n]
            for s in seqs:
                self.event(db,s,run,'team.binding_blocked',{'reason':'auth_missing','cause':'staffing',
                                                              'probe_artifact_id':artifact,'probe_sha256':sha})
            out.append({'artifact_id':artifact,'sha256':sha,'bytes':size,'seq':seqs[0],'kind':'team.binding_blocked',
                        'field':'probe_artifact_id','named_by':seqs})
        sha,_path,size=self.put(project,self.BUNDLE)
        self.event(db,seq+8,run,'resource.pinned',{'role':'qa','resource_bundle_version':'v','bundle_sha256':sha})
        # The reference a collection pass would index for that pin (object_lifecycle/gc.rs index_rows).
        self.write(db,f"INSERT INTO ui_object_references VALUES ('resource.pinned','e{seq+8}','{sha}',NULL)")
        self.event(db,seq+9,run,'resource.pinned',{'role':'reviewer','resource_bundle_version':'v','bundle_sha256':sha})
        out.append({'artifact_id':None,'sha256':sha,'bytes':size,'seq':seq+8,'kind':'resource.pinned',
                    'field':'bundle_sha256','named_by':[seq+8,seq+9]})
        return out
    def fields(self,bad):
        return sorted((b['code'],b['field']) for b in bad)
    def test_s1_fix3_a_null_run_id_row_is_kept_by_every_control_exclusion(self):
        # Rule N: `run_id NOT IN (ids)` is NULL for a NULL run_id (SQL three-valued logic) and dropped the row (the C5
        # kill clone's ui_event_index had 1000027 rows, the normal clone's digest 1000026). Every site keeps it: the
        # state counts, the unclosed iterations, every index table with a run_id column. NULL run_id rows in the
        # tables of a NOT NULL column are possible only in this relaxed copy; they pin the statement, not the schema.
        import re,sqlite3,candidate_readback
        from unittest import mock
        helper,project,db,_=self.store()
        c=sqlite3.connect(db);c.execute('PRAGMA legacy_alter_table=ON')
        for t in ('tasks','candidates','independent_reports','iterations'):
            c.executescript(f'ALTER TABLE {t} RENAME TO {t}_strict;CREATE TABLE {t} AS SELECT * FROM {t}_strict WHERE 0;'
                            f'DROP TABLE {t}_strict;')
        c.commit();c.close()
        self.write(db,"INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES (NULL,'p-fixture','READY','AUTO','t')",
                   "INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES ('TN',NULL,'S','READY','qa',0,5)",
                   "INSERT INTO candidates(candidate_id,run_id,state) VALUES ('CN',NULL,'FROZEN')",
                   "INSERT INTO independent_reports(report_id,run_id,role,status,state) VALUES ('IRN',NULL,'qa','PASS','CURRENT')",
                   "INSERT INTO iterations(iteration_id,run_id,number) VALUES ('IN',NULL,1)",
                   "INSERT INTO ui_pending_runs VALUES (1,5,NULL)","INSERT INTO ui_task_heads VALUES (1,'TN',NULL,'READY')")
        objects=project/'.hoh/objects'
        plain=candidate_readback.fixture_fields(helper,db,objects,self.H,mode='--readonly')
        seen=[];real=candidate_readback.select
        def spy(h,d,sql,*a,**k):
            seen.append(sql);return real(h,d,sql,*a,**k)
        with mock.patch.object(candidate_readback,'select',spy):
            ctl=candidate_readback.fixture_fields(helper,db,objects,self.H,mode='--readonly',control_runs=frozenset({'CTL'}))
            ix_ctl=candidate_readback.index_digest(helper,db,self.H,mode='--readonly',control_runs=frozenset({'CTL'}))
        ix_plain=candidate_readback.index_digest(helper,db,self.H,mode='--readonly')
        # The NULL rows are there to keep (the plain statements count them).
        self.assertEqual((plain['runs_by_state'].get('READY'),plain['tasks_by_role_state'].get('qa/READY'),
                          plain['candidates_by_state'].get('FROZEN'),plain['reports_by_role_status_state'].get('qa/PASS/CURRENT')),
                         (1,1,1,1))
        self.assertIn(['IN',None,1],plain['iteration_rows_unclosed'])
        for key in (*candidate_readback.CONTROL_STATE_COUNTS,'iteration_rows_unclosed'):
            self.assertEqual(ctl[key],plain[key],key)
        for name in ('ui_event_index','ui_pending_runs','ui_task_heads'):
            self.assertEqual(ix_ctl['tables'][name],ix_plain['tables'][name],name)
        self.assertEqual(ix_ctl['tables']['ui_event_index']['rows'],6)
        self.assertEqual(ix_ctl['digest'],ix_plain['digest'])
        # Every NOT IN of a control exclusion is guarded by its IS NULL (the same column), in every statement.
        guarded=re.compile(r'\(([\w.]+) IS NULL OR \1 NOT IN \(')
        for sql in seen:
            self.assertEqual(len(guarded.findall(sql)),sql.count('NOT IN ('),sql)
        self.assertTrue([s for s in seen if 'NOT IN (' in s])
    def test_s1_fix3_control_objects_are_apart_and_both_clones_give_equal_digests(self):
        # Rule O: the C5 normal clone had 3 objects of 281/290/293 bytes more (artifacts, artifacts_by_bytes,
        # references.unreferenced_by_bytes) and 3 ui_object_metadata rows the kill clone has not. A clone whose
        # control Run's events name N objects and a clone without a control Run: both pass, equal index digests, and
        # facts['control']['objects'] lists exactly the N (each with its first naming event and every event naming it).
        import candidate_readback
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db);self.control(db,seq=7);expected=self.named(project,db)
        (bad,facts),ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        self.assertEqual(bad,[])
        self.assertEqual(facts['control']['objects'],expected)
        self.assertEqual(ix['control_rows']['ui_object_metadata'],2)
        self.assertEqual(ix['control_rows']['ui_object_references'],1)
        self.assertEqual(ix['tables']['ui_object_metadata']['rows'],1)
        self.assertEqual(ix['tables']['ui_event_index']['rows'],6)
        kill_helper,kill_project,kill_db,kill_readback=self.store()
        kill_before,_=candidate_readback.outbox_before(kill_helper,kill_db,kill_readback)
        self.settle(kill_db)
        (kill_bad,kill_facts),kill_ix,_=self.run_all(kill_helper,kill_project,kill_db,kill_readback,kill_before)
        self.assertEqual(kill_bad,[]);self.assertNotIn('control',kill_facts)
        self.assertEqual(ix['tables'],kill_ix['tables'])
        self.assertEqual(ix['digest'],kill_ix['digest'])
        # A control Run whose events name no object lists none and leaves every object row in the digest.
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db);self.control(db,seq=7)
        (bad,facts),ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        self.assertEqual((bad,facts['control']['objects'],ix['control_rows']['ui_object_metadata']),([],[],0))
    def test_s1_fix3_an_object_no_control_event_names_still_fails(self):
        # Rule O, closed direction: only the exact ids the control Runs' own new events carry in the product's fields
        # leave the readback; any other new object still fails BACKFILL_INVARIANT by exactly itself.
        import candidate_readback
        extra=b'{"extra":"no control event names this"}'
        cases=(('unnamed',None),
               ("another Run's new event",lambda db,artifact,sha:self.event(db,30,'R','team.binding_blocked',
                   {'probe_artifact_id':artifact,'probe_sha256':sha})),
               ('a field the product never names an object by',lambda db,artifact,sha:self.event(db,30,'CTL','run.result',
                   {'probe_artifact_id':artifact,'probe_sha256':sha})),
               ('a fixture event moved to the control Run',lambda db,artifact,sha:self.write(db,
                   "UPDATE events SET run_id='CTL',kind='team.binding_blocked',payload_json='"
                   +json.dumps({'probe_artifact_id':artifact,'probe_sha256':sha})+"' WHERE seq=6")))
        for why,name in cases:
            with self.subTest(why=why):
                helper,project,db,readback=self.store()
                before,_=candidate_readback.outbox_before(helper,db,readback)
                self.settle(db);self.control(db,seq=7);expected=self.named(project,db)
                sha,path,size=self.put(project,extra);artifact=self.register(db,sha,path,size,metadata=False)
                if name:name(db,artifact,sha)
                (bad,facts),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
                got={b['field']:(b['expected'],b['actual']) for b in bad if b['field'].startswith(('artifacts','references'))}
                self.assertEqual(got['artifacts.rows'],(1,2),why)
                self.assertEqual(got[f'artifacts_by_bytes.{size}'],(None,1),why)
                self.assertEqual(got[f'references.unreferenced_by_bytes.{size}'],(None,1),why)
                self.assertEqual(got['artifacts.bytes'],(len(self.FIXTURE_OBJECT),len(self.FIXTURE_OBJECT)+size),why)
                self.assertEqual({b['code'] for b in bad},{'BACKFILL_INVARIANT'},why)
                self.assertEqual(sorted(got),sorted(['artifacts.bytes','artifacts.digest','artifacts.rows',
                    f'artifacts_by_bytes.{size}',f'references.unreferenced_by_bytes.{size}']),why)
                self.assertEqual(facts['control']['objects'],expected,why)
    def test_s1_fix3_a_control_object_that_does_not_match_its_row_fails(self):
        # Rule O: a control object counted apart is still checked: its file against its row (sha256 and bytes:
        # objects.mismatched; absent: objects.missing) and its row against the event naming it (probe_sha256), each
        # BACKFILL_INVARIANT by exactly that field.
        import candidate_readback
        for why in ('bytes','missing','row'):
            with self.subTest(why=why):
                helper,project,db,readback=self.store()
                before,_=candidate_readback.outbox_before(helper,db,readback)
                self.settle(db);self.control(db,seq=7);expected=self.named(project,db)
                first=expected[0];path=project/first['artifact_id'].split(':',1)[1]
                if why=='bytes':path.write_bytes(path.read_bytes()+b' ')
                elif why=='missing':path.unlink()
                else:self.write(db,"UPDATE events SET payload_json=json_set(payload_json,'$.probe_sha256','"+'f'*64+"') WHERE seq=11")
                (bad,facts),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
                field={'bytes':'objects.mismatched','missing':'objects.missing',
                       'row':f"control.objects.{first['artifact_id']}"}[why]
                self.assertEqual(self.fields(bad),[('BACKFILL_INVARIANT',field)],why)
                self.assertEqual([o['artifact_id'] for o in facts['control']['objects']],[o['artifact_id'] for o in expected],why)
        # An artifact id a control event names that has no row is no object of the control Run: it fails too.
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db);self.control(db,seq=7)
        self.event(db,30,'CTL','team.binding_blocked',{'probe_artifact_id':'0'*64+':nowhere','probe_sha256':'0'*64})
        (bad,_facts),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        self.assertEqual(self.fields(bad),[('BACKFILL_INVARIANT','control.objects.'+'0'*64+':nowhere')])
    def test_s1_fix4_an_object_the_size_of_a_probe_with_metadata_still_fails(self):
        # T10S1-R-501 (rule O, no match by size): an object no control event names, whose byte size equals a probe
        # object's and which has a ui_object_metadata row, is still BACKFILL_INVARIANT on the artifacts readback
        # (rows, bytes, digest, artifacts_by_bytes, references) and still changes the index digest against the kill
        # clone. Excluding ui_object_metadata by bytes, or artifacts by bytes, would hide it.
        import candidate_readback
        helper,project,db,readback=self.store()
        before,_=candidate_readback.outbox_before(helper,db,readback)
        self.settle(db);self.control(db,seq=7);expected=self.named(project,db)
        probe=self.PROBES[0]
        extra=probe.replace(b'codex',b'c0dex',1)
        self.assertEqual(len(extra),len(probe));self.assertNotEqual(extra,probe)
        sha,path,size=self.put(project,extra);self.register(db,sha,path,size,metadata=True)
        self.assertEqual(size,expected[0]['bytes']);self.assertEqual(size,60)
        (bad,facts),ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
        got={b['field']:(b['expected'],b['actual']) for b in bad if b['field'].startswith(('artifacts','references'))}
        self.assertEqual(got['artifacts.rows'],(1,2))
        self.assertEqual(got[f'artifacts_by_bytes.{size}'],(None,1))
        self.assertEqual(got[f'references.unreferenced_by_bytes.{size}'],(None,1))
        self.assertEqual(got['artifacts.bytes'],(len(self.FIXTURE_OBJECT),len(self.FIXTURE_OBJECT)+size))
        self.assertEqual({b['code'] for b in bad},{'BACKFILL_INVARIANT'})
        self.assertEqual(sorted(got),sorted(['artifacts.bytes','artifacts.digest','artifacts.rows',
            f'artifacts_by_bytes.{size}',f'references.unreferenced_by_bytes.{size}']))
        self.assertEqual(facts['control']['objects'],expected)
        kill_helper,kill_project,kill_db,kill_readback=self.store()
        kill_before,_=candidate_readback.outbox_before(kill_helper,kill_db,kill_readback)
        self.settle(kill_db)
        (kill_bad,_kill_facts),kill_ix,_=self.run_all(kill_helper,kill_project,kill_db,kill_readback,kill_before)
        self.assertEqual(kill_bad,[])
        self.assertNotEqual(ix['digest'],kill_ix['digest'])
        self.assertEqual(ix['tables']['ui_object_metadata']['rows'],kill_ix['tables']['ui_object_metadata']['rows']+1)
        self.assertNotEqual(ix['tables']['ui_object_metadata']['sha256'],kill_ix['tables']['ui_object_metadata']['sha256'])
    def test_s1_fix4_a_null_artifact_id_and_a_null_object_sha256_are_kept_with_control_objects(self):
        # T10S1-R-502 (rule N at the two outside() sites the NULL-run_id test never reaches): with control objects,
        # artifacts_by_bytes excludes by artifact_id and index_digest by object_sha256. Each NOT IN keeps a row whose
        # column is NULL. artifact_id is a TEXT PRIMARY KEY without NOT NULL (001_initial.sql), so a NULL id is a real
        # row; object_sha256 is NOT NULL in the product schema and NULL here only in this relaxed copy, to pin the
        # statement. A bare NOT IN drops either row.
        import candidate_readback
        from unittest import mock
        helper,project,db,_readback=self.store()
        self.settle(db);self.control(db,seq=7);expected=self.named(project,db)
        runs=frozenset({'CTL'});arts=frozenset(o['artifact_id'] for o in expected if o['artifact_id'])
        self.assertTrue(arts)
        objects=project/'.hoh/objects'
        apart=candidate_readback.fixture_fields(helper,db,objects,self.H,mode='--readonly',control_runs=runs,
                                                control_artifacts=arts)
        ix_apart=candidate_readback.index_digest(helper,db,self.H,mode='--readonly',control_runs=runs)
        data=b'null-id';sha,path,size=self.put(project,data)
        self.assertNotIn(size,{o['bytes'] for o in expected})
        self.write(db,"INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES "
                      f"(NULL,'{sha}','{path}',{size},'application/json')",
                   "INSERT INTO ui_object_metadata(object_sha256,bytes) VALUES (NULL,1)")
        seen=[];real=candidate_readback.select
        def spy(h,d,sql,*a,**k):
            seen.append(sql);return real(h,d,sql,*a,**k)
        with mock.patch.object(candidate_readback,'select',spy):
            now=candidate_readback.fixture_fields(helper,db,objects,self.H,mode='--readonly',control_runs=runs,
                                                  control_artifacts=arts)
            ix=candidate_readback.index_digest(helper,db,self.H,mode='--readonly',control_runs=runs)
        self.assertEqual(now['artifacts']['rows'],apart['artifacts']['rows']+1)
        self.assertNotIn(str(size),apart['artifacts_by_bytes'])
        self.assertEqual(now['artifacts_by_bytes'].get(str(size)),1)
        self.assertEqual(ix['tables']['ui_object_metadata']['rows'],ix_apart['tables']['ui_object_metadata']['rows']+1)
        self.assertNotEqual(ix['tables']['ui_object_metadata']['sha256'],ix_apart['tables']['ui_object_metadata']['sha256'])
        self.assertTrue(any('artifact_id IS NULL OR artifact_id NOT IN (' in s for s in seen))
        self.assertTrue(any('object_sha256 IS NULL OR object_sha256 NOT IN (' in s for s in seen))
        guarded=re.compile(r'\(([\w.]+) IS NULL OR \1 NOT IN \(')
        for sql in seen:
            if 'artifact_id NOT IN (' in sql or 'object_sha256 NOT IN (' in sql:
                self.assertEqual(len(guarded.findall(sql)),sql.count('NOT IN ('),sql)
    def test_s1_fix4_a_binding_event_without_probe_sha256_fails_control_objects(self):
        # T10S1-R-503: a team.binding_* event with probe_artifact_id set and probe_sha256 missing or null must fail
        # control.objects.<id> (docs/m4-fixture-verification.md: probe_sha256 equals that row's sha256). Skipping the
        # claim when the field is absent leaves bad empty. The object stays listed: its row and file still match.
        import candidate_readback
        cases=(('team.binding_blocked','missing'),('team.binding_blocked','null'),
               ('team.binding_change_pending','null'),('team.binding_fallback','missing'))
        for kind,how in cases:
            with self.subTest(kind=kind,how=how):
                helper,project,db,readback=self.store()
                before,_=candidate_readback.outbox_before(helper,db,readback)
                self.settle(db);self.control(db,seq=7)
                sha,path,size=self.put(project,f'{{"probe":"{kind}-{how}"}}'.encode())
                artifact=self.register(db,sha,path,size)
                payload={'probe_artifact_id':artifact}
                if how=='null':payload['probe_sha256']=None
                self.event(db,10,'CTL',kind,payload)
                (bad,facts),_ix,_=self.run_all(helper,project,db,readback,before,control_runs=frozenset({'CTL'}))
                self.assertEqual(self.fields(bad),[('BACKFILL_INVARIANT',f'control.objects.{artifact}')],(kind,how,bad))
                claim=next(b for b in bad if b['field']==f'control.objects.{artifact}')
                self.assertEqual(claim['expected'],{'seq':10,'sha256':None},(kind,how))
                self.assertEqual(claim['actual'],sha,(kind,how))
                self.assertEqual([o['artifact_id'] for o in facts['control']['objects']],[artifact],(kind,how))

class Low18(unittest.TestCase):
    """M4 low package 18 (P-A10b-1, P-A10b-2): the R1 group-teardown lows and the C5 tool residuals."""
    def manifest(self):
        m=lifecycle.Manifest({});self.addCleanup(m.close);return m

    def guardian(self):
        import guardian
        d=tmpdir(self);(d/'state').mkdir();g=guardian.Guardian(d/'state',d/'sock')
        g.hello={'exec_id':'low18','deadlines':{'work_mono':time.monotonic()+10,'cleanup_mono':time.monotonic()+30,
                  'segment_deadline_mono':time.monotonic()+20},'declared_cgroups':[]}
        g.manifest=lifecycle.Manifest({});g.sample_start=time.monotonic()
        self.addCleanup(g.manifest.close)
        return g

    def test_low18_r1_004_a_row_keeps_the_group_of_its_first_registration(self):
        # M4T03R1-004: re-registering a scope registered without a group (same name and cgroup) with group=release moved
        # it into the release group, its role with it, past group_snapshot's alias check: a teardown would then stop the
        # work scope. The reverse let a release row's fields change while it kept its group. A row's group is the one of
        # its first registration.
        m=self.manifest();cg=lifecycle.cgroup_of(os.getpid())
        m.register({'kind':'scope','name':'hoh-m4-work-x.scope','cgroup':cg,'role':'work'})
        with self.assertRaisesRegex(ValueError,'group'):
            m.register({'kind':'scope','name':'hoh-m4-work-x.scope','cgroup':cg,'role':'outer','group':'release'})
        self.assertEqual((m.scopes[0].get('group'),m.scopes[0]['role']),(None,'work'),m.scopes)
        self.assertEqual(m.group_snapshot('release').scopes,[])
        m.register({'kind':'scope','name':'hoh-m4-manager-y.scope','role':'outer','group':'release'})
        with self.assertRaisesRegex(ValueError,'group'):
            m.register({'kind':'scope','name':'hoh-m4-manager-y.scope','cgroup':cg,'role':'work'})
        y=next(s for s in m.scopes if s['name']=='hoh-m4-manager-y.scope')
        self.assertEqual((y['group'],y['role'],y['cgroup']),('release','outer',None),y)
        # The intent and then its cgroup, both in the release group: the legal two-step registration stays.
        m.register({'kind':'scope','name':'hoh-m4-manager-y.scope','cgroup':cg,'role':'outer','group':'release'})
        self.assertEqual((y['group'],y['cgroup']),('release',lifecycle.cgroup_path(cg)),y)

    def test_low18_r1_005_an_exception_after_the_group_stop_still_ends_the_teardown(self):
        # M4T03R1-005: an exception after the group stop (here the snapshot's describe()) escaped the worker before
        # teardown_proof was set, so `teardown` polled until the segment deadline and the failure read as a timeout.
        from unittest.mock import patch
        g=self.guardian();held=[]
        real_teardown=lifecycle.Manifest.group_teardown
        def watching(self,*a,**k):
            # LOW18-R-102: group_teardown runs while the cleanup gate is held. describe() itself runs after the release.
            held.append(g.cleanup_gate.acquire(blocking=False))
            return real_teardown(self,*a,**k)
        def broken(self):raise RuntimeError('describe failed (low18)')
        with patch.object(lifecycle.Manifest,'describe',broken), \
             patch.object(lifecycle.Manifest,'group_teardown',watching):
            self.assertTrue(g.handle({'op':'teardown','group':'release'},[])['ok'])
            g.teardown_thread.join(5)
        self.assertFalse(g.teardown_thread.is_alive())
        status=g.handle({'op':'teardown_status'},[])
        self.assertTrue(status['done'],status)
        proof=status['proof']
        self.assertEqual((proof['ok'],proof.get('reason')),(False,'TEARDOWN_WORKER_ERROR'),proof)
        self.assertIn('describe failed (low18)',' '.join(proof.get('problems',[])),proof)
        self.assertEqual(proof.get('exec_id'),'low18',proof)
        disk=json.loads((g.state/'teardown.json').read_text())
        self.assertEqual((disk['ok'],disk['reason']),(False,'TEARDOWN_WORKER_ERROR'),disk)
        # LOW18-R-102: the cleanup gate is held across group_teardown (describe could not take it) and given back
        # after snapshot.close(), including when close raises.
        self.assertEqual(held,[False],held)
        self.assertTrue(g.cleanup_gate.acquire(blocking=False),'the gate was not released after teardown')
        g.cleanup_gate.release()
        g2=self.guardian()
        def raising_close(self):raise RuntimeError('close failed (low18)')
        with patch.object(lifecycle.Manifest,'close',raising_close):
            self.assertTrue(g2.handle({'op':'teardown','group':'release'},[])['ok'])
            g2.teardown_thread.join(5)
        self.assertFalse(g2.teardown_thread.is_alive())
        self.assertTrue(g2.cleanup_gate.acquire(blocking=False),'the gate leaked when snapshot.close() raised')
        g2.cleanup_gate.release()

    def protected(self):
        base=tmpdir(self).resolve()
        paths={'checkout':base/'checkout','out':base/'out','evidence':base/'evidence','fixture_root':base/'fixture'}
        for p in paths.values():(p/'keep').mkdir(parents=True)
        return base,paths

    def test_low18_r1_006_a_root_on_a_protected_path_is_never_registered_nor_removed(self):
        # M4T03R1-006: a registered root was rmtree'd without a look at the fixture root, the evidence directory, the
        # wrapper's --out or the checkout. A root that is one of them or holds one is refused; so is one inside the
        # fixture root, the evidence directory or --out. The checkout, including its target/ scratch, is not an allowed
        # scratch parent either (DC-LOW18-ROOTS): deny by default.
        base,paths=self.protected()
        m=self.manifest();m.protected_paths={k:str(v) for k,v in paths.items()}
        refused=[base,*paths.values(),paths['out']/'keep',paths['evidence']/'keep',paths['fixture_root']/'keep']
        for root in refused:
            with self.subTest(root=str(root)):
                with self.assertRaisesRegex(ValueError,'protected'):
                    m.register({'kind':'root','path':str(root),'group':'release'})
        self.assertEqual(m.roots,[])
        # DC-LOW18-ROOTS: the checkout, including its target/ scratch, is not an allowed scratch parent. A root there
        # is refused at registration and left in place. (Was registered and removed; that exception is the R-150 hole.)
        legal=paths['checkout']/'target'/'m4-low18';legal.mkdir(parents=True)
        with self.assertRaisesRegex(ValueError,'allowed scratch|protected'):
            m.register({'kind':'root','path':str(legal),'group':'release'})
        self.assertFalse(any(r['path']==str(legal.resolve()) for r in m.roots),m.roots)
        self.assertTrue(legal.is_dir())
        # A row that reached a manifest some other way (an older persisted one) is never removed either.
        m.roots.append({'path':str(paths['fixture_root']/'keep'),'group':'release'})
        snapshot=m.group_snapshot('release');self.addCleanup(snapshot.close)
        proof=snapshot.group_teardown(time.monotonic()+10)
        rows={r['path']:r['result'] for r in proof['steps']['roots']}
        self.assertTrue(rows[str(paths['fixture_root']/'keep')].startswith('refused'),rows)
        self.assertFalse(proof['ok'],proof)
        self.assertTrue((paths['fixture_root']/'keep').is_dir())
        self.assertTrue(legal.is_dir())
        # The full cleanup and a manifest restored from its description keep the same paths.
        restored=lifecycle.Manifest.restore({},m.describe());self.addCleanup(restored.close)
        self.assertEqual(restored.protected_paths,m.protected_paths)
        restored.roots=[{'path':str(paths['evidence']/'keep')}]
        proof=restored.cleanup(time.monotonic()+10)
        self.assertTrue(proof['steps']['roots'][0]['result'].startswith('refused'),proof['steps']['roots'])
        self.assertFalse(proof['ok'],proof);self.assertTrue((paths['evidence']/'keep').is_dir())

    def test_low18_r1_008_the_teardown_record_has_each_process_and_cgroup_stop_time(self):
        # M4T03R1-008: only units carried a stop time (stopped_mono); ADR-042 decision 4 step 2 records each object's.
        # A registered process and the attempt cgroup of the product cancel now carry theirs.
        from unittest.mock import patch
        child=subprocess.Popen(['sleep','60']);self.addCleanup(child.wait);self.addCleanup(lambda:child.poll() is None and child.kill())
        m=self.manifest()
        start,cg=locks.start_time(child.pid),lifecycle.process_cgroup(child.pid)  # Q-N1: the row held through verify
        m.processes.append({'pid':child.pid,'start':start,'role':'outer-scope-main',
                            'fd':lifecycle.verify(lifecycle.Claim(child.pid,start,cg),'the test child'),'group':'release'})
        m.cgroups.append({'path':'/hoh-m4-low18-attempt','dev':1,'ino':1,'role':'attempt','group':'release'})
        killed=set();marks={}
        def fake_state(path,ident):return 'empty' if path in killed else 'populated'
        def fake_kill(path,ident):
            killed.add(path);marks['kill']=time.monotonic();return 'killed'
        orig_send=lifecycle.send
        def fake_send(fd,sig):
            out=orig_send(fd,sig)
            if sig==signal.SIGKILL:marks['send']=time.monotonic()
            return out
        before=time.monotonic()
        with patch.object(lifecycle,'cgroup_state',fake_state),patch.object(lifecycle,'cgroup_kill',fake_kill), \
             patch.object(lifecycle,'send',fake_send):
            proof=m.group_teardown(time.monotonic()+10)
        after=time.monotonic()
        self.assertTrue(proof['ok'],proof)
        procs=proof['steps']['processes'];cancel=proof['steps']['product_cancel']['cgroups']
        self.assertEqual([r['result'] for r in procs],['ended'],procs)
        for row in procs+cancel:
            self.assertIsInstance(row.get('ended_mono'),float,row)
            self.assertTrue(before<=row['ended_mono']<=after,(before,row,after))
        # LOW18-R-101: the stop time is after the kill returned, not a stamp taken before it. A mutant that records
        # ended_mono before cgroup.kill / SIGKILL fails this and still passes the window above.
        self.assertGreaterEqual(cancel[0]['ended_mono'],marks['kill'],(cancel[0],marks))
        self.assertGreaterEqual(procs[0]['ended_mono'],marks['send'],(procs[0],marks))

    def test_low18_r1_009_a_registration_records_the_serve_loop_span_it_took(self):
        # M4T03R1-009: a group unit's registration asks its manager (systemctl show, up to 15 s) inside the serve loop,
        # so a slow answer leaves a sampling gap (observation_gap: NOISE, fail closed). The gap is now a recorded fact:
        # the register line carries the serve loop's span in the registration, which a gap in noise-samples.jsonl is
        # matched to. Taking the call off the loop is left to a decision (.hoh-dev/self-tests/m4-low18/items.md).
        from unittest.mock import patch
        g=self.guardian();cg=lifecycle.cgroup_of(os.getpid())
        def slow(self,name,runtime_dir=None,props=lifecycle.PROPS,bound_s=None):
            time.sleep(0.3);return {'exit':0,'ControlGroup':cg,'InvocationID':'inv-low18','MainPID':'0'}
        item={'kind':'unit','name':'hoh-m4-low18.service','runtime_dir':'/run/user/0','role':'host','group':'release'}
        with patch.object(lifecycle.Manifest,'scope_state',slow):
            reply=g.handle({'op':'register','item':item},[])
        self.assertTrue(reply['ok'],reply)
        lines=[json.loads(x) for x in (g.state/'guardian.jsonl').read_text().splitlines()]
        line=[x for x in lines if x['event']=='register'][-1]
        span=line.get('serve_loop_mono')
        self.assertIsInstance(span,list,line)
        self.assertGreaterEqual(span[1]-span[0],0.3,line)
        self.assertLessEqual(span[0],line['mono'],line)

    def test_low18_r1_106_an_unwrapped_start_never_joins_an_old_execution_marker(self):
        # M4T03R1-106: without HOH_M4_EXEC_ID, `begin` (the execution's start in cargo-tests.sh) took the exec_id of the
        # .m4-run.json an earlier execution left in the evidence directory. The start refuses that marker; this
        # execution's own writers still meet at the marker its start wrote (the parallel rendezvous).
        import collect
        from unittest.mock import patch
        ev=tmpdir(self)
        env={k:v for k,v in os.environ.items() if k not in ('HOH_M4_EXEC_ID','HOH_M4_LOCKS','HOH_M4_GUARDIAN','HOH_M4_OUT')}
        env.update(HOH_EVIDENCE_DIR=str(ev),PYTHONDONTWRITEBYTECODE='1')
        first=subprocess.run(CLI+['begin'],env=env,capture_output=True,text=True,timeout=30)
        self.assertEqual(first.returncode,0,first.stderr)
        run=json.loads((ev/'.m4-run.json').read_text())
        with patch.dict(os.environ,{k:v for k,v in os.environ.items() if k!='HOH_M4_EXEC_ID'},clear=True):
            self.assertEqual(collect.begin(ev),run,'a writer of the same execution joins its marker')
        again=subprocess.run(CLI+['begin'],env=env,capture_output=True,text=True,timeout=30)
        self.assertEqual(again.returncode,1,again.stdout+again.stderr)
        self.assertIn('old execution',again.stderr)
        self.assertEqual(json.loads((ev/'.m4-run.json').read_text()),run)

    def test_low18_r1_107_p95_is_the_9500th_of_10000_sorted_latencies(self):
        # M4T03R1-107: every p95 test used one latency for all samples, so an index off by one (9500 for 9499) passed.
        # 500 samples over the bound keep p95 at the bound (PASS); 501 put it over (FAIL LATENCY).
        import derive
        facts={'status':'PASS','committed_seqs':list(range(10000)),'received_seqs':list(range(10000)),
               'inputs':[{'accepted_seq':n,'queued_seq':n+100,'rejected_seq':n+200} for n in range(100)],
               'kinds':{'tool':1,'decision':1,'acceptance':1},'clock':{'agent_boot_id':'boot','driver_boot_id':'boot',
               'agent_time_ns':1,'driver_time_ns':1},'auth':{'valid':200,'missing':403,'wrong':403,'host':403}}
        def run(slow):
            lat=lambda n:600_000_000 if n>=10000-slow else 500_000_000  # noqa: E731
            samples=[{'seq':n,'marker':n,'emit_mono_ns':n*10**9,'receive_mono_ns':n*10**9+lat(n),'latency_ns':lat(n)}
                     for n in range(10000)]
            return derive.evaluate('sse_fast',samples,facts)
        self.assertEqual(run(500),{'status':'PASS'})
        got=run(501)
        self.assertEqual((got['status'],got['reason'],got['p95_ns']),('FAIL','LATENCY',600_000_000),got)

    def _allow(self,tag):
        """One direct child of the project-disk parent, the only shape DC-LOW18-ROOTS allows a root to have."""
        from fixture import disk
        path=disk.DISK_PARENT/f'm4spec-low18g1-{os.getpid()}-{tag}'
        path.mkdir()
        self.addCleanup(lambda p=path: shutil.rmtree(p) if p.exists() else None)
        return path

    def test_low18_r150_an_evidence_sentinel_inside_the_checkout_survives_cleanup(self):
        # LOW18-R-150: hello's protected set does not yet name the evidence directory run_check sets later, and a root
        # inside the checkout was legal. Cleanup then removed the evidence parent, sentinel included.
        base=tmpdir(self);checkout=base/'checkout'
        ev=checkout/'.hoh-dev'/'integration'/'artifacts';ev.mkdir(parents=True);(ev/'keep').write_text('sentinel')
        m=self.manifest()
        m.protected_paths={'checkout':str(checkout),'out':str(checkout/'.hoh-dev'/'integration.wrapper'),
                           'fixture_root':str(base/'fixture')}
        parent=ev.parent;st=parent.stat()
        m.roots.append({'path':str(parent.resolve()),'group':'release','dev':st.st_dev,'ino':st.st_ino})
        proof=m.cleanup(time.monotonic()+10)
        self.assertTrue((ev/'keep').exists(),'evidence sentinel removed')
        self.assertFalse(proof['ok'],proof)
        result=proof['steps']['roots'][0]['result']
        self.assertTrue(result.startswith(('refused','not_proven')),result)
        with self.assertRaisesRegex(ValueError,'allowed scratch|protected'):
            m.register({'kind':'root','path':str(parent),'group':'release'})

    def test_low18_r151_a_replaced_directory_keeps_both_inodes(self):
        # LOW18-R-151: removal followed the path. Renaming the registered directory away and creating a new one at the
        # same path deleted the newcomer. Both inodes stay, and the cleanup is not proven.
        root=self._allow('swap');(root/'keep').write_text('original')
        m=self.manifest();m.register({'kind':'root','path':str(root),'group':'release'})
        row=m.roots[-1];st=root.stat();row['dev'],row['ino']=st.st_dev,st.st_ino
        held=root.with_name(root.name+'-held');root.rename(held)
        self.addCleanup(lambda: shutil.rmtree(held) if held.exists() else None)
        root.mkdir();(root/'unrelated').write_text('replacement')
        self.assertNotEqual(root.stat().st_ino,held.stat().st_ino)
        proof=m.cleanup(time.monotonic()+10)
        self.assertTrue(root.exists() and (root/'unrelated').is_file(),'the replacement directory was removed')
        self.assertTrue(held.exists() and (held/'keep').is_file(),'the original directory was removed')
        self.assertFalse(proof['ok'],proof)
        self.assertTrue(proof['steps']['roots'][0]['result'].startswith('not_proven'),proof['steps']['roots'])

    def test_low18_r151_a_mount_boundary_inside_the_root_is_kept(self):
        # The same removal walks a child whose st_dev differs (a mount) and must stop before deleting anything.
        from unittest.mock import patch
        root=self._allow('mount');child=root/'child';child.mkdir();(child/'keep').write_text('mounted')
        m=self.manifest();m.register({'kind':'root','path':str(root),'group':'release'})
        row=m.roots[-1];st=root.stat();row['dev'],row['ino']=st.st_dev,st.st_ino
        ino=child.stat().st_ino
        def shift(st):
            if st.st_ino!=ino:return st
            seq=list(st);seq[2]=st.st_dev+1;return os.stat_result(tuple(seq))
        # Patch os.stat only. Removal on the unfixed code uses lstat/fstat (shutil.rmtree) and still deletes;
        # the fixed scan reads each child with os.stat(..., dir_fd=, follow_symlinks=False).
        real_stat=os.stat
        with patch.object(lifecycle.os,'stat',lambda *a,**k: shift(real_stat(*a,**k))):
            proof=m.cleanup(time.monotonic()+10)
        self.assertTrue((child/'keep').is_file(),'a mount boundary was deleted')
        self.assertFalse(proof['ok'],proof)
        self.assertTrue(proof['steps']['roots'][0]['result'].startswith('not_proven'),proof['steps']['roots'])

    def test_low18_r158_a_legacy_manifest_keeps_its_roots(self):
        # LOW18-R-158: a describe() from before protected_paths existed restores as an empty protected set and then
        # removes the roots. Missing protected_paths, or a root row with no identity, keeps the directory.
        legacy_dir=tmpdir(self)/'legacy';legacy_dir.mkdir();(legacy_dir/'keep').write_text('legacy')
        m=lifecycle.Manifest.restore({},{'roots':[{'path':str(legacy_dir),'group':'release'}],'protected':[]})
        self.addCleanup(m.close)
        proof=m.cleanup(time.monotonic()+10)
        self.assertTrue((legacy_dir/'keep').exists(),'a legacy manifest removed its root')
        self.assertFalse(proof['ok'],proof)
        self.assertTrue(proof['steps']['roots'][0]['result'].startswith('not_proven'),proof['steps']['roots'])
        bare=self._allow('noid');(bare/'keep').write_text('noid')
        m2=self.manifest();m2.roots.append({'path':str(bare),'group':'release'})
        proof=m2.cleanup(time.monotonic()+10)
        self.assertTrue((bare/'keep').exists(),'a root with no identity was removed')
        self.assertTrue(proof['steps']['roots'][0]['result'].startswith('not_proven'),proof['steps']['roots'])

    def test_low18_roots_an_allow_listed_root_records_its_identity_and_is_removed(self):
        root=self._allow('ok');(root/'gone').write_text('x')
        m=self.manifest();rec=m.register({'kind':'root','path':str(root),'group':'release'})
        self.assertEqual((rec.get('dev'),rec.get('ino')),(root.stat().st_dev,root.stat().st_ino),rec)
        proof=m.cleanup(time.monotonic()+10)
        self.assertEqual(proof['steps']['roots'][0]['result'],'removed',proof)
        self.assertFalse(root.exists())
        self.assertTrue(proof['ok'],proof)

    def test_low18_r159_a_sibling_prefix_symlink_or_dotdot_is_not_a_path_prefix(self):
        # LOW18-R-159: protected-path checks resolve and compare directory containment. A sibling whose name merely
        # starts with the protected name is not inside it; a symlink and a `..` that land on the checkout are.
        from fixture import disk
        guard=self._allow('guard')
        sib=disk.DISK_PARENT/f'{guard.name}-sib'
        sib.mkdir();self.addCleanup(lambda: shutil.rmtree(sib) if sib.exists() else None)
        m=self.manifest();m.protected_paths={'evidence':str(guard)}
        rec=m.register({'kind':'root','path':str(sib),'group':'release'})
        self.assertEqual(rec['path'],str(sib.resolve()),rec)
        link=disk.DISK_PARENT/f'm4spec-low18g1-{os.getpid()}-sym'
        link.symlink_to(ROOT);self.addCleanup(lambda: link.unlink() if link.is_symlink() else None)
        m.protected_paths={'checkout':str(ROOT)}
        with self.assertRaisesRegex(ValueError,'allowed scratch|protected'):
            m.register({'kind':'root','path':str(link),'group':'release'})
        escaped=disk.DISK_PARENT/f'm4spec-low18g1-{os.getpid()}-dot'/ '..'/ROOT.name
        with self.assertRaisesRegex(ValueError,'allowed scratch|protected'):
            m.register({'kind':'root','path':str(escaped),'group':'release'})
        # A lexical `..` that resolves to an allowed sibling is that sibling, not a path inside the checkout.
        outside=self._allow('outside')
        lexical=disk.DISK_PARENT/ROOT.name/'..'/outside.name
        rec=m.register({'kind':'root','path':str(lexical),'group':'release'})
        self.assertEqual(rec['path'],str(outside.resolve()),rec)

    def test_low18_r156_an_unwrapped_start_that_loses_the_exclusive_create_is_refused(self):
        # LOW18-R-156: FileExistsError on the starter's exclusive create used to call begin() again without start=True
        # and join the winner. The starter is refused; a later writer of the same execution still joins.
        import collect
        from unittest.mock import patch
        ev=tmpdir(self);marker=ev/'.m4-run.json'
        real_exists,real_open=Path.exists,Path.open
        def exists(self):
            return real_exists(self)
        def open_lose(self,mode='r',*a,**k):
            if self==marker and 'x' in str(mode):
                fd=os.open(marker,os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o644)
                os.write(fd,json.dumps({'exec_id':'winner','nonce':'n','started':{'wall':'t','mono':0}}).encode())
                os.close(fd)
                raise FileExistsError(str(marker))
            return real_open(self,mode,*a,**k)
        with patch.object(Path,'exists',exists),patch.object(Path,'open',open_lose):
            with self.assertRaises(collect.CollectError) as caught:
                collect.begin(ev,start=True)
        self.assertNotIn('not completed',str(caught.exception))
        self.assertEqual(collect.begin(ev)['exec_id'],'winner')

    def test_low18_r160_a_failed_register_records_the_serve_loop_span(self):
        # LOW18-R-160: ValueError/KeyError after a slow scope_state returned before the register line, so the sampling
        # gap had no span to match. The failure path records the same serve_loop_mono.
        from unittest.mock import patch
        g=self.guardian()
        def boom(self,item):
            time.sleep(0.05);raise ValueError('register refused (low18)')
        with patch.object(lifecycle.Manifest,'register',boom):
            reply=g.handle({'op':'register','item':{'kind':'root','path':'/no/such/low18'}},[])
        self.assertFalse(reply['ok'],reply)
        text=(g.state/'guardian.jsonl').read_text() if (g.state/'guardian.jsonl').exists() else ''
        regs=[json.loads(x) for x in text.splitlines() if x.strip() and json.loads(x).get('event')=='register']
        self.assertTrue(regs,'the failure path recorded no register line')
        span=regs[-1].get('serve_loop_mono')
        self.assertIsInstance(span,list,regs[-1])
        self.assertGreaterEqual(span[1]-span[0],0.05,regs[-1])

    def test_low18_r200_a_dangling_and_an_outside_symlink_are_removed_with_the_root(self):
        # LOW18-R-200: chmod(dir_fd=, follow_symlinks=False) raises ValueError on a symlink (Python 3.14) and that
        # exception leaves remove_root. The root, dangling link included, is removed; the outside target stays.
        outside=tmpdir(self)/'kept';outside.write_text('untouched');ino=outside.stat().st_ino
        root=self._allow('r200')
        (root/'dangling').symlink_to('no-such-low18-r200')
        (root/'out').symlink_to(outside)
        m=self.manifest();m.register({'kind':'root','path':str(root),'group':'release'})
        proof=m.cleanup(time.monotonic()+10)
        self.assertEqual(proof['steps']['roots'][0]['result'],'removed',proof)
        self.assertTrue(proof['ok'],proof)
        self.assertFalse(root.exists())
        self.assertTrue(outside.is_file() and outside.stat().st_ino==ino and outside.read_text()=='untouched')

    def test_low18_r200_rm_fd_unlinks_fifo_socket_symlink_file_and_dir(self):
        # LOW18-R-200: no exception leaves _rm_fd for an entry made without privileges. Unlink needs only the parent.
        import socket
        outside=tmpdir(self)/'kept-dir';outside.mkdir();(outside/'secret').write_text('stay')
        root=self._allow('r200b')
        (root/'file').write_text('f');(root/'file').chmod(0o000)
        os.mkfifo(root/'fifo')
        sock=socket.socket(socket.AF_UNIX);self.addCleanup(sock.close);sock.bind(str(root/'sock'))
        (root/'dangling').symlink_to('missing')
        (root/'out').symlink_to(outside)
        (root/'dir').mkdir();(root/'dir'/'inner').write_text('i')
        fd=os.open(root,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW)
        try:
            lifecycle._rm_fd(fd)
        finally:
            os.close(fd)
        self.assertEqual(sorted(os.listdir(root)),[])
        self.assertEqual((outside/'secret').read_text(),'stay')

    def _restore_modes(self,*paths):
        def restore(paths=paths):
            for d in paths:
                try:os.chmod(d,0o700)
                except OSError:pass
        self.addCleanup(restore)

    def test_low18_r201_nested_0o500_and_0o000_directories_are_removed(self):
        # LOW18-R-201: a 0o500 subdirectory is entered before it is made writable, so unlinking its file raises
        # PermissionError and the root stays. A 0o000 directory nested under it is removed in the same pass.
        plain=self._allow('r201')
        sub=plain/'ro500';sub.mkdir();(sub/'file').write_text('inner');sub.chmod(0o500)
        self._restore_modes(sub,plain)
        m=self.manifest();m.register({'kind':'root','path':str(plain),'group':'release'})
        proof=m.cleanup(time.monotonic()+10)
        self.assertEqual(proof['steps']['roots'][0]['result'],'removed',proof)
        self.assertTrue(proof['ok'],proof)
        self.assertFalse(plain.exists())
        root=self._allow('r201n')
        outer=root/'ro500';outer.mkdir();(outer/'file').write_text('inner')
        deep=outer/'ro000';deep.mkdir();(deep/'file').write_text('deep')
        deep.chmod(0o000);outer.chmod(0o500)
        self._restore_modes(deep,outer,root)
        m2=self.manifest();m2.register({'kind':'root','path':str(root),'group':'release'})
        proof=m2.cleanup(time.monotonic()+10)
        self.assertEqual(proof['steps']['roots'][0]['result'],'removed',proof)
        self.assertTrue(proof['ok'],proof)
        self.assertFalse(root.exists())

    def test_low18_r201_an_fchmod_failure_keeps_the_root_and_reports_not_proven(self):
        # LOW18-R-201: fchmod of the opened child failing leaves the root, reports not proven, and does not raise.
        from unittest.mock import patch
        root=self._allow('r201f');sub=root/'child';sub.mkdir();(sub/'keep').write_text('x')
        m=self.manifest();m.register({'kind':'root','path':str(root),'group':'release'})
        root_ino=root.stat().st_ino
        real=os.fchmod
        def fail_child(fd,mode):
            if os.fstat(fd).st_ino!=root_ino:
                raise OSError(13,'fchmod refused')
            return real(fd,mode)
        with patch.object(lifecycle.os,'fchmod',fail_child):
            proof=m.cleanup(time.monotonic()+10)
        self.assertTrue(proof['steps']['roots'][0]['result'].startswith('not_proven'),proof)
        self.assertFalse(proof['ok'],proof)
        self.assertTrue(root.is_dir() and (sub/'keep').is_file())

    def test_low18_r251_root_refusal_resolves_a_symlinked_ancestor_and_an_unresolved_protected_path(self):
        # LOW18-R-251: register resolves before it calls root_refusal. A direct call still resolves a symlinked
        # ancestor and an unresolved protected path; skipping .resolve() inside root_refusal would allow both.
        from fixture import disk
        m=self.manifest();m.protected_paths={'checkout':str(ROOT)}
        anc=disk.DISK_PARENT/f'm4t03-r1-integ-low18g2-{os.getpid()}'
        anc.symlink_to(ROOT)
        self.addCleanup(lambda p=anc: p.unlink() if p.is_symlink() else None)
        via=m.root_refusal(str(anc/'m4spec-fake'))
        self.assertIsNotNone(via,'symlinked ancestor resolved inside the checkout')
        self.assertIn('protected',via);self.assertIn('checkout',via)
        real=self._allow('r251')
        alias=disk.DISK_PARENT/f'm4spec-low18g2-{os.getpid()}-alias'
        alias.symlink_to(real)
        self.addCleanup(lambda p=alias: p.unlink() if p.is_symlink() else None)
        m.protected_paths={'evidence':str(alias)}
        held=m.root_refusal(str(real.resolve()))
        self.assertIsNotNone(held,'unresolved protected path')
        self.assertIn('protected',held);self.assertIn('evidence',held)

class Flake52ProcNames(unittest.TestCase):
    """FLAKE-52: a process may give itself any name, including bytes that are not UTF-8 (two Rust tests name one
    b'w\\xffr' on purpose, and the test slot runs them while a bundle lane scans /proc). Reading its stat, comm or
    status as UTF-8 text raises UnicodeDecodeError (a ValueError, which some callers then take for 'gone'). The proc
    helpers read bytes: the fields after the name's last ')' are ASCII, the name keeps its odd bytes as escapes."""
    NAME=b'w\xffr'
    def child(self,name=NAME):
        code=('import ctypes,sys,time\n'
              f'assert ctypes.CDLL(None,use_errno=True).prctl(15,{name!r},0,0,0)==0\n'
              'sys.stdout.write("ready\\n");sys.stdout.flush();time.sleep(60)\n')
        p=subprocess.Popen([sys.executable,'-c',code],stdout=subprocess.PIPE,stdin=subprocess.DEVNULL)
        # Cleanups run last-registered first: kill, then wait, then close; each runs even if one before it raised.
        self.addCleanup(p.stdout.close);self.addCleanup(p.wait);self.addCleanup(lambda:p.poll() is None and p.kill())
        self.assertEqual(p.stdout.readline(),b'ready\n')
        with open(f'/proc/{p.pid}/comm','rb') as f:self.assertEqual(f.read(),name+b'\n','the precondition: its name')
        return p.pid
    def raw_fields(self,pid,tid=None):
        path=f'/proc/{pid}/task/{tid}/stat' if tid is not None else f'/proc/{pid}/stat'
        with open(path,'rb') as f:data=f.read()
        return [x.decode('ascii') for x in data[data.rindex(b')')+1:].split()]
    def test_flake52_a_stat_fields_of_a_process_whose_name_is_not_utf8(self):
        pid=self.child()
        for tid in (None,pid):
            with self.subTest(tid=tid):
                f=proc.stat_fields(pid,tid)
                self.assertEqual(f[19],self.raw_fields(pid,tid)[19]);self.assertEqual(int(f[1]),os.getpid())
        self.assertEqual(proc.start_time(pid),self.raw_fields(pid)[19])
        self.assertTrue(proc.alive_as(pid,self.raw_fields(pid)[19]),'a process whose name is not UTF-8 is alive')
    def test_flake52_d_stat_fields_split_after_the_last_parenthesis_of_a_name_that_has_one(self):
        # FLK5152-R-201: the kernel does not escape ')' or spaces in stat's name; a name that ends one field list
        # early must not shift the fields (the first ')' would give state 'Z' and parent 1 here).
        pid=self.child(b'a) Z 1 (b')
        for tid in (None,pid):
            with self.subTest(tid=tid):
                f=proc.stat_fields(pid,tid)
                self.assertEqual(f,self.raw_fields(pid,tid));self.assertEqual(int(f[1]),os.getpid());self.assertNotEqual(f[0],'Z')
        self.assertTrue(proc.alive_as(pid,self.raw_fields(pid)[19]))
    def test_flake52_b_comm_of_keeps_a_name_that_is_not_utf8_as_escapes(self):
        pid=self.child()
        self.assertEqual(proc.comm_of(pid),'w\\xffr');self.assertEqual(proc.comm_of(pid,pid),'w\\xffr')
        self.assertEqual(proc.comm_of(os.getpid()),Path('/proc/self/comm').read_text().strip(),'a UTF-8 name unchanged')
    def test_flake52_c_status_lines_of_a_process_whose_name_is_not_utf8(self):
        pid=self.child()
        lines=proc.status_lines(pid)
        self.assertEqual(lines[0],'Name:\tw\\xffr')
        self.assertTrue(any(x.startswith('Cpus_allowed_list:') for x in lines),lines[:4])

class GuardianWait(unittest.TestCase):
    """R-155: the wait fails at once and the text includes what the guardian said. No systemd."""

    def test_r155_a_timeout_says_what_the_guardian_said(self):
        said = "guardian-said-marker"
        with self.assertRaises(AssertionError) as caught:
            wait_guardian(lambda: False, -1, "release_build started", lambda: False, lambda: said, death_is_failure=True)
        text = str(caught.exception)
        self.assertIn("release_build started", text)
        self.assertIn(said, text)

    def test_r155_an_unexpected_death_says_what_the_guardian_said(self):
        said = "guardian-said-marker"
        with self.assertRaises(AssertionError) as caught:
            wait_guardian(lambda: False, 0, "the stub runs", lambda: True, lambda: said, death_is_failure=True)
        text = str(caught.exception)
        self.assertIn("the guardian died", text)
        self.assertIn(said, text)

    def test_r155_expecting_the_guardian_to_die_does_not_fail_when_it_has(self):
        wait_guardian(lambda: True, -1, "the guardian died", lambda: True, lambda: "marker", death_is_failure=False)


if __name__=='__main__':unittest.main()
