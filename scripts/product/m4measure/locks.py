"""The two machine-wide locks of the M4 measurement (CR-028 §5.1, C1; CTO decisions Q1, Q3, Q4).

1. The development test slot (the flock pre-pr and run_check callers take, docs/19 BT-03).
2. The D4 measurement lock (`MACHINE_MEASURE`): one inode on /run/lock, created at boot by the tmpfiles.d policy
   `MACHINE_CONF` that scripts/dev/test-infra.sh installs. The policy is this host's registration: without it the host
   is not a measurement host (GitHub CI) and the shared wrapper is a recorded no-op (Q4); with it a missing file, another
   owner/mode or another inode than the first one registered under this boot_id is a facility FAILURE (Q3). Nothing
   here creates, unlinks or replaces the machine lock. The policy also names this host's slot and per-boot inode
   registry (`# hoh-m4-locks slot=<path> registry=<path>`, written by test-infra from HOH_TEST_SLOT): no source
   carries a machine-specific path.

The measurement wrapper takes both exclusively, slot first, within one wait budget of 30 s; ordinary loads take the D4
lock shared. A descendant of the exclusive holder proves the inheritance from the kernel, never from the environment
string alone: the holder named by HOH_M4_LOCKS is its ancestor with the same start time, each lock path still has the
named inode, and the holder's own open file holds that inode's WRITE flock (/proc/<pid>/fdinfo, which lists the locks
owned by that open file only). run_check closes inherited descriptors, so the proof does not need them.

The fixture seam (`LockSet.fixture`) puts the same files under a test's own directory; it can never name the machine
paths, its records say gate=false, and only it may lower the wait budget (inventory §2.2).
"""
from __future__ import annotations
import dataclasses, fcntl, grp, json, os, pwd, stat, time
from pathlib import Path
from proc import alive_as, ancestors, boot_id, start_time  # noqa: F401  (start_time re-exported for tests)
from deadline import Deadline, now as clock_now

MACHINE_MEASURE = '/run/lock/hoh-m4-measure.lock'
MACHINE_CONF = '/etc/tmpfiles.d/hoh-m4-measure.conf'
TOPOLOGY = '# hoh-m4-locks '
WAIT_CAP = 30.0
REGISTRY_WAIT = WAIT_CAP  # the registry's LOCK_EX wait when the caller gives no deadline (M4T03F1-002)
POLL = 0.05


class FacilityError(Exception):
    """The registered measurement facility is not as registered: a FAIL, never a skip."""


class RegistryBusy(FacilityError):
    """The per-boot inode registry stayed locked past the caller's deadline (M4T03F1-002): nothing was registered.
    `records` holds the registry's wait record (lock "registry", acquired_mono None, waited_s)."""

    def __init__(self, record: dict):
        super().__init__(f'the lock registry {record["path"]} was not free within {record["waited_s"]} s')
        self.records = [record]


class InheritError(Exception):
    """HOH_M4_LOCKS is present but the kernel does not confirm it: fail closed."""


class Busy(Exception):
    def __init__(self, records):
        super().__init__('MEASUREMENT_BUSY')
        self.records = records


def topology(conf: Path) -> dict:
    """slot= and registry= of the policy's topology line, or {} (no policy, or a policy that does not name them)."""
    try:
        text = Path(conf).read_text()
    except FileNotFoundError:
        return {}
    for line in text.splitlines():
        if line.startswith(TOPOLOGY):
            return dict(part.split('=', 1) for part in line[len(TOPOLOGY):].split() if '=' in part)
    return {}


@dataclasses.dataclass(frozen=True)
class LockSet:
    slot: Path | None
    measure: Path
    conf: Path
    registry: Path | None
    gate: bool

    @staticmethod
    def machine() -> 'LockSet':
        """The machine's pair as its policy registers it; slot and registry are None where no policy names them."""
        top = topology(Path(MACHINE_CONF))
        as_path = lambda key: Path(top[key]) if top.get(key) else None  # noqa: E731
        return LockSet(as_path('slot'), Path(MACHINE_MEASURE), Path(MACHINE_CONF), as_path('registry'), True)

    @staticmethod
    def fixture(directory: Path) -> 'LockSet':
        d = Path(directory).resolve()
        m = LockSet.machine()
        reserved = {Path(p).parent.resolve() for p in (m.slot, m.measure, m.conf, m.registry) if p}
        if d in reserved:
            raise ValueError(f'a fixture lock directory cannot be a machine lock directory: {d}')
        return LockSet(d / 'slot.lock', d / 'measure.lock', d / 'tmpfiles.conf', d / 'registry.jsonl', False)

    def describe(self) -> dict:
        return {'slot': str(self.slot), 'measure': str(self.measure), 'policy': str(self.conf),
                'registry': str(self.registry), 'gate': self.gate}


