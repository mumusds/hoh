"""Recorded S2-B attach and synthetic clause tests. No release results (TEST-012-01)."""
from dataclasses import replace
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

from helpers import ROOT
from test_m4measure_tui import DriverLog, ProxyLog, MS, S, derived

sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import tui_path
import t05_judge as judge

KINDS = ('message', 'task', 'tool', 'diff', 'test', 'evidence', 'decision', 'handoff')
DEBUG = ('t05::test_012_01_parametric_block_producer_markers_and_frame_bounds',
         't05::test_012_01_eight_kinds_product_pty_retained_bounds_and_draft',
         't05::test_012_01_t05_driver_captures_replays_and_restores_socket',
         't05::test_012_01_seventh_role_and_eight_product_blocks',
         'test_012_01_env_mismatch_skipped_78')
NAMES = [f'm4_measure::test_012_01_blocks_{k}[t05-blocks]' for k in KINDS]


# C15: even synthetic logs go through the captured, bound directory and read_run.
# Keep the actual input to that binding for the judge's journal digest comparison.
JOURNALS = {}


def placed(proxy, driver):
    model = derived(proxy, driver)
    if not model.invalid:
        JOURNALS[model.source.replay_sha256] = driver
    return model


def journal_of(m):
    return [] if m.invalid else JOURNALS[m.source.replay_sha256]


def logs(watermark=5, *, attach='L'):
    # Log helpers only serialize hand-placed lines (including the r6 relay totals).
    d, p = DriverLog(), ProxyLog()
    d.attach()
    c = p.conn(1250 * MS)
    r = p.request(c, '/v1/runs/' + attach)
    p.response(r, 1260 * MS, body=40, watermark=watermark)
    p.close(c, 1270 * MS)
    return p, d


def finish(p, d, open_conns=()):
    d.end_phase(d.t + 400 * MS)
    d.exit_at = d.t + 2 * MS
    p.end(max(p.t, d.exit_at) + MS, open_conns=open_conns)
    d.finish(p.t)
    return placed(p.lines, d.lines)


def openings(*, slow=5, count=100, extra=0, retract=False, unseen=False, fractional=False):
    p, d = logs()
    plan = []
    for kind in KINDS:
        n = count if kind == 'tool' else 100 + (extra if kind == 'task' else 0)
        for ordinal in range(1, n + 1):
            pos = len(plan) + 1
            block = 'block-' + kind
            sha = hashlib.sha256(kind.encode()).hexdigest()
            key = 'double_click' if ordinal == 1 else 'enter'
            plan.append(dict(id=f'80x24/{pos}', kind=kind, ordinal=ordinal, block_id=block, sha256=sha))
            start = d.t + MS
            expected = f't05-first/{kind}/{ordinal}/{sha}/{block}'
            i = d.add('input', start, of=d.phase_line, key=key, expected=expected, single_line=True)
            # Both frames in one chunk. Read and first (loading) frame are fast, the hit is frame two.
            tool = kind == 'tool'
            d.chunk(start + 2 * MS)
            d.frame(i, 'loading')
            latency = 500 * MS + int(ordinal <= slow) if tool else 5 * MS
            d.t = start + latency
            f = d.frame(i, 'draft', end='hide')
            if tool and ordinal == 1 and fractional:
                d.lines[f]['mono_ns'] = float(d.t)
            if tool and ordinal == 1 and unseen:
                d.add('timeout', start + 2 * S, of=i)
                d.settle(d.t + 400 * MS, i)
            else:
                d.add('outcome', of=f, status='seen')
            d.add('check', of=i, ok=not (tool and ordinal == 1 and retract))
    return finish(p, d), plan


# proxy() writes its last check at 3 s plus the 20 ms frame latency.
LAST_CHECK = 3020 * MS


def proxy(*, post=None, span=262144, length=262144, tie=False, unfinished=False,
          limit=500, route='tasks', artifact='tool-part', extra=(), burst_at=None,
          watermark=5, page_status=200, command_status=202, delayed=0, copies=True, wrong_copy=None):
    p, d = logs(watermark)
    # A body, descriptor and extra page. Releasing the body on headers would hide a peak of three.
    a, b, c = [p.conn(2 * S) for _ in range(3)]
    first = p.request(a, '/v1/artifacts/' + artifact, rng=[17, 16 + span])
    head = p.response(first, 2001 * MS, status=206, media='other', body=length, end=False)
    second = p.request(b, f'/v1/runs/L/events?limit={limit}', 2002 * MS)
    if not unfinished:
        p.add('body_end', 2003 * MS, of=head, items=None, watermark=None)
    path = '/v1/artifacts/tool-part/search' if route == 'search' else '/v1/runs/L/' + route
    third = p.request(c, path + '?limit=100', (2003 if tie else 2004) * MS)
    p.response(second, 2005 * MS, body=1234, items=5)
    p.response(third, 2006 * MS, status=page_status, body=200, items=10)
    for conn in (b, c):
        p.close(conn)
    if not unfinished:
        p.close(a)
    if post:
        conn = p.conn(2100 * MS)
        r = p.request(conn, '/v1/commands', method='POST',
                      command=None if post == 'incomplete' else ('SendInput', 'x'))
        if post != 'incomplete':
            p.response(r, status=post, body=10)
        p.close(conn)
    # The final check is at 3020 ms. The driver exits at 3422 ms.
    if copies:
        for j, kind in enumerate(KINDS):
            raw = f'X {kind} 正文 X'.encode() + (b'\n' if kind == 'diff' else b'')
            sha = hashlib.sha256(raw).hexdigest()
            target = 'other' if kind == wrong_copy else 'id-' + kind
            d.key('copy', f't05-copy/{kind}/{len(raw)}/{sha}/{target}', (2500 + 50 * j) * MS)
    i = d.key('char', '> draft', 3 * S, check=False)
    d.add('check', d.t + delayed, of=i, ok=True)
    if burst_at is not None:
        pending = []
        for _ in range(3):
            conn = p.conn(burst_at)
            pending.append((conn, p.request(conn, '/v1/runs/L/events?limit=20')))
        for conn, request in pending:
            p.response(request, burst_at + MS, body=80, items=1)
            p.close(conn)
    for at, method, path, command in extra:
        conn = p.conn(at)
        r = p.request(conn, path, method=method, command=command)
        if command_status is not None:
            p.response(r, status=command_status if command else 200, body=10)
        p.close(conn)
    return finish(p, d, (a,) if unfinished else ())


def debug():
    return [dict(test_id='TEST-012-01', name=n, status='PASS') for n in DEBUG]


def owners():
    resident = [1000, 4194304, 0, 1000] + [0] * 84
    return [dict(resident=resident, peak=resident.copy(), paint=[1, 0, 0, 0, 0, 1])]


