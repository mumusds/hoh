"""DC-T10-S4 R1/R2. Join the phase decisions, once each, to the release rows. No new measurement here."""
import json

import collect

C, A1, A2 = 'TEST-015-05', 'TEST-064-01', 'TEST-064-02'
U = 'tui-block'
# (subscenario, path) -> (subrecord, required clauses...). 'backfill' is the late publication, never the early placeholder.
ROWS = {
    C: {
        (U, 'input'): (U, 'input', 'event', 'keys'),
        (U, 'event'): (U, 'event'),
        (U, 'keys'): (U, 'keys'),
        (U, 'windows'): (U, 'windows'),
        (U, 'start_identity'): (U, 'start_identity'),
    },
    A1: {
        ('fixture', 'fixture'): ('scale', 'fixture'),
        ('fixture', 'old_binary'): ('fixture', 'old_binary'),
        ('scale', 'backfill'): ('backfill', 'backfill'),
        ('scale', 'rebuild_control'): ('scale', 'rebuild_control'),
        ('scale', 'query_p95'): ('scale', 'query_p95'),
        ('scale', 'paging'): ('scale', 'paging', 'decoded'),
        ('scale', 'explain'): ('scale', 'explain'),
        ('enospc', 'range'): ('enospc', 'range'),
        ('enospc', 'disk'): ('enospc', 'low_space'),
        ('enospc', 'rotation'): ('enospc', 'rotation', 'log_failure'),
        ('enospc', 'reference'): ('enospc', 'reference'),
        (U, 'virtual'): (U, 'cache', 'markers', 'anchors'),
        (U, 'slow'): (U, 'slow'),
    },
    A2: {
        (U, 'input'): (U, 'input', 'start_identity'),
        (U, 'rss'): (U, 'rss'),
        (U, 'markers'): (U, 'markers'),
        (U, 'anchors'): (U, 'anchors'),
        (U, 'cache'): (U, 'cache'),
    },
}
DEBUG = {
    C: [],
    A1: ['test_064_01_busy', 'test_064_01_noise', 'test_064_01_cleanup',
         'test_064_01_inputs_pages_fixed_h', 'test_064_01_inputs_cursor_binding', 'test_064_01_inputs_generation_410',
         'test_064_01_inputs_empty_and_last_page',
         'ui_queries::cr044_fanout::test_064_01_cr044_host_sigkill_at_each_fanout_sub_batch_103_302',
         'test_064_01_migration_003_rolls_back_and_reopens', 'test_064_01_newer_database_refused_78_unchanged'],
    A2: ['test_064_02_rss_a_host_gives_back_what_large_answers_took',
         't10tx_pty::test_064_02_retained_descriptors_and_body_bytes'],
}

SUPPORT = ('tui-block-1', 'tui-block-events', 'tui-windows', 't10-slow')
CASES = ('fixture', 'scale', 'enospc', U)
EXPECTED = {name: {c for pairs in ROWS.values() for source, *cs in pairs.values() if source == name for c in cs}
            for name in CASES}
CLONES = ('backfill-normal', 'backfill-kill')
COMMON = {'m4/fixture.json', 'm4/fixture/manifest.json', *(f'm4/backfill/{c}.json' for c in CLONES)}
FIXTURE = {'manifest.json', 'listing-1.jsonl', 'listing-2.jsonl', 'readback.stdout', *(c + '-integrity.stdout' for c in CLONES)}


def require(ok):
    if not ok:
        raise collect.CollectError('invalid T10 observation')


def sources(evidence, given, expected):
    require(set(given) == expected)
    for path, digest in given.items():
        collect.checked_file(evidence, dict(path=path, sha256=digest))


def late(evidence):
    data = collect.read_bound(evidence, evidence / 'm4/scale/backfill-clause.json')
    sources(evidence, data['sources'], COMMON | {'.m4-run.json', 'm4/scale/record.json', 'm4/phases/backfill.json'})
    for clone in CLONES:
        ref = collect.read_bound(evidence, evidence / f'm4/backfill/{clone}.json')['backfill']['inputs']
        require(ref['path'] == f'm4/backfill/{clone}-inputs.json')
        collect.checked_file(evidence, ref)
    return {'backfill': data['clause']}


def files(sub):
    # collect._read_subcase already matched each file with its sha256 and each record with the execution.
    prefix = 'm4/' + sub['subcase'] + '/'
    paths = [f['path'] for f in sub['files']]
    require(paths and len(set(paths)) == len(paths) and all(p.startswith(prefix) for p in paths))
    return {p.removeprefix(prefix) for p in paths}


