"""DC-FLAKE68 Amendment 3 (C8): systematic syscall fault matrix and independent oracle for tools/agent_snapshot.py.

Generated from FAULT_MATRIX_WRAPPERS x {first_transient, nth_transient, permanent_eio} x {make, probe_copy, observe_snapshot}.
The oracle shares NO helper with tools/agent_snapshot.py. No live agent CLI, no real install, no ptrace of our own.
"""
from __future__ import annotations
import ast,contextlib,errno,os,signal,subprocess,sys,tempfile,time,unittest
from pathlib import Path
from unittest.mock import patch
from helpers import ROOT
import agent_snapshot as snap
from test_snapshot import StandIn,make_writable,scratch_parent

PY=sys.executable

# ---------------------------------------------------------------- wrapper table (C8)
# Every lifetime/cleanup wrapper in tools/agent_snapshot.py MUST appear here.
# TestWrapperTableCompleteness parses tools/agent_snapshot.py's AST and fails if any _sys_* wrapper is missing
# from this table or if lifetime/cleanup code bypasses a wrapper with a raw OS call.
FAULT_MATRIX_WRAPPERS:tuple[dict,...]=(
    {'name':'waitid','attrs':('_sys_waitid',),'entries':('make','probe_copy'),'transient':errno.EINTR},
    {'name':'wait_waitpid','attrs':('_sys_wait_leader','_sys_waitpid'),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EINTR},
    {'name':'killpg','attrs':('_sys_killpg',),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EAGAIN},
    {'name':'kill','attrs':('_sys_kill',),'entries':('observe_snapshot',),'transient':errno.EAGAIN},
    {'name':'pidfd_open','attrs':('_sys_pidfd_open',),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EMFILE},
    {'name':'pidfd_send_signal','attrs':('_sys_pidfd_send_signal',),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EAGAIN},
    {'name':'proc_listdir','attrs':('_sys_proc_listdir',),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EMFILE},
    {'name':'proc_read','attrs':('_read_proc_stat','_sys_proc_read'),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EAGAIN},
    {'name':'fstat','attrs':('_sys_fstat',),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EAGAIN},
    {'name':'fchmod','attrs':('_sys_fchmod',),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EAGAIN},
    {'name':'unlink','attrs':('_sys_unlink',),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EINTR},
    {'name':'rmdir','attrs':('_sys_rmdir',),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EINTR},
    {'name':'close','attrs':('_sys_close',),'entries':('make','probe_copy','observe_snapshot'),'transient':errno.EINTR},
    {'name':'prctl','attrs':('_sys_prctl',),'entries':('observe_snapshot',),'transient':errno.EMFILE},
)

FAULT_MODES:tuple[str,...]=('first_transient','nth_transient','permanent_eio')
# What each cell really did, by cell name: 'injected' faults, those of them 'before_probe' (no probe had started yet).
CELL_LOG:dict[str,dict]={}
ENTRIES:tuple[str,...]=('make','probe_copy','observe_snapshot')

# Lifetime/cleanup functions that must route the C8 syscalls through the listed wrappers (AST-verified).
LIFETIME_FUNCTIONS:frozenset[str]=frozenset({
    '_waitid_exited','_scan_session_members','_kill_session_member','_drain_session',
    'terminate_group','_terminate_probe','_processes','_child_subreaper','_restore_subreaper',
    '_fchmod_checked','_remove_entry','_unlink_owned','_remove_owned_dir','cleanup_staging',
    '_remove_registered','run_probe','_observe_once','ctime_probe','_refresh_ident_on_fd','_close_owned',
})
LIFETIME_METHODS:frozenset[tuple[str,str]]=frozenset({
    ('_Trace','poll'),('_Trace','scan'),('_Trace','_pin'),('_Trace','_reap_orphans'),
    ('_Trace','finish'),('_Trace','close'),('_Trace','_running'),
})
WRAPPED_OS_CALLS:frozenset[tuple[str,str]]=frozenset({
    ('os','waitid'),('os','waitpid'),('os','killpg'),('os','kill'),('os','pidfd_open'),
    ('signal','pidfd_send_signal'),('os','fstat'),('os','fchmod'),('os','unlink'),('os','rmdir'),('os','close'),
})

# ---------------------------------------------------------------- independent oracle (shares NO helper with agent_snapshot.py)
# Capture unpatched stdlib callables at import time so fault-injection patches never interfere with the oracle itself.
_REAL_READ_BYTES=Path.read_bytes
_REAL_LISTDIR=os.listdir
_REAL_PIDFD_OPEN=os.pidfd_open
_REAL_PIDFD_SEND=signal.pidfd_send_signal
_REAL_CLOSE=os.close

