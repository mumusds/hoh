"""Per-subcase records and the EXIT collector of m4-measurements.json (CR-028 §5.1 M4A-1502; inventory §2.1 D-f).

Every subcase (busy, noise, cleanup, phases, ...) writes its own `$HOH_EVIDENCE_DIR/m4/<name>/record.json` with its
input, assertions, sub-results and the relative path and sha256 of each raw file it kept in the same check directory:
no two writers share a file. The collector merges them once into `$HOH_EVIDENCE_DIR/m4-measurements.json`, re-hashing
every file; a file outside the evidence directory, a changed digest or an existing merged file is refused (never
an import of another execution's results, never an overwrite).
"""
from __future__ import annotations
import json, os, re, secrets, time
from pathlib import Path
from proc import now, sha256_file, write_json

NAME = re.compile(r'^[a-z0-9][a-z0-9_.-]{0,63}$')
PASTE = 'paste-rss'   # paste_round.ROUND: TEST-015-03's release sub-case


class CollectError(Exception):
    pass


def relative(evidence: Path, path: Path) -> str:
    ev, path = evidence.resolve(), Path(path).absolute()
    if '..' in path.parts or any(p.is_symlink() for p in [path, *path.parents] if p != ev):
        raise CollectError(f'{path}: symlink or parent traversal')
    p = path.resolve()
    if os.path.islink(path) or not p.is_file():
        raise CollectError(f'{path} is not a regular file')
    try:
        return p.relative_to(ev).as_posix()
    except ValueError:
        raise CollectError(f'{path} is outside the evidence directory {ev}') from None


MODES = ('gate', 'component')


def check_mode(record) -> None:
    """Every subcase says whether it is gate evidence (M4A-2001): `gate` (bool) and `mode` (gate|component, matching)."""
    if not isinstance(record, dict) or not isinstance(record.get('gate'), bool) or record.get('mode') not in MODES \
            or record['gate'] != (record['mode'] == 'gate'):
        raise CollectError('a subcase record needs gate (true/false) and the matching mode (gate|component): '
                           f'{ {k: record.get(k) for k in ("gate", "mode")} if isinstance(record, dict) else record!r}')


def subrecord(evidence: Path, name: str, record: dict, raw: list[Path]) -> Path:
    if not NAME.match(name):
        raise CollectError(f'bad subcase name {name!r}')
    check_mode(record)
    run = begin(evidence)
    files = [{'path': relative(evidence, f), 'sha256': sha256_file(f)} for f in raw]
    out = Path(evidence) / 'm4' / name / 'record.json'
    if out.exists():
        raise CollectError(f'{out} exists: one record per subcase and execution')
    write_json(out, {'subcase': name, 'at': now()['wall'], 'run': run, 'record': record, 'files': files})
    return out


def begin(evidence: Path, start: bool = False) -> dict:
    """One execution identity shared by all writers; a copied record is never a record of this run. `start` is the
    execution's own beginning (`m4measure begin`, cargo-tests.sh): without HOH_M4_EXEC_ID a marker already there is an
    earlier execution's, never joined (M4T03R1-106); the writers after it meet at the marker it wrote."""
    evidence = Path(evidence)
    evidence.mkdir(parents=True, exist_ok=True)
    marker = evidence / '.m4-run.json'
    expected = os.environ.get('HOH_M4_EXEC_ID')
    if marker.exists():
        relative(evidence, marker)
        run = json.loads(marker.read_text())
        if expected and run['exec_id'] != expected:
            raise CollectError('old execution identity in evidence directory')
        if start and not expected:
            raise CollectError('old execution marker in evidence directory: a run without HOH_M4_EXEC_ID starts in a '
                               'fresh evidence directory')
        return run
    if any((evidence / 'm4').glob('*/record.json')) or any((evidence / 'm4/phases').glob('*.json')) or any((evidence / 'm4/sse').glob('*.json')):
        raise CollectError('old run records without this execution identity')
    run = {'exec_id': expected or secrets.token_hex(12), 'nonce': secrets.token_hex(16), 'started': now(),
           'wrapper_started_mono': float(os.environ['HOH_M4_STARTED_MONO']) if 'HOH_M4_STARTED_MONO' in os.environ else None}
    try:
        with marker.open('x') as f:
            json.dump(run, f)
    except FileExistsError:
        # The execution's own start lost the exclusive create: another writer owns this marker. Joining it would make
        # this start a second execution under the winner's identity (LOW18-R-156). Later writers (start=False) rendezvous.
        if start:
            raise CollectError('lost the exclusive create of the execution marker: this start is refused') from None
        # Parallel debug subcases meet here. Their common integration parent normally initialized it already.
        for _ in range(100):
            try:
                return begin(evidence)
            except ValueError:
                time.sleep(.01)
        raise CollectError('execution marker was not completed') from None
    return run


