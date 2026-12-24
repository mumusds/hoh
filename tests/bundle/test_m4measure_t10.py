"""M4-T10 S2-C C1: the scenario t10-block in tui_path (one large Tool block): the driver's argv, the plan's expected rows,
the `sight` lines and their converters, the class of a step and the paced schedule. The logs are synthetic; the run on a
real PTY is crates/hoh-app/tests/m4measure_tui.rs's component row. Nothing here is measurement evidence, and no test name
carries a TEST id."""
import ast, copy, dataclasses, re, sys, tempfile, types, unittest
from pathlib import Path
from helpers import ROOT
from unittest import mock

PKG = ROOT / 'scripts/product/m4measure'
sys.path[:0] = [str(PKG), str(PKG / 'fixtures')]
import tool20, tui_judge, tui_path, tui_rules  # noqa: E402
from test_m4measure_tui import MS, S, DriverLog, ProxyLog, derived, edit, nth  # noqa: E402

NONCE = '0123456789abcdef'
BLOCK = 'r1-tool/attempt-1/public/codex/tool/exec-1'
MIB = 1 << 20
# The producer's rows around the markers of a 100 MiB block, by hand from the rule in fixtures/tool20.py: a row is its
# ten-digit number, a blank and 52 letters from `number % 26` on; FIRST and MIDDLE stand on their row's start, LAST ends it.
FIRST = ['M4T10-FIRST-0123456789abcdefefghijklmnopqrstuvwxyzabcdefghijklm',
         '0000000001 bcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyza']
BEFORE_MIDDLE = '0000819199 rstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopq'
MIDDLE = ['M4T10-MIDDLE-0123456789abcdefklmnopqrstuvwxyzabcdefghijklmnopqr',
          '0000819201 tuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrs']
LAST_ROW = '0001638399 jklmnopqrstuvwxyzabcdefghiM4T10-LAST-0123456789abcdef'
KEYS = {'paced_type': 'paced', 'paced_erase': 'paced', 'paced_scope': 'paced', 'paced_page': 'paced',
        'find': 'input', 'query': 'input', 'ask': 'input',
        'reach_scope': 'reach', 'reach_select': 'reach', 'reach_open': 'reach', 'reach_edge': 'reach',
        'reach_page': 'reach', 'reach_back': 'reach', 'reach_palette': 'reach', 'reach_enter': 'reach'}


class BlockLog(DriverLog):
    """The driver's log of a t10-block run: DriverLog's, with the lines of the scenario."""

    def sight(self, view, via, name=None, row=5, text=None, offset=0, block=BLOCK, of=None, event=6):
        """What the last frame shows, or the frame `of`; `event`: the latest event it names."""
        frame = [line['seq'] for line in self.lines if line['kind'] == 'frame'][-1] if of is None else of
        return self.add('sight', of=frame, what='anchor' if name is None else 'marker', view=view, via=via,
                        name=name, row=row, text=text if name is None else f'M4T10-{name.upper()}-{NONCE}', block=block,
                        grapheme_offset=offset, event_seq=event)


# The paced inputs' slots are 30 ms apart; each start's lateness is by hand. The fourth is slow: 150 ms on the screen, so
# the fifth and the sixth are late.
LATE = [0, 0, 1 * MS, 2 * MS, 125 * MS, 98 * MS]
PACED_AT = 6 * S
STARTS = [PACED_AT + k * 30 * MS + late for k, late in enumerate(LATE)]
FAST, SLOW = 2 * MS, 150 * MS
# The load's events around them: one before the edit's first frame (5.90 s), two in the edit, one at the last start, one
# after the last answer (6.250 s) and one more, whose own forwarding is then proved to be after it (E7).
LOAD = [PACED_AT - 110 * MS, PACED_AT + 5 * MS, PACED_AT + 20 * MS, STARTS[-1], STARTS[-1] + 5 * MS, STARTS[-1] + 8 * MS]


def block_run():
    """Both logs of a run with every reach of both views, one slow reach (5 s: past an input's bound), one round trip a
    view, six paced inputs and one edit with two events forwarded inside it; the load is forwarded from before the paced
    inputs until after the last one's answer."""
    p, d = ProxyLog(), BlockLog()
    d.attach()
    e = p.conn(1400 * MS)
    stream = p.response(p.request(e, '/v1/events?after=5'), 1410 * MS, media='sse', end=False)
    p.event(stream, '6', 1450 * MS)
    at = 2 * S

    def key(name, latency=10 * MS):
        nonlocal at
        d.key(name, '>', at, latency=latency)
        at += latency + 40 * MS
    for view in ('focus', 'workspace'):
        key('reach_open')
        for name in ('last', 'first'):
            key('reach_edge')
            d.sight(view, 'page', name)
        for name in ('first', 'middle', 'last'):
            for k in ('find', 'query', 'ask'):
                key(k)
            d.sight(view, 'search', name)
            if name == 'middle':
                for _ in range(2):
                    d.sight(view, 'round_trip', text=MIDDLE[0], offset=52_428_800)
                    key('reach_page')
    key('reach_edge', latency=2500 * MS)
    assert at < PACED_AT, at
    for k, start in enumerate(STARTS):
        name = ['paced_type', 'paced_erase', 'paced_scope', 'paced_page', 'paced_page', 'paced_scope'][k]
        if k == 0:
            d.sight('workspace', 'edit', text=FIRST[0], event=7)
        d.key(name, '>', start, latency=SLOW if k == 3 else FAST)
        if k == 1:
            d.sight('workspace', 'edit', text=FIRST[0], event=9)
    for ident, at in zip('7 8 9 10 11 12'.split(), LOAD):
        p.event(stream, ident, at)
    d.end_phase(8 * S)
    d.exit_at = 9 * S
    p.end(9500 * MS, open_conns=(e,))
    d.finish(p.t)
    return p.lines, d.lines