def fixture_init(ls: LockSet) -> None:
    """The fixture's test-infra: both lock files and a policy naming this user, as the machine's tmpfiles entry does."""
    if ls.gate:
        raise ValueError('fixture_init never touches the machine locks')
    ls.slot.parent.mkdir(parents=True, exist_ok=True)
    for path, mode in ((ls.slot, 0o644), (ls.measure, 0o664)):
        if not path.exists():
            path.write_text('')
        os.chmod(path, mode)
    user, group = pwd.getpwuid(os.getuid()).pw_name, grp.getgrgid(os.getgid()).gr_name
    ls.conf.write_text(f'# fixture policy\n{TOPOLOGY}slot={ls.slot} registry={ls.registry}\n'
                       f'f {ls.measure} 0664 {user} {group} -\n')


def policy(ls: LockSet) -> dict | None:
    """The tmpfiles.d `f` line for the measurement lock: mode, user and group it must have, or None if not registered."""
    try:
        text = ls.conf.read_text()
    except FileNotFoundError:
        return None
    for line in text.splitlines():
        parts = line.split()
        if len(parts) >= 5 and parts[0] == 'f' and parts[1] == str(ls.measure):
            try:
                return {'mode': int(parts[2], 8), 'uid': pwd.getpwnam(parts[3]).pw_uid,
                        'gid': grp.getgrnam(parts[4]).gr_gid, 'line': line}
            except (KeyError, ValueError) as exc:
                raise FacilityError(f'{ls.conf}: the measurement lock entry {line!r} is malformed ({exc})') from None
    raise FacilityError(f'{ls.conf} has no "f {ls.measure} ..." entry')


def check_facility(ls: LockSet, deadline: float | None = None) -> dict:
    """Registration state of the measurement lock; raises FacilityError when a registered facility is not compliant,
    RegistryBusy when the registry is not free by `deadline` (default: REGISTRY_WAIT from now)."""
    fac = inspect_facility(ls)
    if fac['registered']:
        fac.update(register_inode(ls, fac['lock'], deadline))
    return fac


def inspect_facility(ls: LockSet) -> dict:
    """The policy and the measurement lock file against it, without the registry (no lock taken); FacilityError when a
    registered facility is not compliant."""
    rule = policy(ls)
    if rule is None:
        return {'registered': False, 'locks': ls.describe(),
                'note': f'not a measurement host: no lock policy {ls.conf} (Q4)'}
    if ls.slot is None or ls.registry is None:
        raise FacilityError(f'{ls.conf} does not name the slot and the registry ("{TOPOLOGY}slot=... registry=...")')
    try:
        st = os.lstat(ls.measure)
    except FileNotFoundError:
        raise FacilityError(f'measurement lock {ls.measure} is missing on a registered host') from None
    if not stat.S_ISREG(st.st_mode):
        raise FacilityError(f'measurement lock {ls.measure} is not a regular file')
    if stat.S_IMODE(st.st_mode) != rule['mode']:
        raise FacilityError(f'measurement lock {ls.measure} has mode {stat.S_IMODE(st.st_mode):o}, policy {rule["mode"]:o}')
    if st.st_uid != rule['uid'] or st.st_gid != rule['gid']:
        raise FacilityError(f'measurement lock {ls.measure} is owned by {st.st_uid}:{st.st_gid}, policy {rule["uid"]}:{rule["gid"]}')
    lock = {'path': str(ls.measure), 'dev': st.st_dev, 'ino': st.st_ino, 'uid': st.st_uid, 'mode': f'{rule["mode"]:o}'}
    return {'registered': True, 'locks': ls.describe(), 'policy': rule['line'], 'lock': lock}


def _registry_lock(fd: int, path: Path, deadline: float) -> dict:
    """LOCK_EX on the registry, polled until `deadline`: its wait record, or RegistryBusy."""
    rec = {'lock': 'registry', 'path': str(path), 'requested_mono': time.monotonic(), 'acquired_mono': None,
           'waited_s': 0.0}
    got = Deadline(deadline).wait(lambda: try_flock(fd), POLL)
    if got.ok:
        rec['acquired_mono'] = got.at
        rec['waited_s'] = round(got.at - rec['requested_mono'], 3)
        return rec
    if got.value:   # M4T03R23-100 pattern a: taken only after the deadline is not taken by it
        fcntl.flock(fd, fcntl.LOCK_UN)
    rec['waited_s'] = round(got.at - rec['requested_mono'], 3)
    raise RegistryBusy(rec)


def try_flock(fd: int) -> bool:
    """One non-blocking LOCK_EX attempt."""
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except BlockingIOError:
        return False


