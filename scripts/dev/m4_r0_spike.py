#!/usr/bin/env python3
"""M4-T03 slice R0, the pin spike (docs/adr/ADR-042.md decision 3, slice table row R0). Development only: never a
release-phase record, never measurement evidence, never a candidate PASS.

Superseded by the preparation command (scripts/product/m4measure/fixture/prepare.py, slice F1): it ran R0 and R0b
against their driver and helper, whose command lines F1 changed (the driver's --batches report, the helper's
immutable readback and backup), so it no longer runs as is; kept as the record of those runs and of their tests.

Under a new `mktemp -d -p <--tmp-parent>` root (the project disk, never /tmp) it unpacks the old-schema producer with
`git archive`, checks the tree and the sha256 of its 002 SQL and Cargo.lock, copies
scripts/product/m4measure/fixture/m4_fixture.rs in as an example and builds, each in an `env -i` environment that keeps
only PATH, HOME, CARGO_HOME, RUSTUP_HOME and CARGO_TARGET_DIR:

1. the old tree: `cargo build --release --locked --offline -p hoh-app --bin hoh --example m4_fixture`;
2. the SQLite helper (a copy of scripts/product/m4measure/sqlite-helper): its lock entries against the pin's, then
   `m4-sqlite version` against the crate's bundled sqlite3.h;
3. the candidate (`git archive HEAD`): `--bin hoh` (the m4_measure example is not delivered yet).

Then one fixture per `--fixture` size: built by the old driver, read back (user_version 2, no 003 object, the object
files against their artifact rows), backed up, `integrity_check`ed and read back again from the copy. Every elapsed
time is a CLOCK_MONOTONIC difference. The summary (JSON) and the build and run logs go to --log-dir, each named
`<--prefix>-<name>`; the root is removed at the end unless --keep. The fixtures fitted for the full estimate keep the
full fixture's density per run (10,000 events and 100 objects of 16 KiB per run of 10 iterations):

    python3 scripts/dev/m4_r0_spike.py --log-dir .hoh-dev/self-tests/m4t03 --tmp-parent "$(dirname "$PWD")" --prefix r0b \\
        --fixture minimal=1,2,1000,10 --fixture runs10=10,10,100000,1000 --fixture runs20=20,10,200000,2000 \\
        --fixture runs40=40,10,400000,4000
"""
from __future__ import annotations
import argparse, hashlib, json, os, re, shutil, subprocess, sys, tempfile, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# The old-schema producer (docs/adr/ADR-042.md decision 6, `old_schema_producer`).
PIN = {
    'commit': 'cc2c2df6fb2d5dccfdefc0af5d4170093f2223c2',
    'tree': '0a76ea48c6cef443956de61a17e5dc9a9c57c59d',
    'sql_002_sha256': '950b4e57403d8fca46625ff9def64987f0494134e1884b60d266ccab7174865b',
    'cargo_lock_sha256': '1e745cf42c9f5b03d83a425ebfd93b11e0bae5d1c68174ec42e9f025db0d0098',
}
PIN_FILES = {'contracts/sql/002_spec_drafting.sql': 'sql_002_sha256', 'Cargo.lock': 'cargo_lock_sha256'}
SQLITE_VERSION = '3.54.1'
SQLITE_CRATE = 'libsqlite3-sys-0.39.1'
# The full fixture of CR-028 §5.1 (CR28D-301) and its cap (seconds).
FULL = {'runs': 100, 'iterations': 10, 'events': 1_000_000, 'objects': 10_000, 'object_bytes': 16384}
FIXTURE_BUILD_CAP = 600
KEPT_ENV = ('PATH', 'HOME', 'CARGO_HOME', 'RUSTUP_HOME', 'CARGO_TARGET_DIR')


class SpikeError(Exception):
    pass


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''):
            h.update(block)
    return h.hexdigest()


