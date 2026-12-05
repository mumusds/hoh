#!/usr/bin/env python3
"""Check-only agent installation snapshot C' (docs/adr/ADR-045.md decisions 1-3 and 9).

make    copies the complete installation closures of claude, codex and pi plus Node from the user's installation
        (read only; no user launcher runs) into <root>/<snapshot_id>, probes the copies in the E-probe environment,
        registers snapshot.json, makes the tree read-only and moves it into place atomically.
verify  recomputes the closure manifest of a snapshot: OK, MODIFIED or NOT_REGISTERED.
delete  removes one registered snapshot by its exact path under the use lock: lstat first, verify before any mode
        change, top-down write restore through directory fds, bottom-up unlink through dir_fd, snapshot.json last.
        Every fchmod first fstat's its entry: an inode the pre-scan did not see, or a file with another link, stops
        everything before its mode changes. SIGINT/SIGTERM/SIGHUP stop delete between steps with exact counts.
root    prints the snapshot root.

Exit codes: 0 done / OK; 1 failed / MODIFIED / refused; 3 BLOCKED / NOT_REGISTERED; 2 usage.
"""
from __future__ import annotations
import argparse,contextlib,errno,fcntl,hashlib,json,os,platform,re,shutil,signal,stat,subprocess,sys,tempfile
from dataclasses import dataclass,field
from datetime import datetime,timezone
from pathlib import Path
from typing import Callable,Iterable,Mapping
from common import (ROOT,Terminated,flag_supported,install_interrupt_handlers,install_termination_handlers,restore_handlers,
                    terminate_group,utcnow)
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
OPEN_FILE=os.O_RDONLY|os.O_NOFOLLOW|os.O_CLOEXEC|os.O_NONBLOCK
CHUNK=1<<20

class Blocked(Exception):
    """A precondition does not hold (no CLI, unsupported layout, unproven neutralisation): exit 3."""
class MakeFailed(Exception):
    """make could not produce a registered snapshot: exit 1."""
class Unsafe(OSError):
    """An entry is not the inode the pre-scan saw, or a file has another link: nothing touches it."""

# ---------------------------------------------------------------- root rule (decision 2, 位置)

def _git(checkout: Path, *args: str) -> str|None:
    env={k:v for k,v in os.environ.items() if not k.startswith('GIT_')}
    try:p=subprocess.run(['git','-C',str(checkout),*args],capture_output=True,text=True,timeout=30,env=env)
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
    idents: dict[str,tuple[int,int]]=field(default_factory=dict)  # relpath -> (st_dev, st_ino), snapshot.json included
    shared: list[str]=field(default_factory=list)  # regular files with st_nlink != 1, snapshot.json included
    registration: os.stat_result|None=None  # lstat of <root>/snapshot.json, which is never a closure entry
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
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):raise OSError(errno.EINVAL,f'not a regular file: {path}')
        return _hash_fd(fd)
    finally:os.close(fd)

def copied_sha256(path: Path) -> str:
    """The sha256 of a copy, read back from the copy itself."""
    return file_sha256(path)

def _join(rel: str, name: str) -> str:
    return name if rel=='.' else f'{rel}/{name}'

def _ident(st: os.stat_result|None) -> tuple[int,int]|None:
    return None if st is None else (st.st_dev,st.st_ino)

def registration_problems(st: os.stat_result) -> list[str]:
    """snapshot.json itself (decision 2, 登记): no write bit and its only link."""
    out=[]
    if st.st_mode&0o222:out.append(f'snapshot.json is writable ({stat.S_IMODE(st.st_mode):04o})')
    if st.st_nlink!=1:out.append(f'snapshot.json has {st.st_nlink} links')
    return out

