"""ADR-042 decision 3 `backfill` on the release service path (R3 on R2's private manager): `m4_backfill_release_service_path`.

    service.py <root> <hoh> <normal project> <kill project> <record.json> [<fixture run>]

The production private.Backfill round on the test's two copies of one small fixture: one private manager in its own
outer scope of the real user manager under <root>, the common slice, both instance drop-ins, one run of the real
installer enabling both projects; per clone backfill.subcase with the round's launch: `hoh attach <run> --output json
--project <p>` as a barrier client service of that manager, the host unit's identity read back and registered for the
release group at each (re)start, the host stopped through its unit. Registrations go to a list (no guardian, no lock);
Private.close removes everything at the end. The test target's hoh stands in for the release build. Component, never a
release measurement.

M4-T10 S1: with <fixture run> (the normal fixture's one Run), the normal clone also gets the release entry's
scale_probe.Probe on this real small host, and its host unit (only it) git's trace2 target (DC-T10S1-CHILDREN rule 1a,
as release_phase does). Its facts that do not depend on how long the rebuild window stays open are checked (`scale.*`);
the clauses themselves are judged at release scale only (no helper here: no stopped part). Clause (3)'s children part
(rules 2-5, scale_judge.children_clause) is judged by a second call, `service.py --children <record> <records>`, once
the Rust test has read the control Run's cancel workspace records from the stopped clone's store.
"""
import json
from pathlib import Path
import secrets
import sys

REPO = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(REPO / 'scripts/product/m4measure'))
import backfill  # noqa: E402
import private  # noqa: E402
from proc import alive_as  # noqa: E402


def scale_probe_for(fixture_run):
    """The release entry's probe on the normal clone (None without a fixture Run). Its end leaves the subcase's 300 s
    whole to each part (PROBE_S), after both reserves; the readback names the one Run, no closed iteration, no attempt."""
    if not fixture_run:
        return None
    import scale_probe
    end = backfill.mono() + 300 + scale_probe.KILL_CLONE_RESERVE_S + scale_probe.NORMAL_READBACK_RESERVE_S
    return scale_probe.Probe(end, {'iterations': [[fixture_run, 0, None, None, None, None, None]],
                                   'fixture_attempts': []})


def scale_checks(probe, fixture_run):
    """S1: the probe's facts on a real host that hold whatever the rebuild window did (component, no clause judged)."""
    import scale_judge
    checks, seq = {}, probe.sequence
    checks['scale.no_failures'] = probe.failures == []
    checks['scale.parts_ran_in_bound'] = (probe.ran['rebuild'] and probe.ran['ready'] and not probe.ran['stopped']
                                          and not probe.truncated['rebuild'] and not probe.truncated['ready'])
    started = [e for e in seq if e['op'] == 'StartRun']
    checks['scale.control_started'] = (len(started) == 1 and started[0]['status'] == 202
                                       and probe.control == [started[0]['run_id']] != [fixture_run])
    checks['scale.rebuild_answers'] = all(isinstance(e['status'], int) for e in seq) and [
        e['op'] for e in seq if e['op'] in scale_judge.PAGING_OPS] == list(scale_judge.PAGING_OPS)
    checks['scale.ready_getrun'] = (probe.ready_getrun or {}).get('index_status', {}).get('state') == 'ready'
    run_chains = [c for c in probe.chains if c['filter'] == 'run']
    checks['scale.run_chains'] = len(run_chains) == len(scale_judge.LIMITS) and all(
        all(p['status'] == 200 for p in c['pages']) and c['pages'][-1]['next_cursor'] is None
        and [s for p in c['pages'] for s in p['seqs']] == sorted(set(s for p in c['pages'] for s in p['seqs']))
        and c['replay']['seqs'] == c['pages'][-1]['seqs'] for c in run_chains)
    checks['scale.error_codes'] = {(e['route'], e['case']): (e['status'], e['code'])
                                   for e in probe.errors} == scale_judge.ERRORS
    checks['scale.inputs_page'] = [(i['run_id'], i['status'], i['items'], i['next_cursor']) for i in probe.inputs] == [
        (fixture_run, 200, [], None)]
    # DC-T10S1-CHILDREN: the poller ended (exit 0) and saw the host in the unit's cgroup at its first poll and before
    # the stop, its largest gap within CHILD_GAP_MAX_S.
    children = probe.children
    poll = children.get('poll') or {}
    rows = (children.get('poller') or {}).get('rows') or []
    checks['scale.children_poller_ended'] = [(r.get('ended'), (r.get('stop') or {}).get('exit')) for r in rows] == [
        (True, 0)]
    checks['scale.children_saw_host'] = (poll.get('source') == 'cgroup' and poll.get('host_at_first') is True
                                         and (children.get('prestop') or {}).get('host_present') is True)
    checks['scale.children_gap'] = isinstance(poll.get('largest_gap_ns'), int) and 0 < poll['largest_gap_ns'] <= \
        scale_judge.CHILD_GAP_MAX_NS
    return checks


