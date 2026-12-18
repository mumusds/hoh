#!/usr/bin/env python3
"""Check-only agent installation snapshot C' (docs/adr/ADR-045.md decisions 1-3 and 9).

make    copies the complete installation closures of claude, codex and pi plus Node from the user's installation
        (read only; no user launcher runs) into <root>/<snapshot_id>, probes the copies in the E-probe environment,
        registers snapshot.json, makes the tree read-only and moves it into place atomically.
verify  recomputes the closure manifest of a snapshot: OK, MODIFIED or NOT_REGISTERED.
delete  removes one registered snapshot by its exact path under the use lock: lstat first, verify before any mode
        change, top-down write restore through directory fds, bottom-up unlink through dir_fd, snapshot.json last.
        SIGINT/SIGTERM/SIGHUP stop delete between steps with exact counts.
root    prints the snapshot root.
observe runs every --version/--help probe of the copies (`observe <C'> [--out FILE]`) in the E-probe environment and
        samples /proc/<pid>/exe, cmdline and the executable mappings of the probe process and every descendant at
        each exec and exit (ptrace stops, from the copy's own exec until the last tracee is reaped; a tracee no
        fork/clone stop named is found through /proc), each path classified by decision 1's class table (K1 K0 K3
        K4a K2 K4b, first hit), with the E1/E2 offline identity of the copy (S2-b, S2D-F-100). A probe FAILs on any
        failure (a non-zero exit included, and a descendant made with CLONE_UNTRACED that a /proc scan finds: it is
        killed); BLOCKED only for Codex with no failure and no vendored ELF seen.
probe   runs one registered copy (`probe <C'> <agent> [--out FILE] -- <args>`) in the E-probe environment, verify OK
        before and after, and records its stdout byte-exact with its provenance (S2-b: the real `exec resume --help`).
        observe and probe hold the use lock (LOCK_SH) from before the first verify until after the last one.

Below a pinned root (the snapshot root, .staging, a snapshot or staging directory) every component is opened with
openat(O_DIRECTORY|O_NOFOLLOW) and every change goes through those fds; an entry's identity is (st_dev, st_ino,
st_ctime_ns, type) from the fd the tool created or opened, and each change is applied only to an fd whose fstat equals
it at that moment (DC-S2B-FD; the same-user residual is ADR-045 decision 2).

Ending what a probe started (DC-FLAKE68 Amendment 4, D1-D3). Whatever the kernel can do to a live process of this user --
EINTR, EAGAIN, EMFILE, a process that exits between two calls, ECHILD after a wait outside this tool, signals at any point
-- make, probe and observe neither return nor raise while a process of the probe's session or a traced descendant lives. A
fault the kernel does not produce for such a process (a persistent EIO on /proc/<pid>/stat, on the /proc listing, on
pidfd_open or pidfd_send_signal, or a malformed stat line) hides a process that nothing in user space can then identify:
the call fails inside its stated time and names every pid it could not verify with the errno, or "listing failed:
errno=N"; it never reports success and never signals a pid it did not verify. So does an EMFILE that lasts for a whole
step. A process that outlives such a fault is the declared boundary of this /proc design, like one that left the session
with setsid (reported while it holds the probe's stdout or stderr) and one no pidfd can be opened on.
Longest cleanup after a probe's own limit, a failure or a signal: probe 23 s, make 27 s, observe 28 s; terminate_group,
_Trace.finish, run_probe, _observe_once and make state their steps path by path.

Exit codes: 0 done / OK; 1 failed / MODIFIED / refused; 3 BLOCKED / NOT_REGISTERED; 2 usage.
"""
from __future__ import annotations
import argparse,contextlib,errno,fcntl,functools,hashlib,json,os,platform,re,secrets,selectors,shutil,signal,stat,subprocess,sys,threading,time
from dataclasses import dataclass,field
from datetime import datetime,timezone
from pathlib import Path
from typing import Callable,Iterable,Mapping
from common import (ROOT,Terminated,flag_supported,install_interrupt_handlers,install_termination_handlers,
                    restore_handlers as _common_restore_handlers,utcnow)
from agent_task import PARENT_SESSION_VARS,REQUIRED