def check_pin_files(tree: Path, pin: dict = PIN) -> dict:
    """The sha256 of each pinned file of the unpacked tree; SpikeError when one is missing or differs."""
    seen = {}
    for rel, key in PIN_FILES.items():
        path = tree / rel
        if path.is_symlink() or not path.is_file():
            raise SpikeError(f'{rel}: not a regular file of the unpacked tree')
        seen[rel] = sha256_file(path)
        if seen[rel] != pin[key]:
            raise SpikeError(f'{rel}: sha256 {seen[rel]} differs from the pin\'s {key} {pin[key]}')
    return seen


def lock_packages(text: str) -> dict:
    """The [[package]] entries of a Cargo.lock by (name, version): source, checksum and dependency list."""
    packages = {}
    for block in re.split(r'^\[\[package\]\]\s*$', text, flags=re.M)[1:]:
        fields = dict(re.findall(r'^(\w+) = "([^"]*)"\s*$', block, flags=re.M))
        deps = re.search(r'^dependencies = \[(.*?)\]', block, flags=re.M | re.S)
        fields['dependencies'] = sorted(re.findall(r'"([^"]+)"', deps.group(1))) if deps else []
        if 'name' not in fields or 'version' not in fields:
            raise SpikeError(f'a lock entry without name or version: {block.strip()[:80]}')
        packages[(fields['name'], fields['version'])] = fields
    return packages


def compare_locks(helper: str, pin: str, own: str = 'm4-sqlite') -> list:
    """Every registry package of the helper's lock, field by field equal to the pin's entry; SpikeError otherwise."""
    mine, theirs = lock_packages(helper), lock_packages(pin)
    checked = []
    for key, entry in sorted(mine.items()):
        if key[0] == own:
            continue
        other = theirs.get(key)
        if other is None:
            raise SpikeError(f'{key[0]} {key[1]}: not in the pin\'s Cargo.lock')
        for field in ('source', 'checksum', 'dependencies'):
            if entry.get(field) != other.get(field):
                raise SpikeError(f'{key[0]} {key[1]}: {field} {entry.get(field)!r} differs from the pin\'s '
                                 f'{other.get(field)!r}')
        checked.append(f'{key[0]} {key[1]}')
    if not any(name == 'libsqlite3-sys' for name, _ in mine):
        raise SpikeError('the helper\'s lock has no libsqlite3-sys')
    return checked


def header_source_id(text: str) -> str:
    """SQLITE_SOURCE_ID of a sqlite3.h."""
    found = re.findall(r'^#define SQLITE_SOURCE_ID\s+"([^"]+)"', text, flags=re.M)
    if len(found) != 1:
        raise SpikeError(f'sqlite3.h: {len(found)} SQLITE_SOURCE_ID definitions')
    return found[0]


def created_names(sql: str) -> set:
    """The tables, indexes, views and triggers a migration creates."""
    return set(re.findall(r'\bCREATE\s+(?:UNIQUE\s+)?(?:TABLE|INDEX|VIEW|TRIGGER)\s+(?:IF\s+NOT\s+EXISTS\s+)?(\w+)',
                          sql, flags=re.I))


def check_readback(readback: dict, forbidden: set, expect: dict) -> None:
    """user_version 2, none of `forbidden` in the schema, and the counts the driver reported."""
    if readback.get('user_version') != 2:
        raise SpikeError(f'user_version {readback.get("user_version")}, not 2')
    present = {row[1] for row in readback.get('schema', [])} & forbidden
    if present:
        raise SpikeError(f'003 objects in a 002 store: {sorted(present)}')
    if readback.get('journal_mode') != 'wal':
        raise SpikeError(f'journal_mode {readback.get("journal_mode")}, not wal')
    if readback.get('max_seq') != expect['watermark']:
        raise SpikeError(f'max seq {readback.get("max_seq")} differs from the store\'s watermark {expect["watermark"]}')
    tables = readback.get('tables', {})
    for table, at_least in expect.get('at_least', {}).items():
        if tables.get(table, 0) < at_least:
            raise SpikeError(f'{table}: {tables.get(table, 0)} rows, fewer than {at_least}')