def oracle_read_stat(pid: int) -> dict|None:
    """Independent /proc/<pid>/stat reader (bytes only, FLAKE-52)."""
    try:
        raw=_REAL_READ_BYTES(Path(f'/proc/{pid}/stat'))
        fields=raw.rsplit(b')',1)[1].split()
        return {
            'pid':pid,
            'state':fields[0].decode('ascii','replace'),
            'ppid':int(fields[1]),
            'pgid':int(fields[2]),
            'sid':int(fields[3]),
            'start':int(fields[19]),
        }
    except (OSError,IndexError,ValueError):
        return None

def oracle_live_session_tasks(sid: int) -> list[tuple[int,int,str]]:
    """Independent scan of /proc/<pid>/task/*/stat for ANY live task with sid == sid."""
    found:list[tuple[int,int,str]]=[]
    for name in _REAL_LISTDIR('/proc'):
        if not name.isdigit():continue
        pid=int(name)
        try:tids=_REAL_LISTDIR(f'/proc/{pid}/task')
        except OSError:continue
        for tname in tids:
            if not tname.isdigit():continue
            tid=int(tname)
            try:
                raw=_REAL_READ_BYTES(Path(f'/proc/{pid}/task/{tid}/stat'))
                fields=raw.rsplit(b')',1)[1].split()
            except (OSError,IndexError,ValueError):
                continue
            if int(fields[3])==sid and fields[0] not in (b'Z',b'X',b'x'):
                found.append((pid,tid,fields[0].decode('ascii','replace')))
    return found

def oracle_kill_verified(pid: int, start: int, sid: int|None=None) -> None:
    """Test-only cleanup kill through pidfd after verifying pid, start time and optional sid."""
    if pid<=1:return
    st=oracle_read_stat(pid)
    if st is None or st['start']!=start:return
    if sid is not None and st['sid']!=sid:return
    try:fd=_REAL_PIDFD_OPEN(pid)
    except OSError:return
    try:
        again=oracle_read_stat(pid)
        if again is not None and again['start']==start and (sid is None or again['sid']==sid):
            with contextlib.suppress(OSError):_REAL_PIDFD_SEND(fd,signal.SIGKILL)
    finally:
        _REAL_CLOSE(fd)

def oracle_wait_until(cond, limit: float=4.0) -> bool:
    end=time.monotonic()+limit
    while not cond():
        if time.monotonic()>=end:return False
        time.sleep(0.005)
    return True

def oracle_exc_chain(exc: BaseException|None) -> str:
    if exc is None:return ''
    parts=[];cur:BaseException|None=exc
    while cur is not None and len(parts)<10:
        parts.append(f'{type(cur).__name__}: {cur}')
        for note in getattr(cur,'__notes__',()):parts.append(str(note))
        cur=cur.__cause__ or cur.__context__
    return ' | '.join(parts)

# Challenge-responder probe script (modelled on review3-b audit.py, independent of agent_snapshot.py).
# Modes:
#   same_group       : writes an artifact in $HOME (exercises unlink), forks same-pgid child waiting on challenge, leader exits 0/rc
#   off_group        : writes artifact in $HOME, forks setpgid(0,0) child waiting on challenge, leader exits 0/rc
#   off_then_rejoin  : writes artifact in $HOME, forks setpgid(0,0) child that rejoins orig pgid on 'rejoin-now', then waits on challenge
#   stay_alive       : writes artifact in $HOME, leader itself stays alive waiting on challenge (for observe_snapshot / killpg)
PROBE_SCRIPT=(
    'import os,sys,time\n'
    'from pathlib import Path\n'
    'mode=sys.argv[1];d=Path(sys.argv[2]);exit_rc=int(sys.argv[3])\n'
    'def pub(name,data):\n'
    ' p=d/name;q=d/(name+".tmp");q.write_text(data);q.replace(p)\n'
    'def ident(name):\n'
    ' st=Path("/proc/self/stat").read_bytes().rsplit(b")",1)[1].split()\n'
    ' pub(name,f"{os.getpid()} {int(st[19])} {os.getpgrp()} {os.getsid(0)}")\n'
    'def wait(name,sec):\n'
    ' end=time.monotonic()+sec\n'
    ' while not (d/name).exists() and time.monotonic()<end:time.sleep(0.002)\n'
    ' return (d/name).exists()\n'
    'home=os.environ.get("HOME")\n'
    'if home:\n'
    ' try:\n'
    '  (Path(home)/"eprobe-a.txt").write_text("a")\n'
    '  (Path(home)/"eprobe-b.txt").write_text("b")\n'
    '  (Path(home)/"sub").mkdir(exist_ok=True)\n'
    ' except OSError:pass\n'
    'orig=os.getpgrp();ident("leader")\n'
    'if mode=="stay_alive":\n'
    ' ident("member")\n'
    ' if wait("challenge",8):ident("answer")\n'
    ' os._exit(exit_rc)\n'
    'if mode=="two_off_group":\n'
    ' for idx in (1,2):\n'
    '  if os.fork()==0:\n'
    '   for fd in (0,1,2):\n'
    '    try:os.close(fd)\n'
    '    except OSError:pass\n'
    '   os.setpgid(0,0)\n'
    '   ident(f"member{idx}")\n'
    '   if idx==1:ident("member")\n'
    '   if wait("challenge",8):ident(f"answer{idx}")\n'
    '   os._exit(0)\n'
    ' if not (wait("member1",4) and wait("member2",4)):os._exit(81)\n'
    ' sys.stdout.write("claude 2.1.333\\n");sys.stdout.flush()\n'
    ' os._exit(exit_rc)\n'
    'if os.fork():\n'
    ' if not wait("member",4):os._exit(81)\n'
    ' sys.stdout.write("claude 2.1.333\\n");sys.stdout.flush()\n'
    ' os._exit(exit_rc)\n'
    'for fd in (0,1,2):\n'
    ' try:os.close(fd)\n'
    ' except OSError:pass\n'
    'if mode in ("off_group","off_then_rejoin"):\n'
    ' os.setpgid(0,0)\n'
    'ident("member")\n'
    'if mode=="off_then_rejoin":\n'
    ' if wait("rejoin-now",4):\n'
    '  try:os.setpgid(0,orig)\n'
    '  except OSError:pass\n'
    'if wait("challenge",8):ident("answer")\n'
    'os._exit(0)\n'
)