def bound_json(evidence: Path, path: Path, data: dict) -> None:
    write_json(path, dict(data, run=begin(evidence)))


def read_bound(evidence: Path, path: Path) -> dict:
    relative(evidence, path)
    data = json.loads(path.read_text())
    if data.get('run') != begin(evidence):
        raise CollectError(f'{path}: old run identity')
    return data


def _read_subcase(evidence, rec_path):
    rec = read_bound(evidence, rec_path)
    check_mode(rec.get('record'))
    if rec['subcase'] != rec_path.parent.name:
        raise CollectError(f'{rec_path}: subcase name does not match path')
    for f in rec['files']:
        checked_file(evidence, f)
    rec['record_path'] = relative(evidence, rec_path)
    rec['record_sha256'] = sha256_file(rec_path)
    return rec


def _subcases(evidence, *, deriving=False, require_gate=True):
    """Strict for sealing. During derivation also publish explicit failures
    for refused T05, paste and T10 inputs and missing proofs, without merging refused data.
    """
    import t10_rows
    subcases = {}
    evaluation = paste = None
    for path in sorted((evidence / 'm4').glob('*/record.json')):
        name = path.parent.name
        try:
            rec = _read_subcase(evidence, path)
            if name == 't05':
                import t05_round
                evaluation = t05_round.validate(evidence, rec, require_gate=require_gate)
            elif name == PASTE:
                import paste_round
                paste = paste_round.validate(evidence, rec, require_gate=require_gate)
            subcases[name] = rec
        except (CollectError, KeyError, TypeError, ValueError, OSError, AttributeError, RecursionError) as exc:
            if not deriving:
                if name in ('t05', 't05-replay', PASTE) and not isinstance(exc, CollectError):
                    raise CollectError(f'invalid {name} subcase') from exc
                raise
            if name in ('t05', 't05-replay'):
                evaluation = dict(status='FAIL', reason='OBSERVATION_INVALID')
            elif name == PASTE:
                paste = dict(status='FAIL', reason='OBSERVATION_INVALID')
            elif name in t10_rows.CASES + t10_rows.SUPPORT:
                subcases[name] = None     # refused, as distinct from never published
            elif name not in ('reference', 'admission', 'teardown'):
                raise
    return subcases, evaluation, paste


def read_subcases(evidence: Path) -> dict:
    """Standalone diagnostics can inspect a component. Never use it for gate rows."""
    return _subcases(evidence, require_gate=False)[0]


def t05_record(evidence: Path, record: dict, resources: list) -> None:
    """One block round, after the ledger closes. No driver claims and no SSE sample names."""
    directory = evidence / 'm4/t05/expected'
    _round_record(evidence, 't05', record, resources, directory)


def paste_record(evidence: Path, record: dict, resources: list) -> None:
    """The paste round, after its ledger closes, with the raw files it was judged from (paste_round.FILES)."""
    _round_record(evidence, PASTE, record, resources, evidence / 'm4' / PASTE)


def paste_rows(evidence: Path, subcases: dict, decision: dict | None) -> tuple[list, list]:
    """TEST-015-03's release row and its sample descriptors: none without a record (derive: SUBSCENARIO_MISSING)."""
    if decision is None:
        return [], []
    import judge, paste_round
    files = [dict(ref, lines=len((evidence / ref['path']).read_bytes().splitlines()))
             for ref in subcases.get(PASTE, {}).get('files', [])]
    row = judge.measured_row('TEST-015-03', paste_round.SUB, paste_round.PATH, decision, files)
    return [row], judge.descriptors(row)


def _round_record(evidence: Path, name: str, record: dict, resources: list, directory: Path) -> None:
    from owned import all_ended
    record['resources'] = resources
    if not resources or not all_ended(resources):
        record.update(status='FAIL', reason='PATH_STOP', cause=record.get('reason'))
    elif any((row.get('stop') or {}).get('ok') is not True for row in resources if row['kind'] == 'host'):
        record.update(status='FAIL', reason='HOST_STOP', cause=record.get('reason'))
    files = sorted(directory.iterdir()) if directory.exists() else []
    subrecord(evidence, name, record, files)


def checked_file(evidence: Path, ref: dict) -> Path:
    if not isinstance(ref.get('path'), str) or Path(ref['path']).is_absolute() or '..' in Path(ref['path']).parts:
        raise CollectError('absolute or parent path in artifact reference')
    p = evidence / ref['path']
    if relative(evidence, p) != ref['path'] or sha256_file(p) != ref['sha256']:
        raise CollectError(f'{ref["path"]}: sha256 or path differs from its subrecord')
    return p