def check_objects(readback: dict, project: Path, wanted: int) -> dict:
    """Each artifact row's object file under <project>/.hoh/objects: its bytes and sha256; the manifest digest."""
    objects = project / '.hoh' / 'objects'
    rows = readback.get('artifacts') or []
    lines = []
    for artifact_id, sha256, _path, size, _mime in rows:
        f = objects / 'sha256' / sha256[:2] / sha256
        if not f.is_file():
            raise SpikeError(f'artifact {artifact_id}: no object file {f}')
        if f.stat().st_size != size or sha256_file(f) != sha256:
            raise SpikeError(f'artifact {artifact_id}: object file {f} differs from its row')
        lines.append(f'{sha256} {size}')
    big = sum(1 for _a, _s, _p, size, _m in rows if size == FULL['object_bytes'])
    if big < wanted:
        raise SpikeError(f'{big} registered objects of {FULL["object_bytes"]} bytes, fewer than {wanted}')
    files = sorted(p for p in objects.rglob('*') if p.is_file())
    return {'artifact_rows': len(rows), 'object_files': len(files), f'objects_{FULL["object_bytes"]}': big,
            'manifest_sha256': hashlib.sha256('\n'.join(sorted(lines)).encode()).hexdigest()}


def extrapolate(timings: dict, size: dict, full: dict = FULL) -> dict:
    """Linear extrapolation of each timed component of a fixture to the full size by its own count ratio: run setup
    by runs, iterations by runs x iterations, events by events, objects by objects (bytes by objects x object_bytes),
    the backup and the integrity check by database bytes (taken as events'), plus the fixed rest unscaled."""
    ratio = {
        'setup': full['runs'] / size['runs'],
        'iterations': (full['runs'] * full['iterations']) / (size['runs'] * size['iterations']),
        'events': full['events'] / size['events'],
        'objects': (full['objects'] * full['object_bytes']) / (size['objects'] * size['object_bytes']),
        'backup': full['events'] / size['events'],
        'integrity': full['events'] / size['events'],
        'ends': full['runs'] / size['runs'],
    }
    parts = {k: timings.get(k, 0.0) * r for k, r in ratio.items()}
    parts['fixed'] = timings.get('fixed', 0.0)
    total = sum(parts.values())
    return {'ratios': ratio, 'parts_s': parts, 'total_s': total, 'cap_s': FIXTURE_BUILD_CAP,
            'fits': total <= FIXTURE_BUILD_CAP}


def scrubbed_env(target: Path) -> dict:
    home = os.environ['HOME']
    env = {'PATH': os.environ['PATH'], 'HOME': home,
           'CARGO_HOME': os.environ.get('CARGO_HOME') or f'{home}/.cargo',
           'RUSTUP_HOME': os.environ.get('RUSTUP_HOME') or f'{home}/.rustup',
           'CARGO_TARGET_DIR': str(target)}
    assert tuple(env) == KEPT_ENV
    return env


def run(argv: list, log: Path, *, cwd: Path | None = None, env: dict | None = None, check: bool = True) -> tuple:
    """argv's exit code, stdout and its CLOCK_MONOTONIC duration; stdout and stderr also go to `log`."""
    start = time.clock_gettime(time.CLOCK_MONOTONIC)
    p = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, text=True)
    elapsed = time.clock_gettime(time.CLOCK_MONOTONIC) - start
    with open(log, 'a', encoding='utf-8') as f:
        f.write(f'$ {" ".join(map(str, argv))}\n# cwd={cwd} exit={p.returncode} elapsed={elapsed:.3f}s\n')
        f.write(p.stdout[-200000:])
        f.write(p.stderr[-200000:])
    if check and p.returncode != 0:
        raise SpikeError(f'{argv[0]} {argv[1] if len(argv) > 1 else ""}: exit {p.returncode}; see {log}')
    return p.returncode, p.stdout, elapsed


