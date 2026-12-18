"""DC-FLAKE68 C8 with Amendment 4 (D1, D5): the fault matrix of tools/agent_snapshot.py and its independent oracle.

Cells: every _sys_* wrapper of the tool (read from its AST, so a new wrapper without a row fails) x {first_transient,
nth_transient, permanent_eio} x {make, probe_copy, observe_snapshot} x {the work succeeds, the work fails}. Each cell
injects at the wrapper once the probe and its three members (one in the leader's group, two in groups of their own) are
ready, and asserts how many faults it injected. What no wrapper covers is listed in this file with the reason, and so is
what the observe cells stub (STUBBED_IN_OBSERVE): the run loop's own /proc listing (FL68-R-500) is covered outside the matrix.
The oracle shares NO helper with tools/agent_snapshot.py. No live agent CLI, no real install, no ptrace of our own.
"""
from __future__ import annotations
import ast,contextlib,ctypes,errno,os,re,shutil,signal,subprocess,sys,tempfile,time,unittest
from pathlib import Path
from unittest.mock import patch
import helpers  # noqa: F401  -- puts tools/ on sys.path first, so this module also runs on its own
import agent_snapshot as snap
from test_snapshot import StandIn,make_writable,scratch_parent

PY=sys.executable
ENTRIES:tuple[str,...]=('make','probe_copy','observe_snapshot')
FAULT_MODES:tuple[str,...]=('first_transient','nth_transient','permanent_eio')
WORK:tuple[str,...]=('ok','fails')

# ---------------------------------------------------------------- the rows
# wrapper -> transient errno; `entries` that reach it after the probe started; `nth` calls the N-th mode faults (the second,
# or the first two where one success ends the step: R-412); `boundary`: a persistent EIO is the fault D1 names, so members in
# groups of their own may outlive the call, which then must fail and name them.
ALL=ENTRIES
ROWS:dict[str,dict]={
    '_sys_waitid':{'transient':errno.EINTR,'entries':ALL},
    '_sys_waitpid':{'transient':errno.EINTR,'entries':ALL,'nth':(1,2)},
    '_sys_killpg':{'transient':errno.EAGAIN,'entries':ALL},
    '_sys_kill':{'transient':errno.EAGAIN,'entries':('observe_snapshot',),'nth':(1,2)},
    '_sys_pidfd_open':{'transient':errno.EMFILE,'entries':ALL,'boundary':True},
    '_sys_pidfd_send_signal':{'transient':errno.EAGAIN,'entries':ALL,'boundary':True},
    '_sys_proc_listdir':{'transient':errno.EMFILE,'entries':ALL,'boundary':True},
    '_sys_proc_read':{'transient':errno.EAGAIN,'entries':ALL,'boundary':True},
    '_sys_fstat':{'transient':errno.EAGAIN,'entries':ALL},
    '_sys_fchmod':{'transient':errno.EAGAIN,'entries':ALL},
    '_sys_unlink':{'transient':errno.EINTR,'entries':ALL},
    '_sys_rmdir':{'transient':errno.EINTR,'entries':ALL},
    '_sys_close':{'transient':errno.EINTR,'entries':ALL},
    '_sys_prctl':{'transient':errno.EMFILE,'entries':('observe_snapshot',)},
}
# Why an entry never reaches a wrapper: its cells run anyway and assert that nothing was injected and the call is normal.
UNREACHED:dict[tuple[str,str],str]={
    ('_sys_kill','make'):'a probe leader is signalled through its group or a pidfd, never by kill',
    ('_sys_kill','probe_copy'):'a probe leader is signalled through its group or a pidfd, never by kill',
    ('_sys_prctl','make'):'only observe makes this process a child subreaper',
    ('_sys_prctl','probe_copy'):'only observe makes this process a child subreaper',
}
# Cells whose fault ends the call before the failure of the work can happen, with the reason: then the fault alone is reported.
FAULT_COMES_FIRST:dict[tuple[str,str,str],str]={
    ('_sys_waitid','permanent_eio','probe_copy'):'the exit check fails for good at the first look, so the wait ends at once and never reaches PROBE_TIMEOUT',
}
# What the observe_snapshot cells replace, so that no cell reaches it (the tool is never the tracer here), and where it is
# covered instead (D5). _Trace.run's /proc listing, in its loop's scan and in its deadline branch's scan, is one of the
# _sys_proc_listdir call sites: the matrix's observe cells fault that wrapper in finish() only (FL68-R-500).
STUBBED_IN_OBSERVE:dict[str,str]={
    '_Trace.begin':'the exec stop: test_snapshot.py ObserveFix1-3 and Flake68Fix4b run it under the stand-ins',
    '_Trace.run':'its /proc listing faults (transient, permanent, at the deadline, on the scan that ends the run): '
                 'test_snapshot.Flake68Fix4c; its pin and stat faults: test_snapshot.Flake68Fix4b',
    '_ptrace':'no tracer of the test\'s own',
}
# What each cell really did, by cell name.
CELL_LOG:dict[str,dict]={}
# The cells' time limits. A step that can succeed ends early, so only the cells of a permanent fault, which spend their
# limits, get short ones: a busy machine must not turn a recovered transient fault into a step that ran out of time.
SHORT={'STEP_RETRY_BOUND':0.25,'CLEANUP_RETRY_BOUND':0.25,'GROUP_EMPTY_TIMEOUT':0.25,'REAP_TIMEOUT':0.35,'READER_GRACE':0.25}
def limits(fault_mode: str) -> dict[str,float]:
    long=1 if fault_mode=='permanent_eio' else 10
    return {'TERM_GRACE':0.15,'CLEANUP_RETRY_BACKOFF':0.01,'PROBE_POLL':0.01}|{k:v*long for k,v in SHORT.items()}