def clauses(evidence, subs, name, backfill):
    import derive
    import tui_judge

    sub = subs[name]
    record, names = sub['record'], files(sub)
    require(record.get('failures', []) == [])
    if name != 'enospc':
        require(record['gate'] is True)
    if name == 'fixture':
        require(record['status'] == 'PASS' and record['mismatches'] == [])
        require(FIXTURE | {'old-binary.stdout', 'old-binary.stderr'} <= names)
        require(set(record['clauses']) == EXPECTED[name])
    elif name == 'scale':
        import scale_probe
        require(record['failures'] == [] and set(scale_probe.RAW) | {'decoded.json'} <= names)
        require(set(record['clauses']) == EXPECTED[name] | {'backfill'})
        early = record['clauses']['backfill']
        require(early['status'] == 'NOT_RUN' and early['reason'] == 'SOURCE_MISSING')
        sources(evidence, record['sources'], COMMON | {'m4/fixture/record.json', 'm4/phases/fixture_verify.json',
                                                      *('m4/fixture/' + f for f in FIXTURE)})
    elif name == 'enospc':
        # enospc_round is a component of backfill. Only the phase's published summary can name that round.
        ref = backfill['backfill_record']
        require(ref['path'] == 'm4/backfill/phase.json')
        summary = collect.read_bound(evidence, collect.checked_file(evidence, ref))['backfill_phase']
        field = summary['enospc_round']
        require(summary['status'] == field['status'] == 'PASS' and field['name'] == name)
        require(field['record'] == dict(path=sub['record_path'], sha256=sub['record_sha256']))
        require(names == {'inputs.json'} and record['status'] == 'PASS' and record['failures'] == record['not_observed'] == [])
        judged = {k: v for k, v in record.items() if isinstance(v, dict) and 'status' in v}
        require(set(judged) == EXPECTED[name])
        require(all(c['failures'] == [] for c in judged.values()))
        return judged
    else:
        import slow_judge, tui_detach, tui_event, tui_keys, tui_windows

        require(not tui_judge.record_problems(record))
        require({'session.json', 'rss-ticks.jsonl', 'rss-facts.json', tui_detach.LOCKS, tui_detach.POLLER,
                 tui_detach.SAID} <= names)
        require({tui_event.STREAM, tui_event.LOADS, tui_event.PROCS, *tui_keys.FILES,
                 't10-load-1.json', 't10-load-2.json'} <= files(subs['tui-block-events']))
        require(set(tui_windows.FILES) <= files(subs['tui-windows']))
        require({f + '.gz' if f.endswith('.bin') else f for f in slow_judge.FILES} <= files(subs['t10-slow']))
        _, replay = derive.bound_replay(evidence, 'tui-block-1')
        seen = json.loads((evidence / 'm4/tui-block/session.json').read_bytes())
        require(seen['binding']['valid'] is True and seen['binding']['replay_sha256'] == replay['replay_sha256'])
        require(seen['events_sha256'] == subs['tui-block-events']['record_sha256'])
        windows = subs['tui-windows']
        require(seen['windows'] == dict(path=windows['record_path'], sha256=windows['record_sha256']))
    return record['clauses']


def read(evidence, subs, phases):
    """A missing subcase leaves its rows absent for the phase/admission rules. A refused one fails closed."""
    import derive

    records, rows = {}, {}
    invalid = derive.result('FAIL', 'OBSERVATION_INVALID')
    by_name = {p['phase']: p for p in phases}
    whole = tuple(p['phase'] for p in phases) == derive._PHASE_ORDER and all(
        p.get('status') in ('PASS', 'FAIL') for p in phases)
    for name in (*CASES, 'backfill'):
        if name not in subs and name != 'backfill':
            continue
        if name == 'backfill':
            # phases.not_executed also writes the late placeholder, even on a preflight refusal.
            if by_name.get(name, {}).get('status') == 'not_executed' or not (
                    evidence / 'm4/scale/backfill-clause.json').exists():
                continue
        try:
            require(whole)
            records[name] = late(evidence) if name == 'backfill' else clauses(evidence, subs, name, by_name['backfill'])
        except (derive.Unbound, collect.CollectError, KeyError, TypeError, ValueError, OSError, AttributeError, RecursionError):
            records[name] = {}
    for tid, pairs in ROWS.items():
        for (sub, path), (name, *wanted) in pairs.items():
            if name not in records:
                continue
            decision = derive.result('PASS')
            for key in wanted:
                clause = records[name].get(key)
                if not isinstance(clause, dict) or clause.get('failures', []) != []:
                    decision = invalid
                    break
                if clause.get('status') != 'PASS' or clause.get('reason'):
                    reason = clause.get('reason')
                    decision = derive.result('FAIL', reason[:200]) if isinstance(reason, str) and reason else invalid
                    break
            rows[tid, sub, path] = decision
    return rows
