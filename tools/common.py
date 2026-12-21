"""Development tooling only. No AI orchestration loop lives here."""
from __future__ import annotations
import hashlib, json, os, re, signal, subprocess, tempfile, time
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
# How long terminate_group waits, after its SIGKILL and the leader's reap, for killpg(pgid, 0) to answer ESRCH (CR-069).
GROUP_EMPTY_TIMEOUT=5.0
class GroupNotProved(Exception):
    """terminate_group could not prove the owned process group ended (CR-069). Not an OSError: run_check reads an
    OSError from execute as a command that never started."""

def _leader_state(proc: subprocess.Popen) -> str:
    """'running', 'exited' (a zombie not reaped yet: it keeps its pgid from reuse) or 'reaped', seen without reaping
    (os.waitid WNOWAIT)."""
    if proc.returncode is not None:return 'reaped'
    try:info=os.waitid(os.P_PID,proc.pid,os.WEXITED|os.WNOHANG|os.WNOWAIT)
    except ChildProcessError:return 'reaped'  # by another caller of this Popen (a thread polling it)
    return 'running' if info is None else 'exited'

def _pgid_of(pid: int) -> int:
    """The process group /proc/<pid>/stat names; FileNotFoundError or ProcessLookupError when the task is gone."""
    with open(f'/proc/{pid}/stat','rb') as f:data=f.read()
    fields=data[data.rfind(b')')+2:].split()
    return int(fields[2])

def _group_members(pgid: int) -> tuple[list[int],bool]:
    """The pids /proc shows in process group `pgid`, its leader excluded, and whether every entry was read (a task
    that ends between the listing and its read is no member)."""
    try:names=os.listdir('/proc')
    except OSError:return [],False
    members=[];complete=True
    for name in names:
        if not name.isdigit() or int(name)==pgid:continue
        try:group=_pgid_of(int(name))
        except (FileNotFoundError,ProcessLookupError):continue
        except (OSError,ValueError,IndexError):complete=False;continue
        if group==pgid:members.append(int(name))
    return members,complete

def _signal_members(pgid: int, sig: int, errors: list[str]) -> None:
    """`sig` to every member /proc shows in group `pgid`, each through a pidfd whose group is read again after the
    open, so a pid reused in between is never signalled (DC-FLAKE68 A3)."""
    for pid in _group_members(pgid)[0]:
        try:fd=os.pidfd_open(pid)
        except ProcessLookupError:continue
        except OSError as exc:errors.append(f'pidfd_open({pid}): {exc}');continue
        try:
            if _pgid_of(pid)==pgid:signal.pidfd_send_signal(fd,sig)
        except (FileNotFoundError,ProcessLookupError):pass
        except (OSError,ValueError,IndexError) as exc:errors.append(f'pid {pid}: {exc}')
        finally:os.close(fd)

