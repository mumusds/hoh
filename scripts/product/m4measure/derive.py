"""ADR-042 decisions 2/5: tracked obligations and independent release result derivation.

R2 writes m4/sse/<path>.json as {rows: [{subscenario, path, samples: {path, sha256}, facts: {...}}]}.
`facts` contains observations (seq sets, input event seqs, clocks, auth, stream limits), never an accepted verdict.
The collector verifies the files before calling evaluate(); derive() accepts only its evaluated rows. Future task
owners extend REQUIRED in code; neither a driver's claim nor the frozen environment can reduce these obligations.

`bound_replay` is the one reader of a TUI run's replay.json (DC-T10S2B-OBS r6 A1.7): the report tui_bind.bind_run bound
in the measure phase, from the evidence directory alone, with everything the binding held held again (Amendment 8 C16).
"""
from __future__ import annotations
import hashlib, json, math, os
from pathlib import Path, PurePosixPath
import admission, collect, t10_rows, tui_chain

PATHS = ('service', 'scope')
SSE = ('sse_fast', 'sse_slow', 'sse_reconnect', 'sse_conflict')
T05 = 'TEST-012-01'
T05_KINDS = ('message', 'task', 'tool', 'diff', 'test', 'evidence', 'decision', 'handoff')
REQUIRED = {
    'TEST-064-05': {'owner': 'M4-T03', 'debug': ['test_064_05_uncommitted_invisible',
        'test_064_05_byte_bounded_batches', 'test_064_05_conflict_409', 'test_064_05_env_mismatch_skipped_78'],
        'release': [[s, p] for s in SSE for p in PATHS]},
    T05: {'owner': 'M4-T05', 'debug': [
        't05::test_012_01_parametric_block_producer_markers_and_frame_bounds',
        't05::test_012_01_eight_kinds_product_pty_retained_bounds_and_draft',
        't05::test_012_01_t05_driver_captures_replays_and_restores_socket',
        't05::test_012_01_seventh_role_and_eight_product_blocks',
        'test_012_01_env_mismatch_skipped_78'],
        'release': [['blocks_' + kind, 't05-blocks'] for kind in T05_KINDS]},
    'TEST-015-03': {'owner': 'M4-T07', 'debug': ['test_015_03_' + name for name in (
        'a_later_session_of_an_attempt_moves_no_delivered_text_at_its_h',
        'a_non_send_input_command_padded_with_json_whitespace_to_3_mib_is_400_before_any_write',
        'a_prompt_text_that_would_overflow_its_frame_or_the_context_budget_is_carried_as_a_file',
        'a_refused_request_keeps_the_draft_and_writes_nothing',
        'a_session_of_two_runs_has_the_delivered_texts_of_both',
        'a_text_sent_from_this_terminal_is_the_block_a_reopened_one_and_the_focus_show',
        'an_8_mib_send_input_is_read_to_its_limit_and_one_byte_more_is_400',
        'an_attempts_timeline_has_a_text_from_its_delivery_on_and_keeps_its_pages',
        'an_open_focus_gets_each_delivered_text_once_as_a_reopened_one_shows_it',
        'an_unreadable_file_or_a_digest_mismatch_rejects_a_prompt_carried_input_explicitly',
        'an_unreadable_file_or_a_digest_mismatch_rejects_the_input_explicitly',
        'each_adapter_sends_inline_up_to_256_kib_and_a_reference_for_1_mib',
        'equal_segments_at_two_offsets_are_shown_and_exported_by_offset',
        'focus_expands_the_accepted_text_of_a_file_delivery_for_each_adapter',
        'legal_paste_ctrl_c_and_slash_are_data',
        'low_space_before_the_file_keeps_an_accepted_input_queued_with_the_diagnostic',
        'paste_of_exactly_one_mib_waits_for_enter_and_one_byte_more_is_refused',
        'paste_split_at_utf8_crlf_and_marker_boundaries',
        'the_prompt_carries_an_inline_text_as_itself_and_a_file_text_as_its_reference_once_after_low_space',
        'the_same_text_twice_is_two_blocks_in_workspace_and_focus_and_a_replay_adds_none',
        'two_inputs_with_the_same_text_keep_two_blocks_and_a_replayed_input_id_keeps_one',
        'unfinished_64_mib_paste_holds_at_most_the_limit',
        'unfinished_paste_then_signal_exits_without_sending',
        'workspace_expands_the_accepted_text_of_a_file_delivery_for_each_adapter',
        'worst_case_escaping_under_256_kib_goes_to_a_file_and_quotes_stay_inline')],
        'release': [['paste_rss', 'direct']]},
    **{tid: {'owner': 'M4-T10', 'debug': t10_rows.DEBUG[tid], 'release': [list(pair) for pair in pairs]}
       for tid, pairs in t10_rows.ROWS.items()},
}