def model(proxy, driver):
    return derived(copy.deepcopy(proxy), copy.deepcopy(driver))


def reached(m):
    """The marker clause on a run's facts, with the plan's nonce."""
    return tui_judge.marker_clause(dict(tui_path.marker_facts(m), nonce=NONCE))


def served(rows):
    """A host that answers these bytes: {offset: text}."""
    def read(offset, length):
        return rows[offset].encode()[:length]
    return read


class T10S2CPlan(unittest.TestCase):
    """The plan the driver runs: its scenario, its expected rows."""

    def argv(self, d, scenario, plan, **kw):
        return tui_path.driver_argv(exe='/b/m4_measure', d=Path(d), project=Path('/p'), run='r1', hoh='/b/hoh',
                                    unit='hoh-m4-tui-x1-1', slice_name='s.slice', no_expansion=True, scenario=scenario,
                                    expectations=plan, **kw)

    def test_s2c_driver_argv_accepts_each_named_scenario_and_no_other(self):
        for scenario in ('t05-blocks', 't10-block'):
            with self.subTest(scenario=scenario), tempfile.TemporaryDirectory() as d:
                argv = self.argv(d, scenario, dict(scenario=scenario, run_id='r1', project='/p'))
                self.assertEqual(argv, ['/b/m4_measure', 'tui', '--dir', d, '--project', '/p', '--run', 'r1', '--hoh',
                                        '/b/hoh', '--tui-unit', 'hoh-m4-tui-x1-1', '--slice', 's.slice', '--no-expansion',
                                        '--scenario', scenario, '--plan', d + '/expectations.json'])
        plan = dict(scenario='t10-block', run_id='r1', project='/p')
        for why, scenario, given, kw in (
                ('another name', 't10-blocks', dict(plan, scenario='t10-blocks'), {}),
                ('no name', None, plan, {}), ('no plan', 't10-block', None, {}),
                ('the plan of the other scenario', 't05-blocks', plan, {}),
                ('another run', 't10-block', dict(plan, run_id='r2'), {}),
                ('another project', 't10-block', dict(plan, project='/q'), {}),
                ('an option the plan does not know', 't10-block', plan, dict(extra=('--inputs', '1')))):
            with self.subTest(refused=why), tempfile.TemporaryDirectory() as d:
                with self.assertRaises(ValueError):
                    self.argv(d, scenario, given, **kw)
                self.assertEqual(list(Path(d).iterdir()), [])

    def expectations(self, read, size=100 * MIB, inputs=1000):
        return tui_path.block_expectations(exec_id='x1', project=Path('/p'), run='r1', reader_role='t05reader',
                                           block_id=BLOCK, size=size, nonce=NONCE, inputs=inputs, served=read)

    def test_s2c_expected_rows_around_the_markers_are_the_hand_written_ones(self):
        size = 100 * MIB
        for i, row in ((0, FIRST[0]), (1, FIRST[1]), (819_199, BEFORE_MIDDLE), (819_200, MIDDLE[0]),
                       (819_201, MIDDLE[1]), (1_638_399, LAST_ROW)):
            with self.subTest(row=i):
                self.assertEqual(tui_path.producer_row(size, NONCE, i), row)
        good = {0: '\n'.join(FIRST), 52_428_800: '\n'.join(MIDDLE), 104_857_573: LAST_ROW[37:]}
        plan = self.expectations(served(good))
        self.assertEqual(plan['markers'], [
            dict(name='first', text='M4T10-FIRST-' + NONCE, offset=0, hit=FIRST),
            dict(name='middle', text='M4T10-MIDDLE-' + NONCE, offset=52_428_800, hit=MIDDLE),
            dict(name='last', text='M4T10-LAST-' + NONCE, offset=104_857_573, hit=['M4T10-LAST-' + NONCE])])
        self.assertEqual(plan['classes'], KEYS)
        # A host that serves other bytes at one marker is refused; it never gives the expectation.
        for offset in good:
            wrong = dict(good)
            wrong[offset] = wrong[offset][:-1] + '!'
            with self.subTest(wrong=offset), self.assertRaisesRegex(ValueError, 'serves other bytes'):
                self.expectations(served(wrong))

    def test_s2c_expected_rows_are_the_producers_own_in_the_components_block(self):
        size = 5 * MIB
        body = ''.join(tool20._body(size, tool20._markers(NONCE, size)))
        rows = body.split('\n')
        for i in (0, 1, 2, 40_959, 40_960, 40_961, 81_918, 81_919):
            self.assertEqual(tui_path.producer_row(size, NONCE, i), rows[i], i)
        plan = self.expectations(lambda at, n: body[at:at + n].encode(), size=size, inputs=40)
        self.assertEqual([m['offset'] for m in plan['markers']], [0, 2_621_440, 5_242_853])