def terminate_group(proc: subprocess.Popen, grace: float=2.0, empty_timeout: float|None=None) -> None:
    """Terminate the owned process group (started with start_new_session=True, so its pgid is proc.pid), children
    ignoring SIGTERM included, and prove it ended (DC-FLAKE68 S1 as Amendment 1/A3 refine it; CR-069):
      1. SIGTERM to the group, then up to `grace` s until the leader has exited and /proc shows no other member. The
         leader is seen with os.waitid(WNOWAIT), not reaped: as an unreaped zombie it keeps the pgid from reuse.
      2. killpg(pgid, SIGKILL) while the leader is still unreaped, then its reap (up to max(grace, 1) s).
      3. Until killpg(pgid, 0) answers ESRCH, within `empty_timeout` (GROUP_EMPTY_TIMEOUT) s: signal 0 is the only
         signal sent to the number after the reap; a member still there gets SIGKILL through a verified pidfd.
    A leader its caller already reaped gets no signal by number: its group's members get SIGTERM and SIGKILL through
    verified pidfds. S1's literal order (ESRCH before the reap) cannot hold: an unreaped zombie leader keeps
    killpg(pgid, 0) == 0 (DC-FLAKE68 Amendment 1). A process that left the group (setpgid, setsid) is outside it, as
    before. Raises GroupNotProved when a step does not end within its bound; it never returns with the group unproved."""
    pgid=proc.pid;bound=GROUP_EMPTY_TIMEOUT if empty_timeout is None else empty_timeout;errors:list[str]=[]
    if _leader_state(proc)=='reaped':_signal_members(pgid,signal.SIGTERM,errors)
    else:
        try:os.killpg(pgid,signal.SIGTERM)
        except ProcessLookupError:pass
    deadline=time.monotonic()+grace
    while time.monotonic()<deadline:
        if _leader_state(proc)!='running':
            members,complete=_group_members(pgid)
            if complete and not members:break
        time.sleep(0.02)
    if _leader_state(proc)!='reaped':
        try:os.killpg(pgid,signal.SIGKILL)  # the unreaped leader still holds pgid
        except ProcessLookupError:pass
    reap=max(grace,1.0)
    try:proc.wait(timeout=reap)
    except subprocess.TimeoutExpired:raise GroupNotProved(f'process group {pgid}: leader {pgid} not reaped within {reap} s of SIGKILL') from None
    end=time.monotonic()+bound
    while True:
        try:os.killpg(pgid,0)
        except ProcessLookupError:return
        except PermissionError:pass  # a member this user may not signal is still a member
        if time.monotonic()>=end:break
        _signal_members(pgid,signal.SIGKILL,errors)
        time.sleep(0.02)
    members=_group_members(pgid)[0]
    raise GroupNotProved(f'process group {pgid} not proved empty within {bound} s of SIGKILL (killpg({pgid}, 0) != ESRCH)'
                         +(f'; members {members}' if members else '')+(f'; {"; ".join(errors)}' if errors else ''))
class Terminated(Exception):
    """Termination observed by execute polling, or by the legacy protocol recorder's own lifecycle."""

class SignalRecord(dict):
    """Previous handlers plus every observed signal in delivery order, retained until main restores them."""
    def __init__(self):
        super().__init__();self.received=[];self.parent=None
    def handler(self,signum,frame):
        self.received.append(signum)
    def poll(self):
        if self.received:raise Terminated(', '.join(signal.Signals(s).name for s in self.received))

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
    out.parent.mkdir(parents=True,exist_ok=True);err.parent.mkdir(parents=True,exist_ok=True)
    start=time.monotonic();timed=False
    with out.open('wb') as fo,err.open('wb') as fe:
        p=None
        try:
            interrupted() # Before spawn: no child to clean up, started stays false.
            try:
                p=subprocess.Popen(list(argv),cwd=str(cwd),stdin=subprocess.PIPE if input_data is not None else subprocess.DEVNULL,
                                   stdout=fo,stderr=fe,start_new_session=True,env=env)
            except BaseException:
                interrupted() # A signal during a failed spawn is also NOT_STARTED.
                raise
            # No handler raises, so a successful Popen always reaches this notification and the cleanup owner.
            if on_spawn is not None:on_spawn()
            interrupted()
            deadline=time.monotonic()+timeout;data=input_data
            while True:
                interrupted()
                remaining=deadline-time.monotonic()
                if remaining<=0:
                    timed=True;terminate_group(p,grace);interrupted();break
                try:
                    p.communicate(input=data,timeout=min(0.05,remaining))
                    interrupted()
                    break
                except subprocess.TimeoutExpired:
                    # communicate retains unsent input across retries; resubmitting it is an error.
                    data=None
        except BaseException as exc:
            # A GroupNotProved comes from a terminate_group that already ran every step. Otherwise the in-flight
            # exception stays the outcome (run_check records a signal as 130) and an unproved group is attached to it
            # (DC-FLAKE68 A5, CR-069).
            if p is not None and not isinstance(exc,GroupNotProved):
                try:terminate_group(p,grace)
                except GroupNotProved as group:exc.add_note(f'GroupNotProved: {group}')
            raise
        return (124 if timed else int(p.returncode)),timed,time.monotonic()-start