def unpack(commit: str, dest: Path, log: Path) -> str:
    dest.mkdir()
    tree = subprocess.run(['git', '-C', str(ROOT), 'rev-parse', f'{commit}^{{tree}}'], capture_output=True, text=True,
                          check=True).stdout.strip()
    archive = subprocess.Popen(['git', '-C', str(ROOT), 'archive', commit], stdout=subprocess.PIPE)
    untar = subprocess.run(['tar', '-x', '-C', str(dest)], stdin=archive.stdout, capture_output=True)
    archive.stdout.close()
    if archive.wait() != 0 or untar.returncode != 0:
        raise SpikeError(f'git archive {commit} | tar: {untar.stderr.decode(errors="replace")}')
    with open(log, 'a', encoding='utf-8') as f:
        f.write(f'git archive {commit} -> {dest} (tree {tree})\n')
    return tree


def parse_size(spec: str) -> tuple:
    name, _, numbers = spec.partition('=')
    try:
        values = [int(v) for v in numbers.split(',')]
    except ValueError:
        values = []
    if not name or len(values) != 4 or min(values) < 1:
        raise argparse.ArgumentTypeError(f'{spec!r}: NAME=RUNS,ITERATIONS,EVENTS,OBJECTS')
    return name, dict(zip(('runs', 'iterations', 'events', 'objects'), values), object_bytes=FULL['object_bytes'])


def log_name(prefix: str, name: str) -> str:
    """The file name of log `name` under the run's prefix (`r0`, `r0b`, ...): one path component."""
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]*', prefix):
        raise SpikeError(f'log prefix {prefix!r}: letters, digits, _ . - only, not first')
    return f'{prefix}-{name}'


def fit_runs(points: list, full: dict = FULL) -> dict:
    """Extrapolation of the per-run parts (iterations and setup) from two fixtures of the same iterations per run and
    different run counts: the r-th run's cost taken as a + b*r (it grows with what the earlier runs left in the store),
    so R runs cost R*a + b*R*(R-1)/2; solved for a and b, then summed for the full run count. The other parts scale by
    their own count as in `extrapolate`. Linear in r is an assumption the two points cannot check; a third point would."""
    (r1, t1), (r2, t2) = sorted(points)
    if r1 == r2:
        raise SpikeError('fit_runs needs two different run counts')
    out = {}
    for part in ('iterations', 'setup'):
        y1, y2 = t1.get(part, 0.0), t2.get(part, 0.0)
        # y = R*a + b*R*(R-1)/2
        det = r1 * r2 * (r2 - 1) / 2 - r2 * r1 * (r1 - 1) / 2
        a = (y1 * r2 * (r2 - 1) / 2 - y2 * r1 * (r1 - 1) / 2) / det
        b = (r1 * y2 - r2 * y1) / det
        r = full['runs']
        out[part] = {'a_s': a, 'b_s': b, 'full_s': r * a + b * r * (r - 1) / 2}
    return out