# ---------------------------------------------------------------- AST wrapper completeness test

class TestWrapperTableCompleteness(unittest.TestCase):
    def test_every_lifetime_wrapper_is_in_matrix_table(self):
        src=Path(snap.__file__).read_text(encoding='utf-8')
        tree=ast.parse(src,filename=str(snap.__file__))
        defined_sys={n.name for n in ast.walk(tree) if isinstance(n,ast.FunctionDef) and n.name.startswith('_sys_')}
        called_sys={n.func.id for n in ast.walk(tree)
                    if isinstance(n,ast.Call) and isinstance(n.func,ast.Name) and n.func.id.startswith('_sys_')}
        table_attrs={attr for row in FAULT_MATRIX_WRAPPERS for attr in row['attrs']}
        self.assertTrue(defined_sys,'tools/agent_snapshot.py defines no _sys_* lifetime wrappers (C8)')
        missing_defined=sorted(defined_sys-table_attrs)
        missing_called=sorted(called_sys-table_attrs)
        self.assertEqual(missing_defined,[],f'C8: _sys_* wrappers defined but missing from matrix table: {missing_defined}')
        self.assertEqual(missing_called,[],f'C8: _sys_* wrappers called but missing from matrix table: {missing_called}')
        # Verify lifetime/cleanup functions do not bypass wrappers with raw OS calls.
        bypasses:list[str]=[]
        def check_fn(node: ast.FunctionDef, label: str) -> None:
            for sub in ast.walk(node):
                if not isinstance(sub,ast.Call):continue
                if isinstance(sub.func,ast.Attribute) and isinstance(sub.func.value,ast.Name):
                    pair=(sub.func.value.id,sub.func.attr)
                    if pair in WRAPPED_OS_CALLS:
                        bypasses.append(f'{label}:{sub.lineno} calls {pair[0]}.{pair[1]} directly')
                    if pair==('os','listdir') and sub.args and isinstance(sub.args[0],ast.Constant) and str(sub.args[0].value).startswith('/proc'):
                        bypasses.append(f'{label}:{sub.lineno} calls os.listdir("/proc...") directly')
                    if sub.func.attr=='prctl':
                        bypasses.append(f'{label}:{sub.lineno} calls .prctl directly')
        for node in tree.body:
            if isinstance(node,ast.FunctionDef) and node.name in LIFETIME_FUNCTIONS:
                check_fn(node,node.name)
            elif isinstance(node,ast.ClassDef):
                for item in node.body:
                    if isinstance(item,ast.FunctionDef) and (node.name,item.name) in LIFETIME_METHODS:
                        check_fn(item,f'{node.name}.{item.name}')
        self.assertEqual(bypasses,[],f'C8: lifetime code bypasses wrapper table: {bypasses}')

# ---------------------------------------------------------------- generated fault matrix

