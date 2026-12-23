"""M4-T10 S2-C C1: the scenario t10-block in tui_path (one large Tool block): the driver's argv, the plan's expected rows,
the `sight` lines and their converters, the class of a step and the paced schedule. The logs are synthetic; the run on a
real PTY is crates/hoh-app/tests/m4measure_tui.rs's component row. Nothing here is measurement evidence, and no test name
carries a TEST id."""
import copy, re, sys, tempfile, unittest
from pathlib import Path
from helpers import ROOT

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

    def sight(self, view, via, name=None, row=5, text=None, offset=0, block=BLOCK):
        """What the last frame shows."""
        frame = [line for line in self.lines if line['kind'] == 'frame'][-1]
        return self.add('sight', of=frame['seq'], what='anchor' if name is None else 'marker', view=view, via=via,
                        name=name, row=row, text=text if name is None else f'M4T10-{name.upper()}-{NONCE}', block=block,
                        grapheme_offset=offset)


# The paced inputs' slots are 30 ms apart; each start's lateness is by hand. The fourth is slow: 150 ms on the screen, so
# the fifth and the sixth are late.
LATE = [0, 0, 1 * MS, 2 * MS, 125 * MS, 98 * MS]
PACED_AT = 6 * S
STARTS = [PACED_AT + k * 30 * MS + late for k, late in enumerate(LATE)]
FAST, SLOW = 2 * MS, 150 * MS


def block_run():
    """Both logs of a run with every reach of both views, one slow reach (5 s: past an input's bound), one round trip a
    view, six paced inputs and one edit with two events forwarded inside it."""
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
            d.sight('workspace', 'edit', text=FIRST[0])
        d.key(name, '>', start, latency=SLOW if k == 3 else FAST)
        if k == 1:
            d.sight('workspace', 'edit', text=FIRST[0])
    p.event(stream, '7', PACED_AT + 5 * MS)
    p.event(stream, '8', PACED_AT + 20 * MS)
    p.event(stream, '9', STARTS[-1])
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
            # The events at 5 and 20 ms, inside the edit; the third is after it.
            edits=[dict(before=top, after=top, committed=2)]))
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
        self.assertEqual(tui_path.pace_facts(m), {'invalid': [], 'sizes': [
            {'size': '80x24', 'inputs': 6, 'late_ns': LATE, 'span_ns': 248 * MS, 'events': 3}]})

    def test_s2c_a_paced_input_before_its_slot_makes_the_run_invalid(self):
        n = [line['key'] for line in self.driver if line['kind'] == 'input'].index('paced_erase')
        before = nth(self.driver, 'input', n)['mono_ns']
        self.assertEqual(before, PACED_AT + 30 * MS)
        early = copy.deepcopy(self.driver)
        nth(early, 'input', n)['mono_ns'] = before - 1
        self.assertTrue(model(self.proxy, early).invalid)


if __name__ == '__main__':
    unittest.main()