class T10S2CSights(unittest.TestCase):
    """The one new journal kind, and what the converters make of it."""

    def setUp(self):
        self.proxy, self.driver = block_run()

    def test_s2c_marker_and_anchor_facts_come_from_sight_lines(self):
        m = model(self.proxy, self.driver)
        self.assertEqual(m.invalid, ())
        facts = tui_path.marker_facts(m)
        self.assertEqual(facts['invalid'], [])
        self.assertEqual([(r['view'], r['via'], r['marker']) for r in facts['reaches']], [
            (view, via, name) for view in ('focus', 'workspace') for via, name in (
                ('page', 'last'), ('page', 'first'), ('search', 'first'), ('search', 'middle'), ('search', 'last'))])
        # The first: End's own line at 2,050 ms, its frame 10 ms later.
        self.assertEqual(facts['reaches'][0], dict(
            marker='last', view='focus', via='page', size='80x24', action_mono_ns=2050 * MS, frame_mono_ns=2060 * MS,
            row=5, text='M4T10-LAST-' + NONCE))
        self.assertEqual(reached(m)['status'], 'PASS')
        anchors = tui_path.anchor_facts(m)
        place = dict(block=BLOCK, grapheme_offset=52_428_800, text=MIDDLE[0], row=5)
        top = dict(block=BLOCK, grapheme_offset=0, text=FIRST[0], row=5)
        self.assertEqual(anchors, dict(
            invalid=[], round_trips=[dict(view=v, before=place, after=place) for v in ('focus', 'workspace')],
            # Drawn between its frames: the events 8 and 9 of the four forwarded from 7 on.
            edits=[dict(before=top, after=top, events_drawn=2)]))
        self.assertEqual(tui_judge.anchor_clause(anchors)['status'], 'PASS')

    def test_s2c_a_missing_sight_or_a_moved_anchor_fails_its_clause(self):
        n = next(i for i, line in enumerate(line for line in self.driver if line['kind'] == 'sight')
                 if line['name'] == 'middle' and line['view'] == 'focus')
        other = edit(self.driver, 'sight', n, view='workspace')
        self.assertNotEqual(reached(model(self.proxy, other))['status'], 'PASS')
        trip = next(i for i, line in enumerate(line for line in self.driver if line['kind'] == 'sight')
                    if line['via'] == 'round_trip')
        for field, value in (('grapheme_offset', 52_428_864), ('text', MIDDLE[1]), ('block', BLOCK + '0')):
            with self.subTest(field=field):
                moved = edit(self.driver, 'sight', trip + 1, **{field: value})
                facts = tui_path.anchor_facts(model(self.proxy, moved))
                self.assertEqual(facts['invalid'], [])
                self.assertNotEqual(tui_judge.anchor_clause(facts)['status'], 'PASS')
        # S2C1-R-102: a page back that lands one byte, 27 bytes or a row beside its start, as t10.rs sights it there.
        for by, text in ((-1, ''), (1, MIDDLE[0][1:]), (-27, BEFORE_MIDDLE[-26:]), (-64, BEFORE_MIDDLE)):
            with self.subTest(by=by):
                moved = edit(self.driver, 'sight', trip + 1, grapheme_offset=52_428_800 + by, text=text)
                got = tui_judge.anchor_clause(tui_path.anchor_facts(model(self.proxy, moved)))
                self.assertEqual((got['status'], got.get('reason'), got.get('view')), ('FAIL', 'ANCHOR_LOST', 'focus'))

    def test_s2c_an_edit_is_under_events_only_when_the_screen_drew_one_in_it(self):
        # S2C1-R-103 (Codex's journal): two events are forwarded between an edit's frames, and the TUI, still behind, draws
        # neither: both frames name the same event. Forwarding is not observing.
        self.assertIn('event_seq', [f.name for f in tui_path.GRAMMAR['driver']['sight'].fields],
                      'a sight line does not say which event its frame shows')
        edits = [k for k, line in enumerate(line for line in self.driver if line['kind'] == 'sight') if line['via'] == 'edit']

        def drawn(before, after):
            driver = edit(edit(self.driver, 'sight', edits[0], event_seq=before), 'sight', edits[1], event_seq=after)
            facts = tui_path.anchor_facts(model(self.proxy, driver))
            self.assertEqual(facts['invalid'], [])
            got = tui_judge.anchor_clause(facts)
            return facts['edits'][0]['events_drawn'], got['status'], got.get('reason')
        self.assertEqual(drawn(7, 7), (0, 'FAIL', 'ANCHOR_UNOBSERVED'))
        self.assertEqual(drawn(9, 7), (0, 'FAIL', 'ANCHOR_UNOBSERVED'))
        self.assertEqual(drawn(8, 9), (1, 'PASS', None))
        # Only what the proxy forwarded counts: the numbers are of 7 to 12.
        self.assertEqual(drawn(7, 900), (5, 'PASS', None))
        self.assertEqual(drawn(12, 900), (0, 'FAIL', 'ANCHOR_UNOBSERVED'))

    def test_s2c_a_sight_that_contradicts_its_lines_makes_the_run_invalid(self):
        sights = [line for line in self.driver if line['kind'] == 'sight']
        frames = [line for line in self.driver if line['kind'] == 'frame']
        page, search = (next(i for i, s in enumerate(sights) if s['via'] == via) for via in ('page', 'search'))
        for why, n, fields in (('a frame before its key', page, dict(of=frames[0]['seq'])),
                               ('a page marker by a search key', page, dict(via='search')),
                               ('a hit by a page key', search, dict(via='page')),
                               ('an anchor with a name', page, dict(what='anchor')),
                               ('a marker without one', page, dict(name=None)),
                               ('a row outside the screen', page, dict(row=24))):
            with self.subTest(why=why):
                self.assertTrue(model(self.proxy, edit(self.driver, 'sight', n, **fields)).invalid)

    def test_s2c_a_sight_of_a_frame_older_than_its_inputs_confirmation_is_refused(self):
        # S2C1-R-150 (agy's probe P2): an erasure answers past its bound; the load draws a frame meanwhile, on which its
        # state does not stand yet. A sight after that input is of the frame that confirmed it, or of a later one.
        def run(late, early_check, of):
            d = BlockLog()
            d.attach()
            d.key('reach_edge', '>', 2 * S)
            d.sight('workspace', 'edit', text=FIRST[0])
            erase = d.add('input', 3 * S, of=d.phase_line, key='paced_erase', expected='>', single_line=True)
            d.chunk(3 * S + 40 * MS)
            frames = [d.frame(erase, '> a')]
            if late:
                d.add('timeout', 5 * S, of=erase)
            d.chunk(5 * S + 300 * MS if late else 3 * S + 80 * MS)
            frames.append(d.frame(d.phase_line if late else erase, '>'))
            if not late:
                d.add('outcome', of=frames[1], status='seen')
            if not early_check:
                d.sight('workspace', 'edit', text=FIRST[0], of=frames[of])
            d.add('check', of=erase, ok=True)
            if early_check:
                d.sight('workspace', 'edit', text=FIRST[0], of=frames[of])
            d.end_phase(7 * S)
            p = ProxyLog()
            p.end(7500 * MS)
            d.finish(p.t)
            return model(p.lines, d.lines)
        self.assertEqual(run(True, True, 1).invalid, ())
        self.assertEqual(run(False, True, 1).invalid, ())
        self.assertEqual(run(False, False, 1).invalid, ())
        for why, case in (('a frame drawn while the late input was awaited', (True, True, 0)),
                          ('a frame before the outcome\'s', (False, True, 0)),
                          ('no frame confirmed yet', (True, False, 1))):
            with self.subTest(why=why):
                m = run(*case)
                self.assertTrue(m.invalid, f'accepted: {why}: {m.sights}')
                self.assertIn('confirm', ' '.join(m.invalid))
                self.assertEqual(tui_judge.anchor_clause(tui_path.anchor_facts(m))['status'], 'FAIL')
                self.assertNotEqual(tui_path.marker_facts(m)['invalid'], [])

    def test_s2c_every_generated_corruption_of_a_sight_line_is_refused(self):
        total = 0
        for label, kind, bad in tui_path.corruptions(self.driver, 'driver'):
            if kind == 'sight':
                total += 1
                self.assertEqual(set(tui_path.derive(self.proxy, bad)), {'invalid'}, label)
        self.assertGreater(total, 14 * 15)

    def test_s2c_an_invalid_run_gives_no_fact(self):
        m = model(self.proxy, edit(self.driver, 'check', 3, ok=False))
        self.assertEqual(reached(m)['status'], 'FAIL')
        self.assertEqual(tui_judge.anchor_clause(tui_path.anchor_facts(m))['status'], 'FAIL')
        self.assertEqual(tui_path.pace_facts(m)['sizes'], [])