class T05(unittest.TestCase):
    def passed(self, result):
        self.assertEqual(result['status'], 'PASS', result.get('reason'))
        self.assertIs(result['gate'], False)
        self.assertEqual(result['mode'], 'component')

    def failed(self, result, reason=None):
        self.assertEqual(result['status'], 'FAIL')
        if reason:
            self.assertEqual(result.get('reason'), reason)

    def test_012_01_first_screen_frame_clock_per_kind_and_sample_loss(self):
        model, plan = openings()
        self.assertFalse(model.invalid, model.invalid)
        verdict = judge.first_screens(model, plan)
        self.passed(verdict)
        self.assertEqual(set(verdict['kinds']), set(KINDS))
        self.assertEqual(verdict['kinds']['tool'], dict(n=100, p95_ns=500000000))
        self.assertEqual(verdict['kinds']['message']['p95_ns'], 5000000)
        self.assertEqual(verdict['sample_lost'], 0)
        self.failed(judge.first_screens(*openings(slow=6)), 'FIRST_SCREEN_P95')
        # At 101 the nearest rank is 96, not 95.
        self.failed(judge.first_screens(*openings(slow=6, count=101)), 'FIRST_SCREEN_P95')
        self.passed(judge.first_screens(*openings(count=101)))
        for changed in [dict(count=99, extra=1), dict(count=0), dict(retract=True), dict(fractional=True)]:
            with self.subTest(changed=changed):
                self.failed(judge.first_screens(*openings(**changed)))
        self.failed(judge.first_screens(*openings(unseen=True)), 'SAMPLE_LOST')
        # A navigation input reusing a confirmed opening id must fail even
        # with matching sent/confirmed lists and an intact opening plan.
        (size, ids), = model.sent
        (_, samples), = model.samples
        repeated = replace(samples[0], input='enter', expected='navigation')
        with self.assertRaises((TypeError, ValueError)):
            replace(model, sent=((size, (ids[0], *ids)),), samples=((size, (repeated, *samples)),))
        self.failed(judge._openings([ids[0], *ids], [repeated, *samples], plan), 'SAMPLE_LOST')
        for incorrect in [plan[:-1], plan + plan[:1], [dict(plan[0], kind='tool'), *plan[1:]],
                          [dict(plan[0], block_id='different'), *plan[1:]]]:
            self.failed(judge.first_screens(model, incorrect))

    def copies(self, project, run_id='L'):
        exports = project / '.hoh/exports'
        exports.mkdir(parents=True)
        records, receipts = {}, {}
        for seq, kind in enumerate(KINDS, 1):
            raw = f'X {kind} 正文 X'.encode() + (b'\n' if kind == 'diff' else b'')
            sha = hashlib.sha256(raw).hexdigest()
            identity = dict(kind=kind, block_id='id-' + kind, candidate_id='C1', run_id=run_id,
                            seq=seq, sha256=sha, bytes=len(raw))
            if kind in ('test', 'evidence'):
                identity.update(evidence_id='e1', artifact_id=kind + '-artifact')
            records[kind] = dict(identity, raw=raw)
            receipts[kind] = dict(identity, path=str(exports / (sha + '.txt')))
        with patch('time.monotonic_ns', return_value=2200 * MS):
            before = judge.before_copy(project, records)
        for k, r in receipts.items():
            Path(r['path']).write_bytes(records[k]['raw'])

        return records, receipts, before

    def test_012_01_only_the_ordered_appender_messages_in_the_barrier_window(self):
        with tempfile.TemporaryDirectory(prefix='s5b3-barrier-') as tmp:
            project = Path(tmp)
            copies = self.copies(project)
            model = proxy()
            driver = journal_of(model)
            window = judge.Barrier(first=100, last=108, run_id='L', attempt_id='appender')

            def verify(events, barrier=window):
                return judge.copy_and_commands(model, project, *copies, driver=driver, run_id='L',
                                               candidate_id='C1', events=events, barrier=barrier,
                                               last_recheck_ns=LAST_CHECK)

            def message(n):
                payload = dict(attempt_id='appender', block_id=f'block-{n}', text=f't05 appended block {n}')
                return dict(kind='public.message', run_id='L', seq=100 + n, attempt_id='appender', payload=payload)

            def changed(**fields):
                return [dict(rows[0], payload=dict(rows[0]['payload'], **fields)), *rows[1:]]

            rows = [message(n) for n in range(1, 9)]
            self.passed(verify(rows))
            activity = dict(kind='public.activity', run_id='L', seq=100)
            diagnostic = dict(activity, kind='public.diagnostic', seq=109)
            outside = [dict(message(1), seq=99, attempt_id='other'), activity, diagnostic]
            self.passed(verify([*outside[:2], *rows, outside[2]]))
            self.passed(verify(outside, None))
            self.failed(verify([dict(activity, kind='command.rejected'), *rows]), 'UNEXPECTED_EVENT')
            self.failed(verify([*rows, dict(diagnostic, run_id='other')]), 'UNEXPECTED_EVENT')

            longer = replace(window, last=109)
            reordered = [dict(rows[1], seq=101), dict(rows[0], seq=102), *rows[2:]]
            extra = [*rows[:3], dict(activity, seq=104), *(dict(e, seq=e['seq'] + 1) for e in rows[3:])]
            for why, events, bounds in [
                    ('extra activity', extra, longer),
                    ('activity in place', [dict(activity, seq=101), *rows[1:]], window),
                    ('diagnostic in place', [dict(diagnostic, seq=101), *rows[1:]], window),
                    ('ninth message', [*rows, message(9)], longer),
                    ('wrong barrier order', reordered, window),
                    ('unordered records', rows[::-1], window),
                    ('duplicate block', changed(block_id='block-8'), window),
                    ('empty block', changed(block_id=''), window),
                    ('wrong text', changed(text='t05 appended block 01'), window),
                    ('wrong attempt', [dict(changed(attempt_id='other')[0], attempt_id='other'), *rows[1:]], window),
                    ('wrong envelope', [dict(rows[0], attempt_id='other'), *rows[1:]], window),
                    ('wrong payload', changed(attempt_id='other'), window),
                    ('wrong run', [dict(rows[0], run_id='other'), *rows[1:]], window),
                    ('wrong designated run', rows, replace(window, run_id='other')),
                    ('missing designated attempt', rows, replace(window, attempt_id='')),
                    ('missing payload', [dict(rows[0], payload=None), *rows[1:]], window),
                    ('gap', rows[1:], window),
                    ('empty', [], window),
                    ('boolean', [dict(rows[0], seq=True), *rows[1:]], window),
                    ('unbound', rows, replace(window, first=100.0))]:
                with self.subTest(why=why):
                    self.failed(verify(events, bounds), 'UNEXPECTED_EVENT')

    def test_012_01_copy_candidate_text_and_no_commands(self):
        with tempfile.TemporaryDirectory(prefix='s5b3-copy-') as tmp:
            project = Path(tmp)
            records, receipts, before = self.copies(project)
            exports = project / '.hoh/exports'

            def verify(m=None, events=(), start=before):
                m = m or proxy()
                return judge.copy_and_commands(m, project, records, receipts, start, driver=journal_of(m),
                                               run_id='L', candidate_id='C1', events=events,
                                               last_recheck_ns=LAST_CHECK)

            model = proxy()
            self.assertFalse(model.invalid, model.invalid)
            self.passed(verify(model))
            for method in ('POST', 'PUT', 'PATCH', 'DELETE', 'HEAD'):
                with self.subTest(method=method):
                    attempt = proxy(extra=[(2200 * MS, method, '/v1/runs/L/tasks', None)])
                    self.assertFalse(attempt.invalid, attempt.invalid)
                    self.failed(verify(attempt), 'COMMAND_ATTEMPT')
            for path in ('/v1/commands', '/v1/runs/L/unknown', '/v1/runs/L/tasks/extra',
                         '/v1//runs/L/tasks', '/v1/runs//tasks', '/not-declared'):
                with self.subTest(unknown=path):
                    attempt = proxy(extra=[(2200 * MS, 'GET', path, None)])
                    self.assertFalse(attempt.invalid, attempt.invalid)
                    self.failed(verify(attempt), 'COMMAND_ATTEMPT')
            path = Path(receipts['diff']['path'])
            raw = records['diff']['raw']
            for damaged in [raw[:-1], raw[:-1] + b' ']:
                path.write_bytes(damaged)
                self.failed(verify(), 'COPY_MISMATCH')
            path.write_bytes(raw)
            for status in [202, 403, 'incomplete']:
                with self.subTest(post=status):
                    self.failed(verify(proxy(post=status)))
            for forbidden in ['evidence.recorded', 'task.implemented', 'public.tool_started', 'command.rejected']:
                self.failed(verify(events=[dict(kind=forbidden, run_id='L', seq=6)]))
            self.passed(verify(events=[dict(kind='public.message', run_id='L', seq=6)]))
            for key in ['candidate_id', 'artifact_id', 'evidence_id', 'block_id', 'run_id', 'path']:
                with self.subTest(key=key):
                    prev = receipts['evidence'][key]
                    receipts['evidence'][key] = 'C2'
                    self.failed(verify())
                    receipts['evidence'][key] = prev
            old = records['evidence']
            for key, value in [('artifact_id', records['test']['artifact_id']), ('candidate_id', 'C2')]:
                records['evidence'] = dict(old, **{key: value})
                receipts['evidence'][key] = value
                self.failed(verify())
                receipts['evidence'][key] = old[key]
            records['evidence'] = dict(old, raw=b'!' * old['bytes'])
            self.failed(verify(), 'EXPECTED_RECORD')
            records['evidence'] = old
            original = receipts['handoff']
            del receipts['handoff']
            self.failed(verify())
            receipts['handoff'] = original
            self.passed(verify())
            # A different block cannot use the same export as proof of its own copy.
            saved = records['task']
            records['task'] = dict(saved, raw=records['tool']['raw'], sha256=records['tool']['sha256'])
            with self.assertRaises(ValueError):
                judge.before_copy(project, records)
            records['task'] = saved
            other = project / 'other'
            path.rename(other)
            path.symlink_to(other)
            self.failed(verify())
            path.unlink()
            other.rename(path)
            with self.assertRaises((OSError, ValueError)):
                judge.before_copy(project, records)
            moved = project / 'moved'
            exports.rename(moved)
            exports.symlink_to(moved, target_is_directory=True)
            self.failed(verify())

    def test_012_01_writer_attach_routes(self):
        # Original DR5 journals recorded by m4measure_tui.rs (component,
        # Run::view). Use both entire logs in their original order.
        folder = Path(__file__).with_name('fixtures') / 't05-attach'

        def journal(name):
            return [json.loads(line) for line in (folder / name).read_bytes().splitlines()]

        # The old writers had no 'capture' bit. Keep their exact bytes and
        # require the Phase C grammar to refuse both, then use a fresh DR5.
        old = placed(journal('proxy.jsonl'), journal('driver.jsonl'))
        for half in ('proxy', 'driver'):
            self.assertTrue(any(half in issue and 'capture' in issue for issue in old.invalid))
        folder = folder.with_name('t05-attach-r6c')
        # This one is of before a frame said which event its status field names (M4-T10 S3-A): the grammar refuses its exact bytes
        # too. That field, null in each, completes it; its attach read no event.
        proxy, driver = journal('proxy.jsonl'), journal('driver.jsonl')
        old = placed(proxy, driver)
        self.assertTrue(any('driver' in issue and 'event_seq' in issue for issue in old.invalid), old.invalid)
        self.assertNotIn('event', {line['kind'] for line in proxy})
        # Nor did a connection's line say whose it is (S3-A R4): the one TUI's, this proxy's only client.
        self.assertTrue(any('proxy' in issue and 'peer' in issue for issue in old.invalid), old.invalid)
        tui, = [line['pid'] for line in driver if line['kind'] == 'child']
        for line in proxy:
            if line['kind'] == 'accept':
                line['peer'] = tui
        for line in driver:
            if line['kind'] == 'frame':
                line['event_seq'] = None
        last = max(row['mono_ns'] for row in driver if row['kind'] == 'check' and row['ok'])
        model = placed(proxy, driver)
        self.assertFalse(model.invalid, model.invalid)
        paths = {r.path for r in model.requests if r.method == 'GET'}
        run, = [r.path.split('/')[-1] for r in model.requests if r.kind == 'run']
        self.assertTrue({'/healthz', '/v1/runs', f'/v1/runs/{run}/inputs'} <= paths)
        # DR5 itself has no copy or Tool read. Supply independent copy fixtures
        # to exercise both legs of the judge, keeping the entire journal intact.
        with tempfile.TemporaryDirectory(prefix='s5b3-dr5-') as tmp:
            project = Path(tmp)
            copies = self.copies(project, run)
            args = dict(run_id=run, candidate_id='C1', events=[], driver=driver, last_recheck_ns=last)
            self.passed(judge._export_and_commands(model, project, *copies, **args))
            self.failed(judge.copy_and_commands(model, project, *copies, **args), 'COPY_FRAME')
        self.failed(judge.pages_and_debug(model, debug(), owners(), driver=journal_of(model), tool_artifacts=['tool-part'],
                                          last_recheck_ns=last),
                    'CACHE_UNOBSERVED')

    def test_012_01_plan_window_and_only_teardown_cancel(self):
        tmp = tempfile.TemporaryDirectory(prefix='s5b3-window-')
        self.addCleanup(tmp.cleanup)
        project = Path(tmp.name)
        copies = self.copies(project)

        def check(model, command_reason=None, page_reason=None, *, end=LAST_CHECK, teardown=None):
            self.assertFalse(model.invalid, model.invalid)
            self.assertEqual(model.detach.exit, 3422 * MS)
            copied = judge.copy_and_commands(model, project, *copies, run_id='L', candidate_id='C1',
                                             events=[], driver=journal_of(model), last_recheck_ns=end, teardown=teardown)
            if command_reason:
                self.failed(copied, command_reason)
            else:
                self.passed(copied)
                self.assertEqual(copied['commands'], 0)
            result = judge.pages_and_debug(model, debug(), owners(), driver=journal_of(model),
                                           tool_artifacts=['tool-part'], last_recheck_ns=end, teardown=teardown)
            if page_reason:
                self.failed(result, page_reason)
            else:
                self.passed(result)
                self.assertEqual(result['peak'], 2)

        for end in (None, True, float(LAST_CHECK), LAST_CHECK - 1, 3422 * MS, 3500 * MS):
            with self.subTest(end=end):
                check(proxy(), 'OBSERVATION_INVALID', 'OBSERVATION_INVALID', end=end)
        cancel = (3500 * MS, 'POST', '/v1/commands', ('CancelRun', 'c1'))
        target = dict(kind='CancelRun', command_id='c1', run_id='L')
        answer = dict(command_id='c1', run_id='L', status='ACCEPTED')
        receipt = dict(request=target, response=answer, status=202)
        for bad in (None, dict(receipt, request=dict(target, run_id='other')),
                    dict(receipt, request=dict(target, command_id='other')),
                    dict(receipt, response=dict(answer, run_id='other')),
                    dict(receipt, status=403), dict(receipt, response=None),
                    dict(receipt, response=dict(answer, command_id='other')),
                    dict(receipt, response=dict(answer, status='REJECTED'))):
            check(proxy(extra=[cancel]), 'COMMAND_ATTEMPT', 'UNEXPECTED_ROUTE', teardown=bad)
        for status in (403, 409, None):
            with self.subTest(cancel_status=status):
                check(proxy(extra=[cancel], command_status=status), 'COMMAND_ATTEMPT', 'UNEXPECTED_ROUTE',
                      teardown=receipt)
        with self.subTest('cancel only after exit'):
            check(proxy(extra=[cancel]), teardown=receipt)
        with self.subTest('overlap after final check'):
            check(proxy(burst_at=LAST_CHECK + 1))
        with self.subTest('inclusive final instant'):
            for at in (LAST_CHECK - 1, LAST_CHECK):
                check(proxy(burst_at=at), page_reason='CACHE_IN_FLIGHT')
        for extra in [[(ms * MS, *cancel[1:])] for ms in (3020, 3021, 3422)] + [
                [cancel, cancel], [(*cancel[:3], ('SendInput', 'c1'))],
                [(3500 * MS, 'GET', '/undeclared', None)], [(3500 * MS, 'POST', '/v1/runs/L/tasks', None)]]:
            with self.subTest(extra=extra):
                check(proxy(extra=extra), 'COMMAND_ATTEMPT', 'UNEXPECTED_ROUTE', teardown=receipt)
        check(proxy(watermark=None), 'OBSERVATION_INVALID', 'OBSERVATION_INVALID')

    def test_012_01_replay_check_clock_comes_from_read_driver(self):
        from test_m4measure_captured import captured
        d = captured(self)
        lines, problems = tui_path.read_driver(d)
        self.assertEqual(problems, [])
        journal, end = judge.replay_check(d)
        self.assertEqual(journal, lines)
        self.assertEqual(end, [row['mono_ns'] for row in lines if row['kind'] == 'check' and row['ok']][-1])
        with patch.object(tui_path, 'read_driver', return_value=(lines, ['capture invalid'])):
            with self.assertRaises(ValueError):
                judge.replay_check(d)
        with patch.object(tui_path, 'read_driver', return_value=([dict(kind='check', ok=False, mono_ns=end)], [])):
            with self.assertRaises(ValueError):
                judge.replay_check(d)

    def test_012_01_recheck_is_the_last_successful_check_of_this_replay(self):
        def pages(m, end, journal=None):
            return judge.pages_and_debug(m, debug(), owners(), driver=journal_of(m) if journal is None else journal,
                                         tool_artifacts=['tool-part'], last_recheck_ns=end)

        # The last frame is unchanged. Three requests overlap before its true recheck.
        end = LAST_CHECK + 40 * MS
        m = proxy(burst_at=LAST_CHECK + MS, delayed=40 * MS)
        self.assertFalse(m.invalid, m.invalid)
        self.assertEqual(m.samples[0][1][-1].visible, LAST_CHECK)
        self.failed(pages(m, LAST_CHECK), 'OBSERVATION_INVALID')
        self.failed(pages(m, end), 'CACHE_IN_FLIGHT')
        self.failed(pages(m, end + 1), 'OBSERVATION_INVALID')
        self.failed(pages(m, LAST_CHECK, journal_of(proxy())), 'OBSERVATION_INVALID')
        same_end = proxy(delayed=40 * MS, wrong_copy='tool')
        self.failed(pages(m, end, journal_of(same_end)), 'OBSERVATION_INVALID')
        self.failed(pages(m, end, []), 'OBSERVATION_INVALID')
        self.failed(pages(proxy(watermark=None), LAST_CHECK), 'OBSERVATION_INVALID')
        # An intact run cannot have a check before stable. Test the lower
        # bound on the actual attach and detach facts without forging a Model.
        self.assertTrue(judge._within(m.attach, m.detach, m.attach.stable))
        self.assertFalse(judge._within(m.attach, m.detach, m.attach.stable - 1))
        self.assertFalse(judge._within(m.attach, m.detach, float(end)))
        self.failed(pages(proxy(page_status=404), LAST_CHECK), 'PAGE_RESPONSE')

    def test_012_01_receipts_require_the_confirmed_target_and_prior_absence(self):
        with tempfile.TemporaryDirectory(prefix='s5b3-copy-phase-') as tmp:
            project = Path(tmp)
            records, receipts, before = self.copies(project)

            def check(m, start):
                return judge.copy_and_commands(m, project, records, receipts, start, driver=journal_of(m),
                                               run_id='L', candidate_id='C1', events=[], last_recheck_ns=LAST_CHECK)

            self.passed(check(proxy(), before))
            self.failed(check(proxy(copies=False), before), 'COPY_FRAME')
            self.failed(check(proxy(wrong_copy='tool'), before), 'COPY_FRAME')
            self.assertEqual(before.at, 2200 * MS)
            for instant in (True, float(before.at), 2500 * MS, 2500 * MS + 1):
                self.failed(check(proxy(), replace(before, at=instant)), 'COPY_START')

    def test_012_01_proxy_pages_and_debug_rows_are_both_required(self):
        def evaluate(model, rows=None, samples=None):
            return judge.pages_and_debug(model, debug() if rows is None else rows,
                                         owners() if samples is None else samples, driver=journal_of(model),
                                         tool_artifacts=['tool-part'],
                                         last_recheck_ns=LAST_CHECK)
        model = proxy()
        self.assertFalse(model.invalid, model.invalid)
        self.passed(evaluate(model))
        self.passed(evaluate(proxy(route='search')))
        self.passed(evaluate(proxy(route='evidence')))
        reads = ('/healthz', '/v1/runs', '/v1/runs/L/inputs', '/v1/runs/L/issues', '/v1/capabilities')
        self.passed(evaluate(proxy(extra=[((2200 + i) * MS, 'GET', path, None) for i, path in enumerate(reads)])))
        # At equal timestamps the three cursor pages overlap. Neither healthz
        # nor capabilities is a page, even while the other two pages are open.
        self.failed(evaluate(proxy(extra=[(2200 * MS, 'GET', path, None) for path in reads])), 'CACHE_IN_FLIGHT')
        self.passed(evaluate(proxy(extra=[(2200 * MS, 'GET', path, None) for path in reads if 'issues' not in path])))
        self.failed(evaluate(proxy(tie=True, route='inputs')), 'CACHE_IN_FLIGHT')
        for change in [dict(tie=True, route='search'), dict(tie=True), dict(unfinished=True), dict(span=262145), dict(length=262145),
                       dict(limit=501), dict(artifact='other'), dict(route='unknown')]:
            with self.subTest(change=change):
                self.failed(evaluate(proxy(**change)))
        for i in range(len(DEBUG)):
            rows = debug()
            rows[i]['status'] = 'SKIPPED'
            self.failed(evaluate(model, rows))
            self.failed(evaluate(model, rows[:i] + rows[i+1:]))
        self.failed(evaluate(model, debug() + debug()[:1]))
        self.failed(evaluate(model, samples=[]))
        for i, bound in [(0, 1000), (1, 4194304), (3, 1000), (30, 4194304), (31, 2), (55, 2)]:
            sample = owners()
            sample[0]['peak'][i] = bound + 1
            self.failed(evaluate(model, samples=sample))
        self.failed(evaluate(model, samples=[dict(resident=[0]*88, peak=[0]*88, paint=[0]*6)]))
        sample = owners()
        sample[0]['resident'][1] = True
        self.failed(evaluate(model, samples=sample))
        import derive
        self.assertEqual(derive.REQUIRED['TEST-012-01']['debug'], [r['name'] for r in debug()])


