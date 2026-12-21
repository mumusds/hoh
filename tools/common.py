"""Development tooling only. No AI orchestration loop lives here."""
from __future__ import annotations
import errno, hashlib, json, os, re, signal, subprocess, tempfile, time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Sequence
ROOT = Path(__file__).resolve().parents[1]
# Generated/third-party trees that kit validators must never scan or hash.
EXCLUDED_DIRS = frozenset({'.git','.hoh','.hoh-dev','.venv','venv','node_modules','target','dist','__pycache__'})
def is_excluded(path: Path, root: Path) -> bool:
    return any(part in EXCLUDED_DIRS for part in path.relative_to(root).parts)
def flag_supported(help_text: str, flag: str) -> bool:
    """Whole-token match so '--mode' is not satisfied by '--model'."""
    return re.search(r'(?<![\w-])'+re.escape(flag)+r'(?![\w-])',help_text) is not None
def running_as_root() -> bool:
    return hasattr(os,'geteuid') and os.geteuid()==0
def utcnow() -> str:
    return datetime.now(timezone.utc).isoformat()
def sha256(path: Path) -> str:
    h=hashlib.sha256()
    with path.open('rb') as f:
        for b in iter(lambda:f.read(1024*1024),b''): h.update(b)
    return h.hexdigest()
def load_json(path: Path) -> Any:
    with path.open(encoding='utf-8') as f: return json.load(f)
def atomic_json(path: Path, data: Any, exclusive: bool=False) -> None:
    """Write via temp file + fsync. exclusive=True fails atomically if path exists."""
    path.parent.mkdir(parents=True,exist_ok=True)
    fd,tmp=tempfile.mkstemp(prefix='.'+path.name+'.',dir=path.parent)
    try:
        with os.fdopen(fd,'w',encoding='utf-8') as f:
            json.dump(data,f,ensure_ascii=False,indent=2);f.write('\n');f.flush();os.fsync(f.fileno())
        if exclusive:os.link(tmp,path)  # raises FileExistsError; never overwrites
        else:os.replace(tmp,path)
        dfd=os.open(path.parent,os.O_DIRECTORY)
        try: os.fsync(dfd)
        finally: os.close(dfd)
    finally:
        if os.path.exists(tmp):os.unlink(tmp)
def safe_path(root: Path, rel: str) -> Path:
    if not isinstance(rel,str) or not rel: raise ValueError('empty artifact path')
    if Path(rel).is_absolute(): raise ValueError('artifact path must be relative')
    p=(root/rel).resolve()
    if not p.is_relative_to(root.resolve()): raise ValueError('artifact escapes bundle/project root')
    return p
def ref_for(path: Path, root: Path=ROOT) -> dict[str,str]:
    p=path.resolve()
    return {'path':str(p.relative_to(root.resolve())),'sha256':sha256(p)}
# How long terminate_group waits, after its SIGKILL, for the original group to be proved empty (P1) or seen without a
# member (P2) (CR-069).
GROUP_EMPTY_TIMEOUT=5.0
# How long group_pin waits for Popen's reap lock: Popen.poll and a timed Popen.wait hold it for a moment only; a
# Popen.wait without a timeout holds it until the leader exits, and then there is no pin (DC-PK9-TERMGROUP A1-2).
PIN_LOCK_TIMEOUT=0.5
# pidfd_send_signal's PIDFD_SIGNAL_PROCESS_GROUP (linux/pidfd.h, Linux >= 6.9): the signal goes to the process group
# the pidfd's process leads, addressed by that process's struct pid, which a reused group number never is.
PIDFD_SIGNAL_PROCESS_GROUP=4
# terminate_group uses P1 (the group pidfd) where the kernel accepts the flag; the tests set this False to run the P2
# fallback on a kernel that has P1 (DC-PK9-TERMGROUP).
GROUP_PIDFD=True
# What terminate_group returns (DC-PK9-TERMGROUP Amendment 1, A1-1). Only P1's outcome is a proof that the original
# group is empty. P2 kills and scans /proc, NO PIN only scans: they report that no member was seen, which the limits
# CR-069 names (PK9-R-202, PK9-R-203) can make untrue.
PROVED_EMPTY='proved empty'
KILLED_NO_MEMBER_SEEN='killed, no member seen'
NO_MEMBER_SEEN='nothing sent, no member seen'
class GroupNotProved(Exception):
    """terminate_group could not end with one of its outcomes: the owned process group was neither proved empty (P1) nor
    seen without a member (P2, NO PIN) (CR-069). Not an OSError: run_check reads an OSError from execute as a command
    that never started."""