class TestSnapshotFaultMatrix(unittest.TestCase):
    """Generated table-driven fault matrix: 14 wrappers x 3 fault modes x 3 entries = 126 cells."""
    _stand_cache:dict[str,tuple[Path,StandIn,dict[str,Path]]]={}

    @classmethod
    def setUpClass(cls):
        cls._cls_tmp=tempfile.TemporaryDirectory(prefix='hoh-fl68m-',dir=scratch_parent())
        cls._cls_base=Path(cls._cls_tmp.name).resolve()
        # Pre-build reusable snapshots for probe_copy and observe_snapshot (each with the challenge-responder hook).
        cls._stand=StandIn(cls._cls_base/'install')
        hook=f"a=sys.argv[1:]\nif len(a)==4 and a[0]=='fl68m':\n sys.argv=[sys.argv[0],*a[1:]]\n exec({PROBE_SCRIPT!r})\n"
        cls._stand.claude_bin.write_text(cls._stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
        cls._snap_root=cls._cls_base/'shared-snaps'
        r=snap.make(cls._snap_root,cls._stand.environ,task='fl68m')
        cls._snap_path=Path(r['path'])
        cls._probe_env={**cls._stand.environ,'PATH':'/usr/bin:/bin'}

    @classmethod
    def tearDownClass(cls):
        make_writable(cls._cls_base)
        cls._cls_tmp.cleanup()

    def setUp(self):
        self._tmp=tempfile.TemporaryDirectory(prefix='hoh-fl68c-',dir=scratch_parent())
        self.base=Path(self._tmp.name).resolve()
        self.root=self.base/'snaps'
        self._orig_mask=signal.pthread_sigmask(signal.SIG_BLOCK,())
        self._orig_handlers={s:signal.getsignal(s) for s in (*snap.SHIELDED,signal.SIGCHLD)}
        self.addCleanup(self._cleanup_cell)

    def _cleanup_cell(self):
        signal.pthread_sigmask(signal.SIG_BLOCK,snap.SHIELDED)
        while True:
            try:info=signal.sigtimedwait(snap.SHIELDED,0)
            except InterruptedError:continue
            if info is None:break
        for s,h in self._orig_handlers.items():signal.signal(s,h)
        signal.pthread_sigmask(signal.SIG_SETMASK,self._orig_mask)
        make_writable(self.base)
        self._tmp.cleanup()

    def _probe_mode_for(self, wrapper: str, fault_mode: str, entry: str) -> tuple[str,int]:
        """Choose the challenge-responder probe mode so the wrapper is genuinely exercised."""
        if entry=='observe_snapshot':
            if wrapper in ('pidfd_open','pidfd_send_signal') and fault_mode=='permanent_eio':
                return 'off_then_rejoin',0
            if wrapper=='pidfd_open' and fault_mode=='nth_transient':
                return 'two_off_group',0
            if wrapper in ('pidfd_open','pidfd_send_signal','proc_read','proc_listdir') and fault_mode!='permanent_eio':
                return 'off_group',0
            return 'stay_alive',0
        if wrapper=='pidfd_open' and fault_mode=='nth_transient':
            return 'two_off_group',0
        if wrapper in ('pidfd_open','pidfd_send_signal'):
            return ('off_then_rejoin' if fault_mode=='permanent_eio' else 'off_group'),0
        if wrapper in ('proc_read','proc_listdir') and fault_mode!='permanent_eio':
            return 'off_group',0
        # For make's staging-cleanup wrappers, return exit 17 from the first probe so cleanup_staging runs cleanly & fast.
        if entry=='make' and wrapper in ('fstat','fchmod','unlink','rmdir','close'):
            return 'same_group',17
        return 'same_group',0

    def _run_matrix_cell(self, row: dict, fault_mode: str, entry: str) -> None:
        wname=row['name'];transient_err=row['transient']
        sentinel=f'matrix-{wname}-{fault_mode}-{entry}'
        probe_mode,exit_rc=self._probe_mode_for(wname,fault_mode,entry)
        d=self.base/'comm';d.mkdir()
        staging_dir=(self.root/'.staging') if entry=='make' else (self._snap_root/'.staging')
        before_staging=set(os.listdir(staging_dir)) if staging_dir.exists() else set()
        actual_procs:list[tuple[subprocess.Popen,int]]=[]
        tracked_pids:set[int]=set()
        killpg_log:list[tuple[int,int,bool]]=[]  # (pgid, sig, leader_reaped_at_call)
        reaped_pids:set[int]=set()
        inj_count=[0];call_count=[0];log=CELL_LOG[f'{wname}_{fault_mode}_{entry}']={'injected':0,'before_probe':0}
        real_popen=subprocess.Popen;real_killpg=os.killpg;real_wait=subprocess.Popen.wait
        real_waitpid=os.waitpid;real_close=os.close

        def cell_cleanup():
            (d/'rejoin-now').touch(exist_ok=True)
            (d/'challenge').touch(exist_ok=True)
            for fname in ('member','member1','member2','leader'):
                p=d/fname
                if p.exists():
                    try:
                        pid,st,_,sd=map(int,p.read_text().split())
                        oracle_kill_verified(pid,st,sid=sd)
                    except (OSError,ValueError):pass
            for p,st in actual_procs:
                oracle_kill_verified(p.pid,st,sid=p.pid)
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):real_wait(p,timeout=4)
                for f in (p.stdout,p.stderr):
                    if f is not None:
                        with contextlib.suppress(OSError):f.close()
            # Clean any leftover E-probe / staging directories left in shared snapshot .staging after oracle ran.
            if entry!='make' and staging_dir.exists():
                for left in sorted(set(os.listdir(staging_dir))-before_staging):
                    lp=staging_dir/left
                    make_writable(lp)
                    with contextlib.suppress(OSError):
                        if lp.is_dir() and not lp.is_symlink():
                            import shutil;shutil.rmtree(lp,ignore_errors=True)
                        else:lp.unlink(missing_ok=True)
        self.addCleanup(cell_cleanup)

        # Arming: for make with probe-based wrappers, arm once probe spawns (or for make cleanup wrappers, from start or cleanup).
        armed=[entry!='make' or wname in ('fstat','fchmod','unlink','rmdir','close')]
        if entry=='make' and wname in ('fstat','fchmod','unlink','rmdir','close') and fault_mode=='nth_transient':
            armed[0]=False  # arm at cleanup_staging entry so Nth transient tests staging cleanup retry!

        def should_inject() -> int|None:
            err=next_fault()
            if err is not None:log['injected']+=1;log['before_probe']+=not actual_procs
            return err

        def next_fault() -> int|None:
            if not armed[0]:return None
            call_count[0]+=1
            c=call_count[0]
            if fault_mode=='first_transient':
                if c==1:inj_count[0]+=1;return transient_err
                return None
            if fault_mode=='nth_transient':
                target_n=2
                if c==target_n:inj_count[0]+=1;return transient_err
                return None
            inj_count[0]+=1
            return errno.EIO

        def make_wrapper(orig, attr_name: str):
            def wrapped(*a,**k):
                # Special handling for fallback raw os.listdir / Path.read_bytes on 532e256cc: only count /proc reads!
                if wname=='proc_listdir' and attr_name=='listdir':
                    if not (a and str(a[0]).startswith('/proc')):return orig(*a,**k)
                if wname=='proc_read' and attr_name=='read_bytes':
                    if not (a and str(a[0]).startswith('/proc/')):return orig(*a,**k)
                # For observe_snapshot prctl: only inject on the subreaper restore (2nd call / on==False) or 1st call.
                err=should_inject()
                if err is not None:
                    if wname in ('pidfd_open','pidfd_send_signal') and fault_mode=='permanent_eio':
                        (d/'rejoin-now').touch(exist_ok=True)
                    if wname=='close':
                        # Close real fd first so the test itself never leaks fds, then raise injected OSError.
                        with contextlib.suppress(OSError):orig(*a,**k)
                        raise OSError(err,sentinel)
                    if wname=='prctl' and attr_name=='_sys_prctl':
                        raise OSError(err,sentinel)
                    raise OSError(err,sentinel)
                return orig(*a,**k)
            return wrapped

        def spy_popen(cmd,*a,**k):
            if k.get('start_new_session'):
                if entry=='observe_snapshot':
                    k=dict(k);k.pop('preexec_fn',None)
                    p=real_popen([PY,'-c',PROBE_SCRIPT,probe_mode,str(d),str(exit_rc)],*a,**k)
                else:
                    p=real_popen(cmd,*a,**k)
                st=oracle_read_stat(p.pid)
                self.assertIsNotNone(st,'spawned probe vanished before start_time recorded')
                actual_procs.append((p,st['start']))
                tracked_pids.add(p.pid)
                # Wait for probe's ready handshake on the first probe (which runs PROBE_SCRIPT).
                if len(actual_procs)==1:
                    oracle_wait_until((d/'member').exists,3.0)
                    if entry=='make' and wname not in ('fstat','fchmod','unlink','rmdir','close'):
                        armed[0]=True
                return p
            return real_popen(cmd,*a,**k)

        def rec_killpg(pg,sig):
            if pg in tracked_pids:
                killpg_log.append((pg,int(sig),pg in reaped_pids))
            return real_killpg(pg,sig)

        def rec_wait(obj,*a,**k):
            rv=real_wait(obj,*a,**k)
            if obj.pid in tracked_pids and obj.returncode is not None:
                reaped_pids.add(obj.pid)
            return rv

        def rec_waitpid(pid,opts):
            rv=real_waitpid(pid,opts)
            if pid in tracked_pids and rv[0]==pid:
                if os.WIFEXITED(rv[1]) or os.WIFSIGNALED(rv[1]):
                    reaped_pids.add(pid)
            return rv

        # Prepare entry-specific fixture
        if entry=='make':
            stand=StandIn(self.base/'install')
            hook=(
                'a=sys.argv[1:]\n'
                'if a==["--version"]:\n'
                f' sys.argv=[sys.argv[0],{probe_mode!r},{str(d)!r},{str(exit_rc)!r}]\n'
                f' exec({PROBE_SCRIPT!r})\n'
            )
            stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
            call=lambda:snap.make(self.root,stand.environ,task='fl68m')
        elif entry=='probe_copy':
            call=lambda:snap.probe_copy(self._snap_path,'claude',['fl68m',probe_mode,str(d),str(exit_rc)],self._probe_env,task='fl68m')
        else:
            call=lambda:snap.observe_snapshot(self._snap_path,self._probe_env,task='fl68m',
                                              user_home=str(self._stand.home),probes={'claude':[['--version']]})

        raised:BaseException|None=None
        with contextlib.ExitStack() as stack:
            # Tight bounded timeouts so all 126 cells execute fast while still doing real multi-iteration retries.
            for attr,val in (
                ('GROUP_EMPTY_TIMEOUT',0.25),('REAP_TIMEOUT',0.35),('CLEANUP_RETRY_BOUND',0.25),
                ('STEP_RETRY_BOUND',0.25),('TERM_GRACE',0.15),('PROBE_TIMEOUT',2.5),
                ('READER_GRACE',0.25),('CLEANUP_RETRY_BACKOFF',0.01),('PROBE_POLL',0.01),
            ):
                if hasattr(snap,attr):stack.enter_context(patch.object(snap,attr,val))
            stack.enter_context(patch.object(snap.subprocess,'Popen',side_effect=spy_popen))
            stack.enter_context(patch.object(os,'killpg',side_effect=rec_killpg))
            stack.enter_context(patch.object(subprocess.Popen,'wait',rec_wait))
            stack.enter_context(patch.object(os,'waitpid',side_effect=rec_waitpid))
            if entry=='observe_snapshot':
                stack.enter_context(patch.object(snap._Trace,'begin',lambda tr,a:None))
                stack.enter_context(patch.object(snap._Trace,'run',lambda tr,a,*rest:oracle_wait_until((d/'member').exists,2.0)))
                stack.enter_context(patch.object(snap,'_ptrace',side_effect=AssertionError('no tracer')))
            if entry=='make' and wname in ('fstat','fchmod','unlink','rmdir','close') and fault_mode=='nth_transient':
                real_cs=snap.cleanup_staging
                def arm_cs(*a,**k):armed[0]=True;return real_cs(*a,**k)
                stack.enter_context(patch.object(snap,'cleanup_staging',side_effect=arm_cs))
            # Install wrapper fault patch (preferring _sys_* on fix3, falling back to raw OS target on 532e256cc).
            has_sys=all(hasattr(snap,a) for a in row['attrs'])
            if has_sys:
                for attr in row['attrs']:
                    orig=getattr(snap,attr)
                    stack.enter_context(patch.object(snap,attr,make_wrapper(orig,attr)))
            else:
                fallbacks={
                    'waitid':[(os,'waitid')],
                    'wait_waitpid':[(subprocess.Popen,'wait'),(os,'waitpid')],
                    'killpg':[(os,'killpg')],
                    'kill':[(os,'kill')],
                    'pidfd_open':[(os,'pidfd_open')],
                    'pidfd_send_signal':[(signal,'pidfd_send_signal')],
                    'proc_listdir':[(os,'listdir')],
                    'proc_read':[(Path,'read_bytes')],
                    'fstat':[(os,'fstat')],
                    'fchmod':[(os,'fchmod')],
                    'unlink':[(os,'unlink')],
                    'rmdir':[(os,'rmdir')],
                    'close':[(os,'close')],
                    'prctl':[(snap,'_child_subreaper')],
                }[wname]
                for owner,attr in fallbacks:
                    orig=getattr(owner,attr)
                    stack.enter_context(patch.object(owner,attr,make_wrapper(orig,attr)))
            try:
                call()
            except BaseException as exc:
                raised=exc

        # If entry does not call this wrapper (e.g. prctl in make/probe_copy, waitid/kill in non-applicable entries):
        if entry not in row['entries']:
            self.assertEqual(inj_count[0],0,f'unexpected injection for unreachable wrapper {wname} in {entry}')
            self.assertIsNone(raised,f'unexpected error in non-faulted cell: {oracle_exc_chain(raised)}')

        # ---- INDEPENDENT ORACLE (6 checks, C8) ----
        exc_text=oracle_exc_chain(raised)
        # Oracle 1: challenge-responder gets NO answer from any pid the probe reported.
        (d/'challenge').touch()
        time.sleep(0.12)
        answers=[f for f in ('answer','answer1','answer2') if (d/f).exists()]
        self.assertEqual(answers,[],
                         f'ORACLE-1 ({sentinel}): probe/member answered challenge ({answers}) after entry ended; exc={exc_text}')
        # Oracle 2: independent /proc/<pid>/task/*/stat scan finds NO live task with sid == P.
        for p,lstart in actual_procs:
            live=oracle_live_session_tasks(p.pid)
            self.assertEqual(live,[],
                             f'ORACLE-2 ({sentinel}): live tasks left in session {p.pid}: {live}; exc={exc_text}')
            # Oracle 3: leader is reaped, unless wait itself was permanently faulted with EIO (cannot call wait).
            if not (wname=='wait_waitpid' and fault_mode=='permanent_eio'):
                lst=oracle_read_stat(p.pid)
                self.assertTrue(lst is None or lst['start']!=lstart,
                                f'ORACLE-3 ({sentinel}): leader {p.pid} left unreaped ({lst}); exc={exc_text}')
                self.assertIsNotNone(p.returncode,f'ORACLE-3 ({sentinel}): Popen.returncode still None')
        # Oracle 4: recording wrapper shows NO killing signal (sig != 0) to numeric P after REAPED.
        bad_kills=[(pg,sig) for pg,sig,reaped in killpg_log if reaped and sig!=0]
        self.assertEqual(bad_kills,[],f'ORACLE-4 ({sentinel}): killing killpg sent after REAPED: {killpg_log}')
        # Oracle 5: staging and E-probe directories are gone, OR the raised failure names them.
        after_staging=set(os.listdir(staging_dir)) if staging_dir.exists() else set()
        leftover=sorted(after_staging-before_staging)
        for name in leftover:
            self.assertIsNotNone(raised,f'ORACLE-5 ({sentinel}): leftover {name} with no failure raised')
            self.assertIn(name,exc_text,f'ORACLE-5 ({sentinel}): leftover {name} not named in failure: {exc_text}')
        # Oracle 6: outcome follows A5 and contains the injected errno's reason whenever permanent EIO fired
        # (or whenever a transient fault was not recovered and caused a failure).
        if entry in row['entries']:
            # If the fault actually fired on permanent_eio, an error MUST be raised with the injected reason.
            if fault_mode=='permanent_eio':
                self.assertGreaterEqual(inj_count[0],1,f'ORACLE-6 ({sentinel}): permanent EIO never fired')
                self.assertIsNotNone(raised,f'ORACLE-6 ({sentinel}): permanent EIO was swallowed (entry returned OK)')
                self.assertIsInstance(raised,(snap.MakeFailed,OSError),f'ORACLE-6 ({sentinel}): unexpected exc type {type(raised)}')
                self.assertTrue(sentinel in exc_text or os.strerror(errno.EIO) in exc_text,
                                f'ORACLE-6 ({sentinel}): injected EIO reason lost: {exc_text}')
            elif raised is not None and inj_count[0]>0:
                self.assertIsInstance(raised,(snap.MakeFailed,OSError),f'ORACLE-6 ({sentinel}): unexpected exc type {type(raised)}')
                # If failure wasn't simply probe exit 17 in make, verify injected reason isn't dropped.
                if not (entry=='make' and exit_rc==17 and 'exited 17' in exc_text and not leftover):
                    self.assertTrue(sentinel in exc_text or os.strerror(transient_err) in exc_text or 'exited 17' in exc_text,
                                    f'ORACLE-6 ({sentinel}): injected transient reason lost: {exc_text}')

