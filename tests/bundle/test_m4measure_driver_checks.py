"""M4-T10 S2-B r6 phase B: the driver's write-out invariants (scripts/product/m4measure/driver_checks.py; DC-T10S2B-OBS
r6 Amendment 1 A1.2, Amendment 2 B5 (a), (b), Amendment 3 C3) and the consumer that takes the driver's facts from the
replay (`tui_path.read_driver`, `read_run`; A1.1 (b)).

A hand-built write-out (the calls with their `end` record, the PTY-out stream) holds every invariant; each negative
breaks one and is named. The consumer reads D/replay.json's driver journal, never the live log, and refuses a replay
that is not valid first. The real captures are the Rust tests' (crates/hoh-app/tests/m4measure_driver.rs,
m4measure_tui.rs)."""
import copy, hashlib, json, shutil, sys, tempfile, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import driver_checks  # noqa: E402
import tui_path  # noqa: E402

PTY = b'first screen, 2nd'
A, B = 12, len(PTY) - 12
# The records' places in capture(), by name.
(BEGIN, START, STOP0, POLL0, READ0, CLOCK0, SEND0, RECV0, WRITE0, WRITE1, RECV_TIMEOUT, POLL1, READ1, CLOCK1, SEND1,
 RECV1, EMPTY, STORE, STOP1, CLOCK2, END_SEND, RECV_END, JOIN, HANGUP, TUI_EXIT) = range(25)


def capture():
    """A run in two chunks: the main thread's lifecycle line, its start, its receives (a chunk, a timeout, a chunk, an
    empty one, the end), its two writes and its stop store; the reader's loads, polls, reads, clock reads and sends."""
    recs = [
        {'k': 'line', 'jk': 'begin', 'j': 0, 't': '{}'},
        {'c': 0, 'k': 'start', 'j': 1},
        {'c': 1, 'k': 'stop', 'r': False},
        {'c': 1, 'k': 'poll', 'ev': 1, 'r': 1, 'rv': 1},
        {'c': 1, 'k': 'read', 'len': 65536, 'r': 'n', 'n': A, 'off': 0},
        {'c': 1, 'k': 'clock'},
        {'c': 1, 'k': 'send', 'i': 0, 'n': A, 'r': 'ok'},
        {'c': 0, 'k': 'recv', 'wait': 50, 'r': 'chunk', 'i': 0},
        {'c': 0, 'k': 'write', 'off': 0, 'len': 3, 'r': 'n', 'n': 2},
        {'c': 0, 'k': 'write', 'off': 2, 'len': 1, 'r': 'n', 'n': 1},
        {'c': 0, 'k': 'recv', 'wait': 50, 'r': 'timeout'},
        {'c': 1, 'k': 'poll', 'ev': 1, 'r': 1, 'rv': 1},
        {'c': 1, 'k': 'read', 'len': 65536, 'r': 'n', 'n': B, 'off': A},
        {'c': 1, 'k': 'clock'},
        {'c': 1, 'k': 'send', 'i': 1, 'n': B, 'r': 'ok'},
        {'c': 0, 'k': 'recv', 'wait': 50, 'r': 'chunk', 'i': 1},
        {'c': 0, 'k': 'try_recv', 'r': 'empty'},
        {'c': 0, 'k': 'stop_store'},
        {'c': 1, 'k': 'stop', 'r': True},
        {'c': 1, 'k': 'clock'},
        {'c': 1, 'k': 'send', 'i': 2, 'end': True, 'r': 'ok'},
        {'c': 0, 'k': 'try_recv', 'r': 'end', 'i': 2},
        {'c': 0, 'k': 'join', 'r': 'ok'},
        {'c': 0, 'k': 'line', 'jk': 'hangup', 'j': 1},
        {'k': 'line', 'jk': 'tui_exit', 'j': 2, 't': '{}'},
    ]
    for g, r in enumerate(recs):
        r['g'], r['ns'] = g, 100 + 10 * g
        if r['k'] in driver_checks.PRE:
            r['pre'] = r['ns'] - 5
        if r['k'] == 'send':
            r['at'] = recs[g - 1]['ns']
    return recs