def _sigchld_ignored() -> bool:
    """Whether SIGCHLD is ignored here, as Python's signal module sees it: the kernel then reaps every child that
    exits, outside Popen, so precondition P0 cannot hold (DC-PK9-TERMGROUP A1-3)."""
    return signal.getsignal(signal.SIGCHLD)==signal.SIG_IGN

def _leader_state(proc: subprocess.Popen) -> str:
    """'running', 'exited' (a zombie not reaped yet: it keeps its pgid from reuse) or 'reaped', seen without reaping
    (os.waitid WNOWAIT)."""
    if proc.returncode is not None:return 'reaped'
    try:info=os.waitid(os.P_PID,proc.pid,os.WEXITED|os.WNOHANG|os.WNOWAIT)
    except ChildProcessError:return 'reaped'  # by another caller of this Popen (a thread polling it), or outside Popen
    return 'running' if info is None else 'exited'

def _pgid_of(pid: int) -> int:
    """The process group /proc/<pid>/stat names; FileNotFoundError or ProcessLookupError when the task is gone."""
    with open(f'/proc/{pid}/stat','rb') as f:data=f.read()
    fields=data[data.rfind(b')')+2:].split()
    return int(fields[2])

def _group_members(pgid: int) -> tuple[list[int],bool]:
    """The pids /proc shows in process group `pgid` (a process numbered `pgid` included) and whether every entry was
    read (a task that ends between the listing and its read is no member). The numbers name the original group only
    while it is pinned (DC-PK9-TERMGROUP I1). Not a snapshot: a process forked or moved into the group while the scan
    runs can be missed (PK9-R-202), so an empty result is 'no member seen', never a proof."""
    try:names=os.listdir('/proc')
    except OSError:return [],False
    members=[];complete=True
    for name in names:
        if not name.isdigit():continue
        try:group=_pgid_of(int(name))
        except (FileNotFoundError,ProcessLookupError):continue
        except (OSError,ValueError,IndexError):complete=False;continue
        if group==pgid:members.append(int(name))
    return members,complete

def group_pin(proc: subprocess.Popen) -> int|None:
    """P1's pin (DC-PK9-TERMGROUP I1, I2, Amendment 1 A1-2): a pidfd of the group's leader, or None. Under Popen's reap
    lock (acquired within PIN_LOCK_TIMEOUT s, else no pin), so no Popen method reaps the leader meanwhile: the leader is
    not reaped yet (returncode), the pidfd is opened, and it is kept only if os.waitid(WNOWAIT) then still finds the
    leader an unreaped child of this process: never reaped since its spawn, its pid was never free for reuse, so the
    pidfd is the leader's. Under precondition P0 (terminate_group) nothing outside Popen reaps it either; with SIGCHLD
    ignored there is no pin. Every exit before the pidfd is returned closes it; the caller closes the returned one."""
    lock=getattr(proc,'_waitpid_lock',None)
    if lock is None or _sigchld_ignored() or not lock.acquire(timeout=PIN_LOCK_TIMEOUT):return None
    fd=None
    try:
        if proc.returncode is not None:return None
        fd=os.pidfd_open(proc.pid)
        os.waitid(os.P_PID,proc.pid,os.WEXITED|os.WNOHANG|os.WNOWAIT)
    except BaseException as exc:
        if fd is not None:os.close(fd)
        if isinstance(exc,OSError):return None
        raise
    finally:lock.release()
    return fd

