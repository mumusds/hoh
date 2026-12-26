"""M4-T10 S3-A W2 component and adversarial checks. Synthetic, never acceptance."""
import copy
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def dump(seq):
    return b''.join(json.dumps(r).encode() + b'\n' for r in seq)


class Train(unittest.TestCase):
    def test_own_task_two_trains_no_tool(self):
        self.trains(resume=False)

    def test_resume_turn_of_the_same_reader(self):
        self.trains(resume=True)

    def test_train_waits_for_on_even_when_the_request_exists(self):
        import contextlib
        import io
        import runpy
        source = ROOT / 'tests/fixtures/protocol/codex/0.174.0'
        with tempfile.TemporaryDirectory(prefix='t10s3f2-') as directory:
            root = Path(directory) / 'agent'
            root.mkdir()
            (root / 't10-burst-1').write_text(json.dumps(dict(size='80x24')))
            with mock.patch.object(sys, 'argv', ['t10_codex', str(root), str(source), '--version']), \
                    contextlib.redirect_stdout(io.StringIO()):
                train = runpy.run_path(str(PKG / 'fixtures/t10_codex'))['train']
            fields = dict(attempt_id='A', task_id='L-windows', run_id='L', role_epoch='1')
            # Freeze the fixture on its first sleep. A request-based start schedules a send here.
            with mock.patch.dict(train.__globals__, emit=mock.Mock()), \
                    mock.patch('time.monotonic_ns', side_effect=AssertionError('scheduled before .on')), \
                    mock.patch('time.sleep', side_effect=InterruptedError), self.assertRaises(InterruptedError):
                train(fields, source)

    def trains(self, *, resume):
        source = ROOT / 'tests/fixtures/protocol/codex/0.174.0'
        frames = (source / 'app-server-read-file-success/stdout.jsonl').read_bytes()
        with tempfile.TemporaryDirectory(prefix='t10s3a2-') as directory:
            root = Path(directory) / 'agent'
            root.mkdir()
            driver = root.parent / 'driver'
            driver.mkdir()
            (root / 'tool.jsonl').write_bytes(frames)
            for n, size in enumerate(('80x24', '180x40'), 1):
                (driver / f'burst-{size}.on').write_text(json.dumps(dict(size=size)))
                (root / f't10-burst-{n}').write_text(json.dumps(dict(size=size, rate=40, events=1300)))
            prompt = 'x\n#### 本次 Attempt\n' + ''.join(f'- {k}：{v}\n' for k, v in (
                ('role', 't10windows'), ('task_id', 'L-windows'), ('run_id', 'L'), ('attempt_id', 'A'),
                ('role_epoch', '1'), ('输出文件', root / 'out.jsonl')))
            thread = dict(id=2, method='thread/start')
            if resume:
                previous = json.loads(frames.splitlines()[3])['result']['thread']['id']
                thread = dict(id=2, method='thread/resume', params=dict(threadId=previous, excludeTurns=True))
            asked = [dict(id=1, method='initialize'), thread,
                     dict(id=3, method='turn/start', params=dict(input=[dict(text=prompt)]))]
            ran = subprocess.run([sys.executable, '-B', str(PKG / 'fixtures/t10_codex'), root, source, 'app-server'],
                                 input=''.join(json.dumps(x) + '\n' for x in asked), capture_output=True,
                                 text=True, timeout=30)
            self.assertEqual(ran.returncode, 0, ran.stderr[-200:])
            self.assertEqual((root / 'tool.jsonl').read_bytes(), frames)
            self.assertFalse((root / 't10-result.jsonl').exists())
            self.assertEqual((root / 'out.jsonl').read_bytes(), (root / 't10-windows-result.jsonl').read_bytes())
            self.assertEqual(json.loads((root / 'out.jsonl').read_text())['role'], 't10windows')
            bodies, complete = {}, []
            for line in ran.stdout.splitlines():
                frame = json.loads(line)
                method, params = frame.get('method'), frame.get('params')
                if method == 'item/started':
                    item = params['item']
                    self.assertEqual((item['type'], item['phase']), ('agentMessage', 'commentary'))
                    self.assertNotIn(item['id'], bodies)
                    bodies[item['id']] = []
                elif method == 'item/agentMessage/delta':
                    self.assertTrue(params['delta'].endswith('\n'))
                    bodies[params['itemId']].append(params['delta'])
                elif method == 'item/completed':
                    item = params['item']
                    self.assertEqual(item['text'], ''.join(bodies[item['id']]))
                    complete.append(item['id'])
            self.assertCountEqual(complete, bodies.keys())
            self.assertEqual(len(complete), 84)
            self.assertEqual(sum([len(x) for x in body] == [8192, 8192] for body in bodies.values()), 40)
            self.assertEqual(sum([len(x) for x in body] == [1024] for body in bodies.values()), 40)
            import tui_windows
            raw = (root / 't10-windows.jsonl').read_bytes()
            import rss_poll
            clock = rss_poll.clock_identity()
            context = dict(attempt='A', task='L-windows', run_id='L', epoch=1,
                           boot=clock['boot_id'], time_ns=clock['time_ns'], bursts=[(0, 2**62)] * 2)
            self.assertEqual(len(tui_windows.sends(raw, context)), 84)
            with self.assertRaises(ValueError):
                tui_windows.sends(raw, dict(context, boot='another'))