def build_all(root: Path, logs, summary: dict) -> dict:
    env_old = scrubbed_env(root / 'target-old')
    old = root / 'old'
    tree = unpack(PIN['commit'], old, logs('unpack.log'))
    if tree != PIN['tree']:
        raise SpikeError(f'{PIN["commit"]}: tree {tree}, not the pin\'s {PIN["tree"]}')
    summary['pin'] = {'tree': tree, 'files': check_pin_files(old)}
    driver = ROOT / 'scripts/product/m4measure/fixture/m4_fixture.rs'
    example = old / 'crates/hoh-app/examples/m4_fixture.rs'
    example.parent.mkdir(exist_ok=True)
    shutil.copyfile(driver, example)
    summary['pin']['m4_fixture_sha256'] = sha256_file(example)
    argv = ['cargo', 'build', '--release', '--locked', '--offline', '-p', 'hoh-app', '--bin', 'hoh',
            '--example', 'm4_fixture']
    _, _, t = run(argv, logs('build-old.log'), cwd=old, env=env_old)
    out = Path(env_old['CARGO_TARGET_DIR']) / 'release'
    builds = {'old': {'argv': argv, 'env': sorted(env_old), 'elapsed_s': t,
                      'hoh_sha256': sha256_file(out / 'hoh'),
                      'm4_fixture_sha256': sha256_file(out / 'examples/m4_fixture')}}
    # The helper: a copy of the tracked package, its lock against the pin's, then the linked library.
    helper = root / 'helper'
    shutil.copytree(ROOT / 'scripts/product/m4measure/sqlite-helper', helper)
    checked = compare_locks((helper / 'Cargo.lock').read_text(), (old / 'Cargo.lock').read_text())
    env_helper = scrubbed_env(root / 'target-helper')
    argv = ['cargo', 'build', '--release', '--locked', '--offline']
    _, _, t = run(argv, logs('build-helper.log'), cwd=helper, env=env_helper)
    sqlite = Path(env_helper['CARGO_TARGET_DIR']) / 'release/m4-sqlite'
    _, out_v, _ = run([str(sqlite), 'version'], logs('helper.log'))
    version = json.loads(out_v)
    headers = sorted(Path(env_helper['CARGO_HOME']).glob(f'registry/src/*/{SQLITE_CRATE}/sqlite3/sqlite3.h'))
    if not headers:
        raise SpikeError(f'no {SQLITE_CRATE}/sqlite3/sqlite3.h under CARGO_HOME')
    source_ids = {header_source_id(h.read_text(encoding='utf-8', errors='replace')) for h in headers}
    if version['libversion'] != SQLITE_VERSION or {version['sourceid']} != source_ids:
        raise SpikeError(f'm4-sqlite links {version}, not {SQLITE_VERSION} {source_ids}')
    usage = {}
    for args in ([], ['vacuum', 'x'], ['backup', 'a'], ['readback', 'x'], ['integrity', str(root / 'missing.db')]):
        code, _, _ = run([str(sqlite), *args], logs('helper.log'), check=False)
        usage[' '.join(args) or '(none)'] = code
    if usage != {'(none)': 2, 'vacuum x': 2, 'backup a': 2, 'readback x': 2, 'integrity ' + str(root / 'missing.db'): 1}:
        raise SpikeError(f'm4-sqlite argument handling: {usage}')
    builds['helper'] = {'argv': argv, 'env': sorted(env_helper), 'elapsed_s': t, 'sha256': sha256_file(sqlite),
                        'version': version, 'header_source_id': sorted(source_ids), 'lock_checked': checked,
                        'usage_exit_codes': usage}
    # The candidate: this checkout's HEAD.
    cand = root / 'candidate'
    head = subprocess.run(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], capture_output=True, text=True,
                          check=True).stdout.strip()
    unpack(head, cand, logs('unpack.log'))
    env_cand = scrubbed_env(root / 'target-candidate')
    argv = ['cargo', 'build', '--release', '--locked', '--offline', '-p', 'hoh-app', '--bin', 'hoh']
    _, _, t = run(argv, logs('build-candidate.log'), cwd=cand, env=env_cand)
    builds['candidate'] = {'commit': head, 'argv': argv, 'env': sorted(env_cand), 'elapsed_s': t,
                           'hoh_sha256': sha256_file(Path(env_cand['CARGO_TARGET_DIR']) / 'release/hoh'),
                           'note': 'example m4_measure not delivered yet: --bin hoh only'}
    builds['total_s'] = sum(b['elapsed_s'] for b in builds.values() if isinstance(b, dict))
    summary['builds'] = builds
    return {'hoh': out / 'hoh', 'driver': out / 'examples/m4_fixture', 'sqlite': sqlite,
            'forbidden': created_names((old / 'contracts/sql/003_ui_observability.sql').read_text())}