def end_record(recs, pty=PTY):
    return {'k': 'end', 'records': len(recs), 'lines': 3, 'cap': tui_path.DRIVER_CAPTURE_CAP, 'cap_option': False,
            'overflow': False, 'conns': [{'c': 1, 'pty': [0, len(pty)]}],
            'pty': {'len': len(pty), 'sha256': hashlib.sha256(pty).hexdigest()}, 'token': {}, 'write_out_ns': 1,
            'exit': '{}'}


class WriteOut:
    """A write-out in a temp dir: the records (the end record from capture() unless given; False: none), the stream."""

    def __init__(self, test, recs=None, end=None, pty=PTY):
        self.dir = Path(tempfile.mkdtemp(prefix='m4t10s2b-r6bpy-'))
        test.addCleanup(shutil.rmtree, self.dir)
        recs = capture() if recs is None else recs
        end = end_record(capture()) if end is None else end
        lines = [json.dumps(r) for r in recs] + ([json.dumps(end)] if end is not False else [])
        (self.dir / driver_checks.CALLS).write_text('\n'.join(lines) + '\n')
        (self.dir / driver_checks.PTY).write_bytes(pty)

    def problems(self):
        return driver_checks.primitive_problems(self.dir)


def changed(at, /, **fields):
    recs = capture()
    recs[at].update(fields)
    return recs


def reshaped(change, number=True):
    recs = capture()
    change(recs)
    if number:
        for g, r in enumerate(recs):
            r['g'] = g
    return recs