def release_data(evidence: Path):
    import derive
    rows, descriptors, raw = [], [], {}
    for path in derive.PATHS:
        record = evidence / 'm4/sse' / (path + '.json')
        if not record.exists():
            continue
        data = read_bound(evidence, record)
        for r in data['rows']:
            sub = r['subscenario']
            if r['path'] != path or sub not in derive.SSE:
                raise CollectError(f'{record}: unexpected release subscenario/path')
            samples = []
            ref = r.get('samples')
            if ref:
                p = checked_file(evidence, ref)
                contents = p.read_bytes()
                samples = [json.loads(line) for line in contents.splitlines() if line.strip()]
                if any(s.get('subscenario') != sub or s.get('path') != path for s in samples):
                    raise CollectError(f'{p}: sample belongs to another subscenario/path')
                raw[ref['path']] = contents
            decision = derive.evaluate(sub, samples, r['facts'])
            rows.append(dict(decision, test_id='TEST-064-05', subscenario=sub, path=path))
            descriptors.append({'subscenario': sub, 'path': path, 'file': ref['path'] if ref else relative(evidence, record),
                'sha256': sha256_file(evidence / ref['path']) if ref else sha256_file(record),
                'lines': len(samples), 'reason': decision.get('reason')})
    for sub in derive.SSE:
        for path in derive.PATHS:
            if not any(d['subscenario'] == sub and d['path'] == path for d in descriptors):
                descriptors.append({'subscenario': sub, 'path': path, 'file': None, 'sha256': None,
                                    'lines': 0, 'reason': 'not_executed'})
    return rows, descriptors, raw


def inputs(evidence: Path, *, deriving=False, require_gate=True):
    run = begin(evidence)
    subs, t05, paste = _subcases(evidence, deriving=deriving, require_gate=require_gate)
    phases = [read_bound(evidence, p) for p in sorted((evidence / 'm4/phases').glob('*.json'))]
    for phase in phases:
        if phase.get('fixture_record'):
            try:
                checked_file(evidence, phase['fixture_record'])
                actual = (subs.get('fixture') or {}).get('record', {}).get('mismatches')
                if phase.get('mismatches') != actual:
                    raise CollectError('fixture phase mismatches differ from the verified record')
            except (CollectError, KeyError, TypeError, OSError, AttributeError):
                if not deriving:
                    raise
                subs['fixture'] = None
    import phases as phase_module
    phases.sort(key=lambda p: phase_module.PHASES.index(p['phase']))
    release, samples, raw = release_data(evidence)
    rows, descriptors = paste_rows(evidence, subs, paste)
    release, samples = release + rows, samples + descriptors
    return run, subs, phases, release, samples, raw, t05