def result(status, reason=None, **detail):
    return {'status': status, **({'reason': reason} if reason else {}), **detail}


# The subrecord of a TUI run's replay (A1.7): m4/<name>/record.json names m4/<name>/replay.json and the sealed files beside
# it. A valid one is exactly `replay_record` of them: no field of it is taken on its word.
REPLAY, REPLAY_RECORD = 'replay.json', 'm4measure.tui_replay/1'


class Unbound(Exception):
    """A TUI run's report that is not bound to this execution, its measured build and its sealed files."""


def canonical(value) -> str:
    return json.dumps(value, sort_keys=True)


def replay_record(replay_sha256: str, executable_sha256: str, captures: list) -> dict:
    """The record of a valid run: every field's only source is the argument or the constant here."""
    return {'gate': False, 'mode': 'component', 'schema': REPLAY_RECORD, 'valid': True, 'reasons': [], 'replay_exit': 0,
            'replay_sha256': replay_sha256, 'executable_sha256': executable_sha256, 'captures': captures}


def measured(evidence: Path) -> dict:
    """{path, sha256} of the measured m4_measure, as this execution's m4/builds.json names it, or tui_chain.Refused."""
    path = Path(evidence) / 'm4/builds.json'
    tui_chain.whole(path)
    try:
        built = collect.read_bound(Path(evidence), path)['builds']['candidate']['binaries']['m4_measure']
        if not all(isinstance(built[k], str) for k in ('path', 'sha256')):
            raise TypeError
    except (collect.CollectError, OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        raise tui_chain.Refused(f'm4/builds.json does not name the measured m4_measure: {type(exc).__name__}') from None
    return built


RELEASE_ROOT, TEARDOWN = 'm4/release-root.json', 'm4/teardown/record.json'
ROOT_RESULTS = ('refused', 'not_proven', 'error', 'absent')   # lifecycle.remove_registered_root's other results, by kind


def measured_now(evidence: Path, built: dict) -> None:
    """The measured m4_measure at m4/builds.json's path at derive time (DC-S5B4-BIN option A), or tui_chain.Refused with a
    closed reason: (i) a file stands there, has one name (tui_chain.whole) and builds.json's digest now; or (ii) nothing
    stands there (lstat's ENOENT, no other errno) because this execution's own teardown removed the release root that held
    it (`removed`). The binary's identity stays its digest, builds.json's, which the caller held equal to the record's."""
    path = built['path']
    try:
        os.lstat(path)
    except FileNotFoundError:
        removed(evidence, path)
        return
    except (OSError, ValueError) as exc:
        raise tui_chain.Refused(f'{Path(path).name}: {type(exc).__name__}') from None
    if tui_chain.digest(path) != built['sha256']:
        raise tui_chain.Refused('not the file m4/builds.json names')


def removed(evidence: Path, path: str) -> None:
    """State (ii): cargo-tests.sh integration_exit runs `teardown --group release` before `derive`, so the release root
    (release.root) is gone with the binary in it. Admitted only when m4/release-root.json is this execution's, the path lies
    lexically inside its root (neither path with '..', both absolute), and m4/teardown/record.json is this execution's and
    its steps.roots list exactly that root path once, with the result 'removed'. Else tui_chain.Refused."""
    def refuse(why):
        raise tui_chain.Refused(f'{Path(path).name}: FileNotFoundError, and {why}')
    root = bound_file(evidence, RELEASE_ROOT, refuse).get('path')
    if not isinstance(root, str):
        refuse(f'{RELEASE_ROOT} names no root')
    binary, held = PurePosixPath(path), PurePosixPath(root)
    if '..' in binary.parts or '..' in held.parts:
        refuse("'..' in its path or the release root's")
    if not (binary.is_absolute() and held.is_absolute()):
        refuse("its path or the release root's is relative")
    if held not in binary.parents:
        refuse("it lay outside this execution's release root")
    teardown = bound_file(evidence, TEARDOWN, refuse)
    try:
        roots = teardown['record']['steps']['roots']
        if teardown['subcase'] != 'teardown' or not isinstance(roots, list) or not all(isinstance(r, dict) for r in roots):
            raise TypeError
    except (KeyError, TypeError):
        refuse(f'{TEARDOWN} is not a teardown record')
    listed = [r.get('result') for r in roots if r.get('path') == root]
    if not listed:
        refuse("this execution's teardown did not list its release root")
    if len(listed) > 1:
        refuse("this execution's teardown listed its release root more than once")
    if listed[0] != 'removed':
        kind = listed[0].partition(':')[0] if isinstance(listed[0], str) else None
        refuse(f"this execution's teardown did not remove its release root: "
               f"{kind if kind in ROOT_RESULTS else 'another result'}")


def bound_file(evidence: Path, rel: str, refuse) -> dict:
    """The JSON object at `rel`, a file of the chain (one name, tui_chain.whole) bound to this execution
    (collect.read_bound), or refuse(<closed reason>)."""
    at = evidence / rel
    if not os.path.lexists(at):
        refuse(f'no {rel}')
    try:
        tui_chain.whole(at)
    except tui_chain.Refused as exc:
        refuse(f'{PurePosixPath(rel).parent}/{exc}')
    try:
        data = collect.read_bound(evidence, at)
    except collect.CollectError:
        refuse(f"{rel} is not this execution's")
    except (OSError, ValueError, AttributeError, RecursionError) as exc:
        refuse(f'{rel}: {type(exc).__name__}')
    return data


def bound_replay(evidence: Path, name: str) -> tuple[dict, dict]:
    """(the report, its record) of the TUI run bound as `name`, or Unbound. Before any fact (Amendment 8 C16): no refusal
    marker stands in its directory; builds.json, the record, the report, the binary and each sealed file is a regular file
    with one name (tui_chain.whole); the record is this execution's (collect.read_bound); the report has the digest the
    record names, taken over the very bytes parsed here; the executable is the measured m4_measure of m4/builds.json, and
    the file at its path has that digest now, or nothing stands there because this execution's teardown removed the release
    root that held it (measured_now, DC-S5B4-BIN); the captures are the report's own `sources`, both halves' sealed files,
    each beside it with that digest; every line the report publishes is the sealed journal's, byte for byte (C5)."""
    evidence = Path(evidence)
    at = evidence / 'm4' / name
    try:
        markers = tui_chain.markers(at)
        if markers:
            raise Unbound(f'{", ".join(markers)}: the run is not whole')
        names = [n for half in tui_chain.SEALED.values() for n in half]
        linked = tui_chain.linked([evidence / 'm4/builds.json', *(at / n for n in ('record.json', REPLAY, *names))])
        if linked:
            raise Unbound(f'not bound: {linked}')
        bound = collect.read_bound(evidence, at / 'record.json')
        record = bound['record']
        if record.get('valid') is not True:
            raise Unbound(f'the run is not valid: {", ".join(map(str, record["reasons"]))[:200]}')
        data = tui_chain.read(at / REPLAY)
        digest = hashlib.sha256(data).hexdigest()
        if digest != record['replay_sha256']:
            raise Unbound('not the file the record names')
        built = measured(evidence)
        if record['executable_sha256'] != built['sha256']:
            raise Unbound('written by another m4_measure than the measured one')
        try:
            measured_now(evidence, built)
        except tui_chain.Refused as exc:
            raise Unbound(f'the measured m4_measure: {exc}') from None
        report = json.loads(data)
        captures = report['sources']
        if canonical(record) != canonical(replay_record(digest, built['sha256'], captures)):
            raise Unbound('the record is not the report\'s')
        files = [{'path': f'm4/{name}/{f["name"]}', 'sha256': f['sha256']}
                 for f in [{'name': REPLAY, 'sha256': digest}, *captures]]
        if set(bound) != {'subcase', 'at', 'run', 'record', 'files'} or bound['subcase'] != name \
                or canonical(bound['files']) != canonical(files):
            raise Unbound('the record names other files than the report')
        if sorted(s['name'] for s in captures) != sorted(names):
            raise Unbound('sources: not both halves\' sealed files, each once')
        sealed = {s['name']: tui_chain.read(at / s['name']) for s in captures}
        for source in captures:
            if hashlib.sha256(sealed[source['name']]).hexdigest() != source['sha256']:
                raise Unbound(f'not bound: {source["name"]} is not the file that was replayed')
        problems = [p for half in tui_chain.SEALED
                    for p in tui_chain.unpublished(report if half == 'proxy' else report[half], half, sealed)]
        if problems:
            raise Unbound('; '.join(problems))
    except Unbound:
        raise
    except tui_chain.Refused as exc:
        raise Unbound(f'not bound: {exc}') from None
    except (collect.CollectError, OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError) as exc:
        raise Unbound(f'not bound: {type(exc).__name__}') from None
    return report, record


LOAD_COUNT = 10000   # the load's markers (decision 2): the reconnect window is LOAD_COUNT/2 +- LOAD_COUNT/10


def evaluate(subscenario: str, samples: list[dict], facts: dict) -> dict:
    """Decide from observations; a driver's PASS cannot hide a slow, incomplete or malformed run."""
    try:
        decision = _evaluate(subscenario, samples, facts)
    except (KeyError, TypeError, ValueError, IndexError, OverflowError) as exc:
        return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])
    if decision['status'] == 'PASS' and facts.get('status') != 'PASS':
        return result('FAIL', 'SELF_REPORT_MISMATCH', collector=decision, driver=facts.get('status'))
    return decision