def _scan_fd(fd: int, root_real: str, rel: str, scan: Scan) -> None:
    for name in sorted(os.listdir(fd)):
        r=_join(rel,name)
        if rel=='.' and name==SNAPSHOT_JSON:
            st=os.stat(name,dir_fd=fd,follow_symlinks=False);scan.registration=st;scan.idents[r]=_ident(st)
            if stat.S_ISREG(st.st_mode) and st.st_nlink!=1:scan.shared.append(r)
            continue
        if _bad_name(name):
            scan.entries.append(Entry(repr(r),'special',0));scan.problems.append(f'{r!r}: unsupported name');continue
        st=os.stat(name,dir_fd=fd,follow_symlinks=False);mode=stat.S_IMODE(st.st_mode);scan.idents[r]=_ident(st)
        if stat.S_ISLNK(st.st_mode):
            target=os.readlink(name,dir_fd=fd);scan.entries.append(Entry(r,'symlink',mode,target=target))
            if os.path.isabs(target):scan.problems.append(f'{r}: absolute symlink target {target}');continue
            try:real=os.path.realpath(os.path.join(root_real,r),strict=True)
            except OSError:scan.problems.append(f'{r}: dangling symlink {target}');continue
            if real!=root_real and not real.startswith(root_real+'/'):scan.problems.append(f'{r}: symlink {target} escapes the snapshot')
        elif stat.S_ISDIR(st.st_mode):
            scan.entries.append(Entry(r,'dir',mode))
            if mode&0o222:scan.problems.append(f'{r}: writable directory {mode:04o}')
            sub=os.open(name,OPEN_DIR,dir_fd=fd)
            try:_scan_fd(sub,root_real,r,scan)
            finally:os.close(sub)
        elif stat.S_ISREG(st.st_mode):
            ffd=os.open(name,OPEN_FILE,dir_fd=fd)
            try:
                fst=os.fstat(ffd)
                if (fst.st_dev,fst.st_ino)!=(st.st_dev,st.st_ino) or not stat.S_ISREG(fst.st_mode):
                    raise OSError(errno.EAGAIN,f'{r} changed while it was scanned')
                scan.entries.append(Entry(r,'file',stat.S_IMODE(fst.st_mode),fst.st_size,_hash_fd(ffd)))
            finally:os.close(ffd)
            if mode&0o222:scan.problems.append(f'{r}: writable file {mode:04o}')
            if fst.st_nlink!=1:scan.problems.append(f'{r}: {fst.st_nlink} hard links');scan.shared.append(r)
        else:
            scan.entries.append(Entry(r,'special',mode));scan.problems.append(f'{r}: special file')

def _scan_dir_fd(fd: int, root_real: str) -> Scan:
    scan=Scan();st=os.fstat(fd);mode=stat.S_IMODE(st.st_mode)
    scan.entries.append(Entry('.','dir',mode));scan.idents['.']=_ident(st)
    if mode&0o222:scan.problems.append(f'.: writable directory {mode:04o}')
    _scan_fd(fd,root_real,'.',scan);return scan

def scan_tree(path: Path) -> Scan:
    """Every entry under path except snapshot.json, with what makes it invalid in a snapshot."""
    fd=os.open(str(path).rstrip('/') or '/',OPEN_DIR)
    try:return _scan_dir_fd(fd,os.path.realpath(path))
    finally:os.close(fd)

def _fchmod_checked(fd: int, rel: str, idents: Mapping[str,tuple[int,int]], change: Callable[[int],int], *, file: bool=False,
                    counts: 'Counts|None'=None) -> None:
    """fchmod the entry open on fd only when it is the inode the pre-scan saw and, for a file, a regular file with no
    other link: no inode shared with anything outside the tree is ever touched."""
    st=os.fstat(fd)
    if idents.get(rel)!=_ident(st):raise Unsafe(f'{rel} changed after the pre-scan')
    if file and not stat.S_ISREG(st.st_mode):raise Unsafe(f'{rel} is not a regular file')
    if file and st.st_nlink!=1:raise Unsafe(f'{rel}: {st.st_nlink} hard links')
    os.fchmod(fd,change(stat.S_IMODE(st.st_mode)))
    if counts is not None:counts.restored+=1

def finalize_modes(fd: int, registered: set[str], idents: Mapping[str,tuple[int,int]], rel: str='.') -> None:
    """Remove every write bit of make's own registered entries, top-down through directory fds; symlinks keep theirs
    (Linux has no lchmod). An unregistered entry stops make before its mode changes."""
    _fchmod_checked(fd,rel,idents,lambda m:m&~0o222)
    for name in sorted(os.listdir(fd)):
        r=_join(rel,name)
        if r not in registered:raise MakeFailed(f'unregistered entry {r} in the staging copy')
        st=os.stat(name,dir_fd=fd,follow_symlinks=False)
        if stat.S_ISDIR(st.st_mode):
            sub=os.open(name,OPEN_DIR,dir_fd=fd)
            try:finalize_modes(sub,registered,idents,r)
            finally:os.close(sub)
        elif stat.S_ISREG(st.st_mode):
            ffd=os.open(name,OPEN_FILE,dir_fd=fd)
            try:_fchmod_checked(ffd,r,idents,lambda m:m&~0o222,file=True)
            finally:os.close(ffd)

# ---------------------------------------------------------------- removal protocol (decision 2, 删除 ④-⑥)

@dataclass
class Counts:
    deleted: int=0
    restored: int=0  # entries whose write bit was restored

def _never() -> None:
    return None