def fixture(root: Path, logs, tools: dict, name: str, size: dict) -> dict:
    project = root / f'fixture-{name}'
    project.mkdir()
    log = logs(f'fixture-{name}.log')
    argv = [str(tools['driver']), 'build', '--project', str(project), '--hoh', str(tools['hoh']),
            '--runs', str(size['runs']), '--iterations', str(size['iterations']), '--events', str(size['events']),
            '--objects', str(size['objects']), '--object-bytes', str(size['object_bytes'])]
    _, out, built = run(argv, log, env={'PATH': os.environ['PATH'], 'HOME': os.environ['HOME']})
    report = json.loads(out.strip().splitlines()[-1])
    db = project / '.hoh' / 'state.db'
    leftovers = sorted(p.name for p in db.parent.iterdir() if p.name.startswith('state.db-'))
    _, out, t_read = run([str(tools['sqlite']), 'readback', '--fixture', str(db)], log)
    source = json.loads(out)
    check_readback(source, tools['forbidden'], {'watermark': report['watermark'], 'at_least': {
        'runs': size['runs'], 'iterations': size['runs'] * size['iterations'], 'events': size['events']}})
    objects = check_objects(source, project, size['objects'])
    copy = root / f'fixture-{name}-copy.db'
    _, out, t_backup = run([str(tools['sqlite']), 'backup', str(db), str(copy)], log)
    pages = json.loads(out)
    _, out, t_integrity = run([str(tools['sqlite']), 'integrity', str(copy)], log)
    _, out, _ = run([str(tools['sqlite']), 'readback', '--fixture', str(copy)], log)
    if json.loads(out) != source:
        raise SpikeError(f'{name}: the backup\'s readback differs from the source\'s')
    digest = hashlib.sha256(json.dumps(source, sort_keys=True).encode()).hexdigest()
    timings = dict(report['timings_s'])
    timings.update(backup=t_backup, integrity=t_integrity)
    return {'size': size, 'argv': argv, 'driver_wall_s': built, 'driver_report': report,
            'wal_files_after_close': leftovers, 'db_bytes': db.stat().st_size, 'backup': pages,
            'readback': {k: source[k] for k in ('user_version', 'journal_mode', 'max_seq', 'tables')},
            'readback_sha256': digest, 'readback_s': t_read, 'objects': objects, 'timings_s': timings,
            'fixture_build_s': built + t_backup, 'extrapolated': extrapolate(timings, size)}


def fit_per_run(series: list, full: dict = FULL) -> dict:
    """Least-squares fit of one fixture's per-run seconds (the driver's `per_run`: [seconds, watermark] of run r, in
    order) to a + b*r, summed for the full run count: a cross-check of `fit_runs` from inside one build."""
    if len(series) < 2:
        raise SpikeError('fit_per_run needs at least two runs')
    n = len(series)
    xs = list(range(n))
    ys = [float(row[0]) for row in series]
    mx, my = sum(xs) / n, sum(ys) / n
    b = sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / sum((x - mx) ** 2 for x in xs)
    a = my - b * mx
    r = full['runs']
    return {'a_s': a, 'b_s': b, 'runs': n, 'full_s': r * a + b * r * (r - 1) / 2}


def density(size: dict) -> tuple:
    """Events and objects per run, and iterations per run, of a fixture size."""
    return (size['events'] / size['runs'], size['objects'] / size['runs'], size['iterations'])