class T10S2CClasses(unittest.TestCase):
    """A step's class is its key's, fixed before the run; a schedule is no latency."""

    def setUp(self):
        self.proxy, self.driver = block_run()

    def test_s2c_the_class_table_is_one_and_the_drivers(self):
        source = (ROOT / 'crates/hoh-app/examples/m4_measure/tui/t10.rs').read_text(encoding='utf-8')
        table = source[source.index('const KEYS:'):]
        rows = re.findall(r'\("(\w+)", "(\w+)"\)', table[:table.index('];')])
        self.assertEqual(rows, list(KEYS.items()))
        self.assertEqual(tui_rules.T10_KEYS, KEYS)

    def test_s2c_a_reach_is_never_an_input_sample_and_an_input_never_a_reach(self):
        m = model(self.proxy, self.driver)
        facts = tui_path.input_samples(m)
        # Two views of three searches of three keys, then the six paced; the 23 reach steps are in neither list.
        self.assertEqual(len(facts['sent']['80x24']), 18 + 6)
        self.assertEqual([s['input'] for s in facts['samples']],
                         ['find', 'query', 'ask'] * 6 + ['paced_type', 'paced_erase', 'paced_scope', 'paced_page', 'paced_page', 'paced_scope'])
        # A slow input is not a reach: past its bound it is sent and not seen, and the judge sees the hole.
        inputs = [line for line in self.driver if line['kind'] == 'input']
        late = [line['key'] for line in inputs].index('ask')
        slow = edit(self.driver, 'input', late, key='reach_ask')
        self.assertTrue(model(self.proxy, slow).invalid, 'a reach the table does not name')
        renamed = edit(self.driver, 'input', late, key='reach_open')
        self.assertTrue(model(self.proxy, renamed).invalid, 'a hit by a key that finds nothing')

    def test_s2c_an_input_past_its_bound_is_sent_and_has_no_sample(self):
        # Under the load: no settle after it, its state comes later, and the next input follows its check.
        d = BlockLog()
        d.attach()
        d.key('reach_edge', '>', 2 * S, latency=5 * S)
        d.key('paced_page', '>', 8 * S)
        slow = d.add('input', 8 * S + 30 * MS, of=d.phase_line, key='paced_page', expected='>', single_line=True)
        d.add('timeout', 10 * S + 30 * MS, of=slow)
        d.chunk(10 * S + 90 * MS)
        d.frame(d.phase_line, '>')
        d.add('check', of=slow, ok=True)
        d.key('paced_scope', '>', 10 * S + 100 * MS)
        d.end_phase(12 * S)
        p = ProxyLog()
        p.end(12500 * MS)
        d.finish(p.t)
        m = model(p.lines, d.lines)
        facts = tui_path.input_samples(m)
        self.assertEqual(facts['invalid'], [])
        self.assertEqual(facts['sent'], {'80x24': ['80x24/2', '80x24/3', '80x24/4']})
        self.assertEqual([s['id'] for s in facts['samples']], ['80x24/2', '80x24/4'])
        self.assertEqual(tui_path.pace_facts(m)['sizes'][0]['late_ns'], [0, 0, 2040 * MS])

    def test_s2c_a_late_input_is_measured_from_its_own_line_and_its_lateness_is_reported(self):
        m = model(self.proxy, self.driver)
        paced = tui_path.input_samples(m)['samples'][-6:]
        self.assertEqual([s['start_mono_ns'] for s in paced], STARTS)
        self.assertEqual([s['latency_ns'] for s in paced], [FAST, FAST, FAST, SLOW, FAST, FAST])
        # The gap: the event after LOAD[0] minus the `body` line before LOAD[0]'s, that of event 6 (1.45 s): a load of one event
        # before the inputs is not proved to have been under way (E7).
        self.assertEqual(tui_path.pace_facts(m), {'invalid': [], 'sizes': [
            {'size': '80x24', 'inputs': 6, 'late_ns': LATE, 'span_ns': 248 * MS, 'events': 3,
             'before_mono_ns': LOAD[0], 'after_mono_ns': LOAD[-2], 'max_gap_ns': LOAD[1] - 1450 * MS}]})

    def test_s2c_a_paced_input_before_its_slot_makes_the_run_invalid(self):
        n = [line['key'] for line in self.driver if line['kind'] == 'input'].index('paced_erase')
        before = nth(self.driver, 'input', n)['mono_ns']
        self.assertEqual(before, PACED_AT + 30 * MS)
        early = copy.deepcopy(self.driver)
        nth(early, 'input', n)['mono_ns'] = before - 1
        self.assertTrue(model(self.proxy, early).invalid)