class Windows(unittest.TestCase):
    def setUp(self):
        import tui_windows
        self.w = tui_windows
        self.body = b'a' * 8191 + b'\n' + b'b' * 8191 + b'\n'
        self.item = sha(b'message/m')
        self.line = dict(stream='codex-app-server', item_sha256=self.item, ordinal=1,
                         first=0, last=16384, bytes=16384, last_delta_bytes=8192, reason='size',
                         opened_ns=10, closed_ns=50_000_010, discarded=False)

    def check(self, *lines, body=None):
        return self.w.coverage(lines, {self.item: self.body if body is None else body})

    def test_50000001_ns_is_late(self):
        self.assertEqual(self.check(self.line)['status'], 'PASS')
        late = self.check(dict(self.line, closed_ns=50_000_011))
        self.assertEqual((late['reason'], late['max_ns']), ('WINDOW_TIME', 50_000_001))

    def test_first_crossing_not_a_split(self):
        longer = self.body + b'!'
        row = dict(self.line, bytes=16385, last=16385)
        self.assertEqual(self.check(row, body=longer)['status'], 'PASS')
        self.assertEqual(self.check(dict(row, last_delta_bytes=1), body=longer)['reason'], 'WINDOW_BYTES')

    def test_offsets_forbidden_window_digest_and_missing_final(self):
        first = dict(self.line, last=8192, bytes=8192, reason='time')
        last = dict(first, ordinal=2, first=8192, last=16384, opened_ns=60_000_000, closed_ns=61_000_000,
                    reason='end')
        self.assertEqual(self.check(first, last)['status'], 'PASS')
        for rows in ((first,), (first, dict(last, first=8193)), (first, dict(last, sha256=sha(self.body[:8192]))),
                     (first, dict(last, discarded=True)), (last, first)):
            self.assertEqual(self.check(*rows)['reason'], 'OBSERVATION_INVALID')

    def test_line_twice(self):
        self.assertEqual(self.check(self.line, self.line)['reason'], 'OBSERVATION_INVALID')

    def test_closed_after_drain_is_not_a_valid_reading(self):
        context, records, windows, messages = self.train()
        windows[0]['window']['closed_ns'] = messages[0]['at'] + 1
        verdict = self.w.judge_raw(list(map(dump, [records, windows, messages])), context)
        self.assertEqual(verdict['detail'], 'CLOCK_ORDER')

    def test_strict_log(self):
        for change in (dict(first=False), dict(opened_ns=-1), dict(closed_ns=2**63), dict(reason='unknown'),
                       dict(last_delta_bytes=0), dict(text='x'), dict(ordinal=2)):
            self.assertEqual(self.check(dict(self.line, **change))['reason'], 'OBSERVATION_INVALID')
        with self.assertRaises(ValueError):
            self.w.decode(b'{"first":0,"first":1}')

    def test_opened_may_precede_the_previous_close_but_never_its_open(self):
        first = dict(self.line, last=8192, bytes=8192, reason='time')
        second = dict(first, ordinal=2, first=8192, last=16384, opened_ns=50_000_000,
                      closed_ns=51_000_000, reason='end')
        self.assertEqual(self.check(first, second)['status'], 'PASS')
        self.assertEqual(self.check(first, dict(second, opened_ns=9))['detail'], 'CLOCK_ORDER')

    def test_size_needs_16384(self):
        body = self.body[:-1]
        row = dict(self.line, last=len(body), bytes=len(body))
        self.assertEqual(self.check(row, body=body)['status'], 'FAIL')

    def test_time_needs_less_than_16384(self):
        self.assertEqual(self.check(dict(self.line, reason='time'))['status'], 'FAIL')

    def test_time_cannot_precede_the_timer(self):
        row = dict(self.line, last=8192, bytes=8192, reason='time')
        self.assertEqual(self.check(dict(row, closed_ns=40_000_010), body=self.body[:8192])['status'], 'PASS')
        self.assertEqual(self.check(dict(row, closed_ns=40_000_009), body=self.body[:8192])['status'], 'FAIL')

    def test_preserve_only_log_error_code(self):
        w = self.w
        error = w.backfill_log.LogError('BACKFILL_LOG_REPLACED', 'private detail')
        with mock.patch.object(w.tui_path, 'sealed', side_effect=error):
            self.assertEqual(w.measure(None, None, None), dict(status='FAIL', reason='OBSERVATION_INVALID',
                             detail='BACKFILL_LOG_REPLACED'))

    def sample(self):
        w = self.w
        identity = dict(pid=123, start='55', boot='boot', time_ns='time:[22]', attempt='A')
        context = dict(identity, task='L-windows', run_id='L', epoch=1, bursts=[[0, 4_000_000_000], [5_000_000_000, 9_000_000_000]])
        records = [dict(identity, task='L-windows', run_id='L', epoch=1, pid=124)]
        for n, (start, _) in enumerate(context['bursts'], 1):
            for ms, item, method, text in w.plan(n):
                when = start + 1_000_000_000 + ms * 1_000_000
                records.append(dict(item=item, method=method, attempt='A', bytes=len(text), sha256=sha(text.encode()),
                                    scheduled=when, before=when, after=when))

        return context, records

    def test_schedule_inside_each_burst(self):
        context, records = self.sample()
        context['bursts'][1][0] = records[1 + (len(records) - 1) // 2]['scheduled'] + 1
        with self.assertRaisesRegex(ValueError, 'CLOCK_ORDER'):
            self.w.sends(dump(records), context)

    def test_committed_must_equal_sends_even_with_new_digest(self):
        context, records = self.sample()
        items = self.w.sends(dump(records), context)
        rows = []
        for i, (item, sent) in enumerate(items.items(), 1):
            body = sent['body']
            if i == 1:
                body = b'X' + body[1:]
            rows.append(dict(seq=i, at=i, item=item, block=item, first=0, text=body.decode(),
                             sha256=sha(body), complete=True))
        with self.assertRaisesRegex(ValueError, 'CONTENT_MISMATCH'):
            self.w.committed(dump(rows), items)

    def train(self, split=0, early=0, no_boundary=False):
        w = self.w
        context, records = self.sample()
        windows, messages = [], []
        identity = {k: context[k] for k in ("pid", "start", "boot", "time_ns", "attempt")}
        items = w.sends(dump(records), context)
        for i, (item, sent) in enumerate(items.items(), 1):
            body, deltas = sent['body'], sent['deltas']
            opened, tail = deltas[0][0], deltas[max(deltas)][1]
            reason = w.KINDS[item[2]]
            if item.startswith('w1s') and int(item[3:]) < split:
                windows.append(dict(identity, window=dict(self.line, item_sha256=w.item_key(item),
                                    ordinal=len(windows) + 1, last=8192, bytes=8192, opened_ns=opened,
                                    closed_ns=opened + 41_000_000, reason='time')))
                opened, reason = opened + 40_000_000, 'end'
            if item.startswith('w1t') and int(item[3:]) < early:
                opened, reason = opened + 60_000_000, 'end'
            if item == 'w1b' and no_boundary:
                reason = 'time'
            opened = max(opened, windows[-1]['window']['opened_ns'] if windows else 0)
            closed = opened + dict(size=25_000_000, time=41_000_000, boundary=0, end=2_000_000)[reason]
            first = 8192 if reason == 'end' and item[2] == 's' else 0
            windows.append(dict(identity, window=dict(self.line, item_sha256=w.item_key(item), ordinal=len(windows) + 1,
                                first=first, last=len(body), bytes=len(body) - first, opened_ns=opened, closed_ns=closed,
                                reason=reason, last_delta_bytes=tail)))
            closed = max(closed, messages[-1]['at'] if messages else 0)
            messages.append(dict(seq=i, at=closed + 100, item=item, block='block/' + item, first=0,
                                 text=body.decode(), sha256=sha(body), complete=True))
        return context, records, windows, messages

    def verdict(self, **changes):
        context, *parts = self.train(**changes)
        return self.w.judge_raw(list(map(dump, parts)), context)

    def test_boundary_and_end_must_match_the_actual_next_frame(self):
        context, records, windows, messages = self.train()
        for index, reason in ((40, 'end'), (41, 'boundary')):
            changed = copy.deepcopy(windows)
            changed[index]['window']['reason'] = reason
            verdict = self.w.judge_raw(list(map(dump, [records, changed, messages])), context)
            self.assertEqual(verdict['detail'], 'TRIGGER')

    def test_split_needs_the_second_delta_and_a_separate_read_deadline(self):
        context, records, windows, messages = self.train(split=1)
        # Two distinct committed parts. A later take may close after the first read, never after its own.
        first = messages.pop(0)
        for i in range(2):
            body = first['text'][i * 8192:(i + 1) * 8192]
            messages.insert(i, dict(first, first=i * 8192, text=body, sha256=sha(body.encode()),
                                    at=windows[i]['window']['closed_ns'] + 1, complete=i == 1))
        for i, row in enumerate(messages, 1):
            row['seq'] = i
        raw = [dump(records), dump(windows), dump(messages)]
        self.assertEqual(self.w.judge_raw(raw, context)['status'], 'PASS')
        for key, value in (('opened_ns', records[3]['before'] - 1), ('closed_ns', messages[1]['at'] + 1)):
            bad = copy.deepcopy(windows)
            bad[1]['window'][key] = value
            self.assertEqual(self.w.judge_raw([raw[0], dump(bad), raw[2]], context)['detail'], 'CLOCK_ORDER')
        windows[0]['window']['closed_ns'] = messages[0]['at'] + 1
        self.assertEqual(self.w.judge_raw([raw[0], dump(windows), raw[2]], context)['detail'], 'CLOCK_ORDER')

    def test_ten_per_burst_and_each_legal_split(self):
        got = self.verdict(split=10, early=10)
        self.assertEqual(got['status'], 'PASS')
        self.assertEqual(got['count'], 94)
        self.assertEqual(got['bursts']['80x24'], dict(size_hits=10, time_hits=10,
                         reasons=dict(size=10, time=20, boundary=1, end=21)))

    def test_nine_size_items_in_one_burst_is_missed(self):
        got = self.verdict(split=11)
        self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'STIMULUS_MISSED'))
        self.assertEqual([b['size_hits'] for b in got['bursts'].values()], [9, 20])

    def test_time_on_size_items_cannot_replace_the_time_train_or_boundary(self):
        for changes in (dict(split=10, early=11), dict(no_boundary=True)):
            got = self.verdict(**changes)
            self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'STIMULUS_MISSED'))

    def test_full_plan_bound_reread_and_refusals(self):
        w = self.w
        context, records, windows, messages = self.train()
        raw = [dump(records), dump(windows), dump(messages)]
        with tempfile.TemporaryDirectory(prefix='t10s3a2-') as d:
            ev = Path(d)
            ref = w.bind(ev, context, raw)
            self.assertEqual(w.reread(ev, ref, context), dict(status='PASS', count=84, max_ns=41_000_000,
                             max_bytes=16384, reasons=dict(size=40, time=40, boundary=2, end=2),
                             bursts={size: dict(size_hits=20, time_hits=20, reasons=dict(size=20, time=20, boundary=1, end=1))
                                     for size in ('80x24', '180x40')}))
            with self.assertRaises(ValueError):
                w.reread(ev, ref, dict(context, attempt='another'))
            path = ev / 'm4' / w.NAME / w.FILES[1]
            path.write_bytes(raw[1][:-1])
            with self.assertRaises(w.collect.CollectError):
                w.reread(ev, ref, context)
            (ev / ref['path']).write_text('{}')
            with self.assertRaises(w.collect.CollectError):
                w.reread(ev, ref, context)
        for index, changed in ((0, raw[0][:-1]), (0, dump(records[:-1])),
                               (1, dump([dict(windows[0], attempt='B'), *windows[1:]])),
                               (2, dump(messages[:-1])), (2, dump(messages[::-1])),
                               (2, dump([dict(messages[0], sha256='wrong'), *messages[1:]]))):
            with self.subTest(index=index), self.assertRaises(ValueError):
                w.judge_raw([*raw[:index], changed, *raw[index + 1:]], context)
        for key, value in (('reason', 'boundary'), ('last_delta_bytes', 1), ('closed_ns', 1_025_000_101)):
            bad = copy.deepcopy(windows)
            bad[0]['window'][key] = value
            self.assertEqual(w.judge_raw([raw[0], dump(bad), raw[2]], context)['status'], 'FAIL')

    def test_a_late_window_is_that_whatever_the_stimulus_did(self):
        # T10S3P2-R-250: nine of twenty size items of a burst hit AND one window is late: the product's fault is named.
        def late(by):
            context, records, windows, messages = self.train(split=11)
            windows[0]['window']['closed_ns'] = windows[0]['window']['opened_ns'] + by
            ends = {}
            for row in windows:
                item = row['window']['item_sha256']
                ends[item] = max(ends.get(item, 0), row['window']['closed_ns'])
            for row in messages:
                row['at'] = ends[sha(b'message/' + row['item'].encode())] + 100
            return self.w.judge_raw(list(map(dump, [records, windows, messages])), context)
        for by, reason in ((50_000_001, 'WINDOW_TIME'), (50_000_000, 'STIMULUS_MISSED')):
            got = late(by)
            self.assertEqual((got['status'], got['reason']), ('FAIL', reason))
            self.assertEqual([b['size_hits'] for b in got['bursts'].values()], [9, 20])

    def test_a_host_that_logged_no_window_says_so(self):
        # T10S3P2-R-251: no line at all is a switch that did not reach the host, not a log cut short.
        with tempfile.TemporaryDirectory() as d, self.assertRaisesRegex(ValueError, 'NO_WINDOW_LOGGED'):
            self.w.bind(Path(d), {}, [b'x\n', b'', b'x\n'])

    def test_plan_adds_only_the_new_reader_without_waiting_for_tool_acceptance(self):
        import tui_setup
        from test_m4measure_tui_round import fixture
        agent = fixture('t10_claude.py')
        agent.REQUIREMENT = 'REQ-900'
        wake = {'Run 状态': 'CREATED', 'run_id': 'L', 'attempt_id': 'A', 'nonce': 'n', 'task_id': 't',
                'role_epoch': '1', 'expected_revision': '1'}
        before = agent.decisions('m4 load tui-block', wake)
        after = tui_setup.windows_plan(agent.decisions, 'm4 load tui-block', wake)
        old, new = ([json.loads(line) for line in text.splitlines() if line.startswith('{')] for text in (before, after))
        task = new[2]['message']['payload']['plan']['tasks'].pop()
        self.assertEqual(task, dict(task_id='L-windows', title='t10 merge windows', role='t10windows', writer=False,
                                    depends_on=[], requirement_ids=['REQ-900']))
        self.assertEqual(old, new)


if __name__ == '__main__':
    unittest.main()