def _evaluate(subscenario, samples, f):
    if subscenario not in SSE:
        return result('FAIL', 'SUBSCENARIO_UNKNOWN')
    if f['auth'] != {'valid': 200, 'missing': 403, 'wrong': 403, 'host': 403}:
        return result('FAIL', 'AUTH_SHAPE')
    if subscenario == 'sse_conflict':
        return result('PASS') if f['after'] != f['last_event_id'] and f['http_status'] == 409 and f['code'] == 'CONFLICT' \
            else result('FAIL', 'CONFLICT')
    clock = f['clock']
    if not clock['agent_boot_id'] or clock['agent_boot_id'] != clock['driver_boot_id'] \
            or not clock['agent_time_ns'] or clock['agent_time_ns'] != clock['driver_time_ns']:
        return result('FAIL', 'CLOCK_IDENTITY')
    for s in samples:
        if any(isinstance(s[k], bool) or not isinstance(s[k], int) for k in ('seq', 'marker', 'emit_mono_ns', 'receive_mono_ns', 'latency_ns')):
            return result('FAIL', 'SAMPLE_INVALID')
        if s['receive_mono_ns'] < s['emit_mono_ns']:
            return result('FAIL', 'CLOCK_ORDER')
        if s['latency_ns'] != s['receive_mono_ns'] - s['emit_mono_ns']:
            return result('FAIL', 'LATENCY_INVALID')
    if subscenario in ('sse_fast', 'sse_slow'):
        if len(samples) < 1000 or len({s['marker'] for s in samples}) != 10000 or len(samples) != 10000:
            return result('FAIL', 'SAMPLE_COUNT', count=len(samples))
        if len({s['seq'] for s in samples}) != len(samples):
            return result('FAIL', 'DUPLICATE_SEQ')
    if subscenario == 'sse_fast':
        p95 = sorted(s['latency_ns'] for s in samples)[math.ceil(len(samples) * .95) - 1]
        if p95 > 500_000_000:
            return result('FAIL', 'LATENCY', p95_ns=p95, count=len(samples))
    committed, received = f['committed_seqs'], f['received_seqs']
    if len(committed) < 10000 or len(set(committed)) != len(committed) or set(committed) != set(received):
        return result('FAIL', 'INCOMPLETE_SEQS')
    if len(received) != len(set(received)):
        return result('FAIL', 'DUPLICATE_SEQ')
    if subscenario == 'sse_fast':
        # ADR-042 decision 1 step 14 (c): every 202's input needs exactly one input.rejected{next_attempt,run_ended}.
        if f.get('input_fate_missing'):
            return result('FAIL', 'INPUT_FATE_MISSING', missing=len(f['input_fate_missing']))
        if len(f['inputs']) != 100 or any(len({i[k] for i in f['inputs']}) != 100 for k in ('accepted_seq', 'queued_seq', 'rejected_seq')) or any(i[k] not in received for i in f['inputs']
                                          for k in ('accepted_seq', 'queued_seq', 'rejected_seq')):
            return result('FAIL', 'INPUT_EVENTS_MISSING')
        if any(f['kinds'].get(k, 0) < 1 for k in ('tool', 'decision', 'acceptance')):
            return result('FAIL', 'KIND_COVERAGE')
        if {s['seq'] for s in samples} - set(received):
            return result('FAIL', 'SAMPLE_SEQ')
    elif subscenario == 'sse_slow':
        if f['resumed_mono'] - f['paused_mono'] < 30 or f['paused_mono'] - f['load_started_mono'] < 10 \
                or f['eof'] or f['rst'] or received != sorted(received):
            return result('FAIL', 'SLOW_STREAM')
        if f['max_pending_items'] > 500 or f['max_pending_bytes'] > 1048576 or f['oversized_events'] != 0:
            return result('FAIL', 'PENDING_BOUND')
        # Same sample-seq obligation as sse_fast. p95 is not judged on the slow stream (ADR-042 decision 2).
        if {s['seq'] for s in samples} - set(received):
            return result('FAIL', 'SAMPLE_SEQ')
    elif subscenario == 'sse_reconnect':
        # ADR-042 decision 2: the disconnect lies in the middle of the load, within LOAD_COUNT/10 of its
        # LOAD_COUNT/2-th marker (M4T03R23-201; the driver disconnects at the first marker >= LOAD_COUNT/2).
        marker = f['marker_at_disconnect']
        if f['last_seq'] != f['last_event_id'] or not isinstance(marker, int) or isinstance(marker, bool) \
                or abs(marker - LOAD_COUNT // 2) > LOAD_COUNT // 10:
            return result('FAIL', 'RECONNECT')
    return result('PASS')


def row(tid, name, status, reason=None, **detail):
    out = {'schema_version': '1.0', 'test_id': tid, 'name': name, 'status': status}
    if reason:
        out['detail'] = json.dumps({'reason': reason, **detail}, separators=(',', ':'))
        if len(out['detail']) > 4096:
            raise ValueError('derivation detail exceeds 4096 characters')
    return out


def phase_owners(name):
    if name in ('fixture_verify', 'backfill'):
        return ['TEST-064-01']
    key = 'debug' if name == 'debug_integration' else 'release'
    return [t for t, q in REQUIRED.items() if q[key]]


def fixture_detail(mismatches, record=None):
    """ADR-042 Q-fixture-detail: keep every mismatch, or every code/count and its first example, within 4096."""
    body = {'reason': 'PHASE_FAILED', 'phase': 'fixture_verify',
            'cause': mismatches[0]['code'] if mismatches else 'FIXTURE_FAILED', 'mismatches': mismatches}
    if record:
        body['record'] = record
    encode = lambda obj: json.dumps(obj, ensure_ascii=True, separators=(',', ':'))
    if len(encode(body)) <= 4096:
        return encode(body)
    groups = {}
    for mismatch in mismatches:
        code = mismatch['code']
        entry = groups.setdefault(code, {'code': code, 'count': 0, 'first': mismatch})
        entry['count'] += 1
    del body['mismatches']
    limit = 512
    while True:
        def short(value):
            text = value if isinstance(value, str) else encode(value)
            return value if len(text) <= limit else text[:limit] + '...'
        body['counts'] = [dict(g, first={k: short(v) for k, v in g['first'].items() if k != 'code'})
                          for g in groups.values()]
        text = encode(body)
        if len(text) <= 4096:
            return text
        if limit == 0:
            raise ValueError('too many distinct fixture mismatch codes for the detail contract')
        limit //= 2


# Fixed phase order. A missing release row is PHASE_FAILED or PHASE_TIMEOUT only when an earlier
# phase's timeout, or a failure that actually skips measure, caused the gap (ADR-042 decisions 3 and 5).
# A non-timeout backfill failure does not skip measure. debug_integration counts only when it carries
# a facility reason; a cargo failure is already in the debug rows.
_PHASE_ORDER = ('debug_integration', 'release_build', 'fixture_verify', 'backfill', 'measure')
_SKIP_MEASURE = {'release_build', 'fixture_verify'}


def measure_blocker(phases, *, for_blocks=False):
    """The earliest phase preventing measure, including a late facility failure for T05."""
    failed = {}
    for ph in phases:
        if ph.get('status') != 'FAIL':
            continue
        failed.setdefault(ph.get('phase', ph.get('name')), ph)
    for name in _PHASE_ORDER:
        ph = failed.get(name)
        if not ph:
            continue
        reason = ph.get('reason')
        if reason == 'PHASE_TIMEOUT' or (name == 'debug_integration' and reason) or name in _SKIP_MEASURE:
            return ph
        # The phase can fail after the round was written. A workload exit alone
        # still leaves each kind's first-screen latency to the replay evaluator.
        if for_blocks and name == 'measure' and (reason or ph.get('cancelled_by') is not None):
            return ph
    return None


def _reference_intact(record):
    """A claimed mismatch needs the actual comparison, including every mismatch."""
    import reference
    try:
        if any(record['hard'].get(k) is None for k in reference.PREFLIGHT_KEYS):
            return False
        actual = reference.compare(record['reference'], record['hard'], feasibility=record.get('feasibility', False))
        return actual['exit'] in (0, 78) and all(canonical(record.get(k)) == canonical(actual.get(k))
                                                 for k in ('match', 'exit', 'reason', 'mismatches'))
    except (KeyError, TypeError, AttributeError, ValueError):
        return False


def block_rows(evaluation, *, failure=None, skipped=False):
    """Project only the collector's evaluation. Neither SSE nor a generic measured_row supplies T05."""
    kinds = (evaluation or {}).get('kinds', {})
    if evaluation is not None and set(kinds) != set(T05_KINDS):
        failure = failure or evaluation.get('reason') or 'OBSERVATION_INVALID'
    for sub, path in REQUIRED[T05]['release']:
        name = f'm4_measure::test_012_01_{sub}[{path}]'
        decision = kinds.get(sub.removeprefix('blocks_'))
        if failure:
            yield row(T05, name, 'FAIL', failure)
        elif evaluation is None and skipped:
            # A preflight mismatch prevents the entire measure phase.
            yield row(T05, name, 'SKIPPED')
        elif decision is None:
            yield row(T05, name, 'FAIL', 'SUBSCENARIO_MISSING')
        elif decision.get('status') != 'PASS':
            yield row(T05, name, 'FAIL', decision.get('reason') or 'OBSERVATION_INVALID')
        else:
            yield row(T05, name, 'PASS')


def derive(debug, release, *, wrapped, phases=(), reference=None, teardown=None, admission_record=None, t05=None, t10=None):
    out = [dict(r) for r in debug]
    # A second source claiming a required block row is a duplicate, even if
    # it presents a well-formed generic measured_row with the same name.
    block_failure = 'DUPLICATE_ROW' if any(
        r.get('test_id') == T05 and [r.get('subscenario'), r.get('path')] in REQUIRED[T05]['release']
        for r in release) else None
    for tid, req in REQUIRED.items():
        for name in req['debug']:
            # One record by its whole name: another module's test of the same last name is not it (T07S5B-R-112).
            found = [r for r in debug if r['test_id'] == tid and r['name'] == name]
            if tid in t10_rows.ROWS and len(found) > 1:
                out.append(row(tid, 'm4_measure::required_debug::' + name, 'FAIL', 'DUPLICATE_ROW'))
            elif tid in t10_rows.ROWS and found and found[0].get('status') not in ('PASS', 'FAIL', 'SKIPPED'):
                out.append(row(tid, 'm4_measure::required_debug::' + name, 'FAIL', 'OBSERVATION_INVALID'))
            elif not found or all(r['status'] == 'SKIPPED' for r in found):
                out.append(row(tid, 'm4_measure::required_debug::' + name, 'FAIL', 'DEBUG_ROW_MISSING'))
            elif len(found) > 1:
                out.append(row(tid, 'm4_measure::required_debug::' + name, 'FAIL', 'DUPLICATE_ROW'))
            if tid == T05 and (len(found) != 1 or found[0]['status'] != 'PASS'):
                block_failure = 'DUPLICATE_ROW' if len(found) > 1 else 'DEBUG_ROW_MISSING'
    failed = [p for p in phases if p.get('status') == 'FAIL']
    for ph in failed:
        name = ph.get('phase', ph.get('name'))
        if name == 'debug_integration' and not ph.get('reason'):
            continue  # cargo failures are already in the debug rows
        for tid in phase_owners(name):
            result = row(tid, 'm4_measure::phase_' + name, 'FAIL', 'PHASE_FAILED', phase=name, cause=ph.get('reason'))
            if name == 'fixture_verify' and ph.get('mismatches'):
                result['detail'] = fixture_detail(ph['mismatches'], ph.get('fixture_record'))
            out.append(result)
    # A preflight refusal can leave no measure record at all. Verify that
    # comparison before letting it suppress any missing release obligation.
    if wrapped and not _reference_intact(reference):
        # Retain a preflight failure (e.g. LOCK_INHERITANCE_FAILED), never an unverified mismatch.
        reason = reference.get('reason') if isinstance(reference, dict) and reference.get('exit') == 1 else None
        reference = {'exit': 1, 'reason': reason or 'REFERENCE_INCOMPLETE'}
        # An invalid reference cannot leave an affirmative AC-012-01 row.
        # Preserve the observed debug outcome in detail and the original log.
        for index, r in enumerate(out):
            if r['test_id'] == T05 and r['status'] == 'PASS':
                out[index] = row(T05, r['name'], 'FAIL', 'REFERENCE_INCOMPLETE', was=r['status'])
    verdict = (admission_record or {}).get('verdict')
    if not isinstance(verdict, dict) or verdict.get('status') not in (
            'OK', 'CLEAN', 'NOISE', 'MISMATCH', 'NON_MEASUREMENT'):
        verdict = None
    admitted = verdict is not None
    if not wrapped:
        verdict = {'status': 'NOISE', 'classes': ['lock_coverage_unverifiable']}
    elif reference and reference.get('match') == 'mismatch':
        verdict = {'status': 'MISMATCH', 'mismatches': reference.get('mismatches', [])}
    if wrapped and (not reference or reference.get('exit') == 1):
        for tid in REQUIRED:
            out.append(row(tid, 'm4_measure::reference', 'FAIL', (reference or {}).get('reason', 'REFERENCE_INCOMPLETE')))
    verdict = admission.exclude_dry_runs(verdict, phases)
    skipped = verdict and verdict.get('status') in ('NOISE', 'MISMATCH', 'NON_MEASUREMENT')
    unproven = []
    if wrapped:
        if not teardown or teardown.get('ok') is not True:
            unproven.append('CLEANUP_UNPROVEN')
        if not admission_record or admission_record.get('ok') is not True or not admitted:
            unproven.append('ADMISSION_UNPROVEN')
    # T10 needs build, fixture, backfill and measure. Cargo failures stay on their debug rows.
    t10_blocker = next((p for p in failed if p.get('phase', p.get('name')) != 'debug_integration' or p.get('reason')), None)
    for tid, req in REQUIRED.items():
        if tid == T05:
            blocker = measure_blocker(phases, for_blocks=True)
            if unproven:
                block_failure = unproven[0]
            elif wrapped and reference.get('exit') == 1:
                block_failure = 'REFERENCE_INCOMPLETE'
            elif blocker:
                block_failure = 'PHASE_TIMEOUT' if blocker.get('reason') == 'PHASE_TIMEOUT' else 'PHASE_FAILED'
            out.extend(block_rows(t05, failure=block_failure, skipped=skipped))
            for reason in unproven:
                out.append(row(tid, 'm4_measure::' + reason.lower(), 'FAIL', reason))
            continue
        if req['release'] is None:
            out.append(row(tid, 'm4_measure::not_delivered', 'SKIPPED', 'NOT_DELIVERED', owner=req['owner']))
        for sub, path in req['release'] or []:
            name = 'm4_measure::' + tid.lower().replace('-', '_') + '_' + sub + '[' + path + ']'
            matches = [r for r in release if r.get('test_id') == tid and r.get('subscenario') == sub and r.get('path') == path]
            if tid in t10_rows.ROWS:
                decision = (t10 or {}).get((tid, sub, path))
                if unproven:
                    reason = unproven[0]
                elif wrapped and reference.get('exit') == 1:
                    reason = 'REFERENCE_INCOMPLETE'
                elif matches:
                    reason = 'DUPLICATE_ROW'
                elif decision is not None and decision.get('status') != 'PASS':
                    reason = decision.get('reason') or 'OBSERVATION_INVALID'
                elif t10_blocker:
                    reason = 'PHASE_TIMEOUT' if t10_blocker.get('reason') == 'PHASE_TIMEOUT' else 'PHASE_FAILED'
                elif decision is None and skipped:
                    out.append(row(tid, name, 'SKIPPED'))
                    continue
                else:
                    reason = 'SUBSCENARIO_MISSING' if decision is None else None
                out.append(row(tid, name, 'FAIL' if reason else 'PASS', reason))
            elif len(matches) > 1 and not skipped:
                # Rule 4 applies only when admission holds. Under rule 3 the existing rows
                # keep their status and admission.merge skips every non-FAIL.
                out.extend(row(tid, name, 'FAIL', 'DUPLICATE_ROW') for _ in matches)
            elif matches:
                for r in matches:
                    status = 'FAIL' if unproven else r['status']
                    out.append(row(tid, name, status, unproven[0] if unproven else r.get('reason')))
            elif not skipped:
                cause = None if unproven else measure_blocker(phases)
                if unproven:
                    reason, extra = unproven[0], {}
                elif cause is None:
                    reason, extra = 'SUBSCENARIO_MISSING', {}
                elif cause.get('reason') == 'PHASE_TIMEOUT':
                    reason, extra = 'PHASE_TIMEOUT', {'phase': cause.get('phase', cause.get('name'))}
                else:
                    reason, extra = 'PHASE_FAILED', {'phase': cause.get('phase', cause.get('name'))}
                out.append(row(tid, name, 'FAIL', reason, **extra))
        for reason in unproven:
            out.append(row(tid, 'm4_measure::' + reason.lower(), 'FAIL', reason))
    return admission.merge(out, list(REQUIRED), verdict=verdict)