class Preparation(unittest.TestCase):
    def test_012_01_helper_is_distinct_from_spec_index(self):
        from types import SimpleNamespace
        import t05_setup

        priv = SimpleNamespace(root=ROOT, exec_id='abc')
        helper = Path('readback-helper')
        chain = t05_setup.Blocks(priv, Path('hoh'), Path('m4_measure'), helper=helper, ledger=None)
        self.assertEqual(chain.helper, helper)
        self.assertEqual(chain.m4_measure, Path('m4_measure'))

    def test_012_01_no_link_in_project_before_prepare(self):
        from types import SimpleNamespace
        from unittest.mock import patch
        import t05_setup

        with tempfile.TemporaryDirectory(prefix='s5b3-link-') as tmp:
            root = Path(tmp)
            link = root / 'alias'
            link.symlink_to(root, target_is_directory=True)
            priv = SimpleNamespace(root=link / 'nested', exec_id='abc')
            # The parent must never get a chance to create files through the alias.
            with patch.object(t05_setup.setup.Chain, 'prepare', side_effect=AssertionError('followed link')):
                with self.assertRaises(t05_setup.setup.StepFailed) as error:
                    chain = t05_setup.Blocks(priv, Path('hoh'), Path('m4_measure'),
                                             helper=Path('readback-helper'), ledger=None)
                    chain.prepare()
            self.assertEqual(error.exception.detail, 'symlink in project path')
            self.assertFalse((root / 'nested').exists())

    def test_012_01_only_static_failure_details_are_public(self):
        import t05_setup

        for check, detail, public in [(t05_setup.check, 'deadline', 'deadline'),
                                      (t05_setup.check, 'SSE lost', 'SSE lost'),
                                      (t05_setup.setup.check, 'arbitrary runtime data', None),
                                      (t05_setup.setup.check, {'untrusted': 'runtime data'}, None)]:
            with self.subTest(public=public):
                with self.assertRaises(t05_setup.setup.StepFailed) as error:
                    check('handoff', False, detail)
                self.assertEqual(getattr(error.exception, 'public_detail', None), public)