def _group_signal(fd: int, sig: int) -> bool:
    """`sig` through the P1 pin to the group its leader leads: False when the kernel finds no process in that group
    (ESRCH), True when it found one (one this user may not signal included)."""
    try:signal.pidfd_send_signal(fd,sig,None,PIDFD_SIGNAL_PROCESS_GROUP)
    except ProcessLookupError:return False
    except PermissionError:pass
    return True

def _group_pidfd(fd: int|None) -> bool:
    """Whether P1 applies: a pin, the switch on, and a kernel that accepts the flag (signal 0 answers EINVAL where it
    does not; any other answer means it was accepted)."""
    if fd is None or not GROUP_PIDFD:return False
    try:_group_signal(fd,0)
    except OSError as exc:
        if exc.errno==errno.EINVAL:return False
        raise
    return True

def _terminate_p1(proc: subprocess.Popen, fd: int, grace: float, bound: float) -> str:
    """P1: every signal goes through the pin with PIDFD_SIGNAL_PROCESS_GROUP, so only the original group is addressed,
    before and after the leader's reap; who reaps the leader does not matter. The proof: signal 0 through the pin
    answers ESRCH once the leader is reaped (an unreaped leader is still in its group) and no member is left. The kernel
    answers for the group as a whole at that moment, and an empty group cannot be joined again (setpgid needs a process
    in the target group; a reused number is another struct pid), so members that fork, exit, leave or rejoin during
    the cleanup cannot hide from it (PK9-R-202, PK9-R-203)."""
    pgid=proc.pid
    _group_signal(fd,signal.SIGTERM)
    deadline=time.monotonic()+grace
    while time.monotonic()<deadline:
        if proc.poll() is not None and not _group_signal(fd,0):return PROVED_EMPTY
        time.sleep(0.02)
    _group_signal(fd,signal.SIGKILL)
    reap=max(grace,1.0)
    try:proc.wait(timeout=reap)
    except subprocess.TimeoutExpired:raise GroupNotProved(f'process group {pgid}: leader {pgid} not reaped within {reap} s of SIGKILL') from None
    end=time.monotonic()+bound
    while _group_signal(fd,0):
        if time.monotonic()>=end:
            # While the original group has a process, its number is not free, so /proc's pgid names that group.
            members=[pid for pid in _group_members(pgid)[0] if pid!=pgid]
            raise GroupNotProved(f'process group {pgid} not proved empty within {bound} s of SIGKILL (signal 0 through '
                                 'the group pidfd != ESRCH)'+(f'; members {members}' if members else ''))
        _group_signal(fd,signal.SIGKILL)
        time.sleep(0.02)
    return PROVED_EMPTY

def _reap(proc: subprocess.Popen, bound: float) -> None:
    """The leader's reap under proc._waitpid_lock, which the caller holds, with Popen's own exit-status handling, so
    proc.returncode is set as Popen.wait would set it."""
    end=time.monotonic()+bound
    while True:
        pid,status=os.waitpid(proc.pid,os.WNOHANG)
        if pid==proc.pid:
            proc._handle_exitstatus(status);return
        if time.monotonic()>=end:raise GroupNotProved(f'process group {proc.pid}: leader {proc.pid} not reaped within {bound} s of SIGKILL')
        time.sleep(0.01)

def _killpg_pinned(proc: subprocess.Popen, sig: int) -> None:
    """P2's signal by number, sent only while the leader still holds the number: its state is re-read right before.
    Once it is reaped -- outside Popen, as precondition P0 excludes (another thread's os.waitpid(-1), a SIGCHLD handler
    that reaps) -- nothing more is sent (DC-PK9-TERMGROUP A1-3). The re-read detects such a reaper; it cannot exclude
    one that reaps between the re-read and the signal: that is what P0 is for."""
    if _leader_state(proc)=='reaped':
        raise GroupNotProved(f'process group {proc.pid}: leader {proc.pid} reaped outside Popen during P2 (precondition '
                             'P0 broken); nothing more is sent to the number')
    os.killpg(proc.pid,sig)