def bound(lim: dict[str,float]) -> float:
    """What the docstrings of the tool state for these limits: TERM, KILL, drain, reap, drain, zero; then the reading or the
    subreaper, the E-probe directory, the staging copy and the handlers."""
    return lim['TERM_GRACE']+6*lim['STEP_RETRY_BOUND']+2*lim['GROUP_EMPTY_TIMEOUT']+lim['REAP_TIMEOUT']+lim['READER_GRACE']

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

_LIBC=ctypes.CDLL(None,use_errno=True)
def oracle_subreaper(value: int|None=None) -> int:
    """This process's child-subreaper flag (prctl 37), set first (prctl 36) when a value is given."""
    if value is not None:_LIBC.prctl(36,value,0,0,0)
    flag=ctypes.c_int();_LIBC.prctl(37,ctypes.byref(flag),0,0,0);return flag.value

def oracle_adopted_is_gone(pid: int) -> bool:
    """Reap `pid` when this process adopted it (observe makes it a subreaper); True once it is no child of ours."""
    try:return os.waitpid(pid,os.WNOHANG)[0]==pid
    except ChildProcessError:return True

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

# The probe: it leaves a tree in its E-probe home (unlink and rmdir have work), forks one member that stays in the leader's
# group and two in groups of their own, each with its std fds closed and waiting for a challenge only this file gives;
# the leader prints a version and exits with argv[3], or waits for the challenge too ("stay").
PROBE_SCRIPT=(
    'import os,sys,time\n'
    'from pathlib import Path\n'
    'd=Path(sys.argv[1]);stay=sys.argv[2]=="stay";exit_rc=int(sys.argv[3])\n'
    'def ident(name):\n'
    ' st=Path("/proc/self/stat").read_bytes().rsplit(b")",1)[1].split()\n'
    ' q=d/(name+".tmp");q.write_text(f"{os.getpid()} {int(st[19])} {os.getpgrp()} {os.getsid(0)}");q.replace(d/name)\n'
    'def wait(name,sec):\n'
    ' end=time.monotonic()+sec\n'
    ' while not (d/name).exists() and time.monotonic()<end:time.sleep(0.002)\n'
    ' return (d/name).exists()\n'
    'home=Path(os.environ["HOME"]);(home/"sub").mkdir();(home/"sub/b.txt").write_text("b");(home/"a.txt").write_text("a")\n'
    'for i in range(3):\n'
    ' if os.fork()==0:\n'
    '  for fd in (0,1,2):os.close(fd)\n'
    '  if i:os.setpgid(0,0)\n'
    '  ident(f"member{i}")\n'
    '  if wait("challenge",12):ident(f"answer{i}")\n'
    '  os._exit(0)\n'
    'if not all(wait(f"member{i}",6) for i in range(3)):os._exit(81)\n'
    'sys.stdout.write("claude 2.1.333\\n");sys.stdout.flush();ident("leader")\n'
    'if stay and wait("challenge",12):ident("answer3")\n'
    'os._exit(exit_rc)\n'
)