# Generate all 14 x 3 x 3 = 126 matrix cell test methods dynamically from the table.
def _make_cell_method(row: dict, fault_mode: str, entry: str):
    def _test(self):
        self._run_matrix_cell(row,fault_mode,entry)
    _test.__name__=f'test_matrix_{row["name"]}_{fault_mode}_{entry}'
    _test.__doc__=f'C8 matrix cell: wrapper={row["name"]} fault={fault_mode} entry={entry}'
    return _test

for _row in FAULT_MATRIX_WRAPPERS:
    for _mode in FAULT_MODES:
        for _entry in ENTRIES:
            _fn=_make_cell_method(_row,_mode,_entry)
            setattr(TestSnapshotFaultMatrix,_fn.__name__,_fn)

# ---------------------------------------------------------------- what the matrix itself proves (DC-FLAKE68 D5)

# Calls that end, reap, watch or remove what the tool owns: each runs inside a _sys_* wrapper, so a matrix row faults it.
LIFETIME_CALLS:frozenset[str]=frozenset({'os.waitid','os.waitpid','os.wait','os.wait3','os.wait4','os.killpg','os.kill','os.pidfd_open','signal.pidfd_send_signal',
    'os.fstat','os.fchmod','os.unlink','os.remove','os.rmdir','os.removedirs','os.close','os.closerange','shutil.rmtree'})
