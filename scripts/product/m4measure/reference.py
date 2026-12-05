"""ADR-042 decision 6: preflight hard matching, observation-only software versions and reference merge.

Runtime affinities and cgroup limits are required reference keys, compared by the runtime envelope sampler (R2).
No unobserved backend class is guessed: a missing sysfs readback fails closed. A device-mapper or md
device with slaves is a stack of those slaves, at most eight levels deep; a null member fails closed.
A sysfs read in the block backend that raises OSError or RuntimeError fails closed the same way,
keeping the top device's rotational once that device is known.
C5 records it without comparing.
"""
from __future__ import annotations
import json, os, platform, re, subprocess, tomllib
from pathlib import Path
from fixture import pin
from proc import boot_id, write_json
import owned

GIT_S = 60       # one git read of the pinned old commit
VERSION_S = 10   # one `--version` of a tool of the reference environment

PREFLIGHT_KEYS = ('cpu_family', 'cpu_model', 'topology', 'physical_memory_bytes', 'mount_source', 'fs_type',
                  'backend_class', 'build_profile', 'release_opt_level', 'release_lto')
HARD_KEYS = (*PREFLIGHT_KEYS, 'allowed_cpus', 'memory_max', 'memory_swap_max', 'cpu_quota')


def pin_values():
    return {'commit': pin.COMMIT, 'tree': pin.TREE, 'sql_002_sha256': pin.SQL_002_SHA256,
            'cargo_lock_sha256': pin.CARGO_LOCK_SHA256}


def release_profile(repo: Path):
    p = tomllib.loads((repo / 'Cargo.toml').read_text()).get('profile', {}).get('release', {})
    return {'build_profile': 'release', 'release_opt_level': p.get('opt-level', 3), 'release_lto': p.get('lto', False)}


def verify_helper_lock(repo: Path):
    old = owned.run(['git', 'show', pin.COMMIT + ':Cargo.lock'], cwd=repo, capture_output=True, text=True, check=True,
                    timeout=GIT_S)
    packages = {p['name']: p for p in tomllib.loads(old.stdout)['package']}
    helper = tomllib.loads((repo / 'scripts/product/m4measure/sqlite-helper/Cargo.lock').read_text())
    return [p['name'] for p in helper['package'] if 'source' in p and
            any(p.get(k) != packages.get(p['name'], {}).get(k) for k in ('version', 'checksum', 'source'))]


def compare(reference: dict, hard: dict, *, feasibility=False):
    out = {'reference': reference, 'hard': hard, 'profile_id': reference.get('profile_id'),
           'match': 'not_compared', 'mismatches': [], 'feasibility': feasibility, 'exit': 0}
    missing = fixture_missing(reference)
    if missing:
        return dict(out, reason='REFERENCE_INCOMPLETE', missing=missing, exit=1)
    if feasibility:
        return out
    expected = reference.get('hard_match', {})
    missing = [k for k in HARD_KEYS if expected.get(k) is None]
    if missing:
        return dict(out, reason='REFERENCE_INCOMPLETE', missing=missing, exit=1)
    mismatches = [{'key': k, 'expected': expected[k], 'actual': hard.get(k)} for k in PREFLIGHT_KEYS if hard.get(k) != expected[k]]
    return dict(out, match='mismatch' if mismatches else 'hard', mismatches=mismatches,
                reason='REFERENCE_ENV_MISMATCH' if mismatches else None, exit=78 if mismatches else 0)