class PreparationReasons(unittest.TestCase):
    """TEST-012-01. The debug driver prints only step. Release can also publish public_detail."""

    def setUp(self):
        from copy import deepcopy
        from datetime import datetime
        from types import SimpleNamespace
        from unittest.mock import mock_open
        import t05_setup

        self.setup = t05_setup
        priv = SimpleNamespace(root=ROOT, exec_id='fixture')
        chain = self.chain = t05_setup.Blocks(priv, Path('hoh'), Path('m4_measure'),
                                              helper=Path('helper'), ledger=None)
        chain.load_run, chain.c1, chain.watermark, chain.x = 'R', 'C1', 3, 'MARK'
        chain.expected, chain.records = Path('expected'), {}
        chain.spec = dict(spec_id='spec', spec_revision=1)
        chain.initial_bindings = dict(cto=dict(model='MARK-before'))
        chain.next_bindings = dict(cto=dict(model='after-MARK'))
        chain.old_cto = dict(agent='claude', model='MARK-before', role_epoch=1)
        self.team = [dict(role='cto', agent='claude', model='after-MARK', role_epoch=2)]

        target = dict(task_id='R-target', title='title', role='reader', writer=False,
                      requirement_ids=[], depends_on=['R-MARK'])
        proposal = dict(kind='create_tasks', plan=dict(tasks=[dict(task_id='R-MARK'), target]))
        message = dict(run_id='R', attempt_id='A', message_id='M', causation_id='cause', payload=proposal)
        self.sent = [dict(message=message)]
        chain.fixture_rows = lambda name: [dict(messages=self.sent)]
        self.tasks = [dict(task_id='R-target', role='reader', writer=False, requirement_ids=[],
                           dependencies=['R-MARK'], depends_on=['R-MARK'], spec_id='spec', lease=None,
                           lease_holder=None, parent_task_id=None, deadline=None, budget={}, revision=0, state='READY')]
        chain.get = lambda path: {'/v1/runs/R/tasks?limit=500': dict(items=self.tasks, next_cursor=None),
                                  '/v1/runs/R/team': dict(items=self.team)}[path]
        chain.t0 = int(datetime.fromisoformat('2026-12-19T15:00:00Z').timestamp())
        self.enterContext(patch('time.time', return_value=chain.t0 + 1.25))
        event_at = '2026-12-19T15:00:01Z'
        self.decision = dict(decision_id='A/M', causation_id='cause', output_id='A/output/0',
                             kind='create_tasks', payload=deepcopy(proposal), decided_at=event_at)
        self.plan = dict(decision_id='A/M', tasks=[dict(task_id='R-target', state='READY', title='title')])
        self.handoff = {
            'run_id': 'R', 'role': 'cto', 'role_epoch': 2, 'message_id': 'R/session-start/cto/2',
            'from': dict(agent='claude', model='MARK-before', role_epoch=1, session_id='R/session/cto/1'),
            'to': dict(agent='claude', model='after-MARK', role_epoch=2),
            'candidate_id': None, 'spec_revision': 1,
            'state': dict(applied_decision_ids=['A/M'], open_issue_ids=[], queued_input_ids=[], unacked_message_ids=[]),
        }
        for seq, (kind, payload) in enumerate([('decision.applied', self.decision), ('plan.imported', self.plan),
                                               ('handoff.prepared', self.handoff)], 1):
            chain.events.append(dict(kind=kind, payload=payload, seq=seq, run_id='R', project_id='P',
                                     event_id=str(seq), at=event_at))
        # Exercise the real serializers and marker checks without persisting synthetic block bodies.
        self.enterContext(patch.object(Path, 'open', mock_open()))

    def reason(self, expected, operation=None):
        with self.assertRaises(self.setup.setup.StepFailed) as caught:
            (operation or self.chain._structured)()
        error = caught.exception
        self.assertEqual(error.step, expected)
        self.assertIsNone(getattr(error, 'public_detail', None))

    def test_012_01_valid_structured_blocks(self):
        self.chain._structured()
        self.assertEqual(list(self.chain.records), ['decision', 'task', 'handoff'])

    def test_012_01_decision_count(self):
        self.sent.append(self.sent[0])
        self.reason('decision.count')

    def test_012_01_plan_count(self):
        self.chain.events.remove(self.chain.events[1])
        self.reason('plan.count')

    def test_012_01_plan_identity(self):
        self.plan['decision_id'] = 'other'
        self.reason('plan.identity')

    def test_012_01_decision_identity(self):
        self.decision['decision_id'] = 'other'
        self.reason('decision.identity')

    def test_012_01_decision_time(self):
        self.chain.events[0]['at'] = ''
        self.reason('decision.time')

    def test_012_01_decision_payload(self):
        self.decision['causation_id'] = 'unpublished text'
        self.reason('decision.payload')
        self.chain.debug_decision = True
        with self.assertRaises(self.setup.setup.StepFailed) as caught:
            self.chain._structured()
        self.assertEqual(caught.exception.public_detail, 'failed=pretty changed=causation_id')

    def test_012_01_task_import_count(self):
        self.plan['tasks'].clear()
        self.reason('task.import_count')

    def test_012_01_task_title(self):
        self.plan['tasks'][0]['title'] = 'other'
        self.reason('task.title')

    def test_012_01_task_count(self):
        self.tasks.append(self.tasks[0])
        self.reason('task.count')

    def test_012_01_task_payload(self):
        self.tasks[0]['revision'] = 1
        self.reason('task.payload')

    def test_012_01_handoff_count(self):
        self.chain.events.pop()
        self.reason('handoff.count')

    def test_012_01_handoff_cto_count(self):
        self.team.clear()
        self.reason('handoff.cto_count')

    def test_012_01_handoff_binding(self):
        self.team[0]['role_epoch'] = 1
        self.reason('handoff.binding')

    def test_012_01_handoff_decisions(self):
        self.chain.events.append(dict(kind='decision.applied', run_id='R', seq=2,
                                      payload=dict(decision_id='unemitted')))
        self.reason('handoff.decisions')

    def test_012_01_handoff_payload(self):
        self.handoff['candidate_id'] = 'unexpected'
        self.reason('handoff.payload')

    def test_012_01_record_marker_count(self):
        self.reason('record.marker_count', lambda: self.chain._record('decision', self.chain.events[0], b'MARK'))

    def test_012_01_record_boundaries(self):
        self.reason('record.boundaries', lambda: self.chain._record('tool', self.chain.events[0], b'.MARK.MARK'))

    def test_012_01_record_identity(self):
        self.chain.events[0]['seq'] = self.chain.watermark + 1
        self.reason('record.identity')

    def test_012_01_artifact_count(self):
        payload = dict(artifacts=[dict(kind='stdout'), dict(kind='stdout')])
        self.reason('artifact.count', lambda: self.setup.artifact(payload, 'stdout'))

    def test_012_01_generic_fallback(self):
        def unexpected(name):
            raise self.setup.setup.StepFailed('decision', 'unpublished text')
        self.chain.fixture_rows = unexpected
        self.reason('SETUP_STEP_FAILED')


def block_body(kind):
    size = 20 << 20 if kind == 'tool' else 400
    return b'X' + kind.encode().ljust(size - 2, b'.') + b'X'


def block_logs(*, slow=0, changed=None, omit=None, post=False, artifact='tool-part', attach='L'):
    """A hand-written §3 journal. One completed input per action, no product rendering code."""
    p, d = logs(attach=attach)
    if post:
        c = p.conn(2 * S)
        r = p.request(c, '/v1/commands', method='POST', command=('SendInput', 'denied'))
        p.response(r, status=403, body=10)
        p.close(c)
    c = p.conn(2100 * MS)
    r = p.request(c, '/v1/artifacts/' + artifact, rng=[0, 262143])
    p.response(r, 2101 * MS, status=206, media='other', body=262144)
    p.close(c)
    d.size = '240x120'
    d.lines[d.phase_line]['size'] = d.size
    for line in d.lines:
        if line['kind'] == 'frame':
            line['size'] = d.size
    targets = []
    def send(key, label, latency=10 * MS):
        wrong = changed == label or (changed == 'wrong copy' and label.startswith('t05-copy/evidence/'))
        d.key(key, 'wrong' if wrong else label, d.t + (410 * MS if key == 'double_click' else MS), latency)
    send('draft', 'draft')
    send('anchor', 'anchor')
    for kind in KINDS:
        sha = hashlib.sha256(block_body(kind)).hexdigest()
        identity = 'block-' + kind
        size = 20 << 20 if kind == 'tool' else 400
        targets.append(dict(kind=kind, block_id=identity, seq=3, sha256=sha, bytes=size, x1=0, x2=size-1))
        if kind == omit:
            continue
        send('list', 'list')
        send('click', 'neighbor')
        send('click', 'M1')
        for i in range(1, 101):
            if i == 2:
                send('wheel', 'M3 down')
                send('wheel', 'M3 up')
                send('fold', 'M3 fold')
                send('arrow', 'leave')
                send('arrow', 'return ' + kind)
            elif i > 2:
                send('fold', 'fold')
            latency = 500 * MS + 1 if kind == 'tool' and i <= slow else 10 * MS
            send('double_click' if i == 1 else 'enter', f't05-first/{kind}/{i}/{sha}/{identity}', latency)
        for key, label in [('page', 'K2 down'), ('page', 'K2 up'), ('edge', 'K2 end'), ('edge', 'K2 home'),
                           ('full', 'K2 full'), ('edge', 'K2 physical tail'), ('edge', 'K2 full home'),
                           ('escape', 'K2 back'), ('search', 'K3 prompt'), ('query', 'K3 query'),
                           ('enter', 'K3 ' + kind), ('match', 'K4 n ' + kind), ('match', 'K4 N ' + kind),
                           ('full', 'K5 full'), ('escape', 'K5 back'), ('copy', f't05-copy/{kind}/{size}/{sha}/{identity}'),
                           ('escape', 'K7 search'), ('escape', 'K7 expand'), ('escape', 'K7 list')]:
            send(key, label)
    d.end_phase(d.t + 400 * MS)
    d.exit_at = d.t + 2 * MS
    p.end(d.exit_at + MS)
    d.finish(p.t)
    return p.lines, d.lines, dict(scenario='t05-blocks', blocks=targets, openings=100, run_id='L',
                                  candidate_id='C1', watermark=5, marker='X', project_id='P')


