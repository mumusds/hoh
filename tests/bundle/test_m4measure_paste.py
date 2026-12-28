"""M4-T07 S5b: TEST-015-03's release sub-case, the paste RSS (judge.paste_rss, paste_round.validate, the collector's row and
the dispatcher's round). Synthetic ticks and records: self-tests of the judgement, never release evidence."""
import copy
import json
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

from helpers import ROOT

sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import collect, deadline, derive, judge, paste_round, release  # noqa: E402

MS = 10**6
S = 10**9
T0 = 1000 * S
TUI = {'pid': 4242, 'start_time': 777}
HOST = {'pid': 4100, 'start_time': 700}
CLOCK = {'boot_id': 'b', 'time_ns': 'time:[1]'}
IDLE_KIB = 40_000
HWM_KIB = 41_000   # the TUI's own peak before the paste
ROW = 'm4_measure::test_015_03_paste_rss[direct]'
REFUSAL = '输入超过 1 MiB，已整次拒绝，草稿未改变（UI_INPUT_TOO_LARGE）'


def observed():
    """What `m4_measure paste` records of a run that holds: idle 3 s, the paste 1 s, settle 2 s, the answer."""
    def frame(at, line, *rows):
        return {'read_ns': at, 'rows': ['HoH', *rows, '> ' + line, 'status']}
    end = T0 + 6 * S + 3 * MS
    return {'schema': 'm4measure.paste/1', 'driver': {'pid': 1, 'start_time': 2}, 'clock': dict(CLOCK), 'size': '180x40',
            'tui': dict(TUI), 'tui_after': dict(TUI), 'prompt': '> ', 'draft': 'old draft', 'key': 'z',
            'idle': {'from_ns': T0, 'to_ns': T0 + 3 * S},
            'paste': {'from_ns': T0 + 3 * S + MS, 'to_ns': T0 + 4 * S + MS, 'marker_bytes': 6, 'body_bytes': 64 << 20},
            'settle': {'from_ns': T0 + 4 * S + 2 * MS, 'to_ns': T0 + 6 * S + 2 * MS},
            'hwm': {'idle': dict(TUI, read_ns=T0 + 3 * S + MS // 2, vm_hwm_kib=HWM_KIB),
                    'settle': dict(TUI, read_ns=end - MS // 2, vm_hwm_kib=HWM_KIB)},
            'end_marker_ns': end, 'key_ns': end + 3 * MS, 'before': frame(T0 - S, 'old draft'),
            'refused': frame(end + 2 * MS, 'old draft', REFUSAL), 'answered': frame(end + 5 * MS, 'old draftz', REFUSAL)}


def ticks(rss=lambda t: IDLE_KIB, step=100 * MS):
    """The sampler's ticks from 200 ms before the idle window to 200 ms after the settle window; `rss` of the seconds
    since the idle window began."""
    out, at = [], T0 - 200 * MS
    while at <= T0 + 6 * S + 300 * MS:
        out.append({'t_mono_ns': at, 'slot': len(out), 'source': 'proc_status_vmrss',
                    'host': dict(HOST, vm_rss_kib=90_000), 'tui': dict(TUI, vm_rss_kib=rss((at - T0) / S))})
        at += step
    return out


def place(ev, *, rows=None, seen=None, sampler=None, resources=None, gate=True, **changes):
    """The round's files and its record, written by the dispatcher's own writer; `ev` was begun."""
    out = ev / 'm4' / paste_round.ROUND
    out.mkdir(parents=True)
    seen, rows = observed() if seen is None else seen, ticks() if rows is None else rows
    (out / 'observed.json').write_text(json.dumps(seen))
    (out / 'ticks.jsonl').write_text(''.join(json.dumps(t) + '\n' for t in rows))
    (out / 'sampler.json').write_text(json.dumps(dict(
        dict(ended_by='stop', error_count=0, clock=dict(CLOCK), pids={'host': HOST['pid'], 'tui': TUI['pid']}),
        **(sampler or {}))))
    record = dict(mode='component', gate=False, status='PASS', reason=None, driver_exit=0, tui=dict(TUI), host=dict(HOST),
                  ctty={'ctty_is_slave': True, 'exe': True, 'cpus': True}, decision=judge.paste_rss(rows, seen))
    if gate:
        record.update(mode='gate', gate=True, measure_exec_id=collect.begin(ev)['exec_id'])
    record.update(changes)
    collect.paste_record(ev, record, resources or [dict(kind=k, ended=True, stop={'ok': True})
                                                   for k in ('host', 'scope', 'unit', 'sampler')])
    return record


class Judge(unittest.TestCase):
    """judge.paste_rss: every refusal by its reason and part."""
    def refused(self, reason, part=None, *, rows=None, change=None):
        seen = observed()
        if change:
            change(seen)
        got = judge.paste_rss(ticks() if rows is None else rows, seen)
        self.assertEqual((got['status'], got.get('reason'), got.get('part')), ('FAIL', reason, part), got)
        return got

    def test_s5b_a_flat_run_passes_with_its_numbers(self):
        got = judge.paste_rss(ticks(), observed())
        self.assertEqual((got['status'], got['idle_max_kib'], got['paste_max_kib'], got['delta_kib'], got['limit_kib'],
                          got['idle_ticks'], got['paste_ticks'], got['max_gap_ns']),
                         ('PASS', IDLE_KIB, IDLE_KIB, 0, 16384, 31, 30, 100 * MS), got)

    def test_s5b_the_bound_is_exact_to_one_kib_wherever_the_peak_is(self):
        # A peak in the paste, in the settle window, and at the settle window's last tick.
        for low, high in ((3.05, 3.15), (5.05, 5.15), (5.95, 6.05)):
            for over in (0, 1):
                with self.subTest(at=low, over=over):
                    got = judge.paste_rss(ticks(lambda t: IDLE_KIB + (16384 + over if low < t < high else 0)), observed())
                    self.assertEqual((got['status'], got.get('reason'), got['delta_kib']),
                                     ('FAIL', 'PASTE_RSS', 16385) if over else ('PASS', None, 16384))

    def test_s5b_the_base_is_the_idle_window_alone(self):
        # The largest idle tick is the base; a larger one before the idle window or after the settle window is none.
        rise = lambda t: 60_000 if t > 3 else 50_000 if 1 <= t < 1.05 else IDLE_KIB
        self.assertEqual(judge.paste_rss(ticks(rise), observed())['delta_kib'], 10_000)
        self.refused('PASTE_RSS', rows=ticks(lambda t: 60_000 if t < 0 or t > 3 else IDLE_KIB))
        self.assertEqual(judge.paste_rss(ticks(lambda t: 90_000 if t > 6.05 else IDLE_KIB), observed())['delta_kib'], 0)

    def high_water(self, idle, settle):
        """The judgement of flat ticks with VmHWM `idle` before the paste and `settle` after its settle window."""
        seen = observed()
        for name, kib in (('idle', idle), ('settle', settle)):
            seen['hwm'][name]['vm_hwm_kib'] = kib
        return judge.paste_rss(ticks(), seen)

    def test_s5b_n1_a_peak_between_two_ticks_is_in_the_high_water_mark(self):
        # A TUI that holds the paste only while it reads it (0.16 s): every tick is flat, the kernel's peak is not.
        got = self.high_water(HWM_KIB, IDLE_KIB + (64 << 10))
        self.assertEqual((got['status'], got.get('reason'), got['delta_kib'], got['hwm_delta_kib']),
                         ('FAIL', 'PASTE_HWM', 0, 64 << 10), got)
        for over in (0, 1):   # exact to one KiB, from the idle window's largest VmRSS
            with self.subTest(over=over):
                got = self.high_water(HWM_KIB, IDLE_KIB + 16384 + over)
                self.assertEqual((got['status'], got.get('reason'), got['hwm_delta_kib'], got['hwm_idle_kib']),
                                 ('FAIL' if over else 'PASS', 'PASTE_HWM' if over else None, 16384 + over, HWM_KIB))

    def test_s5b_n1_a_peak_of_the_start_is_not_the_pastes(self):
        # The mark did not rise since the idle window: whatever it is, the paste is not above it. One KiB more is.
        start = IDLE_KIB + 60_000
        got = self.high_water(start, start)
        self.assertEqual((got['status'], got['hwm_rise_kib'], got['hwm_delta_kib']), ('PASS', 0, 60_000), got)
        got = self.high_water(start, start + 1)
        self.assertEqual((got['status'], got.get('reason'), got['hwm_rise_kib']), ('FAIL', 'PASTE_HWM', 1), got)

    def test_s5b_n1_a_forged_high_water_mark_is_refused(self):
        self.refused('PASTE_HWM', 'fell', change=lambda s: s['hwm']['settle'].update(vm_hwm_kib=HWM_KIB - 1))
        for name in ('idle', 'settle'):
            with self.subTest(read=name):
                self.refused('PASTE_IDENTITY', 'hwm', change=lambda s: s['hwm'][name].update(start_time=778))
                self.refused('PASTE_IDENTITY', 'hwm', change=lambda s: s['hwm'][name].update(pid=4243))
                self.refused('SAMPLE_INVALID', name, change=lambda s: s['hwm'][name].update(vm_hwm_kib='41000'))
                self.refused('SAMPLE_INVALID', name, change=lambda s: s['hwm'][name].update(vm_hwm_kib=0))
                self.refused('OBSERVATION_INVALID', change=lambda s: s['hwm'].pop(name))
        # Read where it says: after the idle window and before the paste; after the settle window, the paste unfinished.
        for name, at in (('idle', T0 + 3 * S - 1), ('idle', T0 + 3 * S + MS + 1), ('settle', T0 + 6 * S + 2 * MS - 1),
                         ('settle', T0 + 6 * S + 3 * MS + 1)):
            with self.subTest(read=name, at=at):
                self.refused('PASTE_WINDOW', 'order', change=lambda s: s['hwm'][name].update(read_ns=at))

    def test_s5b_a_tick_gap_leaves_a_window_unobserved(self):
        for at in (5, 40, 60):   # in the idle window, in the paste, at the end of the settle window
            with self.subTest(tick=at):
                rows = ticks()
                one = rows[:at] + rows[at + 1:]
                self.assertEqual(judge.paste_rss(one, observed())['max_gap_ns'], 200 * MS)
                self.refused('RSS_COVERAGE', 'gap', rows=rows[:at] + rows[at + 2:])
        rows = ticks()
        rows[40]['t_mono_ns'] += 1
        self.refused('RSS_COVERAGE', 'gap', rows=rows[:39] + rows[40:])
        self.refused('RSS_COVERAGE', 'rate', rows=ticks(step=110 * MS))

    def test_s5b_the_ticks_reach_past_both_ends(self):
        self.refused('RSS_COVERAGE', 'range', rows=[t for t in ticks() if t['t_mono_ns'] >= T0])
        self.refused('RSS_COVERAGE', 'range', rows=[t for t in ticks() if t['t_mono_ns'] <= T0 + 6 * S + 2 * MS])
        self.refused('RSS_COVERAGE', 'range', rows=[])

    def test_s5b_every_tick_is_of_the_one_tui(self):
        for change in ({'pid': 4243}, {'start_time': 778}, {'start_time': None, 'vm_rss_kib': None, 'gone': 'absent'}):
            for at in (0, 40, -1):   # outside the windows too: one identity over the whole run
                with self.subTest(change=change, tick=at):
                    rows = ticks()
                    rows[at]['tui'].update(change)
                    self.refused('PASTE_IDENTITY', 'tick', rows=rows)
        self.refused('PASTE_IDENTITY', 'terminal', change=lambda s: s['tui_after'].update(start_time=778))
        rows = ticks()
        rows[3]['source'] = 'memory.current'
        self.refused('RSS_SOURCE', rows=rows)

    def test_s5b_a_short_paste_is_none(self):
        self.refused('PASTE_SHORT', change=lambda s: s['paste'].update(body_bytes=(64 << 20) - 1))
        self.refused('PASTE_SHORT', change=lambda s: s['paste'].update(marker_bytes=5))

    def test_s5b_the_answer_proves_the_paste_was_read_and_refused(self):
        for name, change in [
                ('before', lambda s: s['before']['rows'].__setitem__(-2, '> ')),
                ('refused', lambda s: s['refused']['rows'].__setitem__(-2, '> old draftyyy')),
                ('refused', lambda s: s['refused']['rows'].__setitem__(1, '')),
                ('refused', lambda s: s['refused'].update(read_ns=s['end_marker_ns'] - 1)),
                ('answered', lambda s: s['answered']['rows'].__setitem__(-2, '> old draft')),
                ('answered', lambda s: s['answered'].update(read_ns=s['key_ns'] - 1))]:
            with self.subTest(part=name):
                self.refused('PASTE_ANSWER', name, change=change)

    def test_s5b_the_windows_are_whole_and_in_order(self):
        self.refused('PASTE_WINDOW', 'idle', change=lambda s: s['idle'].update(from_ns=T0 + 1))
        self.refused('PASTE_WINDOW', 'settle', change=lambda s: s['settle'].update(from_ns=T0 + 4 * S + 2 * MS + 1))
        self.refused('PASTE_WINDOW', 'order', change=lambda s: s['paste'].update(from_ns=T0 + 3 * S - 1))
        self.refused('PASTE_WINDOW', 'order', change=lambda s: s.update(end_marker_ns=T0 + 6 * S))

    def test_s5b_a_malformed_observation_fails(self):
        for key in ('idle', 'tui', 'draft', 'answered', 'hwm'):
            with self.subTest(missing=key):
                self.refused('OBSERVATION_INVALID', change=lambda s: s.pop(key))
        rows = ticks()
        rows[7]['tui']['vm_rss_kib'] = '40000'
        self.refused('SAMPLE_INVALID', rows=rows)


class Collector(unittest.TestCase):
    """The record's way to TEST-015-03's release row."""
    def begun(self):
        directory = tempfile.TemporaryDirectory(prefix='s5b-paste-')
        self.addCleanup(directory.cleanup)
        ev = Path(directory.name)
        with mock.patch.dict(os.environ):
            os.environ.pop('HOH_M4_EXEC_ID', None)
            collect.begin(ev)
        return ev

    def row(self, ev, **kw):
        """The one release row as derive takes it, with its descriptors."""
        *_, release, samples, _raw, _t05 = collect.inputs(ev, deriving=True, **kw)
        rows = [r for r in release if r['test_id'] == 'TEST-015-03']
        self.assertEqual([(r['subscenario'], r['path']) for r in rows], [('paste_rss', 'direct')])
        return rows[0], [d for d in samples if d['subscenario'] == 'paste_rss']

    def test_s5b_the_obligation_is_the_row_the_collector_makes(self):
        self.assertEqual(derive.REQUIRED['TEST-015-03']['release'], [['paste_rss', 'direct']])
        self.assertEqual(paste_round.ROUND, collect.PASTE)
        ev = self.begun()
        place(ev)
        row, descriptors = self.row(ev)
        self.assertEqual((row['status'], row['delta_kib']), ('PASS', 0), row)
        self.assertEqual([(d['file'], d['reason']) for d in descriptors],
                         [(f'm4/paste-rss/{name}', None) for name in paste_round.FILES])

    def test_s5b_the_raw_ticks_decide_not_the_record(self):
        # A record that says PASS over ticks that do not hold.
        ev = self.begun()
        place(ev, rows=ticks(lambda t: IDLE_KIB + (16385 if t > 3 else 0)), decision={'status': 'PASS'})
        row, _ = self.row(ev)
        self.assertEqual((row['status'], row['reason'], row['delta_kib']), ('FAIL', 'PASTE_RSS', 16385))

    def test_s5b_n1_the_raw_high_water_mark_decides_not_the_record(self):
        ev, seen = self.begun(), observed()
        seen['hwm']['settle']['vm_hwm_kib'] = IDLE_KIB + 16385
        place(ev, seen=seen, status='PASS', reason=None, decision={'status': 'PASS', 'hwm_delta_kib': 0})
        row, _ = self.row(ev)
        self.assertEqual((row['status'], row['reason'], row['hwm_delta_kib']), ('FAIL', 'PASTE_HWM', 16385))

    def test_s5b_a_failed_round_keeps_its_reason(self):
        ev = self.begun()
        place(ev, status='FAIL', reason='PASTE_STEP_FAILED')
        self.assertEqual(self.row(ev)[0]['reason'], 'PASTE_STEP_FAILED')

    def test_s5b_refused_records_fail_and_are_not_sealed(self):
        rows = [dict(kind=k, ended=True, stop={'ok': True}) for k in ('host', 'scope', 'unit')]
        for name, options in {
                'component': dict(gate=False), 'other execution': dict(measure_exec_id='another'),
                'driver exit': dict(driver_exit=1), 'no driver exit': dict(driver_exit=None),
                'no sampler': dict(resources=rows), 'ctty': dict(ctty={'ctty_is_slave': True, 'exe': False}),
                'another tui': dict(tui=dict(TUI, start_time=778)), 'another host': dict(host=dict(HOST, pid=5)),
                'sampler ended early': dict(sampler={'ended_by': 'starter ended'}),
                'sampler errors': dict(sampler={'error_count': 1}),
                'another clock': dict(sampler={'clock': dict(CLOCK, boot_id='c')})}.items():
            with self.subTest(name):
                ev = self.begun()
                place(ev, **options)
                self.assertEqual(self.row(ev)[0]['reason'], 'OBSERVATION_INVALID')
                if name != 'component':   # a component may be sealed for diagnosis, never derived from
                    with self.assertRaises(collect.CollectError):
                        collect.inputs(ev, require_gate=False)

    def test_s5b_a_raw_file_changed_after_the_record_fails(self):
        for name in paste_round.FILES:
            with self.subTest(name):
                ev = self.begun()
                place(ev)
                path = ev / 'm4/paste-rss' / name
                path.write_bytes(path.read_bytes() + b'\n')
                self.assertEqual(self.row(ev)[0]['reason'], 'OBSERVATION_INVALID')

    def test_s5b_an_end_not_proven_fails_the_round(self):
        for resources, reason in (([dict(kind='host', ended=None, stop={'ok': True})], 'PATH_STOP'), ([], 'PATH_STOP'),
                                  ([dict(kind='host', ended=True, stop={'ok': False})], 'HOST_STOP')):
            with self.subTest(reason):
                ev = self.begun()
                record = dict(mode='gate', gate=True, measure_exec_id=collect.begin(ev)['exec_id'], status='PASS', reason=None)
                collect.paste_record(ev, record, resources)
                self.assertEqual(self.row(ev)[0]['reason'], reason)

    def derived(self, change=None, *, match='match'):
        """derive_files of an evidence directory whose other obligations hold."""
        from test_m4measure import S0DeriveUnchanged, block_evaluation, compared_reference, t10_evaluation
        ev = self.begun()
        if change is not None:
            place(ev, **change)
        debug, release = S0DeriveUnchanged().inputs()
        (ev / 'test-results.jsonl').write_text(''.join(json.dumps(r) + '\n' for r in debug))
        for name, body in (('reference', compared_reference(match == 'mismatch')), ('teardown', {'ok': True}),
                           ('admission', {'ok': True, 'verdict': {'status': 'OK'}})):
            collect.subrecord(ev, name, dict(body, gate=True, mode='gate'), [])
        sse = [r for r in release if r['test_id'] == 'TEST-064-05']
        real = derive.derive
        with mock.patch.object(collect, 'release_data', return_value=(sse, [], {})), \
                mock.patch.object(derive, 'derive', lambda *a, **kw: real(*a, **dict(kw, t05=block_evaluation(), t10=t10_evaluation()))), \
                mock.patch.dict(os.environ, HOH_M4_LOCKS='component'):
            code = collect.derive_files(ev, lambda _t: None)
        rows = [json.loads(line) for line in (ev / 'test-results.jsonl').read_text().splitlines()]
        [row] = [r for r in rows if r['name'] == ROW] or [None]
        return code, row and (row['status'], json.loads(row.get('detail', '{}')).get('reason'))

    def test_s5b_the_row_in_the_results(self):
        self.assertEqual(self.derived({}), (0, ('PASS', None)))
        self.assertEqual(self.derived(), (1, ('FAIL', 'SUBSCENARIO_MISSING')))
        self.assertEqual(self.derived({'gate': False}), (1, ('FAIL', 'OBSERVATION_INVALID')))
        self.assertEqual(self.derived({}, match='mismatch'), (78, ('SKIPPED', 'REFERENCE_ENV_MISMATCH')))
        self.assertEqual(self.derived(match='mismatch')[0], 78)
        # Rule 3 skips what is not a FAIL; a FAIL stays one.
        self.assertEqual(self.derived({'driver_exit': 1}, match='mismatch'), (1, ('FAIL', 'OBSERVATION_INVALID')))


class DebugRows(unittest.TestCase):
    """T07S5B-R-112: every obligation's debug test counts by its whole name, in exactly one record."""
    def test_s5b_a_debug_row_is_one_record_of_the_whole_name(self):
        from test_m4measure import S0DeriveUnchanged
        debug, release = S0DeriveUnchanged().inputs()
        derived = lambda rows: derive.derive(rows, release, **S0DeriveUnchanged.WRAPPED)
        self.assertEqual(derived(debug)[1], 0)
        names = [(tid, name) for tid, req in derive.REQUIRED.items() for name in req['debug']]
        self.assertEqual([(r['test_id'], r['name']) for r in debug], names)
        for n, (tid, name) in enumerate(names):
            for change, rows, reason in (
                    ('another module', [dict(debug[n], name='elsewhere::' + name)], 'DEBUG_ROW_MISSING'),
                    ('twice', [debug[n], debug[n]], 'DUPLICATE_ROW'),
                    ('ignored once', [debug[n], dict(debug[n], status='SKIPPED')], 'DUPLICATE_ROW'),
                    ('ignored', [dict(debug[n], status='SKIPPED')], 'DEBUG_ROW_MISSING')):
                with self.subTest(name, change=change):
                    out, code = derived(debug[:n] + rows + debug[n + 1:])
                    said = [json.loads(r['detail'])['reason'] for r in out
                            if (r['test_id'], r['name']) == (tid, 'm4_measure::required_debug::' + name)]
                    self.assertEqual((code, said), (1, [reason]))


class Dispatcher(unittest.TestCase):
    """measure.run: the round after T05's, its identity from the machine lock, its failure the phase's."""
    def dispatch(self, *, t05='PASS', paste='PASS', gate=True, setup_only=False):
        import measure
        with tempfile.TemporaryDirectory(prefix='s5b-measure-') as directory, \
                mock.patch.dict(os.environ, HOH_M4_FEASIBILITY='0'):
            os.environ.pop('HOH_M4_EXEC_ID', None)
            ev = Path(directory)
            collect.begin(ev)
            collect.bound_json(ev, ev / 'm4/builds.json', dict(builds=dict(
                candidate=dict(binaries={k: dict(path=k) for k in ('hoh', 'm4_measure')}), helper=dict(binary='helper'))))
            order = []

            def ran(name, status):
                def run_round(ev, priv, hoh, exe, helper, ledger, say):
                    order.append(name)
                    ledger.register('host', name, stop=lambda: order.append(name + ' stop') or dict(ok=True),
                                    ended=lambda: True)
                    return dict(gate=False, mode='component', status=status, reason=None if status == 'PASS' else 'X')
                return SimpleNamespace(run=run_round)
            def whole(block, *_args):     # the round after it
                block.started, block.detach = True, dict(status='PASS')
                block.clauses = {k: dict(status='PASS') for k in block.clauses}
            chain = mock.Mock()
            chain.run_load.side_effect = chain.run_setup.side_effect = lambda: dict(status='PASS')
            chain.host_ended.return_value = True
            chain.stop_host.return_value = dict(ok=True)
            with mock.patch.object(measure.private, 'Private', return_value=mock.Mock(records={})), \
                    mock.patch.object(measure.disk, 'on_disk'), \
                    mock.patch.object(measure, 'real_state', return_value=dict(units={}, hosts=[])), \
                    mock.patch.object(measure.setup, 'Chain', return_value=chain), \
                    mock.patch.object(measure, 't05_round', ran('t05', t05)), \
                    mock.patch.object(measure, 'paste_round', ran('paste', paste)), \
                    mock.patch.object(measure.tui_round.Round, 'run', whole), deadline.Handler(release.Interrupted):
                code = measure.run(ev, lambda _: None, setup_only, lock_context=dict(gate=gate))
            path = ev / 'm4/paste-rss/record.json'
            return code, order, json.loads(path.read_text())['record'] if path.exists() else None

    def test_s5b_the_paste_round_follows_a_passed_t05(self):
        code, order, record = self.dispatch()
        self.assertEqual((code, order), (0, ['t05', 't05 stop', 'paste', 'paste stop']))
        self.assertEqual((record['gate'], record['mode'], 'measure_exec_id' in record), (True, 'gate', True))
        code, order, record = self.dispatch(t05='FAIL')
        self.assertEqual((code, order, record), (1, ['t05', 't05 stop'], None))
        self.assertEqual(self.dispatch(paste='FAIL')[0], 1)
        self.assertEqual(self.dispatch(setup_only=True), (0, [], None))

    def test_s5b_without_the_machine_lock_the_record_stays_a_component(self):
        _, _, record = self.dispatch(gate=False)
        self.assertEqual((record['gate'], record['mode'], 'measure_exec_id' in record), (False, 'component', False))


if __name__ == '__main__':
    unittest.main()