TOOL='tools/agent_snapshot.py'
SNAPSHOT_JSON='snapshot.json'
NAME=re.compile(r'^snap-(\d{8})-([0-9a-f]{12})$')
# One manifest line per entry kind (Entry.line); fields are separated by one space, escaped names carry none.
_TOKEN=r'[^\x00-\x20\x7f]+'
MANIFEST_LINE=re.compile(rf'dir {_TOKEN} [0-7]{{4}}|file {_TOKEN} [0-7]{{4}} [0-9]+ [0-9a-f]{{64}}|symlink {_TOKEN} {_TOKEN}|special {_TOKEN} [0-7]{{4}}')
# The task identifier names make's staging and E-probe directories directly under <root>/.staging (docs/24 §2.6).
TASK=re.compile(r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$')
# A root under these is refused by make (decision 2: /tmp is a quota-limited tmpfs).
TMP_ROOTS=(Path('/tmp'),)
AGENTS=('claude','codex','pi')
SWITCHES=('DISABLE_AUTOUPDATER','DISABLE_UPDATES')
PI_GUARD_FILES=('dist/bundle/cli.js','dist/main.js','dist/package-manager-cli.js')
PI_GUARD_NAMES=('PI_MANAGED_INSTALL_ROOT','cleanupManagedInstall')
CODEX_TARGETS={('linux','x86_64'):('x86_64-unknown-linux-musl','@openai/codex-linux-x64'),
               ('linux','aarch64'):('aarch64-unknown-linux-musl','@openai/codex-linux-arm64')}
# E-probe (decision 2): set, removed (names only are recorded) and isolated into one exclusive empty directory.
ENV_SET={'DISABLE_AUTOUPDATER':'1','DISABLE_UPDATES':'1','PI_SKIP_VERSION_CHECK':'1','PI_OFFLINE':'1','PI_TELEMETRY':'0'}
ISOLATED=('HOME','XDG_CONFIG_HOME','XDG_DATA_HOME','XDG_CACHE_HOME','XDG_STATE_HOME','CODEX_HOME','CLAUDE_CONFIG_DIR',
          'PI_CODING_AGENT_DIR','TMPDIR')
REMOVED_NAMES=frozenset({'NODE_PATH','NODE_OPTIONS','LD_PRELOAD','LD_LIBRARY_PATH'})|PARENT_SESSION_VARS
REMOVED_PREFIXES=('PI_','CODEX_MANAGED_','HOH_')
PROBE_TIMEOUT=60
HELP={'claude':{'help':['--help']},'codex':{'exec_help':['exec','--help'],'app_server_help':['app-server','--help']},
      'pi':{'help':['--help']}}
S1B_HELP={'claude':{'help':'help.txt'},'codex':{'exec_help':'help-exec.txt','app_server_help':'help-app-server.txt'},
          'pi':{'help':'help.txt'}}
SUBTREES={'claude':('bin/claude',),'codex':('bin/codex','codex'),'pi':('bin/pi','pi'),'node':('node',)}
OPEN_DIR=os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW|os.O_CLOEXEC
OPEN_FILE=os.O_RDONLY|os.O_NOFOLLOW|os.O_CLOEXEC|os.O_NONBLOCK|os.O_NOCTTY
OPEN_ENTRY=os.O_PATH|os.O_NOFOLLOW|os.O_CLOEXEC  # any entry, a symlink included: fstat and readlink only
CHUNK=1<<20

class Blocked(Exception):
    """A precondition does not hold (no CLI, unsupported layout, unproven neutralisation): exit 3."""
class MakeFailed(Exception):
    """make could not produce a registered snapshot: exit 1."""
class Unsafe(OSError):
    """An entry is not the identity recorded for it, or a file has another link: nothing touches it."""

# ---------------------------------------------------------------- root rule (decision 2, 位置)

def _git(checkout: Path, *args: str) -> str|None:
    env={k:v for k,v in os.environ.items() if not k.startswith('GIT_')}
    try:p=subprocess.run(['git','-C',str(checkout),*args],capture_output=True,text=True,timeout=30,env=env,preexec_fn=_child_setup)
    except (OSError,subprocess.TimeoutExpired):return None
    return p.stdout.strip() if p.returncode==0 and p.stdout.strip() else None

def snapshot_root(environ: Mapping[str,str], checkout: Path=ROOT) -> Path:
    """HOH_AGENT_SNAPSHOT_ROOT, else the parent of the git common dir's parent: the main checkout and each of its
    worktrees name the same root."""
    explicit=environ.get('HOH_AGENT_SNAPSHOT_ROOT')
    if explicit:
        if not os.path.isabs(explicit):raise Blocked(f'HOH_AGENT_SNAPSHOT_ROOT must be absolute: {explicit!r}')
        return Path(explicit)
    common=_git(checkout,'rev-parse','--path-format=absolute','--git-common-dir')
    if common is None:raise Blocked(f'{checkout} is not a git checkout or git is unavailable: set HOH_AGENT_SNAPSHOT_ROOT')
    return Path(common).resolve().parents[1]/'hoh-agent-snapshots'

def _checkouts(checkout: Path) -> list[Path]:
    found=[Path(os.path.realpath(checkout))]
    listing=_git(checkout,'worktree','list','--porcelain') or ''
    found+=[Path(os.path.realpath(l[len('worktree '):])) for l in listing.splitlines() if l.startswith('worktree ')]
    return found

def root_problems(root: Path, checkout: Path=ROOT) -> list[str]:
    """Why make refuses this root: it must be absolute and outside every checkout of this repository and /tmp."""
    if not Path(root).is_absolute():return [f'the snapshot root must be absolute: {root}']
    real=Path(os.path.realpath(root));problems=[]
    for t in TMP_ROOTS:
        t=Path(os.path.realpath(t))
        if real==t or real.is_relative_to(t):problems.append(f'the snapshot root {root} is under {t}')
    for c in _checkouts(checkout):
        if real==c or real.is_relative_to(c):problems.append(f'the snapshot root {root} is inside the checkout {c}')
    return problems

# ---------------------------------------------------------------- closure manifest (decision 2, 闭包哈希)

def _esc(text: str) -> str:
    return text.replace('%','%25').replace(' ','%20')

def _unesc(text: str) -> str:
    return text.replace('%20',' ').replace('%25','%')

def _bad_name(name: str) -> bool:
    try:name.encode('utf-8')
    except UnicodeEncodeError:return True
    return any(ord(ch)<32 or ord(ch)==127 for ch in name)

@dataclass
class Entry:
    rel: str
    kind: str  # dir | file | symlink | special
    mode: int
    size: int=0
    sha256: str=''
    target: str=''
    @property
    def line(self) -> str:
        rel=_esc(self.rel)
        if self.kind=='dir':return f'dir {rel} {self.mode:04o}'
        if self.kind=='file':return f'file {rel} {self.mode:04o} {self.size} {self.sha256}'
        if self.kind=='symlink':return f'symlink {rel} {_esc(self.target)}'
        return f'special {rel} {self.mode:04o}'

@dataclass
class Scan:
    entries: list[Entry]=field(default_factory=list)
    problems: list[str]=field(default_factory=list)
    idents: dict[str,tuple[int,int,int,int]]=field(default_factory=dict)  # relpath -> identity (_ident), snapshot.json included
    shared: list[str]=field(default_factory=list)  # regular files with st_nlink != 1, snapshot.json included
    registration: os.stat_result|None=None  # lstat of <root>/snapshot.json, which is never a closure entry
    root_fd: int=-1  # the scanned directory: symlinks are resolved from it
    @property
    def lines(self) -> list[str]:
        return [e.line for e in sorted(self.entries,key=lambda e:e.rel)]
    @property
    def rels(self) -> set[str]:
        return {e.rel for e in self.entries}

def line_rel(line: str) -> str:
    return _unesc(line.split(' ')[1])

def closure_of(lines: Iterable[str]) -> str:
    return hashlib.sha256(('\n'.join(lines)+'\n').encode('utf-8')).hexdigest()

def _hash_fd(fd: int) -> str:
    h=hashlib.sha256()
    while chunk:=os.read(fd,CHUNK):h.update(chunk)
    return h.hexdigest()

def file_sha256(path: Path) -> str:
    fd=os.open(path,OPEN_FILE)
    with _Owned(fd,str(path)):
        if not stat.S_ISREG(_sys_fstat(fd).st_mode):raise OSError(errno.EINVAL,f'not a regular file: {path}')
        return _hash_fd(fd)

def copied_sha256(fd: int) -> str:
    """The sha256 of a copy, read back from the start of the copy's own fd."""
    os.lseek(fd,0,os.SEEK_SET);return _hash_fd(fd)

def _join(rel: str, name: str) -> str:
    return name if rel=='.' else f'{rel}/{name}'

def _split(rel: str) -> tuple[str,str]:
    parent,_,name=rel.rpartition('/');return parent or '.',name

# ---------------------------------------------------------------- identity (DC-S2B-FD)
# An entry's identity is (st_dev, st_ino, st_ctime_ns, file type), taken from the fd this tool created or opened on it
# and refreshed from that fd after each of its own changes. A reused inode number carries a new st_ctime, so it is not
# the recorded entry. Every change is applied to an fd whose fstat equals the record at that moment (fchmod, writes and
# creation in a directory on the fd itself; unlink/rmdir after opening the entry O_PATH|O_NOFOLLOW through its directory
# fd and comparing). Below the pinned root every component is opened with openat(O_DIRECTORY|O_NOFOLLOW): no path
# string below it is used for a change. Residual (ADR-045 decision 2): a same-user process changing the same entry
# between that fstat and the syscall.

Ident=tuple[int,int,int,int]

def _ident(st: os.stat_result|None) -> Ident|None:
    return None if st is None else (st.st_dev,st.st_ino,st.st_ctime_ns,stat.S_IFMT(st.st_mode))

def _same_object(st: os.stat_result, want: Ident|None) -> bool:
    """The same inode of the same type (st_ctime not compared): what an open of a recorded entry must find."""
    return want is not None and (st.st_dev,st.st_ino,stat.S_IFMT(st.st_mode))==(want[0],want[1],want[3])

def _check(st: os.stat_result, want: Ident|None, rel: str, since: str, *, file: bool=False) -> None:
    """st, an fstat of the fd about to be changed, is the recorded entry, unchanged since the record; a file has no
    other link."""
    if not _same_object(st,want):raise Unsafe(f'{rel} changed after {since}')
    if file and st.st_nlink!=1:raise Unsafe(f'{rel}: {st.st_nlink} hard links')
    if st.st_ctime_ns!=want[2]:raise Unsafe(f'{rel} changed after {since}')

def _why_changed(fd: int, rel: str, registered: set[str]|None, idents: Mapping[str,Ident], since: str) -> str:
    """Why a directory differs from its record, read only: the first unregistered or changed entry in it, else itself."""
    for name in sorted(os.listdir(fd)):
        r=_join(rel,name)
        if registered is not None and r not in registered:return f'unregistered entry {r}'
        try:st=os.stat(name,dir_fd=fd,follow_symlinks=False)
        except OSError:continue
        if _ident(st)!=idents.get(r):return f'{r} changed after {since}'
    return f'{rel} changed after {since}'

def _check_dir(fd: int, rel: str, registered: set[str]|None, idents: Mapping[str,Ident], since: str) -> os.stat_result:
    st=_sys_fstat(fd);want=idents.get(rel)
    if not _same_object(st,want):raise Unsafe(f'{rel} changed after {since}')
    if st.st_ctime_ns!=want[2]:raise Unsafe(_why_changed(fd,rel,registered,idents,since))
    return st

def _open_at(dir_fd: int, name: str, rel: str, want: Ident|None, since: str) -> int:
    """Open name in dir_fd as the kind its record says, never following a symlink, only when it is the recorded inode;
    the caller compares st_ctime before it changes anything."""
    kind=want[3] if want else None
    flags=OPEN_DIR if kind==stat.S_IFDIR else OPEN_FILE if kind==stat.S_IFREG else OPEN_ENTRY
    try:fd=os.open(name,flags,dir_fd=dir_fd)
    except OSError as e:
        if e.errno in (errno.ENOENT,errno.ENOTDIR,errno.ELOOP):raise Unsafe(f'{rel} changed after {since}') from e
        raise
    try:
        if not _same_object(_sys_fstat(fd),want):raise Unsafe(f'{rel} changed after {since}')
    except BaseException as e:_release(fd,f'entry {rel}',e);raise
    return fd

def _open_beneath(root_fd: int, rel: str, flags: int=OPEN_FILE) -> int:
    """Open rel below the pinned root fd one component at a time (O_DIRECTORY|O_NOFOLLOW; the last with flags)."""
    parts=rel.split('/');at=os.open('.',OPEN_DIR,dir_fd=root_fd)
    for i,p in enumerate(parts):
        below=-1
        try:
            with _Owned(at,f'directory above {rel}'):below=os.open(p,OPEN_DIR if i<len(parts)-1 else flags,dir_fd=at)
        except BaseException as e:
            if below>=0:_release(below,rel,e)
            raise
        at=below
    return at

def registration_problems(st: os.stat_result) -> list[str]:
    """snapshot.json itself (decision 2, 登记): no write bit and its only link."""
    out=[]
    if st.st_mode&0o222:out.append(f'snapshot.json is writable ({stat.S_IMODE(st.st_mode):04o})')
    if st.st_nlink!=1:out.append(f'snapshot.json has {st.st_nlink} links')
    return out

class _Escapes(Exception):
    pass

def _resolve(root_fd: int, cur: list[str], path: str, hops: list[int]) -> tuple[list[str],bool]:
    """Resolve path from the directory cur below the pinned root as the kernel does when the link is used, one
    component at a time through directory fds: '..' is the physical parent (cur holds no symlink), and at the root it
    leaves the root (_Escapes: the kernel does not clamp there, S2B-R-451); any component after a non-directory, '.'
    and a trailing '/' included, is ENOTDIR (S2B-R-454). Returns the components and whether they name a directory;
    OSError when it dangles or loops."""
    is_dir=True
    for c in path.split('/'):
        if not is_dir:raise OSError(errno.ENOTDIR,f'{c!r} follows a non-directory')
        if c in ('','.'):continue
        if c=='..':
            if not cur:raise _Escapes
            cur=cur[:-1];continue
        dfd=_open_beneath(root_fd,'/'.join([*cur,'.']),OPEN_DIR)
        with _Owned(dfd,'directory'):
            st=os.stat(c,dir_fd=dfd,follow_symlinks=False)
            if stat.S_ISLNK(st.st_mode):
                hops[0]+=1
                if hops[0]>40:raise OSError(errno.ELOOP,'too many levels of symbolic links')
                target=os.readlink(c,dir_fd=dfd)
                if os.path.isabs(target):raise _Escapes
                cur,is_dir=_resolve(root_fd,cur,target,hops)
            else:cur=[*cur,c];is_dir=stat.S_ISDIR(st.st_mode)
    return cur,is_dir

def _link_problem(root_fd: int, rel: str, target: str) -> str|None:
    if os.path.isabs(target):return f'{rel}: absolute symlink target {target}'
    try:_resolve(root_fd,rel.split('/')[:-1],target,[0])
    except _Escapes:return f'{rel}: symlink {target} escapes the snapshot'
    except OSError:return f'{rel}: dangling symlink {target}'
    return None

def _open_scanned(fd: int, name: str, rel: str, st: os.stat_result, flags: int) -> int:
    """name opened through its directory fd, the inode the scan's lstat saw (identity from the fd)."""
    try:efd=os.open(name,flags,dir_fd=fd)
    except OSError as e:raise OSError(errno.EAGAIN,f'{rel} changed while it was scanned') from e
    try:
        if _ident(_sys_fstat(efd))!=_ident(st):raise OSError(errno.EAGAIN,f'{rel} changed while it was scanned')
    except BaseException as e:_release(efd,f'entry {rel}',e);raise
    return efd

def _scan_fd(fd: int, rel: str, scan: Scan) -> None:
    for name in sorted(os.listdir(fd)):
        r=_join(rel,name)
        if rel=='.' and name==SNAPSHOT_JSON:
            st=os.stat(name,dir_fd=fd,follow_symlinks=False);scan.registration=st;scan.idents[r]=_ident(st)
            if stat.S_ISREG(st.st_mode) and st.st_nlink!=1:scan.shared.append(r)
            continue
        if _bad_name(name):
            scan.entries.append(Entry(repr(r),'special',0));scan.problems.append(f'{r!r}: unsupported name');continue
        st=os.stat(name,dir_fd=fd,follow_symlinks=False);mode=stat.S_IMODE(st.st_mode)
        if stat.S_ISLNK(st.st_mode):
            lfd=_open_scanned(fd,name,r,st,OPEN_ENTRY)
            with _Owned(lfd,f'link {r}'):target=os.readlink('',dir_fd=lfd)
            scan.idents[r]=_ident(st);scan.entries.append(Entry(r,'symlink',mode,target=target))
            problem=_link_problem(scan.root_fd,r,target)
            if problem:scan.problems.append(problem)
        elif stat.S_ISDIR(st.st_mode):
            sub=_open_scanned(fd,name,r,st,OPEN_DIR)
            with _Owned(sub,f'directory {r}'):
                scan.idents[r]=_ident(st);scan.entries.append(Entry(r,'dir',mode))
                if mode&0o222:scan.problems.append(f'{r}: writable directory {mode:04o}')
                _scan_fd(sub,r,scan)
        elif stat.S_ISREG(st.st_mode):
            ffd=_open_scanned(fd,name,r,st,OPEN_FILE)
            with _Owned(ffd,f'file {r}'):
                fst=_sys_fstat(ffd);scan.idents[r]=_ident(fst)
                scan.entries.append(Entry(r,'file',stat.S_IMODE(fst.st_mode),fst.st_size,_hash_fd(ffd)))
            if mode&0o222:scan.problems.append(f'{r}: writable file {mode:04o}')
            if fst.st_nlink!=1:scan.problems.append(f'{r}: {fst.st_nlink} hard links');scan.shared.append(r)
        else:
            scan.idents[r]=_ident(st);scan.entries.append(Entry(r,'special',mode));scan.problems.append(f'{r}: special file')

def _scan_dir_fd(fd: int) -> Scan:
    """Every entry below the directory open on fd, walked through directory fds only; symlinks are resolved from fd."""
    scan=Scan(root_fd=fd);st=_sys_fstat(fd);mode=stat.S_IMODE(st.st_mode)
    scan.entries.append(Entry('.','dir',mode));scan.idents['.']=_ident(st)
    if mode&0o222:scan.problems.append(f'.: writable directory {mode:04o}')
    _scan_fd(fd,'.',scan);return scan

def scan_tree(path: Path) -> Scan:
    """Every entry under path except snapshot.json, with what makes it invalid in a snapshot."""
    fd=os.open(str(path).rstrip('/') or '/',OPEN_DIR)
    with _Owned(fd,f'directory {path}'):return _scan_dir_fd(fd)

def _idents_below(fd: int, rel: str, out: dict[str,Ident|None]) -> None:
    """The identity of every entry below the directory open on fd, from lstat through directory fds."""
    for name in os.listdir(fd):
        r=_join(rel,name);st=os.stat(name,dir_fd=fd,follow_symlinks=False);out[r]=_ident(st)
        if stat.S_ISDIR(st.st_mode):
            sub=os.open(name,OPEN_DIR,dir_fd=fd)
            with _Owned(sub,f'directory {r}'):
                if _same_object(_sys_fstat(sub),out[r]):_idents_below(sub,r,out)
                else:out[r]=None

def _changed_since(fd: int, scan: Scan) -> list[str]:
    """Entries below fd whose identity differs from the one the scan recorded, gone or added since: compared once
    after the scan, so a result holds at one instant (S2B-R-453)."""
    now:dict[str,Ident|None]={'.':_ident(_sys_fstat(fd))};_idents_below(fd,'.',now)
    return sorted(r for r in scan.idents.keys()|now.keys() if scan.idents.get(r)!=now.get(r))

def _changed(scan: Scan, idents: Mapping[str,Ident]) -> list[str]:
    """Entries of a scan that are not the identity recorded for them: other inodes first, then changed ones (a
    directory whose entry was replaced has only a new st_ctime)."""
    out=[(i[:2]+i[3:]==idents[r][:2]+idents[r][3:],r) for r,i in scan.idents.items() if r in idents and i!=idents[r]]
    return [r for _,r in sorted(out)]

# ---------------------------------------------------------------- lifetime/cleanup OS wrappers (DC-FLAKE68 C8)
# Every call that ends, reaps, watches, changes or closes what the tool owns runs in one of these. The inventory of
# tests/bundle/test_snapshot_faults.py is read from this file's AST: a wrapper without a matrix row fails, and so does such
# a call outside a wrapper that is not in its table of exceptions (DC-FLAKE68 D5).

def _sys_waitid(idtype: int, id_: int, options: int):
    return os.waitid(idtype,id_,options)

def _sys_waitpid(pid: int, options: int) -> tuple[int,int]:
    return os.waitpid(pid,options)

def _sys_killpg(pgid: int, sig: int) -> None:
    os.killpg(pgid,sig)

def _sys_kill(pid: int, sig: int) -> None:
    os.kill(pid,sig)

def _sys_pidfd_open(pid: int) -> int:
    return os.pidfd_open(pid)

def _sys_pidfd_send_signal(fd: int, sig: int) -> None:
    signal.pidfd_send_signal(fd,sig)

def _sys_proc_listdir(path: str) -> list[str]:
    return os.listdir(path)

def _sys_proc_read(path: str) -> bytes:
    return Path(path).read_bytes()

def _sys_fstat(fd: int) -> os.stat_result:
    return os.fstat(fd)

def _sys_fchmod(fd: int, mode: int) -> None:
    os.fchmod(fd,mode)

def _sys_unlink(name: str, dir_fd: int|None=None) -> None:
    if dir_fd is None:os.unlink(name)
    else:os.unlink(name,dir_fd=dir_fd)

def _sys_rmdir(name: str, dir_fd: int|None=None) -> None:
    if dir_fd is None:os.rmdir(name)
    else:os.rmdir(name,dir_fd=dir_fd)

def _sys_close(fd: int) -> None:
    os.close(fd)

def _sys_prctl(option: int, arg2: int, arg3: int=0, arg4: int=0, arg5: int=0) -> int:
    import ctypes
    lib=_libc()
    if lib.prctl(option,arg2,arg3,arg4,arg5)!=0:
        e=ctypes.get_errno();raise OSError(e,os.strerror(e))
    return 0

_STEP_END:float|None=None  # the deadline of the cleanup step that is running (_until)

class _RefreshError(OSError):
    """Identity refresh on the held fd failed after this tool's own mutation (DC-FLAKE68 C6 / R-354)."""

def _close_owned(fd: int, what: str, session: '_SignalSession|None'=None, errors: list[str]|None=None) -> str|None:
    """Close an owned fd without letting close errors overwrite an in-flight exception (DC-FLAKE68 C6 / R-357).
    On Linux close(2) always releases the descriptor, so it is never retried; any OSError is recorded."""
    try:
        _sys_close(fd)
        return None
    except OSError as exc:
        msg=f'close {what} failed: {type(exc).__name__}: {exc}'
        if errors is not None and msg not in errors:errors.append(msg)
        if session is not None:session.record_cleanup(msg)
        return msg

def _release(fd: int, what: str, in_flight: BaseException|None=None) -> None:
    """_close_owned for every other fd of the tool (DC-FLAKE68 D4): under a masked entry a close error is a cleanup
    failure of that entry; without one (verify, delete) it is a note on the failure in flight, or raised when there is
    none. It never replaces a failure."""
    msg=_close_owned(fd,what,_ACTIVE_SESSION)
    if msg is None or _ACTIVE_SESSION is not None:return
    if in_flight is None:raise OSError(errno.EIO,msg)
    in_flight.add_note(msg)

class _Owned:
    """`with _Owned(fd, what):` closes fd once when the block ends, through _release."""
    def __init__(self, fd: int, what: str) -> None:
        self.fd=fd;self.what=what
    def __enter__(self) -> int:
        return self.fd
    def __exit__(self, exc_type, exc, tb) -> None:
        _release(self.fd,self.what,exc)

@contextlib.contextmanager
def _until(end: float):
    """The absolute deadline of the cleanup step that runs in the block (DC-FLAKE68 D3): a refresh inside it takes no
    window of its own."""
    global _STEP_END
    before=_STEP_END;_STEP_END=end
    try:yield
    finally:_STEP_END=before

def _refresh_ident_on_fd(fd: int, rel: str, idents: dict[str,Ident], what: str) -> None:
    """The record of `rel` follows this tool's own change: fstat of the still-held fd, transient errors retried until the
    running step's deadline (_until) or, outside a step, for STEP_RETRY_BOUND. A failure means the identity is unknown;
    it is never reported as somebody else's change (DC-FLAKE68 C6, D4 / R-354, R-453)."""
    end=_STEP_END if _STEP_END is not None else time.monotonic()+_step_bound()
    while True:
        try:
            idents[rel]=_ident(_sys_fstat(fd))
            return
        except OSError as exc:
            if exc.errno in TRANSIENT_ERRNOS and time.monotonic()<end:
                time.sleep(min(CLEANUP_RETRY_BACKOFF,max(0.0,end-time.monotonic())))
                continue
            raise _RefreshError(exc.errno,f'identity unknown for {rel}: the fstat after its {what} failed: {exc.strerror or exc}') from exc

def _fchmod_checked(fd: int, rel: str, idents: dict[str,Ident], change: Callable[[int],int], *, file: bool=False,
                    counts: 'Counts|None'=None, registered: set[str]|None=None, since: str='the pre-scan') -> None:
    """fchmod the entry open on fd only when it is the recorded entry, unchanged, and, for a file, has no other link;
    the record then follows this tool's own change (with bounded retry on the held fd, DC-FLAKE68 C6 / R-354)."""
    st=_check_dir(fd,rel,registered,idents,since) if not file else _sys_fstat(fd)
    if file:_check(st,idents.get(rel),rel,since,file=True)
    _sys_fchmod(fd,change(stat.S_IMODE(st.st_mode)))
    _refresh_ident_on_fd(fd,rel,idents,'fchmod')
    if counts is not None:counts.restored+=1

def finalize_modes(fd: int, registered: set[str], idents: dict[str,Ident], rel: str='.') -> None:
    """Remove every write bit of make's own registered entries, top-down through directory fds, each checked against
    the identity make recorded; symlinks keep theirs (Linux has no lchmod). An unregistered entry stops make before its
    directory's mode changes."""
    names=sorted(os.listdir(fd))
    for name in names:
        if _join(rel,name) not in registered:raise MakeFailed(f'unregistered entry {_join(rel,name)} in the staging copy')
    _fchmod_checked(fd,rel,idents,lambda m:m&~0o222,registered=registered)
    for name in names:
        r=_join(rel,name);want=idents.get(r)
        if want is None or want[3] not in (stat.S_IFDIR,stat.S_IFREG):continue
        sub=_open_at(fd,name,r,want,'the pre-scan')
        with _Owned(sub,f'entry {r}'):
            if want[3]==stat.S_IFDIR:finalize_modes(sub,registered,idents,r)
            else:_fchmod_checked(sub,r,idents,lambda m:m&~0o222,file=True)

# ---------------------------------------------------------------- removal protocol (decision 2, 删除 ④-⑥)

@dataclass
class Counts:
    deleted: int=0
    restored: int=0  # entries whose write bit was restored

def _never() -> None:
    return None

def _restore(fd: int, rel: str, registered: set[str], idents: dict[str,Ident], counts: Counts, check: Callable[[],None]) -> None:
    check();_fchmod_checked(fd,rel,idents,lambda m:m|stat.S_IWUSR|stat.S_IXUSR,counts=counts,registered=registered)
    for name in sorted(os.listdir(fd)):
        r=_join(rel,name)
        if r not in registered:continue  # the bottom-up pass stops there
        want=idents.get(r)
        if want is None or want[3] not in (stat.S_IFDIR,stat.S_IFREG):continue
        sub=_open_at(fd,name,r,want,'the pre-scan')
        with _Owned(sub,f'entry {r}'):
            if want[3]==stat.S_IFDIR:_restore(sub,r,registered,idents,counts,check)
            else:check();_fchmod_checked(sub,r,idents,lambda m:m|stat.S_IWUSR,file=True,counts=counts)

def _remove_entry(dir_fd: int, name: str, rel: str, want: Ident|None, check: Callable[[],None], since: str='the pre-scan', *,
                  idents: dict[str,Ident]|None=None, parent_rel: str|None=None) -> str|None:
    """unlink (or rmdir) name in dir_fd only when that entry, opened O_PATH|O_NOFOLLOW through dir_fd, is want.
    When `idents` is provided (staging cleanup retry progress, DC-FLAKE68 A4 / C6 / R-207 / R-354), removes `rel`
    and refreshes `parent_rel` on the still-held `dir_fd` with bounded transient retry."""
    check()
    try:efd=os.open(name,OPEN_ENTRY,dir_fd=dir_fd)
    except FileNotFoundError:return f'{rel} changed after {since}'
    try:st=_sys_fstat(efd)
    finally:_close_owned(efd,f'entry {rel}',_ACTIVE_SESSION)
    if _ident(st)!=want:return f'{rel} changed after {since}'
    op_name='rmdir' if stat.S_ISDIR(st.st_mode) else 'unlink'
    if stat.S_ISDIR(st.st_mode):_sys_rmdir(name,dir_fd)
    else:_sys_unlink(name,dir_fd)
    if idents is not None:
        idents.pop(rel,None)
        if parent_rel is not None:_refresh_ident_on_fd(dir_fd,parent_rel,idents,op_name)
    return None

def _unlink_tree(fd: int, rel: str, registered: set[str], counts: Counts, idents: dict[str,Ident],
                 check: Callable[[],None]=_never, *, track_owner: bool=False) -> str|None:
    """Bottom-up removal through dir_fd of registered entries, each the identity recorded for it (a directory: before
    its entries are removed; then the one this pass holds open); stops at the first that is not. snapshot.json at the
    top is left to the caller."""
    owner=idents if track_owner else None
    for name in sorted(os.listdir(fd)):
        if rel=='.' and name==SNAPSHOT_JSON:continue
        r=_join(rel,name)
        if r not in registered:return f'unregistered entry {r}'
        want=idents.get(r)
        if want is not None and want[3]==stat.S_IFDIR:
            try:sub=_open_at(fd,name,r,want,'the pre-scan')
            except Unsafe as e:return str(e)
            with _Owned(sub,f'directory {r}'):
                try:_check_dir(sub,r,registered,idents,'the pre-scan')
                except Unsafe as e:return str(e)
                problem=_unlink_tree(sub,r,registered,counts,idents,check,track_owner=track_owner)
                if problem:return problem
                problem=_remove_entry(fd,name,r,_ident(_sys_fstat(sub)),check,idents=owner,parent_rel=rel)
        else:problem=_remove_entry(fd,name,r,want,check,idents=owner,parent_rel=rel)
        if problem:return problem
        counts.deleted+=1
    return None

def _unlink_owned(fd: int, rel: str, counts: Counts) -> str|None:
    """Bottom-up removal of everything below an E-probe directory (the probe's own writes) through dir_fd."""
    for name in sorted(os.listdir(fd)):
        r=_join(rel,name);st=os.stat(name,dir_fd=fd,follow_symlinks=False)
        if stat.S_ISDIR(st.st_mode):
            sub=os.open(name,OPEN_DIR,dir_fd=fd)
            try:
                sst=_sys_fstat(sub)
                if not _same_object(sst,_ident(st)):return f'{r} changed while it was removed'
                _sys_fchmod(sub,stat.S_IMODE(sst.st_mode)|stat.S_IRWXU)
                problem=_unlink_owned(sub,r,counts) or _remove_entry(fd,name,r,_ident(_sys_fstat(sub)),_never,'it was opened')
            finally:_close_owned(sub,f'owned dir {r}',_ACTIVE_SESSION)
            if problem:return problem
        else:_sys_unlink(name,fd)
        counts.deleted+=1
    return None

def _remove_registered(parent_fd: int, name: str, registered: set[str], prescan: Callable[[int],tuple[str|None,Scan|None]],
                       on_prescanned: Callable[[],None]|None=None, check: Callable[[],None]=_never, *,
                       owner_idents: dict[str,Ident]|None=None, propagate_transient: bool=False) -> tuple[Counts,str|None]:
    """Pre-scan (nothing changes when it objects), restore write bits top-down, unlink bottom-up with snapshot.json
    and the directory itself last, every step through directory fds and checked against the pre-scan's identities.
    check() runs before every change and may raise Terminated. Returns (counts, problem); nothing changed when counts
    are zero."""
    counts=Counts()
    cfd=os.open(name,OPEN_DIR,dir_fd=parent_fd)
    try:
        problem,scan=prescan(cfd)
        if problem:return counts,problem
        idents=owner_idents if owner_idents is not None else dict(scan.idents)
        track=owner_idents is not None
        if on_prescanned:on_prescanned()
        try:
            _restore(cfd,'.',registered,idents,counts,check)
            problem=_unlink_tree(cfd,'.',registered,counts,idents,check,track_owner=track)
            if problem:return counts,problem
            if SNAPSHOT_JSON in registered:
                problem=_remove_entry(cfd,SNAPSHOT_JSON,SNAPSHOT_JSON,idents.get(SNAPSHOT_JSON),check,
                                      idents=(idents if track else None),parent_rel='.')
                if problem:return counts,problem
                counts.deleted+=1
            leftover=sorted(os.listdir(cfd))
            if leftover:return counts,f'unregistered entry {leftover[0]}'
            problem=_remove_entry(parent_fd,name,'.',_ident(_sys_fstat(cfd)),check)
            if problem:return counts,problem
            counts.deleted+=1
            return counts,None
        except Unsafe as e:return counts,str(e)
        except _RefreshError as e:return counts,f'{type(e).__name__}: {e}'
        except Terminated as e:return counts,f'interrupted by {e}'
        except OSError as e:
            if propagate_transient and e.errno in TRANSIENT_ERRNOS:raise
            return counts,f'{type(e).__name__}: {e}'
    finally:_close_owned(cfd,f'registered dir {name}',_ACTIVE_SESSION)

@dataclass
class Made:
    """A directory this process made in a pinned directory: its name there, the fd opened on it right after, and that
    fd's identity."""
    name: str
    fd: int
    ident: Ident
    removed: bool=False

def _umask() -> int:
    """The process umask from /proc/self/status (Linux 4.7+), read without changing it."""
    for line in _sys_proc_read('/proc/self/status').decode('ascii','replace').splitlines():
        if line.startswith('Umask:'):return int(line.split()[1],8)
    raise OSError(errno.ENOTSUP,'no Umask line in /proc/self/status')

def _check_new_dir(fd: int, rel: str, requested: int, parent_fd: int) -> os.stat_result:
    """The directory make just made with mkdirat in the directory open on parent_fd, now open on fd, taken as make's own
    only when it is a directory of this user, in the mode the mkdir asked for with the umask applied, and empty: this
    narrows window (ii) (Linux returns no fd from mkdirat), where a same-user empty directory in that mode swapped in is
    the residual (DC-S2B-FD (4)). The whole mode is compared, the sticky bit included (S2B-R-502); only the set-group-ID
    bit, which Linux gives a new directory whose parent carries it, may be there too."""
    st=_sys_fstat(fd);want=requested&~_umask()&0o777;mode=stat.S_IMODE(st.st_mode)
    inherited=stat.S_IMODE(_sys_fstat(parent_fd).st_mode)&stat.S_ISGID
    if not stat.S_ISDIR(st.st_mode) or st.st_uid!=os.geteuid():raise Unsafe(f'{rel} is not the directory make created: not a directory of this user')
    if mode&~inherited!=want:
        raise Unsafe(f'{rel} is not the directory make created: mode {mode:04o}, its mkdir asked for {want:04o}')
    if os.listdir(fd):raise Unsafe(f'{rel} is not the directory make created: not empty')
    return st

def _mkdtemp_at(dir_fd: int, prefix: str, *, kind: str='directory', parent_path: Path|None=None) -> Made:
    """mkdtemp through the pinned directory fd: a fresh private directory, pinned by an fd opened O_NOFOLLOW.
    Registers 'created, identity unknown' in the statement right after mkdir (DC-FLAKE68 A2 / C13 / R-304)."""
    session=_ACTIVE_SESSION
    for _ in range(100):
        name=prefix+''.join(secrets.choice('abcdefghijklmnopqrstuvwxyz0123456789_') for _ in range(8))
        try:os.mkdir(name,0o700,dir_fd=dir_fd)
        except FileExistsError:continue
        label=f'{kind} {parent_path/name if parent_path is not None else name} ({name})'
        if session is not None:session.created_unknown.add(label)
        fd=-1
        try:
            fd=os.open(name,OPEN_DIR,dir_fd=dir_fd)
            st=_check_new_dir(fd,name,0o700,dir_fd)
            ident=_ident(st)
            if session is not None:session.created_unknown.discard(label)
            return Made(name,fd,ident)
        except BaseException as exc:
            if fd>=0:_close_owned(fd,f'{kind} {name}',session)
            if session is None:
                err=MakeFailed(f'{type(exc).__name__}: {exc}; created entry with unknown identity not removed: {label}')
                raise err from exc
            raise
    raise FileExistsError(errno.EEXIST,f'no unused name {prefix}XXXXXXXX')

def _remove_owned_dir(parent_fd: int, home: Made) -> str|None:
    """An E-probe directory: everything under it is this process's own (the probe's writes); removed through the pinned
    parent fd only when the entry there is still the directory it made. One STEP_RETRY_BOUND deadline for its retries and
    refreshes, progress kept on `home` (DC-FLAKE68 A4, C5, C6, D3)."""
    if home.removed:return None
    deadline=time.monotonic()+_step_bound()
    while True:
        try:
            held=_ident(_sys_fstat(home.fd))
            try:efd=os.open(home.name,OPEN_ENTRY,dir_fd=parent_fd)
            except FileNotFoundError:return f'{home.name} is gone'
            with _Owned(efd,f'E-probe entry {home.name}'):est=_sys_fstat(efd)
            if _ident(est)!=held:return f'{home.name} is not the directory make created'
            with _until(deadline):
                _sys_fchmod(home.fd,stat.S_IMODE(est.st_mode)|stat.S_IRWXU)
                box:dict[str,Ident]={}
                _refresh_ident_on_fd(home.fd,home.name,box,'fchmod')
                home.ident=box[home.name]
                problem=_unlink_owned(home.fd,'.',Counts()) or _remove_entry(parent_fd,home.name,home.name,_ident(_sys_fstat(home.fd)),_never,'it was made')
            if problem is None:home.removed=True
            return problem
        except _RefreshError as e:
            return f'{home.name}: {e}'
        except OSError as e:
            if e.errno in TRANSIENT_ERRNOS and time.monotonic()<deadline:
                time.sleep(min(CLEANUP_RETRY_BACKOFF,max(0.0,deadline-time.monotonic())))
                continue
            return f'{home.name}: {e}'

# ---------------------------------------------------------------- registration and verify (decision 2, 登记)

def tool_sha256() -> str:
    return file_sha256(Path(__file__).resolve())

def _read_registration(cfd: int) -> tuple[dict|None,bytes|None,os.stat_result|None,str]:
    try:sfd=os.open(SNAPSHOT_JSON,OPEN_FILE,dir_fd=cfd)
    except OSError as e:return None,None,None,f'snapshot.json: {e.strerror or e}'
    with _Owned(sfd,'snapshot.json'):
        st=_sys_fstat(sfd)
        if not stat.S_ISREG(st.st_mode):return None,None,st,'snapshot.json is not a regular file'
        data=b''
        while chunk:=os.read(sfd,CHUNK):data+=chunk
    try:reg=json.loads(data)
    except ValueError as e:return None,data,st,f'snapshot.json is not JSON: {e}'
    ok=(isinstance(reg,dict) and isinstance(reg.get('manifest'),list) and all(isinstance(l,str) for l in reg['manifest'])
        and isinstance(reg.get('closure_sha256'),str) and isinstance(reg.get('snapshot_id'),str)
        and isinstance(reg.get('made_at'),str) and isinstance(reg.get('agents'),dict) and isinstance(reg.get('maker'),dict))
    if not ok:return None,data,st,'snapshot.json is not a snapshot registration'
    bad=next((i for i,l in enumerate(reg['manifest']) if not MANIFEST_LINE.fullmatch(l)),None)
    if bad is not None:return None,data,st,f'snapshot.json: manifest line {bad+1} is malformed: {reg["manifest"][bad][:80]!r}'
    try:datetime.fromisoformat(reg['made_at'])
    except ValueError:return None,data,st,'snapshot.json: made_at is not an ISO time'
    return reg,data,st,''

def _id_for(made_at: str, closure: str) -> str:
    return f"snap-{datetime.fromisoformat(made_at).astimezone(timezone.utc):%Y%m%d}-{closure[:12]}"

def _differences(found: list[str], registered: list[str]) -> list[str]:
    f={line_rel(l):l for l in found};r={line_rel(l):l for l in registered}
    out=[f'missing {k}' for k in sorted(r.keys()-f.keys())]+[f'extra {k}' for k in sorted(f.keys()-r.keys())]
    out+=[f'changed {k}' for k in sorted(f.keys()&r.keys()) if f[k]!=r[k]]
    if not out and found!=registered:out.append('manifest order differs')
    return out

def _manifest_files(manifest: list[str]) -> dict[str,str]:
    return {line_rel(l):l.split(' ')[4] for l in manifest if l.startswith('file ')}

def _manifest_target(manifest: list[str], rel: str) -> str|None:
    """The file a manifest path names, following registered relative symlinks inside the snapshot."""
    links={line_rel(l):_unesc(l.split(' ')[2]) for l in manifest if l.startswith('symlink ')}
    for _ in range(40):
        if rel not in links:return rel
        rel=os.path.normpath(os.path.join(os.path.dirname(rel),links[rel]))
    return None

def _in_subtree(agent: str, rel: str) -> bool:
    return any(rel==p or rel.startswith(p+'/') for p in SUBTREES[agent])

def _identity_problems(agent: str, a: dict, manifest: list[str]) -> list[str]:
    """launcher_sha256 and implementation_sha256 against the registered manifest's file lines; the implementation is a
    file of the agent's own subtree (S2B-R-455)."""
    files=_manifest_files(manifest);out=[]
    launcher=files.get(_manifest_target(manifest,f'bin/{agent}') or '')
    if launcher is None or a.get('launcher_sha256')!=launcher:out.append(f'{agent}: launcher_sha256 is not the sha256 of bin/{agent}')
    impl=a.get('implementation_relpath')
    if isinstance(impl,str) and not _in_subtree(agent,impl):
        return out+[f'{agent}: implementation_relpath {impl} is not in its subtree ({", ".join(SUBTREES[agent])})']
    want=files.get(impl) if isinstance(impl,str) else None
    if want is None or a.get('implementation_sha256')!=want:out.append(f'{agent}: implementation_sha256 is not the sha256 of {impl}')
    return out

def verify_registration(path: Path) -> tuple[dict,dict|None]:
    """verify's result and, when OK, the registration it checked."""
    res={'result':'NOT_REGISTERED','path':None,'snapshot_id':None,'closure_sha256':None,'snapshot_json_sha256':None,'detail':''}
    raw=str(path).rstrip('/') or '/'
    try:st=os.lstat(raw)
    except OSError as e:res['detail']=f'{raw}: {e.strerror or e}';return res,None
    if stat.S_ISLNK(st.st_mode) or not stat.S_ISDIR(st.st_mode):
        res['detail']=f'{raw} is not a directory (or is a symlink)';return res,None
    try:cfd=os.open(raw,OPEN_DIR)
    except OSError as e:res['detail']=f'{raw}: {e.strerror or e}';return res,None
    with _Owned(cfd,'snapshot'):
        if not _same_object(_sys_fstat(cfd),_ident(st)):res['detail']=f'{raw} changed while it was checked';return res,None
        return _verify_open(cfd,os.path.basename(raw),os.path.realpath(raw),res)

def _verify_open(cfd: int, name: str, real: str, res: dict|None=None) -> tuple[dict,dict|None]:
    """verify of the directory open on cfd (named name, shown as real): everything below it through directory fds."""
    res=res or {'result':'NOT_REGISTERED','path':None,'snapshot_id':None,'closure_sha256':None,'snapshot_json_sha256':None,'detail':''}
    res['path']=real
    reg,data,sst,why=_read_registration(cfd)
    if reg is None:res['detail']=why;return res,None
    res.update(snapshot_id=reg['snapshot_id'],closure_sha256=reg['closure_sha256'],snapshot_json_sha256=hashlib.sha256(data).hexdigest())
    problems=registration_problems(sst)
    want=_id_for(reg['made_at'],reg['closure_sha256'])
    if not (reg['snapshot_id']==name==want):problems.append(f'snapshot_id {reg["snapshot_id"]}, directory {name}, expected {want}')
    if closure_of(reg['manifest'])!=reg['closure_sha256']:problems.append('the registered manifest does not hash to closure_sha256')
    rels={line_rel(l) for l in reg['manifest']}
    if sorted(reg['agents'])!=sorted(AGENTS):problems.append(f'the registration names {sorted(reg["agents"])}, not {list(AGENTS)}')
    for agent,a in reg['agents'].items():
        if not isinstance(a,dict) or a.get('launcher_relpath')!=f'bin/{agent}' or f'bin/{agent}' not in rels:
            problems.append(f'{agent}: bin/{agent} is not its registered launcher entry');continue
        problems+=_identity_problems(agent,a,reg['manifest'])
    node=reg.get('node')
    if not isinstance(node,dict) or node.get('relpath')!='node/bin/node' or node.get('sha256') is None or \
            node.get('sha256')!=_manifest_files(reg['manifest']).get('node/bin/node'):
        problems.append('node: sha256 is not the sha256 of node/bin/node')
    try:
        scan=_scan_dir_fd(cfd)
        problems+=scan.problems+_differences(scan.lines,reg['manifest'])
        # S2B-R-354: the registration this result reports is the one present when the scan ended.
        again,data2,sst2,_=_read_registration(cfd)
        if again is None or data2!=data or _ident(sst2)!=_ident(sst) or _ident(scan.registration)!=_ident(sst):
            problems.append(f'{SNAPSHOT_JSON} changed while it was verified')
        if sst2 is not None:problems+=[p for p in registration_problems(sst2) if p not in problems]
        problems+=[f'{r} changed while it was verified' for r in _changed_since(cfd,scan) if r!=SNAPSHOT_JSON]
    except OSError as e:problems.append(f'unreadable: {e}')
    res['result']='MODIFIED' if problems else 'OK'
    res['detail']='; '.join(problems[:20])+(f'; and {len(problems)-20} more' if len(problems)>20 else '')
    return res,(reg if not problems else None)

def verify(path: Path) -> dict:
    return verify_registration(path)[0]

# ---------------------------------------------------------------- delete (decision 2, 删除)

def delete(path: Path, root: Path, on_prescanned: Callable[[Path],None]|None=None) -> dict:
    """Remove one registered snapshot (decision 2, 删除 ①-⑧); status DELETED, REFUSED (nothing changed) or PARTIAL.
    SIGINT/SIGTERM/SIGHUP are recorded and stop it before its next change, with exact counts."""
    signals=install_interrupt_handlers()
    try:
        try:return _delete(path,root,on_prescanned,signals.poll)
        except OSError as e:
            return {'status':'REFUSED','reason':f'{type(e).__name__}: {e}','path':str(path),'snapshot_id':None,'maker_tool_sha256':None,
                    'current_tool_sha256':tool_sha256(),'at':utcnow(),'deleted':0,'restored':0,'remaining':0}
    finally:restore_handlers(signals)

def _delete(path: Path, root: Path, on_prescanned: Callable[[Path],None]|None, check: Callable[[],None]) -> dict:
    rec={'status':'REFUSED','reason':'','path':str(path),'snapshot_id':None,'maker_tool_sha256':None,
         'current_tool_sha256':tool_sha256(),'at':utcnow(),'deleted':0,'restored':0,'remaining':0}
    def refuse(reason):
        rec['reason']=reason;return rec
    raw=str(path).rstrip('/') or '/'
    try:check()
    except Terminated as e:return refuse(f'interrupted by {e}')
    try:st=os.lstat(raw)
    except OSError as e:return refuse(f'{raw}: {e.strerror or e}')
    if stat.S_ISLNK(st.st_mode):return refuse(f'{raw} is a symlink')
    if not stat.S_ISDIR(st.st_mode):return refuse(f'{raw} is not a directory')
    name=os.path.basename(raw)
    if not NAME.match(name):return refuse(f'{name}: the name does not match snap-<yyyymmdd>-<12 hex>')
    root_real=os.path.realpath(root)
    if os.path.realpath(raw)!=os.path.join(root_real,name):return refuse(f'{raw} is not a direct child of the snapshot root {root_real}')
    rec['path']=os.path.join(root_real,name)
    rfd=os.open(root_real,OPEN_DIR);lfd=None  # the pin: below it only directory fds
    try:
        try:cfd=os.open(name,OPEN_DIR,dir_fd=rfd)
        except OSError as e:return refuse(f'{raw}: {e.strerror or e}')
        with _Owned(cfd,'snapshot'):
            if _ident(_sys_fstat(cfd))!=_ident(st):return refuse(f'{raw} changed while it was checked')
            reg,data,sst,why=_read_registration(cfd)
        if reg is None:return refuse(f'not registered by {TOOL}: {why}')
        rec['snapshot_id']=reg['snapshot_id'];rec['maker_tool_sha256']=reg['maker'].get('tool_sha256')
        if reg['maker'].get('tool')!=TOOL:return refuse(f'made by {reg["maker"].get("tool")!r}, not {TOOL}')
        if reg['snapshot_id']!=name:return refuse(f'snapshot_id {reg["snapshot_id"]} is not the directory name')
        if name[-12:]!=reg['closure_sha256'][:12]:return refuse('the name does not carry closure_sha256')
        if closure_of(reg['manifest'])!=reg['closure_sha256']:return refuse('the registered manifest does not hash to closure_sha256')
        registered={line_rel(l) for l in reg['manifest']}|{SNAPSHOT_JSON};rec['remaining']=len(registered)
        try:os.mkdir('.locks',0o755,dir_fd=rfd)
        except FileExistsError:pass
        dfd=os.open('.locks',OPEN_DIR,dir_fd=rfd)
        with _Owned(dfd,f'.locks of {root_real}'):lfd=os.open(name+'.lock',os.O_CREAT|os.O_RDONLY|os.O_NOFOLLOW|os.O_CLOEXEC|os.O_NONBLOCK,0o644,dir_fd=dfd)
        if not stat.S_ISREG(_sys_fstat(lfd).st_mode):return refuse(f'.locks/{name}.lock is not a regular file')
        try:fcntl.flock(lfd,fcntl.LOCK_EX|fcntl.LOCK_NB)
        except BlockingIOError:return refuse(f'in use: .locks/{name}.lock is held')
        try:check()
        except Terminated as e:return refuse(f'interrupted by {e}')
        def prescan(cfd):
            # Under the lock: the same directory and the same snapshot.json as read above (identity with st_ctime and
            # bytes), then the whole tree.
            if not _same_object(_sys_fstat(cfd),_ident(st)):return f'{raw} changed while it was checked',None
            again,data2,sst2,why2=_read_registration(cfd)
            if again is None:return f'pre-scan: {why2}',None
            if data2!=data or _ident(sst2)!=_ident(sst):return f'pre-scan: {SNAPSHOT_JSON} changed after it was read',None
            if _ident(_sys_fstat(cfd))!=_ident(st):return f'{raw} changed while it was checked',None
            try:scan=_scan_dir_fd(cfd)
            except OSError as e:return f'pre-scan: {e}',None
            if _ident(scan.registration)!=_ident(sst):return f'pre-scan: {SNAPSHOT_JSON} changed after it was read',None
            problems=registration_problems(sst2)+scan.problems+_differences(scan.lines,reg['manifest'])
            return (('pre-scan: '+'; '.join(problems[:20])) if problems else None),scan
        counts,problem=_remove_registered(rfd,name,registered,prescan,(lambda:on_prescanned(Path(raw))) if on_prescanned else None,check)
        rec.update(deleted=counts.deleted,restored=counts.restored,remaining=len(registered)-counts.deleted)
        if problem:rec['status']='PARTIAL' if counts.deleted or counts.restored else 'REFUSED';rec['reason']=problem
        else:rec['status']='DELETED'
        return rec
    finally:
        closed:list[str]=[]
        for fd,what in ((lfd,f'.locks/{name}.lock'),(rfd,'the snapshot root')):
            if fd is not None:_close_owned(fd,what,None,closed)
        if closed:rec['reason']='; '.join(filter(None,(rec['reason'],*closed)))

# ---------------------------------------------------------------- sources (decision 1, the user's installation)

@dataclass
class Source:
    agent: str
    launcher: Path
    real: Path
    version: str
    version_from: Path
    layout: str
    copy: list[tuple[Path,str]]  # (source directory or file, relpath in C')
    launcher_relpath: str
    link_target: str|None  # bin/<agent> -> this, relative; None when bin/<agent> is the copied file
    implementation_relpath: str
    extra: dict=field(default_factory=dict)

def _which(name: str, environ: Mapping[str,str]) -> Path:
    found=shutil.which(name,path=environ.get('PATH',''))
    if not found:raise Blocked(f'{name} is not on PATH: no snapshot can be made')
    return Path(found)

def _node_resolve(start: Path, package: str) -> Path|None:
    """Node's lookup of <package>/package.json from start: node_modules/<package> in start and each ancestor,
    skipping directories that are themselves named node_modules (crates/hoh-agents/src/probe.rs node_resolve)."""
    for d in [start,*start.parents]:
        if d.name=='node_modules':continue
        c=d/'node_modules'/package
        if (c/'package.json').is_file():return c
    return None

def _package_json(path: Path) -> dict:
    try:data=json.loads((path/'package.json').read_text(encoding='utf-8'))
    except (OSError,ValueError):return {}
    return data if isinstance(data,dict) else {}

def resolve_claude(environ) -> Source:
    launcher=_which('claude',environ);real=Path(os.path.realpath(launcher))
    if not real.is_file() or real.parent.name!='versions':
        raise Blocked(f'claude {launcher} -> {real}: not a versions/<version> binary (unsupported layout)')
    return Source('claude',launcher,real,real.name,real,'launcher-is-implementation',[(real,'bin/claude')],'bin/claude',None,'bin/claude')

def resolve_codex(environ) -> Source:
    launcher=_which('codex',environ);real=Path(os.path.realpath(launcher));pkg=real.parent.parent
    meta=_package_json(pkg)
    if real.name!='codex.js' or real.parent.name!='bin' or meta.get('name')!='@openai/codex':
        raise Blocked(f'codex {launcher} -> {real}: not the npm wrapper bin/codex.js of @openai/codex (unsupported layout)')
    target=CODEX_TARGETS.get((sys.platform if sys.platform!='linux' else 'linux',platform.machine()))
    if target is None:raise Blocked(f'no codex platform package for {sys.platform}/{platform.machine()}')
    triple,platform_pkg=target;base='codex/lib/node_modules'
    found=_node_resolve(real.parent,platform_pkg);copy=[(pkg,f'{base}/@openai/codex')]
    if found is None:
        layout='npm-vendored';impl=f'{base}/@openai/codex/vendor/{triple}/bin/codex';native=pkg/'vendor'/triple/'bin/codex'
    elif found.is_symlink():raise Blocked(f'codex platform package {found} is a symlink (unsupported layout)')
    elif found==pkg/'node_modules'/platform_pkg:
        layout='npm-nested';impl=f'{base}/@openai/codex/node_modules/{platform_pkg}/vendor/{triple}/bin/codex';native=found/'vendor'/triple/'bin/codex'
    elif found==pkg.parent.parent/platform_pkg:
        layout='npm-hoisted';impl=f'{base}/{platform_pkg}/vendor/{triple}/bin/codex';native=found/'vendor'/triple/'bin/codex'
        copy.append((found,f'{base}/{platform_pkg}'))
    else:raise Blocked(f'codex platform package {found} is neither nested in nor hoisted beside {pkg}')
    if not native.is_file():raise Blocked(f'codex native binary {native} is missing')
    return Source('codex',launcher,real,str(meta.get('version','')),pkg/'package.json',layout,copy,'bin/codex',
                  f'../{base}/@openai/codex/bin/codex.js',impl,{'package':pkg,'native':native,'platform_package':found})

PI_VERSION=re.compile(r'^[A-Za-z0-9._+-]+$')

def resolve_pi(environ) -> Source:
    launcher=_which('pi',environ);real=Path(os.path.realpath(launcher));agent_dir=real.parent.parent
    current=agent_dir/'install/current-version'
    if not current.is_file():
        raise Blocked(f'pi {launcher} -> {real}: not the <agent dir>/bin/pi layout (no install/current-version)')
    lines=current.read_text(encoding='utf-8').splitlines();version=lines[0].strip() if lines else ''
    if not PI_VERSION.match(version) or version in ('.','..'):raise Blocked(f'{current}: unusable version {version!r}')
    release=agent_dir/'install/releases'/version/'node_modules'
    if not os.path.lexists(release/'.bin/pi'):raise Blocked(f'{release}/.bin/pi is missing')
    release_real=Path(os.path.realpath(release));entry=Path(os.path.realpath(release/'.bin/pi'))
    if not entry.is_relative_to(release_real) or not entry.is_file():
        raise Blocked(f'{release}/.bin/pi resolves outside its release tree: {entry}')
    package=next((p for p in entry.parents if p.is_relative_to(release_real) and (p/'package.json').is_file()),None)
    if package is None or package==release_real:raise Blocked(f'no package.json above {entry} in {release_real}')
    rel_base=f'pi/releases/{version}/node_modules';entry_rel=f'{rel_base}/{entry.relative_to(release_real)}'
    return Source('pi',launcher,real,version,current,'release-entry',[(release,rel_base)],'bin/pi',f'../{entry_rel}',entry_rel,
                  {'agent_dir':agent_dir,'entry':entry,'package_rel':f'{rel_base}/{package.relative_to(release_real)}'})

def resolve_node(environ) -> Source:
    launcher=_which('node',environ);real=Path(os.path.realpath(launcher))
    if not real.is_file():raise Blocked(f'node {launcher} -> {real} is not a file')
    return Source('node',launcher,real,'',real,'binary',[(real,'node/bin/node')],'node/bin/node',None,'node/bin/node')

def resolve_all(environ) -> dict[str,Source]:
    return {'claude':resolve_claude(environ),'codex':resolve_codex(environ),'pi':resolve_pi(environ),'node':resolve_node(environ)}

def observe(environ) -> dict:
    """The read-only view of the user's installation that make takes before and after (launcher targets, version
    sources, Claude's versions directory, Pi's install entries); nothing here executes a launcher."""
    s=resolve_all(environ);out={}
    c=s['claude']
    out['claude']={'launcher':str(c.launcher),'resolved':str(c.real),'version_from':str(c.version_from),'version':c.version,
                   'sha256':file_sha256(c.real),
                   'versions':{n:[(c.real.parent/n).lstat().st_size,(c.real.parent/n).lstat().st_mtime_ns] for n in sorted(os.listdir(c.real.parent))}}
    x=s['codex']
    out['codex']={'launcher':str(x.launcher),'resolved':str(x.real),'version_from':str(x.version_from),'version':x.version,
                  'layout':x.layout,'launcher_sha256':file_sha256(x.real),'implementation':str(x.extra['native']),
                  'implementation_sha256':file_sha256(x.extra['native'])}
    p=s['pi'];install=p.extra['agent_dir']/'install'
    out['pi']={'launcher':str(p.launcher),'resolved':str(p.real),'version_from':str(p.version_from),'version':p.version,
               'entry':str(p.extra['entry']),'entry_sha256':file_sha256(p.extra['entry']),
               'install_entries':sorted(os.listdir(install)),
               'staging_entries':sorted(os.listdir(install/'staging')) if (install/'staging').is_dir() else None}
    n=s['node']
    out['node']={'launcher':str(n.launcher),'resolved':str(n.real),'sha256':file_sha256(n.real)}
    return out

# ---------------------------------------------------------------- copying

@dataclass
class Pins:
    """The snapshot root and its .staging, each pinned by an fd opened once: make changes nothing below them by path;
    ctime_probe is what make measured on the root's filesystem."""
    root_path: Path
    root_fd: int
    staging_path: Path
    staging_fd: int
    ctime_probe: dict=field(default_factory=dict)
    def close(self) -> None:
        _close_owned(self.staging_fd,'pins.staging_fd',_ACTIVE_SESSION)
        _close_owned(self.root_fd,'pins.root_fd',_ACTIVE_SESSION)

class Staging:
    """make's staging copy: the directory it made under the pinned .staging and every entry it created there, each
    recorded with the identity of the fd it created or opened (an entry is recorded only after the mkdir, symlink or
    O_CREAT|O_EXCL that created it succeeded) and refreshed after each of make's own changes. Every change walks from
    the pinned staging fd with openat(O_DIRECTORY|O_NOFOLLOW), each component checked against its record (DC-S2B-FD).
    path is for the probes' exec and for messages only."""
    SINCE='make created it'
    def __init__(self, pins: Pins, made: Made):
        self.pins=pins;self.name=made.name;self.fd=made.fd;self.path=pins.staging_path/made.name;self.placed=False
        self.idents:dict[str,Ident]={'.':made.ident}
        self.created_unknown:set[str]=set()
        self.refresh_errors:list[str]=[]
        self.cleanup_removed:bool=False
    @property
    def registered(self) -> set[str]:
        return set(self.idents)
    def close(self) -> None:
        if self.fd>=0:
            fd=self.fd;self.fd=-1
            _close_owned(fd,f'staging dir {self.name}',_ACTIVE_SESSION)
    def check_path(self) -> None:
        """The path the probes run under still names the pinned staging directory."""
        try:st=os.stat(self.path)
        except OSError as e:raise MakeFailed(f'{self.path} is not the directory make created: {e.strerror or e}') from e
        if not _same_object(st,_ident(_sys_fstat(self.fd))):raise MakeFailed(f'{self.path} is not the directory make created')
    def _walk(self, rel: str) -> int:
        """A new fd on make's own directory rel, opened component by component from the pinned fd, each component the
        recorded and unchanged directory."""
        _check(_sys_fstat(self.fd),self.idents['.'],'.',self.SINCE)
        fd=os.open('.',OPEN_DIR,dir_fd=self.fd);r='.'
        try:
            for part in ([] if rel=='.' else rel.split('/')):
                r=_join(r,part);want=self.idents.get(r)
                if want is None or want[3]!=stat.S_IFDIR:raise Unsafe(f'{r} is not a directory make created')
                sub=_open_at(fd,part,r,want,self.SINCE);_close_owned(fd,f'staging walk {r}',_ACTIVE_SESSION);fd=sub
                _check(_sys_fstat(fd),want,r,self.SINCE)
            return fd
        except BaseException:
            _close_owned(fd,f'staging walk {r}',_ACTIVE_SESSION);raise
    @contextlib.contextmanager
    def _changing(self, fd: int, rel: str, what: str):
        """One change of make's own through fd; rel's record follows it also when the change failed half-way. A refresh that
        fails leaves rel's identity unknown: cleanup_staging then reports that and leaves the copy (R-453), and a failure
        already in flight stays the outcome."""
        failed=True
        try:
            yield
            failed=False
        finally:
            try:_refresh_ident_on_fd(fd,rel,self.idents,what)
            except _RefreshError as exc:
                self.refresh_errors.append(str(exc))
                if not failed:raise
    def mkdirs(self, rel: str, mode: int=0o755) -> None:
        parts=rel.split('/')
        for i in range(1,len(parts)+1):
            r='/'.join(parts[:i])
            if r in self.idents:continue
            parent='/'.join(parts[:i-1]) or '.';pfd=self._walk(parent)
            with _Owned(pfd,f'parent of {r}'):
                with self._changing(pfd,parent,f'mkdir of {r}'):
                    os.mkdir(parts[i-1],mode|0o700,dir_fd=pfd)
                    self.created_unknown.add(r)
                sub=os.open(parts[i-1],OPEN_DIR,dir_fd=pfd)
                with _Owned(sub,f'directory {r}'):
                    self.idents[r]=_ident(_check_new_dir(sub,r,mode|0o700,pfd))
                    self.created_unknown.discard(r)
    def symlink(self, rel: str, target: str) -> None:
        if os.path.isabs(target):raise MakeFailed(f'{rel}: absolute symlink target {target}')
        parent,name=_split(rel);pfd=self._walk(parent)
        with _Owned(pfd,f'parent of {rel}'):
            with self._changing(pfd,parent,f'symlink of {rel}'):
                os.symlink(target,name,dir_fd=pfd)
                self.created_unknown.add(rel)
            lfd=os.open(name,OPEN_ENTRY,dir_fd=pfd)
            with _Owned(lfd,f'link {rel}'):
                st=_sys_fstat(lfd)
                if not stat.S_ISLNK(st.st_mode) or os.readlink('',dir_fd=lfd)!=target:raise Unsafe(f'{rel} is not the symlink make created')
                self.idents[rel]=_ident(st);self.created_unknown.discard(rel)
    def copy_file(self, src: Path, rel: str) -> None:
        _check_interrupted()
        sfd=os.open(src,OPEN_FILE)
        with _Owned(sfd,f'source {src}'):
            st=_sys_fstat(sfd)
            if not stat.S_ISREG(st.st_mode):raise MakeFailed(f'{src} is not a regular file')
            parent,name=_split(rel);pfd=self._walk(parent)
            dfd=-1
            try:
                with _Owned(pfd,f'parent of {rel}'),self._changing(pfd,parent,f'create of {rel}'):
                    dfd=os.open(name,os.O_RDWR|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o600,dir_fd=pfd)
                    self.created_unknown.add(rel)
            except BaseException as e:
                if dfd>=0:_release(dfd,f'copy {rel}',e)
                raise
            with _Owned(dfd,f'copy {rel}'):
                self.idents[rel]=_ident(_sys_fstat(dfd));self.created_unknown.discard(rel);h=hashlib.sha256()
                # Every write and the fchmod go to the fd make created, checked first: the same inode, unchanged since
                # make's last change, its only link (S2B-R-352).
                while chunk:=os.read(sfd,CHUNK):
                    _check_interrupted()
                    h.update(chunk);view=memoryview(chunk)
                    while view:
                        _check(_sys_fstat(dfd),self.idents[rel],rel,self.SINCE,file=True)
                        with self._changing(dfd,rel,'write'):view=view[os.write(dfd,view):]
                _check(_sys_fstat(dfd),self.idents[rel],rel,self.SINCE,file=True)
                with self._changing(dfd,rel,'fchmod'):_sys_fchmod(dfd,(stat.S_IMODE(st.st_mode)&0o777)|stat.S_IWUSR|stat.S_IRUSR)
                copy=copied_sha256(dfd)
        source=h.hexdigest()
        if copy!=source:raise MakeFailed(f'{rel}: copy sha256 {copy} differs from source sha256 {source} ({src})')
    def copy_tree(self, src: Path, rel: str) -> None:
        _check_interrupted()
        st=os.lstat(src)
        if stat.S_ISLNK(st.st_mode) or not stat.S_ISDIR(st.st_mode):raise MakeFailed(f'{src} is not a directory')
        self.mkdirs(rel,stat.S_IMODE(st.st_mode)&0o777)
        for name in sorted(os.listdir(src)):
            _check_interrupted()
            if _bad_name(name):raise MakeFailed(f'{src}/{name!r}: unsupported name')
            s=src/name;r=f'{rel}/{name}';st=os.lstat(s)
            if stat.S_ISLNK(st.st_mode):self.symlink(r,os.readlink(s))
            elif stat.S_ISDIR(st.st_mode):self.copy_tree(s,r)
            elif stat.S_ISREG(st.st_mode):self.copy_file(s,r)
            else:raise MakeFailed(f'{s}: special file')
    def copy(self, src: Path, rel: str) -> None:
        _check_interrupted()
        self.mkdirs(rel.rsplit('/',1)[0])
        if Path(src).is_dir() and not Path(src).is_symlink():self.copy_tree(src,rel)
        else:self.copy_file(src,rel)
    def create_registration(self, data: bytes) -> None:
        """snapshot.json, O_CREAT|O_EXCL through the pinned fd, recorded from the fd make created; like copy_file, every
        write and the fsync go to that fd after checking it is the same inode, unchanged since make's last write, and
        its only link (S2B-R-401)."""
        _check(_sys_fstat(self.fd),self.idents['.'],'.',self.SINCE)
        sfd=-1
        try:
            with self._changing(self.fd,'.',f'create of {SNAPSHOT_JSON}'):
                sfd=os.open(SNAPSHOT_JSON,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o444,dir_fd=self.fd)
                self.created_unknown.add(SNAPSHOT_JSON)
        except BaseException as e:
            if sfd>=0:_release(sfd,SNAPSHOT_JSON,e)
            raise
        with _Owned(sfd,'snapshot.json'):
            self.idents[SNAPSHOT_JSON]=_ident(_sys_fstat(sfd));self.created_unknown.discard(SNAPSHOT_JSON)
            with self._changing(sfd,SNAPSHOT_JSON,'write and fsync'):
                view=memoryview(data)
                while view:
                    _check(_sys_fstat(sfd),self.idents[SNAPSHOT_JSON],SNAPSHOT_JSON,self.SINCE,file=True)
                    with self._changing(sfd,SNAPSHOT_JSON,'write'):view=view[os.write(sfd,view):]
                _check(_sys_fstat(sfd),self.idents[SNAPSHOT_JSON],SNAPSHOT_JSON,self.SINCE,file=True)
                os.fsync(sfd)
    def chmod_root(self, mode: int) -> None:
        _check(_sys_fstat(self.fd),self.idents['.'],'.',self.SINCE)
        with self._changing(self.fd,'.','fchmod'):_sys_fchmod(self.fd,mode)
    def place(self, snapshot_id: str) -> None:
        """rename the pinned staging directory to <root>/<snapshot_id> through the pinned fds, only when the entry in
        .staging is still it and the target name is free."""
        try:
            os.stat(snapshot_id,dir_fd=self.pins.root_fd,follow_symlinks=False)
            raise MakeFailed(f'{self.pins.root_path/snapshot_id} already exists')
        except FileNotFoundError:pass
        efd=os.open(self.name,OPEN_ENTRY,dir_fd=self.pins.staging_fd)
        with _Owned(efd,f'staging entry {self.name}'):est=_sys_fstat(efd)
        if _ident(est)!=_ident(_sys_fstat(self.fd)):raise MakeFailed(f'{self.path} is not the directory make created')
        with self._changing(self.fd,'.','rename'):  # a moved directory's '..' changes
            os.rename(self.name,snapshot_id,src_dir_fd=self.pins.staging_fd,dst_dir_fd=self.pins.root_fd);self.placed=True

# ---------------------------------------------------------------- E-probe (decision 2)

def eprobe_env(environ: Mapping[str,str], home: Path, c: Path) -> tuple[dict[str,str],list[str]]:
    env={};removed=[]
    for k,v in environ.items():
        if k in REMOVED_NAMES or k.startswith(REMOVED_PREFIXES):removed.append(k)
        else:env[k]=v
    env.update(ENV_SET)
    for k in ISOLATED:env[k]=str(home)
    env['PATH']=f'{c}/bin:{c}/node/bin'+(f':{environ["PATH"]}' if environ.get('PATH') else '')
    return env,sorted(removed)

SHIELDED=(signal.SIGTERM,signal.SIGHUP,signal.SIGINT)
MASKED_SET=frozenset(SHIELDED)
TRANSIENT_ERRNOS=frozenset({errno.EINTR,errno.EAGAIN,errno.EMFILE,errno.ENFILE,errno.ENOMEM,errno.ENOBUFS})
TERM_GRACE=2.0
STEP_RETRY_BOUND=2.0
CLEANUP_RETRY_BOUND=STEP_RETRY_BOUND
CLEANUP_RETRY_BACKOFF=0.02
PROBE_POLL=0.05
GROUP_EMPTY_TIMEOUT=5.0
EXIT_CODES=frozenset({os.CLD_EXITED,os.CLD_KILLED,os.CLD_DUMPED})  # waitid: an exit, not a stop
_STAT_REST=re.compile(rb'[A-Za-z](?: -?[0-9]+){49,}\n')  # /proc/<pid>/stat after the comm
LEADER_RUNNING='RUNNING'
LEADER_EXITED_UNREAPED='EXITED_UNREAPED'
LEADER_REAPED='REAPED'
LEADER_LOST='LOST'

def _step_bound() -> float:
    return min(STEP_RETRY_BOUND,CLEANUP_RETRY_BOUND)

class _SignalStop(Exception):
    """Internal unwind sentinel when a check point observes a pending termination signal (DC-FLAKE68 A1)."""

def _child_setup() -> None:
    """In every forked child before exec: reset SIGTERM and SIGHUP to SIG_DFL, reset SIGINT to SIG_DFL unless
    inherited as SIG_IGN (DC-FLAKE68 C10, CR-039 / M3LS-200), and set an empty signal mask (SigBlk: 0, A1)."""
    for s in (signal.SIGTERM,signal.SIGHUP):signal.signal(s,signal.SIG_DFL)
    if signal.getsignal(signal.SIGINT)!=signal.SIG_IGN:signal.signal(signal.SIGINT,signal.SIG_DFL)
    signal.pthread_sigmask(signal.SIG_SETMASK,())

class _SignalSession:
    """Active masked termination-signal scope for a public entry (DC-FLAKE68 A1, A4, A5, C9-C13)."""
    def __init__(self, block_set: tuple[signal.Signals,...]=SHIELDED) -> None:
        self.sigs:tuple[signal.Signals,...]=tuple(block_set)
        self.sig_set:frozenset[signal.Signals]=frozenset(self.sigs)
        self.signals:list[signal.Signals]=[]
        self.cleanup_errors:list[str]=[]
        self.cleanup_base_exc:BaseException|None=None
        self.created_unknown:set[str]=set()
    def poll(self) -> bool:
        """Check signal.sigpending() and consume any pending termination signals in `self.sigs` via sigtimedwait(0)."""
        if signal.sigpending()&self.sig_set:self.drain()
        return bool(self.signals)
    def drain(self) -> None:
        """Consume every currently pending termination signal in `self.sigs` and record in order seen."""
        while True:
            try:info=signal.sigtimedwait(self.sigs,0)
            except InterruptedError:continue
            if info is None:break
            self.signals.append(signal.Signals(info.si_signo))
    def interrupted(self) -> bool:
        return self.poll()
    def record_cleanup(self, reason: str) -> None:
        if reason and reason not in self.cleanup_errors:self.cleanup_errors.append(reason)
    def record_cleanup_exception(self, exc: BaseException) -> None:
        if self.cleanup_base_exc is None:self.cleanup_base_exc=exc

_ACTIVE_SESSION:_SignalSession|None=None

def _interrupted() -> bool:
    return _ACTIVE_SESSION is not None and _ACTIVE_SESSION.poll()

def _check_interrupted() -> None:
    if _ACTIVE_SESSION is not None and _ACTIVE_SESSION.poll():raise _SignalStop()

def _with_signal_note(t: BaseException, reason: str) -> BaseException:
    """Keep a signal as Terminated/KeyboardInterrupt with `reason` in both its message (S2B-R-402) and __notes__ (DC-FLAKE68 S4)."""
    exc=type(t)(f'{str(t) or type(t).__name__}; {reason}')
    for note in getattr(t,'__notes__',()):exc.add_note(note)
    exc.add_note(reason)
    return exc

def _attach_cleanup_outcome(in_flight: BaseException|None, session: _SignalSession) -> BaseException|None:
    """Apply DC-FLAKE68 A5's single outcome precedence rule:
    1. exception that ended the main work (in_flight);
    2. else first termination signal recorded (Terminated or KeyboardInterrupt);
    3. else cleanup failures as one MakeFailed.
    All secondary signals and cleanup reasons are attached via S4 notes or message (and R-255 covers any Exception)."""
    reasons=list(session.cleanup_errors)
    sig_names=[s.name for s in session.signals]
    if in_flight is not None:
        extra=[r for r in reasons if r not in str(in_flight)]
        if isinstance(in_flight,(Terminated,KeyboardInterrupt)):
            out=in_flight
            if extra:out=_with_signal_note(out,'; '.join(extra))
            if sig_names:out.add_note(f'additional termination signals received: {", ".join(sig_names)}')
            if session.cleanup_base_exc is not None:
                out.add_note(f'cleanup interrupted: {type(session.cleanup_base_exc).__name__}: {session.cleanup_base_exc}')
            return out
        if extra:
            parts=list(extra)
            if sig_names:parts.append(f'termination signal: {", ".join(sig_names)}')
            kind=Blocked if isinstance(in_flight,Blocked) else MakeFailed  # a failed close does not turn exit 3 into 1 (R-452)
            out=kind(f'{type(in_flight).__name__}: {in_flight}; {"; ".join(parts)}')
            out.__cause__=in_flight
            for r in extra:out.add_note(r)
            if sig_names:out.add_note(f'termination signal received during cleanup: {", ".join(sig_names)}')
            if session.cleanup_base_exc is not None:
                out.add_note(f'cleanup interrupted: {type(session.cleanup_base_exc).__name__}: {session.cleanup_base_exc}')
            return out
        if sig_names:in_flight.add_note(f'termination signal received during cleanup: {", ".join(sig_names)}')
        if session.cleanup_base_exc is not None:
            in_flight.add_note(f'cleanup interrupted: {type(session.cleanup_base_exc).__name__}: {session.cleanup_base_exc}')
        return in_flight
    if session.signals:
        first=session.signals[0]
        out:BaseException=KeyboardInterrupt() if first==signal.SIGINT else Terminated(first.name)
        if reasons:out=_with_signal_note(out,'; '.join(reasons))
        if len(session.signals)>1:
            out.add_note(f'additional termination signals received: {", ".join(s.name for s in session.signals[1:])}')
        if session.cleanup_base_exc is not None:
            out.add_note(f'cleanup interrupted: {type(session.cleanup_base_exc).__name__}: {session.cleanup_base_exc}')
        return out
    if session.cleanup_base_exc is not None:
        out=session.cleanup_base_exc
        if reasons:
            if isinstance(out,(Terminated,KeyboardInterrupt)):out=_with_signal_note(out,'; '.join(reasons))
            else:
                wrapped=MakeFailed(f'{type(out).__name__}: {out}; {"; ".join(reasons)}')
                wrapped.__cause__=out
                for r in reasons:wrapped.add_note(r)
                return wrapped
        return out
    if reasons:return MakeFailed('; '.join(reasons))
    return None

def restore_handlers(previous: dict) -> None:
    """Restore saved signal handlers with its own STEP_RETRY_BOUND transient-error retry window (DC-FLAKE68 A1, C5)."""
    deadline=time.monotonic()+_step_bound()
    while True:
        try:_common_restore_handlers(previous);return
        except OSError as exc:
            if exc.errno in TRANSIENT_ERRNOS and time.monotonic()<deadline:
                time.sleep(min(CLEANUP_RETRY_BACKOFF,max(0.0,deadline-time.monotonic())))
                continue
            raise

def _restore_mask(mask: set, outcome: BaseException|None) -> None:
    """Restore the caller's mask once the outcome is fixed (DC-FLAKE68 C12, D4). A signal that comes now runs the caller's
    handler inside this call; what the first one raises becomes a note of the outcome. From there to the raise nothing is
    called: the note is an attribute assignment of displays and exact strings, so a second pending handler cannot run
    here and replace the outcome (FL68-R-450). Without an outcome the signal is the outcome."""
    if outcome is None:
        signal.pthread_sigmask(signal.SIG_SETMASK,mask);return
    if getattr(outcome,'__notes__',None) is None:outcome.__notes__=[]
    try:signal.pthread_sigmask(signal.SIG_SETMASK,mask)
    except BaseException as late:
        outcome.__notes__=[*outcome.__notes__,f'signal delivered after cleanup: {late.__class__.__name__}: '
                           f'{late.args[0] if late.args and late.args[0].__class__ is str else ""}']

class _MaskedEntry:
    """Public-entry signal mask scope (DC-FLAKE68 A1, A4, A5, C3, C9, C10, C12, C13):
    - verifies main thread, threading.active_count() == 1, and SIGCHLD != SIG_IGN before changing masks or creating anything;
    - omits SIGINT from the blocked set when inherited as SIG_IGN (C10, CR-039/M3LS-200);
    - reads caller's mask first without changing it, then blocks inside try/finally so an entry race never leaks the block (C9);
    - on exit: records any remaining created_unknown entries, drains pending signals before and after handler restore,
      fixes the A5 outcome BEFORE restoring the caller's exact mask, and attaches any late signal on unmask as a note
      to a failure outcome (or propagates it if the outcome was success) (C12, _restore_mask)."""
    def __init__(self) -> None:
        self.nested=False
        self.old_mask=None
        self.session:_SignalSession|None=None
        self.previous:dict|None=None
    def __enter__(self) -> _SignalSession:
        global _ACTIVE_SESSION
        if _ACTIVE_SESSION is not None:
            self.nested=True;self.session=_ACTIVE_SESSION
            return _ACTIVE_SESSION
        cur=threading.current_thread()
        if cur is not threading.main_thread():
            raise MakeFailed(f'agent_snapshot requires the main thread with no other Python threads active '
                             f'(thread={cur.name!r})')
        block_set=(signal.SIGTERM,signal.SIGHUP) if signal.getsignal(signal.SIGINT)==signal.SIG_IGN else SHIELDED
        # C9: read caller's mask without modifying it first; only then block inside try/finally.
        # Check threading.active_count() AFTER blocking shielded signals so a raising signal handler can never
        # interrupt threading._active_limbo_lock (CPython lock-acquire/enter bytecode window) and deadlock later threads.
        caller_mask=signal.pthread_sigmask(signal.SIG_BLOCK,())
        self.old_mask=caller_mask
        try:
            signal.pthread_sigmask(signal.SIG_BLOCK,block_set)
            active=threading.active_count()
            if active!=1:
                others=[t.name for t in threading.enumerate() if t is not threading.main_thread()]
                raise MakeFailed(f'agent_snapshot requires the main thread with no other Python threads active '
                                 f'(thread={cur.name!r}, active_count={active}, others={others})')
            if signal.getsignal(signal.SIGCHLD)==signal.SIG_IGN:
                raise MakeFailed('agent_snapshot requires SIGCHLD not to be SIG_IGN (kernel auto-reap loses the probe leader)')
            self.session=_SignalSession(block_set);_ACTIVE_SESSION=self.session
            self.previous={s:signal.getsignal(s) for s in (signal.SIGTERM,signal.SIGHUP)}
            install_termination_handlers()
            return self.session
        except BaseException as exc:
            if self.session is None:
                mask_to_restore=self.old_mask;self.old_mask=None
                if mask_to_restore is not None:_restore_mask(mask_to_restore,exc)
                raise
            outcome=self._finish(exc)
            if outcome is exc:raise
            raise outcome from (exc if outcome is not exc else None)
    def _finish(self, in_flight: BaseException|None) -> BaseException|None:
        global _ACTIVE_SESSION
        session=self.session
        outcome:BaseException|None=in_flight
        try:
            if session is not None:
                for unknown in sorted(session.created_unknown):
                    session.record_cleanup(f'created entry with unknown identity not removed: {unknown}')
                # Drain BEFORE restoring handlers too: if the caller had SIGHUP=SIG_IGN (e.g. under nohup),
                # restoring SIG_IGN would cause the kernel to discard any pending SIGHUP before drain() saw it.
                session.drain()
            if self.previous is not None:
                try:restore_handlers(self.previous)
                except BaseException as exc:
                    if session is not None:
                        if isinstance(exc,(Terminated,KeyboardInterrupt)):session.record_cleanup_exception(exc)
                        else:session.record_cleanup(f'handler restore failed: {type(exc).__name__}: {exc}')
            if session is not None:session.drain()
        finally:
            _ACTIVE_SESSION=None
            # C12: fix A5 outcome BEFORE restoring the caller's mask.
            outcome=_attach_cleanup_outcome(in_flight,session) if session is not None else in_flight
            if self.old_mask is not None:
                mask_to_restore=self.old_mask;self.old_mask=None
                _restore_mask(mask_to_restore,outcome)
        return outcome
    def __exit__(self, exc_type, exc_val, exc_tb) -> bool:
        if self.nested:return False
        in_flight=None if isinstance(exc_val,_SignalStop) else exc_val
        outcome=self._finish(in_flight)
        if outcome is None:return True
        if outcome is exc_val:return False
        raise outcome from (in_flight if in_flight is not None and outcome is not in_flight else None)

def _masked_entry() -> _MaskedEntry:
    return _MaskedEntry()

def _waitid_exited(pid: int) -> bool:
    """Whether the child `pid` has exited and is still unreaped (C3: ECHILD propagates as ChildProcessError). A ptrace
    stop, which waitid reports for a tracee whatever is asked, is not an exit."""
    info=_sys_waitid(os.P_PID,pid,os.WEXITED|os.WNOHANG|os.WNOWAIT)
    return info is not None and info.si_code in EXIT_CODES

def _consume(pid: int, flags: int=0) -> tuple[int|None,OSError|None]:
    """The one consuming wait of the tool (DC-FLAKE68 D2): WNOHANG, for exactly `pid`. (wait status or None, error or None);
    ECHILD raises ChildProcessError at once. When waitpid keeps failing a consuming waitid takes the exit, so the error is
    reported and the child is still reaped."""
    try:
        got,status=_sys_waitpid(pid,os.WNOHANG|flags)
        if got==pid:return status,None
        return None,None if got==0 else OSError(errno.EIO,f'it answered for pid {got}')
    except ChildProcessError:raise
    except OSError as exc:
        if exc.errno in TRANSIENT_ERRNOS:return None,exc
        try:info=_sys_waitid(os.P_PID,pid,os.WEXITED|os.WNOHANG|flags)
        except ChildProcessError:raise
        except OSError:info=None
        if info is None:return None,exc
        code=info.si_status
        return {os.CLD_EXITED:code<<8,os.CLD_KILLED:code,os.CLD_DUMPED:code|0x80}.get(info.si_code,code<<8|0x7f),exc

def _poll_probe_exited(pid: int) -> bool:
    """Wait-loop non-reaping exit check (distinct from terminate_group's _waitid_exited; FL68-R-256)."""
    return _waitid_exited(pid)

def _parse_stat(data: bytes, pid: int) -> dict|None:
    """The kernel's one stat line of `pid` and nothing else (DC-FLAKE68 D4): its own pid, a comm that may hold anything, one
    state letter and at least 49 numbers (Linux 3.5 and later), none negative where the kernel has no negative. None when
    the task was released between the open and the read (the kernel then prints ppid 0, pgid -1, sid -1). Anything else
    raises EIO: such a process is unknown, never absent and never another session's."""
    end=data.rfind(b') ');rest=data[end+2:];v=rest.split()
    if end>0 and data.startswith(b'%d ('%pid) and _STAT_REST.fullmatch(rest):
        st={'pid':pid,'state':v[0].decode('ascii'),'ppid':int(v[1]),'pgid':int(v[2]),'sid':int(v[3]),'flags':int(v[6]),'start':int(v[19])}
        if (st['ppid'],st['pgid'],st['sid'])==(0,-1,-1):return None
        if min(st['ppid'],st['pgid'],st['sid'],st['flags'],st['start'])>=0:return st
    raise OSError(errno.EIO,'malformed stat line')

def _read_proc_stat(pid: int) -> dict|None:
    """Three-way /proc/<pid>/stat read as bytes (FLAKE-52, DC-FLAKE68 C2):
    returns dict (present), None ONLY on ENOENT/ESRCH (gone), raises OSError on any other error (unknown)."""
    try:data=_sys_proc_read(f'/proc/{pid}/stat')
    except (FileNotFoundError,ProcessLookupError):return None
    return _parse_stat(data,pid)

class _Faults:
    """The errors met while one owned process tree is ended, kept (DC-FLAKE68 D4): the first ranks first and a later
    success clears none. Pids the same error hit share one entry and every one is named (D1)."""
    def __init__(self) -> None:
        self.entries:dict[tuple[str,int|None,str],list[int]]={}
    def __bool__(self) -> bool:
        return bool(self.entries)
    def clear(self) -> None:
        self.entries.clear()
    def add(self, what: str, exc: OSError, pid: int|None=None) -> None:
        pids=self.entries.setdefault((what,exc.errno,str(exc.strerror or exc)),[])
        if pid is not None and pid not in pids:pids.append(pid)
    def permanent(self, *, but: str='') -> bool:
        """Whether an error no retry ends was met, other than one of the call `but`."""
        return any(eno not in TRANSIENT_ERRNOS and what!=but for what,eno,_ in self.entries)
    def note(self, text: str) -> None:
        self.entries.setdefault((text,0,''),[])
    def take(self, other: '_Faults', *, transient: bool=False) -> None:
        """The entries of `other`; its transient errors, which the next round retries, only when asked (the last round)."""
        for key,pids in other.entries.items():
            if transient or key[1] not in TRANSIENT_ERRNOS:
                mine=self.entries.setdefault(key,[]);mine.extend(p for p in pids if p not in mine)
    def texts(self) -> list[str]:
        out=[]
        for (what,eno,why),pids in self.entries.items():
            if eno==0:out.append(what);continue
            named=f' for pid{"s" if len(pids)>1 else ""} {", ".join(map(str,pids))}' if pids else ''
            out.append(f'{what} failed: errno={eno} ({why}){named}')
        return out

_SCAN_FAULTS=_Faults()  # what the last /proc scan could not read; its caller clears it before and takes it after

def _scan_session_members(sid: int, exclude_pid: int|None=None) -> tuple[list[dict],bool]:
    """Complete /proc scan for processes with sid == `sid` (excluding `exclude_pid` when unreaped) (DC-FLAKE68 C1, C2).
    Returns `(members, complete)`; ANY non-ENOENT/ESRCH error sets `complete = False` and names the unknown pid and errno
    in _SCAN_FAULTS."""
    out:list[dict]=[];complete=True
    try:names=_sys_proc_listdir('/proc')
    except OSError as exc:
        _SCAN_FAULTS.add('/proc listing',exc)
        return out,False
    for name in names:
        if not name.isdigit():continue
        pid=int(name)
        if exclude_pid is not None and pid==exclude_pid:continue
        try:st=_read_proc_stat(pid)
        except OSError as exc:
            complete=False;_SCAN_FAULTS.add('stat',exc,pid)
            continue
        if st is not None and st['sid']==sid:out.append(st)
    return out,complete

def _kill_pinned(fd: int, pid: int, expected: Callable[[dict],bool]) -> OSError|None:
    """SIGKILL through the pidfd `fd` opened on `pid`, with C1's whole verification: the stat read after the open shows the
    expected process (its leader thread's state is not asked), signal 0 reaches it, then SIGKILL. None: sent, gone, or not
    the expected process (nothing sent). An error is returned with the call that failed in its `op`."""
    op='stat'
    try:
        st=_read_proc_stat(pid)
        if st is None or not expected(st):return None
        op='pidfd_send_signal'
        _sys_pidfd_send_signal(fd,0);_sys_pidfd_send_signal(fd,signal.SIGKILL)
    except OSError as exc:
        if exc.errno==errno.ESRCH:return None
        exc.op=op;return exc
    return None

def _kill_session_member(pid: int, sid: int, expected_start: int|None=None) -> tuple[bool,OSError|None]:
    """SIGKILL one process in session `sid` through a pidfd opened now and verified by _kill_pinned (DC-FLAKE68 C1, C2):
    sid == `sid` and the start time the scan read. Returns `(done, err)`."""
    try:fd=_sys_pidfd_open(pid)
    except OSError as exc:
        if exc.errno in (errno.ENOENT,errno.ESRCH):return True,None
        exc.op='pidfd_open';return False,exc
    with _Owned(fd,f'pidfd({pid})'):
        err=_kill_pinned(fd,pid,lambda st:st['sid']==sid and (expected_start is None or st['start']==expected_start))
    return err is None,err

def _format_members(members: list[dict]) -> str:
    return ', '.join(f"(pid={m['pid']}, start={m.get('start')}, state={m.get('state')})" for m in members)

class _Root:
    """The one owner of a child this tool started, a probe's leader or an observed root (DC-FLAKE68 D2). `start_new_session`
    makes sid == pgid == pid. Its state changes only here:
      RUNNING          -> EXITED_UNREAPED  look() saw the exit without reaping it
      either           -> REAPED           reap() took the exit status itself
      either           -> LOST             a wait answered ECHILD, or Popen.returncode was set by someone else
    Signals by number (signal_group, _Trace._kill_tracees) are sent only while look(), called right before, shows an
    unreaped child of ours: its number cannot have been given to another process. REAPED allows killpg(P, 0) only, LOST
    nothing by number. Every step of the cleanup has one absolute deadline, set when the step starts (D3), and every error
    is kept in `faults` (D4)."""
    def __init__(self, proc: subprocess.Popen, kind: str, *, expect_running: bool=False) -> None:
        self.proc=proc;self.pid=self.pgid=proc.pid;self.kind=kind
        self.faults=_Faults();self.ends:dict[str,float]={};self.timed_out=False
        self.start:int|None=None;self.exit_code:int|None=None;self.state=LEADER_RUNNING
        if proc.returncode is None:
            self._identify()
        elif expect_running:self.lose('Popen.returncode already set at spawn')
        else:self.state=LEADER_REAPED;self.exit_code=proc.returncode
        self.grace_done=self.pre_reap_drained=self.state==LEADER_REAPED
        self.killed=self.post_reap_drained=self.zero_proved=self.proved_empty=False
    def _identify(self) -> None:
        """The start time of the child just spawned: by it a pidfd is verified and a scan knows the orphans of an observed
        probe, so an error here is never passed over (C2, D4). A transient one is retried inside the step's bound; one
        that stays is kept, and the call fails with it."""
        end=time.monotonic()+_step_bound()
        while True:
            try:st=_read_proc_stat(self.pid)
            except OSError as exc:
                if exc.errno in TRANSIENT_ERRNOS and time.monotonic()<end:
                    time.sleep(CLEANUP_RETRY_BACKOFF);continue
                self.faults.add('stat',exc,self.pid);return
            if st is not None:self.start=st['start']
            return
    @property
    def unreaped(self) -> bool:
        return self.state in (LEADER_RUNNING,LEADER_EXITED_UNREAPED)
    def end(self, step: str, seconds: float) -> float:
        return self.ends.setdefault(step,time.monotonic()+seconds)
    def lose(self, why: str) -> None:
        if self.state!=LEADER_LOST:
            self.state=LEADER_LOST;self.faults.note(f'{self.kind} {self.pid} lost: {why}')
    def look(self, seen: _Faults, exited: Callable[[int],bool]|None=None) -> str|None:
        """The state now, nothing reaped. None when the kernel did not say (the error is in `seen`)."""
        if not self.unreaped:return self.state
        if self.proc.returncode is not None:
            self.lose('Popen.returncode set outside agent_snapshot');return self.state
        try:
            if (exited or _waitid_exited)(self.pid):self.state=LEADER_EXITED_UNREAPED
        except ChildProcessError as exc:self.lose(f'waitid ECHILD ({exc})')
        except OSError as exc:
            seen.add(f'waitid({self.pid})',exc);return None
        return self.state
    def reaped_with(self, status: int) -> None:
        self.state=LEADER_REAPED;self.exit_code=self.proc.returncode=os.waitstatus_to_exitcode(status)
    def reap(self, seen: _Faults, flags: int=0) -> bool:
        """One consuming wait; True once the child is reaped or lost. Popen.returncode only follows what this wait took."""
        if self.unreaped and self.proc.returncode is not None:self.lose('Popen.returncode set outside agent_snapshot')
        if not self.unreaped:return True
        try:status,err=_consume(self.pid,flags)
        except ChildProcessError as exc:
            self.lose(f'waitpid ECHILD ({exc})');return True
        if err is not None:seen.add(f'waitpid({self.pid})',err)
        if status is None or os.WIFSTOPPED(status):return False
        self.reaped_with(status);return True
    def signal_group(self, sig: int, seen: _Faults) -> bool:
        """killpg by number while the child is unreaped, looked at right before. True when it needs no retry."""
        if self.look(seen) not in (LEADER_RUNNING,LEADER_EXITED_UNREAPED):return not self.unreaped
        try:_sys_killpg(self.pid,sig)
        except ProcessLookupError:pass
        except OSError as exc:
            seen.add(f'killpg({self.pid}, {_signame(sig)})',exc);return False
        return True
    def kill_pinned(self, seen: _Faults) -> None:
        """The unreaped child itself through a verified pidfd, for when killpg by number failed or may not be used."""
        _,err=_kill_session_member(self.pid,self.pid,expected_start=self.start)
        if err is not None:seen.add(getattr(err,'op','kill'),err,self.pid)

class _ProbeSession(_Root):
    """Owner of a probe's session and of what its cleanup has reached (DC-FLAKE68 A2, C1-C5, D2)."""
    def __init__(self, proc: subprocess.Popen, *, expect_running: bool=False) -> None:
        super().__init__(proc,'probe leader',expect_running=expect_running)

class _RootLost(Exception):
    """The root was lost while its session was drained before the reap: the post-reap drain goes on through pidfds."""

def _end_members(root: _Root, exclude: int|None, seen: _Faults) -> list[dict]|None:
    """One complete round over the root's session: every member but `exclude` gets a verified SIGKILL (C1) and our own
    zombies are reaped. The members found, or None when the scan could not read everything (C2)."""
    _SCAN_FAULTS.clear();members,complete=_scan_session_members(root.pid,exclude_pid=exclude);seen.take(_SCAN_FAULTS,transient=True)
    for m in members:
        pid=m['pid'];_,err=_kill_session_member(pid,root.pid,expected_start=m.get('start'))
        if err is not None:
            seen.add(getattr(err,'op','kill'),err,pid)
            # A member still in the group of our unreaped child is owned through that number.
            if m.get('pgid')==root.pid and root.unreaped:root.signal_group(signal.SIGKILL,seen)
        if m['state'] in ('Z','X','x') and m['ppid']==os.getpid() and pid!=root.pid:_reap_other(pid,seen)
    return members if complete else None

def _reap_other(pid: int, seen: _Faults) -> None:
    try:_,err=_consume(pid,WALL)
    except ChildProcessError:return
    if err is not None:seen.add('waitpid',err,pid)

def _prove_empty(root: _Root, end: float, one_round: Callable[[_Faults],bool], pause: float) -> str|None:
    """Rounds until two in a row found nothing and the second ENDED before `end` (C4, D3): None then, else how far it got.
    The clock is read after the work, so a deadline is never a proof. Permanent errors are kept from every round, the
    transient ones of the last round that had any."""
    streak=0;last=_Faults()
    while True:
        seen=_Faults();empty=one_round(seen);root.faults.take(seen)
        if seen:last=seen
        streak=streak+1 if empty else 0;now=time.monotonic()
        if now>=end:
            root.faults.take(last,transient=True);root.timed_out=True;return f'empty_streak={min(streak,1)}/2'
        if streak>=2:return None
        time.sleep(min(pause,end-now))

def _retry_until(root: _Root, end: float, attempt: Callable[[_Faults],bool], *, through: bool=False) -> bool:
    """attempt() until it is done or `end` passed (False: the last errors are kept); a permanent error ends it too, unless
    it goes `through` them."""
    while True:
        seen=_Faults();done=attempt(seen);root.faults.take(seen);now=time.monotonic()
        if done:return True
        if now>=end or (seen.permanent() and not through):
            root.faults.take(seen,transient=True);return False
        time.sleep(min(CLEANUP_RETRY_BACKOFF,end-now))

def _term_root(root: _Root, end: float) -> None:
    """SIGTERM to the running root's group, then its grace: until the root has exited and its session is empty, or `end`,
    the one deadline of the send, its retries and the grace (DC-FLAKE68 D3 / R-409)."""
    seen=_Faults();state=root.look(seen);root.faults.take(seen)
    if state not in (LEADER_RUNNING,None) or not _retry_until(root,end,lambda seen:root.signal_group(signal.SIGTERM,seen)):return
    while True:
        seen=_Faults();state=root.look(seen);quiet=False
        if state==LEADER_EXITED_UNREAPED:
            _SCAN_FAULTS.clear();members,complete=_scan_session_members(root.pid,exclude_pid=root.pid)
            seen.take(_SCAN_FAULTS);quiet=complete and not members
        root.faults.take(seen);now=time.monotonic()
        if quiet or state==LEADER_LOST or now>=end or (state is None and seen.permanent()):return
        time.sleep(min(CLEANUP_RETRY_BACKOFF,end-now))

def _kill_root(root: _Root, end: float) -> None:
    """SIGKILL to the unreaped root's group by number; when that keeps failing, to the root through a verified pidfd."""
    if _retry_until(root,end,lambda seen:root.signal_group(signal.SIGKILL,seen)):root.killed=root.unreaped
    elif root.unreaped:
        seen=_Faults();root.kill_pinned(seen);root.faults.take(seen)

def _zero_proof(root: _Root, end: float) -> None:
    """killpg(P, 0) answers ESRCH before `end` (A3): only for a root this tool reaped, never after LOST (C3)."""
    while True:
        seen=_Faults();gone=False
        try:_sys_killpg(root.pid,0)
        except ProcessLookupError:gone=True
        except OSError as exc:seen.add(f'killpg({root.pid}, 0)',exc)
        else:_end_members(root,None,seen)
        now=time.monotonic();root.faults.take(seen)
        if gone and now<end:
            root.zero_proved=True;return
        if now>=end:
            root.faults.take(seen,transient=True);root.timed_out=True
            root.faults.note(f'process group {root.pid} not proved gone (killpg(P, 0) != ESRCH) within {_step_bound()} s');return
        if any(what.startswith('killpg(') and eno not in TRANSIENT_ERRNOS for what,eno,_ in seen.entries):return
        time.sleep(min(CLEANUP_RETRY_BACKOFF,end-now))

def terminate_group(proc: subprocess.Popen, grace: float|None=None, empty_timeout: float|None=None,
                    owner: _ProbeSession|None=None) -> None:
    """Terminate the owned probe session and prove it empty before returning (DC-FLAKE68 C1-C6, D1-D4).

    Steps, each with one absolute deadline set when it starts, read after each piece of work and kept on `owner`, so a
    second call does not start a clock again:
      1. TERM 2 s: SIGTERM to the group, its retries and the grace (a RUNNING leader only);
      2. KILL 2 s: killpg(P, SIGKILL), else the leader through a verified pidfd;
      3. pre-reap drain 5 s: two empty rounds in a row while the leader is EXITED_UNREAPED;
      4. reap 2 s: on every path, 'not proved' included;
      5. post-reap drain 5 s: verified pidfds only, two empty rounds;
      6. killpg(P, 0) proof 2 s.
    Totals by the leader's state at entry: RUNNING 1-6, 18 s; EXITED_UNREAPED 2-6, 16 s; REAPED 5-6, 7 s; LOST 5, 5 s;
    lost on the way: what had run and 5, at most 16 s (2+2+5+2+5). A step can end later only by the one piece of work that
    was running at its deadline, and that work proves nothing."""
    st=owner if owner is not None else _ProbeSession(proc)
    g_bound=TERM_GRACE if grace is None else grace
    bound=max(GROUP_EMPTY_TIMEOUT if empty_timeout is None else empty_timeout,0.05);step=_step_bound()
    if st.unreaped and not st.grace_done:
        if g_bound>0:_term_root(st,st.end('TERM',g_bound))
        st.grace_done=True
    if st.unreaped and not st.killed:_kill_root(st,st.end('KILL',step))
    found:list[dict]=[]
    def drained(exclude: int|None, seen: _Faults) -> bool:
        members=_end_members(st,exclude,seen)
        if members:found[:]=members
        return members==[]
    def before_reap(seen: _Faults) -> bool:
        state=st.look(seen)
        if state==LEADER_LOST:raise _RootLost
        if state in (LEADER_RUNNING,None) and not st.killed:st.kill_pinned(seen)
        return drained(st.pid,seen) and st.look(seen)==LEADER_EXITED_UNREAPED
    def unproved(phase: str, how: str) -> None:
        st.faults.note(f'process group {st.pid} {phase} not proved empty after {bound} s ({how})'
                       +(f', members=[{_format_members(found)}]' if found else '')+(', leader not exited' if st.state==LEADER_RUNNING else ''))
    if st.unreaped and not st.pre_reap_drained:
        try:how=_prove_empty(st,st.end('pre-reap',bound),before_reap,0.01)
        except _RootLost:how=None
        else:
            if how:unproved('pre-reap',how)
            else:st.pre_reap_drained=True
    if st.unreaped:
        def reaped(seen: _Faults) -> bool:
            if st.reap(seen):return True
            if st.state==LEADER_RUNNING:st.kill_pinned(seen)
            return False
        if not _retry_until(st,st.end('reap',step),reaped,through=True):
            st.timed_out=True;st.faults.note(f'leader {st.pid} not reaped within {step} s')
    if not st.post_reap_drained:
        found.clear();how=_prove_empty(st,st.end('post-reap',bound),lambda seen:drained(None,seen),0.01)
        if how:unproved('post-reap',how)
        else:st.post_reap_drained=True
    if st.state==LEADER_REAPED and not st.zero_proved:_zero_proof(st,st.end('zero',step))
    st.proved_empty=(st.state==LEADER_REAPED and st.pre_reap_drained and st.post_reap_drained
                     and st.zero_proved and not st.faults)
    if st.faults:
        msg='; '.join(st.faults.texts())
        if st.timed_out and st.state!=LEADER_LOST and all(eno==0 or eno in TRANSIENT_ERRNOS for _,eno,_ in st.faults.entries):raise TimeoutError(msg)
        raise MakeFailed(msg)

def _terminate_probe(owner: _ProbeSession) -> str|None:
    """Terminate an owned probe session with per-step retry windows on `owner` (DC-FLAKE68 C1-C6); returns problem or None."""
    if owner.proved_empty:return None
    try:
        terminate_group(owner.proc,owner=owner)
        return None
    except (TimeoutError,MakeFailed,OSError) as exc:
        return str(exc) if isinstance(exc,(TimeoutError,MakeFailed)) else f'{type(exc).__name__}: {exc}'

def _ended(argv: list[str], code: int|None, alone: bool) -> str:
    """The probe as its failures name it: with its own exit status when that was not 0, so a cleanup failure never hides
    the failure before it (D4). A signal status counts only when the probe ended `alone`, before the cleanup signalled it."""
    return f'{" ".join(argv)} exited {code}' if code and (alone or code>0) else ' '.join(argv)

def run_probe(c: Path, pins: Pins, environ, argv: list[str], task: str) -> dict:
    """argv[0] is a path relative to the copy C'; the process runs in its own empty E-probe directory, made through the
    pinned .staging fd and removed through it (S2B-R-302). Runs under the caller's masked entry (DC-FLAKE68 A1-A5, C1-C13).
    PROBE_TIMEOUT counts from the creation of the probe, and an exit seen after it is refused (D3). Worst case after it: a
    normal end 16 s (terminate_group of an exited leader) + READER_GRACE 5 s + E-probe removal 2 s = 23 s; a timeout, a
    signal or an error 18 + 2 = 20 s (no reading then)."""
    session=_ACTIVE_SESSION
    home=None;home_problem=None;group_problem=None;out=err=b'';rc=None
    timed_out=False;exited=False;pipe_held=False;stopped_by_signal=False;main_exc:BaseException|None=None
    close_errors:list[str]=[]
    try:
        _check_interrupted()
        home=_mkdtemp_at(pins.staging_fd,f'{task}-',kind='E-probe directory',parent_path=pins.staging_path)
        _check_interrupted()
        path=pins.staging_path/home.name
        try:st=os.stat(path)
        except OSError as e:raise MakeFailed(f'E-probe directory {path} is not the directory make created: {e.strerror or e}') from e
        if not _same_object(st,home.ident):raise MakeFailed(f'E-probe directory {path} is not the directory make created')
        env,_=eprobe_env(environ,path,c)
        _check_interrupted()
        p=None;group_owner=None;sel=None;stdout_fd=-1;stderr_fd=-1;chunks:dict[int,list[bytes]]={}
        def drain_ready(timeout: float) -> None:
            if sel is None or not sel.get_map():
                if timeout>0:time.sleep(timeout)
                return
            for key,_ in sel.select(timeout=timeout):
                fd=key.data
                try:data=os.read(fd,65536)
                except BlockingIOError:continue
                if not data:sel.unregister(key.fileobj)
                else:chunks[fd].append(data)
        try:
            deadline=time.monotonic()+PROBE_TIMEOUT
            p=subprocess.Popen([str(c/argv[0]),*argv[1:]],cwd=path,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE,start_new_session=True,preexec_fn=_child_setup)
            group_owner=_ProbeSession(p,expect_running=True)
            sel=selectors.DefaultSelector()
            stdout_fd=p.stdout.fileno();stderr_fd=p.stderr.fileno()
            os.set_blocking(stdout_fd,False);os.set_blocking(stderr_fd,False)
            sel.register(p.stdout,selectors.EVENT_READ,stdout_fd)
            sel.register(p.stderr,selectors.EVENT_READ,stderr_fd)
            chunks={stdout_fd:[],stderr_fd:[]}
            while True:
                if _interrupted():stopped_by_signal=True;break
                seen=_Faults();state=group_owner.look(seen,_poll_probe_exited);group_owner.faults.take(seen)
                remaining=deadline-time.monotonic()
                if state==LEADER_LOST or seen.permanent():break  # the owner keeps the reason
                if remaining<=0:timed_out=True;break
                if state==LEADER_EXITED_UNREAPED:exited=True;break
                drain_ready(min(PROBE_POLL,remaining))
        except BaseException as exc:
            main_exc=exc;raise
        finally:
            if p is not None:
                try:
                    group_owner=group_owner or _ProbeSession(p,expect_running=True)
                    gp=_terminate_probe(group_owner)
                    if gp:
                        group_problem=gp
                        if session is not None:session.record_cleanup(gp)
                except BaseException as exc:
                    if session is not None:session.record_cleanup_exception(exc)
                    else:group_problem=f'{type(exc).__name__}: {exc}'
            if main_exc is None and exited and not stopped_by_signal and not _interrupted() and not timed_out and group_problem is None and sel is not None:
                try:
                    drain_end=time.monotonic()+READER_GRACE
                    while sel.get_map():
                        if _interrupted():stopped_by_signal=True;break
                        rem=drain_end-time.monotonic()
                        if rem<=0:
                            drain_ready(0.0)
                            if sel.get_map():pipe_held=True
                            break
                        drain_ready(min(PROBE_POLL,rem))
                    if not pipe_held and not stopped_by_signal:
                        out=b''.join(chunks[stdout_fd]);err=b''.join(chunks[stderr_fd])
                except BaseException as exc:
                    if session is not None:session.record_cleanup_exception(exc)
                    else:raise
            if sel is not None:
                try:sel.close()
                except OSError as exc:
                    msg=f'close selector failed: {type(exc).__name__}: {exc}'
                    close_errors.append(msg)
                    if session is not None:session.record_cleanup(msg)
            if p is not None:
                for stream_name,f in (('stdout',p.stdout),('stderr',p.stderr)):
                    if f is not None:
                        try:f.close()
                        except OSError as exc:
                            msg=f'close probe {stream_name} failed: {type(exc).__name__}: {exc}'
                            close_errors.append(msg)
                            if session is not None:session.record_cleanup(msg)
        # C11: work's own failure (timed_out, group_problem, pipe_held) ranks BEFORE signals recorded during cleanup.
        if timed_out:
            msg=f'{" ".join(argv)} did not exit within {PROBE_TIMEOUT} s'
            if group_problem:msg=f'{msg}; {group_problem}'
            raise MakeFailed(msg)
        if group_owner is not None:rc=group_owner.exit_code
        named=_ended(argv,rc,exited)
        if not stopped_by_signal and group_problem:
            raise MakeFailed(f'{named}: {group_problem}')
        if not stopped_by_signal and pipe_held:
            raise MakeFailed(f'{named}: its stdout or stderr is still open {READER_GRACE} s after every process of the probe '
                             'was reaped (held outside the probe session)')
        if _interrupted():raise _SignalStop()
        if group_problem:raise MakeFailed(f'{named}: {group_problem}')
        if pipe_held:
            raise MakeFailed(f'{named}: its stdout or stderr is still open {READER_GRACE} s after every process of the probe '
                             'was reaped (held outside the probe session)')
    finally:
        if home is not None:
            try:
                hp=_remove_owned_dir(pins.staging_fd,home)
                if hp:
                    home_problem=hp
                    if session is not None:session.record_cleanup(f'E-probe directory not removed: {hp}')
            except BaseException as exc:
                if session is not None:session.record_cleanup_exception(exc)
                else:raise
            finally:
                _close_owned(home.fd,f'E-probe directory {home.name}',session,close_errors)
    if _interrupted():raise _SignalStop()
    if session is None and (home_problem or close_errors):
        parts=([f'E-probe directory not removed: {home_problem}'] if home_problem else [])+close_errors
        raise MakeFailed('; '.join(parts))
    if session is not None and session.cleanup_base_exc is not None:raise _SignalStop()
    if home_problem:raise MakeFailed(f'{_ended(argv,rc,exited)}: E-probe directory not removed: {home_problem}')
    if close_errors and session is None:raise MakeFailed('; '.join(close_errors))
    return {'argv':list(argv),'exit_code':rc,'exit_text':out.decode('utf-8','replace'),
            'stderr':err.decode('utf-8','replace'),'_stdout':out}

def version_line(text: str) -> str|None:
    lines=text.splitlines();line=lines[0].rstrip('\r') if lines else ''
    return line if line and len(line)<=160 else None

def semver(line: str, v_prefix: bool=False) -> str|None:
    for token in line.split():
        if v_prefix and token[:1]=='v' and token[1:2].isdigit():token=token[1:]
        if token[:1].isascii() and token[:1].isdigit():return token
    return None

def _s1b_help(agent: str, sem: str, name: str) -> str|None:
    try:prov=json.loads((ROOT/'tests/fixtures/protocol'/agent/sem/'provenance.json').read_text(encoding='utf-8'))
    except (OSError,ValueError):return None
    entry=(prov.get('help_files') or {}).get(S1B_HELP[agent][name]) or {}
    return entry.get('sha256_after')

def _literals_present(root_fd: int, rel: str, literals: Iterable[str]) -> dict[str,bool]:
    want={l:l.encode() for l in literals};found={l:False for l in want};keep=max(map(len,want.values()))-1;tail=b''
    fd=_open_beneath(root_fd,rel)
    with _Owned(fd,rel):
        while chunk:=os.read(fd,8*CHUNK):
            block=tail+chunk
            for l,b in want.items():found[l]=found[l] or b in block
            tail=block[-keep:] if keep else b''
    return found

def pi_guard(root_fd: int, package_rel: str) -> list[dict]:
    out=[]
    for f in PI_GUARD_FILES:
        try:fd=_open_beneath(root_fd,f'{package_rel}/{f}')
        except OSError:continue
        with _Owned(fd,f'{package_rel}/{f}'):
            if not stat.S_ISREG(_sys_fstat(fd).st_mode):continue
            data=b''
            while chunk:=os.read(fd,CHUNK):data+=chunk
        for i,line in enumerate(data.decode('utf-8',errors='replace').splitlines(),1):
            for name in PI_GUARD_NAMES:
                if name in line:out.append({'file':f'{package_rel}/{f}','line':i,'name':name})
    return out

# ---------------------------------------------------------------- make (decision 2, 制作)

CTIME_TRIALS=50

def _create_probe_file(dir_fd: int, name: str) -> tuple[int,os.stat_result]:
    """Create the ctime probe file O_CREAT|O_EXCL and register 'created, identity unknown' in the statement right
    after create (DC-FLAKE68 A2 / C13 / R-304)."""
    session=_ACTIVE_SESSION
    fd=os.open(name,os.O_RDONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o600,dir_fd=dir_fd)
    label=f'ctime probe file {name}'
    if session is not None:session.created_unknown.add(label)
    try:
        st=_sys_fstat(fd)
        if session is not None:session.created_unknown.discard(label)
        return fd,st
    except BaseException as exc:
        _close_owned(fd,label,session)
        if session is None:
            err=MakeFailed(f'{type(exc).__name__}: {exc}; created entry with unknown identity not removed: {label}')
            raise err from exc
        raise

def _remove_ctime_file(dir_fd: int, name: str, ident: Ident, end: float) -> str|None:
    """Remove the ctime probe file by identity; transient errors are retried until `end`, one deadline for every removal
    of one ctime probe (DC-FLAKE68 D3)."""
    while True:
        try:
            return _remove_entry(dir_fd,name,name,ident,_never,'make created it')
        except OSError as exc:
            if exc.errno in TRANSIENT_ERRNOS and time.monotonic()<end:
                time.sleep(min(CLEANUP_RETRY_BACKOFF,max(0.0,end-time.monotonic())))
                continue
            return f'{name}: {type(exc).__name__}: {exc}'

def ctime_probe(dir_fd: int, prefix: str) -> dict:
    """Whether st_ctime_ns tells changes apart on the filesystem of the pinned directory dir_fd (DC-S2B-FD (4), residual
    (iv)): one file of make's own is changed in place CTIME_TRIALS times (fchmod, each followed by fstat, as make records
    its own changes), then deleted and recreated under its name CTIME_TRIALS times. Counted: a change that leaves
    st_ctime_ns as it was (in_place_equal) and a recreated file whose identity equals the deleted one's
    (recreated_equal); granularity_ns is the smallest step st_ctime_ns took, None when it never moved. The file is made
    O_CREAT|O_EXCL and removed through dir_fd by its identity. Like copy_file, each fchmod goes to its fd only when that
    is the same inode, unchanged since make's last change, and its only link (S2B-R-500, DC-FLAKE68 C13)."""
    session=_ACTIVE_SESSION
    probe={'trials':CTIME_TRIALS,'in_place_equal':0,'recreated_equal':0,'inode_reused':0,'granularity_ns':None}
    name=prefix+''.join(secrets.choice('abcdefghijklmnopqrstuvwxyz0123456789_') for _ in range(8))
    fd,st=_create_probe_file(dir_fd,name);live_ident:Ident|None=_ident(st);steps=[];leftover=None
    end=time.monotonic()+_step_bound()
    try:
        for i in range(CTIME_TRIALS):
            _check(_sys_fstat(fd),live_ident,name,'make created it',file=True)
            _sys_fchmod(fd,0o400 if i%2==0 else 0o600);st2=_sys_fstat(fd);live_ident=_ident(st2)
            probe['in_place_equal']+=st2.st_ctime_ns==st.st_ctime_ns;steps.append(st2.st_ctime_ns-st.st_ctime_ns);st=st2
        for _ in range(CTIME_TRIALS):
            _close_owned(fd,f'ctime probe file {name}',session);fd=-1
            problem=_remove_ctime_file(dir_fd,name,live_ident,end)
            if problem:
                if session is not None:session.record_cleanup(f'ctime probe file not removed: {problem}')
                raise MakeFailed(f'ctime probe file not removed: {problem}')
            live_ident=None
            fd,st2=_create_probe_file(dir_fd,name);live_ident=_ident(st2)
            probe['recreated_equal']+=_ident(st)==live_ident
            probe['inode_reused']+=st.st_ino==st2.st_ino;steps.append(st2.st_ctime_ns-st.st_ctime_ns);st=st2
    finally:
        if fd>=0:
            _close_owned(fd,f'ctime probe file {name}',session);fd=-1
        if live_ident is not None:
            leftover=_remove_ctime_file(dir_fd,name,live_ident,end)
            if leftover and session is not None:
                session.record_cleanup(f'ctime probe file not removed: {leftover}')
    if leftover:raise MakeFailed(f'ctime probe file not removed: {leftover}')
    probe['granularity_ns']=min((d for d in steps if d>0),default=None)
    return probe

def _prepare_root(root: Path, task: str) -> Pins:
    """Pin the snapshot root (checked again by the path of the fd it opened) and its .staging; .locks is made too.
    A root whose filesystem cannot tell a recreated inode apart by st_ctime is refused (residual (iv))."""
    root.mkdir(parents=True,exist_ok=True)
    rfd=os.open(root,os.O_RDONLY|os.O_DIRECTORY|os.O_CLOEXEC);fds=[]
    try:
        problems=root_problems(Path(os.readlink(f'/proc/self/fd/{rfd}')))
        if problems:raise Blocked('; '.join(problems))
        for sub in ('.staging','.locks'):
            try:os.mkdir(sub,0o755,dir_fd=rfd)
            except FileExistsError:pass
            try:fds.append(os.open(sub,OPEN_DIR,dir_fd=rfd))
            except OSError as e:raise MakeFailed(f'{root/sub} is not a directory: {e.strerror or e}') from e
        _release(fds.pop(),f'{root}/.locks')
        probe=ctime_probe(fds[0],f'{task}-{os.getpid()}-ctime-')
        _check_interrupted()
        if probe['in_place_equal'] or probe['recreated_equal']:
            raise Blocked(f'the filesystem of the snapshot root {root} cannot tell a recreated inode apart by st_ctime '
                          f'(ADR-045 decision 2, residual (iv)): {json.dumps(probe,sort_keys=True)}')
        return Pins(root,rfd,root/'.staging',fds[0],probe)
    except BaseException as e:
        for fd in (*fds,rfd):_release(fd,f'snapshot root pin {root}',e)
        raise

def _agent_record(src: Source, entries: dict[str,Entry], lines: list[str]) -> dict:
    mine=[e for e in sorted(entries.values(),key=lambda e:e.rel) if _in_subtree(src.agent,e.rel)]
    launcher_file=src.launcher_relpath if src.link_target is None else os.path.normpath(os.path.join('bin',src.link_target))
    return {'agent':src.agent,'source_launcher':str(src.launcher),'source_paths':[str(p) for p,_ in src.copy],
            'launcher_relpath':src.launcher_relpath,'launcher_sha256':entries[launcher_file].sha256,
            'implementation_relpath':src.implementation_relpath,'implementation_sha256':entries[src.implementation_relpath].sha256,
            'layout':src.layout,
            'files':[{'path':e.rel,'size':e.size,'mode':f'{e.mode:04o}','sha256':e.sha256} for e in mine if e.kind=='file'],
            'symlinks':[{'path':e.rel,'target':e.target} for e in mine if e.kind=='symlink'],
            'tree_sha256':closure_of([e.line for e in mine])}

def _probe_agent(c: Path, pins: Pins, environ, agent: str, task: str) -> dict:
    v=run_probe(c,pins,environ,[f'bin/{agent}','--version'],task);v.pop('_stdout')
    if v['exit_code']!=0:raise MakeFailed(f'{agent} --version exited {v["exit_code"]}: {v["stderr"][-400:]}')
    line=version_line(v['exit_text'])
    if line is None:raise MakeFailed(f'{agent} --version printed no usable version line')
    sem=semver(line)
    if sem is None:raise MakeFailed(f'{agent} --version line {line!r} has no version token')
    helps={}
    for name,args in HELP[agent].items():
        h=run_probe(c,pins,environ,[f'bin/{agent}',*args],task);raw=h.pop('_stdout')
        if h['exit_code']!=0:raise MakeFailed(f'{agent} {" ".join(args)} exited {h["exit_code"]}')
        h['help_text']=h['exit_text'];h['help_sha256']=hashlib.sha256(raw).hexdigest()
        h['s1b_help_sha256']=_s1b_help(agent,sem,name)
        h['matches_s1b']=None if h['s1b_help_sha256'] is None else h['s1b_help_sha256']==h['help_sha256']
        helps[name]=h
    flags_text=helps['exec_help' if agent=='codex' else 'help']['help_text']
    return {'version':v,'version_line':line,'semver':sem,'help':helps,
            'missing_flags':[f for f in REQUIRED[agent] if not flag_supported(flags_text,f)]}

def _staging_scan(staging: Staging, what: str) -> Scan:
    """A scan of the staging copy: only entries make created, each the identity make recorded for it."""
    scan=_scan_dir_fd(staging.fd)
    stray=_unregistered(scan,staging.registered)
    if stray:raise MakeFailed(f'unregistered entries in the staging copy: {", ".join(stray[:10])}')
    if scan.shared:raise MakeFailed(f'hard-linked entries in the staging copy: {", ".join(scan.shared[:10])}')
    changed=_changed(scan,staging.idents)
    if changed:raise MakeFailed(f'{what}: {", ".join(changed[:10])} changed after make created it')
    return scan

def _make_in(staging: Staging, pins: Pins, environ, sources: dict[str,Source], before: dict, task: str, made_at: str) -> dict:
    c=staging.path;cfd=staging.fd
    staging.check_path()
    staging.chmod_root(0o755)  # C' itself ends 0555 like every directory in it (the private mkdtemp mode is 0700)
    for s in sources.values():
        for src,rel in s.copy:_check_interrupted();staging.copy(src,rel)
    _check_interrupted();staging.mkdirs('bin')
    for s in sources.values():
        _check_interrupted()
        if s.link_target is not None:staging.symlink(s.launcher_relpath,s.link_target)
    _check_interrupted()
    # The pre-scan before any mode change: only make's own entries, each its only link and the identity make recorded,
    # get their write bits removed.
    _staging_scan(staging,'pre-scan')
    try:finalize_modes(cfd,staging.registered,staging.idents)
    except _RefreshError as e:staging.refresh_errors.append(str(e));raise
    _check_interrupted()
    scan=_staging_scan(staging,'after the modes')
    if scan.problems:raise MakeFailed('the copy is not a valid snapshot: '+'; '.join(scan.problems[:10]))
    # Neutralisation preconditions are proven on the copies before any copy runs (decision 1, claude ④, pi ②).
    literals=_literals_present(cfd,'bin/claude',SWITCHES)
    if not all(literals.values()):
        raise Blocked(f'the Claude copy lacks {", ".join(k for k,v in literals.items() if not v)}: the updater switches are unproven')
    guard=pi_guard(cfd,sources['pi'].extra['package_rel'])
    if not any(g['name']=='PI_MANAGED_INSTALL_ROOT' for g in guard):
        raise Blocked(f'no PI_MANAGED_INSTALL_ROOT literal in {", ".join(PI_GUARD_FILES)} of the Pi copy')
    staging.check_path()  # the probes exec the copies by path
    probes={a:_probe_agent(c,pins,environ,a,task) for a in AGENTS}
    for a in AGENTS:
        if probes[a]['semver']!=sources[a].version:
            raise MakeFailed(f'the {a} copy reports {probes[a]["semver"]} but its source {sources[a].version_from} says {sources[a].version}')
    nv=run_probe(c,pins,environ,['node/bin/node','--version'],task);nv.pop('_stdout')
    node_line=version_line(nv['exit_text'])
    if nv['exit_code']!=0 or node_line is None:raise MakeFailed(f'node --version exited {nv["exit_code"]}')
    try:after_scan=_staging_scan(staging,'after the probes')
    except MakeFailed as e:raise MakeFailed(f'a probe changed the copy: {e}') from e
    if after_scan.lines!=scan.lines:
        raise MakeFailed('a probe changed the copy: '+'; '.join(_differences(after_scan.lines,scan.lines)[:10]))
    after=observe(environ)
    if after!=before:raise MakeFailed('the user installation changed while make ran')
    lines=scan.lines;closure=closure_of(lines);entries={e.rel:e for e in scan.entries}
    snapshot_id=_id_for(made_at,closure);target=pins.root_path/snapshot_id
    try:
        os.stat(snapshot_id,dir_fd=pins.root_fd,follow_symlinks=False)
        raise MakeFailed(f'{target} already exists')
    except FileNotFoundError:pass
    _,removed=eprobe_env(environ,Path('/'),c)
    reg={'snapshot_id':snapshot_id,'made_at':made_at,'maker':{'tool':TOOL,'tool_sha256':tool_sha256()},
         'agents':{a:{**_agent_record(sources[a],entries,lines),'version_line':probes[a]['version_line'],'semver':probes[a]['semver']} for a in AGENTS},
         'node':{'version':node_line.strip(),'version_line':node_line,'semver':semver(node_line,v_prefix=True),
                 'sha256':entries['node/bin/node'].sha256,'relpath':'node/bin/node','source_path':str(sources['node'].real),
                 'exit_code':nv['exit_code'],'tree_sha256':_agent_record(sources['node'],entries,lines)['tree_sha256']},
         'closure_sha256':closure,'manifest':lines,
         'env_removed':removed,
         'env_set':{**ENV_SET,**{k:'<E-probe empty directory>' for k in ISOLATED},'PATH':"<C'>/bin:<C'>/node/bin:<inherited PATH>"},
         'probes':probes,'pi_guard':guard,'claude_switch_literals':literals,'root_filesystem':{'ctime_probe':pins.ctime_probe},
         'user_install_observed':{'before':before,'after':after}}
    root_mode=stat.S_IMODE(_sys_fstat(cfd).st_mode)
    staging.chmod_root(root_mode|stat.S_IWUSR)  # snapshot.json, then rename (a moved directory updates its '..')
    staging.create_registration((json.dumps(reg,ensure_ascii=False,indent=1)+'\n').encode('utf-8'))
    _check_interrupted()
    # Signals are blocked by _masked_entry, so rename + final root fchmod complete atomically (S2B-R-104).
    staging.place(snapshot_id)
    staging.chmod_root(root_mode);os.fsync(cfd)
    _check_interrupted()
    for fd in (pins.root_fd,pins.staging_fd):os.fsync(fd)
    real=os.path.join(os.path.realpath(pins.root_path),snapshot_id)
    # S2B-R-400: the name now in the root, opened through the pinned root fd, is the directory make holds; another one
    # moved there by a swap after place's check is reported and left as it is.
    try:pfd=os.open(snapshot_id,OPEN_DIR,dir_fd=pins.root_fd)
    except OSError as e:raise MakeFailed(f'{target} is not the directory make created: {e.strerror or e}') from e
    with _Owned(pfd,f'snapshot {snapshot_id}'):
        if _ident(_sys_fstat(pfd))!=_ident(_sys_fstat(cfd)):raise MakeFailed(f'{target} is not the directory make created: it is left as it is')
        v,_=_verify_open(pfd,snapshot_id,real)
    if v['result']!='OK':raise MakeFailed(f'made {target} but verify says {v["result"]}: {v["detail"]}')
    return {'status':'OK','snapshot_id':snapshot_id,'path':real,'closure_sha256':closure,
            'snapshot_json_sha256':v['snapshot_json_sha256']}

def _unregistered(scan: Scan, registered: set[str]) -> list[str]:
    """Entries in a staging scan that make did not create, snapshot.json included."""
    return sorted(scan.rels-registered|({SNAPSHOT_JSON} if scan.registration is not None and SNAPSHOT_JSON not in registered else set()))

def cleanup_staging(pins: Pins, staging: Staging) -> str|None:
    """Remove make's own staging directory through the pinned .staging fd with the delete protocol: the entry there
    must be the directory make pinned; a pre-scan against the in-process record first -- an unregistered entry
    (snapshot.json included), a created-but-unknown-identity entry (A2), a file with another link, or an entry that is
    not the identity make recorded stops everything before any change, and so does an entry whose identity is unknown since
    a refresh failed (R-453). One STEP_RETRY_BOUND deadline for its retries and refreshes, progress kept on
    `staging.idents` (DC-FLAKE68 A4, C5, C6, D3)."""
    if staging.cleanup_removed:return None
    if staging.created_unknown:
        return f'unregistered entries (identity unknown) left in {staging.path}: {", ".join(sorted(staging.created_unknown)[:10])}'
    if staging.refresh_errors:
        return f'{staging.path} left: {"; ".join(staging.refresh_errors)}'
    deadline=time.monotonic()+_step_bound()
    while True:
        try:
            try:efd=os.open(staging.name,OPEN_ENTRY,dir_fd=pins.staging_fd)
            except FileNotFoundError:return f'{staging.path} is not the directory make created: not removed'
            try:est=_sys_fstat(efd)
            finally:_close_owned(efd,f'staging entry {staging.name}',_ACTIVE_SESSION)
            if _ident(est)!=_ident(_sys_fstat(staging.fd)):return f'{staging.path} is not the directory make created: not removed'
            def prescan(cfd):
                if _ident(_sys_fstat(cfd))!=_ident(_sys_fstat(staging.fd)):return f'{staging.path} is not the directory make created: not removed',None
                try:scan=_scan_dir_fd(cfd)
                except OSError as e:
                    if e.errno in TRANSIENT_ERRNOS:raise
                    return f'{staging.path}: pre-scan: {e}',None
                stray=_unregistered(scan,staging.registered)
                if stray:return f'unregistered entries left in {staging.path}: {", ".join(stray[:10])}',None
                if scan.shared:return f'hard-linked entries left in {staging.path}: {", ".join(scan.shared[:10])}',None
                changed=_changed(scan,staging.idents)
                if changed:return f'{changed[0]} changed after make created it (left in {staging.path})',None
                return None,scan
            with _until(deadline):
                _,problem=_remove_registered(pins.staging_fd,staging.name,staging.registered,prescan,
                                             owner_idents=staging.idents,propagate_transient=True)
            if problem is None:staging.cleanup_removed=True;return None
            return problem if staging.name in problem else f'{staging.path}: {problem}'
        except _RefreshError as e:
            return f'{staging.path}: {e}'
        except OSError as e:
            if e.errno in TRANSIENT_ERRNOS and time.monotonic()<deadline:
                time.sleep(min(CLEANUP_RETRY_BACKOFF,max(0.0,deadline-time.monotonic())))
                continue
            return f'{staging.path}: {e}'

def make(root: Path, environ: Mapping[str,str], task: str='agent-snapshot', now: str|None=None) -> dict:
    """One call makes the whole snapshot of the three agents and Node; failure or a signal removes the staging
    directory it made, through the pinned fds. Termination signals are blocked from entry to exit (DC-FLAKE68 A1-A5, C1-C13).
    Worst case from a failure or a signal to the end: run_probe 23 s + staging removal 2 s + handler restore 2 s = 27 s
    (each step's deadline bounds its retries; what the file system needs to remove the copy comes on top)."""
    if not TASK.match(task):raise ValueError(f'task identifier {task!r} is not a plain name ({TASK.pattern})')
    root=Path(root)
    with _masked_entry() as session:
        _check_interrupted()
        problems=root_problems(root)
        if problems:raise Blocked('; '.join(problems))
        made_at=(datetime.fromisoformat(now) if now else datetime.now(timezone.utc))
        made_at=(made_at if made_at.tzinfo else made_at.replace(tzinfo=timezone.utc)).astimezone(timezone.utc).isoformat()
        pins=_prepare_root(root,task)
        try:
            _check_interrupted()
            sources=resolve_all(environ);before=observe(environ)
            _check_interrupted()
            staging=None
            try:
                staging=Staging(pins,_mkdtemp_at(pins.staging_fd,f'{task}-{os.getpid()}-',kind='staging directory',parent_path=pins.staging_path))
                _check_interrupted()
                return _make_in(staging,pins,environ,sources,before,task,made_at)
            finally:
                if staging is not None:
                    try:
                        if not staging.placed:
                            problem=cleanup_staging(pins,staging)
                            if problem:session.record_cleanup(f'staging cleanup stopped: {problem}')
                    except BaseException as exc:
                        session.record_cleanup_exception(exc)
                    finally:staging.close()
        finally:pins.close()

# ---------------------------------------------------------------- probe of a registered copy (S2-b items 10, 12)

@contextlib.contextmanager
def _use_lock(c: Path):
    """LOCK_SH on <root>/.locks/<snapshot_id>.lock, taken before the pre-verify and released after the post-verify of
    a run on the copy (decision 2 ③; S2B2-R-104): delete's LOCK_EX|LOCK_NB is refused meanwhile, and a delete holding
    it blocks the run. The lock is opened as delete opens it, O_CLOEXEC, so no probe inherits it; nothing is created
    outside an existing .locks of the snapshot's parent. That parent is the kernel's resolution of the path's directory
    part (realpath, never a lexical fold of '..' first: S2B2-R-300), yielded so the caller refuses a verified snapshot
    that is not its child."""
    raw=str(c).rstrip('/') or '/';name=os.path.basename(raw)
    if not NAME.match(name):raise Blocked(f'agent snapshot {c}: {name!r} is not a snap-<yyyymmdd>-<12 hex> name')
    root=os.path.realpath(os.path.dirname(raw) or '.')
    try:dfd=os.open(os.path.join(root,'.locks'),OPEN_DIR)
    except OSError as e:raise Blocked(f'agent snapshot {c}: {root}/.locks: {e.strerror or e} (not a snapshot root)') from e
    try:lfd=os.open(name+'.lock',os.O_CREAT|os.O_RDONLY|os.O_NOFOLLOW|os.O_CLOEXEC|os.O_NONBLOCK,0o644,dir_fd=dfd)
    except OSError as e:raise Blocked(f'agent snapshot {c}: .locks/{name}.lock: {e.strerror or e}') from e
    finally:_close_owned(dfd,f'.locks dir {root}',_ACTIVE_SESSION)
    try:
        if not stat.S_ISREG(_sys_fstat(lfd).st_mode):raise Blocked(f'agent snapshot {c}: .locks/{name}.lock is not a regular file')
        try:fcntl.flock(lfd,fcntl.LOCK_SH|fcntl.LOCK_NB)
        except BlockingIOError:raise Blocked(f'agent snapshot {c}: .locks/{name}.lock is held exclusively (a delete is running)') from None
        yield root
    finally:_close_owned(lfd,f'.locks/{name}.lock',_ACTIVE_SESSION)

def _verified(c: Path, root: str) -> tuple[dict,dict]:
    """verify OK of the snapshot that is a child of the locked root (S2B2-R-300), else BLOCKED."""
    res,reg=verify_registration(c)
    if res['result']!='OK' or reg is None:raise Blocked(f'agent snapshot {c}: verify {res["result"]}: {res["detail"]}')
    if os.path.dirname(res['path'])!=root:
        raise Blocked(f'agent snapshot {c}: verify opened {res["path"]}, not a child of the locked root {root}')
    return res,reg

def _unchanged(res: dict) -> None:
    again=verify(Path(res['path']))
    if again['result']!='OK' or any(again[k]!=res[k] for k in ('snapshot_id','closure_sha256','snapshot_json_sha256')):
        raise MakeFailed(f'agent snapshot {res["path"]} changed while it was probed: verify {again["result"]}: {again["detail"]}')

def probe_environment(environ: Mapping[str,str]) -> dict:
    """The E-probe environment of a probe by names only: what is set, isolated into the empty directory and removed."""
    _,removed=eprobe_env(environ,Path('.'),Path('.'))
    return {'set':dict(ENV_SET),'isolated':list(ISOLATED),'isolated_to':"a fresh empty directory under <root>/.staging, removed after",
            'removed':removed,'path':"<C'>/bin:<C'>/node/bin"+(f':{environ["PATH"]}' if environ.get('PATH') else '')}

def probe_copy(c: Path, agent: str, args: list[str], environ: Mapping[str,str], task: str='agent-snapshot-probe') -> tuple[dict,bytes]:
    """One registered copy run as `<C'>/<launcher_relpath> <args>` in the E-probe environment; its record and stdout."""
    if not TASK.match(task):raise ValueError(f'task identifier {task!r} is not a plain name ({TASK.pattern})')
    with _masked_entry():
        _check_interrupted()
        with _use_lock(Path(c)) as root:
            res,reg=_verified(Path(c),root);c=Path(res['path']);a=reg['agents'][agent]
            pins=_prepare_root(c.parent,task)
            try:r=run_probe(c,pins,environ,[a['launcher_relpath'],*args],task)
            finally:pins.close()
            _unchanged(res)
    raw=r.pop('_stdout')
    return ({'snapshot':{k:res[k] for k in ('path','snapshot_id','closure_sha256','snapshot_json_sha256')},'agent':agent,
             'version_line':a['version_line'],'semver':a['semver'],
             **{k:a[k] for k in ('launcher_relpath','launcher_sha256','implementation_relpath','implementation_sha256')},
             'argv':[f"<C'>/{a['launcher_relpath']}",*args],'exit_code':r['exit_code'],'stdout_sha256':hashlib.sha256(raw).hexdigest(),
             'stderr':r['stderr'],'environment':probe_environment(environ),'recorded_at':utcnow(),
             'maker':{'tool':TOOL,'tool_sha256':tool_sha256()}},raw)

def write_probe_fixture(out: Path, record: dict, raw: bytes) -> None:
    """The probe's stdout as `out` (byte-exact) and `provenance.json` beside it; neither may exist yet."""
    out.parent.mkdir(parents=True,exist_ok=True)
    prov=out.parent/'provenance.json'
    for path in (out,prov):
        if os.path.lexists(path):raise FileExistsError(errno.EEXIST,'a recorded fixture is never overwritten',str(path))
    with open(out,'xb') as f:f.write(raw)
    data={'source':'recorded','recorded':True,'file':out.name,'sha256':hashlib.sha256(raw).hexdigest(),
          'stands_for':[record['agent'],*record['argv'][1:]],'recorder':f'{TOOL} probe (E-probe environment, ADR-045 decision 2)',**record}
    with open(prov,'x',encoding='utf-8') as f:f.write(json.dumps(data,ensure_ascii=False,indent=2)+'\n')

# ---------------------------------------------------------------- offline exe/maps observation (decision 1, S2-b)

SYSTEM_ROOTS=('/usr','/bin','/sbin','/lib','/lib32','/lib64','/libx32','/etc/alternatives')
CLASS_VERDICT={'K1':None,'K0':'exe_unclassified','K3':'agent_snapshot_escape','K4a':None,'K2':None,'K4b':'exe_unclassified'}
OBSERVE_TIMEOUT=60
DELETED=' (deleted)'

def _within(path: str, root: str) -> bool:
    root=root.rstrip('/') or '/'
    return path==root or path.startswith(root+'/')

@dataclass
class Classes:
    """Decision 1's class table, applied top-down, first hit (S2D-R-357/402/456): K1 the snapshot, K0 what the check
    made (E-probe directories, $XDG_CACHE_HOME/hoh-live, evidence), K3 the user's agent installations, K4a the user's
    agent configuration, K2 the system, K4b anything else. user_home is the account's home from the password database,
    never the probe's HOME."""
    snapshot: str
    check_own: list[str]
    user_home: str
    xdg_config: str
    xdg_cache: str
    def __post_init__(self) -> None:
        h=self.user_home.rstrip('/')
        self.k3=[f'{h}/.local/share/claude',f'{h}/.nvm',f'{h}/.local/share/pi-node',f'{h}/.pi/agent/install',f'{h}/.pi/agent/bin',f'{h}/.local/bin']
        self.k4a=[f'{h}/.pi/agent',f'{h}/.claude',f'{h}/.codex',self.xdg_config,self.xdg_cache]
        self.k0=[*self.check_own,f'{self.xdg_cache.rstrip("/")}/hoh-live']
    def of(self, path: str) -> str:
        path=path[:-len(DELETED)] if path.endswith(DELETED) else path
        for cls,roots in (('K1',[self.snapshot]),('K0',self.k0),('K3',self.k3),('K4a',self.k4a),('K2',list(SYSTEM_ROOTS))):
            if any(_within(path,r) for r in roots):return cls
        return 'K4b'

def classes_for(c: Path, check_own: list[str], environ: Mapping[str,str], user_home: str|None=None) -> Classes:
    import pwd
    home=os.path.realpath(user_home or pwd.getpwuid(os.getuid()).pw_dir)
    cfg=environ.get('XDG_CONFIG_HOME') or f'{home}/.config';cache=environ.get('XDG_CACHE_HOME') or f'{home}/.cache'
    return Classes(str(c),[os.path.realpath(p) for p in check_own],home,os.path.realpath(cfg),os.path.realpath(cache))

# ptrace(2) stops at each exec and exit of the probe and every descendant (PTRACE_O_TRACEEXEC/EXIT, followed through
# fork, vfork and clone): /proc/<pid>/exe, cmdline and the executable mappings are sampled at every exec, exit, fork and
# clone stop (at the exit stop the address space is still there), so no image or mapping of a traced process escapes
# the sampling however short-lived it is. A descendant made with CLONE_UNTRACED (or by such a process) is not traced
# and gets no stop: the /proc scans -- after SCAN_EVERY s without a stop, and before the call returns -- find it among
# the probe's processes (this process is a child subreaper meanwhile, so an orphan stays below it); it fails the probe
# (untraced_descendant, with the executables seen at the scans) and is SIGKILLed. One that is made and has ended
# between two scans while its parent lives is not seen, and nothing it ran is sampled (S2B2-R-350; ADR-045 residual).
# EXITKILL ends the tracees should this process die, PR_SET_PDEATHSIG the probe before its options are set.
PTRACE_TRACEME,PTRACE_CONT,PTRACE_SETOPTIONS,PTRACE_GETEVENTMSG=0,7,0x4200,0x4201
PTRACE_OPTIONS=0x2|0x4|0x8|0x10|0x40|0x100000  # TRACEFORK TRACEVFORK TRACECLONE TRACEEXEC TRACEEXIT EXITKILL
EVENT_FORK,EVENT_VFORK,EVENT_CLONE,EVENT_EXEC,EVENT_EXIT=1,2,3,4,6
EVENT_NAMES={EVENT_FORK:'fork',EVENT_VFORK:'vfork',EVENT_CLONE:'clone',EVENT_EXEC:'exec',EVENT_EXIT:'exit'}
PR_SET_PDEATHSIG,PR_SET_CHILD_SUBREAPER,PR_GET_CHILD_SUBREAPER=1,36,37
PF_IO_WORKER=0x10   # task flag of an io_uring worker: a kernel-made thread that runs no image, never traced
WALL=0x40000000
OUTLIVE=5           # s a descendant may outlive the probe's root
SCAN_EVERY=0.05     # s without a stop between two /proc scans for a tracee no event named
REAP_TIMEOUT=10     # s for every tracee to be reaped after the SIGKILL
READER_GRACE=5      # s the stdout and stderr readers get, together, once every process of the probe is reaped
_LIBC=None

def _libc():
    global _LIBC
    if _LIBC is None:
        import ctypes
        lib=ctypes.CDLL(None,use_errno=True)
        lib.ptrace.argtypes=[ctypes.c_long,ctypes.c_long,ctypes.c_void_p,ctypes.c_void_p];lib.ptrace.restype=ctypes.c_long
        lib.prctl.argtypes=[ctypes.c_int,ctypes.c_ulong,ctypes.c_ulong,ctypes.c_ulong,ctypes.c_ulong];lib.prctl.restype=ctypes.c_int
        _LIBC=lib
    return _LIBC

def _ptrace(req: int, pid: int, data: int=0) -> int:
    import ctypes
    out=ctypes.c_ulong(0)
    if req==PTRACE_GETEVENTMSG:data=ctypes.addressof(out)  # the message is stored at *data
    if _libc().ptrace(req,pid,None,ctypes.c_void_p(data))==-1:
        e=ctypes.get_errno();raise OSError(e,os.strerror(e))
    return out.value

def _traceme(parent: int) -> None:
    """In the forked child before exec (libc loaded by the parent): reset termination dispositions and signal mask
    (DC-FLAKE68 A1), SIGKILLed when the thread that started it ends (a parent already gone ends it here), then traced
    by that thread (the exec then stops with SIGTRAP)."""
    _child_setup()
    if _LIBC.prctl(PR_SET_PDEATHSIG,int(signal.SIGKILL),0,0,0)!=0 or os.getppid()!=parent:os._exit(126)
    if _LIBC.ptrace(PTRACE_TRACEME,0,None,None)==-1:os._exit(126)

def _status(path: str) -> dict[str,str]|None:
    try:
        data=_sys_proc_read(path)
        return {k:v.strip() for k,_,v in (l.decode('utf-8','replace').partition(':') for l in data.splitlines())}
    except OSError:return None

def _tracer_of(tid: int) -> int|None:
    st=_status(f'/proc/{tid}/status')
    try:return int(st['TracerPid']) if st else None
    except (KeyError,ValueError):return None

def _stat(path: str) -> dict|None:
    """One read of /proc/<pid>/stat or /proc/<pid>/task/<tid>/stat (_parse_stat); None when it is gone or unreadable."""
    try:return _parse_stat(_sys_proc_read(path),int(path.split('/')[-2]))
    except (OSError,ValueError):return None

def _processes() -> dict[int,dict]:
    """One pass over /proc: each process's stat and, per task, its TracerPid (S2B2-R-102, -350, DC-FLAKE68 C2).
    Any non-ENOENT/ESRCH error on one process is in _SCAN_FAULTS; an error of the listing itself is raised."""
    out={}
    for pid in _sys_proc_listdir('/proc'):
        if not pid.isdigit():continue
        ipid=int(pid)
        try:st=_read_proc_stat(ipid)
        except OSError as exc:
            _SCAN_FAULTS.add('stat',exc,ipid);continue
        if st is None:continue
        try:tids=_sys_proc_listdir(f'/proc/{pid}/task')
        except (FileNotFoundError,ProcessLookupError):continue
        except OSError as exc:
            _SCAN_FAULTS.add('task listing',exc,ipid);continue
        tasks={}
        for tid in tids:
            if not tid.isdigit():continue
            try:
                raw=_sys_proc_read(f'/proc/{pid}/task/{tid}/status')
                s={k:v.strip() for k,_,v in (l.decode('utf-8','replace').partition(':') for l in raw.splitlines())}
                tasks[int(tid)]=s.get('TracerPid')
            except (FileNotFoundError,ProcessLookupError):continue
            except OSError as exc:_SCAN_FAULTS.add('task status',exc,ipid)
        out[ipid]=st|{'tasks':tasks}
    return out

def _io_worker(pid: int, tid: int) -> bool:
    st=_stat(f'/proc/{pid}/task/{tid}/stat')
    return st is not None and bool(st['flags']&PF_IO_WORKER)

def _exe(pid: int) -> str|None:
    try:return os.readlink(f'/proc/{pid}/exe')
    except OSError:return None

def _argv(pid: int) -> list[str]:
    try:
        return [a.decode('utf-8','replace') for a in _sys_proc_read(f'/proc/{pid}/cmdline').split(b'\0')[:-1]]
    except OSError:return []

def _child_subreaper(on: bool) -> bool:
    """PR_SET_CHILD_SUBREAPER of this process set to `on`; the setting before is returned."""
    import ctypes
    was=ctypes.c_int(0)
    _sys_prctl(PR_GET_CHILD_SUBREAPER,ctypes.addressof(was),0,0,0)
    _sys_prctl(PR_SET_CHILD_SUBREAPER,int(on),0,0,0)
    return bool(was.value)

def _restore_subreaper(was: bool) -> str|None:
    """Restore PR_SET_CHILD_SUBREAPER with its own STEP_RETRY_BOUND transient-error retry window (DC-FLAKE68 C5, C6 / R-355)."""
    deadline=time.monotonic()+_step_bound()
    while True:
        try:
            _child_subreaper(was)
            return None
        except OSError as exc:
            if exc.errno in TRANSIENT_ERRNOS and time.monotonic()<deadline:
                time.sleep(min(CLEANUP_RETRY_BACKOFF,max(0.0,deadline-time.monotonic())))
                continue
            return f'subreaper restore failed: {type(exc).__name__}: {exc}'

def _task_state(tid: int) -> dict:
    """What /proc shows of one task: the timeout diagnosis (S2B2-R-102)."""
    st=_status(f'/proc/{tid}/status') or {}
    def first(name: str) -> str|None:
        try:return Path(f'/proc/{tid}/{name}').read_text().split()[0]
        except (OSError,IndexError):return None
    return {'tid':tid,'tgid':st.get('Tgid'),'name':st.get('Name'),'state':st.get('State'),'tracer':st.get('TracerPid'),
            'wchan':first('wchan'),'syscall':first('syscall')}

def _signame(sig: int) -> str:
    try:return signal.Signals(sig).name
    except ValueError:return f'signal {sig}'

class _Trace:
    """The tracees of one observed probe, from the root's exec stop until the last one is reaped (S2B2-R-101, -102;
    DC-FLAKE68 C1-C7, D1-D4). The root's state, exit status, step deadlines and errors are those of `owner`, the same
    owner a probe leader has (_Root). `created` is when the probe was made: OBSERVE_TIMEOUT counts from there, over the
    first stop and the run together."""
    def __init__(self, p: subprocess.Popen, take: Callable[[int],None], *, expect_running: bool=False, created: float|None=None):
        self.created=time.monotonic() if created is None else created
        self.p=p;self.root=p.pid;self.take=take;self.tracer=threading.get_native_id();self.observer=os.getpid()
        self.live={self.root};self.started={self.root};self.found:set[int]=set();self.last:dict[int,str]={}
        self.stops=0;self.scanned=0.0
        self.owner=_Root(p,'observe root',expect_running=expect_running)
        self.seen=_Faults()  # errors of the round that runs
        self.waited:dict[int,int|None]={};self.untraced:dict[int,dict]={};self.left:dict[int,dict]={}
    @property
    def root_state(self) -> str:
        return self.owner.state
    @property
    def pre_reap_drained(self) -> bool:
        return self.owner.pre_reap_drained
    @property
    def root_reaped(self) -> bool:
        return self.owner.state==LEADER_REAPED
    @root_reaped.setter
    def root_reaped(self, value: bool) -> None:
        self.owner.state=LEADER_REAPED if value else LEADER_RUNNING
    def _keep(self) -> None:
        """The permanent errors of the round stay with the owner whatever comes later (D4)."""
        self.owner.faults.take(self.seen)
    def _gone(self, tid: int, status: int) -> None:
        try:st=_read_proc_stat(tid)
        except OSError:st=None
        self.waited[tid]=st['start'] if st else None  # a zombie its parent has not reaped
        self.live.discard(tid);self.last[tid]=f'exited ({os.waitstatus_to_exitcode(status)})'
        if tid==self.root:self.owner.reaped_with(status)
    def _wait(self, tid: int) -> int|None:
        """One consuming wait for a tracee, its error kept in `seen`. ECHILD: no longer this thread's, never signalled by
        number again; for the root that is LOST at once (D2)."""
        try:
            if tid==self.root and self.owner.unreaped and self.p.returncode is not None:raise ChildProcessError(errno.ECHILD,'Popen.returncode set outside agent_snapshot')
            status,err=_consume(tid,WALL)
        except ChildProcessError as exc:
            self.live.discard(tid);self.last[tid]='not waitable (ECHILD)'
            if tid==self.root and self.owner.unreaped:self.owner.lose(f'waitpid ECHILD ({exc})')
            return None
        if err is not None:self.seen.add('waitpid',err,tid)
        return status
    def begin(self, argv: list[str]) -> None:
        """The root's exec stop: options set (EXITKILL from here on), the copy's image sampled, then it runs."""
        while True:
            self.seen.clear();status=self._wait(self.root);self._keep();now=time.monotonic()
            if self.root_state==LEADER_LOST:raise MakeFailed(f'{" ".join(argv)}: no exec stop: the observe root was lost')
            if status is not None:break
            if self.seen.permanent():raise MakeFailed(f'{" ".join(argv)}: no exec stop: {"; ".join(self.seen.texts())}')
            if _interrupted():return
            if now>self.created+OBSERVE_TIMEOUT:raise MakeFailed(f'{" ".join(argv)}: did not exit within {OBSERVE_TIMEOUT} s: no exec stop')
            time.sleep(0.0005)
        if not os.WIFSTOPPED(status):
            self._gone(self.root,status);raise MakeFailed(f'{" ".join(argv)}: no exec stop ({status})')
        _ptrace(PTRACE_SETOPTIONS,self.root,PTRACE_OPTIONS);self.take(self.root);self.last[self.root]='exec (traceme)'
        _ptrace(PTRACE_CONT,self.root,0)
    def poll(self, reaping: bool=False, *, skip_root: bool=False) -> bool:
        """Wait (WNOHANG) once for each live tracee: an exit is recorded, a stop handled and continued (when reaping:
        nothing sampled, nothing delivered). True when any tracee reported."""
        got=False
        for tid in sorted(self.live):
            if skip_root and tid==self.root:continue
            status=self._wait(tid)
            if status is None:continue
            got=True
            if os.WIFEXITED(status) or os.WIFSIGNALED(status):self._gone(tid,status);continue
            if not os.WIFSTOPPED(status):continue
            self.stops+=1;sig=os.WSTOPSIG(status);event=(status>>16)&0xff;inject=0
            if sig==signal.SIGTRAP and event:
                what=EVENT_NAMES.get(event,f'event {event}')
                if not reaping:self.take(tid)
                if event in (EVENT_FORK,EVENT_VFORK,EVENT_CLONE):
                    try:new=_ptrace(PTRACE_GETEVENTMSG,tid)
                    except OSError as e:new=None;what+=f' (new tid unread: {e.strerror})'
                    if new is not None and new>0 and _tracer_of(new)==self.tracer:self.live.add(new);what+=f' -> {new}'
                    elif new is not None:what+=f' (message {new} is not a tracee)'
            elif sig==signal.SIGSTOP and tid not in self.started:
                self.started.add(tid);what='attach SIGSTOP (withheld)'
            else:
                inject=0 if reaping else sig;what=f'{_signame(sig)} ({"withheld" if reaping else "delivered"})'
            self.last[tid]=what
            try:_ptrace(PTRACE_CONT,tid,inject)
            except OSError:pass  # SIGKILLed between the stop and the restart: its exit is waited for next
        return got
    def scan(self) -> set[int]:
        """Tracees /proc names that no fork/clone stop did (they join `live`); the probe's processes (`left`) and among
        them the untraced ones, pinned. What could not be read goes to `seen`."""
        _SCAN_FAULTS.clear();procs=_processes();self.seen.take(_SCAN_FAULTS,transient=True)
        self.scanned=time.monotonic();me=str(self.tracer)
        new={tid for p in procs.values() for tid,tracer in p['tasks'].items() if tracer==me}-self.live
        for tid in new:self.last.setdefault(tid,'named by /proc only')
        self.live|=new;self.found|=new
        tgid={tid:pid for pid,p in procs.items() for tid in p['tasks']}
        mine=set();todo=[tgid[tid] for tid in self.live if tid in tgid];started=self.owner.start
        todo+=[pid for pid,p in procs.items() if p['ppid']==self.observer and pid!=self.root and started is not None
               and p['start']>=started]  # orphans of the probe
        if self.owner.unreaped:todo+=[pid for pid,p in procs.items() if p['sid']==self.root]
        children:dict[int,list[int]]={}
        for pid,p in procs.items():children.setdefault(p['ppid'],[]).append(pid)
        while todo:
            pid=todo.pop()
            if pid not in mine and pid in procs:mine.add(pid);todo+=children.get(pid,[])
        self.left={}
        for pid in sorted(mine):
            p=procs[pid];waited=p['state']=='Z' and pid in self.waited and self.waited[pid]==p['start']
            if waited and p['ppid']!=self.observer:continue  # a tracee whose exit this thread took: its parent's zombie
            self.left[pid]=p
            if pid in self.untraced:self._seen(pid)
            elif not waited and any(tr!=me and not _io_worker(pid,tid) for tid,tr in p['tasks'].items()):self._pin(pid,p)
        return new
    def _listed(self) -> set[int]|None:
        """scan(), an error of the /proc listing itself kept in `seen` as _round keeps it (C2, FL68-R-500): None then, a
        scan that named nothing and proves nothing; a transient error is listed again by the next pass."""
        try:return self.scan()
        except OSError as exc:self.seen.add('/proc listing',exc);return None
    def _stat_of(self, pid: int) -> dict|None:
        """The process's stat, or None when it is gone or unreadable (then in `seen`)."""
        try:return _read_proc_stat(pid)
        except OSError as exc:self.seen.add('stat',exc,pid);return None
    def _pin(self, pid: int, p: dict) -> None:
        """Record an untraced process with a pidfd on it; without a pidfd (an error other than ESRCH) it is still a
        failure, never signalled by its own number, and finish() tries to pin it again and reports it left."""
        fd=None;why=None
        try:fd=_sys_pidfd_open(pid)
        except (FileNotFoundError,ProcessLookupError):return  # gone since the scan read it
        except OSError as e:
            why=f'pidfd_open: {e.strerror or e}';self.seen.add('pidfd_open',e,pid)
        exe=_exe(pid);argv=_argv(pid);again=self._stat_of(pid)
        if again is None or again['start']!=p['start']:  # not the process the scan read
            if fd is not None:_release(fd,f'untraced pidfd({pid})')
            return
        self.untraced[pid]={'pid':pid,'ppid':p['ppid'],'start':p['start'],'exes':[exe] if exe else [],'argv':argv,'fd':fd}
        self.last[pid]='untraced: no tracee of this thread'+(f' ({why}: not signalled)' if why else '')
    def _seen(self, pid: int) -> None:
        u=self.untraced[pid];exe=_exe(pid);again=self._stat_of(pid)
        if exe and exe not in u['exes'] and again is not None and again['start']==u['start']:u['exes'].append(exe)
    def _running(self) -> list[int]:
        """Untraced processes still present (same start time or unreadable, regardless of leader-thread state: C1)."""
        out=[]
        for pid,u in self.untraced.items():
            try:st=_read_proc_stat(pid)
            except OSError as exc:self.seen.add('stat',exc,pid);out.append(pid);continue
            if st is not None and st['start']==u['start']:out.append(pid)
        return out
    def _signal_untraced(self) -> None:
        """SIGKILL every untraced process through its pidfd with C1's whole verification (_kill_pinned, R-410); one whose
        pin failed is pinned now, so a transient error does not leave it unsignalled."""
        for pid,u in list(self.untraced.items()):
            if u['fd'] is None:
                try:u['fd']=_sys_pidfd_open(pid)
                except OSError as exc:
                    if exc.errno not in (errno.ENOENT,errno.ESRCH):self.seen.add('pidfd_open',exc,pid)
                    continue
            err=_kill_pinned(u['fd'],pid,lambda st:st['start']==u['start'])
            if err is not None:self.seen.add(getattr(err,'op','kill'),err,pid)
    def _reap_orphans(self) -> None:
        """Wait (WNOHANG) for each of the probe's processes that is this process's child and no tracee: an orphan."""
        for pid,p in self.left.items():
            if p['ppid']==self.observer and pid!=self.root and pid not in self.live:_reap_other(pid,self.seen)
    def diagnosis(self) -> str:
        return json.dumps([_task_state(tid)|{'last_stop':self.last.get(tid),'named_by':'proc' if tid in self.found else 'event'}
                           for tid in sorted(self.live)]+
                          [_task_state(pid)|{'untraced':True,'exes':self.untraced[pid]['exes'],'last_stop':self.last.get(pid)}
                           for pid in self._running()],sort_keys=True)
    def report(self) -> list[dict]:
        return [{k:u[k] for k in ('pid','ppid','exes','argv')} for _,u in sorted(self.untraced.items())]
    def close(self) -> None:
        for pid,u in self.untraced.items():
            if u['fd'] is not None:
                fd=u['fd'];u['fd']=None
                _close_owned(fd,f'untraced pidfd({pid})',_ACTIVE_SESSION)
    def run(self, argv: list[str], interrupted: Callable[[],bool]=lambda:False,
            drain: Callable[[float],None]|None=None) -> None:
        """Until every tracee has exited and /proc names no other; a timeout fails with each tracee's state. The clock is
        read after the work, so an end that comes later than the deadline is refused (D3). A permanent error fails at
        once, as a root that was lost does, but for one: a refused pidfd_open hides nothing, its process is known. The
        run has failed then, but goes on until its root has ended by itself. To stop there would have finish() end the
        group of a root that still runs, and with it the process nothing pins, or leave and name that process when the
        root was gone already: the outcome would hang on when the scan came (FL68-F4-LEAD-2). A kept error fails the run
        whatever ends it, a signal included (C11), and the first one comes first (D4). The /proc listing of a scan fails
        as _round's does (C2, FL68-R-500): transient, the next pass lists again; permanent, the run fails naming it; at
        the deadline, what its last look could not read is named after the tracees."""
        deadline=self.created+OBSERVE_TIMEOUT;outlive=None
        def failed(*why: str) -> MakeFailed:
            return MakeFailed(f'{" ".join(argv)}: {"; ".join([*self.owner.faults.texts(),*why])}')
        while not interrupted():
            self.seen.clear();got=self.poll();now=time.monotonic()
            if self.root_state==LEADER_LOST:raise failed('the observe root was lost')
            if outlive is None and self.root not in self.live:outlive=now+OUTLIVE
            done=(not self.live or (not got and now-self.scanned>=SCAN_EVERY)) and self._listed()==set() and not self.live
            self._keep();now=time.monotonic()
            if self.seen.permanent(but='pidfd_open'):
                self.owner.faults.take(self.seen,transient=True);raise failed()
            if now>deadline or (outlive is not None and now>outlive):
                self.seen=last=_Faults();self._listed()
                why=f'did not exit within {OBSERVE_TIMEOUT} s' if outlive is None or now>deadline else f'descendants outlived the probe by {OUTLIVE} s'
                raise failed(f'{why}; tracees: {self.diagnosis()}',*last.texts())
            if done:break
            if not got:
                if drain is not None:drain(0.0)
                time.sleep(0.0005)
        if self.owner.faults:raise failed()
    def _kill_tracees(self, tids: Iterable[int]|None=None, *, skip_root: bool=False) -> None:
        """SIGKILL by number to tracees of this thread, each looked at right before: one whose wait answers ECHILD is
        nobody of ours any more and is not signalled (D2). The root goes by its owner's state."""
        for tid in sorted(self.live if tids is None else tids):
            if tid==self.root:
                if skip_root or self.owner.look(self.seen) not in (LEADER_RUNNING,LEADER_EXITED_UNREAPED):continue
            else:
                try:_sys_waitid(os.P_PID,tid,os.WEXITED|os.WNOHANG|os.WNOWAIT|WALL)
                except ChildProcessError:
                    self.live.discard(tid);self.last[tid]='not waitable (ECHILD)';continue
                except OSError as exc:
                    self.seen.add('waitid',exc,tid);continue
            try:_sys_kill(tid,signal.SIGKILL)
            except ProcessLookupError:pass
            except OSError as exc:self.seen.add('kill',exc,tid)
    def _past_a_stop(self) -> None:
        """A killed root still stops at its ptrace exit event; it is continued without being reaped, so its exit becomes
        visible before the reap (R-411)."""
        try:info=_sys_waitid(os.P_PID,self.root,os.WEXITED|os.WSTOPPED|os.WNOHANG|os.WNOWAIT|WALL)
        except OSError as exc:
            if exc.errno!=errno.ECHILD:self.seen.add(f'waitid({self.root})',exc)
            return
        if info is not None and info.si_code==os.CLD_TRAPPED:
            with contextlib.suppress(OSError):_ptrace(PTRACE_CONT,self.root,0)
    def _round(self, seen: _Faults, exclude: int|None, found: list[dict]) -> bool:
        """One round over everything the probe left, the root itself not signalled or reaped: its tracees and untraced
        processes, what a new scan names, and its session. True when there was nothing and everything could be read."""
        self.seen=seen
        def end_all(tids: Iterable[int]|None=None) -> None:
            self._kill_tracees(tids,skip_root=True);self._signal_untraced()
            self.poll(reaping=True,skip_root=True);self._reap_orphans()
        end_all();_SCAN_FAULTS.clear()
        try:new=self.scan()
        except OSError as exc:new=None;seen.add('/proc listing',exc)
        complete=new is not None and not _SCAN_FAULTS
        if new is not None:end_all(new)
        members=_end_members(self.owner,exclude,seen)
        if members:found[:]=members
        mine={self.root} if exclude is not None else set()
        return complete and not new and members==[] and not {*self.live,*self.left,*self._running()}-mine
    def finish(self) -> str|None:
        """End everything the probe started and prove it, with the steps and the owner of terminate_group (C1-C7, D1-D4);
        returns what went wrong. Steps, each with one absolute deadline kept on `owner`:
          1. KILL 2 s: live tracees, the unreaped root's group, untraced processes through verified pidfds;
          2. pre-reap drain 5 s: two empty rounds in a row while the root is EXITED_UNREAPED (R-411);
          3. reap 10 s (REAP_TIMEOUT): every tracee and the root;
          4. post-reap drain 5 s: two empty rounds, never a signal by number to the root;
          5. killpg(root, 0) proof 2 s: only for a root step 1 killed and step 3 reaped.
        Totals by the root's state at entry: unreaped 1-5, 24 s; reaped (a normal end) or lost 4, 5 s, with live tracees
        3-4, 15 s; lost on the way 22 s."""
        root=self.owner;step=_step_bound();bound=max(GROUP_EMPTY_TIMEOUT,0.05);found:list[dict]=[]
        def unproved(what: str, how: str) -> None:
            self.seen=_Faults()
            root.faults.note(f'{what} ({how}): {self.diagnosis()}'+(f', session_members=[{_format_members(found)}]' if found else ''))
        if root.unreaped:
            if not root.killed:
                self.seen=_Faults();self._kill_tracees();self._signal_untraced();self._keep()
                _kill_root(root,root.end('KILL',step))
            def before_reap(seen: _Faults) -> bool:
                self.seen=seen;state=root.look(seen)
                if state==LEADER_LOST:raise _RootLost
                if state in (LEADER_RUNNING,None):
                    if not root.killed:root.kill_pinned(seen)
                    self._past_a_stop()
                return self._round(seen,self.root,found) and root.look(seen)==LEADER_EXITED_UNREAPED
            if root.unreaped and not root.pre_reap_drained:
                try:how=_prove_empty(root,root.end('pre-reap',bound),before_reap,0.002)
                except _RootLost:how=None
                else:
                    if how:unproved(f'pre-reap session {self.root} not proved empty after {GROUP_EMPTY_TIMEOUT} s',
                                    how+(', observe root not exited' if root.state==LEADER_RUNNING else ''))
                    else:root.pre_reap_drained=True
        if root.state==LEADER_LOST:self.live.discard(self.root)
        if self.live or root.unreaped:
            def reaped(seen: _Faults) -> bool:
                self.seen=seen;self._kill_tracees()
                if root.unreaped and not root.killed:root.kill_pinned(seen)
                self.poll(reaping=True);self._reap_orphans()
                if self.root not in self.live and root.unreaped:root.reap(seen,WALL)
                return not self.live and not root.unreaped
            if not _retry_until(root,root.end('reap',max(REAP_TIMEOUT,0.01)),reaped,through=True):
                root.timed_out=True;unproved(f'tracees left {REAP_TIMEOUT} s after SIGKILL','not reaped')
        if not root.post_reap_drained:
            found.clear();how=_prove_empty(root,root.end('post-reap',bound),lambda seen:self._round(seen,None,found),0.002)
            if how:unproved(f'tracees left {GROUP_EMPTY_TIMEOUT} s after SIGKILL',f'post-reap {how}')
            else:root.post_reap_drained=True
        if root.killed and root.state==LEADER_REAPED and not root.zero_proved:_zero_proof(root,root.end('zero',step))
        return '; '.join(root.faults.texts()) or None

def _proc_sample(pid: int) -> dict|None:
    try:
        exe=os.readlink(f'/proc/{pid}/exe')
        with open(f'/proc/{pid}/cmdline','rb') as f:argv=[a.decode('utf-8','replace') for a in f.read().split(b'\0')[:-1]]
        with open(f'/proc/{pid}/status','rb') as f:
            st={k:v.strip() for k,_,v in (l.decode('utf-8','replace').partition(':') for l in f)}
        maps=set()
        with open(f'/proc/{pid}/maps',encoding='utf-8',errors='surrogateescape') as f:
            for line in f:
                parts=line.split(None,5)
                if len(parts)==6 and 'x' in parts[1] and parts[5].startswith('/'):maps.add(parts[5].rstrip('\n'))
    except (OSError,ValueError,IndexError):return None
    return {'exe':exe,'argv':argv,'tgid':int(st.get('Tgid',pid)),'ppid':int(st.get('PPid',0)),'maps':maps}

class _Hashes:
    def __init__(self):self.seen={}
    def of(self, path: str) -> str|None:
        if path.endswith(DELETED) or path.startswith('/memfd:'):return None
        if path not in self.seen:
            try:self.seen[path]=file_sha256(Path(path))
            except OSError:self.seen[path]=None
        return self.seen[path]

def _end(trace: _Trace, argv: list[str], e: BaseException|None) -> str|None:
    """trace.finish() with bounded transient-error retry (DC-FLAKE68 C5, C6): returns any residual problem. The steps'
    deadlines stay on trace.owner, so a second finish() starts no clock again (D3)."""
    deadline=time.monotonic()+_step_bound()
    while True:
        try:return trace.finish()
        except OSError as exc:
            if exc.errno in TRANSIENT_ERRNOS and time.monotonic()<deadline:
                time.sleep(min(CLEANUP_RETRY_BACKOFF,max(0.0,deadline-time.monotonic())))
                continue
            return f'{type(exc).__name__}: {exc}'

def _observe_once(c: Path, pins: Pins, environ, argv: list[str], task: str, classes_of: Callable[[str],Classes]) -> dict:
    """One probe under observation, traced from its exec until it and every descendant/session member have been reaped
    (see _Trace), this process a child subreaper meanwhile. Runs under observe_snapshot's masked entry (DC-FLAKE68
    A1-A5, C1-C13). The run ends at most OBSERVE_TIMEOUT after the probe's creation (OUTLIVE ends it earlier, in the same
    time). Worst case after that: a timeout, a signal or an error with the root running 24 s (_Trace.finish) + subreaper
    restore 2 s + E-probe removal 2 s = 28 s; descendants that outlived the root 15 + 2 + 2 = 19 s; a normal end 5 + 2 +
    READER_GRACE 5 s + 2 = 14 s."""
    session=_ACTIVE_SESSION
    home=None;home_problem=None;end_problem=None;procs={};out={'stdout':b'','stderr':b''}
    p=None;trace=None;sel=None;subreaper=None;main_exc:BaseException|None=None;pipe_held=False;stopped_by_signal=False
    stdout_fd=-1;stderr_fd=-1;chunks:dict[int,list[bytes]]={};close_errors:list[str]=[];alone=False
    try:
        _check_interrupted()
        home=_mkdtemp_at(pins.staging_fd,f'{task}-',kind='E-probe directory',parent_path=pins.staging_path)
        _check_interrupted()
        path=pins.staging_path/home.name
        if not _same_object(os.stat(path),home.ident):raise MakeFailed(f'E-probe directory {path} is not the directory made')
        env,_=eprobe_env(environ,path,c);classes=classes_of(str(path));_libc()
        _check_interrupted()
        def take(tid: int) -> None:
            s=_proc_sample(tid)
            if s is None:return
            key=(s['tgid'],s['exe'],tuple(s['argv']))
            rec=procs.setdefault(key,{'pid':s['tgid'],'ppid':s['ppid'],'root':s['tgid']==p.pid,'stage':'probe','exe':s['exe'],
                                      'argv':s['argv'],'first_stop':trace.stops,'maps':set()})
            rec['maps']|=s['maps']
        def drain_ready(timeout: float) -> None:
            if sel is None or not sel.get_map():
                if timeout>0:time.sleep(timeout)
                return
            for key,_ in sel.select(timeout=timeout):
                fd=key.data
                try:data=os.read(fd,65536)
                except BlockingIOError:continue
                if not data:sel.unregister(key.fileobj)
                else:chunks[fd].append(data)
        try:
            subreaper=_child_subreaper(True)  # the probe's orphans become this process's children (S2B2-R-350)
            created=time.monotonic()
            p=subprocess.Popen([str(c/argv[0]),*argv[1:]],cwd=path,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE,start_new_session=True,preexec_fn=functools.partial(_traceme,os.getpid()))
            trace=_Trace(p,take,expect_running=True,created=created)
            sel=selectors.DefaultSelector()
            stdout_fd=p.stdout.fileno();stderr_fd=p.stderr.fileno()
            os.set_blocking(stdout_fd,False);os.set_blocking(stderr_fd,False)
            sel.register(p.stdout,selectors.EVENT_READ,stdout_fd)
            sel.register(p.stderr,selectors.EVENT_READ,stderr_fd)
            chunks={stdout_fd:[],stderr_fd:[]}
            if _interrupted():stopped_by_signal=True
            else:
                trace.begin(argv)
                if _interrupted():stopped_by_signal=True
                else:
                    trace.run(argv,_interrupted,drain_ready)
                    if _interrupted():stopped_by_signal=True
        except BaseException as exc:
            main_exc=exc;raise
        finally:
            if p is not None:
                try:
                    trace=trace or _Trace(p,take,expect_running=True)
                    alone=trace.root_reaped
                    ep=_end(trace,argv,main_exc)
                    if ep:
                        end_problem=ep
                        if session is not None:session.record_cleanup(ep)
                except BaseException as exc:
                    if session is not None:session.record_cleanup_exception(exc)
                    else:end_problem=f'{type(exc).__name__}: {exc}'
            if subreaper is not None:
                sp=_restore_subreaper(subreaper)
                if sp:
                    end_problem=f'{end_problem}; {sp}' if end_problem else sp
                    if session is not None:session.record_cleanup(sp)
            if trace is not None:
                try:trace.close()
                except OSError as exc:
                    msg=f'close trace failed: {type(exc).__name__}: {exc}'
                    close_errors.append(msg)
                    if session is not None:session.record_cleanup(msg)
            if main_exc is None and not stopped_by_signal and not _interrupted() and end_problem is None and sel is not None:
                try:
                    grace=time.monotonic()+READER_GRACE
                    while sel.get_map():
                        if _interrupted():stopped_by_signal=True;break
                        rem=grace-time.monotonic()
                        if rem<=0:
                            drain_ready(0.0)
                            if sel.get_map():pipe_held=True
                            break
                        drain_ready(min(PROBE_POLL,rem))
                    if not pipe_held and not stopped_by_signal:
                        out['stdout']=b''.join(chunks[stdout_fd]);out['stderr']=b''.join(chunks[stderr_fd])
                except BaseException as exc:
                    if session is not None:session.record_cleanup_exception(exc)
                    else:raise
            if sel is not None:
                try:sel.close()
                except OSError as exc:
                    msg=f'close selector failed: {type(exc).__name__}: {exc}'
                    close_errors.append(msg)
                    if session is not None:session.record_cleanup(msg)
            if p is not None:
                for stream_name,f in (('stdout',p.stdout),('stderr',p.stderr)):
                    if f is not None:
                        try:f.close()
                        except OSError as exc:
                            msg=f'close observe {stream_name} failed: {type(exc).__name__}: {exc}'
                            close_errors.append(msg)
                            if session is not None:session.record_cleanup(msg)
        # C11: work/cleanup failure ranks BEFORE signals recorded later during cleanup.
        named=_ended(argv,trace.owner.exit_code if trace is not None else None,alone)
        if not stopped_by_signal and end_problem:raise MakeFailed(f'{named}: {end_problem}')
        if not stopped_by_signal and pipe_held:
            raise MakeFailed(f'{named}: its stdout or stderr is still open {READER_GRACE} s after every process of the probe '
                             'was reaped (held outside the trace)')
        if _interrupted():raise _SignalStop()
        if end_problem:raise MakeFailed(f'{named}: {end_problem}')
        if pipe_held:
            raise MakeFailed(f'{named}: its stdout or stderr is still open {READER_GRACE} s after every process of the probe '
                             'was reaped (held outside the trace)')
    finally:
        if home is not None:
            try:
                hp=_remove_owned_dir(pins.staging_fd,home)
                if hp:
                    home_problem=hp
                    if session is not None:session.record_cleanup(f'E-probe directory not removed: {hp}')
            except BaseException as exc:
                if session is not None:session.record_cleanup_exception(exc)
                else:raise
            finally:
                _close_owned(home.fd,f'E-probe directory {home.name}',session,close_errors)
    if _interrupted():raise _SignalStop()
    if session is not None and session.cleanup_base_exc is not None:raise _SignalStop()
    if home_problem:raise MakeFailed(f'{named}: E-probe directory not removed: {home_problem}')
    if close_errors and session is None:raise MakeFailed('; '.join(close_errors))
    return {'exit_code':trace.owner.exit_code,'samples':trace.stops,'eprobe_dir':str(path),'classes':classes,'procs':list(procs.values()),
            'tracees_found_in_proc':len(trace.found),'untraced':trace.report(),'stdout':out['stdout'],'stderr':out['stderr']}

def _judge(c: Path, reg: dict, agent: str, args: list[str], run: dict, hashes: _Hashes) -> dict:
    a=reg['agents'][agent];classes=run['classes']
    impl=str(c/a['implementation_relpath']);node=str(c/reg['node']['relpath']);launcher=os.path.realpath(c/a['launcher_relpath'])
    processes=[];mappings=[];failures=[];derived=[]
    for r in run['procs']:
        cls=classes.of(r['exe'])
        processes.append({k:r[k] for k in ('pid','ppid','root','stage','exe','argv')}|{'exe_class':cls,'exe_sha256':hashes.of(r['exe'])})
        for m in sorted(r['maps']|{r['exe']}):
            mc=classes.of(m);entry={'pid':r['pid'],'path':m,'class':mc,'sha256':hashes.of(m),'deleted':m.endswith(DELETED)}
            if entry not in mappings:mappings.append(entry)
            if CLASS_VERDICT[mc]:failures.append({'reason':CLASS_VERDICT[mc],'pid':r['pid'],'path':m,'class':mc})
            if mc=='K4a':derived.append({'pid':r['pid'],'path':m,'argv0':(r['argv'] or [''])[0]})
    probe=[r for r in run['procs'] if r['stage']=='probe']
    roots=[r for r in probe if r['root']]
    if a['launcher_relpath']==a['implementation_relpath']:
        ok=any(r['exe']==impl for r in roots);identity={'rule':'E1','ok':ok,'want_exe':impl}
    else:
        e2=any(r['exe']==node and len(r['argv'])>1 and os.path.realpath(r['argv'][1])==launcher for r in roots)
        identity={'rule':'E2-offline','ok':e2,'want_exe':node,'want_argv1_realpath':launcher}
        if agent=='codex':
            on='same_pid' if any(r['exe']==impl for r in roots) else 'child' if any(r['exe']==impl for r in probe if not r['root']) else None
            identity|={'elf':impl,'elf_on':on}
    if not identity['ok']:failures.append({'reason':'implementation_outside_snapshot','detail':identity})
    if run['exit_code']!=0:failures.append({'reason':'probe_nonzero_exit','exit_code':run['exit_code']})  # S2B2-R-103
    for u in run['untraced']:  # S2B2-R-350
        failures.append({'reason':'untraced_descendant','pid':u['pid'],'exes':[{'path':x,'class':classes.of(x)} for x in u['exes']]})
    # S2B2-R-100: a failure (an escape included) is FAIL; BLOCKED only when nothing failed and Codex never showed its ELF.
    status='FAIL' if failures else 'BLOCKED' if agent=='codex' and identity.get('elf_on') is None else 'PASS'
    return {'agent':agent,'argv':[f"<C'>/{a['launcher_relpath']}",*args],'exit_code':run['exit_code'],'samples':run['samples'],
            'tracees_found_in_proc':run['tracees_found_in_proc'],'untraced':run['untraced'],'eprobe_dir':run['eprobe_dir'],'processes':processes,
            'mappings':mappings,'identity':identity,'failures':failures,'user_config_derived':derived,'status':status,
            'stdout_sha256':hashlib.sha256(run['stdout']).hexdigest()}

def observe_snapshot(c: Path, environ: Mapping[str,str], task: str='agent-snapshot-observe', user_home: str|None=None,
                     probes: dict[str,list[list[str]]]|None=None) -> dict:
    """Every probe of every agent (version and help) observed; Codex without an ELF sample is observed once more and
    then BLOCKED (decision 1: a premise not shown, not an escape)."""
    if not TASK.match(task):raise ValueError(f'task identifier {task!r} is not a plain name ({TASK.pattern})')
    with _masked_entry():
        _check_interrupted()
        with _use_lock(Path(c)) as root:
            res,reg=_verified(Path(c),root);c=Path(res['path'])
            probes=probes or {agent:[['--version'],*HELP[agent].values()] for agent in AGENTS}
            hashes=_Hashes();results=[]
            pins=_prepare_root(c.parent,task)
            try:
                for agent,arglists in probes.items():
                    for args in arglists:
                        for attempt in (1,2):
                            _check_interrupted()
                            run=_observe_once(c,pins,environ,[reg['agents'][agent]['launcher_relpath'],*args],task,
                                              lambda eprobe:classes_for(c,[eprobe],environ,user_home))
                            r=_judge(c,reg,agent,args,run,hashes)|{'attempt':attempt}
                            if r['status']!='BLOCKED':break
                        results.append(r)
            finally:pins.close()
            _unchanged(res)
    status='FAIL' if any(r['status']=='FAIL' for r in results) else 'BLOCKED' if any(r['status']=='BLOCKED' for r in results) else 'PASS'
    tmp=[m for r in results if r['agent']=='claude' for m in r['mappings']
         if m['class']=='K0' or (m['class']!='K1' and (_within(m['path'],'/tmp') or m['path'].startswith('/memfd:')))]
    return {'snapshot':{k:res[k] for k in ('path','snapshot_id','closure_sha256','snapshot_json_sha256')},
            'versions':{agent:reg['agents'][agent]['version_line'] for agent in AGENTS}|{'node':reg['node']['version_line']},
            'environment':probe_environment(environ),'status':status,'probes':results,
            'claude_tmpdir_objects':tmp,'recorded_at':utcnow(),'maker':{'tool':TOOL,'tool_sha256':tool_sha256()}}

# ---------------------------------------------------------------- CLI

def main(argv=None) -> int:
    # probe: the copy's arguments are every argument after the first '--', split off before argparse sees them, which
    # before Python 3.12 refuses an option between the positionals and '--' and drops a later '--' (3.11-3.14 alike).
    argv=list(sys.argv[1:] if argv is None else argv);copy_args=[]
    if argv[:1]==['probe'] and '--' in argv:argv,copy_args=argv[:argv.index('--')],argv[argv.index('--')+1:]
    p=argparse.ArgumentParser(description=__doc__,formatter_class=argparse.RawDescriptionHelpFormatter)
    sub=p.add_subparsers(dest='cmd',required=True)
    m=sub.add_parser('make');m.add_argument('--root',type=Path)
    m.add_argument('--task',default='agent-snapshot',type=lambda v:v if TASK.match(v) else p.error(f'--task must match {TASK.pattern}'))
    v=sub.add_parser('verify');v.add_argument('path',type=Path)
    d=sub.add_parser('delete');d.add_argument('--path',type=Path,required=True);d.add_argument('--root',type=Path)
    sub.add_parser('root')
    ob=sub.add_parser('observe');ob.add_argument('path',type=Path);ob.add_argument('--out',type=Path)
    ob.add_argument('--task',default='agent-snapshot-observe',type=lambda v:v if TASK.match(v) else p.error(f'--task must match {TASK.pattern}'))
    pr=sub.add_parser('probe',usage='%(prog)s [-h] [--out OUT] [--task TASK] path {claude,codex,pi} -- ARGS ...',
                      epilog="ARGS: the copy's arguments, every argument after the first --")
    pr.add_argument('path',type=Path);pr.add_argument('agent',choices=AGENTS);pr.add_argument('--out',type=Path)
    pr.add_argument('--task',default='agent-snapshot-probe',type=lambda v:v if TASK.match(v) else p.error(f'--task must match {TASK.pattern}'))
    a=p.parse_args(argv)
    out=lambda data:print(json.dumps(data,ensure_ascii=False,indent=2))
    try:
        if a.cmd=='root':print(snapshot_root(os.environ));return 0
        if a.cmd=='verify':
            r=verify(a.path);out(r);return {'OK':0,'MODIFIED':1}.get(r['result'],3)
        if a.cmd=='observe':
            r=observe_snapshot(a.path,os.environ,task=a.task)
            if a.out is not None:
                with open(a.out,'x',encoding='utf-8') as f:f.write(json.dumps(r,ensure_ascii=False,indent=2)+'\n')
            out({k:r[k] for k in ('snapshot','status','claude_tmpdir_objects')}|
                {'probes':[{k:x[k] for k in ('agent','argv','status','identity','failures','attempt')} for x in r['probes']]})
            return {'PASS':0,'FAIL':1}.get(r['status'],3)
        if a.cmd=='probe':
            if a.out is not None:
                for path in (a.out,a.out.parent/'provenance.json'):
                    if os.path.lexists(path):out({'status':'FAILED','reason':f'{path} exists: a recorded fixture is never overwritten'});return 1
            rec,raw=probe_copy(a.path,a.agent,copy_args,os.environ,task=a.task)
            if a.out is not None:write_probe_fixture(a.out,rec,raw)
            out(rec|{'stdout':raw.decode('utf-8','replace')});return 0 if rec['exit_code']==0 else 1
        root=a.root or snapshot_root(os.environ)
        if a.cmd=='make':out(make(root,os.environ,task=a.task));return 0
        r=delete(a.path,root);out(r);return 0 if r['status']=='DELETED' and not r['reason'] else 1  # a close that failed is in the reason
    except Blocked as e:out({'status':'BLOCKED','reason':str(e)});return 3
    except (MakeFailed,Terminated,OSError) as e:out({'status':'FAILED','reason':f'{type(e).__name__}: {e}'});return 1

if __name__=='__main__':sys.exit(main())