def collect(evidence: Path) -> dict:
    import derive, phases as phase_module
    evidence = Path(evidence)
    targets = [evidence / n for n in ('m4-measurements.json', 'm4-environment.json', 'm4-samples.jsonl')]
    if any(t.exists() or t.is_symlink() for t in targets):
        raise CollectError('a merged target exists: the collector runs once per execution')
    # Seal validated T05 components for diagnostics. Only derivation requires a gate observation.
    run, subcases, phases, _release, samples, raw, _t05 = inputs(evidence, require_gate=False)
    reference = subcases.get('reference', {}).get('record', {})
    env = {'schema_version': '1', 'profile_id': None, 'match': 'not_compared', 'mismatches': [], 'hard': {},
           'reference': {}, 'envelope': [], 'observed': {}, 'builds': {}, **reference}
    for name in ('builds', 'envelope', 'fixture'):
        source = evidence / 'm4' / (name + '.json')
        if source.exists():
            env[name] = read_bound(evidence, source).get(name)
            if name == 'fixture':
                for key in ('manifest', 'record'):
                    if env[name].get(key):
                        checked_file(evidence, env[name][key])
    candidate = env.get('builds', {}).get('candidate', {})
    if candidate:
        env['release_binary_sha256'] = candidate['binaries']['hoh']['sha256']
    env['observed'].setdefault('terminal', {'name': None, 'reason': "no TUI in this candidate's measure"})
    failed = next((p for p in phases if p.get('status') == 'FAIL'), None)
    for name in phase_module.PHASES:
        if not any(p['phase'] == name for p in phases):
            reason = ('PHASE_TIMEOUT_EARLIER' if failed.get('reason') == 'PHASE_TIMEOUT' else 'PHASE_FAILED_EARLIER') if failed else \
                ('MEASUREMENT_NOISE' if 'HOH_M4_LOCKS' not in os.environ and name != 'debug_integration' else 'not_executed')
            phases.append({'phase': name, 'status': 'not_measured' if os.environ.get('HOH_M4_FEASIBILITY') == '1' else 'not_executed', 'reason': reason,
                           **({'cause_phase': failed['phase']} if failed else {}),
                           **({'classes': ['lock_coverage_unverifiable']} if reason == 'MEASUREMENT_NOISE' else {})})
    phases.sort(key=lambda p: phase_module.PHASES.index(p['phase']))
    for p in phases:
        p['name'] = p['phase']
        p['started_mono'] = (p.get('started') or {}).get('mono')
        p['ended_mono'] = (p.get('ended') or p.get('stopped') or {}).get('mono')
    teardown = subcases.get('teardown', {}).get('record', {})
    final = subcases.get('admission', {}).get('record', {})
    derived = evidence / 'm4/derive.json'
    timing = read_bound(evidence, derived) if derived.exists() else {}
    phase_seconds = sum(p.get('elapsed_seconds', 0) for p in phases)
    first = run.get('wrapper_started_mono')
    if first is None:
        first = min((p['started_mono'] for p in phases if p['started_mono'] is not None), default=None)
    handoff = max(0, teardown['teardown_started_mono'] - first - phase_seconds) if first is not None and 'teardown_started_mono' in teardown else None
    work = phase_seconds + handoff if handoff is not None else None
    cleanup = max(0, time.monotonic() - teardown['teardown_started_mono']) if 'teardown_started_mono' in teardown else None
    merged = {'schema_version': '0.1', 'collected': now()['wall'], 'subcases': subcases, 'phases': phases,
        'required': derive.REQUIRED, 'samples': samples, 'post_seal': {'exec_id': run['exec_id']},
        'totals': {'work_seconds': work, 'work_budget': 3000, 'margin_seconds': 3600-work if work is not None else None,
            'handoff_seconds': handoff, 'teardown_seconds': teardown.get('elapsed_s'),
            'derive_seconds': timing.get('elapsed_seconds'), 'cleanup_seconds': cleanup,
            'schedule_margin_seconds': 3600-work-cleanup if work is not None and cleanup is not None else None},
        'window_end_mono': final.get('window_end_mono')}
    # All inputs are checked before any seal file is created. No synthetic sample is ever added.
    with targets[2].open('xb') as f:
        for data in raw.values():
            f.write(data)
            if data and not data.endswith(b'\n'):
                f.write(b'\n')
    write_json(targets[1], env)
    write_json(targets[0], merged)
    return merged


def derive_files(evidence: Path, say) -> int:
    import derive, t10_rows
    started = time.monotonic()
    _run, subcases, phases, release, _samples, _raw, t05 = inputs(evidence, deriving=True)
    path = evidence / 'test-results.jsonl'
    debug = [json.loads(l) for l in path.read_text().splitlines() if l.strip()] if path.exists() else []
    # An imported block row in the debug input can never supply a release observation.
    prefix = 'm4_measure::test_012_01_blocks_'
    if any(r['name'].startswith(prefix) for r in debug):
        t05 = dict(status='FAIL', reason='DUPLICATE_ROW')
        debug = [r for r in debug if not r['name'].startswith(prefix)]
    if any(r['name'].startswith('m4_measure::') for r in debug):
        raise CollectError('release results already derived: no rerun or imported results')
    sub = lambda name: subcases.get(name, {}).get('record')
    rows, code = derive.derive(debug, release, wrapped='HOH_M4_LOCKS' in os.environ, phases=phases,
                              reference=sub('reference'), teardown=sub('teardown'), admission_record=sub('admission'),
                              t05=t05, t10=t10_rows.read(evidence, subcases, phases))
    for p in phases:
        if p.get('status') == 'FAIL' and (p['phase'] != 'debug_integration' or p.get('reason')):
            say(f'PHASE_FAILED phase={p["phase"]} reason={p.get("reason")}')
    reasons = {json.loads(r['detail']).get('reason') for r in rows if r.get('detail', '').startswith('{')}
    for marker in ('MEASUREMENT_NOISE', 'REFERENCE_ENV_MISMATCH', 'DRY_RUN_LIMITS'):
        if marker in reasons:
            say(marker)
    # This is the one documented merge of the debug result file, before sealing. Originals remain in the cargo log.
    with path.open('w') as f:
        for r in rows:
            f.write(json.dumps(r) + '\n')
    bound_json(evidence, evidence / 'm4/derive.json', {'exit': code, 'elapsed_seconds': time.monotonic()-started})
    return code