def _restore(fd: int, rel: str, registered: set[str], idents: Mapping[str,tuple[int,int]], counts: Counts,
             check: Callable[[],None]) -> None:
    check();_fchmod_checked(fd,rel,idents,lambda m:m|stat.S_IWUSR|stat.S_IXUSR,counts=counts)
    for name in sorted(os.listdir(fd)):
        r=_join(rel,name)
        if r not in registered:continue  # the bottom-up pass stops there
        st=os.stat(name,dir_fd=fd,follow_symlinks=False)
        if stat.S_ISDIR(st.st_mode):
            sub=os.open(name,OPEN_DIR,dir_fd=fd)
            try:_restore(sub,r,registered,idents,counts,check)
            finally:os.close(sub)
        elif stat.S_ISREG(st.st_mode):
            ffd=os.open(name,OPEN_FILE,dir_fd=fd)
            try:check();_fchmod_checked(ffd,r,idents,lambda m:m|stat.S_IWUSR,file=True,counts=counts)
            finally:os.close(ffd)

def _unlink_tree(fd: int, rel: str, registered: set[str]|None, counts: Counts, idents: Mapping[str,tuple[int,int]]|None=None,
                 check: Callable[[],None]=_never) -> str|None:
    """Bottom-up removal through dir_fd. With a registered set (and the pre-scan's identities) it stops at the first
    entry that is unregistered or not the inode the pre-scan saw; snapshot.json at the top is left to the caller."""
    for name in sorted(os.listdir(fd)):
        if rel=='.' and name==SNAPSHOT_JSON and registered is not None:continue
        r=_join(rel,name)
        if registered is not None and r not in registered:return f'unregistered entry {r}'
        st=os.stat(name,dir_fd=fd,follow_symlinks=False)
        if idents is not None and idents.get(r)!=_ident(st):return f'{r} changed after the pre-scan'
        if stat.S_ISDIR(st.st_mode):
            sub=os.open(name,OPEN_DIR,dir_fd=fd)
            try:
                sst=os.fstat(sub)
                if _ident(sst)!=_ident(st):return f'{r} changed while it was removed'
                if registered is None:os.fchmod(sub,stat.S_IMODE(sst.st_mode)|stat.S_IRWXU)
                problem=_unlink_tree(sub,r,registered,counts,idents,check)
            finally:os.close(sub)
            if problem:return problem
            check();os.rmdir(name,dir_fd=fd)
        else:check();os.unlink(name,dir_fd=fd)
        counts.deleted+=1
    return None

def _remove_registered(parent_fd: int, name: str, registered: set[str], prescan: Callable[[int],tuple[str|None,Scan|None]],
                       on_prescanned: Callable[[],None]|None=None, check: Callable[[],None]=_never) -> tuple[Counts,str|None]:
    """Pre-scan (nothing changes when it objects), restore write bits top-down, unlink bottom-up with snapshot.json
    and the directory itself last. check() runs before every change and may raise Terminated. Returns (counts,
    problem); nothing changed when counts are zero."""
    counts=Counts()
    cfd=os.open(name,OPEN_DIR,dir_fd=parent_fd)
    try:
        problem,scan=prescan(cfd)
        if problem:return counts,problem
        if on_prescanned:on_prescanned()
        try:
            _restore(cfd,'.',registered,scan.idents,counts,check)
            problem=_unlink_tree(cfd,'.',registered,counts,scan.idents,check)
            if problem:return counts,problem
            if SNAPSHOT_JSON in registered:
                if _ident(os.stat(SNAPSHOT_JSON,dir_fd=cfd,follow_symlinks=False))!=scan.idents.get(SNAPSHOT_JSON):
                    return counts,f'{SNAPSHOT_JSON} changed after the pre-scan'
                check();os.unlink(SNAPSHOT_JSON,dir_fd=cfd);counts.deleted+=1
            leftover=sorted(os.listdir(cfd))
            if leftover:return counts,f'unregistered entry {leftover[0]}'
            check()
        except Unsafe as e:return counts,str(e)
        except Terminated as e:return counts,f'interrupted by {e}'
        except OSError as e:return counts,f'{type(e).__name__}: {e}'
    finally:os.close(cfd)
    try:os.rmdir(name,dir_fd=parent_fd)
    except OSError as e:return counts,f'{type(e).__name__}: {e}'
    counts.deleted+=1
    return counts,None

def _remove_owned_dir(parent: Path, name: str) -> str|None:
    """An E-probe home: everything under it is this process's own (the probe's writes); removed by exact path."""
    pfd=os.open(parent,OPEN_DIR)
    try:
        st=os.stat(name,dir_fd=pfd,follow_symlinks=False)
        if not stat.S_ISDIR(st.st_mode):return f'{parent/name} is not a directory'
        sub=os.open(name,OPEN_DIR,dir_fd=pfd)
        try:
            sst=os.fstat(sub)
            if _ident(sst)!=_ident(st):return f'{parent/name} changed while it was removed'
            os.fchmod(sub,stat.S_IMODE(sst.st_mode)|stat.S_IRWXU)
            problem=_unlink_tree(sub,'.',None,Counts())
        finally:os.close(sub)
        if problem:return problem
        os.rmdir(name,dir_fd=pfd);return None
    except OSError as e:return f'{parent/name}: {e}'
    finally:os.close(pfd)