class Release(unittest.TestCase):
    """The existing binding helper uses a stand-in replayer. The ignored release test uses the actual executables."""

    def gate(self, **changes):
        from test_m4measure_bound import Run
        import collect

        proxy, driver, plan = block_logs(**changes)
        run = Run(self, logs=(proxy, driver))
        plan['exec_id'] = collect.begin(run.ev)['exec_id']
        (run.d / 'driver-plan.json').write_text(json.dumps(plan))
        run.report['sources'] = run.sources()
        binding = run.bind('t05-replay')
        self.assertTrue(binding['valid'], run.said)
        model = run.read('t05-replay')
        self.assertFalse(model.invalid)
        groups = []
        for sample in model.samples[0][1][2:]:
            if sample.expected == 'list':
                groups.append(dict(kind=KINDS[len(groups)], actions=[], samples=[], p95_ns=10 * MS))
            groups[-1]['actions'].append(vars(sample))
            if sample.expected.startswith('t05-first/'):
                groups[-1]['samples'].append(sample.id)
        if changes.get('slow', 0) > 5:
            groups[2]['p95_ns'] = 500 * MS + 1
        last = next(line['mono_ns'] for line in reversed(driver) if line['kind'] == 'check' and line['ok'])
        record = dict(gate=True, mode='gate', measure_exec_id=plan['exec_id'], status='PASS', reason=None,
                      driver_exit=0, expectations=plan, last_recheck_ns=last, before_copy_ns=1,
                      groups=groups, replay_sha256=binding['replay_sha256'], replay_reasons=[], cancel_errors=0,
                      missing_barriers=[], barrier_ok=True, ctty=dict(ctty_is_slave=True), matrix_reason=None,
                      copies=dict(status='PASS', copies=8, commands=0), proxy=dict(status='PASS', peak=1),
                      resources=[dict(kind=k, ended=True, stop=dict(ok=True)) for k in ('host', 'scope', 'unit')])
        expected = run.ev / 'm4/t05/expected'
        expected.mkdir(parents=True)
        record['blocks'] = {}
        for b in plan['blocks']:
            k = b['kind']
            source = dict(b, exec_id=plan['exec_id'], candidate_id='C1', run_id='L', project_id='P', X='X')
            if k == 'tool':
                source['artifact_ids'] = ['tool-part']
            if k in ('test', 'evidence'):
                source.update(evidence_id='qa', artifact_id='qa-' + k)
            record['blocks'][k] = source
            (expected / (k + '.txt')).write_bytes(block_body(k))
            (expected / (k + '.json')).write_text(json.dumps(source))
        events = [dict(kind='public.message', run_id='L', seq=5+n, attempt_id='A',
                       payload=dict(attempt_id='A', block_id=f'b{n}', text=f't05 appended block {n}'))
                  for n in range(1, 9)]
        record.update(appender=dict(attempt_id='A', run_id='L'), events=events, k4_tool_ns=10*MS,
                      barrier=dict(first=5, last=13, run_id='L', attempt_id='A'),
                      cancel=dict(request=dict(kind='CancelRun', run_id='L', command_id='end'), status=202,
                                  response=dict(status='ACCEPTED', run_id='L', command_id='end')))
        self.assertEqual([len(g['samples']) for g in groups], [100] * 8)
        return run.ev, record

    def derive(self, ev, *, mismatch=False, fail=False, missing=False, corrupt=False, noise=False, dry=False,
               timeout=False, unproven=None, debug_rows=None):
        import os
        import collect, derive, reference

        hard = dict.fromkeys(reference.HARD_KEYS, 1)
        spec = dict(fixture='a' * 64, old_schema_producer=reference.pin_values(), fixture_root=str(ev),
                    phase_limits={'fixture_verify': 40}, hard_match=hard, profile_id='mock')
        ref = reference.compare(spec, dict(hard, cpu_model=2) if mismatch else hard)
        if corrupt == 'absent observation':
            observed = dict(hard)
            observed.pop('cpu_model')
            ref = reference.compare(spec, observed)
        elif corrupt:
            ref['mismatches'] = []
        if not missing and not (ev / 'm4/reference/record.json').exists():
            path = collect.subrecord(ev, 'reference', dict(ref, mode='gate', gate=True), [])
            if corrupt == 'truncated':
                path.write_bytes(b'{')
        verdict = dict(status='NOISE', classes=['observation_gap']) if noise else dict(status='CLEAN')
        for name, body in [('teardown', {}), ('admission', dict(verdict=verdict))]:
            if name != unproven and not (ev / 'm4' / name / 'record.json').exists():
                collect.subrecord(ev, name, dict(body, ok=True, mode='gate', gate=True), [])
        if timeout:
            collect.bound_json(ev, ev / 'm4/phases/measure.json',
                               dict(phase='measure', status='FAIL', reason='PHASE_TIMEOUT'))
        if dry:
            collect.bound_json(ev, ev / 'm4/phases/measure.json', dict(phase='measure', dry_run=True))
        rows = [derive.row(tid, name, 'PASS') for tid, req in derive.REQUIRED.items()
                if tid != 'TEST-012-01' for name in req['debug']]
        rows.extend(debug() if debug_rows is None else debug_rows)
        if fail:
            rows.append(derive.row('TEST-012-01', 'debug::error', 'FAIL', 'EARLIER'))
        results = ev / 'test-results.jsonl'
        results.write_text(''.join(json.dumps(r) + '\n' for r in rows))
        from test_m4measure import t10_evaluation
        with patch.dict(os.environ, {'HOH_M4_LOCKS': 'component'}), \
                patch('t10_rows.read', return_value=t10_evaluation()):
            try:
                code = collect.derive_files(ev, lambda _: None)
            except (collect.CollectError, json.JSONDecodeError) as exc:
                self.fail(f'expected explicit T05 rows, collector refused: {exc}')
        return code, [r for r in map(json.loads, results.read_text().splitlines()) if r['test_id'] == 'TEST-012-01']

    def blocks(self, ev, **options):
        code, rows = self.derive(ev, **options)
        self.assertFalse(any(r['name'] == 'm4_measure::not_delivered' for r in rows))
        blocks = [r for r in rows if r['name'].startswith('m4_measure::test_012_01_blocks_')]
        self.assertEqual([r['name'] for r in blocks], NAMES)
        return code, blocks

    def rejected(self, ev, **options):
        code, blocks = self.blocks(ev, **options)
        self.assertEqual(code, 1)
        self.assertEqual([r['status'] for r in blocks], ['FAIL'] * len(KINDS))
        return [json.loads(r['detail'])['reason'] for r in blocks]

    def test_012_01_record_only_then_required_and_replay_binding(self):
        """Q12 §4.3.2: eight independently evaluated gate rows replace NOT_DELIVERED."""
        import collect, derive

        self.assertEqual(derive.REQUIRED['TEST-012-01']['release'], [['blocks_' + k, 't05-blocks'] for k in KINDS])
        ev, rec = self.gate()
        path = collect.subrecord(ev, 't05', rec, sorted((ev / 'm4/t05/expected').iterdir()))
        self.assertEqual(collect.read_subcases(ev)['t05']['record'], rec)
        _, blocks = self.blocks(ev)
        self.assertEqual([r['status'] for r in blocks], ['PASS'] * len(KINDS))
        replay = ev / 'm4/t05-replay/record.json'
        for file, case in [(path, 'component'), (path, 'promoted'), (path, 'wrong exec'), (path, 'changed digest'),
                           (path, 'resource'), (path, 'missing body'), (path, 'wrong sender'),
                           (path, 'other cancel'), (path, 'changed group'), (path, 'failed proxy'),
                           (path, 'missing copy'), (path, 'missing barrier'), (path, 'ctty'),
                           (path, 'wrong peak'), (path, 'changed check'), (path, 'late copy'),
                           (path, 'missing kind'), (path, 'duplicate row'), (path, 'foreign row'),
                           (path, 'stale gate'), (replay, 'duplicate path'), (replay, 'other execution')]:
            original = file.read_bytes()
            with self.subTest(case=case):
                changed = json.loads(original)
                r = changed['record']
                if case == 'component':
                    r.update(mode='component', gate=False)
                elif case == 'promoted':
                    del r['measure_exec_id']  # a relabelled diagnostic component
                elif case == 'wrong peak':
                    r['proxy']['peak'] += 1
                elif case == 'changed check':
                    r['last_recheck_ns'] += 1
                elif case == 'late copy':
                    r['before_copy_ns'] = r['last_recheck_ns']
                elif case == 'missing kind':
                    r['groups'].pop()
                elif case == 'duplicate row':
                    r['groups'].append(r['groups'][0])
                elif case == 'foreign row':
                    r['groups'][0]['run_id'] = 'another'
                elif case == 'stale gate':
                    changed['run']['exec_id'] += '-other'
                elif case == 'wrong exec':
                    r['expectations']['exec_id'] += '-other'
                elif case == 'changed digest':
                    r['replay_sha256'] = '0' * 64
                elif case == 'resource':
                    r['resources'][0]['ended'] = None
                elif case == 'missing body':
                    changed['files'].pop()
                elif case == 'wrong sender':
                    r['appender']['attempt_id'] = 'B'
                elif case == 'other cancel':
                    r['cancel']['request']['run_id'] = 'other'
                elif case == 'failed proxy':
                    r['proxy']['status'] = 'FAIL'
                elif case == 'missing copy':
                    r['copies']['copies'] -= 1
                elif case == 'missing barrier':
                    r['missing_barriers'] = [8]
                elif case == 'ctty':
                    r['ctty']['ctty_is_slave'] = False
                elif case == 'changed group':
                    r['groups'][1]['actions'][2]['expected'] = 'not M1'
                elif case == 'duplicate path':
                    changed['files'].append(changed['files'][0])
                else:
                    changed['run']['exec_id'] += '-other'
                file.write_text(json.dumps(changed))
                try:
                    with self.assertRaises(collect.CollectError):
                        collect.read_subcases(ev)
                    self.rejected(ev)
                finally:
                    file.write_bytes(original)

        for target in ('t05/expected/tool.txt', 't05-replay/driver.jsonl', 't05-replay/replay.json'):
            file = ev / 'm4' / target
            original = file.read_bytes()
            with self.subTest(target=target):
                file.write_bytes(original + b' ')
                try:
                    with self.assertRaises(collect.CollectError):
                        collect.read_subcases(ev)
                    self.rejected(ev)
                finally:
                    file.write_bytes(original)

    def test_012_01_gate_uses_the_proxy_and_per_kind_clocks_not_the_round_pass(self):
        import collect
        for change in (dict(artifact='another'), dict(slow=6), dict(post=True)):
            with self.subTest(change=change):
                ev, rec = self.gate(**change)
                self.assertEqual(rec['status'], 'PASS')
                collect.subrecord(ev, 't05', rec, sorted((ev / 'm4/t05/expected').iterdir()))
                if 'slow' in change:
                    _, rows = self.blocks(ev)
                    self.assertEqual([r['status'] for r in rows],
                                     ['FAIL' if k == 'tool' else 'PASS' for k in KINDS])
                    self.assertEqual(json.loads(rows[2]['detail'])['reason'], 'FIRST_SCREEN_P95')
                else:
                    self.rejected(ev)

    def test_012_01_gate_needs_debug_and_phase_proofs(self):
        import collect
        for options, reason in [({}, 'DEBUG_ROW_MISSING'), (dict(timeout=True), 'PHASE_TIMEOUT'),
                                (dict(unproven='teardown'), 'CLEANUP_UNPROVEN'),
                                (dict(unproven='admission'), 'ADMISSION_UNPROVEN')]:
            ev, rec = self.gate()
            collect.subrecord(ev, 't05', rec, sorted((ev / 'm4/t05/expected').iterdir()))
            with self.subTest(options=options):
                if options:
                    self.assertEqual(set(self.rejected(ev, **options)), {reason})
                    continue
                for i in range(len(DEBUG)):
                    rows = debug()
                    for replacement in ([], [dict(rows[i], status='SKIPPED')], [rows[i]] * 2,
                                        [dict(rows[i], name='other::' + DEBUG[i])]):
                        with self.subTest(i=i, replacement=replacement):
                            self.rejected(ev, debug_rows=rows[:i] + replacement + rows[i+1:])

    def test_012_01_component_and_foreign_rows_cannot_pay_for_the_gate(self):
        import collect
        ev, rec = self.gate()
        rec.update(mode='component', gate=False)
        del rec['measure_exec_id']
        collect.subrecord(ev, 't05', rec, sorted((ev / 'm4/t05/expected').iterdir()))
        self.rejected(ev)
        ev, rec = self.gate()
        self.rejected(ev)
        collect.subrecord(ev, 't05', rec, sorted((ev / 'm4/t05/expected').iterdir()))
        foreign = dict(test_id='TEST-012-01', name=NAMES[0], status='PASS', run_id='other')
        self.rejected(ev, debug_rows=debug() + [foreign])

    def dispatch(self, ev, *, fixture=False, feasibility=False):
        """Run the release -> measure handoff, without a machine lock or a real workload."""
        import os
        from contextlib import ExitStack
        from test_m4measure import compared_reference
        import collect, deadline, locks, release

        execution = collect.begin(ev)['exec_id']
        with ExitStack() as stack:
            if fixture:
                pair = locks.LockSet.fixture(ev / 'locks')
                locks.fixture_init(pair)
                held = locks.acquire_exclusive(pair, cap=2)
                stack.callback(held.close)
                context = locks.export_context(pair, held, execution)
                stack.enter_context(patch.dict(os.environ, HOH_M4_LOCKS=context))
                # In-process child seam. verify_inherited still checks both real inodes and WRITE flocks.
                pid = os.getpid()
                stack.enter_context(patch.object(locks, 'ancestors', return_value=[(pid, locks.start_time(pid))]))
                self.assertIs(locks.verify_inherited(os.environ)['gate'], False)
            else:
                proof = dict(gate=True, exec_id=execution)
                stack.enter_context(patch.object(locks, 'verify_inherited', return_value=proof))
            stack.enter_context(patch.dict(os.environ, HOH_M4_FEASIBILITY='1' if feasibility else '0'))
            stack.enter_context(patch.object(release.phases, 'reference', return_value=compared_reference()['reference']))
            stack.enter_context(patch.object(release, 'root', return_value=ev))
            stack.enter_context(deadline.Handler(release.Interrupted))      # entry's
            return release.run('measure', None, ev, lambda _: None)

    def publish_round(self, ev, rec, writer):
        """Give the serial dispatcher a successful component with a real replay binding."""
        import os
        from unittest.mock import Mock
        import collect, deadline, measure, release

        rec.update(mode='component', gate=False)
        del rec['measure_exec_id']

        def run_round(ev, priv, hoh, exe, helper, ledger, say):
            for kind in ('host', 'scope', 'unit'):
                ledger.register(kind, 'T05', stop=lambda: dict(ok=True), ended=lambda: True)
            return rec

        def whole(block, *_args):
            block.started = True
            block.clauses = {k: dict(status='PASS') for k in block.clauses}
            block.detach = dict(status='PASS')

        chain = Mock()
        chain.run_load.side_effect = lambda: dict(status='PASS')
        chain.host_ended.return_value = True
        chain.stop_host.return_value = dict(ok=True)
        with patch.object(measure.private, 'Private', return_value=Mock(records={})), patch.object(measure.disk, 'on_disk'), \
                patch.object(measure, 'real_state', return_value=dict(units={}, hosts=[])), \
                patch.object(measure.setup, 'Chain', return_value=chain), \
                patch.object(measure.t05_round, 'run', run_round), \
                patch.object(measure.tui_round.Round, 'run', whole), \
                patch.object(measure.paste_round, 'run', lambda *a: dict(status='PASS')), \
                patch.object(collect, 'paste_record'):   # the paste round has tests of its own (M4-T07 S5b)
            if writer in ('omitted', 'no gate'):
                kwargs = {} if writer == 'omitted' else dict(lock_context=dict(exec_id=collect.begin(ev)['exec_id']))
                with patch.dict(os.environ, HOH_M4_FEASIBILITY='0'), deadline.Handler(release.Interrupted):
                    self.assertEqual(measure.run(ev, lambda _: None, False, **kwargs), 0)
            else:
                self.assertEqual(self.dispatch(ev, fixture=writer == 'fixture', feasibility=writer == 'feasibility'), 0)
        return collect.read_bound(ev, ev / 'm4/t05/record.json')['record']

    def test_012_01_gate_table(self):
        """DC-S5B4-GATE. Derive every row, then seal the serial writers' evidence without promoting components."""
        import os
        from contextlib import nullcontext
        from test_m4measure import S0DeriveUnchanged, compared_reference
        import collect, reference

        # Ordered bytes of the rows that are neither T05's nor TEST-015-03's, from 342aaa41a, projecting S4's literal debug,
        # release and phase obligations before admission.merge. S0's passing SSE inputs. Include the final newline and
        # every detail field. TEST-015-03 is delivered since M4-T07 S5b: its rows are in test_m4measure_paste.py, and these
        # digests were taken without them on S4's own commit, beside the ones with them, so every other row is unchanged.
        clean = '43ca39cb79f0256c8f4a4808151b8105f9f63af8988ec62330ff1d230a9cd142'
        incomplete = '7dd0be11cbfe2f3576dc420b8ccdd1172d8b08aeeb0aa96d382e593945602201'
        unadmitted = '6fbb070611b0954616a8a299b29f996e687712d03c49ed661a1e823ab4efb7f0'
        mismatch = '1f9de299785c53836bb4a8bb529ff9caaf50f2b2da886993ae52f7511968b2a0'
        passed = [('PASS', None)] * 8
        invalid = [('FAIL', 'OBSERVATION_INVALID')] * 8
        missing = [('FAIL', 'DEBUG_ROW_MISSING')] * 8
        duplicate = [('FAIL', 'DUPLICATE_ROW')] * 8
        unproven = [('FAIL', 'ADMISSION_UNPROVEN')] * 8
        bad_ref = [('FAIL', 'REFERENCE_INCOMPLETE')] * 8
        failed = [('FAIL', 'PHASE_FAILED')] * 8
        timeout = [('FAIL', 'PHASE_TIMEOUT')] * 8
        skipped = [('SKIPPED', 'REFERENCE_ENV_MISMATCH')] * 8
        slow = passed[:2] + [('FAIL', 'FIRST_SCREEN_P95')] + passed[3:]

        # Name, input changes, eight (status, reason) pairs in KINDS order, exit, other rows.
        cases = [
            ('serial gate', dict(writer='gate'), passed, 0, clean),
            ('fixture-locks', dict(writer='fixture'), invalid, 1, clean),
            ('not_compared', dict(writer='feasibility'), invalid, 1, clean),
            ('lock context omitted', dict(writer='omitted'), invalid, 1, clean),
            ('lock context without gate', dict(writer='no gate'), invalid, 1, clean),
            ('component', dict(component=True), invalid, 1, clean),
            ('component with measure_exec_id', dict(record=dict(mode='component', gate=False), refuse_seal=True),
             invalid, 1, clean),
            ('component bad replay', dict(component=True, record=dict(replay_sha256='0' * 64), refuse_seal=True),
             invalid, 1, clean),
            ('other exec', dict(record=dict(measure_exec_id='another'), refuse_seal=True), invalid, 1, clean),
            ('proxy other run', dict(capture=dict(attach='other')), invalid, 1, clean),
            ('forged slow', dict(record=dict(status='FAIL', reason='FIRST_SCREEN_P95')), invalid, 1, clean),
            ('release duplicate', dict(duplicate=True), duplicate, 1, clean),
            ('ninth kind', dict(ninth=True), invalid, 1, clean),
            ('no round', dict(no_round=True), [('FAIL', 'SUBSCENARIO_MISSING')] * 8, 1, clean),
            ('teardown', dict(unproven='teardown'), [('FAIL', 'CLEANUP_UNPROVEN')] * 8, 1,
             '17dfff55cd04c21c4dd1a8b09723838cb714eb04f2e9481fed5556f5815ded14'),
            ('admission', dict(unproven='admission'), unproven, 1, unadmitted),
            ('empty verdict', dict(empty_verdict=True), unproven, 1, unadmitted),
            ('reference missing', dict(missing=True), bad_ref, 1, incomplete),
            ('reference truncated', dict(corrupt='truncated'), bad_ref, 1, incomplete),
            ('reference damaged', dict(mismatch=True, corrupt=True), bad_ref, 1, incomplete),
            ('LOCK_INHERITANCE_FAILED', dict(lock_failure=True), bad_ref, 1,
             '0f38b5daca6bcb3ef3efa3c6edca640ac1209a6bd6dc7cd6b07631821725b90a'),
            ('mismatch', dict(mismatch=True), skipped, 78, mismatch),
            ('mismatch without round', dict(mismatch=True, no_round=True), skipped, 78, mismatch),
            ('mismatch with slow tool', dict(mismatch=True, capture=dict(slow=6)),
             skipped[:2] + [('FAIL', 'FIRST_SCREEN_P95')] + skipped[3:], 1, mismatch),
            ('refused with mismatch', dict(mismatch=True, no_round=True, phase=('measure', 'PHASE_REFUSED')),
             failed, 1, '6149d7b2726cdb822d2f1cfcc788bc34b95e41b555e325d82e2d017af754bf62'),
        ]
        for i, name in enumerate(DEBUG):
            rows = debug()
            for change, replacement, expected in [
                    ('missing', [], missing), ('skipped', [dict(rows[i], status='SKIPPED')], missing),
                    ('failed', [dict(rows[i], status='FAIL')], missing), ('duplicate', [rows[i]] * 2, duplicate),
                    ('renamed', [dict(rows[i], name='other::' + name)], missing)]:
                changed = rows[:i] + replacement + rows[i+1:]
                cases.append((name + '/' + change, dict(debug_rows=changed), expected, 1, clean))

        # A plain debug cargo failure is already in its debug rows. Backfill does not
        # prevent measure except on timeout. A workload exit alone still needs per-kind clocks.
        measure_exit = 'b641a1a843a7688c7aab850ae4775f65ad444fd920a7afa106a3ca233a9d7093'
        for phase, cause, expected, code, others in [
            ('debug_integration', None, passed, 0, clean),
            ('debug_integration', 'PHASE_FAULT', failed, 1,
             'e73abedc10017bdd1072fe6c79daedf4f4f04ca3e3229437a9bfbd3f91c8ae9c'),
            ('debug_integration', 'PHASE_TIMEOUT', timeout, 1,
             'fa2f4b34f90595b3d4aff2a703ac40cd2462416f009e977516083ecf203cfba4'),
            ('debug_integration', 'cancelled_by', passed, 0, clean),
            ('release_build', None, failed, 1,
             'd0fd35239b29d63aee83ab8582bedb334af949706fac7e367ab9cbfc269aa97f'),
            ('release_build', 'PHASE_FAULT', failed, 1,
             '4c8f70b1f7adbf3f56b5396776ecba2ef957087e18ca330d24ddc5340165ca9b'),
            ('release_build', 'PHASE_TIMEOUT', timeout, 1,
             '885f35ac04ace1573312ceae2b2f5769c96dfb1493a511e1f1955dbc7f23be9c'),
            ('release_build', 'cancelled_by', failed, 1,
             'd0fd35239b29d63aee83ab8582bedb334af949706fac7e367ab9cbfc269aa97f'),
            ('fixture_verify', None, failed, 1,
             '3be8b977790514d2676290c98426ab54e1a77f79992dc72c7516b053a9a9a247'),
            ('fixture_verify', 'PHASE_FAULT', failed, 1,
             '1d1c31cb9339999275d7d94c075b3827b2acc1ef70b0b57c2b469e94f121d174'),
            ('fixture_verify', 'PHASE_TIMEOUT', timeout, 1,
             'bfbede8e4e2bbd4f963f2187c9f62c89879830527b500d75f285977fcd151718'),
            ('fixture_verify', 'cancelled_by', failed, 1,
             '3be8b977790514d2676290c98426ab54e1a77f79992dc72c7516b053a9a9a247'),
            ('backfill', None, passed, 1,
             '3a5ff46e4ab84d23b0b8224907b9b6d0f040be54e8c3e54e57a380bcdbf95d67'),
            ('backfill', 'PHASE_FAULT', passed, 1,
             'edd63e399f0b0a03116da4009d9a68bc2ec544d81d3c2c01e301bb36343d228c'),
            ('backfill', 'PHASE_TIMEOUT', timeout, 1,
             'aa68512ce85c734fca0ebb6c602968a3d0e2301849555f842979333f6690a0ba'),
            ('backfill', 'cancelled_by', passed, 1,
             '3a5ff46e4ab84d23b0b8224907b9b6d0f040be54e8c3e54e57a380bcdbf95d67'),
            ('measure', None, passed, 1, measure_exit),
            ('measure', 'PHASE_FAULT', failed, 1,
             '1a9fecc1a602380534027aba153e1ca8a215397554705d5ad1cb6048b3d6aa7f'),
            ('measure', 'PHASE_TIMEOUT', timeout, 1,
             '3701784553365811eb3ba09076feb0c73eb597cb482949a6e9da9fb0df21156c'),
            ('measure', 'cancelled_by', failed, 1, measure_exit),
            ('measure', 'PHASE_RESIDUE', failed, 1,
             '4b2f9c28828a4eaf0807099c0b214ef031e1e0fc703e963027034190c70d6c4a'),
            ('measure', 'PHASE_REFUSED', failed, 1,
             '4199dec5648b16069c45e34d358a0728ccae681ab64d940466b5376dc6129d39'),
        ]:
            cases.append((f'{phase}/{cause}', dict(phase=(phase, cause)), expected, code, others))
        cases.append(('measure/slow tool', dict(phase=('measure', None), capture=dict(slow=6),
                                               record=dict(status='FAIL', reason='FIRST_SCREEN_P95')),
                      slow, 1, measure_exit))

        evaluate = judge.evaluate

        def ninth_kind(*args):
            result = evaluate(*args)
            return dict(result, kinds=dict(result['kinds'], extra=dict(status='PASS')))

        def check(expected, code, digest, *, writer=None, no_round=False, component=False, record=None,
                  capture=None, phase=None, lock_failure=False, empty_verdict=False, duplicate=False,
                  ninth=False, refuse_seal=False, **options):
            ev, rec = self.gate(**(capture or {}))
            stamp = wanted = None
            if writer or refuse_seal:
                path = ev / 'm4/builds.json'
                builds = collect.read_bound(ev, path)['builds']
                builds['candidate']['binaries']['hoh'] = dict(path='hoh', sha256='0' * 64)
                builds['helper'] = dict(binary='helper')
                collect.bound_json(ev, path, dict(builds=builds))
            if writer:
                written = self.publish_round(ev, rec, writer)
                stamp = (written['mode'], written['gate'], 'measure_exec_id' in written)
                wanted = ('gate', True, True) if writer == 'gate' else ('component', False, False)
            elif not no_round:
                rec.update(record or {})
                if component:
                    rec.update(gate=False, mode='component')
                    del rec['measure_exec_id']
                collect.subrecord(ev, 't05', rec, sorted((ev / 'm4/t05/expected').iterdir()))
            if writer == 'feasibility':
                base = compared_reference()
                ref = reference.compare(base['reference'], base['hard'], feasibility=True)
                self.assertEqual(ref['match'], 'not_compared')
                collect.subrecord(ev, 'reference', dict(ref, gate=True, mode='gate'), [])
            if lock_failure:
                ref = dict(compared_reference(), gate=False, mode='component', exit=1, reason='LOCK_INHERITANCE_FAILED')
                collect.subrecord(ev, 'reference', ref, [])
            if empty_verdict:
                collect.subrecord(ev, 'admission', dict(gate=True, mode='gate', ok=True, verdict={}), [])
            if phase:
                stage, cause = phase
                cancelled = cause == 'cancelled_by'
                collect.bound_json(ev, ev / f'm4/phases/{stage}.json',
                                   dict(phase=stage, status='FAIL', reason=None if cancelled else cause,
                                        cancelled_by=15 if cancelled else None))
            _, release = S0DeriveUnchanged().inputs()
            if duplicate:
                release.append(dict(test_id='TEST-012-01', name=NAMES[0], subscenario='blocks_message',
                                    path='t05-blocks', status='PASS'))
            extra = patch.object(judge, 'evaluate', ninth_kind) if ninth else nullcontext()
            with patch.object(collect, 'release_data', return_value=(release, [], {})), extra:
                rc, blocks = self.blocks(ev, **options)
            actual = [(r['status'], json.loads(r.get('detail', '{}')).get('reason')) for r in blocks]
            self.assertEqual((rc, stamp, actual), (code, wanted, expected))
            lines = (ev / 'test-results.jsonl').read_bytes().splitlines(keepends=True)
            other = [line for line in lines if json.loads(line)['test_id'] not in ('TEST-012-01', 'TEST-015-03')]
            if lock_failure:
                reasons = [json.loads(r['detail'])['reason'] for r in map(json.loads, other)
                           if r['name'] == 'm4_measure::reference']
                self.assertEqual(reasons, ['LOCK_INHERITANCE_FAILED'] * 4)
            self.assertEqual(hashlib.sha256(b''.join(other)).hexdigest(), digest)

            targets = ('m4-measurements.json', 'm4-environment.json', 'm4-samples.jsonl')
            if refuse_seal:
                with self.assertRaises(collect.CollectError):
                    collect.collect(ev)
                self.assertFalse(any((ev / name).exists() for name in targets))
            elif writer in ('gate', 'fixture', 'feasibility'):
                with patch.dict(os.environ, HOH_M4_FEASIBILITY='1' if writer == 'feasibility' else '0'):
                    collect.collect(ev)
                for name in targets:
                    self.assertTrue((ev / name).is_file(), name)
                sealed = json.loads((ev / 'm4-measurements.json').read_text())['subcases']['t05']['record']
                self.assertEqual(sealed['mode'], wanted[0])
                self.assertIs(sealed['gate'], wanted[1])
                self.assertEqual('measure_exec_id' in sealed, wanted[2])

        for name, changes, expected, code, digest in cases:
            with self.subTest(row=name):
                check(expected, code, digest, **changes)
            self.doCleanups()  # Release each 20 MiB fixture and its binding patches before the next row.

    def test_012_01_serial_measure_owns_the_round_and_propagates_unproven_stop(self):
        import collect, measure
        from types import SimpleNamespace
        from unittest.mock import Mock

        for ended in (True, False):
            with self.subTest(ended=ended), tempfile.TemporaryDirectory(prefix='t05-measure-') as directory:
                ev = Path(directory)
                collect.begin(ev)
                builds = dict(candidate=dict(binaries={k: dict(path=k) for k in ('hoh', 'm4_measure')}),
                              helper=dict(binary='helper'))
                collect.bound_json(ev, ev / 'm4/builds.json', dict(builds=builds))
                sentinel = collect.subrecord(ev, 'tui', dict(mode='component', gate=False), [])
                original = sentinel.read_bytes()
                order = []
                class Chain:
                    def __init__(self, p, path, *args, **kw):
                        self.path = path
                    def run_load(self):
                        order.append(self.path)
                        return dict(status='PASS')
                    def stop_host(self):
                        order.append(self.path + ' stop')
                        return dict(ok=True)
                    def host_ended(self):
                        return True

                def round_run(ev, priv, hoh, exe, helper, ledger, say):
                    order.append('t05')
                    def stop():
                        order.append('t05 stop')
                        return dict(ok=True)
                    ledger.register('host', 'T05', stop=stop, ended=lambda: ended)
                    return dict(gate=False, mode='component', status='FAIL', reason='DRIVER_EXIT', driver_exit=1)
                priv = Mock(records={})
                with patch.object(measure.private, 'Private', return_value=priv), patch.object(measure.disk, 'on_disk'), \
                        patch.object(measure, 'real_state', return_value=dict(units={}, hosts=[])), \
                        patch.object(measure.setup, 'Chain', Chain), \
                        patch.object(measure, 't05_round', SimpleNamespace(run=round_run), create=True):
                    code = self.dispatch(ev)
                self.assertEqual(order, ['service', 'service stop', 'scope', 'scope stop', 't05', 't05 stop'])
                self.assertEqual(code, 1)
                sub = collect.read_subcases(ev)
                self.assertEqual(sub['t05']['record']['reason'], 'DRIVER_EXIT' if ended else 'PATH_STOP')
                self.assertEqual(sub['t05']['record']['driver_exit'], 1)
                self.assertIs(sub['t05']['record']['gate'], True)
                self.assertEqual(sub['t05']['record']['mode'], 'gate')
                self.assertEqual(sub['t05']['record']['measure_exec_id'], collect.begin(ev)['exec_id'])
                self.assertEqual(sentinel.read_bytes(), original)
                for path in ('service', 'scope'):
                    self.assertEqual(collect.read_bound(ev, ev / f'm4/sse/{path}.json')['rows'], [])

    def test_012_01_eight_kinds_mouse_keyboard_search_copy_and_first_screen_p95(self):
        for changes, reason in [({}, None), ({'omit': 'test'}, 'ACTION_MATRIX'),
                                ({'changed': 'M1'}, 'ACTION_MATRIX'), ({'changed': 'M3 down'}, 'ACTION_MATRIX'),
                                ({'changed': 'K4 N tool'}, 'ACTION_MATRIX'),
                                ({'changed': 'K7 list'}, 'ACTION_MATRIX'), ({'changed': 'wrong copy'}, 'ACTION_MATRIX'),
                                ({'post': True}, 'COMMAND_ATTEMPT'), ({'slow': 6}, 'FIRST_SCREEN_P95')]:
            with self.subTest(changes=changes):
                proxy, driver, plan = block_logs(**changes)
                model = derived(proxy, driver)
                self.assertFalse(model.invalid)
                result = judge.release(model, plan)
                self.assertEqual(result.get('reason'), reason)
                if reason is not None:
                    self.assertEqual(result['status'], 'FAIL')
                if reason is None:
                    self.assertEqual(result['status'], 'PASS')
                    self.assertEqual([g['kind'] for g in result.get('groups', [])], list(KINDS))
                    self.assertEqual(result['k4_tool_ns'], 10 * MS)
                    for group in result['groups']:
                        self.assertEqual(group['p95_ns'], 10 * MS)
                        self.assertEqual(len(group['samples']), 100)
                        self.assertEqual(group['actions'][-1]['expected'], 'K7 list')

    def test_012_01_reference_mismatch_skipped_78_preserves_failure(self):
        import admission, collect

        # First exercise the missing per-kind projection, not the generic merge's existing exit 78.
        for options, expected, code in [
                (dict(mismatch=True), 'REFERENCE_ENV_MISMATCH', 78),
                (dict(mismatch=True, no_round=True), 'REFERENCE_ENV_MISMATCH', 78),
                (dict(mismatch=True, corrupt='truncated'), 'REFERENCE_INCOMPLETE', 1),
                (dict(mismatch=True, no_round=True, corrupt=True), 'REFERENCE_INCOMPLETE', 1),
                (dict(mismatch=True, fail=True), 'REFERENCE_ENV_MISMATCH', 1),
                (dict(mismatch=True, corrupt=True), 'REFERENCE_INCOMPLETE', 1),
                (dict(corrupt='absent observation'), 'REFERENCE_INCOMPLETE', 1),
                (dict(missing=True), 'REFERENCE_INCOMPLETE', 1),
                (dict(mismatch=True, capture_failed=True), 'DRIVER_EXIT', 1),
                (dict(noise=True), 'MEASUREMENT_NOISE', 78),
                (dict(mismatch=True, dry=True), 'DRY_RUN_LIMITS', 78)]:
            with self.subTest(options=options):
                ev, rec = self.gate()
                if options.get('capture_failed'):
                    rec.update(status='FAIL', reason='DRIVER_EXIT', driver_exit=1)
                if not options.get('no_round'):
                    collect.subrecord(ev, 't05', rec, sorted((ev / 'm4/t05/expected').iterdir()))
                rc, rows = self.derive(ev, **{k: v for k, v in options.items() if k not in ('capture_failed', 'no_round')})
                self.assertFalse(any(r['name'] == 'm4_measure::not_delivered' for r in rows))
                blocks = [r for r in rows if r['name'] in NAMES]
                self.assertEqual([r['name'] for r in blocks],
                                 [f'm4_measure::test_012_01_blocks_{k}[t05-blocks]' for k in KINDS])
                self.assertEqual(rc, code)
                self.assertFalse(any(r['status'] == 'PASS' for r in rows))
                for row in blocks:
                    self.assertEqual(row['status'], 'FAIL' if expected in ('REFERENCE_INCOMPLETE', 'DRIVER_EXIT')
                                     else 'SKIPPED')
                    self.assertEqual(json.loads(row['detail'])['reason'], expected)
                if options.get('fail'):
                    self.assertTrue(any(r['name'] == 'debug::error' and r['status'] == 'FAIL' for r in rows))
                if rc == 78:
                    busy, status = admission.merge(blocks, ['TEST-012-01'], busy={'lock': 'slot'})
                    self.assertEqual(status, 78)
                    self.assertTrue(all(json.loads(r['detail'])['reason'] == 'MEASUREMENT_BUSY' for r in busy))

    def test_012_01_preparation_turns_settle_before_the_release_watermark(self):
        """Handoff alone is too early. Every verification wake has its own settlement."""
        from unittest.mock import Mock
        import t05_round

        class PlanReached(Exception):
            pass

        def row(number, kind, **payload):
            return dict(seq=number, kind=kind, payload=payload, run_id='L')

        events = [row(11, 'iteration.completed'), row(12, 'milestone_ready'), row(13, 'release_request'),
                  row(20, 'handoff.delivered')]
        later = []
        for n in range(1, 4):
            attempt, wake = f'a{n}', f'w{n}'
            later.extend([row(20+n*4, 'supervisor.woken', wake=wake, event_seqs=[10+n]),
                          row(21+n*4, 'supervisor.allocated', wake=wake, attempt_id=attempt),
                          row(22+n*4, 'attempt.moved', attempt_id=attempt, to='SETTLED'),
                          row(23+n*4, 'supervisor.horizon', seq=20+n*4)])
        chain = Mock(load_run='L', events=events, event_error=None)
        chain.build.return_value = 'L'
        chain.matching.side_effect = lambda k, run: [e for e in events if e['kind'] == k and e['run_id'] == run]
        chain.snapshot.side_effect = lambda run: dict(watermark=events[-1]['seq'])
        chain.driver_plan.side_effect = PlanReached

        def wait(observed):
            for event in later:
                self.assertFalse(observed(), event['seq'])
                events.append(event)
            self.assertTrue(observed())
            return Mock(ok=True)
        with patch.object(t05_round.Deadline, 'after') as after, self.assertRaises(PlanReached):
            after.return_value.wait.side_effect = wait
            t05_round._scenario(Path('unused'), chain, {}, None, None, None)
        chain.driver_plan.assert_called_once_with(35)
        chain.caught_up.assert_called_once_with(10, {'watermark': 35}, 'before T05')