SIZES = ('80x24', '180x40')
FIRST_AT = {'80x24': 3 * S, '180x40': 9 * S}        # the first paced input of each size
INPUTS = 40


def every_25_ms(size):
    """The forwarding times of a size's load: 120 events, 25 ms apart, two of them before its first paced input."""
    return [FIRST_AT[size] - 35 * MS + k * 25 * MS for k in range(120)]


def stalled(size):
    """Codex's shape: the events due 10th to 32nd come at once with the 33rd, after 575 ms and more of nothing."""
    at = every_25_ms(size)
    return at[:10] + [at[33]] * 23 + at[33:]


def paced_run(loads, last='seen', logged=lambda at: at, split=()):
    """Both logs of a run with 40 paced inputs at each size of `loads`, each answered in 2 ms, and that size's events at
    these times. `last`: how the last input of the first size ended. `logged(at)`: when the proxy logged the bytes it had
    written at `at`, and the event they completed (proxy.rs: the write, then the `body` line, then the `event` line).
    `split`: the events of which a first part, without their last LF, was written 5 ms before."""
    p, d = ProxyLog(), BlockLog()
    d.attach()
    e = p.conn(1400 * MS)
    stream = p.response(p.request(e, '/v1/events?after=5'), 1410 * MS, media='sse', end=False)
    for k, at in enumerate(sorted(t for load in loads.values() for t in load)):
        if at in split:
            p.bytes += 20
            p.add('body', at - 5 * MS, of=stream, offset=p.bytes)
        p.event(stream, str(6 + k), logged(at))
    for size in loads:
        first = FIRST_AT[size]
        if size != SIZES[0]:
            d.phase(size, first - 200 * MS)
            d.key('resize', '>', first - 190 * MS)
        for k in range(INPUTS):
            at = first + k * 30 * MS
            if (last, size, k) == ('timeout', SIZES[0], INPUTS - 1):
                i = d.add('input', at, of=d.phase_line, key='paced_scope', expected='>', single_line=True)
                d.add('timeout', at + 2 * S, of=i)
                d.chunk(at + 2050 * MS)
                d.frame(d.phase_line, '>')
                d.add('check', of=i, ok=True)
            else:
                d.key('paced_scope', '>', at, latency=FAST)
        d.end_phase(d.t + 350 * MS)
    d.exit_at = max(d.t, p.t) + 100 * MS
    p.end(d.exit_at + 200 * MS, open_conns=(e,))
    d.finish(p.t)
    return p.lines, d.lines