def register_inode(ls: LockSet, lock: dict, deadline: float | None = None) -> dict:
    """The lock's inode against the first one registered under this boot_id (appended when there is none), under the
    registry's LOCK_EX taken by `deadline` (default: REGISTRY_WAIT from now; RegistryBusy after it)."""
    boot = boot_id()
    deadline = time.monotonic() + REGISTRY_WAIT if deadline is None else deadline
    fd = os.open(ls.registry, os.O_RDWR | os.O_CREAT | os.O_APPEND | os.O_CLOEXEC, 0o644)
    try:
        wait = _registry_lock(fd, ls.registry, deadline)
        try:
            rows = [json.loads(line) for line in Path(ls.registry).read_text().splitlines() if line.strip()]
            first = next((r for r in rows if r['boot_id'] == boot and r['path'] == str(ls.measure)), None)
            if first is not None:
                first = {'dev': int(first['dev']), 'ino': int(first['ino'])}
        except (ValueError, KeyError, TypeError) as exc:
            raise FacilityError(f'the lock registry {ls.registry} is malformed ({type(exc).__name__}: {exc}); it is '
                                f'never rewritten here') from None
        if first is None:
            os.write(fd, (json.dumps({'boot_id': boot, 'path': str(ls.measure), 'dev': lock['dev'], 'ino': lock['ino'],
                                      'at': time.time(), 'by': os.getpid()}) + '\n').encode())
            state = 'new'
        elif (first['dev'], first['ino']) != (lock['dev'], lock['ino']):
            raise FacilityError(f'measurement lock {ls.measure} inode {lock["dev"]}:{lock["ino"]} differs from the '
                                f'first registration {first["dev"]}:{first["ino"]} under boot {boot}')
        else:
            state = 'match'
    finally:
        os.close(fd)
    return {'boot_id': boot, 'registration': state, 'registry': wait}


def wait_cap(ls: LockSet, requested: float | None) -> float:
    if requested is None:
        return WAIT_CAP
    if ls.gate and requested != WAIT_CAP:
        raise ValueError('the machine locks keep the production 30 s admission budget')
    if not 0 < requested <= WAIT_CAP:
        raise ValueError('a wait cap is in (0, 30] s')
    return requested


@dataclasses.dataclass
class Held:
    slot_fd: int
    measure_fd: int
    records: list

    def close(self) -> dict:
        """DC-PK1-LIFE P4 (PK1-R-307): both holders cleared first, then each lock descriptor released in its own
        boundary (Linux releases it whatever its close returned: never retried); a close that failed never skips the
        other one and is returned in `faults` (step, errno, text), in order, for the caller's record."""
        at = time.monotonic()
        fds = [(name, getattr(self, name)) for name in ('slot_fd', 'measure_fd')]
        self.slot_fd = self.measure_fd = -1
        faults = []
        for name, fd in fds:
            if fd < 0:
                continue
            try:
                os.close(fd)
            except OSError as exc:
                faults.append({'lock': name, 'step': 'lock close', 'errno': exc.errno, 'text': str(exc)})
        out = {'closed_mono': at, 'closed_wall': time.time(), 'pid': os.getpid()}
        if faults:
            out['faults'] = faults
        return out


def _take(path: Path, flags: int, deadline: float, name: str, records: list) -> int | None:
    """The lock's descriptor once its flock is taken by `deadline` (the caller's Held owns it from then), else None;
    every refusal closes it here."""
    bound = Deadline(deadline)
    fd = os.open(path, flags, 0o644)
    try:
        st = os.fstat(fd)
    except BaseException:
        os.close(fd)
        raise
    rec = {'lock': name, 'path': str(path), 'dev': st.st_dev, 'ino': st.st_ino, 'fd': fd, 'pid': os.getpid(),
           'requested_mono': time.monotonic(), 'requested_wall': time.time(), 'acquired_mono': None,
           'acquired_wall': None, 'waited_s': 0.0}
    records.append(rec)
    got = bound.wait(lambda: try_flock(fd), POLL)
    if got.ok:
        rec.update(acquired_mono=got.at, acquired_wall=time.time())
        rec['waited_s'] = round(got.at - rec['requested_mono'], 3)
        return fd
    # M4T03R23-100 pattern a: an attempt that succeeded only after the deadline is no admission (closing the
    # descriptor releases the lock again).
    rec['waited_s'] = round(got.at - rec['requested_mono'], 3)
    if got.value:
        rec['taken_after_deadline_mono'] = got.at
    os.close(fd)
    rec['fd'] = None
    return None