def full_estimate(fixtures: dict) -> dict | None:
    """The full fixture's estimate. The per-run parts (iterations and setup) are fitted with `fit_runs` over the two
    largest run counts among the fixtures of more than one run and the full iterations per run, which must all have
    the same events and objects per run (the fit reads growth with earlier runs, not with density); every other such
    fixture is a check of the fit (its measured parts against the fitted model). The other parts scale by their own
    count from the fixture with the most events (`extrapolate`); the largest fitted fixture's per-run series, when the
    driver reported one, is fitted on its own as a cross-check (`fit_per_run`)."""
    if not fixtures:
        return None
    biggest = max(fixtures.values(), key=lambda f: f['size']['events'])
    linear = extrapolate(biggest['timings_s'], biggest['size'])
    parts = {k: v for k, v in linear['parts_s'].items() if biggest['timings_s'].get(k) or k == 'fixed'}
    fit = [f for f in fixtures.values() if f['size']['runs'] > 1 and f['size']['iterations'] == FULL['iterations']]
    if len({density(f['size']) for f in fit}) > 1:
        raise SpikeError(f'fixtures of different density per run cannot be fitted together: '
                         f'{sorted({density(f["size"]) for f in fit})}')
    by_runs = {f['size']['runs']: f for f in fit}
    method = 'linear by count (one run count)'
    fitted, checks, per_run, fitted_runs = None, {}, None, []
    if len(by_runs) >= 2:
        fitted_runs = sorted(by_runs)[-2:]
        fitted = fit_runs([(r, by_runs[r]['timings_s']) for r in fitted_runs])
        for part in ('iterations', 'setup'):
            parts[part] = fitted[part]['full_s']
        for r in sorted(set(by_runs) - set(fitted_runs)):
            checks[r] = {part: {'measured_s': by_runs[r]['timings_s'].get(part, 0.0),
                                'predicted_s': r * fitted[part]['a_s'] + fitted[part]['b_s'] * r * (r - 1) / 2}
                         for part in ('iterations', 'setup')}
        series = by_runs[fitted_runs[-1]].get('driver_report', {}).get('per_run')
        if series:
            per_run = fit_per_run(series)
        method = f'per-run parts fitted over runs {fitted_runs}, the rest linear by count'
    total = sum(parts.values())
    return {'method': method, 'from': biggest['size'], 'parts_s': parts, 'fitted': fitted, 'fitted_runs': fitted_runs,
            'checks': checks, 'per_run_fit': per_run, 'total_s': total, 'cap_s': FIXTURE_BUILD_CAP,
            'fits': total <= FIXTURE_BUILD_CAP, 'margin_s': FIXTURE_BUILD_CAP - total,
            'naive_linear_total_s': linear['total_s']}


def main(argv: list | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--log-dir', type=Path, required=True)
    p.add_argument('--fixture', type=parse_size, action='append', default=[],
                   help='NAME=RUNS,ITERATIONS,EVENTS,OBJECTS (16 KiB objects); repeatable')
    p.add_argument('--tmp-parent', type=Path, required=True, help='where the measurement root is made (project disk)')
    p.add_argument('--keep', action='store_true', help='keep the measurement root')
    p.add_argument('--prefix', default='r0', help='the log files\' name prefix (default r0)')
    a = p.parse_args(argv)
    log_name(a.prefix, 'x')
    a.log_dir.mkdir(parents=True, exist_ok=True)

    def logs(name: str) -> Path:
        return a.log_dir / log_name(a.prefix, name)

    root = Path(tempfile.mkdtemp(prefix='m4t03-r0-spike-', dir=a.tmp_parent))
    summary = {'root': str(root), 'pin_constants': PIN, 'full': FULL, 'fixtures': {}}
    status = 0
    try:
        tools = build_all(root, logs, summary)
        for name, size in a.fixture:
            summary['fixtures'][name] = fixture(root, logs, tools, name, size)
        summary['extrapolation'] = full_estimate(summary['fixtures'])
    except SpikeError as e:
        summary['error'] = str(e)
        status = 1
    finally:
        if not a.keep:
            shutil.rmtree(root, ignore_errors=True)
        summary['root_removed'] = not root.exists()
        logs('spike-summary.json').write_text(json.dumps(summary, indent=1, default=str) + '\n')
    print(json.dumps({'status': status, 'error': summary.get('error'), 'summary': str(logs('spike-summary.json'))}))
    return status


if __name__ == '__main__':
    sys.exit(main())