class T10S2BR6DriverInvariants(unittest.TestCase):
    """A1.2, B5 and C3 on the driver's write-out: each breach named, the valid write-out clean."""

    def test_s2b_r6b_a_valid_write_out_holds_every_invariant(self):
        self.assertEqual(WriteOut(self).problems(), [])

    def named(self, out, word):
        problems = out.problems()
        self.assertTrue(problems, 'the breach was not found')
        self.assertIn(word, ' '.join(problems))

    def test_s2b_r6b_each_breach_of_the_order_and_the_clocks_is_named(self):
        cases = {
            'a record dropped': (reshaped(lambda r: r.pop(POLL0), number=False), 'contiguous from 0'),
            'a record duplicated': (reshaped(lambda r: r.insert(READ0, dict(r[READ0])), number=False),
                                    'contiguous from 0'),
            'a thread that is no thread of the driver': (changed(STOP0, c=2), 'no such thread'),
            'a boolean thread': (changed(STOP0, c=True), 'no such thread'),
            'a record without a clock value': (changed(POLL0, ns=None), 'no clock value'),
            'a thread\'s clock going back': (changed(CLOCK1, ns=100), 'precedes its thread'),
            'a lifecycle line before the main thread\'s last record': (changed(TUI_EXIT, ns=200), 'precedes its thread'),
            'a journal seq skipped': (changed(HANGUP, j=2), 'journal seq 2 is not 1'),
            # C3: previous_ns <= pre <= ns on every clocked call of both threads.
            'a receive that began after it ended': (changed(RECV0, pre=171), 'is not between'),
            'a receive that began before its thread\'s last record': (changed(RECV1, pre=199), 'is not between'),
            'a send that began after it ended': (changed(SEND0, pre=161), 'is not between'),
            'a send that began before its clock read': (changed(SEND0, pre=149), 'is not between'),
            'a load that began after it ended': (changed(STOP1, pre=281), 'is not between'),
            'a store that began before its thread\'s last record': (changed(STORE, pre=259), 'is not between'),
            'a receive without its pre-time': (changed(RECV0, pre=None), 'is not between'),
        }
        for name, (recs, word) in cases.items():
            with self.subTest(case=name):
                self.named(WriteOut(self, recs=recs), word)
        # The bounds are inclusive: a pre-time at its thread's previous clock value, or at its own.
        for at, pre in ((RECV1, 200), (RECV0, 170), (SEND0, 150), (STORE, 260)):
            with self.subTest(at=at, pre=pre):
                self.assertEqual(WriteOut(self, recs=changed(at, pre=pre)).problems(), [])

    def test_s2b_r6b_a_stream_that_is_not_its_reads_and_sends_is_named(self):
        sha = hashlib.sha256(PTY[:-1]).hexdigest()
        resealed = dict(end_record(capture()), pty={'len': len(PTY) - 1, 'sha256': sha},
                        conns=[{'c': 1, 'pty': [0, len(PTY) - 1]}])
        cases = {
            'a read offset with a gap': (changed(READ1, off=A + 1), None, PTY, 'contiguous from 0'),
            'a read of more than its request': (changed(READ0, len=5), None, PTY, 'a read of 12 byte(s) of 5'),
            'a read of zero bytes as n': (changed(READ0, n=0), None, PTY, 'a read of 0'),
            'a poll with a ready descriptor and no revents': (changed(POLL0, rv=0), None, PTY, 'with revents 0'),
            'a poll that timed out with revents': (changed(POLL0, r=0), None, PTY, 'a poll of 0 ready'),
            'a send of another length': (changed(SEND0, n=A + 1), None, PTY, 'a chunk of 13 byte(s), the read 12'),
            'a send with another read time': (changed(SEND0, at=151), None, PTY, 'is not the clock read before it'),
            'a send number skipped': (changed(SEND1, i=2), None, PTY, 'send 2 is not 1'),
            'the end sent as a chunk': (changed(END_SEND, end=None, n=0), None, PTY, 'a chunk of 0'),
            'a read never sent': (reshaped(lambda r: r.pop(SEND0)), dict(end_record(capture()), records=24), PTY,
                                  'a read before the one before it'),
            'a byte flipped in the capture': (None, None, b'F' + PTY[1:], 'sha256 is not the end record'),
            'a truncated capture': (None, None, PTY[:-1], 'sha256 is not the end record'),
            'a truncated capture, resealed': (None, resealed, PTY[:-1], 'the reads appended 17'),
        }
        for name, (recs, end, pty, word) in cases.items():
            with self.subTest(case=name):
                self.named(WriteOut(self, recs=recs, end=end, pty=pty), word)

    def test_s2b_r6b_b5a_a_receive_agrees_with_the_sends(self):
        # B5 (a): chunk k received only after its send began; nothing received only while no send is left over.
        cases = {
            'a chunk received before its send began':
                (changed(SEND0, pre=176, ns=178), 'send 0 received before it began'),
            'a timeout that began after a send had ended': (reshaped(
                lambda r: r[RECV1].update(r='timeout') or r[RECV1].pop('i')), 'nothing received after send 1 had ended'),
            'an empty channel that began after the end\'s send': (reshaped(
                lambda r: r[RECV_END].update(r='empty') or r[RECV_END].pop('i')), 'nothing received after send 2'),
            'a send received twice': (changed(RECV1, i=0), 'send 0 received, 1 received before it'),
            'a send never made': (changed(RECV_END, i=3), 'send 3 received, 2 received before it'),
            'the end received as a chunk': (changed(RECV_END, r='chunk'), 'chunk received of a send that is not one'),
            'a chunk received as the end': (changed(RECV1, r='end'), 'end received of a send that is not one'),
            'disconnected while sends are left': (reshaped(
                lambda r: r[RECV1].update(r='disconnected') or r[RECV1].pop('i')), 'disconnected while'),
            'no such result': (changed(EMPTY, r='maybe'), 'no such receive result'),
            'a write that skips an offset': (changed(WRITE1, off=3), '2 before it'),
            'a write that accepted more than it was offered': (changed(WRITE1, n=2), 'a write of 2 of 1'),
        }
        for name, (recs, word) in cases.items():
            with self.subTest(case=name):
                self.named(WriteOut(self, recs=recs), word)
        # A timeout recorded after a send: accepted when it began before the send ended (it raced it), else refused.
        for pre, word in ((239, None), (240, None), (241, 'nothing received after send 1 had ended')):
            with self.subTest(timeout_pre=pre):
                out = WriteOut(self, recs=reshaped(lambda r: r[RECV_TIMEOUT].update(pre=pre, ns=245) or
                                                   r.insert(SEND1, r.pop(RECV_TIMEOUT))))
                self.named(out, word) if word else self.assertEqual(out.problems(), [])

    def test_s2b_r6b_b5b_the_stop_flag_is_true_only_after_its_store_began(self):
        recs = reshaped(lambda r: r[STOP0].update(r=True))
        self.named(WriteOut(self, recs=recs), 'before the main thread\'s store began')

    def test_s2b_r6b_an_end_record_that_does_not_account_is_named(self):
        base = end_record(capture())
        cases = {
            'no end record': (False, 'no end record'),
            'another record count': (dict(base, records=3), 'records 3, 25 recorded'),
            'another line count': (dict(base, lines=9), 'lines 9, 3 recorded'),
            'another stream': (dict(base, conns=[{'c': 1, 'pty': [0, 3]}]), 'its one stream'),
            'a second stream': (dict(base, conns=base['conns'] + [{'c': 0, 'pty': [0, 0]}]), 'its one stream'),
        }
        for name, (end, word) in cases.items():
            with self.subTest(case=name):
                self.named(WriteOut(self, end=end), word)
        out = WriteOut(self)
        with (out.dir / driver_checks.CALLS).open('a') as f:
            f.write(json.dumps(capture()[0]) + '\n')
        self.named(out, 'a record after the end record')
        (out.dir / driver_checks.CALLS).unlink()
        self.named(out, 'driver-calls.jsonl: ')