def _terminate_p2(proc: subprocess.Popen, grace: float, bound: float) -> str:
    """P2, under proc._waitpid_lock with the leader unreaped: no Popen method can reap it meanwhile, so its pid keeps
    the group number and killpg and /proc's pgid name the original group. The leader is reaped last; nothing is sent
    after its reap, not even signal 0. A kill and scan, not a proof (A1-1): a fork/exit chain can race the /proc scan
    (PK9-R-202), and the zombie leader keeps the group joinable, so a same-session process that left it can rejoin it
    after the last scan, before the reap (PK9-R-203)."""
    pgid=proc.pid
    _killpg_pinned(proc,signal.SIGTERM)
    deadline=time.monotonic()+grace
    while time.monotonic()<deadline:
        if _leader_state(proc)!='running':
            members,complete=_group_members(pgid)
            if complete and not [pid for pid in members if pid!=pgid]:break
        time.sleep(0.02)
    end=time.monotonic()+bound;failure=None
    while True:
        _killpg_pinned(proc,signal.SIGKILL)
        members,complete=_group_members(pgid);members=[pid for pid in members if pid!=pgid]
        if complete and not members:break
        if time.monotonic()>=end:
            failure=(f'process group {pgid}: a member still seen {bound} s after SIGKILL (P2, kill and scan)'
                     +(f'; members {members}' if members else '')+('' if complete else '; /proc scan incomplete'))
            break
        time.sleep(0.02)
    _reap(proc,max(grace,1.0))
    if failure:raise GroupNotProved(failure)
    return KILLED_NO_MEMBER_SEEN

def _unpinned(pgid: int, why: str) -> str:
    """NO PIN: no signal can address the original group (`why`), so nothing is sent. A complete /proc scan without a
    process in group `pgid` returns NO_MEMBER_SEEN (any process of the original group holds the number, so it would be
    in the scan unless it races the scan: PK9-R-202); anything else is GroupNotProved."""
    found,complete=_group_members(pgid)
    if complete and not found:return NO_MEMBER_SEEN
    raise GroupNotProved(f'process group {pgid}: {why}; the group is not addressable'
                         +(f'; processes in group {pgid}: {found}' if found else '')+('' if complete else '; /proc scan incomplete'))