# Every other os, signal, shutil and fcntl name the tool calls, with why no row faults it. A name in neither table fails.
OTHER_CALLS:dict[str,str]={
    'os.open':'opens or creates: a failure is the failure of the work, or is retried by the cleanup step that opened',
    'os.mkdir':'creates (test_flake68_fix3_r304 and C13 cover the failure after it)','os.symlink':'creates (C13)','os.rename':'places the finished copy',
    'os.stat':'lookup by name below a pinned fd','os.lstat':'lookup by name of the source or the argument','os.listdir':'lists a pinned directory fd; the /proc listing has its wrapper',
    'os.readlink':'reads a link below a pinned fd, or /proc/<pid>/exe as evidence (None when unreadable)','os.read':'data of an owned fd','os.write':'data of an owned fd',
    'os.lseek':'data of an owned fd','os.fsync':'durability of the finished copy','os.set_blocking':'pipe set-up before the wait loop',
    'os.geteuid':'cannot fail','os.getuid':'cannot fail','os.getpid':'cannot fail','os.getppid':'cannot fail','os.strerror':'cannot fail',
    'os.waitstatus_to_exitcode':'no system call','os.WIFEXITED':'no system call','os.WIFSIGNALED':'no system call','os.WIFSTOPPED':'no system call','os.WSTOPSIG':'no system call',
    'os._exit':'in the forked child only',
    'signal.signal':'handlers of this process','signal.getsignal':'handlers of this process','signal.pthread_sigmask':'C9/C12 tests','signal.sigpending':'A1 tests',
    'signal.sigtimedwait':'A1 tests','signal.Signals':'no system call','shutil.which':'lookup on PATH','fcntl.flock':'snapshot lock (S2B2-R-104 tests)',
}
# Lifetime calls that stay outside a wrapper: (function, call) -> reason. An entry that matches nothing fails too.
BARE_EXCEPTIONS:dict[tuple[str,str],str]={}