# ---------------------------------------------------------------- registration and verify (decision 2, 登记)

def tool_sha256() -> str:
    return file_sha256(Path(__file__).resolve())

def _read_registration(cfd: int) -> tuple[dict|None,bytes|None,os.stat_result|None,str]:
    try:sfd=os.open(SNAPSHOT_JSON,OPEN_FILE,dir_fd=cfd)
    except OSError as e:return None,None,None,f'snapshot.json: {e.strerror or e}'
    try:
        st=os.fstat(sfd)
        if not stat.S_ISREG(st.st_mode):return None,None,st,'snapshot.json is not a regular file'
        data=b''
        while chunk:=os.read(sfd,CHUNK):data+=chunk
    finally:os.close(sfd)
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

def _identity_problems(agent: str, a: dict, manifest: list[str]) -> list[str]:
    """launcher_sha256 and implementation_sha256 against the registered manifest's file lines."""
    files=_manifest_files(manifest);out=[]
    launcher=files.get(_manifest_target(manifest,f'bin/{agent}') or '')
    if launcher is None or a.get('launcher_sha256')!=launcher:out.append(f'{agent}: launcher_sha256 is not the sha256 of bin/{agent}')
    impl=a.get('implementation_relpath');want=files.get(impl) if isinstance(impl,str) else None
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
    res['path']=os.path.realpath(raw)
    try:cfd=os.open(raw,OPEN_DIR)
    except OSError as e:res['detail']=f'{raw}: {e.strerror or e}';return res,None
    try:
        reg,data,sst,why=_read_registration(cfd)
        if reg is None:res['detail']=why;return res,None
        res.update(snapshot_id=reg['snapshot_id'],closure_sha256=reg['closure_sha256'],snapshot_json_sha256=hashlib.sha256(data).hexdigest())
        problems=registration_problems(sst)
        name=os.path.basename(raw);want=_id_for(reg['made_at'],reg['closure_sha256'])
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
            scan=_scan_dir_fd(cfd,res['path'])
            problems+=scan.problems+_differences(scan.lines,reg['manifest'])
        except OSError as e:problems.append(f'unreadable: {e}')
    finally:os.close(cfd)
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
    rfd=os.open(root_real,OPEN_DIR);lfd=None
    try:
        try:cfd=os.open(name,OPEN_DIR,dir_fd=rfd)
        except OSError as e:return refuse(f'{raw}: {e.strerror or e}')
        try:
            if _ident(os.fstat(cfd))!=_ident(st):return refuse(f'{raw} changed while it was checked')
            reg,data,sst,why=_read_registration(cfd)
        finally:os.close(cfd)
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
        try:lfd=os.open(name+'.lock',os.O_CREAT|os.O_RDONLY|os.O_NOFOLLOW|os.O_CLOEXEC|os.O_NONBLOCK,0o644,dir_fd=dfd)
        finally:os.close(dfd)
        if not stat.S_ISREG(os.fstat(lfd).st_mode):return refuse(f'.locks/{name}.lock is not a regular file')
        try:fcntl.flock(lfd,fcntl.LOCK_EX|fcntl.LOCK_NB)
        except BlockingIOError:return refuse(f'in use: .locks/{name}.lock is held')
        try:check()
        except Terminated as e:return refuse(f'interrupted by {e}')
        def prescan(cfd):
            # Under the lock: the same directory and the same snapshot.json as read above, then the whole tree.
            if _ident(os.fstat(cfd))!=_ident(st):return f'{raw} changed while it was checked',None
            again,data2,sst2,why2=_read_registration(cfd)
            if again is None:return f'pre-scan: {why2}',None
            if data2!=data or _ident(sst2)!=_ident(sst):return f'pre-scan: {SNAPSHOT_JSON} changed after it was read',None
            try:scan=_scan_dir_fd(cfd,rec['path'])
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
        if lfd is not None:os.close(lfd)
        os.close(rfd)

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

