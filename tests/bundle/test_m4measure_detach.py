"""M4-T10 S3-A R4: the eight detaches while the product's writer is busy (done_when `writer忙时脱离≤1s`): the clause on the raw
journals (tui_judge.detach_clause), a round's verdict from its eight bound runs (tui_path.detach_verdict), the lock poller
(lock_poll.py), and what the round starts and ends for them (tui_detach.py). Synthetic journals and processes of this test's own:
no measurement evidence."""
import contextlib, copy, errno, hashlib, http.client, itertools, json, linecache, os, signal, subprocess, sys, threading, time, types, unittest
from concurrent import futures
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import collect, deadline, enospc_round, lock_poll, owned, private, release, rss_poll, setup  # noqa: E402
import proc, tui_detach, tui_event, tui_judge, tui_path, tui_round  # noqa: E402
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
                # Wrong from its first poll on, the line gives the poller no reason for its word (T10S3P3-R-153).
                got = detach_clause(detach_samples(), text={2: text})
                self.assertEqual((self.said(got), got['sample']), (('FAIL', 'OBSERVATION_INVALID'), 2), got)
                # Wrong only in the polls after the word, it takes that one sample's busy proof.
                samples = detach_samples()
                locks = lock_rows(samples)
                rows, word = locks['rows'], next(r['poll'] for r in locks['rows'] if isinstance(r, dict) and r.get('edge') == 1002)
                rows.insert(0, {'set': 0, 'locks': [text]})
                for r in rows[1:]:
                    if isinstance(r, dict) and 'set' in r:
                        r['set'] += 1
                polls = [r for r in rows if isinstance(r, list)]
                for n, r in enumerate(polls):
                    r[2] = 0 if n > word and r[0] < samples[3]['enter_mono_ns'] - S // 2 else r[2] + 1
                got = tui_judge.detach_clause(samples, locks, PARTS, *CLOCKS)
                self.assertEqual((self.said(got), [o['busy'] for o in got['observed']]),
                                 (('PASS', None), [k != 2 for k in range(8)]), got)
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

    def test_t10s3a_the_3_ms_have_no_gap_above_a_millisecond(self):
        # T10S3P3-R-109, R-150: two short holds with nothing seen between them are no hold of 3 ms.
        def spaced(ns):
            """One poll left out of the 3 ms before sample 2's word, the one after it ends `ns` after the one before began."""
            samples = detach_samples()
            locks = lock_rows(samples, without=lambda k, at: k == 2 and at == -3 * MS)
            enter = samples[2]['enter_mono_ns']
            [row] = [r for r in locks['rows'] if isinstance(r, list) and r[0] == enter - 5 * MS // 2]
            row[:2] = [enter - 7 * MS // 2 + ns - 20_000, enter - 7 * MS // 2 + ns]
            return tui_judge.detach_clause(samples, locks, PARTS, *CLOCKS)
        self.assertEqual(self.said(spaced(MS)), ('PASS', None))
        got = spaced(MS + 1)
        self.assertEqual((self.said(got), got.get('sample')), (('FAIL', 'OBSERVATION_INVALID'), 2), got)

    def test_t10s3a_the_rows_of_the_poller_have_one_rising_time(self):
        # T10S3P3-R-152: a poll, a question and a word each begin no earlier than what was before them ended.
        def judged(change):
            samples = detach_samples()
            locks = lock_rows(samples)
            rows = locks['rows']
            arm = next(i for i, r in enumerate(rows) if isinstance(r, dict) and r.get('arm') == 1002)
            self.assertIn('edge', rows[arm + 1])
            change(rows, arm, rows[arm - 1][1], rows[arm + 2][0])
            return tui_judge.detach_clause(samples, locks, PARTS, *CLOCKS)

        def put(at, **fields):
            return lambda r, i, before, after: r[i + at].update({k: v(before, after) for k, v in fields.items()})
        self.assertEqual(self.said(judged(put(0, mono_ns=lambda b, a: b))), ('PASS', None))
        self.assertEqual(self.said(judged(put(1, said_mono_ns=lambda b, a: a))), ('PASS', None))
        for what, change in (
                ('a question before its poll ended', put(0, mono_ns=lambda b, a: b - 1)),
                ('a question at a time below zero', put(0, mono_ns=lambda b, a: -1)),
                ('a question of a truth', put(0, arm=lambda b, a: True)),
                ('a word before its question', lambda r, i, b, a: r[i + 1].update(mono_ns=r[i]['mono_ns'] - 1)),
                ('a word said before it was begun', lambda r, i, b, a: r[i + 1].update(said_mono_ns=r[i + 1]['mono_ns'] - 1)),
                ('a word after the next poll began', put(1, mono_ns=lambda b, a: a + 1, said_mono_ns=lambda b, a: a + 1)),
                ('a word whose write ended after the next poll began', put(1, said_mono_ns=lambda b, a: a + 1)),
                ('a word without the end of its write', lambda r, i, b, a: r[i + 1].pop('said_mono_ns', None)),
                ('a word after an earlier poll', lambda r, i, b, a: r[i + 1].update(poll=r[i + 1]['poll'] - 1))):
            with self.subTest(case=what):
                self.assertEqual(self.said(judged(change)), ('FAIL', 'OBSERVATION_INVALID'))
        # T10S3P3-R-252: nobody asks and is answered: the question's own row is the wrong one.
        with self.assertRaisesRegex(ValueError, 'row 2 is none of the poller'):
            tui_judge._lock_journal({'host': LOCK_HOST, 'file': LOCK_FILE, 'rows': [
                {'set': 0, 'locks': []}, [1, 2, 0], {'arm': 0, 'mono_ns': 3},
                {'edge': 0, 'poll': 0, 'mono_ns': 4, 'said_mono_ns': 5}]})
        for what, poll in (('no poll at all', -1), ('a truth for the poll', False)):
            with self.subTest(case=what), self.assertRaisesRegex(ValueError, 'none of the poller'):
                polls = [] if poll == -1 else [[1, 2, 0]]
                tui_judge._lock_journal({'host': LOCK_HOST, 'file': LOCK_FILE, 'rows': [
                    {'set': 0, 'locks': []}, *polls, {'arm': 999, 'mono_ns': 3},
                    {'edge': 999, 'poll': poll, 'mono_ns': 4, 'said_mono_ns': 5}, [6, 7, 0]]})

    def test_t10s3p3_r250_a_question_has_a_poll_before_it_and_a_poll_one_word(self):
        def judged(change):
            samples = detach_samples()
            locks = lock_rows(samples)
            change(locks['rows'], samples)
            return self.said(tui_judge.detach_clause(samples, locks, PARTS, *CLOCKS))

        def twice(rows, samples):
            at = next(i for i, r in enumerate(rows) if isinstance(r, dict) and r.get('arm') == samples[2]['tui']['pid'])
            arm, edge = rows[at], rows[at + 1]
            early = arm['mono_ns']
            rows[at:at] = [dict(arm, arm=9999), dict(edge, edge=9999, mono_ns=early, said_mono_ns=early)]
        self.assertEqual(judged(twice), ('FAIL', 'OBSERVATION_INVALID'))
        with self.assertRaisesRegex(ValueError, 'row 1 is none of the poller'):
            tui_judge._lock_journal({'host': LOCK_HOST, 'file': LOCK_FILE, 'rows': [
                {'set': 0, 'locks': []}, {'arm': 999, 'mono_ns': 1}, [2, 3, 0],
                {'edge': 999, 'poll': 0, 'mono_ns': 4, 'said_mono_ns': 5}]})

    def test_t10s3a_a_read_of_the_watermark_has_its_order(self):
        # T10S3P3-R-151: each read ends after it began, and the Run's watermark does not go back.
        for what, change, why in (
                ('a read before that ends before it began', lambda s: s['before'].update(start_mono_ns=s['before']['end_mono_ns'] + 1),
                 'CLOCK_ORDER'),
                ('a read after that ends before it began', lambda s: s['after'].update(end_mono_ns=s['after']['start_mono_ns'] - 1),
                 'CLOCK_ORDER'),
                ('a watermark that goes back', lambda s: s['after'].update(watermark=s['before']['watermark'] - 1), 'SAMPLE_INVALID'),
                ('a watermark below zero', lambda s: s['before'].update(watermark=-1), 'SAMPLE_INVALID'),
                ('a read before that began below zero', lambda s: s['before'].update(start_mono_ns=-1), 'SAMPLE_INVALID'),   # R-253
                ('a read after that began below zero', lambda s: s['after'].update(start_mono_ns=-1), 'SAMPLE_INVALID')):
            with self.subTest(case=what):
                samples = detach_samples()
                change(samples[2])
                got = detach_clause(samples)
                self.assertEqual((self.said(got), got.get('sample')), (('FAIL', why), 2), got)
        samples = detach_samples()
        samples[2]['after'].update(watermark=samples[2]['before']['watermark'])
        self.assertEqual(self.said(detach_clause(samples)), ('PASS', None))

    def test_t10s3a_the_poller_and_the_judge_have_the_same_numbers(self):
        self.assertEqual([getattr(lock_poll, k) for k in ('HOLD_NS', 'POLL_GAP_NS', 'WRITE_BYTE')],
                         [getattr(tui_judge, k) for k in ('HOLD_NS', 'POLL_GAP_NS', 'WRITE_BYTE')])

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

    def test_t10s3a_the_watermarks_are_read_on_the_drivers_clock(self):
        # T10S3P3-R-151: the round's own process reads them; its clock is one of the round's.
        runs, block = eight()
        for clock in (None, {}, {'boot_id': 'other', 'time_ns': TIME_NS}, {'boot_id': BOOT_ID, 'time_ns': 'time:[2]'}):
            with self.subTest(clock=clock):
                got = tui_path.detach_verdict(runs, dict(block, reader=clock))
                self.assertEqual((got['status'], got['reason']), ('FAIL', 'CLOCK_IDENTITY'), got)
        self.assertEqual(self.reason(runs, {k: v for k, v in block.items() if k != 'reader'})[:2], ('FAIL', 'OBSERVATION_INVALID'))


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
                ('a restore of bytes read before the Enter', lambda d: read_at(d, nth(d, 'enter')['mono_ns'] - 1), 'restore'),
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


    def test_t10s3p3_r251_the_restores_last_chunk_is_one_after_the_write(self):
        # Two clocks' reads may be equal; the journal's order is not: a chunk parsed before the Enter restored nothing after it.
        def without(logs, _):
            d = copy.deepcopy(logs['drivers'][0])
            entered, restore = nth(d, 'entered')['seq'], nth(d, 'restore')['seq']
            last = [x for x in d if x['kind'] == 'out' and x['seq'] < entered][-1]
            last['read_ns'] = last['mono_ns']
            for x in d[d.index(last):entered]:
                x['mono_ns'] = last['mono_ns']
            logs['drivers'][0] = renumber([x for x in d if not (x['kind'] == 'out' and entered < x['seq'] < restore)])
        [m], _ = eight(1, change=without)
        self.assertIn('restore', ' '.join(m.invalid))


def read_at(d, ns):
    """The chunk that completes the restore read at `ns` (T10S3P3-R-107)."""
    d, at = copy.deepcopy(d), nth(d, 'restore')['seq']
    [x for x in d if x['kind'] == 'out' and x['seq'] < at][-1]['read_ns'] = ns
    return d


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


# What the poller takes for the product's CPUs here: half of this machine's. The round's are 0-3, and a runner may have no other.
CPUS_HERE = sorted(os.sched_getaffinity(0))
PRODUCT_HERE = CPUS_HERE[:len(CPUS_HERE) // 2]
PRODUCT_ARG = ','.join(map(str, PRODUCT_HERE))


class T10S3ALockPoll(unittest.TestCase):
    """The poller on a script of /proc/locks, then as the process it is on a lock this test holds."""

    def test_t10s3a_the_word_comes_once_when_asked_and_a_hold_has_lasted_3_ms(self):
        held = f'1: {lock_text()}\n2: {lock_text(pid=9, start=124, end=124)}\n'.encode()
        free = f'7: {lock_text(pid=9, start=124, end=124)}\n8: {lock_text(file="00:25:7")}\n'.encode()
        said, t = [], [0]
        script = [free, *[held] * 5, free, *[held] * 7]
        asks = {0: 41, 7: 42}

        def clock():
            t[0] += 1000
            return t[0]
        poller = lock_poll.Poller(LOCK_HOST, LOCK_FILE, lambda: script[poller.polls], lambda: asks.pop(poller.polls, None),
                                  said.append, clock)
        for _ in script:
            poller.poll()
            t[0] += 760_000                     # neighbours less than a millisecond apart, as one hold's are
        # Held from poll 1: 3 ms at poll 5, the word; free at 6; held from 7: 3 ms at poll 11; nobody asks again.
        self.assertEqual(said, [b'41 5\n', b'42 11\n'])
        rows = [json.loads(line) for line in poller.journal().splitlines()]
        polls = [r for r in rows if isinstance(r, list)]
        self.assertEqual([r[2] for r in polls], [0, *[1] * 5, 0, *[1] * 7])
        self.assertEqual([r for r in rows if isinstance(r, dict) and 'set' in r], [
            {'set': 0, 'locks': [lock_text(pid=9, start=124, end=124)]},
            {'set': 1, 'locks': [lock_text(), lock_text(pid=9, start=124, end=124)]}])
        self.assertEqual([(r['edge'], r['poll']) for r in rows if isinstance(r, dict) and 'edge' in r], [(41, 5), (42, 11)])
        self.assertEqual([r['arm'] for r in rows if isinstance(r, dict) and 'arm' in r], [41, 42])

    def poller(self, polls, say):
        """A poller on polls [(begin, end, held)], each made at its time, asked once for TUI 77; and the time it is."""
        at, held = [0], f'1: {lock_text()}\n'.encode()
        times, ask = [], [77]

        def clock():
            at[0] = times.pop(0) if times else at[0] + 1
            return at[0]
        this = lock_poll.Poller(LOCK_HOST, LOCK_FILE, lambda: held if polls[this.polls][2] else b'',
                                lambda: ask.pop() if ask else None, say, clock)

        def go():
            for a, b, _ in polls:
                times[:] = [a, b]
                this.poll()
            return [json.loads(line) for line in this.journal().splitlines()]
        return go, at

    def test_t10s3a_the_word_is_stamped_before_it_is_written(self):
        # T10S3P3-R-101: the driver may have the word, and have written its Enter, before the poller runs again.
        told = []
        go, at = self.poller([(k * MS // 2, k * MS // 2 + 9, True) for k in range(8)], lambda word: (
            told.append(at[0]), at.__setitem__(0, at[0] + 25_000)))
        [word] = [r for r in go() if isinstance(r, dict) and 'edge' in r]
        self.assertLessEqual(word['mono_ns'], told[0])
        self.assertGreaterEqual(word['said_mono_ns'], told[0] + 25_000)

    def test_t10s3a_a_word_that_did_not_go_whole_is_none(self):
        # T10S3P3-R-101: the row is there once the message went, whole; else the poller ends with its error.
        go, _ = self.poller([(k * MS // 2, k * MS // 2 + 9, True) for k in range(8)], mock.Mock(side_effect=OSError('cut')))
        with self.assertRaises(OSError):
            go()
        r, w = os.pipe()
        self.addCleanup(os.close, r)
        self.addCleanup(os.close, w)
        lock_poll.tell_on(w)(b'77 5\n')
        self.assertEqual(os.read(r, 64), b'77 5\n')
        with mock.patch.object(lock_poll.os, 'write', lambda _fd, word: len(word) - 1), self.assertRaises(OSError):
            lock_poll.tell_on(w)(b'77 5\n')

    def test_t10s3a_the_3_ms_begin_again_after_a_gap(self):
        # T10S3P3-R-109, R-150: two short holds with 5 ms unseen between them; then the same rule to a nanosecond.
        said = []
        self.poller([(0, 20_000, True), (5 * MS, 5 * MS + 20_000, True)], said.append)[0]()
        self.assertEqual(said, [])
        for ns, want in ((MS, [b'77 5\n']), (MS + 1, [b'77 8\n'])):
            with self.subTest(gap_ns=ns):
                said.clear()
                polls = [(k * MS // 2, k * MS // 2 + 9, True) for k in (0, 1, 3, 4, 5, 6, 7, 8, 9, 10)]
                polls[2] = (MS // 2 + ns - 9, MS // 2 + ns, True)
                self.poller(polls, said.append)[0]()
                self.assertEqual(said, want)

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
            shm, arm, edge, polls, facts, ready)), PRODUCT_ARG, str(os.getpid())])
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
        self.assertEqual(got['cpus'], CPUS_HERE[len(PRODUCT_HERE):])
        rows = [json.loads(line) for line in raw.splitlines()]
        self.assertEqual(sum(isinstance(r, list) for r in rows), got['polls'])
        self.assertIn(['77', 77, int(self.said[1])], [['77', r['edge'], r['poll']] for r in rows if isinstance(r, dict) and 'edge' in r])

    def test_t10s3a_the_poller_does_not_run_on_the_products_cpus(self):
        # With no CPU beside the product's it says so and polls nothing: never ready, so the round ends.
        d = tmpdir(self)
        (d / 'x-shm').write_bytes(b'\0' * 256)
        done = subprocess.run([sys.executable, '-I', '-B', str(PKG / 'lock_poll.py'), str(os.getpid()), *(str(d / n) for n in (
            'x-shm', 'arm', 'edge', 'polls.jsonl', 'facts.json', 'ready.json')), ','.join(map(str, CPUS_HERE)), str(os.getpid())],
            timeout=30)
        got = json.loads((d / 'facts.json').read_bytes())
        self.assertEqual((done.returncode, got['polls'], got['errors']), (0, 0, ["RuntimeError: no CPU beside the product's"]))
        self.assertFalse((d / 'ready.json').exists())

    def test_t10s3a_the_poller_ends_with_its_starter(self):
        d = tmpdir(self)
        (d / 'x-shm').write_bytes(b'\0' * 256)
        for name in ('arm', 'edge'):
            os.mkfifo(d / name)
        starter = subprocess.Popen([sys.executable, '-c', (
            'import os, subprocess, sys, time\n'
            'p = subprocess.Popen(sys.argv[1:] + [str(os.getpid())])\nprint(p.pid, flush=True)\ntime.sleep(60)'),
            sys.executable, '-I', '-B', str(PKG / 'lock_poll.py'), str(os.getpid()), *(str(d / n) for n in (
                'x-shm', 'arm', 'edge', 'polls.jsonl', 'facts.json', 'ready.json')), PRODUCT_ARG], stdout=subprocess.PIPE, text=True)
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



@contextlib.contextmanager
def clocked():
    """owned.py and every wait on a clock of the test's own: a look at it takes 1 us, a sleep what it was asked for. `spend` is
    what else takes time; past `alarm` it raises the bound's Late, again each second, as deadline.Guard does."""
    clock = types.SimpleNamespace(at=1000.0, slept=0.0, alarm=None)

    def spend(seconds):
        if clock.alarm is not None and clock.at + seconds >= clock.alarm:
            clock.at = max(clock.at, clock.alarm)
            clock.alarm = clock.at + 1
            raise deadline.Late('bound')
        clock.at += seconds
    clock.spend = spend

    def now():
        clock.at += 1e-6
        return clock.at

    def sleep(_bound, step):
        spend(step)
        clock.slept += step
    with mock.patch.object(deadline, 'now', now), mock.patch.object(owned, 'now', now), mock.patch.object(Deadline, 'sleep', sleep):
        yield clock


class T10S3AOwedStops(unittest.TestCase):
    """T10S3P3-R-100: a stop that was cut before it came back is still owed, whoever closes the ledger next. owned.py, by itself
    and with the round's own handler."""

    def test_t10s3a_a_stop_cut_by_the_rounds_signal_is_made_by_the_next_close(self):
        d = tmpdir(self)
        (d / 'shm').touch()
        for name in ('arm', 'edge'):
            os.mkfifo(d / name)
        ledger = owned.Owned('round')
        locks = ledger.child('eight').child('locks')
        p = locks.popen([sys.executable, '-I', '-B', str(PKG / 'lock_poll.py'), str(os.getpid()), *(str(d / n) for n in (
            'shm', 'arm', 'edge', 'polls', 'facts', 'ready')), PRODUCT_ARG, str(os.getpid())], kind='lock-poller')
        self.addCleanup(lambda: p.poll() is None and (p.kill(), p.wait()))
        end = Deadline.after(10)
        self.assertTrue(end.wait((d / 'ready').exists, 0.005).ok)
        handler, terminate = deadline.Handler(release.Interrupted), p.terminate
        with handler:
            guard = deadline.Guard()
            guard.own()
            try:
                with mock.patch.object(p, 'terminate', side_effect=lambda: handler(signal.SIGTERM, sys._getframe())):
                    _, cut = guard.attempt(locks.close, Deadline.after(5), signals='first')
                self.assertIsInstance(cut, release.Interrupted)
                self.assertIsNone(p.poll())
                with mock.patch.object(p, 'terminate', side_effect=terminate) as again:
                    _, none = guard.attempt(ledger.close, Deadline.after(15))
                self.assertIsNone(none)
                self.assertEqual((again.call_count, p.returncode, [r['ended'] for r in ledger.rows()]), (1, 0, [True]))
            finally:
                with self.assertRaises(release.Interrupted):
                    guard.release()

    def cuts(self, error, times=1):
        """A resource whose stop raises `error` before it does anything, the first `times` times."""
        state = types.SimpleNamespace(ended=False, stops=0)

        def stop():
            state.stops += 1
            if state.stops <= times:
                raise error
            state.ended = True
            return {'stopped': state.stops}
        return state, stop, lambda: state.ended

    def test_t10s3a_a_cut_stop_is_owed_and_a_made_one_is_not(self):
        # The bound's Late comes in a stop as a signal does, an ordinary error leaves the thing alive too: the next close makes each
        # again, or this one if nobody closes the ledger after it. What read back ended is stopped no more.
        for error, raised, first in ((release.Interrupted(15), True, 1), (deadline.Late('bound'), False, 1), (OSError('no'), False, 1),
                                     (OSError('no'), False, 2)):
            with self.subTest(error=type(error).__name__, first=first):
                ledger = owned.Owned('t')
                ledger.insists = first == 2
                made, stop, ended = self.cuts(OSError(), times=0)
                ledger.register('unit', 'made', stop=stop, ended=ended)
                cut, stop, ended = self.cuts(error)
                ledger.register('unit', 'cut', stop=stop, ended=ended)
                if raised:
                    with self.assertRaises(type(error)):
                        ledger.close()
                else:
                    ledger.close()
                self.assertEqual((made.stops, cut.stops, cut.ended), (1, first, first == 2))
                rows = ledger.close()
                self.assertEqual((made.stops, cut.stops, cut.ended), (1, 2, True))
                self.assertEqual([r['ended'] for r in rows], [True, True])
                self.assertIn(type(error).__name__, rows[1]['stop_error'])
                ledger.close()
                self.assertEqual((made.stops, cut.stops), (1, 2))

    def test_t10s3a_a_cut_stop_whose_resource_ended_all_the_same_is_owed_no_more(self):
        ledger, state = owned.Owned('t'), types.SimpleNamespace(stops=0)

        def stop():
            state.stops += 1
            raise release.Interrupted(15)
        ledger.register('unit', 'u', stop=stop, ended=lambda: True)
        with self.assertRaises(release.Interrupted):
            ledger.close()
        self.assertEqual(([r['ended'] for r in ledger.close()], state.stops), ([True], 1))

    def test_t10s3a_a_cut_end_and_a_cut_child_are_made_by_the_owners_close(self):
        ledger = owned.Owned('t')
        cut, stop, ended = self.cuts(release.Interrupted(15))
        duty = ledger.register('unit', 'u', stop=stop, ended=ended)
        with self.assertRaises(release.Interrupted):
            ledger.end(duty)
        inner, stop, ended = self.cuts(release.Interrupted(15))
        kid = ledger.child('a').child('b')
        kid.register('unit', 'v', stop=stop, ended=ended)
        with self.assertRaises(release.Interrupted):
            kid.close()
        self.assertEqual([r['ended'] for r in ledger.close()], [True, True])
        self.assertEqual((cut.stops, inner.stops), (2, 2))

    def test_t10s3a_a_cut_creator_is_ended_before_what_it_made(self):
        # The creator's end comes first in the next close too (DC-R23d): what it can make reads ended only after it.
        ledger, order = owned.Owned('t'), []
        made = ledger.register('scope', 'made', stop=lambda: order.append('made'), ended=lambda: 'made' in order)
        state, stop, ended = self.cuts(release.Interrupted(15))
        ledger.register('launcher', 'creator', stop=lambda: (stop(), order.append('creator')), ended=ended, creates=[made], stop_s=0.05)
        with self.assertRaises(release.Interrupted):
            ledger.close()
        self.assertEqual(order, ['made'])
        self.assertEqual([r['ended'] for r in ledger.close()], [True, True])
        self.assertEqual((order, state.stops), (['made', 'creator', 'made'], 2))

    def test_t10s3a_a_close_cut_outside_a_stop_is_gone_on_with(self):
        # The first interrupt can come between two stops as well: the ledger is not closed for that.
        ledger = owned.Owned('t')
        state, stop, ended = self.cuts(OSError(), times=0)
        ledger.register('unit', 'u', stop=stop, ended=ended)
        with mock.patch.object(ledger, '_halt', side_effect=release.Interrupted(15)), self.assertRaises(release.Interrupted):
            ledger.close()
        self.assertEqual(([r['ended'] for r in ledger.close()], state.stops), ([True], 1))

    def cut(self, close, at):
        """What `close` raised, the round's signal coming at the first line of owned.py of which `at(frame)` is true (but
        for the interpreter's own release of a lock at the end of a `with`: no signal is heard there)."""
        with deadline.Handler(release.Interrupted):
            guard = deadline.Guard()
            guard.own()

            def trace(frame, event, _arg):
                if frame.f_code.co_filename != owned.__file__:
                    return None
                lock = getattr(frame.f_locals.get('self'), 'lock', None)
                releases = lock is not None and lock.locked() \
                    and linecache.getline(owned.__file__, frame.f_lineno).lstrip().startswith('with ')
                if event == 'line' and not releases and at(frame):
                    guard.heard(signal.SIGTERM, frame)
                return trace

            def traced():
                sys.settrace(trace)
                try:
                    return close()
                finally:
                    sys.settrace(None)
            try:
                return guard.attempt(traced, Deadline.after(30), signals='first')[1]
            finally:
                try:
                    guard.release()
                except release.Interrupted:
                    pass

    def test_t10s3p3_r202_a_waiting_parent_takes_over_what_a_cut_close_left(self):
        ledger = owned.Owned('t')
        kid, waits, cut = ledger.child('kid'), threading.Event(), threading.Event()
        stops, rows, closes = [], [], []

        def stop():
            stops.append(1)
            if len(stops) == 1:
                waits.set()
                cut.wait(10)
                raise release.Interrupted(15)

        def cut_close():
            try:
                kid.close()
            except release.Interrupted:
                closes.append('cut')
        kid.register('unit', 'u', stop=stop, ended=lambda: len(stops) > 1)
        first = threading.Thread(target=cut_close)
        first.start()
        self.assertTrue(waits.wait(10))
        parent = threading.Thread(target=lambda: rows.append(ledger.close()))
        parent.start()
        time.sleep(0.2)                 # the parent waits for the kid's close by now
        cut.set()
        first.join(10)
        parent.join(10)
        self.assertEqual((closes, len(stops), [[r['ended'] for r in x] for x in rows], ledger.owed()), (['cut'], 2, [[True]], False))

    def test_t10s3p3_r202_a_close_cut_as_it_ends_leaves_nothing_to_wait_for(self):
        ledger = owned.Owned('t')
        state, stop, ended = self.cuts(OSError(), times=0)
        ledger.register('unit', 'u', stop=stop, ended=ended)
        cut = self.cut(ledger.close, lambda f: f.f_code is owned.Owned.close.__code__ and ledger.state == 'closed')
        self.assertIsInstance(cut, release.Interrupted)
        with mock.patch.object(owned, 'CLOSE_WAIT_S', 3):
            began = time.monotonic()
            rows = ledger.close()
        self.assertLess(time.monotonic() - began, 1)
        self.assertEqual((state.stops, [r['ended'] for r in rows]), (1, [True]))

    def test_t10s3p3_r202_a_wait_without_an_answer_is_an_error_and_no_rows(self):
        ledger = owned.Owned('t')
        kid, begun, go = ledger.child('kid'), threading.Event(), threading.Event()
        kid.register('unit', 'u', stop=lambda: (begun.set(), go.wait(10)), ended=lambda: True)
        other = threading.Thread(target=kid.close)
        other.start()
        self.addCleanup(lambda: (go.set(), other.join(10)))
        self.assertTrue(begun.wait(10))
        with mock.patch.object(owned, 'CLOSE_WAIT_S', 0.1):
            with self.assertRaisesRegex(Exception, 'kid'):
                kid.close()
            rows = ledger.close()
        self.assertFalse(any(r['ended'] is True for r in rows), rows)
        self.assertEqual([r['identity'] for r in rows if 'stop_error' in r], ['kid'], rows)
        self.assertIsNot(ledger.ended(), True)
        go.set()
        other.join(10)
        self.assertEqual([(r['identity'], r['ended']) for r in ledger.close()], [('u', True)])

    def test_t10s3p3_r203_a_cut_before_a_childs_stop_makes_it_once(self):
        ledger, stops = owned.Owned('t'), []
        kid = ledger.child('kid')
        kid.register('unit', 'u', stop=lambda: stops.append(1), ended=lambda: bool(stops))
        cut = self.cut(ledger.close, lambda f: f.f_code is owned.Owned._stop.__code__ and f.f_locals['duty'] is kid.place
                       and linecache.getline(owned.__file__, f.f_lineno).strip() == 'duty.child.close()')
        self.assertIsInstance(cut, release.Interrupted)
        self.assertEqual([r['ended'] for r in ledger.close()], [True])
        self.assertEqual(len(stops), 1)

    def test_t10s3p3_r203_a_childs_stop_after_its_creators_end_is_made_once(self):
        # `late`: the creator ends after the first pass of the stops, else a first close is cut in both stops.
        for late in (True, False):
            with self.subTest(late=late):
                ledger, stops, reads = owned.Owned('t'), [], []

                def cut_first(name, error):
                    stops.append(name)
                    if not late and stops.count(name) == 1:
                        raise error
                maker = ledger.register('unit', 'maker', stop=lambda: cut_first('maker', release.Interrupted(15)), stop_s=0.05,
                                        ended=lambda: (reads.append(1), len(reads) > 1 if late else stops.count('maker') > 1)[1])
                kid = ledger.child('kid', created_by=maker)
                kid.register('unit', 'u', stop=lambda: cut_first('u', release.Interrupted(15)), ended=lambda: 'u' in stops)
                if late:
                    with mock.patch.object(maker, 'stop_s', 0):
                        rows = ledger.close()
                else:
                    with mock.patch.object(kid.duties[0], 'ended', lambda: False), self.assertRaises(release.Interrupted):
                        ledger.close()
                    rows = ledger.close()
                self.assertEqual([r['ended'] for r in rows], [True, True], rows)
                self.assertEqual(stops.count('u'), 2, stops)        # one before the maker's proven end, one after it

    def test_t10s3p3_r204_a_stop_the_enospc_rounds_bound_cut_is_owed(self):
        this, stops = enospc_round.Round.__new__(enospc_round.Round), []
        this.ledger = owned.Owned('enospc')

        def stop():
            stops.append(1)
            if len(stops) == 1:
                time.sleep(5)
        this.host_duty = this.ledger.register('host', 'h', stop=stop, ended=lambda: len(stops) > 1)
        this.client_duty = this.ledger.register('client', 'c', stop=lambda: None, ended=lambda: True, creates=[this.host_duty])
        with self.assertRaises(Exception), enospc_round._on_time(Deadline.after(0.1)):
            this.stop()
        self.assertEqual((len(stops), this.ledger._owes(this.host_duty)), (1, True))
        self.assertEqual([r['ended'] for r in this.ledger.close()], [True, True])
        self.assertEqual((len(stops), enospc_round.Late.code), (2, 'ROUND_DEADLINE'))

    def test_t10s3p3_r400_an_end_that_was_proven_stays_when_its_creator_is_read_again(self):
        # The enospc round's order: the client ended, the host's stop cut by the bound, the host read back; then the last close.
        for ends, stopped in ((True, 1), (False, 2)):
            with self.subTest(ends=ends):
                this, stops = enospc_round.Round.__new__(enospc_round.Round), []
                this.ledger = ledger = owned.Owned('enospc')

                def stop():
                    stops.append(1)
                    if len(stops) == 1:
                        raise enospc_round.Late('bound')
                this.host_duty = ledger.register('host', 'h', stop=stop, ended=lambda: ends or len(stops) > 1)
                this.client_duty = ledger.register('client', 'c', stop=lambda: None, ended=lambda: True, creates=[this.host_duty])
                with contextlib.nullcontext() if ends else self.assertRaises(Exception):
                    this.stop()
                self.assertEqual(ledger._owes(this.host_duty), not ends)
                over = this.client_duty.over
                self.assertEqual(([r['ended'] for r in ledger.close()], len(stops)), ([True, True], stopped))
                self.assertEqual((over is not None, this.client_duty.over), (True, over))      # written once, though read again

    def test_t10s3p3_r401_a_creators_end_that_was_proven_is_not_asked_for_again_and_not_reported(self):
        # The launcher ends late, the bound cuts the second stop of what it made, and then nobody says of the launcher any more.
        ledger, reads, stops = owned.Owned('t'), [], []

        def stop():
            stops.append(1)
            if len(stops) == 2:
                raise deadline.Late('bound')

        def launcher():
            reads.append(1)
            if len(reads) != 3:
                raise OSError('no answer')
            return True
        made = ledger.register('scope', 'made', stop=stop, ended=lambda: len(stops) > 2)
        ledger.register('launcher', 'launcher', stop=lambda: None, ended=launcher, creates=[made], stop_s=0.05)
        self.assertEqual(([r['ended'] for r in ledger.close()], len(stops)), ([False, None], 2))    # once more, no third time
        self.assertTrue(ledger.owed())
        for _ in range(2):
            self.assertEqual(([r['ended'] for r in ledger.close()], len(stops), ledger.owed()), ([None, None], 3, False))

    def chained(self, at=None):
        """A chain of three: each ends, and makes the next one, only as the close reads everything back for the last time. The
        close is cut at line event `at` of owned.py, then made again. (The lines of the first, the stops, the readbacks, what is wrong)."""
        ledger, live, stops, back, lines = owned.Owned('t'), {'a'}, [], [], []

        def duty(name, creates=(), makes=None):
            def stop():
                stops.append(name)
                if name != 'a' and name in live:
                    live.symmetric_difference_update({name, makes} - {None})

            def ended():
                if name == 'a' and back:
                    live.symmetric_difference_update({'a', 'b'} if 'a' in live else set())
                return name not in live
            return ledger.register('unit', name, stop=stop, ended=ended, creates=creates, stop_s=0.05)
        readback = ledger.readback
        c = duty('c')
        b = duty('b', [c], 'c')
        duty('a', [b])

        def here(frame):
            lines.append(frame.f_lineno)
            return len(lines) == at
        with mock.patch.object(ledger, 'readback', side_effect=lambda *a: (back.append(1), readback(*a))):
            cut = self.cut(ledger.close, here)
            count = len(lines)
            rows = ledger.close()
        wrong = [] if (cut is None) == (at is None) else [f'not cut: {cut!r}']
        if live or ledger.owed() or not owned.all_ended(rows):
            wrong.append((sorted(live), ledger.owed(), [r['ended'] for r in rows]))
        return count, stops, back, wrong

    def test_t10s3p3_r401_what_the_last_readback_says_of_the_creators_is_acted_on(self):
        with clocked():
            count, stops, back, wrong = self.chained()
            self.assertEqual((stops, len(back), wrong), (['a', 'b', 'c', 'b', 'c'], 2, []))
            self.assertEqual([(at, w) for at in range(1, count + 1) if (w := self.chained(at)[3])], [])

    def test_t10s3p3_r401_a_stop_cut_after_its_creators_end_is_the_next_closes(self):
        # The creator is over, and read so again and again; the bound cut the stop after that: this close does not make it again.
        ledger = owned.Owned('t')
        state, stop, ended = self.cuts(deadline.Late('bound'))
        made = ledger.register('scope', 'made', stop=stop, ended=ended)
        ledger.register('launcher', 'creator', stop=lambda: None, ended=lambda: True, creates=[made])
        self.assertEqual(([r['ended'] for r in ledger.close()], state.stops, ledger.owed()), ([False, True], 1, True))
        self.assertEqual(([r['ended'] for r in ledger.close()], state.stops, ledger.owed()), ([True, True], 2, False))

    def test_t10s3p3_r401_a_stop_settles_nothing_until_its_thing_reads_ended(self):
        # Every close stops it again. The round's own makes one more try, where the stop failed and the thing reads alive;
        # what stands beside it and was stopped well is not stopped with it.
        for name, answer, reads, tries in (
                ('the manager refused it', dict(stop_exit=1), False, 2), ('it says it is not ok', dict(ok=False), False, 2),
                ('it raised', OSError('no'), False, 2), ('it was refused, and nobody says of the thing', dict(stop_exit=1), None, 1),
                ('it came back well', dict(stop_exit=0, ok=True), False, 1), ('the bound cut it', deadline.Late('bound'), False, 1)):
            with self.subTest(name):
                ledger, stops = owned.Owned('t'), []
                ledger.insists = True
                kid = ledger.child('kid').child('of it')

                def stop():
                    stops.append('u')
                    if isinstance(answer, Exception):
                        raise answer
                    return answer
                kid.register('unit', 'u', stop=stop, ended=lambda: reads)
                kid.register('unit', 'beside', stop=lambda: stops.append('beside'), ended=lambda: False)
                kid.close()
                self.assertEqual((stops.count('u'), stops.count('beside')), (1, 1))
                for close in (1, 2):
                    rows = ledger.close()
                    self.assertEqual((stops.count('u'), stops.count('beside')), (1 + close * tries, 1 + close))
                    self.assertEqual(([r['ended'] for r in rows], ledger.owed()), ([reads, False], True))

    def test_t10s3p3_r401_what_the_last_readback_makes_due_is_stopped_alone(self):
        # The launcher ends as everything is read for the last time: its scope is stopped once more, not what stands beside it.
        ledger, stops, back = owned.Owned('t'), [], []
        kid = ledger.child('kid')
        scope = kid.register('scope', 'scope', stop=lambda: stops.append('scope'), ended=lambda: stops.count('scope') > 1)
        kid.register('unit', 'beside', stop=lambda: stops.append('beside'), ended=lambda: False)
        kid.register('unit', 'launcher', stop=lambda: stops.append('launcher'), ended=lambda: bool(back), creates=[scope], stop_s=0.05)
        readback = ledger.readback
        with mock.patch.object(ledger, 'readback', side_effect=lambda *a: (back.append(1), readback(*a))):
            rows = ledger.close()
        self.assertEqual([r['ended'] for r in rows], [True, False, True])
        self.assertEqual([stops.count(n) for n in ('scope', 'beside', 'launcher')], [2, 1, 1])

    def test_t10s3p3_r401_a_good_stop_does_not_hide_the_one_that_failed(self):
        # tui_round.prove judges every answer of the host's stops: the second one failed, the third did it.
        ledger, stops, reads = owned.Owned('t'), [], []
        ledger.insists = True
        answers = [dict(ok=True, stop_exit=0), dict(ok=False, stop_exit=1), dict(ok=True, stop_exit=0)]
        host = ledger.register('host', 'h', stop=lambda: (stops.append(1), answers[len(stops) - 1])[1], ended=lambda: len(stops) > 2)
        ledger.register('client', 'c', stop=lambda: None, ended=lambda: (reads.append(1), len(reads) > 1)[1], creates=[host], stop_s=0)
        row = ledger.close()[0]
        self.assertEqual((len(stops), row['ended'], row['stop'], row['restop']), (3, True, *answers[:2]))

    def test_t10s3p3_r401_a_ledger_that_is_open_can_still_make_something(self):
        # What it can make was stopped early, before anything was in it: that is not its end.
        ledger, live, stops = owned.Owned('t'), set(), []
        made = ledger.register('scope', 'made', stop=lambda: (stops.append(1), live.discard('made')), ended=lambda: 'made' not in live)
        driver = ledger.child('driver')
        owned.link(driver.place, made)
        ledger.end(made)
        driver.register('unit', 'launcher', stop=lambda: live.add('made'), ended=lambda: True)
        rows = ledger.close()
        self.assertEqual((live, len(stops), [r['ended'] for r in rows]), (set(), 2, [True, True]))

    def test_t10s3p3_r401_a_child_without_an_answer_is_not_asked_again_in_the_same_close(self):
        # Another thread stops its unit since before the creator was over. Once is an answer to wait for, and the close ends.
        ledger, begun, go = owned.Owned('t'), threading.Event(), threading.Event()
        maker = ledger.register('unit', 'maker', stop=lambda: None, ended=lambda: True)
        kid = ledger.child('kid', created_by=maker)
        kid.register('unit', 'u', stop=lambda: (begun.set(), go.wait(10)), ended=lambda: True)
        other = threading.Thread(target=kid.close)
        other.start()
        self.addCleanup(lambda: (go.set(), other.join(10)))
        self.assertTrue(begun.wait(10))
        with mock.patch.object(owned, 'CLOSE_WAIT_S', 0.1):
            began = time.monotonic()
            rows = ledger.close()
        self.assertLess(time.monotonic() - began, 5)
        self.assertEqual([(r['kind'], r['ended']) for r in rows], [('unit', True), ('ledger', None), ('unit', None)])
        go.set()
        other.join(10)
        self.assertEqual([(r['kind'], r['ended']) for r in ledger.close()], [('unit', True), ('unit', True)])

    def test_t10s3p3_r302_what_a_creator_never_proven_ended_can_make_is_stopped_by_each_close(self):
        ledger, stops = owned.Owned('t'), []
        made = ledger.register('scope', 'made', stop=lambda: stops.append(1), ended=lambda: True)
        ledger.register('launcher', 'creator', stop=lambda: None, ended=lambda: False, creates=[made], stop_s=0.05)
        for close in (1, 2, 3):
            self.assertEqual(([r['ended'] for r in ledger.close()], len(stops)), ([None, False], close))

    def test_t10s3p3_r302_what_a_creator_made_after_its_childs_own_close_is_stopped(self):
        # A client closes its own ledger while it runs (private.client): its rows are its own; its owner looks again after its end.
        ledger, live, stops = owned.Owned('t'), {'client', 'unit'}, []
        client = ledger.register('client', 'client', stop=lambda: live.symmetric_difference_update({'client', 'unit'}),
                                 ended=lambda: 'client' not in live)
        kid = ledger.child('kid', created_by=client)
        kid.register('unit', 'unit', stop=lambda: (stops.append(1), live.discard('unit'))[0], ended=lambda: 'unit' not in live)
        self.assertEqual([r['ended'] for r in kid.close()], [True])
        rows = ledger.close()
        self.assertEqual((live, len(stops), [r['ended'] for r in rows]), (set(), 2, [True, True]))
        ledger.close()
        self.assertEqual(len(stops), 2)

    def test_t10s3p3_r304_a_child_without_an_answer_has_none_until_its_close_came_back(self):
        ledger = owned.Owned('t')
        kid, begun, go = ledger.child('kid'), threading.Event(), threading.Event()
        kid.register('unit', 'u', stop=lambda: (begun.set(), go.wait(10)), ended=lambda: True)
        other = threading.Thread(target=kid.close)
        other.start()
        self.addCleanup(lambda: (go.set(), other.join(10)))
        self.assertTrue(begun.wait(10))
        with mock.patch.object(owned, 'CLOSE_WAIT_S', 0.1):
            ledger.close()
        self.assertFalse(ledger.ended())
        cut = self.cut(ledger.close, lambda f: f.f_code is owned.Owned._take.__code__ and f.f_locals['self'] is kid)
        self.assertIsInstance(cut, release.Interrupted)
        self.assertEqual((other.is_alive(), kid.state), (True, 'closing'))      # still that thread's, not given back by this one
        self.assertEqual([(r['kind'], r['ended']) for r in ledger.rows()], [('ledger', None), ('unit', None)])
        go.set()
        other.join(10)
        self.assertEqual([(r['kind'], r['ended']) for r in ledger.close()], [('unit', True)])

    def swept(self, which, at, clock, late, makes, closes, lose=False, bound=None, error=None):
        """One tree of ledgers whose `which` is closed with a cut at line event `at` of owned.py (None: none), then the parent of all
        closed by `closes`: (the line events of the first close, what is wrong after the second). `late`: the creators end only after
        their `stop_s`, two stops raise once though they took hold, and a creator's first readback raises (T10S3P3-R-351); `makes`:
        a creator makes its thing as it ends, so after that one's first stop (T10S3P3-R-302); `lose`: a creator that was read ended
        gives no answer from then on; `bound`: the so many-th stop of all does nothing but raise `error` (T10S3P3-R-401). Wrong too:
        a stop of what is over, and a second one in one close, but for its makers' end since, or once for an error in the round's."""
        root = owned.Owned('round')
        root.insists = True
        kid = root.child('eight')
        driver, wrong, live, ends, duties = kid.child('driver'), [], set(), {}, {}
        made, failed, tried, top = {}, set(), set(), [which == 'parent']      # of the close that runs: how each stop began, what it came to
        raises, unread = ({'scope', 'log'}, {'launcher'}) if late else (set(), set())
        things, stops, read = {'launcher': 'scope', 'maker': 'unit'}, [], set()

        def tick():
            for name in [n for n in ends if n in live and clock.at >= ends[n]]:
                live.discard(name)
                live.update({things[name]} if makes else ())

        def once(name, names):
            if name in names:
                names.discard(name)
                raise OSError(name)

        def leaf(ledger, name, creates=(), creators=lambda: ()):
            def stop():
                stops.append(name)
                if duties[name].over is not None:
                    wrong.append(f'{name} stopped after its end')
                since = all(d.over is not None for d in creators())
                if name in made and since == made[name]:
                    if not top[0] or name not in failed or name in tried:
                        wrong.append(f'{name} stopped again')
                    tried.add(name)
                made[name] = since
                failed.discard(name)
                if len(stops) == bound:
                    failed.update({name} if isinstance(error, OSError) else ())
                    raise error
                failed.update({name} & raises)
                tick()
                if name in things:
                    ends.setdefault(name, clock.at + (0.3 if late else 0))
                else:
                    live.discard(name)
                once(name, raises)

            def ended():
                once(name, unread)
                if name in read:
                    raise OSError(name)
                tick()
                if lose and name in things and name not in live:
                    read.add(name)
                return name not in live
            live.add(name)
            duties[name] = ledger.register('unit', name, stop=stop, ended=ended, creates=creates, stop_s=0.2)
        leaf(root, 'log')
        leaf(kid, 'TUI', creators=lambda: [driver.place])
        owned.link(driver.place, duties['TUI'])
        driver.place.stop_s = 0.2
        leaf(driver, 'scope', creators=lambda: [duties['launcher']])
        leaf(driver, 'launcher', creates=[duties['scope']])
        leaf(kid, 'maker')
        client = kid.child('client', created_by=duties['maker'])
        leaf(client, 'unit', creators=lambda: [duties['maker']])
        lines = []

        def here(frame):
            lines.append((frame.f_code.co_name, frame.f_lineno))
            return len(lines) == at
        cut = self.cut(dict(leaf=driver, made=client, middle=kid, parent=root)[which].close, here)
        if (cut is None) != (at is None) or not isinstance(cut, (release.Interrupted, type(None))):
            wrong.append(f'not cut: {cut!r}')
        slept, before, stopped = clock.slept, len(lines), len(stops)
        tick()
        if isinstance(error, OSError) and top[0] and not late:      # the round's one close has nobody after it
            wrong += [f'{name} left alive by a refusal' for name in sorted(live)]
        top[0] = True
        for of_a_close in (made, failed, tried):
            of_a_close.clear()
        if live and owned.all_ended(root.rows()):
            wrong.append(f'ended, say the rows of the cut close, and alive are {sorted(live)}')
        try:
            rows = closes(root.close)
        except owned.Unanswered:
            rows = root.rows()
        tick()
        wrong += [f'{name} alive' for name in sorted(live)]
        if lose and owned.all_ended(rows):
            wrong.append('ended, say the rows of a creator that gave no answer')
        wrong += [f'{r["identity"]} ended={r.get("ended")}' for r in rows if r.get('ended') is not True and not lose]
        if root.owed() and not (lose and at):               # a cut can lose the one answer that there was
            wrong.append('owed')
        if clock.slept - slept > (2 if late else 0):        # a creator's end is waited for, never another thread's close
            wrong.append(f'slept {clock.slept - slept:.0f} s')
        return lines[:before], wrong, stopped

    def test_t10s3p3_r302_r303_a_close_cut_at_any_line_is_made_whole_by_the_next(self):
        text = {}
        with clocked() as clock, futures.ThreadPoolExecutor(1) as other:
            nexts = {'this thread': lambda close: close(), 'another': lambda close: other.submit(close).result()}
            for late, makes, lose in ((False, False, False), (True, False, False), (True, True, False), (True, True, True)):
                for which, (who, closes) in itertools.product(('leaf', 'made', 'middle', 'parent'), nexts.items()):
                    with self.subTest(late=late, makes=makes, lose=lose, cut=which, next=who):
                        lines, wrong, stops = self.swept(which, None, clock, late, makes, closes, lose)
                        self.assertEqual(wrong, [])
                        if which == 'parent':       # six things; the second pass stops again what the late creators can make
                            (self.assertGreater if late else self.assertEqual)(stops, 6)
                        text.setdefault(late, set()).update(
                            (name, linecache.getline(owned.__file__, line).strip()) for name, line in lines)
                        bad = {}
                        for at, line in enumerate(lines, 1):
                            if lose and who == 'another':
                                break                           # sampled: the lines of this scene are cut for one next closer
                            for why in self.swept(which, at, clock, late, makes, closes, lose)[1]:
                                bad.setdefault(why, set()).add(line)
                        # T10S3P3-R-401: the bound's own cut inside each stop, and a refusal of each.
                        for bound, error in itertools.product(range(1, stops + 1), (deadline.Late('bound'), OSError('refused'))):
                            for why in self.swept(which, None, clock, late, makes, closes, lose, bound, error)[1]:
                                bad.setdefault(why, set()).add((type(error).__name__, bound))
                        self.assertEqual({why: sorted(at) for why, at in bad.items()}, {})
        # T10S3P3-R-351: the second pass, a stop and a readback that raised were cut as well.
        for late, lines in text.items():
            self.assertLessEqual({'close', '_take', '_give', '_halt', '_stop', '_read'}, {name for name, _ in lines}, late)
        only = {line for _, line in text[True] - text[False]}
        for line in ("duty.row[f'{key}_error'] = f'{type(exc).__name__}: {exc}'[-2000:]",
                     "row['ended_error'] = f'{type(exc).__name__}: {exc}'[-2000:]"):
            self.assertIn(line, only)


class T10S3ARoundsLastClose(unittest.TestCase):
    """T10S3P3-R-401: tui_round.Round from the failed attach of the eight to its end, with the ledger, the units' stops and their
    readbacks as they are; the private manager is the test's, call by call, on a clock of the test's own. Nothing real is started."""
    LAUNCHER, DRIVER = 'hoh-m4-driver-x-tui-block-detach.service', 'hoh-m4-driver-x-tui-block-detach-run.scope'

    def manager(self, root, systemctl):
        p = private.Private.__new__(private.Private)
        p.exec_id, p.slice, p.root = 'x', 'test.slice', root
        p.env, p.no_expansion, p.register, p.systemctl = lambda *_a: {}, list, lambda _item: None, systemctl
        return p

    def ended(self, answers, stops):
        """Round.run with a driver that only a stop of its scope ends. `answers(m)`: whether the manager says of its launcher now
        (it ended at its stop); `stops`: what each stop of the scope comes to. What is alive, the stops made, the round, its rows."""
        root, live = tmpdir(self), set()
        m = types.SimpleNamespace(stops=[], host=False)

        def answer(rc, text=''):
            return types.SimpleNamespace(returncode=rc, stdout=text, stderr='')

        def systemctl(op, unit, *props):
            if op == 'show' and props[-1].startswith('Id,'):
                return answer(1)                            # so the attach fails with the driver up
            if unit == self.LAUNCHER and op == 'show' and not answers(m):
                return answer(1)
            if unit == self.DRIVER and op == 'stop':
                m.stops.append(m.clock.at)
                how = stops[len(m.stops) - 1] if len(m.stops) <= len(stops) else 'one too many'
                if how == 'late':
                    raise deadline.Late('bound')
                live.difference_update({unit} if how == 'done' else ())
                return answer(how != 'done')
            return answer(0, 'LoadState=loaded\nActiveState=active\n' if unit in live else 'LoadState=not-found\n')

        def launch(_argv, **_kw):
            live.add(self.DRIVER)
            (root / 'detach/1').mkdir()
            proc.write_json(root / 'detach/1/ready.json', dict(driver=dict(pid=os.getpid(), start_time='1')))
            return answer(0)
        ledger, closes = owned.Owned('measure-tui-block'), []
        (root / 'codex').touch()
        chain = types.SimpleNamespace(
            base=root, bin=root, project=root, p=self.manager(root, systemctl), run_id='R', hoh='h', m4_measure='m', event_error=None,
            producer=None, facts={}, load_runs=list,
            enable_keys=lambda: None, prepare=lambda **_kw: None, produce=lambda: None, configure=lambda: None,
            host=dict(pid=os.getpid(), start_time=start_time(os.getpid())),
            start_host=lambda: ledger.register('host', 'h', stop=lambda: setattr(m, 'host', True) or dict(ok=True), ended=lambda: True),
            start_run=lambda: ledger.register('run', 'r', stop=lambda: dict(ok=True), ended=lambda: True))
        this = tui_round.Round(root, lambda _text: None)
        this.project, this.slice = root, ('none', 0)
        this.seen.update(children=dict(before=proc.all_children(), cut=0, after=None), slice=dict(before='empty', after=None))
        close = ledger.close
        with clocked() as m.clock, deadline.Handler(release.Interrupted), mock.patch.object(owned, 'run', launch), \
                mock.patch.object(tui_round.tui_setup, 'CloneChain', return_value=chain), \
                mock.patch.object(tui_round.tui_setup, 'socket_names', lambda _p: {'host.sock': [1, 2], 'm4px.sock': None}), \
                mock.patch.object(tui_round.tui_setup, 'slice_state', lambda *_a: 'populated' if live else 'empty'), \
                mock.patch.object(this, 'clear', return_value=True), mock.patch.object(this, 'publish'), \
                mock.patch.object(ledger, 'close', lambda: (closes.append(1), close())[1]):
            this.end = chain.end = Deadline.after(600)
            this.over = Deadline.after(600 + tui_round.CLEANUP_S)
            this.guard.own()
            try:
                this.run([], chain.p, None, None, None, ledger)
            finally:
                this.guard.release()
        self.assertEqual(len(closes), 1)
        self.assertIn('TUI_STEP_FAILED: detach', this.failures[0])
        return live, len(m.stops), this, ledger

    def test_t10s3p3_r401_the_rounds_one_close_leaves_no_driver_whatever_is_said_of_its_launcher(self):
        def since(m, k):
            return m.clock.at - m.stops[k - 1]
        for name, answers, stops, proven in (
                ('it answered once and again as the round ends', lambda m: len(m.stops) == 1 or m.host, ('refused', 'late', 'done'), True),
                ('it answered once', lambda m: len(m.stops) == 1, ('refused', 'late', 'done'), False),
                ('it always answered', lambda m: True, ('late', 'done'), True),
                ('it never answered', lambda m: False, ('refused', 'done'), False),
                # Its scope is stopped once more in the same close, whichever readback the answer first came to.
                ('it answered the last readback', lambda m: m.host, ('refused', 'refused', 'done'), True),
                ('it answered the wait of the ledger above', lambda m: len(m.stops) > 1 and since(m, 2) > 15,
                 ('refused', 'refused', 'done'), True)):
            with self.subTest(name):
                live, made, this, ledger = self.ended(answers, stops)
                self.assertEqual((live, made), (set(), len(stops)))
                self.assertEqual({r['identity']: r['ended'] for r in ledger.rows()}[self.DRIVER], True if proven else None)
                self.assertEqual(any(f.startswith('RESOURCES_NOT_ENDED') for f in this.failures), not proven)

    def test_t10s3p3_r401_a_stop_refused_after_the_launchers_end_is_made_again_by_the_rounds_one_close(self):
        # The manager refuses in its answer (`stop_exit`), it raises nothing. The eight's own close stops the scope once, the round's
        # tries once more what failed and is alive, and then says so.
        for name, stops, left in (('once', ('refused', 'done'), False), ('twice', ('refused', 'refused', 'done'), False),
                                  ('always', ('refused', 'refused', 'refused'), True)):
            with self.subTest(name):
                live, made, this, ledger = self.ended(lambda m: True, stops)
                self.assertEqual((live, made), ({self.DRIVER} if left else set(), len(stops)))
                self.assertEqual({r['identity']: r['ended'] for r in ledger.rows()}[self.DRIVER], not left)
                self.assertEqual(any(f.startswith('RESOURCES_NOT_ENDED') for f in this.failures), left)
                self.assertEqual(ledger.owed(), left)

    def silent(self, call_s, closed, says=False):
        """The seconds of the round's top close when the manager answers nothing from the eight's attach on, each call failing after
        `call_s`: with the eight, the driver, the lock poller and the host. `closed`: the eight's own close came before. `says`:
        it refuses each stop, and answers that everything is active."""""
        root, up = tmpdir(self), [True]
        with clocked() as clock:
            def systemctl(op, *_args):
                if up:
                    return types.SimpleNamespace(returncode=0, stdout='LoadState=not-found\n', stderr='')
                clock.spend(call_s)
                if says:
                    return types.SimpleNamespace(returncode=int(op == 'stop'), stdout='LoadState=loaded\nActiveState=active\n', stderr='')
                raise subprocess.TimeoutExpired('systemctl', call_s) if call_s >= private.SYSTEMCTL_S else private.SetupError('ENVELOPE_SETUP', op)
            p, ledger = self.manager(root, systemctl), owned.Owned('measure-tui-block')
            ledger.insists = True
            host = tui_path.scope_duty(p, ledger, 'the-host')
            client = ledger.child('client-1')
            owned.link(client.place, host)
            tui_path.scope_duty(p, client, 'the-client')
            client.close()
            this = tui_detach.Eight(types.SimpleNamespace(base=root), ledger)
            scopes = [tui_path.scope_duty(p, this.ledger, f'tui-{k}') for k in range(tui_detach.SAMPLES)]
            driver = this.ledger.child('driver')
            for scope in scopes:
                owned.link(driver.place, scope)
            with mock.patch.object(owned, 'run', return_value=types.SimpleNamespace(returncode=0)):
                p.launcher(tui_detach.ROUND, ['m4'], root, root, owner=driver)
            poller = this.ledger.child('locks').popen([sys.executable, '-c', 'import time; time.sleep(60)'])
            up.clear()
            if closed:
                this.close()
            began, clock.alarm = clock.at, clock.at + tui_round.CLEANUP_S
            with contextlib.suppress(deadline.Late):
                ledger.close()
            self.assertIsNotNone(poller.returncode)
            self.assertIsNot(ledger.ended(), True)
            return clock.at - began

    def test_t10s3p3_r401_a_manager_that_refuses_everything_leaves_the_last_close_inside_its_time(self):
        for closed, says in itertools.product((True, False), repeat=2):
            with self.subTest(closed=closed, says=says):
                self.assertLess(self.silent(0.1, closed, says), tui_round.CLEANUP_S)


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
                     host=dict(pid=os.getpid(), start_time=start_time(os.getpid())), look=lambda: None, event_error=None, hoh='/b/hoh', m4_measure='/b/m4')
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
        self.assertEqual(tui_detach.verdict(root, this.files(), None),
                         {'status': 'FAIL', 'reason': 'DETACH_NOT_MADE', 'step': 'attach: ready'})

    def test_t10s3a_every_failure_of_its_own_ends_the_detach_alone(self):
        # T10S3P3-R-103: a command's own time limit, and what else a step raises, are no end of the round.
        for error in (subprocess.TimeoutExpired('systemd-run', 10), collect.CollectError('no'), RuntimeError('ledger'),
                      http.client.BadStatusLine('x')):
            with self.subTest(error=type(error).__name__):
                this, ledger, root = self.eight()
                this.hold()
                with mock.patch.object(this, '_attach', side_effect=error):
                    this.attach()
                self.assertEqual((this.failure, this.left, this.held.exists()), (f'attach: {type(error).__name__}', [], False))
                self.assertEqual(this.ledger.state, 'closed')
                self.assertEqual(tui_detach.verdict(root, this.files(), None)['reason'], 'DETACH_NOT_MADE')

    def test_t10s3a_the_authors_launcher_is_there_whatever_fails(self):
        # T10S3P3-R-104: the new one is made beside the old one and put in its place at once; what fails before that leaves it.
        def run(root):
            return subprocess.run([str(root / 'bin/codex'), 'x'], stdout=subprocess.PIPE, text=True, timeout=10).stdout
        whole = Path.write_text
        for what, patch in (
                ('the write', mock.patch.object(Path, 'write_text', side_effect=OSError('no space'))),
                ('half a write', mock.patch.object(Path, 'write_text', lambda p, text, **kw: (whole(p, text[:9]), 1 / 0))),
                ('the mode', mock.patch.object(Path, 'chmod', side_effect=OSError('no'))),
                ('the last rename', mock.patch.object(tui_detach.os, 'replace', side_effect=OSError('no')))):
            with self.subTest(fails=what):
                this, _, root = self.eight()
                with patch:
                    this.hold()
                self.assertTrue((this.failure or '').startswith('hold: '), this.failure)
                self.assertEqual((run(root), this.left, this.held.exists()), ('author x\n', [], False))
                self.assertLessEqual({x.name for x in (root / 'bin').iterdir()}, {'codex', 'codex.author'})
        this, _, root = self.eight()
        seen, link = [], os.replace
        with mock.patch.object(tui_detach.os, 'replace', lambda a, b: (seen.append(run(root)), link(a, b), seen.append(run(root)))):
            this.hold()
        self.assertEqual((this.failure, seen), (None, ['author x\n'] * 2))

    def test_t10s3a_the_author_waits_to_one_end_and_says_when_it_let_go(self):
        # T10S3P3-R-111: the end is an instant of the clock, not a count of naps; a wait that came to it is written down.
        this, _, root = self.eight()
        with mock.patch.object(tui_detach, 'HOLD_S', 1):
            this.hold()
        began = time.monotonic()
        got = subprocess.run([str(root / 'bin/codex'), 'app-server'], stdout=subprocess.PIPE, text=True, timeout=20)
        self.assertEqual(got.stdout, 'author app-server\n')
        self.assertTrue(1 <= time.monotonic() - began < 2, time.monotonic() - began)
        [wait] = this.waits()
        self.assertGreaterEqual(wait['let_go_mono_ns'], wait['end_mono_ns'])
        self.assertEqual(wait.get('how'), 'own end')
        self.assertTrue(this.held.exists(), 'nobody else let it go')
        this, _, root = self.eight()
        this.hold()
        waits = subprocess.Popen([str(root / 'bin/codex'), 'app-server'], stdout=subprocess.PIPE, text=True)
        self.assertTrue(Deadline.after(10).wait(this.waits, 0.005).ok)
        this.close()
        self.assertEqual(waits.communicate(timeout=10)[0], 'author app-server\n')
        [wait] = this.waits()
        self.assertLess(wait['let_go_mono_ns'], wait['end_mono_ns'])
        self.assertEqual((wait.get('how'), self.verdict(self.evidence(said=lambda s: dict(s, author=[wait])))['status']),
                         ('released', 'PASS'))

    def test_t10s3p3_r200_an_author_whose_wait_did_not_say_its_end_proves_nothing(self):
        def killed(this, _root):
            os.kill(this.waits()[0]['pid'], signal.SIGTERM)

        def unwritable(this, _root):
            this.waited.chmod(0o400)
        for what, seconds, change in (('killed', 45, killed), ('its file not writable', 1, unwritable)):
            with self.subTest(wait=what):
                this, _, root = self.eight()
                with mock.patch.object(tui_detach, 'HOLD_S', seconds):
                    this.hold()
                author = subprocess.Popen([str(root / 'bin/codex'), 'app-server'], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                          text=True)
                self.assertTrue(Deadline.after(10).wait(this.waits, 0.005).ok)
                change(this, root)
                self.assertEqual(author.communicate(timeout=20)[0], 'author app-server\n')     # the entry runs in every case
                self.assertTrue(this.held.exists(), 'nobody let it go')
                waits = this.waits()
                got = self.verdict(self.evidence(said=lambda s, waits=waits: dict(s, author=waits)))
                self.assertEqual((len(waits), got['status'], got.get('reason')), (1, 'FAIL', 'OBSERVATION_INVALID'), got)

    def attaching(self, polled=lambda this: None):
        """An Eight whose attaches are read back as this test says them; `polled` comes when the lock poller is there."""
        this, _, _ = self.eight()
        this.hold()
        shell = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
        self.addCleanup(lambda: (shell.kill(), shell.wait()))
        own, shell_id = (dict(pid=p, start_time=start_time(p)) for p in (os.getpid(), shell.pid))
        this.chain.p = types.SimpleNamespace(
            exec_id='r2', slice='r2.slice', no_expansion=lambda: [], stop_unit=lambda _u: {}, unit_ended=lambda _u: True,
            launcher=lambda *_a, **_k: [(this.d / str(k)).mkdir() for k in range(1, 9)])
        ready = dict(ready=dict(driver=own), driver=dict(launcher_shell=shell_id), proxy=own)
        with mock.patch.object(tui_path, 'ready_readback', return_value=ready), mock.patch.object(tui_path, 'wait_json'), \
                mock.patch.object(tui_path, 'tui_readback', return_value=dict(tui=own)), \
                mock.patch.object(this, '_poll', lambda _fifos, _end: polled(this)), \
                mock.patch.object(tui_detach.tui_setup, 'gone', lambda _p: False):
            this.attach()
        return this, shell

    def test_t10s3p3_r200_the_author_is_not_let_go_by_a_side_that_is_late(self):
        for left_s, failure in ((tui_detach.MARGIN_S + 10, None), (tui_detach.MARGIN_S - 1, 'attach: author'), (-1, 'attach: author')):
            with self.subTest(left_s=left_s):
                this, _ = self.attaching(lambda this: this.waited.write_text(json.dumps(dict(
                    pid=1, end_mono_ns=time.monotonic_ns() + left_s * S, let_go_mono_ns=None, how=None)) + '\n'))
                self.assertEqual((this.failure, this.held.exists()), (failure, False))
                if failure is not None:
                    self.assertIn('the author goes on by itself', json.dumps(this.detail))

    def test_t10s3p3_r300_a_wait_that_could_not_look_goes_on_waiting(self):
        # The author's own program, its first looks at the file failing: no answer lets nobody go.
        fails = '''import os, sys
stat, left = os.stat, [int(n) for n in sys.argv.pop().split()]
def look(path, *args, **kw):
    if path == sys.argv[1] and left:
        raise OSError(left.pop(), 'no answer')
    return stat(path, *args, **kw)
os.stat = look
exec(sys.argv.pop())'''
        authors, taken, unlink = [], [], Path.unlink

        def gone(path, **kw):
            if path.name == 'block.hold' and not taken:
                taken.append(getattr(authors[1], 'let_go_ns', None))
            unlink(path, **kw)

        def polled(this):
            authors.append(subprocess.Popen([sys.executable, '-I', '-S', '-c', fails, this.held, this.waited, '45', tui_detach.WAIT,
                                             ' '.join(str(n) for n in (errno.EIO, errno.ENOMEM, errno.EACCES))]))
            authors.append(this)
            self.addCleanup(lambda: (authors[0].kill(), authors[0].wait()))
            self.assertFalse(Deadline.after(0.5).wait(lambda: any(w['how'] for w in this.waits()), 0.01).ok, this.author)
        with mock.patch.object(Path, 'unlink', gone):
            this, _ = self.attaching(polled)
        self.assertEqual((this.failure, this.held.exists(), authors[0].wait(10)), (None, False, 0), this.detail)
        this.waits()
        said = json.loads(this.files()[tui_detach.SAID])
        got = self.verdict(self.evidence(said=lambda s: dict(s, **{k: said[k] for k in ('author', 'let_go_mono_ns')})))
        self.assertEqual((got['status'], len(said['author'])), ('PASS', 1), said['author'])
        self.assertEqual(taken, [said['let_go_mono_ns']])       # taken before the file goes, so no wait that saw it gone is before it
        self.assertLessEqual(said['let_go_mono_ns'], said['author'][0]['let_go_mono_ns'])

    def test_t10s3p3_r301_a_wait_that_cannot_be_read_does_not_let_the_author_go(self):
        read = Path.read_bytes
        for fails in (1, 2, 3):                     # the third is the last look before the author is let go
            with self.subTest(read=fails):
                reads = []

                def broken(path):
                    if path.name == 'block.waits':
                        reads.append(path)
                        if len(reads) == fails:
                            raise OSError(errno.EIO, 'no answer')
                    return read(path)
                with mock.patch.object(Path, 'read_bytes', broken):
                    this, _ = self.attaching(lambda this: this.waited.write_text(json.dumps(dict(
                        pid=1, end_mono_ns=time.monotonic_ns() + 45 * S, let_go_mono_ns=None, how=None)) + '\n'))
                self.assertEqual((this.failure, this.held.exists(), json.loads(this.files()[tui_detach.SAID]).get('let_go_mono_ns')),
                                 ('attach: OSError', False, None))
        this, _, _ = self.eight()
        self.assertEqual(this.waits(), [])          # a file that is not there is no wait yet
        row = json.dumps(dict(pid=8, end_mono_ns=5, let_go_mono_ns=4, how='released'))
        this.waited.write_text(row.replace('{', '{"how": "own end", ') + '\n')
        with self.assertRaises(ValueError):         # T10S3P3-R-306
            this.waits()

    def test_t10s3p3_r352_how_a_wait_ended_reaches_the_published_file(self):
        this = self.leaves()
        waits = dict(pid=8, end_mono_ns=time.monotonic_ns() + 45 * S, let_go_mono_ns=None, how=None)
        went = dict(waits, let_go_mono_ns=time.monotonic_ns(), how='released')
        this.waited.write_text(json.dumps(waits) + '\n')
        this.chain.parts = [dict(seq=1, payload=dict(attempt_id='a'))]
        os.kill(this.turns[0]['tui']['pid'], signal.SIGKILL)
        os.waitpid(this.turns[0]['tui']['pid'], 0)

        def driver_exit():                          # what the author wrote last is there with the driver's end
            this.waited.write_text(json.dumps(waits) + '\n' + json.dumps(went) + '\n')
            return '0'
        this.done = types.SimpleNamespace(exists=lambda: True, read_text=driver_exit)
        this.leave()
        self.assertEqual((this.failure, this.left), (None, []), this.detail)
        self.assertEqual(json.loads(this.files()[tui_detach.SAID])['author'], [went])

    def test_t10s3p3_r201_a_stop_that_raised_is_a_detach_not_made(self):
        def scope(this, stop, ended=lambda _scope: True):
            tui_path.scope_duty(types.SimpleNamespace(stop_unit=stop, unit_ended=ended), this.ledger, 'u')
        late = subprocess.TimeoutExpired(['systemctl'], 10)
        this, _, root = self.eight()
        this.hold()
        scope(this, mock.Mock(side_effect=late))
        this.step('leave', this.close)
        self.assertEqual((this.left, this.failure), ([], 'close: TimeoutExpired'))
        self.assertEqual(tui_detach.verdict(root, this.files(), None),
                         {'status': 'FAIL', 'reason': 'DETACH_NOT_MADE', 'step': 'close: TimeoutExpired'})
        # The later stop of one that was cut.
        this, _, _ = self.eight()
        scope(this, mock.Mock(side_effect=[release.Interrupted(15), late]), mock.Mock(side_effect=[False, True]))
        with self.assertRaises(release.Interrupted):
            this.ledger.close()
        this.close()
        self.assertEqual((this.left, (this.failure or '')[:7]), ([], 'close: '))
        # An end that could not be read once and then was: nothing failed.
        this, _, _ = self.eight()
        scope(this, lambda _scope: {}, mock.Mock(side_effect=[OSError('no answer'), True]))
        this.poller = this.ledger
        this.ledger.close()
        self.assertEqual(this.ledger.rows()[0]['ended'], None)
        this.ledger.readback()
        this.close()
        self.assertEqual((this.left, this.failure), ([], None))

    def test_t10s3p3_r205_the_drivers_launcher_that_ended_brings_nothing(self):
        this, shell = self.attaching(lambda this: this.waited.write_text(json.dumps(dict(
            pid=1, end_mono_ns=time.monotonic_ns() + 40 * S, let_go_mono_ns=None, how=None)) + '\n'))
        self.assertEqual((this.failure, this.over()), (None, None))
        shell.kill()
        shell.wait()
        self.assertIn('launcher', this.over() or '')
        this.done.write_text('0')                   # its exit file is what is asked for first
        self.assertEqual(this.over(), 'the driver ended')

    def test_t10s3p3_r206_a_wait_that_cannot_be_read_fails_once(self):
        this, _, root = self.eight()
        this.hold()
        whole = dict(pid=8, end_mono_ns=5, let_go_mono_ns=None, how=None)
        this.waited.write_text(json.dumps(whole) + '\n')
        this.step('attach', this.waits)
        with this.waited.open('a') as f:
            f.write('{"pid":8,\n')
        this.step('leave', this.waits)
        self.assertEqual((this.failure, this.left, this.held.exists()), ('leave: JSONDecodeError', [], False))
        files = this.files()
        self.assertEqual(json.loads(files[tui_detach.SAID])['author'], [whole])
        self.assertEqual(tui_detach.verdict(root, files, None)['reason'], 'DETACH_NOT_MADE')

    def test_t10s3a_what_waits_for_the_attaches_ends_before_the_author_lets_go(self):
        # T10S3P3-R-111: one end for the whole step, the poller's first poll in it, earlier than the author's own.
        self.assertLess(tui_detach.SETTLED_S + tui_detach.MARGIN_S, tui_detach.HOLD_S)
        this, _, root = self.eight()
        this.hold()
        ns = time.monotonic_ns()
        for left_s, over in ((tui_detach.MARGIN_S + 1, False), (tui_detach.MARGIN_S - 1, True)):
            with self.subTest(left_s=left_s):
                this.waited.write_text(json.dumps(dict(pid=1, end_mono_ns=ns + left_s * S, let_go_mono_ns=None)) + '\n')
                self.assertEqual(this.over() is not None, over, this.over())

    def leaves(self, parts=(1, 2, 3), **given):
        """An Eight in the middle of its leave: one TUI that never ends, a lock poller, the parts of the block committed."""
        matching = lambda *_: list(parts)  # noqa: E731
        this, ledger, root = self.eight(matching=matching, snapshot=lambda _run: {'watermark': 5}, **given)
        this.hold()
        this.original = dict(self.names)
        (this.d / '1').mkdir(parents=True)
        tui = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
        self.addCleanup(lambda: (tui.kill(), tui.wait()))
        this.turns.append(dict(tui=dict(pid=tui.pid, start_time=start_time(tui.pid)), before=None, after=None))
        this.poller = this.ledger.child('locks')
        this.watch = this.poller.popen([sys.executable, '-c', 'import time; time.sleep(60)'], kind='lock-poller')
        return this

    def test_t10s3a_an_end_of_what_is_waited_on_ends_the_wait_at_once(self):
        # T10S3P3-R-112: the poller, the driver, the host, its event stream: none of them brings the turn to its end any more.
        host = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
        self.addCleanup(lambda: (host.kill(), host.wait()))
        ident = dict(pid=host.pid, start_time=start_time(host.pid))
        for what, end, why, given in (
                ('the poller', lambda this: this.watch.kill(), 'the lock poller ended', {}),
                ('the driver', lambda this: this.done.write_text('1'), 'the driver ended', {}),
                ('the event stream', lambda this: setattr(this.chain, 'event_error', 'the event stream ended'),
                 'the event stream ended', {}),
                ('the host', lambda this: (host.kill(), host.wait()), 'the host ended', dict(host=ident))):
            for parts in ((1, 2, 3), ()):
                if what == 'the host' and not parts:
                    continue
                with self.subTest(ends=what, block=bool(parts)), mock.patch.object(tui_detach, 'END_S', 3), \
                        mock.patch.object(tui_detach.tui_setup, 'BLOCK_S', 3):
                    this = self.leaves(parts, **given)
                    end(this)
                    began = time.monotonic()
                    this.leave()
                    self.assertLess(time.monotonic() - began, 1.5)
                    self.assertIsNotNone(this.failure)
                    self.assertIn(why, json.dumps(this.detail, ensure_ascii=False))

    def test_t10s3a_the_attaches_wait_ends_with_what_they_wait_for(self):
        # T10S3P3-R-112, the attach's own waits: `over` is what each of them asks between two looks.
        this = self.leaves()
        self.assertIsNone(this.over())
        this.chain.event_error = 'cut'
        self.assertIn('event stream', this.over())
        this.chain.event_error = None
        this.watch.kill()
        this.watch.wait()
        self.assertIn('poller', this.over())
        this.watch = None
        self.assertIsNone(this.over())
        this.done.write_text('0')
        self.assertIn('driver', this.over())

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
                    parts=block['parts'], attempt='R-tool/attempt-1', runs=[f'tui-detach-{k}' for k in range(1, 9)], seconds={},
                    author=[dict(pid=1, end_mono_ns=45 * S, let_go_mono_ns=4, how='released')], let_go_mono_ns=3,
                    clock=block['reader'])
        part = dict(run='R', attempt='R-tool/attempt-1', event='public.tool_completed')
        stream = [dict(part, seq=s) for s in block['parts']]
        # Another kind, another Run's and the load's own Tool results are no parts of the block.
        stream[3:3] = [dict(part, seq=1, event='public.message'), dict(part, seq=2, run='other')]
        stream += [dict(part, seq=900, attempt='R-append/attempt-1')]
        got = dict(raw=raw, facts=facts, said=said, stream=stream)
        for key, value in change.items():
            got[key] = value(got[key])
        self.enterContext(mock.patch.object(tui_path, 'read_run', lambda _ev, name: runs[int(name.rpartition('-')[2]) - 1]))
        self.witness = dict(rows=got['stream'])     # as tui_event.read has it, of the bound file
        return {tui_detach.LOCKS: got['raw'], tui_detach.POLLER: json.dumps(got['facts']).encode(),
                tui_detach.SAID: json.dumps(got['said']).encode()}

    def verdict(self, files):
        return tui_detach.verdict('/ev', files, self.witness)

    def test_t10s3a_the_verdict_is_on_the_published_bytes(self):
        files = self.evidence()
        got = self.verdict(files)
        self.assertEqual((got['status'], got.get('busy')), ('PASS', 8), got)
        self.assertEqual(tui_detach.clock(files), {'boot_id': BOOT_ID, 'time_ns': TIME_NS})
        for name in files:
            with self.subTest(absent=name):
                got = self.verdict({k: v for k, v in files.items() if k != name})
                self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), got)
        self.assertIsNone(tui_detach.clock({}))
        for witness in (dict(refused='event-stream.jsonl: not in the record'), None):
            with self.subTest(witness=witness):
                got = tui_detach.verdict('/ev', files, witness)
                self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), got)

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
                got = self.verdict(self.evidence(**change))
                self.assertEqual(got, dict(status='FAIL', reason='OBSERVATION_INVALID', error=[f'detach.evidence: {why}']))
        went = dict(pid=1, end_mono_ns=45 * S, let_go_mono_ns=4, how='released')
        for what, waits in (('let go', [dict(went, let_go_mono_ns=45 * S + 1, how='own end')]), ('never waited', []),
                            ('of another shape', [{}]), ('of more keys', [dict(went, x=1)]),
                            ('no last row', [dict(went, let_go_mono_ns=None, how=None)]),
                            ('released at its own end', [dict(went, let_go_mono_ns=45 * S)]),
                            ('at its own end, before it', [dict(went, how='own end')]),
                            ('a truth for its time', [dict(went, let_go_mono_ns=True)]),
                            ('one of two', [went, dict(went, pid=2, let_go_mono_ns=45 * S + 1, how='own end')]),
                            ('let go at no time', [dict(went, let_go_mono_ns=0)]), ('before the clock', [dict(went, let_go_mono_ns=-1)]),
                            ('of no process', [dict(went, pid=None)]), ('of process 0', [dict(went, pid=0)]),
                            ('a truth for its process', [dict(went, pid=True)]),
                            ('a part of its end', [dict(went, end_mono_ns=45.5 * S)]),
                            ('twice', [went, dict(went, let_go_mono_ns=5)]), ('of one process', [went, dict(went, end_mono_ns=46 * S)]),
                            ('before this side let it go', [dict(went, let_go_mono_ns=2)]),
                            ('of a margin too small', [dict(went, end_mono_ns=3 + 5 * S - 1)])):
            with self.subTest(author=what):           # T10S3P3-R-111, R-200, R-300, R-350: a proof is a row that says when it was let go
                got = self.verdict(self.evidence(said=lambda s, waits=waits: dict(s, author=waits)))
                self.assertEqual(got.get('reason'), 'OBSERVATION_INVALID', got)
                self.assertNotIn('busy', got)
        for what, let_go in (('never', None), ('a truth', True), ('before the clock', 0), ('a part', 3.0), ('after it went on', 5)):
            with self.subTest(this_side_let_go=what):
                got = self.verdict(self.evidence(said=lambda s, let_go=let_go: dict(s, let_go_mono_ns=let_go)))
                self.assertEqual(got.get('reason'), 'OBSERVATION_INVALID', got)
        for least in (dict(went, let_go_mono_ns=3), dict(went, end_mono_ns=3 + 5 * S)):
            self.assertEqual(self.verdict(self.evidence(said=lambda s, least=least: dict(s, author=[least])))['status'], 'PASS')
        twice = self.evidence()
        for name, key in ((tui_detach.SAID, b'"driver_exit"'), (tui_detach.POLLER, b'"errors"')):
            with self.subTest(repeated=name):
                raw = twice[name].replace(b'{', b'{' + key + b': 1, ', 1)
                self.assertEqual(self.verdict(dict(twice, **{name: raw}))['reason'], 'OBSERVATION_INVALID')
        got = self.verdict(self.evidence(said=lambda s: dict(s, runs=s['runs'][:7])))
        self.assertEqual((got['reason'], got['error'][0]),
                         ('OBSERVATION_INVALID', 'detach.runs: a connection of process 507, which is no TUI of the round'))


if __name__ == '__main__':
    unittest.main()