def replay_json(**driver):
    """A valid replay.json of both producers, `driver` fields replaced."""
    part = {'verdict': {'valid': True, 'problems': [], 'divergences': [], 'journal_equal': True,
                        'journal_problems': []},
            'metamorphic': {'seed': 1, 'differences': []},
            'capture': {'cap': tui_path.DRIVER_CAPTURE_CAP, 'cap_option': False},
            'journal': [{'seq': 0, 'mono_ns': 1, 'kind': 'begin', 'capture_cap': tui_path.DRIVER_CAPTURE_CAP,
                         'cap_option': False, 'capture': 'on'}]}
    part.update(driver)
    return {'schema': 'm4_measure.proxy_replay/1', 'verdict': copy.deepcopy(part['verdict']), 'journal': [],
            'driver': part}


def bind(d, replay):
    """The driver's other sealed files written when they are not there, its live journal and its end record's fields the
    report's (R-1851), and `replay` with the digest of each sealed file of the directory (C12.2)."""
    calls, capture = d / driver_checks.CALLS, replay.get('driver', {}).get('capture')
    if calls.exists() and capture:
        *records, end = calls.read_text().splitlines()
        calls.write_text('\n'.join([*records, json.dumps({**json.loads(end), **capture})]) + '\n')
    for name in tui_path.SEALED['driver']:
        if not (d / name).exists():
            lines = replay['driver'].get('journal') or [] if name == 'driver.jsonl' and 'driver' in replay else [{}]
            (d / name).write_text(''.join(json.dumps(line) + '\n' for line in lines))
    there = [n for names in tui_path.SEALED.values() for n in names if (d / n).exists()]
    return dict(replay, sources=[{'name': n, 'sha256': hashlib.sha256((d / n).read_bytes()).hexdigest()} for n in there])