def children(record_path, records_path):
    """DC-T10S1-CHILDREN rules 2-5 on the record's probe facts and `records` (the control Run's cancel workspace
    records the Rust test read from the stopped normal clone): the traced gits exactly the records' reads (at least
    one), every polled pid one of them, no CONTROL_CHILD and no OBSERVATION_INVALID. Writes the result beside the record
    (children-clause.json) and asserts the checks."""
    import scale_judge
    raw = json.loads(Path(record_path).read_text())['scale']
    records = json.loads(Path(records_path).read_text())
    run = (raw['probe.json']['control_runs'] or [None])[0]
    facts = raw['children.json']
    verdict = scale_judge.children_clause(raw['rebuild.json'], run, {'workspace_records': records}, facts) \
        if run else None
    checks = {'scale.children_accounted_for': verdict is not None and verdict['status'] == 'PASS',
              'scale.children_traced': verdict is not None and len(verdict.get('gits') or []) == sum(
                  len(scale_judge.workspace_reads(r) or []) for r in records) > 0}
    poll = facts.get('poll') or {}
    out = {'checks': checks, 'children_clause': verdict, 'records': len(records),
           'largest_gap_ns': poll.get('largest_gap_ns'), 'polls': poll.get('polls'),
           'saw_host': poll.get('host_at_first') is True and (facts.get('prestop') or {}).get('host_present') is True}
    Path(record_path).with_name('children-clause.json').write_text(json.dumps(out, indent=1, default=str) + '\n')
    print(json.dumps(out, default=str))
    assert all(checks.values()), checks


def main(root, hoh, normal, kill, out, fixture_run=None):
    root, normal, kill = Path(root), Path(normal), Path(kill)
    registered = []
    probe = scale_probe_for(fixture_run)
    service = private.Backfill(root, 'r3s' + secrets.token_hex(3), hoh, [normal, kill], register=registered.append,
                               trace2_for=normal if probe is not None else None)
    if probe is not None:
        probe.observe(service.p.root / 'scale', service.trace2)
    records, checks = {}, {}
    try:
        service.start()
        for name, project, kill_it in (('backfill-normal', normal, False), ('backfill-kill', kill, True)):
            records[name] = backfill.subcase(name, project, service.launch(name, project, 'r3-no-such-run'),
                                             kill_it=kill_it, out=None, deadline=backfill.mono() + 300,
                                             probe=probe if name == 'backfill-normal' else None)
        slice_cg = service.p.records['slice']['ControlGroup'].rstrip('/') + '/'
        projects = {'backfill-normal': normal, 'backfill-kill': kill}
        for name, rec in records.items():
            project = projects[name]
            mine = service.records['clones'][name]
            checks[name + '.pass'] = rec['status'] == 'PASS' and rec['failures'] == []
            # Decision 1 step 2-4: the barrier client in the slice, registered before its release, stopped, unloaded.
            client = mine['clients'][0]
            checks[name + '.client_in_slice'] = client['barrier']['ControlGroup'].startswith(slice_cg)
            checks[name + '.client_registered_before_release'] = client['registered_mono'] < client['released_mono']
            checks[name + '.client_unloaded'] = client['stopped'].get('LoadState') == 'not-found'
            checks[name + '.client_argv'] = client['argv'][1:] == ['attach', 'r3-no-such-run', '--output', 'json',
                                                                  '--project', str(project)]
            # Every host process (the restarted one too): read back from its unit inside the slice, within 0-3.
            hosts = [i['pid'] for i in rec['identities']]
            checks[name + '.identity_readbacks'] = [r['host']['pid'] for r in mine['reads']] == hosts
            checks[name + '.hosts_in_slice'] = all(r['in_slice'] and r['affinity_ok'] for r in mine['reads'])
            # The host unit registered for the release group at each invocation (a restart is a new one).
            units = [r for r in registered if r.get('kind') == 'unit' and r['name'] == mine['unit']]
            checks[name + '.host_registered_per_invocation'] = (
                len(units) == len({r['InvocationID'] for r in mine['registered']}) == len(hosts)
                and all(u['group'] == 'release' and u['role'] == 'host' for u in units))
            checks[name + '.stopped'] = mine['stop']['ActiveState'] in ('inactive', 'failed') and not any(
                alive_as(i['pid'], i['start_time']) for i in rec['identities'])
        checks['kill.restarted'] = len(records['backfill-kill']['identities']) == 2
        checks['installed_once_for_both'] = service.records['install']['argv'][2:] == [
            '--project', str(normal), '--project', str(kill)]
        checks['units_in_the_slice'] = all(u.get('Slice') == service.p.slice for u in service.records['units'].values())
        if probe is not None:
            checks.update(scale_checks(probe, fixture_run))
    finally:
        # Diagnostics beside the record: the private manager's console log (the host units' output) and host.log.
        keep = Path(out).parent / 'service-logs'
        keep.mkdir(exist_ok=True)
        for source, name in [(service.p.root / 'manager.log', 'manager.log')] + [
                (f, f'{p.name}-{f.name}') for p in (normal, kill) for f in sorted((p / '.hoh').glob('host.log*'))]:
            if source.is_file():
                (keep / name).write_bytes(source.read_bytes())
        closed = service.p.close()
        Path(out).write_text(json.dumps({'records': records, 'service': service.records, 'registered': registered,
                                         'closed': closed, 'checks': checks,
                                         'scale': None if probe is None else probe.raw()},
                                        indent=1, default=str) + '\n')
    print(json.dumps({'checks': checks, 'first_ready_s': {n: r.get('first_ready_s') for n, r in records.items()},
                      'kill_ready_s': records.get('backfill-kill', {}).get('kill_ready_s'),
                      'failures': {n: r['failures'] for n, r in records.items()}, 'closed': closed,
                      # FLAKE-137: how large the gap was that scale.children_gap refused.
                      'children_largest_gap_ns': None if probe is None else (
                          probe.children.get('poll') or {}).get('largest_gap_ns')}, default=str))
    assert closed['ok'], closed
    assert checks and all(checks.values()), checks


if __name__ == '__main__':
    if sys.argv[1:2] == ['--children']:
        children(*sys.argv[2:4])
    else:
        main(*sys.argv[1:7])