class Staging:
    """The registered set of entries make has created under its exact staging path: an entry is registered only
    after the call that created it (mkdir, symlink, O_CREAT|O_EXCL) succeeded."""
    def __init__(self, path: Path):
        self.path=path;self.registered={'.'}
    def mkdirs(self, rel: str, mode: int=0o755) -> None:
        parts=rel.split('/')
        for i in range(1,len(parts)+1):
            r='/'.join(parts[:i])
            if r in self.registered:continue
            os.mkdir(self.path/r,mode|0o700);self.registered.add(r)
    def symlink(self, rel: str, target: str) -> None:
        if os.path.isabs(target):raise MakeFailed(f'{rel}: absolute symlink target {target}')
        os.symlink(target,self.path/rel);self.registered.add(rel)
    def copy_file(self, src: Path, rel: str) -> None:
        sfd=os.open(src,OPEN_FILE)
        try:
            st=os.fstat(sfd)
            if not stat.S_ISREG(st.st_mode):raise MakeFailed(f'{src} is not a regular file')
            dfd=os.open(self.path/rel,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o600)
            self.registered.add(rel);h=hashlib.sha256()
            try:
                while chunk:=os.read(sfd,CHUNK):
                    h.update(chunk);view=memoryview(chunk)
                    while view:view=view[os.write(dfd,view):]
                os.fchmod(dfd,(stat.S_IMODE(st.st_mode)&0o777)|stat.S_IWUSR|stat.S_IRUSR)
            finally:os.close(dfd)
        finally:os.close(sfd)
        source=h.hexdigest();copy=copied_sha256(self.path/rel)
        if copy!=source:raise MakeFailed(f'{rel}: copy sha256 {copy} differs from source sha256 {source} ({src})')
    def copy_tree(self, src: Path, rel: str) -> None:
        st=os.lstat(src)
        if stat.S_ISLNK(st.st_mode) or not stat.S_ISDIR(st.st_mode):raise MakeFailed(f'{src} is not a directory')
        self.mkdirs(rel,stat.S_IMODE(st.st_mode)&0o777)
        for name in sorted(os.listdir(src)):
            if _bad_name(name):raise MakeFailed(f'{src}/{name!r}: unsupported name')
            s=src/name;r=f'{rel}/{name}';st=os.lstat(s)
            if stat.S_ISLNK(st.st_mode):self.symlink(r,os.readlink(s))
            elif stat.S_ISDIR(st.st_mode):self.copy_tree(s,r)
            elif stat.S_ISREG(st.st_mode):self.copy_file(s,r)
            else:raise MakeFailed(f'{s}: special file')
    def copy(self, src: Path, rel: str) -> None:
        self.mkdirs(rel.rsplit('/',1)[0])
        if Path(src).is_dir() and not Path(src).is_symlink():self.copy_tree(src,rel)
        else:self.copy_file(src,rel)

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

def _terminate_shielded(p: subprocess.Popen) -> None:
    """terminate_group with SIGTERM/SIGHUP/SIGINT blocked: a second signal cannot cut its wait short and skip the
    SIGKILL of the probe's group; it is delivered once the group is gone."""
    with _shielded():terminate_group(p)