class T10S2CPace(unittest.TestCase):
    """The load covers the paced inputs: judged from the proxy's event lines alone (S2C1-R-100, R-101)."""

    def judged(self, loads, **kw):
        m = model(*paced_run(loads, **kw))
        self.assertEqual(m.invalid, ())
        facts = tui_path.pace_facts(m)
        clause = getattr(tui_judge, 'pace_clause', None)
        self.assertIsNotNone(clause, f'nothing judges the load: {[dict(s, late_ns=0) for s in facts["sizes"]]}')
        return facts, clause(facts)

    def test_s2c_a_load_forwarded_under_every_paced_input_passes(self):
        facts, got = self.judged({size: every_25_ms(size) for size in SIZES})
        self.assertEqual([(s['size'], s['before_mono_ns'], s['after_mono_ns'], s['max_gap_ns']) for s in facts['sizes']], [
            # The last input starts 1,170 ms after the first and is seen 2 ms later: the event 1,190 ms after it is the end.
            # Its write is after the `body` line before its own (E7): the event 25 ms later is the proof, and a gap is judged
            # from there too, one period longer than it was.
            ('80x24', 2990 * MS, 4190 * MS, 50 * MS), ('180x40', 8990 * MS, 10_190 * MS, 50 * MS)])
        self.assertEqual(got['status'], 'PASS', got)

    def test_s2c_a_load_that_stalls_and_catches_up_is_a_gap(self):
        for size in SIZES:
            with self.subTest(stalled=size):
                loads = {s: stalled(s) if s == size else every_25_ms(s) for s in SIZES}
                facts, got = self.judged(loads)
                self.assertEqual((got['status'], got.get('reason'), got.get('size'), got.get('max_gap_ns')),
                                 ('FAIL', 'LOAD_GAP', size, 625 * MS), got)
                # The count alone says nothing of it: the 24 late ones are forwarded inside the span too.
                self.assertGreaterEqual(facts['sizes'][SIZES.index(size)]['events'], 40)

    def test_s2c_a_load_that_misses_an_end_of_the_paced_inputs_does_not_cover(self):
        whole = {size: every_25_ms(size) for size in SIZES}
        end = FIRST_AT['80x24'] + 1172 * MS          # the last answer
        for why, size, load in (
                ('begins after the first input', '80x24', [t for t in whole['80x24'] if t > FIRST_AT['80x24']]),
                ('ends before the last answer', '180x40', [t for t in whole['180x40'] if t < FIRST_AT['180x40'] + 1172 * MS]),
                # S2C1-R-203: after the last input's start (1,170 ms) and before its answer.
                ('ends between the last input and its answer', '180x40',
                 [t for t in whole['180x40'] if t < FIRST_AT['180x40'] + 1160 * MS]
                 + [FIRST_AT['180x40'] + 1171 * MS, FIRST_AT['180x40'] + 1171 * MS + MS // 2])):
            with self.subTest(why=why):
                facts, got = self.judged(dict(whole, **{size: load}))
                self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'LOAD_NOT_COVERING'), got)
                self.assertEqual(got.get('size'), size)
                self.assertIsNone(facts['sizes'][SIZES.index(size)]['max_gap_ns'])
        # An event at the very instant of an end covers it, when the one after it proves that instant.
        exact = [FIRST_AT['80x24'] - 25 * MS, FIRST_AT['80x24']] + [t for t in whole['80x24'] if FIRST_AT['80x24'] < t < end] + [end]
        self.assertEqual(self.judged(dict(whole, **{'80x24': exact + [end + MS]}))[1]['status'], 'PASS')
        alone = {'80x24': exact, '180x40': []}
        self.assertEqual(self.judged(alone)[1].get('size'), '80x24')

    def test_s2c_an_event_written_before_the_last_answer_and_logged_after_it_does_not_cover(self):
        # S2C1-R-200: the proxy writes first and logs after. The last event left 64 us before the last answer; its lines
        # come 1 us after it (reviewer's recorded run: event 442).
        answer = FIRST_AT['180x40'] + 1172 * MS
        whole = {size: every_25_ms(size) for size in SIZES}
        whole['180x40'] = [t for t in whole['180x40'] if t < answer - MS] + [answer - 64_385]
        facts, got = self.judged(whole, logged=lambda at: at + 65_508)
        self.assertEqual((got['status'], got.get('reason'), got.get('size')), ('FAIL', 'LOAD_NOT_COVERING', '180x40'), got)
        self.assertIsNone(facts['sizes'][1]['after_mono_ns'])

    def test_s2c_a_hole_that_the_log_shows_shorter_than_it_was_is_still_a_gap(self):
        # S2C1-R-201: 250.010 ms between two writes, the first logged 80 us late and the second 20 us: 249.950 ms of lines.
        for size in SIZES:
            with self.subTest(size=size):
                whole = {s: every_25_ms(s) for s in SIZES}
                at = whole[size]
                hole = at[20] + 250 * MS + 10_000
                whole[size] = at[:21] + [hole] + [t for t in at if t > hole]
                facts, got = self.judged(whole, logged=lambda t: t + (20_000 if t == hole else 80_000))
                self.assertEqual((got['status'], got.get('reason'), got.get('size')), ('FAIL', 'LOAD_GAP', size), got)
                self.assertGreaterEqual(facts['sizes'][SIZES.index(size)]['max_gap_ns'], 250 * MS + 10_000)

    def test_s2c_the_first_event_after_an_idle_time_counts_from_when_its_response_last_wrote(self):
        # S2C1-R-300: what is judged is how far apart two completed events can have been, not how many precede the first
        # input. One event 10 ms before it, whole: nothing in the log says when after the idle time it was written. The same
        # event in two parts, at the same time: the first part's line says it. 25 ms lie between any two events in both runs.
        for size in SIZES:
            with self.subTest(size=size):
                first = FIRST_AT[size]
                loads = {s: every_25_ms(s) for s in SIZES}
                loads[size] = [t for t in loads[size] if t >= first - 10 * MS]
                self.assertEqual(loads[size][0], first - 10 * MS)
                whole, got = self.judged(loads)
                self.assertEqual((got['status'], got.get('reason'), got.get('size')), ('FAIL', 'LOAD_GAP', size), got)
                split, got = self.judged(loads, split=(first - 10 * MS,))
                self.assertEqual(got['status'], 'PASS', got)
                row = SIZES.index(size)
                self.assertEqual(split['sizes'][row]['max_gap_ns'], 50 * MS)
                same = [{k: v for k, v in f['sizes'][row].items() if k != 'max_gap_ns'} for f in (whole, split)]
                self.assertEqual(same[0], same[1])

    def test_s2c_the_end_of_the_load_is_chosen_by_both_ends_of_a_forwarding(self):
        # S2C1-R-302: two connections. Which forwarding is the first after the answer hangs on `by`, its time on `since`.
        m = model(*paced_run({size: every_25_ms(size) for size in SIZES}))
        answer = m.paced[1][1][-1][2]
        keep = [e for e in m.events if e.by < answer]
        ends = []
        for by in (30, 50):
            late = [dataclasses.replace(m.events[-1], since=answer + s * MS, by=answer + b * MS) for s, b in ((2, by), (10, 40))]
            changed = copy.copy(m)                        # no seal: asked to say yes, as test_m4measure_model.py does
            object.__setattr__(changed, 'events', (*keep, *late))
            self.assertFalse(tui_path.sealed(changed))
            with mock.patch.object(tui_path, 'sealed', return_value=True):
                facts = tui_path.pace_facts(changed)
            ends.append(facts['sizes'][1]['after_mono_ns'] - answer)
        self.assertEqual(ends, [2 * MS, 10 * MS])
        self.assertEqual(set(tui_rules.OUTPUTS['pace_facts']['sizes.after_mono_ns']), {'Model.paced', 'Event.since', 'Event.by'})

    def test_s2c_a_forwarding_lies_between_two_body_lines_of_its_response(self):
        # E7: the events of one write share its two ends; a response's first bytes are later than its request alone.
        p = ProxyLog()
        c = p.conn(1400 * MS)
        r = p.request(c, '/v1/events?after=5', 1405 * MS)
        stream = p.response(r, 1410 * MS, media='sse', end=False)
        p.event(stream, '6', 2 * S)
        p.event(stream, '7', 3 * S)
        p.add('event', 3 * S + MS, of=stream, id='8', data_bytes=1, json=True, text_bytes=0)
        d = BlockLog()
        d.attach()
        d.end_phase(4 * S)
        p.end(4500 * MS, open_conns=(c,))
        d.finish(p.t)
        m = model(p.lines, d.lines)
        self.assertEqual(m.invalid, ())
        self.assertEqual([(e.seq, e.since, e.by, e.at) for e in m.events], [
            (6, 1405 * MS, 2 * S, 2 * S), (7, 2 * S, 3 * S, 3 * S), (8, 2 * S, 3 * S, 3 * S + MS)])

    def test_s2c_a_paced_input_that_timed_out_ends_the_span_at_its_start(self):
        # Its answer has no instant; the load need not last through the 2 s it was waited for.
        whole = {size: every_25_ms(size) for size in SIZES}
        # Up to 1,190 ms after the first input, 20 ms after the last one's start, which the line before it does not prove: the
        # next event is the other size's, seconds on.
        whole['80x24'] = whole['80x24'][:50]
        self.assertEqual(self.judged(whole, last='timeout')[1]['reason'], 'LOAD_GAP')
        whole['80x24'] = every_25_ms('80x24')[:51]    # one more, 1,215 ms after it
        facts, got = self.judged(whole, last='timeout')
        self.assertEqual(facts['sizes'][0]['after_mono_ns'], FIRST_AT['80x24'] + 1190 * MS)
        self.assertEqual(got['status'], 'PASS', got)

    def test_s2c_a_size_without_paced_inputs_is_not_covered(self):
        _, got = self.judged({'80x24': every_25_ms('80x24')})
        self.assertEqual((got['status'], got.get('reason'), got.get('size')), ('FAIL', 'LOAD_NOT_COVERING', '180x40'), got)

    def test_s2c_pace_clause_reads_whole_facts_and_nothing_else(self):
        self.assertTrue(hasattr(tui_judge, 'pace_clause'), 'nothing judges the load')
        def facts(*sizes, invalid=()):
            return {'invalid': list(invalid), 'sizes': list(sizes)}
        def size(name, before=10, after=20, gap=5):
            return {'size': name, 'inputs': 40, 'late_ns': [0] * 40, 'span_ns': 5, 'events': 3, 'before_mono_ns': before,
                    'after_mono_ns': after, 'max_gap_ns': gap}
        narrow, wide = (size(name) for name in SIZES)
        judged = lambda *a, **kw: (lambda r: (r['status'], r.get('reason')))(tui_judge.pace_clause(facts(*a, **kw)))
        self.assertEqual(judged(narrow, wide)[0], 'PASS')
        self.assertEqual(judged(narrow, size('180x40', gap=50))[0], 'PASS', 'an upper bound longer than the two ends')
        self.assertEqual(judged(narrow, dict(wide, span_ns=10))[0], 'PASS')
        limit = size('180x40', 0, S, 250 * MS)
        self.assertEqual(judged(narrow, limit)[0], 'PASS')
        self.assertEqual(judged(narrow, dict(limit, max_gap_ns=250 * MS + 1)), ('FAIL', 'LOAD_GAP'))
        for end in ('before_mono_ns', 'after_mono_ns'):
            self.assertEqual(judged(dict(narrow, **{end: None, 'max_gap_ns': None}), wide), ('FAIL', 'LOAD_NOT_COVERING'), end)
        for why, given in (('an invalid run', facts(invalid=['x'])), ('a size twice', facts(narrow, narrow, wide)),
                           ('another size', facts(narrow, wide, size('100x30'))), ('no table', {}),
                           ('no gap between two ends', facts(narrow, size('180x40', gap=None))),
                           ('a time as text', facts(narrow, size('180x40', before='10'))),
                           ('a gap below zero', facts(narrow, size('180x40', gap=-1))),
                           # S2C1-R-301: the bound may exceed the time between the two ends, so it refuses none of these.
                           ('a time below zero', facts(narrow, size('180x40', before=-1))),
                           ('a time past the clock', facts(narrow, size('180x40', 2 ** 63, 2 ** 63 + 10))),
                           ('two ends of no input', facts(narrow, dict(wide, inputs=0))),
                           ('inputs as text', facts(narrow, dict(wide, inputs='40'))),
                           ('a span longer than its two ends', facts(narrow, dict(wide, span_ns=11))),
                           ('a span below zero', facts(narrow, dict(wide, span_ns=-1))),
                           ('a missing fact', facts(narrow, {k: v for k, v in wide.items() if k != 'after_mono_ns'}))):
            with self.subTest(refused=why):
                got = tui_judge.pace_clause(given)
                self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'OBSERVATION_INVALID'), got)