def terminate_group(proc: subprocess.Popen, grace: float=2.0, empty_timeout: float|None=None, pin: int|None=None) -> str:
    """Terminate the owned process group (started with start_new_session=True, so its pgid is proc.pid), children
    ignoring SIGTERM included (DC-FLAKE68 S1 as Amendment 1/A3 refine it; DC-PK9-TERMGROUP and its Amendment 1; CR-069).
    No signal, 0 included, goes to the group number or a member pid unless the original group is pinned then. Returns
    the outcome reached; only P1's is a proof:
      P1, the group pidfd `pin` (execute's, opened at spawn), else one opened here (group_pin), where the kernel accepts
          PIDFD_SIGNAL_PROCESS_GROUP: SIGTERM, up to `grace` s, SIGKILL, the leader's reap (up to max(grace, 1) s), then
          ESRCH through the pidfd within `empty_timeout` (GROUP_EMPTY_TIMEOUT) s: PROVED_EMPTY.
      P2, else, the owned unreaped leader under proc._waitpid_lock (held throughout; acquired within the same bound):
          killpg SIGTERM, up to `grace` s, killpg SIGKILL until a complete /proc scan shows no other member, then the
          leader's reap (up to max(grace, 1) s); the leader is re-read before each killpg and nothing is sent once it is
          reaped. A kill and scan, no proof: KILLED_NO_MEMBER_SEEN (limits PK9-R-202, PK9-R-203).
      NO PIN, else (the leader was reaped before the call, or SIGCHLD is ignored): nothing is sent; a complete /proc
          scan without a process in the group: NO_MEMBER_SEEN, no proof (limit PK9-R-202).
    Precondition P0: this process reaps its children only through Popen (poll, wait, communicate), so Popen's reap lock
    decides when the leader is reaped. Checked where cheap: SIGCHLD ignored (the kernel reaps) trusts no pin, `pin`
    included, and uses no P2 (NO PIN). Not checkable, so excluded by P0: another thread's os.waitpid(-1) or os.wait(), a
    SIGCHLD handler that reaps, SA_NOCLDWAIT or a SIGCHLD disposition changed below Python; P2 raises once it sees such
    a reap. The boundary is the process group: a process that left it (setpgid, setsid) is outside, as before. Raises
    GroupNotProved when the group is not pinned and a process is seen in it, when a member is still seen or a step does
    not end within its bound; it never returns with a member seen."""
    pgid=proc.pid;bound=max(GROUP_EMPTY_TIMEOUT if empty_timeout is None else empty_timeout,0.0);own=None
    try:
        if _sigchld_ignored():
            return _unpinned(pgid,'SIGCHLD is ignored, so the kernel reaps children outside Popen (precondition P0): no '
                                  'pin is trusted')
        own=group_pin(proc) if pin is None else None
        fd=pin if pin is not None else own
        if _group_pidfd(fd):return _terminate_p1(proc,fd,grace,bound)
        lock=getattr(proc,'_waitpid_lock',None)
        if lock is None or not lock.acquire(timeout=bound):
            raise GroupNotProved(f"process group {pgid}: Popen's reap lock not acquired within {bound} s; the group is not pinned")
        try:
            if _leader_state(proc)!='reaped':return _terminate_p2(proc,grace,bound)
        finally:lock.release()
        return _unpinned(pgid,'leader reaped before cleanup')
    except OSError as exc:
        # An OSError from execute reads as a command that never started (run_check).
        raise GroupNotProved(f'process group {pgid}: {exc}') from exc
    finally:
        if own is not None:os.close(own)
class Terminated(Exception):
    """Termination observed by execute polling, or by the legacy protocol recorder's own lifecycle."""

class SignalRecord(dict):
    """Previous handlers plus every observed signal in delivery order, retained until main restores them."""
    def __init__(self):
        super().__init__();self.received=[];self.parent=None
    def handler(self,signum,frame):
        self.received.append(signum)
    def poll(self):
        got=list(self.received)
        if got:
            exc=Terminated(', '.join(signal.Signals(s).name for s in got))
            exc.record,exc.carried=self,len(got)  # the signals of this record it names (A1-4)
            raise exc

_signal_record=None

def install_termination_handlers() -> dict:
    """Legacy recorder only: its own Proc registry and signal masking handle exception-based cancellation.

    execute callers must use install_interrupt_handlers instead; changing this entry would break the recorder's
    separate lifecycle (tests/bundle/test_record.py).
    """
    def handler(signum,frame):raise Terminated(signal.Signals(signum).name)
    return {s:signal.signal(s,handler) for s in (signal.SIGTERM,signal.SIGHUP)}

def install_interrupt_handlers() -> SignalRecord:
    global _signal_record
    record=SignalRecord();record.parent=_signal_record;_signal_record=record
    try:
        for signum in (signal.SIGINT,signal.SIGTERM,signal.SIGHUP):
            previous=signal.getsignal(signum)
            # M3LS-200: a background job without job control inherits SIGINT ignored; keep it so (unrecorded).
            if signum==signal.SIGINT and previous==signal.SIG_IGN:continue
            record[signum]=previous
            signal.signal(signum,record.handler)
    except BaseException:
        restore_handlers(record)
        raise
    return record