def acquire_exclusive(ls: LockSet, cap: float | None = None, expect: dict | None = None,
                      deadline: float | None = None) -> Held:
    """Slot, then the D4 lock, exclusively, both within `cap` seconds in total (and by `deadline`, the end of the
    caller's admission budget, when given); Busy if not."""
    limit = time.monotonic() + wait_cap(ls, cap)
    deadline = limit if deadline is None else min(deadline, limit)
    records: list = []
    slot = _take(ls.slot, os.O_RDWR | os.O_CREAT | os.O_CLOEXEC, deadline, 'slot', records)
    if slot is None:
        raise Busy(records)
    measure = _take(ls.measure, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC, deadline, 'measure', records)
    if measure is None:
        os.close(slot)
        records[0]['released_mono'] = time.monotonic()
        raise Busy(records)
    if expect and (records[1]['dev'], records[1]['ino']) != (expect['dev'], expect['ino']):
        os.close(slot)
        os.close(measure)
        raise FacilityError('the measurement lock changed between its registration check and its open')
    return Held(slot, measure, records)


def _lock_lines(pid: int):
    base = Path(f'/proc/{pid}/fdinfo')
    for entry in base.iterdir():
        try:
            text = entry.read_text()
        except OSError:
            continue
        for line in text.splitlines():
            if line.startswith('lock:'):
                yield entry.name, line.split()[1:]


def holds_lock(pid: int, path: Path | str, write: bool, dev_ino: tuple[int, int] | None = None) -> bool:
    """Whether an open file of `pid` holds a FLOCK on `path`'s inode (WRITE when `write`), by /proc/<pid>/fdinfo."""
    if dev_ino is None:
        st = os.stat(path)
        dev_ino = (st.st_dev, st.st_ino)
    want = (os.major(dev_ino[0]), os.minor(dev_ino[0]), dev_ino[1])
    try:
        for _fd, f in _lock_lines(pid):
            if len(f) < 6 or f[1] == '->' or f[1] != 'FLOCK':
                continue
            if write and f[3] != 'WRITE':
                continue
            major, minor, ino = f[5].split(':')
            if (int(major, 16), int(minor, 16), int(ino)) == want:
                return True
    except OSError:
        return False
    return False


def export_context(ls: LockSet, held: Held, exec_id: str, guardian: dict | None = None) -> str:
    rec = {r['lock']: r for r in held.records}
    return json.dumps({'v': 1, 'exec_id': exec_id, 'owner': {'pid': os.getpid(), 'start': start_time(os.getpid())},
                       'slot': {'path': str(ls.slot), 'dev': rec['slot']['dev'], 'ino': rec['slot']['ino']},
                       'measure': {'path': str(ls.measure), 'dev': rec['measure']['dev'], 'ino': rec['measure']['ino']},
                       'guardian': guardian}, separators=(',', ':'))


def verify_inherited(env) -> dict:
    """The verified exclusive context named by env['HOH_M4_LOCKS']; InheritError if any part is not confirmed."""
    raw = env.get('HOH_M4_LOCKS')
    if raw is None:
        raise InheritError('no HOH_M4_LOCKS')
    try:
        ctx = json.loads(raw)
        owner, exec_id = ctx['owner'], ctx['exec_id']
        entries = {name: ctx[name] for name in ('slot', 'measure')}
        pid, start = int(owner['pid']), str(owner['start'])
    except (ValueError, KeyError, TypeError) as exc:
        raise InheritError(f'HOH_M4_LOCKS is malformed: {exc}') from None
    if (pid, start) not in ancestors():
        raise InheritError(f'lock holder {pid} (start {start}) is not an ancestor of this process')
    for name, e in entries.items():
        try:
            st = os.stat(e['path'])
        except OSError as exc:
            raise InheritError(f'{name} lock {e["path"]}: {exc}') from None
        if (st.st_dev, st.st_ino) != (e['dev'], e['ino']):
            raise InheritError(f'{name} lock {e["path"]} inode {st.st_dev}:{st.st_ino} is not the named {e["dev"]}:{e["ino"]}')
        if not holds_lock(pid, e['path'], write=True, dev_ino=(st.st_dev, st.st_ino)):
            raise InheritError(f'lock holder {pid} does not hold the {name} lock {e["path"]}')
    guardian = ctx.get('guardian')
    if guardian:
        g = (int(guardian['pid']), str(guardian['start']))
        if not alive_as(*g):
            raise InheritError(f'guardian {g[0]} is gone')
        for name, e in entries.items():
            if not holds_lock(g[0], e['path'], write=True, dev_ino=(e['dev'], e['ino'])):
                raise InheritError(f'guardian {g[0]} does not hold the {name} lock {e["path"]}')
    m = LockSet.machine()
    machine = (entries['slot']['path'], entries['measure']['path']) == (str(m.slot), str(m.measure))
    return {'exec_id': exec_id, 'gate': machine, 'owner': {'pid': pid, 'start': start}, **entries, 'guardian': guardian}