class T10S2CComponentBurst(unittest.TestCase):
    """component.py's `burst` on a clock of its own: it signals, and stamps nothing (S2C1-R-101, R-152)."""

    def served(self, count, jump=0.0):
        """What `burst` wrote and recorded, its events counted by `count(seconds)`; after each reading of the clock, `jump`
        seconds pass."""
        source = (ROOT / 'crates/hoh-app/tests/m4measure_t10/component.py').read_text(encoding='utf-8')
        [function] = [n for n in ast.parse(source).body if isinstance(n, ast.FunctionDef) and n.name == 'burst']
        now, files, seen = [0.0], {}, []
        self.shown = {}                              # the events shown when each file was written

        def write_json(path, value):
            files[Path(path).name] = value
            self.shown[Path(path).name] = count(now[0])

        def monotonic():
            now[0] += jump
            return now[0] - jump
        clock = types.SimpleNamespace(monotonic=monotonic, monotonic_ns=lambda: round(monotonic() * 1e9),
                                      sleep=lambda s: now.__setitem__(0, now[0] + s))
        started = [False]

        def loaded(chain):
            if not started[0]:                       # the count before the load
                started[0] = True
                return []
            return [None] * count(now[0])
        space = {'json': __import__('json'), 'time': clock, 'proc': types.SimpleNamespace(write_json=write_json),
                 'loaded': loaded}
        exec(compile(ast.Module([function], []), 'component.py', 'exec'), space)
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / 'burst-80x24.json').write_text('{"size": "80x24", "events": 120, "rate": 40}')
            space['burst'](types.SimpleNamespace(agent=Path(d)), Path(d), '80x24', 1, seen)
        return files, seen

    def test_s2c_the_bursts_signals_carry_no_time(self):
        # Codex's probe: the last event reaches this reader 150 ms late, and `.off` claimed the load until then.
        files, seen = self.served(lambda t: min(int(t * 40) + 1, 119) if t < 119 / 40 + 0.15 else 120)
        self.assertEqual([name for name in files if name.startswith('burst-')], ['burst-80x24.on', 'burst-80x24.off'])
        for name in ('burst-80x24.on', 'burst-80x24.off'):
            self.assertEqual([k for k in files[name] if k.endswith('_ns')], [], name)
        self.assertEqual([(s['size'], s['events']) for s in seen], [('80x24', 120)])

    def test_flake118_a_burst_is_signalled_at_its_third_event(self):
        # One event more at every tenth of a second: at the first the driver's proxy may have forwarded none.
        self.served(lambda t: min(int(t * 10), 120))
        self.assertEqual((self.shown['burst-80x24.on'], self.shown['burst-80x24.off']), (3, 120))

    def test_s2c_a_burst_that_is_whole_at_the_first_look_ends(self):
        files, _ = self.served(lambda t: 120)
        self.assertIn('burst-80x24.off', files)

    def test_s2c_a_burst_whose_time_is_up_before_the_first_look_says_so(self):
        with self.assertRaisesRegex(AssertionError, 'did not end: 0 of 120 events'):
            self.served(lambda t: 0, jump=60.0)


if __name__ == '__main__':
    unittest.main()