# ---------------------------------------------------------------- the generated matrix

class TestSnapshotFaultMatrix(unittest.TestCase):
    """One test per cell; see ROWS and the module docstring."""
    @classmethod
    def setUpClass(cls):
        cls._cls_tmp=tempfile.TemporaryDirectory(prefix='hoh-fl68m-',dir=scratch_parent())
        base=Path(cls._cls_tmp.name).resolve();cls._stand=StandIn(base/'install')
        hook=f"a=sys.argv[1:]\nif len(a)==4 and a[0]=='fl68m':\n sys.argv=[sys.argv[0],*a[1:]]\n exec({PROBE_SCRIPT!r})\n"
        cls._stand.claude_bin.write_text(cls._stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
        cls._snap_root=base/'shared-snaps'
        cls._snap_path=Path(snap.make(cls._snap_root,cls._stand.environ,task='fl68m')['path'])
        cls._probe_env={**cls._stand.environ,'PATH':'/usr/bin:/bin'}
    @classmethod
    def tearDownClass(cls):
        make_writable(Path(cls._cls_tmp.name));cls._cls_tmp.cleanup()
    def setUp(self):
        self._tmp=tempfile.TemporaryDirectory(prefix='hoh-fl68c-',dir=scratch_parent())
        self.base=Path(self._tmp.name).resolve();self.root=self.base/'snaps'
        self._orig_mask=signal.pthread_sigmask(signal.SIG_BLOCK,());self._orig_subreaper=oracle_subreaper()
        self._orig_handlers={s:signal.getsignal(s) for s in (*snap.SHIELDED,signal.SIGCHLD)}
        self.addCleanup(self._cleanup_cell)
    def _cleanup_cell(self):
        signal.pthread_sigmask(signal.SIG_BLOCK,snap.SHIELDED)
        while True:
            try:info=signal.sigtimedwait(snap.SHIELDED,0)
            except InterruptedError:continue
            if info is None:break
        for s,h in self._orig_handlers.items():signal.signal(s,h)
        signal.pthread_sigmask(signal.SIG_SETMASK,self._orig_mask);oracle_subreaper(self._orig_subreaper)
        make_writable(self.base);self._tmp.cleanup()

    def _run_matrix_cell(self, name: str, wrapper: str, fault_mode: str, entry: str, work: str) -> None:
        row=ROWS[wrapper];reached=entry in row['entries'];boundary=bool(row.get('boundary')) and fault_mode=='permanent_eio'
        sentinel=f'matrix-{name}';original={'make':'exited 17','probe_copy':'did not exit within','observe_snapshot':'planted run failure'}[entry]
        log=CELL_LOG[name]={'calls':0,'injected':0,'before_probe':0,'outcome':None,'survivors':[],'seconds':None}
        faulted={'first_transient':(1,),'nth_transient':row.get('nth',(2,))}.get(fault_mode)
        d=self.base/'comm';d.mkdir();stay='stay' if work=='fails' and entry!='make' else 'exit';rc='17' if work=='fails' and entry=='make' else '0'
        staging=(self.root if entry=='make' else self._snap_root)/'.staging';before=set(os.listdir(staging)) if staging.exists() else set()
        probes:list[tuple[subprocess.Popen,int]]=[];members:dict[int,int]={};events:list[tuple]=[];fds:dict[int,int]={};spawned_at:list[float]=[]
        armed=[False];real_popen=subprocess.Popen;real=getattr(snap,wrapper)
        kp,kl,po,ps,rb=os.killpg,os.kill,os.pidfd_open,signal.pidfd_send_signal,Path.read_bytes

        def ready(p: subprocess.Popen) -> None:
            self.assertTrue(oracle_wait_until((d/'leader').exists,10.0),'the probe did not get ready')
            for i in range(3):
                pid,start,_,sid=map(int,(d/f'member{i}').read_text().split());self.assertEqual(sid,p.pid);members[pid]=start
            if stay=='exit':self.assertTrue(oracle_wait_until(lambda:(oracle_read_stat(p.pid) or {}).get('state')=='Z'),'the leader did not exit')
        def spawn(cmd,*a,**k):
            if not k.get('start_new_session'):return real_popen(cmd,*a,**k)
            if entry=='observe_snapshot':
                k=dict(k);k.pop('preexec_fn',None);cmd=[PY,'-c',PROBE_SCRIPT,str(d),stay,rc]
            p=real_popen(cmd,*a,**k);probes.append((p,oracle_read_stat(p.pid)['start']))
            if len(probes)==1:ready(p);spawned_at.append(time.monotonic());armed[0]=True
            return p
        def faulty(*a,**k):
            if not armed[0]:return real(*a,**k)
            log['calls']+=1
            if faulted is not None and log['calls'] not in faulted:return real(*a,**k)
            log['injected']+=1;log['before_probe']+=not probes
            if wrapper=='_sys_close':real(*a,**k)  # close(2) releases the fd whatever it answers
            if wrapper=='_sys_proc_read' and str(a[0]).split('/')[2].isdigit():events.append(('unread',int(str(a[0]).split('/')[2])))
            raise OSError(row['transient'] if faulted is not None else errno.EIO,sentinel)
        def unreaped(pid: int) -> bool:
            try:os.waitid(os.P_PID,pid,os.WEXITED|os.WNOHANG|os.WNOWAIT);return True
            except ChildProcessError:return False
        def groupkill(pg,sig):
            if pg in {p.pid for p,_ in probes}:events.append(('killpg',int(sig),unreaped(pg)))
            return kp(pg,sig)
        def numbered(pid,sig):
            if pid!=os.getpid():events.append(('kill',int(sig),unreaped(pid)))
            return kl(pid,sig)
        def opening(pid,*a):
            fd=po(pid,*a);fds[fd]=pid;events.append(('open',pid));return fd
        def reading(path):
            data=rb(path);parts=path.parts
            if len(parts)==4 and parts[1]=='proc' and parts[3]=='stat' and parts[2].isdigit():events.append(('read',int(parts[2])))
            return data
        def sending(fd,sig,*a):
            events.append(('send',fds.get(fd),int(sig)));return ps(fd,sig,*a)
        def run_stub(tr,argv,*rest):
            if work=='fails':raise snap.MakeFailed(original)
        def end_everything() -> None:
            (d/'challenge').touch(exist_ok=True)
            for pid,start in members.items():
                oracle_kill_verified(pid,start);self.assertTrue(oracle_wait_until(lambda:oracle_adopted_is_gone(pid)),f'member {pid} not reaped')
            for p,start in probes:
                oracle_kill_verified(p.pid,start,sid=p.pid)
                with contextlib.suppress(OSError,subprocess.TimeoutExpired):p.wait(timeout=4)
                for f in (p.stdout,p.stderr):
                    with contextlib.suppress(OSError):f.close()
            for left in sorted(set(os.listdir(staging))-before) if staging.exists() else ():make_writable(staging/left);shutil.rmtree(staging/left)
        self.addCleanup(end_everything)

        if entry=='make':
            stand=StandIn(self.base/'install')
            hook=f'a=sys.argv[1:]\nif a==["--version"]:\n sys.argv=[sys.argv[0],{str(d)!r},{stay!r},{rc!r}]\n exec({PROBE_SCRIPT!r})\n'
            stand.claude_bin.write_text(stand.claude_bin.read_text().replace('a=sys.argv[1:]\n',hook,1))
            call=lambda:snap.make(self.root,stand.environ,task='fl68m')
        elif entry=='probe_copy':call=lambda:snap.probe_copy(self._snap_path,'claude',['fl68m',str(d),stay,rc],self._probe_env,task='fl68m')
        else:call=lambda:snap.observe_snapshot(self._snap_path,self._probe_env,task='fl68m',user_home=str(self._stand.home),probes={'claude':[['--version']]})
        lim=limits(fault_mode);patches=[patch.object(snap,k,v) for k,v in lim.items()]+[patch.object(snap,'PROBE_TIMEOUT',0.2 if stay=='stay' else 30),
            patch.object(snap.subprocess,'Popen',side_effect=spawn),patch.object(os,'killpg',groupkill),patch.object(os,'kill',numbered),
            patch.object(os,'pidfd_open',opening),patch.object(Path,'read_bytes',reading),patch.object(signal,'pidfd_send_signal',sending),patch.object(snap,wrapper,faulty)]
        # STUBBED_IN_OBSERVE: begin, run and _ptrace are replaced here, so the run loop's own listing is never a cell.
        if entry=='observe_snapshot':patches+=[patch.object(snap._Trace,'begin',lambda tr,a:None),patch.object(snap._Trace,'run',run_stub),
                                              patch.object(snap,'_ptrace',side_effect=AssertionError('no tracer'))]
        raised:BaseException|None=None
        with contextlib.ExitStack() as stack:
            for p in patches:stack.enter_context(p)
            try:call()
            except BaseException as exc:raised=exc
            log['seconds']=round(time.monotonic()-spawned_at[0],2) if spawned_at else None
        text=oracle_exc_chain(raised);log['outcome']='returned' if raised is None else type(raised).__name__

        # ---- the injection itself (R-412, R-454)
        self.assertTrue(probes,f'{name}: no probe started');self.assertEqual(log['before_probe'],0)
        if not reached:
            self.assertEqual(log['calls'],0,f'{name}: {UNREACHED[wrapper,entry]}')
            if work=='ok':self.assertIsNone(raised,text)
        elif faulted is not None:self.assertEqual(log['injected'],len(faulted),f'{name}: {log}')
        else:self.assertGreaterEqual(log['injected'],1);self.assertEqual(log['injected'],log['calls'])
        # ---- ORACLE 1: no member and no leader answers a challenge given after the call. D1: in a boundary cell a member
        # in a group of its own may; then the failure names it, beside the errno or the failed listing.
        (d/'challenge').touch();settle=time.monotonic()+0.12
        while time.monotonic()<settle:time.sleep(0.01)
        answered=[int((d/f'answer{i}').read_text().split()[0]) for i in range(4) if (d/f'answer{i}').exists()]
        # ---- ORACLE 2: an independent scan of every task in /proc finds no live one in a probe's session.
        live=[t for p,_ in probes for t in oracle_live_session_tasks(p.pid)]
        if boundary:
            survivors=sorted(set(answered)|{pid for pid,_,_ in live});log['survivors']=survivors;own_group=set(list(members)[1:])
            self.assertLessEqual(set(survivors),own_group,f'ORACLE-1 ({sentinel}): the leader or a member of its group is left')
            self.assertIsInstance(raised,snap.MakeFailed,f'D1 ({sentinel}): not a named failure: {text[:600]}')
            segments=[s for s in str(raised).split(';') if 'errno=5' in s]
            for pid in own_group:
                self.assertTrue(any(re.search(rf'\b{pid}\b',s) for s in segments) or any('listing failed: errno=5' in s for s in segments),
                                f'D1 ({sentinel}): member {pid} is not named with its errno: {str(raised)[:600]}')
        else:
            self.assertEqual(answered,[],f'ORACLE-1 ({sentinel}): answered after the call: {text}')
            self.assertEqual(live,[],f'ORACLE-2 ({sentinel}): live tasks left: {text}')
        # ---- ORACLE 3: every leader is reaped, whatever was faulted (R-406).
        for p,start in probes:
            st=oracle_read_stat(p.pid)
            self.assertTrue(st is None or st['start']!=start,f'ORACLE-3 ({sentinel}): leader left unreaped ({st}): {text}')
            self.assertIsNotNone(p.returncode,f'ORACLE-3 ({sentinel}): Popen.returncode still None')
        # ---- ORACLE 4: a signal by number goes to an unreaped child only; a pidfd gets one only after a stat of its pid was
        # read without a fault since it was opened.
        verified:dict[int,bool]={}
        for ev in events:
            if ev[0] in ('kill','killpg'):self.assertTrue(ev[1]==0 or ev[2],f'ORACLE-4 ({sentinel}): {ev} to no unreaped child')
            elif ev[0]=='open':verified[ev[1]]=False
            elif ev[0] in ('read','unread') and ev[1] in verified:verified[ev[1]]=ev[0]=='read'
            elif ev[0]=='send' and ev[2]:self.assertTrue(verified.get(ev[1]),f'ORACLE-4 ({sentinel}): unverified {ev}')
        # ---- ORACLE 5: staging and E-probe directories are gone, or the failure names them.
        for left in sorted(set(os.listdir(staging))-before) if staging.exists() else ():self.assertIn(left,text,f'ORACLE-5 ({sentinel}): {left} left and not named')
        # ---- ORACLE 6: the failure of the work is the outcome and comes first; a permanent fault is always reported, and
        # so is a transient one that made the call fail.
        said=f'{raised} '+' '.join(getattr(raised,'__notes__',()))
        if work=='fails' and (wrapper,fault_mode,entry) not in FAULT_COMES_FIRST:
            self.assertIsInstance(raised,snap.MakeFailed,text);self.assertIn(original,said,f'ORACLE-6 ({sentinel}): the failure of the work was lost: {text}')
            if sentinel in said:self.assertLess(said.index(original),said.index(sentinel),f'ORACLE-6 ({sentinel}): {text}')
        if faulted is not None and work=='ok' and wrapper!='_sys_close':  # close(2) is never tried again: its error is reported
            self.assertIsNone(raised,f'D1 ({sentinel}): a transient fault was not recovered: {text}')
        if reached and (faulted is None or (raised is not None and work=='ok')):
            self.assertIsInstance(raised,snap.MakeFailed,f'ORACLE-6 ({sentinel}): the fault was swallowed or changed the exit class: {text}')
            self.assertIn(sentinel,said,f'ORACLE-6 ({sentinel}): the injected reason was lost: {text}')
        # ---- D1/D3: inside the bound the tool states, plus the pieces of work that were running at a deadline.
        self.assertLess(log['seconds'],bound(lim)+(0.2 if stay=='stay' else 0)+2.0,f'D3 ({sentinel})')

def _cells() -> list[tuple[str,str,str,str,str]]:
    return [(f'{w[5:]}_{m}_{e}'+('' if k=='ok' else '_failing_work'),w,m,e,k) for w in ROWS for m in FAULT_MODES for e in ENTRIES for k in WORK]
for _cell in _cells():
    def _test(self, cell=_cell):self._run_matrix_cell(*cell)
    _test.__name__=f'test_matrix_{_cell[0]}';_test.__doc__=f'wrapper {_cell[1]}, {_cell[2]}, {_cell[3]}, the work {_cell[4]}'
    setattr(TestSnapshotFaultMatrix,_test.__name__,_test)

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

# Reads of /proc by path, and calls into libc, outside a wrapper: (function, text of the call) -> reason.
PROC_AND_LIBC_EXCEPTIONS:dict[tuple[str,str],str]={
    ('_proc_sample','open'):'evidence of a live tracee at a ptrace stop: None when unreadable, then nothing is sampled; decides no lifetime',
    ('_task_state','read_text'):'the timeout diagnosis only: None when unreadable',
    ('_traceme','prctl'):'in the forked child only: a failure ends the child',
}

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

def proc_and_libc_calls() -> set[tuple[str,str]]:
    """(top-level function or class, call) of each call outside the wrappers that reads a /proc path itself or enters libc
    through prctl or wait; readlink of /proc/<pid>/exe is an os call (OTHER_CALLS)."""
    out=set()
    for top in ast.parse(Path(snap.__file__).read_text(encoding='utf-8')).body:
        if not isinstance(top,(ast.FunctionDef,ast.ClassDef)) or top.name.startswith('_sys_'):continue
        for n in ast.walk(top):
            if not isinstance(n,ast.Call):continue
            name=n.func.id if isinstance(n.func,ast.Name) else n.func.attr if isinstance(n.func,ast.Attribute) else ''
            if name in ('prctl','waitpid','waitid','wait','communicate','poll') and not (isinstance(n.func,ast.Attribute) and isinstance(n.func.value,ast.Name) and
                    n.func.value.id in ('os','self','signals','_ACTIVE_SESSION','trace','session')):out.add((top.name,name))
            proc=any(isinstance(c,ast.Constant) and isinstance(c.value,str) and c.value.startswith('/proc') for a in [*n.args,*([n.func.value] if isinstance(n.func,ast.Attribute) else [])] for c in ast.walk(a))
            if proc and name in ('open','read_text','read_bytes','listdir','scandir','iterdir'):out.add((top.name,name))
    return out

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
        self.assertEqual(proc_and_libc_calls(),set(PROC_AND_LIBC_EXCEPTIONS),'/proc reads, waits and libc calls outside the wrappers')
    def test_flake68_fix4_r454_the_rows_are_the_wrappers_of_the_tool(self):
        tree=ast.parse(Path(snap.__file__).read_text(encoding='utf-8'));defined=[n.name for n in ast.walk(tree) if isinstance(n,ast.FunctionDef) and n.name.startswith('_sys_')]
        called={n.func.id for n in ast.walk(tree) if isinstance(n,ast.Call) and isinstance(n.func,ast.Name) and n.func.id.startswith('_sys_')}
        self.assertEqual(sorted(defined),sorted(ROWS));self.assertEqual(sorted(called),sorted(ROWS),'a wrapper nothing calls, or a call of none')
        self.assertEqual({(w,e) for w,row in ROWS.items() for e in ENTRIES if e not in row['entries']},set(UNREACHED))
        self.assertEqual(len(_cells()),len(ROWS)*len(FAULT_MODES)*len(ENTRIES)*len(WORK))
    def test_flake68_fix4_r412_nth_transient_wait_cells_inject_two_faults(self):
        # FL68-R-412 (high): the wait row's N-th fault was never reached: one successful call ends the reap.
        names=[f'waitpid_nth_transient_{e}' for e in ENTRIES];result,log=run_cells(names)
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
        with patch.object(snap,'_attach_cleanup_outcome',lossy):result,_=run_cells(['unlink_permanent_eio_make_failing_work'])
        self.assertEqual(len(result.failures),1,'R-454: the cell passed although the probe failure (exited 17) was lost')

if __name__=='__main__':unittest.main()