def run_probe(c: Path, staging_parent: Path, environ, argv: list[str], task: str) -> dict:
    """argv[0] is a path relative to the copy C'; the process runs in its own empty E-probe directory."""
    home=Path(tempfile.mkdtemp(prefix=f'{task}-',dir=staging_parent))
    try:
        env,_=eprobe_env(environ,home,c)
        with subprocess.Popen([str(c/argv[0]),*argv[1:]],cwd=home,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE,start_new_session=True) as p:
            try:out,err=p.communicate(timeout=PROBE_TIMEOUT)
            except subprocess.TimeoutExpired:
                _terminate_shielded(p);raise MakeFailed(f'{" ".join(argv)} did not exit within {PROBE_TIMEOUT} s')
            except BaseException:
                _terminate_shielded(p);raise
    finally:
        with _shielded():problem=_remove_owned_dir(staging_parent,home.name)  # a signal here is raised after the directory is gone
        if problem:raise MakeFailed(f'E-probe directory not removed: {problem}')
    return {'argv':list(argv),'exit_code':p.returncode,'exit_text':out.decode('utf-8','replace'),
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

def _literals_present(path: Path, literals: Iterable[str]) -> dict[str,bool]:
    want={l:l.encode() for l in literals};found={l:False for l in want};keep=max(map(len,want.values()))-1;tail=b''
    fd=os.open(path,OPEN_FILE)
    try:
        while chunk:=os.read(fd,8*CHUNK):
            block=tail+chunk
            for l,b in want.items():found[l]=found[l] or b in block
            tail=block[-keep:] if keep else b''
    finally:os.close(fd)
    return found

def pi_guard(c: Path, package_rel: str) -> list[dict]:
    out=[]
    for f in PI_GUARD_FILES:
        p=c/package_rel/f
        if not p.is_file():continue
        for i,line in enumerate(p.read_text(encoding='utf-8',errors='replace').splitlines(),1):
            for name in PI_GUARD_NAMES:
                if name in line:out.append({'file':f'{package_rel}/{f}','line':i,'name':name})
    return out

# ---------------------------------------------------------------- make (decision 2, 制作)

def _prepare_root(root: Path) -> tuple[Path,Path]:
    root.mkdir(parents=True,exist_ok=True)
    out=[]
    for sub in ('.staging','.locks'):
        p=root/sub
        try:os.mkdir(p,0o755)
        except FileExistsError:pass
        st=os.lstat(p)
        if stat.S_ISLNK(st.st_mode) or not stat.S_ISDIR(st.st_mode):raise MakeFailed(f'{p} is not a directory')
        out.append(p)
    return out[0],out[1]

def _agent_record(src: Source, entries: dict[str,Entry], lines: list[str]) -> dict:
    prefixes=SUBTREES[src.agent]
    member=lambda rel:any(rel==p or rel.startswith(p+'/') for p in prefixes)
    mine=[e for e in sorted(entries.values(),key=lambda e:e.rel) if member(e.rel)]
    launcher_file=src.launcher_relpath if src.link_target is None else os.path.normpath(os.path.join('bin',src.link_target))
    return {'agent':src.agent,'source_launcher':str(src.launcher),'source_paths':[str(p) for p,_ in src.copy],
            'launcher_relpath':src.launcher_relpath,'launcher_sha256':entries[launcher_file].sha256,
            'implementation_relpath':src.implementation_relpath,'implementation_sha256':entries[src.implementation_relpath].sha256,
            'layout':src.layout,
            'files':[{'path':e.rel,'size':e.size,'mode':f'{e.mode:04o}','sha256':e.sha256} for e in mine if e.kind=='file'],
            'symlinks':[{'path':e.rel,'target':e.target} for e in mine if e.kind=='symlink'],
            'tree_sha256':closure_of([e.line for e in mine])}

def _probe_agent(c: Path, staging_parent: Path, environ, agent: str, task: str) -> dict:
    v=run_probe(c,staging_parent,environ,[f'bin/{agent}','--version'],task);v.pop('_stdout')
    if v['exit_code']!=0:raise MakeFailed(f'{agent} --version exited {v["exit_code"]}: {v["stderr"][-400:]}')
    line=version_line(v['exit_text'])
    if line is None:raise MakeFailed(f'{agent} --version printed no usable version line')
    sem=semver(line)
    if sem is None:raise MakeFailed(f'{agent} --version line {line!r} has no version token')
    helps={}
    for name,args in HELP[agent].items():
        h=run_probe(c,staging_parent,environ,[f'bin/{agent}',*args],task);raw=h.pop('_stdout')
        if h['exit_code']!=0:raise MakeFailed(f'{agent} {" ".join(args)} exited {h["exit_code"]}')
        h['help_text']=h['exit_text'];h['help_sha256']=hashlib.sha256(raw).hexdigest()
        h['s1b_help_sha256']=_s1b_help(agent,sem,name)
        h['matches_s1b']=None if h['s1b_help_sha256'] is None else h['s1b_help_sha256']==h['help_sha256']
        helps[name]=h
    flags_text=helps['exec_help' if agent=='codex' else 'help']['help_text']
    return {'version':v,'version_line':line,'semver':sem,'help':helps,
            'missing_flags':[f for f in REQUIRED[agent] if not flag_supported(flags_text,f)]}

def _make_in(staging: Staging, staging_parent: Path, root: Path, environ, sources: dict[str,Source], before: dict,
             task: str, made_at: str) -> dict:
    c=staging.path
    cfd=os.open(c,OPEN_DIR)
    try:
        os.fchmod(cfd,0o755)  # C' itself ends 0555 like every directory in it (mkdtemp makes 0700)
        for s in sources.values():
            for src,rel in s.copy:staging.copy(src,rel)
        staging.mkdirs('bin')
        for s in sources.values():
            if s.link_target is not None:staging.symlink(s.launcher_relpath,s.link_target)
        # The pre-scan before any mode change: only make's own entries, each its only link, get their write bits removed.
        pre=_scan_dir_fd(cfd,os.path.realpath(c))
        stray=_unregistered(pre,staging.registered)
        if stray:raise MakeFailed(f'unregistered entries in the staging copy: {", ".join(stray[:10])}')
        if pre.shared:raise MakeFailed(f'hard-linked entries in the staging copy: {", ".join(pre.shared[:10])}')
        finalize_modes(cfd,staging.registered,pre.idents)
        scan=_scan_dir_fd(cfd,os.path.realpath(c))
        stray=_unregistered(scan,staging.registered)
        if stray:raise MakeFailed(f'unregistered entries in the staging copy: {", ".join(stray[:10])}')
        if scan.problems:raise MakeFailed('the copy is not a valid snapshot: '+'; '.join(scan.problems[:10]))
        # Neutralisation preconditions are proven on the copies before any copy runs (decision 1, claude ④, pi ②).
        literals=_literals_present(c/'bin/claude',SWITCHES)
        if not all(literals.values()):
            raise Blocked(f'the Claude copy lacks {", ".join(k for k,v in literals.items() if not v)}: the updater switches are unproven')
        guard=pi_guard(c,sources['pi'].extra['package_rel'])
        if not any(g['name']=='PI_MANAGED_INSTALL_ROOT' for g in guard):
            raise Blocked(f'no PI_MANAGED_INSTALL_ROOT literal in {", ".join(PI_GUARD_FILES)} of the Pi copy')
        probes={a:_probe_agent(c,staging_parent,environ,a,task) for a in AGENTS}
        for a in AGENTS:
            if probes[a]['semver']!=sources[a].version:
                raise MakeFailed(f'the {a} copy reports {probes[a]["semver"]} but its source {sources[a].version_from} says {sources[a].version}')
        nv=run_probe(c,staging_parent,environ,['node/bin/node','--version'],task);nv.pop('_stdout')
        node_line=version_line(nv['exit_text'])
        if nv['exit_code']!=0 or node_line is None:raise MakeFailed(f'node --version exited {nv["exit_code"]}')
        after_scan=_scan_dir_fd(cfd,os.path.realpath(c))
        if after_scan.lines!=scan.lines:
            raise MakeFailed('a probe changed the copy: '+'; '.join(_differences(after_scan.lines,scan.lines)[:10]))
        after=observe(environ)
        if after!=before:raise MakeFailed('the user installation changed while make ran')
        lines=scan.lines;closure=closure_of(lines);entries={e.rel:e for e in scan.entries}
        snapshot_id=_id_for(made_at,closure);target=root/snapshot_id
        if os.path.lexists(target):raise MakeFailed(f'{target} already exists')
        _,removed=eprobe_env(environ,Path('/'),c)
        reg={'snapshot_id':snapshot_id,'made_at':made_at,'maker':{'tool':TOOL,'tool_sha256':tool_sha256()},
             'agents':{a:{**_agent_record(sources[a],entries,lines),'version_line':probes[a]['version_line'],'semver':probes[a]['semver']} for a in AGENTS},
             'node':{'version':node_line.strip(),'version_line':node_line,'semver':semver(node_line,v_prefix=True),
                     'sha256':entries['node/bin/node'].sha256,'relpath':'node/bin/node','source_path':str(sources['node'].real),
                     'exit_code':nv['exit_code'],'tree_sha256':_agent_record(sources['node'],entries,lines)['tree_sha256']},
             'closure_sha256':closure,'manifest':lines,
             'env_removed':removed,
             'env_set':{**ENV_SET,**{k:'<E-probe empty directory>' for k in ISOLATED},'PATH':"<C'>/bin:<C'>/node/bin:<inherited PATH>"},
             'probes':probes,'pi_guard':guard,'claude_switch_literals':literals,
             'user_install_observed':{'before':before,'after':after}}
        root_mode=stat.S_IMODE(os.fstat(cfd).st_mode)
        os.fchmod(cfd,root_mode|stat.S_IWUSR)  # snapshot.json, then rename (a moved directory updates its '..')
        data=(json.dumps(reg,ensure_ascii=False,indent=1)+'\n').encode('utf-8')
        sfd=os.open(SNAPSHOT_JSON,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o444,dir_fd=cfd)
        staging.registered.add(SNAPSHOT_JSON)
        try:
            view=memoryview(data)
            while view:view=view[os.write(sfd,view):]
            os.fsync(sfd)
        finally:os.close(sfd)
        with _shielded():  # the final path never holds a snapshot whose root is still writable
            os.rename(c,target);staging.path=None
            os.fchmod(cfd,root_mode);os.fsync(cfd)
        for d in (root,staging_parent):
            dfd=os.open(d,OPEN_DIR)
            try:os.fsync(dfd)
            finally:os.close(dfd)
    finally:os.close(cfd)
    v=verify(target)
    if v['result']!='OK':raise MakeFailed(f'made {target} but verify says {v["result"]}: {v["detail"]}')
    return {'status':'OK','snapshot_id':snapshot_id,'path':str(Path(os.path.realpath(target))),'closure_sha256':closure,
            'snapshot_json_sha256':v['snapshot_json_sha256']}

def _unregistered(scan: Scan, registered: set[str]) -> list[str]:
    """Entries in a staging scan that make did not create, snapshot.json included."""
    return sorted(scan.rels-registered|({SNAPSHOT_JSON} if scan.registration is not None and SNAPSHOT_JSON not in registered else set()))

def cleanup_staging(staging_parent: Path, staging: Staging) -> str|None:
    """Remove make's own staging directory by its exact registered path with the delete protocol: a pre-scan against
    the in-process registered set first; an unregistered entry (snapshot.json included) or a file with another link
    stops everything before any change."""
    name=staging.path.name
    if staging.path.parent!=staging_parent:return f'{staging.path} is not a direct child of {staging_parent}'
    pfd=os.open(staging_parent,OPEN_DIR)
    try:
        try:st=os.stat(name,dir_fd=pfd,follow_symlinks=False)
        except FileNotFoundError:return None
        if stat.S_ISLNK(st.st_mode) or not stat.S_ISDIR(st.st_mode):return f'{staging.path} is not a directory'
        def prescan(cfd):
            try:scan=_scan_dir_fd(cfd,str(staging.path))
            except OSError as e:return f'pre-scan: {e}',None
            stray=_unregistered(scan,staging.registered)
            if stray:return f'unregistered entries left in {staging.path}: {", ".join(stray[:10])}',None
            if scan.shared:return f'hard-linked entries left in {staging.path}: {", ".join(scan.shared[:10])}',None
            return None,scan
        return _remove_registered(pfd,name,staging.registered,prescan)[1]
    except OSError as e:return f'{staging.path}: {e}'
    finally:os.close(pfd)

SHIELDED=(signal.SIGTERM,signal.SIGHUP,signal.SIGINT)

@contextlib.contextmanager
def _shielded():
    """Defer SIGTERM/SIGHUP/SIGINT until the block is done: their handlers are swapped for a recorder, then restored,
    and each recorded signal is raised again for them. Handler-level, so it holds whichever thread the kernel delivers
    to (a signal mask covers the calling thread only); an ignored or non-Python disposition is left alone."""
    got=[];previous={}
    for s in SHIELDED:
        h=signal.getsignal(s)
        if h is not None and h!=signal.SIG_IGN:previous[s]=signal.signal(s,lambda signum,frame:got.append(signum))
    try:yield
    finally:
        for s,h in previous.items():signal.signal(s,h)
        for s in got:signal.raise_signal(s)

def make(root: Path, environ: Mapping[str,str], task: str='agent-snapshot', now: str|None=None) -> dict:
    """One call makes the whole snapshot of the three agents and Node; failure or a signal removes the staging
    directory by its registered exact path."""
    if not TASK.match(task):raise ValueError(f'task identifier {task!r} is not a plain name ({TASK.pattern})')
    root=Path(root);problems=root_problems(root)
    if problems:raise Blocked('; '.join(problems))
    made_at=(datetime.fromisoformat(now) if now else datetime.now(timezone.utc))
    made_at=(made_at if made_at.tzinfo else made_at.replace(tzinfo=timezone.utc)).astimezone(timezone.utc).isoformat()
    previous=install_termination_handlers()
    try:
        staging_parent,_=_prepare_root(root)
        sources=resolve_all(environ);before=observe(environ)
        staging=None
        try:
            with _shielded():  # a signal right after mkdtemp is raised inside the cleanup scope below
                staging=Staging(Path(tempfile.mkdtemp(prefix=f'{task}-{os.getpid()}-',dir=staging_parent)))
            return _make_in(staging,staging_parent,root,environ,sources,before,task,made_at)
        except BaseException as e:
            if staging is None or staging.path is None:raise
            with _shielded():problem=cleanup_staging(staging_parent,staging)
            if problem:raise MakeFailed(f'{type(e).__name__}: {e}; staging cleanup stopped: {problem}') from e
            raise
    finally:restore_handlers(previous)

# ---------------------------------------------------------------- CLI

def main(argv=None) -> int:
    p=argparse.ArgumentParser(description=__doc__,formatter_class=argparse.RawDescriptionHelpFormatter)
    sub=p.add_subparsers(dest='cmd',required=True)
    m=sub.add_parser('make');m.add_argument('--root',type=Path)
    m.add_argument('--task',default='agent-snapshot',type=lambda v:v if TASK.match(v) else p.error(f'--task must match {TASK.pattern}'))
    v=sub.add_parser('verify');v.add_argument('path',type=Path)
    d=sub.add_parser('delete');d.add_argument('--path',type=Path,required=True);d.add_argument('--root',type=Path)
    sub.add_parser('root')
    a=p.parse_args(argv)
    out=lambda data:print(json.dumps(data,ensure_ascii=False,indent=2))
    try:
        if a.cmd=='root':print(snapshot_root(os.environ));return 0
        if a.cmd=='verify':
            r=verify(a.path);out(r);return {'OK':0,'MODIFIED':1}.get(r['result'],3)
        root=a.root or snapshot_root(os.environ)
        if a.cmd=='make':out(make(root,os.environ,task=a.task));return 0
        r=delete(a.path,root);out(r);return 0 if r['status']=='DELETED' else 1
    except Blocked as e:out({'status':'BLOCKED','reason':str(e)});return 3
    except (MakeFailed,Terminated,OSError) as e:out({'status':'FAILED','reason':f'{type(e).__name__}: {e}'});return 1

if __name__=='__main__':sys.exit(main())