def fixture_missing(reference):
    """CR-042: C5 also needs a real fixture identity and a positive verifier limit, capped at 600 seconds. The admission
    (formal and feasibility alike) requires every reference field a phase reads (C5-FIX3, C5-REF-OSP): fixture_verify
    step 4 reads old_schema_producer, which must equal fixture/pin.py, so a reference without it fails here, before any
    phase, never at step 4 after release_build."""
    missing = []
    if reference.get('old_schema_producer') != pin_values():
        missing.append('old_schema_producer (must equal fixture/pin.py)')
    if not isinstance(reference.get('fixture'), str) or not re.fullmatch('[0-9a-f]{64}', reference['fixture']):
        missing.append('fixture')
    root = reference.get('fixture_root')
    if not isinstance(root, str) or not root or not Path(root).is_absolute():
        missing.append('fixture_root')
    limits = reference.get('phase_limits')
    limit = limits.get('fixture_verify') if isinstance(limits, dict) else None
    if type(limit) is not int or not 0 < limit <= 600:
        missing.append('phase_limits.fixture_verify')
    return missing


def read(path):
    try:
        return Path(path).read_text().strip()
    except OSError:
        return None


def _sysfs_text(path):
    """One sysfs file, or None when the read raises OSError or RuntimeError."""
    try:
        return Path(path).read_text().strip()
    except (OSError, RuntimeError):
        return None


def version(argv):
    try:
        p = owned.run(argv, capture_output=True, text=True, timeout=VERSION_S)
        return {'exit': p.returncode, 'text': (p.stdout or p.stderr).strip()[:1000]}
    except (OSError, subprocess.TimeoutExpired) as exc:
        return {'error': str(exc)}


# The outermost stack is level 1. One more level (depth index 8) fails closed.
_STACK_LEVELS = 8


def mount(root, sysfs=None):
    """Mount identity of `root` and the block device's rotational.

    `sysfs` defaults to `/sys`. A plain disk, or a partition of one, is that disk's `device`
    vendor, model and type, as before. A device with no `device/` directory and a non-empty
    `slaves/` directory (device-mapper or md) is a stack; its rotational is its own
    `queue/rotational`.
    """
    source, fs_type, dev = _mount_fields(root)
    backend, rotational = block_backend(Path('/sys') if sysfs is None else Path(sysfs), dev)
    return {'mount_source': source, 'fs_type': fs_type, 'backend_class': backend}, rotational


def _mount_fields(root):
    root = Path(root).resolve()
    choices = []
    for line in Path('/proc/self/mountinfo').read_text().splitlines():
        before, after = line.split(' - ', 1)
        fields, fs = before.split(), after.split()
        unescape = lambda s: re.sub(r'\\([0-7]{3})', lambda m: chr(int(m[1], 8)), s)
        point = Path(unescape(fields[4]))
        if root == point or point in root.parents:
            choices.append((len(point.parts), unescape(fs[1]), fs[0], fields[2]))
    if not choices:
        raise ValueError(f'no mount readback for {root}')
    _, source, fs_type, dev = max(choices)
    return source, fs_type, dev


def _canonical(value):
    return json.dumps(value, sort_keys=True, separators=(',', ':'))


def block_backend(sysfs, dev, depth=0):
    """Backend class and rotational of block device `dev` (`major:minor`) under `sysfs`."""
    try:
        root = Path(sysfs).resolve()
        block = (root / 'dev' / 'block' / str(dev)).resolve()
    except (OSError, RuntimeError):
        return None, None
    if not block.is_relative_to(root):
        return None, None
    return _backend_at(block, root, depth)


def _slaves(block):
    """Resolved slave directories, `[]` when there are none, or None when one cannot be read."""
    directory = block / 'slaves'
    try:
        if not directory.is_dir():
            return []
        found = []
        for entry in directory.iterdir():
            resolved = entry.resolve()
            if not resolved.exists():
                return None
            found.append(resolved)
        return found
    except (OSError, RuntimeError):
        return None


def _disk_backend(block):
    backend = {k: _sysfs_text(block / 'device' / k) for k in ('vendor', 'model', 'type')}
    return backend if any(v is not None for v in backend.values()) else None


def _stack_name(block):
    name = _sysfs_text(block / 'dm' / 'name')
    if name is None:
        name = _sysfs_text(block / 'md' / 'level')
    return name