def tool_calls() -> list[tuple[str,str,int]]:
    """(enclosing function, dotted call, line) of every call of a name in os, signal, shutil or fcntl in the tool."""
    out=[]
    def visit(node: ast.AST, where: str) -> None:
        for child in ast.iter_child_nodes(node):
            inner=child.name if isinstance(child,(ast.FunctionDef,ast.ClassDef)) and (where=='<module>' or isinstance(node,ast.ClassDef)) else where
            if isinstance(node,ast.ClassDef) and isinstance(child,ast.FunctionDef):inner=f'{node.name}.{child.name}'
            if isinstance(child,ast.Call) and isinstance(child.func,ast.Attribute):
                base=child.func.value
                if isinstance(base,ast.Name) and base.id in ('os','signal','shutil','fcntl'):out.append((where,f'{base.id}.{child.func.attr}',child.lineno))
            visit(child,inner)
    visit(ast.parse(Path(snap.__file__).read_text(encoding='utf-8')),'<module>');return out

def run_cells(names: list[str]) -> tuple[unittest.TestResult,dict[str,dict]]:
    """The named matrix cells run here, with what each recorded in CELL_LOG."""
    result=unittest.TestResult()
    unittest.TestSuite([TestSnapshotFaultMatrix(f'test_matrix_{n}') for n in names]).run(result)
    return result,{n:dict(CELL_LOG.get(n,{})) for n in names}

