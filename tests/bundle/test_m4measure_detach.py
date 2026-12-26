"""M4-T10 S3-A R4: the eight detaches while the product's writer is busy (done_when `writer忙时脱离≤1s`): the clause on the raw
journals (tui_judge.detach_clause), a round's verdict from its eight bound runs (tui_path.detach_verdict), the lock poller
(lock_poll.py), and what the round starts and ends for them (tui_detach.py). Synthetic journals and processes of this test's own:
no measurement evidence."""
import copy, hashlib, json, os, signal, subprocess, sys, time, types, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import deadline, lock_poll, owned, private, setup, tui_detach, tui_event, tui_judge, tui_path  # noqa: E402
from deadline import Deadline  # noqa: E402
from test_m4measure_tui import (BOOT_ID, ENTER, HOLD, LOCK_FILE, LOCK_HOST, MS, PARTS, S, TIME_NS, command, detach_clause,  # noqa: E402
                                detach_sample, detach_samples, drop, edit, eight, insert, lock_rows, lock_text, nth, renumber,
                                stat_fields, start_time, tmpdir, wait_until_ended)


class T10S3ADetachClause(unittest.TestCase):
    """R4's text, rule by rule, on one round of eight."""

    def said(self, got):
        return got['status'], got.get('reason')

    def busy(self, samples=None, k=2, **locks):
        """Whether sample `k` has both busy proofs, and the verdict of the round, whose other samples have them."""
        got = detach_clause(samples or detach_samples(), **locks)
        self.assertEqual([o['busy'] for i, o in enumerate(got['observed']) if i != k], [True] * 7, got)
        self.assertEqual((self.said(got), got['busy']), (('PASS', None), 7 + got['observed'][k]['busy']), got)
        return got['observed'][k]['busy']

    def test_t10s3a_five_of_eight_have_the_busy_proof(self):
        never = {k: None for k in range(8)}
        for idle, want in ((0, 'PASS'), (3, 'PASS'), (4, 'FAIL'), (8, 'FAIL')):
            with self.subTest(idle=idle):
                got = detach_clause(detach_samples(), holds={k: (-4 * MS, -MS // 2) for k in range(idle)})
                self.assertEqual((got['status'], got['busy'], got['samples']), (want, 8 - idle, 8), got)
                if want == 'FAIL':
                    self.assertEqual((got['reason'], got['required']), ('OBSERVATION_INVALID', 5), got)
        # Without any hold no word was given, so no Enter names its poll: nothing of it is a sample.
        self.assertEqual(self.said(detach_clause(detach_samples(), holds=never)), ('FAIL', 'SAMPLE_INVALID'))

    def test_t10s3a_an_idle_sample_still_counts_for_the_second(self):
        samples = detach_samples()
        samples[7] = detach_sample(7, took=S + 1)
        got = detach_clause(samples, holds={7: (-4 * MS, -MS // 2)})
        self.assertEqual((self.said(got), got['sample']), (('FAIL', 'DETACH_LATENCY'), 7), got)

    def test_t10s3a_the_later_of_exit_and_restore_ends_a_sample(self):
        for late, early in (('exit_mono_ns', 'restore_mono_ns'), ('restore_mono_ns', 'exit_mono_ns')):
            with self.subTest(late=late):
                samples = detach_samples()
                samples[7].update({late: samples[7]['enter_mono_ns'] + S + 1, early: samples[7]['enter_mono_ns'] + MS})
                got = detach_clause(samples)
                self.assertEqual((self.said(got), got['sample'], got['duration_ns']), (('FAIL', 'DETACH_LATENCY'), 7, S + 1), got)
                samples[7][late] -= 1
                self.assertEqual(detach_clause(samples)['max_ns'], S)

    def test_t10s3a_the_hold_has_a_positive_poll_on_both_sides_of_the_enter(self):
        self.assertTrue(self.busy())
        for what, hold in (('the last positive poll before the Enter, the first negative one after it', (-4 * MS, 40_000 - MS // 2)),
                           ('the last positive poll as the Enter\'s write begins, the first negative one after it', (-4 * MS, 40_000)),
                           ('ended before the Enter\'s write', (-6 * MS, -MS))):
            with self.subTest(hold=what):
                self.assertFalse(self.busy(holds={2: hold}))

    def test_t10s3a_a_poll_inside_the_enters_write_is_on_neither_side(self):
        # One read that began before the write was over saw no lock after it.
        samples = detach_samples()
        samples[2]['entered_mono_ns'] = samples[2]['enter_mono_ns'] + MS // 2 + 1
        self.assertFalse(self.busy(samples, holds={2: (-4 * MS, MS // 2 + 20_000)}))
        self.assertTrue(self.busy(samples, holds={2: (-4 * MS, MS + 20_000)}))

    def test_t10s3a_only_the_hosts_own_exclusive_hold_of_the_write_byte_is_one(self):
        for what, text in (('another process', lock_text(pid=LOCK_HOST + 1)), ('another byte', lock_text(start=121, end=121)),
                           ('the bytes before it', lock_text(start=100, end=119)), ('a shared lock', lock_text(kind='READ')),
                           ('a waiter', lock_text(waits=True)), ('another file', lock_text(file='00:25:7')),
                           ('no lock line', 'POSIX  ADVISORY  WRITE')):
            with self.subTest(held=what):
                # The poller's word came all the same: the line is wrong in the journal alone.
                got = detach_clause(detach_samples(), text={2: text})
                self.assertFalse(got.get('observed', [{}] * 3)[2].get('busy', False), got)
        self.assertTrue(self.busy(text={2: lock_text(start=0, end=1073741824)}))
        self.assertTrue(self.busy(text={2: lock_text(end='EOF')}))

    def test_t10s3a_the_polls_of_a_hold_are_at_most_a_millisecond_apart(self):
        def spaced(ns):
            """One poll left out before sample 2's Enter, the one after it ends `ns` after the one before began."""
            samples = detach_samples()
            locks = lock_rows(samples, without=lambda k, at: k == 2 and at == 0)
            enter = samples[2]['enter_mono_ns']
            [row] = [r for r in locks['rows'] if isinstance(r, list) and r[0] == enter + MS // 2]
            row[1] = enter - MS // 2 + ns
            return tui_judge.detach_clause(samples, locks, PARTS, *CLOCKS)
        self.assertTrue(spaced(MS)['observed'][2]['busy'])
        got = spaced(MS + 1)
        self.assertEqual((got['status'], got['observed'][2]['busy'], got['busy']), ('PASS', False, 7), got)
        self.assertEqual(got['observed'][2]['max_gap_ns'], MS + 1)

    def test_t10s3a_the_block_goes_on_across_the_sample(self):
        for what, change in (
                ('no part before the Enter', lambda s: s['before'].update(watermark=PARTS[0] - 1)),
                ('no part after the end', lambda s: s['after'].update(watermark=PARTS[-1])),
                ('the read before the Enter ended after it', lambda s: s['before'].update(end_mono_ns=s['enter_mono_ns'] + 1)),
                ('the read after the end began before it', lambda s: s['after'].update(start_mono_ns=s['exit_mono_ns'] - 1))):
            with self.subTest(case=what):
                samples = detach_samples()
                change(samples[2])
                self.assertFalse(self.busy(samples))
        samples = detach_samples()
        samples[2]['before'].update(end_mono_ns=samples[2]['enter_mono_ns'], watermark=PARTS[0])
        samples[2]['after'].update(start_mono_ns=samples[2]['exit_mono_ns'], watermark=PARTS[-1] - 1)
        self.assertTrue(self.busy(samples))
        got = detach_clause(samples)['observed'][2]
        self.assertEqual((got['parts_before'], got['parts_after']), (1, 1), got)

    def test_t10s3a_the_enter_is_on_the_menus_detach(self):
        for choice in ('保留运行', '取消 Run', '', None):
            with self.subTest(choice=choice):
                samples = detach_samples()
                samples[5]['choice'] = choice
                got = detach_clause(samples)
                self.assertEqual((self.said(got), got['sample']), (('FAIL', 'DETACH_CHOICE'), 5), got)

    def test_t10s3a_the_tui_ends_by_itself(self):
        for change in (dict(exit=None, signal=9), dict(exit=None, signal=15), dict(exit=1), dict(exit=0, signal=15), dict(exit=None)):
            with self.subTest(change=change):
                samples = detach_samples()
                samples[6].update(change)
                got = detach_clause(samples)
                self.assertEqual((self.said(got), got['sample']), (('FAIL', 'DETACH_EXIT'), 6), got)

    def test_t10s3a_the_enter_follows_the_pollers_word_for_this_tui(self):
        def of(locks, pred):
            return next(r for r in locks['rows'] if isinstance(r, dict) and pred(r))
        for what, change in (
                ('no word', lambda s, r: r['rows'].remove(of(r, lambda x: x.get('edge') == s[2]['tui']['pid']))),
                ('another TUI\'s', lambda s, r: s[2].update(poll=s[1]['poll'])),
                ('another poll', lambda s, r: s[2].update(poll=s[2]['poll'] + 1)),
                ('a word after the Enter', lambda s, r: s[2].update(enter_mono_ns=s[2]['enter_mono_ns'] - 2 * MS)),
                ('a hold of less than 3 ms', lambda s, r: (
                    of(r, lambda x: x.get('edge') == s[2]['tui']['pid']).update(poll=s[2]['poll'] - 1),
                    s[2].update(poll=s[2]['poll'] - 1)))):
            with self.subTest(case=what):
                samples = detach_samples()
                locks = lock_rows(samples)
                change(samples, locks)
                got = tui_judge.detach_clause(samples, locks, PARTS, *CLOCKS)
                self.assertEqual(self.said(got), ('FAIL', 'OBSERVATION_INVALID'), got)

    def test_t10s3a_a_journal_that_is_no_pollers_is_refused(self):
        def rows(change):
            samples = detach_samples()
            locks = lock_rows(samples)
            change(locks['rows'])
            return tui_judge.detach_clause(samples, locks, PARTS, *CLOCKS)

        def swap(r):
            at = [i for i, x in enumerate(r) if isinstance(x, list)]
            r[at[3]], r[at[4]] = r[at[4]], r[at[3]]
        for what, change in (
                ('polls out of order', swap), ('an unknown set', lambda r: r.insert(5, [1, 2, 99])),
                ('a set that skips a number', lambda r: r.insert(0, {'set': 7, 'locks': []})),
                ('a poll that ends before it began', lambda r: next(x for x in r if isinstance(x, list)).__setitem__(1, 0)),
                ('another row', lambda r: r.append({'held': True})), ('a row of text', lambda r: r.append('held')),
                ('a truth for a number', lambda r: next(x for x in r if isinstance(x, list)).__setitem__(2, False)),
                ('no row', lambda r: r.clear())):
            with self.subTest(case=what):
                self.assertEqual(self.said(rows(change)), ('FAIL', 'OBSERVATION_INVALID'))
        for locks in (None, {}, {'host': '4000', 'file': LOCK_FILE, 'rows': []}):
            self.assertEqual(self.said(tui_judge.detach_clause(detach_samples(), locks, PARTS, *CLOCKS)),
                             ('FAIL', 'OBSERVATION_INVALID'))
        for parts in (None, [], [3, 2], [1, 1], ['1'], [True]):
            samples = detach_samples()
            self.assertEqual(self.said(tui_judge.detach_clause(samples, lock_rows(samples), parts, *CLOCKS)),
                             ('FAIL', 'OBSERVATION_INVALID'), parts)

    def test_t10s3a_every_hold_and_gap_from_the_enter_to_the_end_is_recorded(self):
        samples = detach_samples()
        locks = lock_rows(samples, without=lambda k, at: k == 2 and MS <= at < 3 * MS)
        got = tui_judge.detach_clause(samples, locks, PARTS, *CLOCKS)['observed'][2]
        # From its Enter: held at -4 .. 0.52 ms, not looked at for 2 ms, then free.
        self.assertEqual(got, {
            'id': 'detach-2', 'duration_ns': 4 * MS, 'exit_ns': 4 * MS, 'restore_ns': MS, 'busy': True,
            'hold': [-4 * MS, 520_000], 'holds': [[-4 * MS, 520_000]], 'gaps': [[500_000, 3_020_000]], 'max_gap_ns': 2_520_000,
            'parts_before': 50, 'parts_after': 340})

    def test_t10s3a_the_order_of_one_samples_instants(self):
        samples = detach_samples()
        samples[2]['entered_mono_ns'] = samples[2]['enter_mono_ns'] - 1
        self.assertEqual(self.said(detach_clause(samples)), ('FAIL', 'CLOCK_ORDER'))
        for key in ('entered_mono_ns', 'poll', 'before', 'after'):
            samples = detach_samples()
            locks = lock_rows(samples)
            samples[2][key] = None
            got = tui_judge.detach_clause(samples, locks, PARTS, *CLOCKS)
            self.assertEqual((self.said(got), got['sample']), (('FAIL', 'SAMPLE_INVALID'), 2), key)


CLOCKS = (dict.fromkeys(('driver', 'proxy', 'lock_poller'), {'boot_id': 'b', 'time_ns': 'time:[1]'}),
          {'timer': {'pid': 1, 'start_time': 1}, 'renderer': {'pid': 2, 'start_time': 1}})


class T10S3ADetachVerdict(unittest.TestCase):
    """A round's verdict from the bound runs of its eight TUIs."""

    def reason(self, *round_):
        got = tui_path.detach_verdict(*round_)
        return got['status'], got.get('reason'), ' '.join(map(str, got.get('error', ())))

    def test_t10s3a_the_eight_runs_of_one_round_pass(self):
        runs, block = eight()
        self.assertEqual([m.invalid for m in runs], [()] * 8)
        got = tui_path.detach_verdict(runs, block)
        self.assertEqual((got['status'], got['samples'], got['busy'], got['max_ns']), ('PASS', 8, 8, 4 * MS), got)
        self.assertEqual([(m.driver, m.proxy, m.tui, m.peers) for m in runs],
                         [((300, 40), (900, 91), (500 + k, 77 + k), tuple(range(500, 508))) for k in range(8)])

    def test_t10s3a_seven_or_nine_runs_are_no_round(self):
        for n in (7, 9):
            runs, block = eight(n)
            got = tui_path.detach_verdict(runs, block)
            self.assertEqual((got['reason'], got['count']), ('DETACH_SAMPLE_COUNT', n), got)

    def test_t10s3a_four_busy_runs_are_not_enough(self):
        got = tui_path.detach_verdict(*eight(holds={k: (-4 * MS, -MS // 2) for k in range(4)}))
        self.assertEqual((got['reason'], got['busy'], got['required']), ('OBSERVATION_INVALID', 4, 5), got)

    def test_t10s3a_a_tui_counts_once(self):
        runs, block = eight()
        got = self.reason(runs[:7] + runs[:1], block)
        self.assertEqual(got[:2], ('FAIL', 'OBSERVATION_INVALID'))
        self.assertIn('one TUI', got[2])

    def test_t10s3a_the_eight_share_one_driver_and_one_proxy(self):
        runs, block = eight()
        for what, change in (
                ('driver', lambda logs, _: logs['drivers'].__setitem__(3, edit(logs['drivers'][3], 'begin', pid=301))),
                ('proxy', None)):
            with self.subTest(other=what):
                if change is None:
                    # The same process, another log of it: its bytes are not the others'.
                    other = eight(change=lambda logs, _: logs.update(proxy=edit(logs['proxy'], 'body', offset=41)
                                                                     and later(logs['proxy'])))[0]
                    mixed = runs[:3] + other[3:4] + runs[4:]
                    self.assertEqual(mixed[3].invalid, ())
                else:
                    mixed, block = eight(change=change)
                got = self.reason(mixed, block)
                self.assertEqual(got[:2], ('FAIL', 'OBSERVATION_INVALID'), got)
                self.assertIn(f'one {what}', got[2])

    def test_t10s3a_every_connection_of_the_proxy_is_one_of_the_eights(self):
        for peer in (None, 777):
            with self.subTest(peer=peer):
                runs, block = eight(change=lambda logs, _: logs.update(proxy=edit(logs['proxy'], 'accept', 4, peer=peer)))
                got = self.reason(runs, block)
                self.assertEqual(got[:2], ('FAIL', 'OBSERVATION_INVALID'), got)
                self.assertIn('no TUI of the round', got[2])

    def test_t10s3a_a_command_of_one_of_the_eight_fails(self):
        def sends(logs, _):
            c = [x['seq'] for x in logs['proxy'] if x['kind'] == 'accept'][3]
            request = next(x for x in logs['proxy'] if x['kind'] == 'request' and x['of'] == c)
            request.update(method='POST', path='/v1/commands')
            head = next(x for x in logs['proxy'] if x['kind'] == 'request_head' and x['of'] == request['seq'])
            for x in logs['proxy']:
                if x['kind'] == 'body_end':
                    x['watermark'] = x['watermark'] if x['mono_ns'] != request['mono_ns'] else None
            logs['proxy'] = insert(logs['proxy'], head['seq'], dict(
                kind='command', of=request['seq'], name='SendInput', command_id='c1'))
        runs, block = eight(change=sends)
        self.assertEqual([m.invalid for m in runs], [()] * 8)
        got = tui_path.detach_verdict(runs, block)
        self.assertEqual((got['reason'], got.get('sample'), got.get('commands')), ('DETACH_COMMAND', 3, ['SendInput:c1']), got)

    def test_t10s3a_a_run_that_did_not_come_to_its_end_fails_the_round(self):
        def none(kinds):
            return lambda logs, _: logs['drivers'].__setitem__(5, drop(logs['drivers'][5], lambda x: x['kind'] in kinds))
        for what, change in (
                ('no restore', none(('restore',))), ('no end seen', none(('left',))),
                ('no detach', none(('enter', 'entered', 'restore', 'left'))),
                ('killed', lambda logs, _: logs['drivers'].__setitem__(5, edit(
                    logs['drivers'][5], 'tui_exit', exit=None, signal=9, killed=True)))):
            with self.subTest(case=what):
                got = self.reason(*eight(change=change))
                self.assertEqual(got[:2], ('FAIL', 'OBSERVATION_INVALID'), got)
                self.assertIn('run 5', got[2])

    def test_t10s3a_the_blocks_evidence_is_whole(self):
        runs, block = eight()
        self.assertEqual(self.reason(runs)[:2], ('FAIL', 'OBSERVATION_INVALID'))
        for what, change in (('no journal', lambda b: b.pop('locks')), ('no turn of one', lambda b: b['turns'].pop()),
                             ('another TUI\'s turn', lambda b: b['turns'][2]['tui'].update(pid=9)),
                             ('two turns of one', lambda b: b['turns'].__setitem__(1, b['turns'][0])),
                             ('no part', lambda b: b.update(parts=[]))):
            with self.subTest(case=what):
                bad = copy.deepcopy(block)
                change(bad)
                self.assertEqual(self.reason(runs, bad)[:2], ('FAIL', 'OBSERVATION_INVALID'))
        for clock in (None, {'boot_id': 'other', 'time_ns': 'time:[1]'}):
            self.assertEqual(self.reason(runs, dict(block, clock=clock))[1], 'CLOCK_IDENTITY')


def later(proxy):
    """The proxy's log with its last line one nanosecond later."""
    return proxy[:-1] + [dict(proxy[-1], mono_ns=proxy[-1]['mono_ns'] + 1)]


class T10S3ADetachLines(unittest.TestCase):
    """What the derivation asks of a detach's lines (tui/detach.rs)."""

    def test_t10s3a_the_lines_of_a_detach_have_one_order_and_one_child(self):
        def put(d, kind, **fields):
            return edit(d, kind, **fields)
        [m], _ = eight(1)
        self.assertEqual(m.invalid, ())
        for what, change, word in (
                ('the Enter on an older frame', reframed, 'enter'),
                ('another process\'s start time', lambda d: put(d, 'left', start_time=1), 'left'),
                ('another end than the reaped one', lambda d: put(d, 'left', exit=3), 'tui_exit'),
                ('a signal the reaped one has not', lambda d: put(d, 'left', exit=None, signal=15), 'tui_exit'),
                ('two Enters', lambda d: insert(d, nth(d, 'entered')['seq'], {k: v for k, v in nth(d, 'enter').items()
                                                                               if k not in ('seq', 'mono_ns')}), 'enter'),
                ('a line inside the write', lambda d: insert(d, nth(d, 'enter')['seq'], {
                    'kind': 'out', 'read_ns': 1, 'offset': 10 ** 6}), 'entered'),
                ('the restore before the write', lambda d: moved(d, 'restore', 'check'), 'restore'),
                ('the end before the write', lambda d: moved(d, 'left', 'check'), 'left')):
            with self.subTest(case=what):
                def edited(logs, _):
                    logs['drivers'][0] = change(logs['drivers'][0])
                [m], _ = eight(1, change=edited)
                self.assertTrue(m.invalid, what)
                self.assertIn(word, ' '.join(m.invalid))

    def test_t10s3a_what_follows_the_restore_is_in_it(self):
        # R4: `?1049l and what follows it`: the last byte of the terminal's own end, wherever the line of the sequence is.
        def more(logs, _):
            d = logs['drivers'][0]
            at = nth(d, 'restore')
            d = insert(d, at['seq'], {'kind': 'out', 'read_ns': at['mono_ns'], 'offset': 10 ** 6})
            nth(d, 'out', -1)['mono_ns'] += 7
            logs['drivers'][0] = d
        [m], _ = eight(1, change=more)
        self.assertEqual((m.invalid, m.detach.restore), ((), ENTER + MS + 7))


def reframed(d):
    """Another chunk and its frame after the one the Enter names."""
    at, frame = nth(d, 'check')['seq'], nth(d, 'frame', -1)
    d = insert(d, at, {'kind': 'out', 'read_ns': 1, 'offset': 10 ** 6})
    return insert(d, at + 1, {k: v for k, v in frame.items() if k not in ('seq', 'mono_ns')})


def moved(d, kind, after):
    """The line of `kind` right after the first one of `after`, its stamp that one's."""
    line = nth(d, kind)
    rest = [x for x in d if x is not line]
    k = next(i for i, x in enumerate(rest) if x['kind'] == after)
    return renumber(rest[:k + 1] + [dict(line, mono_ns=rest[k]['mono_ns'])] + rest[k + 1:])


class T10S3ALockPoll(unittest.TestCase):
    """The poller on a script of /proc/locks, then as the process it is on a lock this test holds."""

    def test_t10s3a_the_word_comes_once_when_asked_and_a_hold_has_lasted_3_ms(self):
        held = f'1: {lock_text()}\n2: {lock_text(pid=9, start=124, end=124)}\n'.encode()
        free = f'7: {lock_text(pid=9, start=124, end=124)}\n8: {lock_text(file="00:25:7")}\n'.encode()
        said, t = [], [0]
        script = [free, held, held, held, held, free, *[held] * 6]
        asks = {0: 41, 6: 42}

        def clock():
            t[0] += 1000
            return t[0]
        poller = lock_poll.Poller(LOCK_HOST, LOCK_FILE, lambda: script[poller.polls], lambda: asks.pop(poller.polls, None),
                                  said.append, clock)
        for _ in script:
            poller.poll()
            t[0] += MS
        # Held from poll 1: 3 ms at poll 4, the word; free at 5; held from 6: 3 ms at poll 9; nobody asks again.
        self.assertEqual(said, [b'41 4\n', b'42 9\n'])
        rows = [json.loads(line) for line in poller.journal().splitlines()]
        polls = [r for r in rows if isinstance(r, list)]
        self.assertEqual([r[2] for r in polls], [0, 1, 1, 1, 1, 0, *[1] * 6])
        self.assertEqual([r for r in rows if isinstance(r, dict) and 'set' in r], [
            {'set': 0, 'locks': [lock_text(pid=9, start=124, end=124)]},
            {'set': 1, 'locks': [lock_text(), lock_text(pid=9, start=124, end=124)]}])
        self.assertEqual([(r['edge'], r['poll']) for r in rows if isinstance(r, dict) and 'edge' in r], [(41, 4), (42, 9)])
        self.assertEqual([r['arm'] for r in rows if isinstance(r, dict) and 'arm' in r], [41, 42])

    def test_t10s3a_the_journal_is_what_the_judge_reads(self):
        # One reader's rows for the other: the poller's own journal of a sample's hold is the judge's busy proof.
        samples = detach_samples()
        lock_rows(samples)
        enters = [s['enter_mono_ns'] for s in samples]
        at, held = [0], f'1: {lock_text()}\n'.encode()
        asks = [s['tui']['pid'] for s in samples]
        words = {}

        def read():
            return held if any(e + HOLD[0] <= at[0] <= e + HOLD[1] for e in enters) else b''

        def asked():
            return asks.pop(0) if asks and at[0] >= enters[-len(asks)] - 5 * MS else None
        poller = lock_poll.Poller(LOCK_HOST, LOCK_FILE, read, asked, lambda word: words.update([map(int, word.split())]),
                                  lambda: at[0])
        for e in enters:
            for j in range(-12, 13):
                at[0] = e + j * MS // 2
                poller.poll()
        for s in samples:
            s['poll'] = words[s['tui']['pid']]
        rows = [json.loads(line) for line in poller.journal().splitlines()]
        got = tui_judge.detach_clause(samples, {'host': LOCK_HOST, 'file': LOCK_FILE, 'rows': rows}, PARTS, *CLOCKS)
        self.assertEqual((got['status'], got.get('busy')), ('PASS', 8), got)

    def test_t10s3a_the_process_sees_a_real_lock_and_ends_when_told(self):
        d = tmpdir(self)
        shm, arm, edge, polls, facts, ready = (d / n for n in ('x-shm', 'arm', 'edge', 'polls.jsonl', 'facts.json', 'ready.json'))
        shm.write_bytes(b'\0' * 256)
        os.mkfifo(arm)
        os.mkfifo(edge)
        ends = [os.open(p, os.O_RDWR | os.O_NONBLOCK) for p in (arm, edge)]
        self.addCleanup(lambda: [os.close(fd) for fd in ends])
        holder = subprocess.Popen([sys.executable, '-c', 'import fcntl, sys\nf = open(sys.argv[1], "r+b")\n'
                                   'sys.stdin.readline()\nfcntl.lockf(f, fcntl.LOCK_EX, 1, 120)\nprint("held", flush=True)\n'
                                   'sys.stdin.readline()', str(shm)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(lambda: (holder.stdin.close(), holder.stdout.close(), holder.wait()))
        poller = subprocess.Popen([sys.executable, '-I', '-B', str(PKG / 'lock_poll.py'), str(holder.pid), *map(str, (
            shm, arm, edge, polls, facts, ready)), str(os.getpid())])
        self.addCleanup(lambda: poller.poll() is None and (poller.kill(), poller.wait()))
        self.until(ready.exists)
        os.write(ends[0], b'77\n')
        time.sleep(0.02)
        with self.assertRaises(BlockingIOError):
            os.read(ends[1], 64)                                        # nobody holds it yet
        holder.stdin.write('\n')
        holder.stdin.flush()
        self.assertEqual(holder.stdout.readline(), 'held\n')
        self.until(lambda: self.word(ends[1]))
        self.assertEqual(self.said[0], '77')
        poller.send_signal(signal.SIGTERM)
        self.assertEqual(poller.wait(10), 0)
        got, raw = json.loads(facts.read_bytes()), polls.read_bytes()
        self.assertEqual((got['errors'], got['ended_by'], got['host'], got['sha256'], got['bytes']),
                         ([], 'stop', holder.pid, hashlib.sha256(raw).hexdigest(), len(raw)))
        self.assertFalse(set(got['cpus']) & {0, 1, 2, 3})
        rows = [json.loads(line) for line in raw.splitlines()]
        self.assertEqual(sum(isinstance(r, list) for r in rows), got['polls'])
        self.assertIn(['77', 77, int(self.said[1])], [['77', r['edge'], r['poll']] for r in rows if isinstance(r, dict) and 'edge' in r])

    def test_t10s3a_the_poller_ends_with_its_starter(self):
        d = tmpdir(self)
        (d / 'x-shm').write_bytes(b'\0' * 256)
        for name in ('arm', 'edge'):
            os.mkfifo(d / name)
        starter = subprocess.Popen([sys.executable, '-c', (
            'import os, subprocess, sys, time\n'
            'p = subprocess.Popen(sys.argv[1:] + [str(os.getpid())])\nprint(p.pid, flush=True)\ntime.sleep(60)'),
            sys.executable, '-I', '-B', str(PKG / 'lock_poll.py'), str(os.getpid()), *(str(d / n) for n in (
                'x-shm', 'arm', 'edge', 'polls.jsonl', 'facts.json', 'ready.json'))], stdout=subprocess.PIPE, text=True)
        self.addCleanup(starter.stdout.close)
        pid = int(starter.stdout.readline())
        start = start_time(pid)
        self.until((d / 'ready.json').exists)
        starter.kill()
        starter.wait()
        self.assertTrue(wait_until_ended(pid, start), 'the poller outlived its starter')

    def word(self, fd):
        try:
            self.said = os.read(fd, 64).decode().split()
        except BlockingIOError:
            return False
        return True

    def until(self, what, seconds=10):
        end = time.monotonic() + seconds
        while not what():
            self.assertLess(time.monotonic(), end, 'not in time')
            time.sleep(0.005)



class T10S3AEight(unittest.TestCase):
    """tui_detach.Eight and `verdict`: a step that fails is this decision's own, and leaves nothing behind it."""

    def eight(self, **chain):
        root = tmpdir(self)
        (root / 'bin').mkdir()
        (root / 'bin/codex').write_text('#!/bin/sh\necho author "$@"\n')
        (root / 'bin/codex').chmod(0o755)
        self.names = {'host.sock': [1, 2], 'm4px.sock': None}
        self.enterContext(mock.patch.object(tui_detach.tui_setup, 'socket_names', lambda _project: dict(self.names)))
        ledger = owned.Owned('test-detach')
        self.addCleanup(ledger.close)
        given = dict(base=root, bin=root / 'bin', end=Deadline.after(60), project=root, run_id='R', parts=[],
                     host=dict(pid='7', start_time='9'), look=lambda: None, hoh='/b/hoh', m4_measure='/b/m4')
        return tui_detach.Eight(types.SimpleNamespace(**dict(given, **chain)), ledger), ledger, root

    def test_t10s3a_a_failed_step_fails_the_detach_alone_and_closes_all_of_it(self):
        this, ledger, root = self.eight()
        this.hold()
        self.assertEqual((this.failure, (root / 'block.hold').exists()), (None, True))
        child = []

        def attaches():
            this.original = dict(self.names)
            child.append(this.ledger.popen([sys.executable, '-c', 'import time; time.sleep(60)']))
            this.processes.append(dict(pid=child[0].pid, start_time=start_time(child[0].pid)))
            raise setup.StepFailed('ready', 'the fifth TUI was not there')
        with mock.patch.object(this, '_attach', attaches), mock.patch.object(this, '_leave') as leave, \
                mock.patch.object(this, '_bind') as bind:
            this.attach()
            this.leave()
            this.bind(root, print)
        self.assertEqual((this.failure, this.left, leave.called, bind.called), ('attach: ready', [], False, False))
        self.assertIsNotNone(child[0].returncode)
        self.assertFalse((root / 'block.hold').exists(), 'the block\'s author still waits')
        self.assertTrue(all(r['ended'] is True for r in ledger.rows()))
        self.assertEqual(tui_detach.verdict(root, this.files()),
                         {'status': 'FAIL', 'reason': 'DETACH_NOT_MADE', 'step': 'attach: ready'})

    def test_t10s3a_what_did_not_come_back_is_named(self):
        this, _, _ = self.eight()
        own = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
        self.addCleanup(lambda: (own.kill(), own.wait()))

        def attaches():
            this.original = dict(self.names)
            this.processes.append(dict(pid=own.pid, start_time=start_time(own.pid)))
            self.names['host.sock'] = [1, 3]                    # the proxy's own name is still the host's
            raise private.SetupError('X', None)
        with mock.patch.object(this, '_attach', attaches):
            this.attach()
        self.assertEqual(this.left, [f'process {own.pid}', 'the socket names'])

    def test_t10s3a_the_rounds_bound_and_its_signals_are_not_the_detachs(self):
        for error in (deadline.Late(), KeyboardInterrupt()):
            this, _, _ = self.eight()
            with mock.patch.object(this, '_attach', side_effect=error), self.assertRaises(type(error)):
                this.attach()
            self.assertIsNone(this.failure)

    def test_t10s3a_the_author_waits_in_its_own_launcher_alone(self):
        this, _, root = self.eight()
        this.hold()
        codex = str(root / 'bin/codex')

        def author(*args):
            return subprocess.Popen([codex, *args], stdout=subprocess.PIPE, text=True)
        for args in (['--version'], ['app-server', '--help'], ['app-server', 'generate-json-schema']):
            self.assertEqual(author(*args).communicate(timeout=10)[0], f'author {" ".join(args)}\n')
        waits = author('app-server')
        with self.assertRaises(subprocess.TimeoutExpired):
            waits.wait(0.3)
        this.close()
        self.assertEqual(waits.communicate(timeout=10)[0], 'author app-server\n')

    def evidence(self, **change):
        """The files of a round whose eight runs are `eight()`'s, and the runs by their names."""
        read = self.__dict__.setdefault('read', tui_path.read_run)
        with mock.patch.object(tui_path, 'read_run', read):         # `eight` reads its runs too, not an earlier call's
            runs, block = eight()
        rows = block['locks']['rows']
        raw = b''.join(json.dumps(r).encode() + b'\n' for r in rows)
        facts = dict(host=LOCK_HOST, file=LOCK_FILE, polls=sum(isinstance(r, list) for r in rows), bytes=len(raw), errors=[],
                     sha256=hashlib.sha256(raw).hexdigest(), ended_by='stop', clock=block['clock'])
        said = dict(failure=None, host=dict(pid=LOCK_HOST, start_time=9), run='R', turns=block['turns'], driver_exit=0,
                    parts=block['parts'], attempt='R-tool/attempt-1', runs=[f'tui-detach-{k}' for k in range(1, 9)], seconds={})
        part = dict(run='R', attempt='R-tool/attempt-1', event='public.tool_completed')
        stream = [dict(part, seq=s) for s in block['parts']]
        # Another kind, another Run's and the load's own Tool results are no parts of the block.
        stream[3:3] = [dict(part, seq=1, event='public.message'), dict(part, seq=2, run='other')]
        stream += [dict(part, seq=900, attempt='R-append/attempt-1')]
        got = dict(raw=raw, facts=facts, said=said, stream=stream)
        for key, value in change.items():
            got[key] = value(got[key])
        self.enterContext(mock.patch.object(tui_path, 'read_run', lambda _ev, name: runs[int(name.rpartition('-')[2]) - 1]))
        return {tui_detach.LOCKS: got['raw'], tui_detach.POLLER: json.dumps(got['facts']).encode(),
                tui_detach.SAID: json.dumps(got['said']).encode(),
                tui_event.COMMITTED: b''.join(json.dumps(r).encode() + b'\n' for r in got['stream'])}

    def test_t10s3a_the_verdict_is_on_the_published_bytes(self):
        files = self.evidence()
        got = tui_detach.verdict('/ev', files)
        self.assertEqual((got['status'], got.get('busy')), ('PASS', 8), got)
        self.assertEqual(tui_detach.clock(files), {'boot_id': BOOT_ID, 'time_ns': TIME_NS})
        for name in files:
            with self.subTest(absent=name):
                got = tui_detach.verdict('/ev', {k: v for k, v in files.items() if k != name})
                self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), got)
        self.assertIsNone(tui_detach.clock({}))

    def test_t10s3a_evidence_that_is_not_this_rounds_proves_nothing(self):
        journal, parts = 'the lock journal is not the poller\'s', 'the block\'s parts are not those of the round\'s stream'
        ended = 'the lock poller did not end well'
        for what, change, why in (
                ('a journal cut short', dict(raw=lambda r: r[:r.rindex(b'\n', 0, -1) + 1]), journal),
                ('a journal of the same rows in other bytes', dict(raw=lambda r: r.replace(b'[', b'[ ', 1)), journal),
                ('a poll another count', dict(facts=lambda f: dict(f, polls=f['polls'] - 1)), 'the lock journal has not every poll'),
                ('a poller with an error', dict(facts=lambda f: dict(f, errors=['OSError'])), ended),
                ('a poller its starter ended', dict(facts=lambda f: dict(f, ended_by='starter ended')), ended),
                ('another host', dict(said=lambda s: dict(s, host=dict(pid=LOCK_HOST + 1, start_time=9))),
                 'the lock poller looked for another host'),
                ('a part the stream has not', dict(stream=lambda r: r[1:]), parts),
                ('a part the round did not see', dict(said=lambda s: dict(s, parts=s['parts'][1:])), parts),
                ('a driver that failed', dict(said=lambda s: dict(s, driver_exit=1)), 'the driver did not exit 0')):
            with self.subTest(case=what):
                got = tui_detach.verdict('/ev', self.evidence(**change))
                self.assertEqual(got, dict(status='FAIL', reason='OBSERVATION_INVALID', error=[f'detach.evidence: {why}']))
        got = tui_detach.verdict('/ev', self.evidence(said=lambda s: dict(s, runs=s['runs'][:7])))
        self.assertEqual((got['reason'], got['error'][0]),
                         ('OBSERVATION_INVALID', 'detach.runs: a connection of process 507, which is no TUI of the round'))


if __name__ == '__main__':
    unittest.main()