class S5b4Lead(unittest.TestCase):
    """The lead's cells for three failure cases of the promotion brief's item (2) that no test reached: lead mutants
    LB (an evaluation with a ninth kind accepted), LC (a block row from a second release source not a duplicate) and LD
    (any dict taken as the admission verdict) each passed the whole module."""

    gate, derive, blocks, rejected = Release.gate, Release.derive, Release.blocks, Release.rejected

    def admitted_gate(self):
        import collect
        ev, rec = self.gate()
        collect.subrecord(ev, 't05', rec, sorted((ev / 'm4/t05/expected').iterdir()))
        return ev

    def test_012_01_lead_an_admission_verdict_of_another_shape_is_unproven(self):
        import collect
        for verdict in (dict(status='BOGUS'), dict(status=None), {}, 'CLEAN', ['CLEAN']):
            with self.subTest(verdict=verdict):
                ev = self.admitted_gate()
                collect.subrecord(ev, 'admission', dict(verdict=verdict, ok=True, mode='gate', gate=True), [])
                self.assertEqual(set(self.rejected(ev)), {'ADMISSION_UNPROVEN'})

    def test_012_01_lead_a_block_row_from_a_second_release_source_fails_every_block_row(self):
        import collect, derive
        real = collect.release_data

        def with_a_second_source(evidence):
            rows, *rest = real(evidence)
            claim = dict(derive.row('TEST-012-01', NAMES[0], 'PASS'), subscenario='blocks_message', path='t05-blocks')
            return (rows + [claim], *rest)

        ev = self.admitted_gate()
        _, blocks = self.blocks(ev)
        self.assertEqual([r['status'] for r in blocks], ['PASS'] * len(KINDS))
        ev = self.admitted_gate()
        with patch.object(collect, 'release_data', with_a_second_source):
            self.assertEqual(set(self.rejected(ev)), {'DUPLICATE_ROW'})

    def test_012_01_lead_an_evaluation_with_a_ninth_kind_fails_every_block_row(self):
        real = judge.evaluate

        def with_a_ninth_kind(*args):
            evaluated = real(*args)
            self.assertEqual(set(evaluated['kinds']), set(KINDS))
            return dict(evaluated, kinds=dict(evaluated['kinds'], extra=dict(status='PASS')))

        ev = self.admitted_gate()
        with patch.object(judge, 'evaluate', with_a_ninth_kind):
            reasons = self.rejected(ev)
        self.assertEqual(len(set(reasons)), 1, reasons)


if __name__ == '__main__':
    unittest.main()