class TestMatrixProof(unittest.TestCase):
    """FL68-R-412 and FL68-R-454 (DC-FLAKE68 D5): the matrix covers what it says it covers."""
    def test_flake68_fix4_r454_every_lifetime_call_is_in_a_wrapper_or_a_listed_exception(self):
        calls=tool_calls()
        named={c for _,c,_ in calls}
        self.assertEqual(sorted(named-LIFETIME_CALLS-OTHER_CALLS.keys()),[],'calls in neither table')
        self.assertEqual(sorted(OTHER_CALLS.keys()-named),[],'table entries the tool no longer calls')
        bare=[(w,c,l) for w,c,l in calls if c in LIFETIME_CALLS and not w.startswith('_sys_')]
        self.assertEqual([f'{w}:{l} {c}' for w,c,l in bare if (w,c) not in BARE_EXCEPTIONS],[],f'R-454: {len(bare)} lifetime calls outside the wrappers')
        self.assertEqual(sorted(set(BARE_EXCEPTIONS)-{(w,c) for w,c,_ in bare}),[],'exceptions that match no call')
    def test_flake68_fix4_r412_nth_transient_wait_cells_inject_two_faults(self):
        # FL68-R-412 (high): the wait row's N-th fault was never reached: one successful call ends the reap.
        names=[f'wait_waitpid_nth_transient_{e}' for e in ENTRIES];result,log=run_cells(names)
        self.assertTrue(result.wasSuccessful(),result.failures+result.errors);self.assertEqual({n:log[n]['injected'] for n in names},{n:2 for n in names})
    def test_flake68_fix4_r454_faults_are_injected_after_the_probe_started(self):
        names=[f'{w}_first_transient_{e}' for w in ('fstat','fchmod','proc_read','close') for e in ENTRIES];result,log=run_cells(names)
        self.assertTrue(result.wasSuccessful(),result.failures+result.errors)
        self.assertEqual({n:r for n,r in log.items() if r['injected']!=1 or r['before_probe']},{},'R-454: (cell: what it recorded)')
    def test_flake68_fix4_r454_oracle_sees_a_lost_original_failure(self):
        # A tool that keeps only the cleanup's reasons must turn a cell with a failed probe red.
        real=snap._attach_cleanup_outcome
        def lossy(in_flight,session):
            if in_flight is None or not session.cleanup_errors:return real(in_flight,session)
            return snap.MakeFailed('; '.join(session.cleanup_errors))
        with patch.object(snap,'_attach_cleanup_outcome',lossy):result,_=run_cells(['unlink_permanent_eio_make'])
        self.assertEqual(len(result.failures),1,'R-454: the cell passed although the probe failure (exited 17) was lost')

if __name__=='__main__':unittest.main()