def _backend_at(block, root, depth):
    while True:
        try:
            has_device = (block / 'device').exists()
        except (OSError, RuntimeError):
            return None, _sysfs_text(block / 'queue/rotational')
        if has_device:
            return _disk_backend(block), _sysfs_text(block / 'queue/rotational')
        slaves = _slaves(block)
        rotational = _sysfs_text(block / 'queue/rotational')
        if slaves is None:
            return None, rotational
        if slaves:
            if depth >= _STACK_LEVELS:
                return None, rotational
            members = []
            for slave in slaves:
                if not slave.is_relative_to(root):
                    return None, rotational
                member, _member_rotational = _backend_at(slave, root, depth + 1)
                if member is None:
                    return None, rotational
                members.append(member)
            members.sort(key=_canonical)
            return {'stack': block.name, 'name': _stack_name(block), 'members': members}, rotational
        parent = block.parent
        if parent == block or not parent.is_relative_to(root):
            return None, None
        block = parent


def observe(repo: Path, root: Path):
    cpu = {}
    for line in Path('/proc/cpuinfo').read_text().split('\n\n')[0].splitlines():
        if ':' in line:
            k, v = line.split(':', 1)
            cpu[k.strip()] = v.strip()
    topology = []
    for p in sorted(Path('/sys/devices/system/cpu').glob('cpu[0-9]*'), key=lambda p: int(p.name[3:])):
        topology.append({'cpu': int(p.name[3:]), **{k: read(p / 'topology' / k)
                        for k in ('physical_package_id', 'core_id', 'thread_siblings_list')}})
    mem = re.search(r'^MemTotal:\s+(\d+) kB', Path('/proc/meminfo').read_text(), re.M)
    disk, rotational = mount(root)
    hard = {'cpu_family': cpu.get('cpu family'), 'cpu_model': cpu.get('model'), 'topology': topology,
            'physical_memory_bytes': int(mem[1])*1024 if mem else None, **disk, **release_profile(repo)}
    stat = os.statvfs(root)
    observed = {'kernel': platform.release(), 'architecture': platform.machine(), 'rustc': version(['rustc', '--version']),
                'locale': version(['locale']), 'tmux': version(['tmux', '-V']), 'ssh': version(['ssh', '-V']),
                'os_patch': read('/etc/os-release'), 'boot_id': boot_id(), 'avail_bytes': stat.f_bavail*stat.f_frsize,
                'rotational': rotational, 'terminal': {'name': None, 'reason': "no TUI in this candidate's measure"}}
    return hard, observed


def merge(source: Path, environment: Path):
    reference = json.loads(source.read_text())
    env = json.loads(environment.read_text())
    env['m4_reference'] = reference.get('m4_reference', reference)
    write_json(environment, env)


def identity_directory(evidence: Path) -> Path:
    """Mount identity is the measurement root's parent (HOH_M4_OUT). The evidence directory is
    that root only when it is HOH_M4_OUT; with no measurement root, read the evidence directory."""
    evidence = Path(evidence).resolve()
    out = os.environ.get('HOH_M4_OUT')
    if not out:
        return evidence
    root = Path(out).resolve()
    if evidence == root:
        return evidence
    return root.parent


def preflight(environment: Path, evidence: Path, say):
    import collect, locks, phases
    feasibility = os.environ.get('HOH_M4_FEASIBILITY') == '1'
    ref = phases.reference(environment)
    hard, observed = observe(Path(__file__).resolve().parents[3], identity_directory(evidence))
    rec = compare(ref, hard, feasibility=feasibility)
    rec['observed'] = observed
    try:
        ctx = locks.verify_inherited(os.environ)
        rec.update(gate=ctx['gate'], mode='gate' if ctx['gate'] else 'component')
    except locks.InheritError as exc:
        rec.update(gate=False, mode='component', exit=1, reason='LOCK_INHERITANCE_FAILED', error=str(exc))
    collect.subrecord(evidence, 'reference', rec, [])
    if rec.get('reason'):
        say(rec['reason'])
    return rec['exit']