class T10S2BR6DriverConsumer(unittest.TestCase):
    """The consumer's driver facts are the replay's; a replay that is not valid is refused before anything is read."""

    def out(self, replay, live=None):
        out = WriteOut(self)
        if live is not None:
            (out.dir / 'driver.jsonl').write_text(live)
        if isinstance(replay, dict):
            replay = bind(out.dir, replay)
        if replay is not None:
            (out.dir / 'replay.json').write_text(replay if isinstance(replay, str) else json.dumps(replay))
        return out.dir

    def test_s2b_r6b_read_driver_reads_the_replays_journal_never_the_live_log(self):
        # A live log that is not the replay's refuses the half (R-1851); its lines are read for nothing else.
        live = '{"seq":0,"kind":"begin","live":true}\n'
        journal, problems = tui_path.read_driver(self.out(replay_json(), live=live))
        self.assertEqual(journal, [])
        self.assertIn('R-1851', ' '.join(problems))
        journal, problems = tui_path.read_driver(self.out(replay_json()))
        self.assertEqual((journal, problems), (replay_json()['driver']['journal'], []))

    def test_s2b_r6b_read_driver_refuses_each_invalid_replay(self):
        bad = {'valid': False, 'problems': [{'reason': 'plan_digest', 'file': 'driver-plan.json'}], 'divergences': [], 'journal_equal': True}
        diverged = dict(bad, problems=[], divergences=[{'reason': 'divergence', 'thread': 'the main thread'}])
        unequal = dict(bad, problems=[], journal_equal=False, journal_problems=[{'reason': 'unrecorded_line', 'seq': 3}])
        cap = {'cap': 1 << 20, 'cap_option': True}
        begin = [{'seq': 0, 'kind': 'begin', 'capture_cap': 1 << 20, 'cap_option': True}]
        option = [{'seq': 0, 'kind': 'begin', 'capture_cap': tui_path.DRIVER_CAPTURE_CAP, 'cap_option': True}]
        cases = {
            'no replay.json': (None, 'replay.json: FileNotFoundError'),
            'not JSON': ('{', 'replay.json: JSONDecodeError'),
            'not an object': ([], 'no verdict or journal'),
            'no driver part': ({k: v for k, v in replay_json().items() if k != 'driver'}, 'no driver verdict'),
            'a problem': (replay_json(verdict=bad), 'driver replay: plan_digest'),
            'a divergence': (replay_json(verdict=diverged), 'driver replay: divergence thread "the main thread"'),
            'a live journal that differs': (replay_json(verdict=unequal), 'driver replay: unrecorded_line seq 3'),
            'a verdict with no reason': (replay_json(verdict={'valid': 1, 'journal_equal': True}),
                                         'driver replay: not valid'),
            'a metamorphic difference': (replay_json(verdict=dict(bad, problems=[]),
                                                     metamorphic={'differences': [{}]}), 'the metamorphic check'),
            'a lower cap': (replay_json(capture=cap, journal=begin), 'driver capture: the cap 1048576'),
            'the test option at the production cap': (
                replay_json(capture={'cap': tui_path.DRIVER_CAPTURE_CAP, 'cap_option': True}, journal=option),
                'cap_option True: the cap was set by the test option'),
            'the test option, the end record without it': (
                replay_json(journal=option), 'cap_option True: the cap was set by the test option'),
            'the end record\'s option alone': (
                replay_json(capture={'cap': tui_path.DRIVER_CAPTURE_CAP, 'cap_option': True}),
                'the end record\'s cap_option True is not the begin line\'s'),
            'the proxy\'s cap': (replay_json(capture={'cap': tui_path.CAPTURE_CAP, 'cap_option': False}),
                                 'driver capture: the end record'),
        }
        for name, (replay, word) in cases.items():
            with self.subTest(case=name):
                _, problems = tui_path.read_driver(self.out(replay))
                self.assertIn(word, ' '.join(problems))
        # The write-out's own invariants are the consumer's too.
        d = self.out(replay_json())
        (d / driver_checks.PTY).write_bytes(PTY[:-1])
        self.assertIn('driver capture: driver-pty.bin', ' '.join(tui_path.read_driver(d)[1]))

    def test_s2b_r6b_read_run_is_invalid_when_either_half_is_refused(self):
        # A1.7: the bound report's halves (a forged record: the reader's own checks, after the binding's).
        good = replay_json()['driver']
        names = [{'name': n, 'sha256': '0' * 64} for half in tui_path.SEALED.values() for n in half]
        record = {'replay_sha256': '0' * 64, 'executable_sha256': '0' * 64, 'captures': names}
        bad = dict(good, verdict={'valid': False, 'problems': [], 'divergences': [], 'journal_equal': True})
        for proxy, driver, want in ((good, bad, ('driver replay: not valid',)), (bad, good, ('replay: not valid',)),
                                    (bad, bad, ('replay: not valid', 'driver replay: not valid'))):
            report = dict(proxy, schema='m4_measure.proxy_replay/1', sources=names,
                          driver=dict(driver, schema='m4_measure.driver_replay/1'))
            if proxy is good:
                begin = dict(good['journal'][0], capture_cap=tui_path.CAPTURE_CAP)
                report.update(journal=[begin], capture={'cap': tui_path.CAPTURE_CAP, 'cap_option': False})
            with mock.patch.object(tui_path, 'bound_replay', return_value=(report, record)):
                self.assertEqual(tui_path.read_run(Path('.'), 'tui-1').invalid, want)


if __name__ == '__main__':
    unittest.main()