def restore_handlers(previous: dict) -> None:
    global _signal_record
    for s,h in previous.items():signal.signal(s,h)
    if isinstance(previous,SignalRecord):_signal_record=previous.parent

def execute(argv: Sequence[str],cwd: Path,out: Path,err: Path,timeout: float,input_data: bytes|None=None,env: dict[str,str]|None=None,grace: float=2.0,on_spawn: Callable[[],None]|None=None) -> tuple[int,bool,float]:
    if not argv or timeout<=0: raise ValueError('command and positive timeout required')
    signals=_signal_record
    def interrupted():
        if signals is not None:signals.poll()
    def recorded() -> Terminated|None:
        """The Terminated a recorded termination signal raises (I3), else None."""
        try:interrupted()
        except Terminated as exc:return exc
        return None
    def unreported(exc: BaseException) -> str:
        """The recorded signals `exc` does not name yet (A1-4): a Terminated this call's record raised names those
        received up to its poll; any other exception names none."""
        if signals is None:return ''
        got=list(signals.received)
        known=exc.carried if isinstance(exc,Terminated) and getattr(exc,'record',None) is signals else 0
        return ', '.join(signal.Signals(s).name for s in got[known:])
    out.parent.mkdir(parents=True,exist_ok=True);err.parent.mkdir(parents=True,exist_ok=True)
    start=time.monotonic();timed=False
    with out.open('wb') as fo,err.open('wb') as fe:
        p=None;pin=None;cleaned=False
        try:
            interrupted() # Before spawn: no child to clean up, started stays false.
            try:
                p=subprocess.Popen(list(argv),cwd=str(cwd),stdin=subprocess.PIPE if input_data is not None else subprocess.DEVNULL,
                                   stdout=fo,stderr=fe,start_new_session=True,env=env)
            except BaseException:
                interrupted() # A signal during a failed spawn is also NOT_STARTED.
                raise
            # The P1 pin while the leader is surely unreaped, before anything can reap it (DC-PK9-TERMGROUP I2).
            pin=group_pin(p)
            # No handler raises, so a successful Popen always reaches this notification and the cleanup owner.
            if on_spawn is not None:on_spawn()
            interrupted()
            deadline=time.monotonic()+timeout;data=input_data
            while True:
                interrupted()
                remaining=deadline-time.monotonic()
                if remaining<=0:
                    timed=True;cleaned=True  # I4: this call's cleanup ran, whether it returns or raises
                    try:terminate_group(p,grace,pin=pin)
                    except GroupNotProved as group:
                        # I3: a signal recorded meanwhile outranks the unproved group, which becomes its note.
                        outcome=recorded()
                        if outcome is None:raise
                        outcome.add_note(f'GroupNotProved: {group}')
                        raise outcome from group
                    interrupted();break
                try:
                    p.communicate(input=data,timeout=min(0.05,remaining))
                    interrupted()
                    break
                except subprocess.TimeoutExpired:
                    # communicate retains unsent input across retries; resubmitting it is an error.
                    data=None
        except BaseException as exc:
            # I4: whether this call's terminate_group ran decides, never the exception's type (on_spawn may raise
            # another group's GroupNotProved). I3 (DC-FLAKE68 A5, CR-069): the in-flight exception stays the outcome
            # (run_check records a signal as 130); an unproved group and every recorded signal it does not name yet,
            # one recorded during the cleanup included, become notes on it, whatever its type (A1-4).
            if p is not None:
                if not cleaned:
                    cleaned=True
                    try:terminate_group(p,grace,pin=pin)
                    except GroupNotProved as group:exc.add_note(f'GroupNotProved: {group}')
                if names:=unreported(exc):exc.add_note(f'Terminated: {names}')
            raise
        finally:
            if pin is not None:os.close(pin)
        return (124 if timed else int(p.returncode)),timed,time.monotonic()-start
