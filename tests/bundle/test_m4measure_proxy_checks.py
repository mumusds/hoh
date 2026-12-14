"""M4-T10 S2-B r6 phase A: the proxy's write-out invariants and terminal relations (scripts/product/m4measure/
proxy_checks.py; DC-T10S2B-OBS r6 Amendment 1 A1.2, A1.3 (c), Amendment 2 B4, B5 (b)).

A hand-built write-out (the calls with their `end` record, the two read streams) holds every A1.2 invariant; each
negative breaks one and is named. A hand-built replay journal holds B4's relations; Codex's two counterexamples of
design round 5 (R-1050: a Content-Length body capped at 1 byte, 37 of 40 bytes written while 40 are counted) and the
third relation's breach are named negatives. The real captures and journals are the Rust tests'
(crates/hoh-app/tests/m4measure_replay.rs, m4measure_tui.rs)."""
import copy, hashlib, json, shutil, sys, tempfile, unittest
from pathlib import Path
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import proxy_checks  # noqa: E402

C2H = b'GET /a HTTP/1.1\r\nHost: h\r\n\r\n'
H2C = b'HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok'


def capture():
    """One connection (c=1) on two threads' clocks: the main thread's begin, accept and stop store; the relay's
    loads, polls, its client read in two pieces, its host write, its host read, its client write."""
    recs = [
        {'k': 'line', 'jk': 'begin', 'j': 0},
        {'k': 'line', 'jk': 'accept', 'j': 1},
        {'c': 1, 'k': 'stop', 'pre': 0, 'r': False},
        {'c': 1, 'k': 'read', 's': 'c', 'len': 65536, 'r': 'n', 'n': 10, 'off': 0},
        {'c': 1, 'k': 'read', 's': 'c', 'len': 65536, 'r': 'n', 'n': len(C2H) - 10, 'off': 10},
        {'c': 1, 'k': 'write', 's': 'h', 'off': 0, 'len': len(C2H), 'r': 'n', 'n': len(C2H)},
        {'c': 1, 'k': 'read', 's': 'h', 'len': 65536, 'r': 'n', 'n': len(H2C), 'off': 0},
        {'c': 1, 'k': 'write', 's': 'c', 'off': 0, 'len': len(H2C), 'r': 'n', 'n': len(H2C)},
        {'k': 'stop_store', 'pre': 0},
        {'c': 1, 'k': 'stop', 'pre': 0, 'r': True},
    ]
    clock = {None: 100, 1: 100}
    for g, r in enumerate(recs):
        thread = r.get('c')
        clock[thread] += 10
        r['g'], r['ns'] = g, clock[thread]
        if r['k'] in ('stop', 'stop_store'):
            r['pre'] = r['ns'] - 5
    return recs


def end_record(recs, c2h=C2H, h2c=H2C):
    return {'k': 'end', 'records': len(recs), 'lines': 2, 'cap': 1 << 30, 'cap_option': False, 'overflow': False,
            'conns': [{'c': 1, 'c2h': [0, len(c2h)], 'h2c': [0, len(h2c)]}],
            'c2h': {'len': len(c2h), 'sha256': hashlib.sha256(c2h).hexdigest()},
            'h2c': {'len': len(h2c), 'sha256': hashlib.sha256(h2c).hexdigest()}, 'token': {}, 'write_out_ns': 1}


class WriteOut:
    """A write-out in a temp dir: the records (the end record from them unless given), the stream files."""

    def __init__(self, test, recs=None, end=None, c2h=C2H, h2c=H2C, raw=None):
        self.dir = Path(tempfile.mkdtemp(prefix='m4t10s2b-r6py-'))
        test.addCleanup(shutil.rmtree, self.dir)
        recs = capture() if recs is None else recs
        end = end_record(recs, c2h, h2c) if end is None else end
        lines = [json.dumps(r) for r in recs] + ([json.dumps(end)] if end is not False else [])
        (self.dir / proxy_checks.CALLS).write_bytes(raw if raw is not None else ('\n'.join(lines) + '\n').encode())
        (self.dir / 'proxy-c2h.bin').write_bytes(c2h)
        (self.dir / 'proxy-h2c.bin').write_bytes(h2c)

    def problems(self):
        return proxy_checks.primitive_problems(self.dir)


def setf_(i, **fields):
    return lambda r: r[i].update(fields)


def changed(change):
    recs = capture()
    change(recs)
    return recs


class T10S2BR6PrimitiveInvariants(unittest.TestCase):
    """A1.2 and B5 (b) on the write-out: each breach named, the valid write-out clean."""

    def test_s2b_r6_a_valid_write_out_holds_every_invariant(self):
        self.assertEqual(WriteOut(self).problems(), [])

    def assert_named(self, out, *words):
        problems = out.problems()
        self.assertTrue(problems, 'the breach was not found')
        text = ' '.join(problems)
        for w in words:
            self.assertIn(w, text)

    def test_s2b_r6_each_breach_of_the_write_out_is_named(self):
        def drop(i):
            return lambda r: r.pop(i)

        def setf(i, **fields):
            return lambda r: r[i].update(fields)

        def swap(i):
            def go(r):
                r[i], r[i + 1] = r[i + 1], r[i]
            return go
        cases = {
            'a record dropped (g not contiguous)': (changed(drop(3)), (), 'contiguous from 0'),
            'a record duplicated': (changed(lambda r: r.insert(4, dict(r[4]))), (), 'contiguous from 0'),
            'records swapped': (changed(swap(3)), (), 'contiguous from 0'),
            'a read offset with a gap': (changed(setf(4, off=11)), (), 'offset 11 is not 10'),
            'a read of more than its request': (changed(setf(3, len=5)), (), 'a read of 10 byte(s) of 5'),
            'a read of zero bytes counted as n': (changed(setf(3, n=0)), (), 'a read of 0'),
            'a thread\'s clock going back': (changed(setf(4, ns=1)), (), 'precedes its thread'),
            'a record without a clock value': (changed(setf(5, ns=None)), (), 'no clock value'),
            'a stop load before its own pre-time': (changed(setf(2, pre=10_000)), (), 'pre-time'),
            'the stop flag true before the store began (B5 b)':
                (changed(lambda r: r[9].update(r=True) or r[2].update(r=True) or r[8].update(pre=10_000)), (),
                 'before the main thread\'s store began'),
        }
        for name, (recs, _, word) in cases.items():
            with self.subTest(case=name):
                self.assert_named(WriteOut(self, recs=recs, end=end_record(capture())), word)

    def test_s2b_r6_fix1_r1205_a_pre_time_outside_its_threads_clock_is_named(self):
        # R-1205 (Codex's crosscheck.log): per thread, previous_ns <= pre <= ns for the stop store and every stop
        # load. capture(): the main thread's records g=0 (ns 110), 1 (120), 8 (the store, ns 130, pre 125); the
        # relay's g=2 (the first load, ns 110), ..., 7 (ns 160), 9 (the last load, ns 170, pre 165).
        cases = {
            'the store\'s pre-time after its own stamp (Codex store_pre_after_post)': changed(setf_(8, pre=131)),
            'the store\'s pre-time before its thread\'s previous record': changed(setf_(8, pre=119)),
            'a load\'s pre-time before its thread\'s previous record (Codex load_pre_before_previous)':
                changed(setf_(9, pre=1)),
        }
        for name, recs in cases.items():
            with self.subTest(case=name):
                self.assert_named(WriteOut(self, recs=recs, end=end_record(capture())),
                                  "between its thread's previous clock value and its own")
        self.assertEqual(WriteOut(self, recs=changed(setf_(8, pre=120)), end=end_record(capture())).problems(), [])
        self.assertEqual(WriteOut(self, recs=changed(setf_(9, pre=160)), end=end_record(capture())).problems(), [])

    def test_s2b_r6_a_stream_that_is_not_its_reads_is_named(self):
        cases = {
            'a stream byte changed': (dict(c2h=C2H[:-1] + b'X'), 'length or sha256'),
            'a stream truncated': (dict(c2h=C2H[:-1]), 'length or sha256'),
            'a stream longer than its reads': (dict(c2h=C2H + b'x', end=end_record(capture(), C2H + b'x')),
                                               'its reads appended'),
        }
        for name, (kw, word) in cases.items():
            with self.subTest(case=name):
                end = kw.pop('end', end_record(capture()))
                self.assert_named(WriteOut(self, end=end, **kw), word)

    def test_s2b_r6_an_end_record_that_does_not_account_is_named(self):
        recs = capture()
        gap = end_record(recs)
        gap['conns'][0]['h2c'] = [1, len(H2C)]
        missing = end_record(recs)
        missing['conns'] = []
        cases = {
            'no end record (the write-out did not finish)': (dict(end=False), 'no end record'),
            'a record after the end record': (dict(raw=('\n'.join(
                [json.dumps(r) for r in recs] + [json.dumps(end_record(recs)), json.dumps(recs[0])]) + '\n').encode()),
                'after the end record'),
            'a stream not where the previous one ended': (dict(end=gap), 'not where the previous one ended'),
            'reads of a connection the end record does not list': (dict(end=missing), 'without a stream'),
            'a line that is not JSON': (dict(raw=b'{"g":0\n'), 'not JSON'),
        }
        for name, (kw, word) in cases.items():
            with self.subTest(case=name):
                self.assert_named(WriteOut(self, **kw), word)


def journal():
    """A replay journal of one connection: a Content-Length page (40 bytes in one body line, its head 60), a HEAD
    (exempt: no body),
    a chunked stream left open at the relay's end (its 70 wire bytes unfinished), 5 stray host bytes; the client's
    three request heads (30 + 31 + 29 bytes) and 7 bytes of a request line not finished."""
    return [
        {'seq': 0, 'kind': 'begin'}, {'seq': 1, 'kind': 'accept'},
        {'seq': 2, 'kind': 'request', 'of': 1}, {'seq': 3, 'kind': 'request_head', 'of': 2, 'length': 30},
        {'seq': 4, 'kind': 'response', 'of': 2, 'framing': 'length', 'declared_len': 40},
        {'seq': 5, 'kind': 'body', 'of': 4, 'offset': 40},
        {'seq': 6, 'kind': 'body_end', 'of': 4, 'wire_bytes': 100, 'decoded_bytes': 40},
        {'seq': 7, 'kind': 'request', 'of': 1}, {'seq': 8, 'kind': 'request_head', 'of': 7, 'length': 31},
        {'seq': 9, 'kind': 'response', 'of': 7, 'framing': 'none', 'declared_len': None},
        {'seq': 10, 'kind': 'body_end', 'of': 9, 'wire_bytes': 45, 'decoded_bytes': 0},
        {'seq': 11, 'kind': 'request', 'of': 1}, {'seq': 12, 'kind': 'request_head', 'of': 11, 'length': 29},
        {'seq': 13, 'kind': 'response', 'of': 11, 'framing': 'chunked', 'declared_len': None},
        {'seq': 14, 'kind': 'stray', 'of': 1, 'side': 'host', 'bytes': 5},
        {'seq': 15, 'kind': 'relay_end', 'of': 1, 'client_read': 97, 'host_written': 97, 'host_read': 220,
         'client_written': 220, 'unfinished_response': 70, 'unfinished_request': 7},
    ]


def edit(lines, seq, **fields):
    lines = copy.deepcopy(lines)
    lines[seq].update(fields)
    return lines


class T10S2BR6Relations(unittest.TestCase):
    """B4 (A1.3 (c)): (i) a length-framed body that ended by its body decoded its declared length; (ii) the client's
    written bytes are the ended responses' wire bytes, the unfinished response's and the stray host bytes; (iii) the
    client's read bytes are the request heads' lengths and the unfinished request's."""

    def test_s2b_r6_the_relations_hold_on_a_valid_journal(self):
        self.assertEqual(proxy_checks.relation_problems(journal()), [])

    def test_s2b_r6_codex_counterexample_a_body_capped_at_one_byte_breaks_relation_i(self):
        # R-1050: a Length parser that stops after one byte of a Content-Length 40 body still ends the response; its
        # decoded bytes are 1. (ii) alone holds if the wire count was capped the same way; (i) refuses it.
        bad = edit(edit(journal(), 5, offset=1), 6, decoded_bytes=1)
        problems = proxy_checks.relation_problems(bad)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn('B4 i', problems[0])
        self.assertIn('line 6', problems[0])

    def test_s2b_r6_codex_counterexample_37_of_40_bytes_written_breaks_relation_ii(self):
        # R-1050: the client accepted 37 of the body's 40 bytes, but a parser counting the offered bytes reports the
        # whole body; the Env's own sum of accepted writes (client_written) is 3 short of the wire bytes counted.
        bad = edit(journal(), 15, client_written=217, host_read=217)
        problems = proxy_checks.relation_problems(bad)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn('B4 ii', problems[0])

    def test_s2b_r6_a_client_read_not_in_request_heads_breaks_relation_iii(self):
        problems = proxy_checks.relation_problems(edit(journal(), 15, client_read=98))
        self.assertEqual(len(problems), 1, problems)
        self.assertIn('B4 iii', problems[0])

    def test_s2b_r6_the_exemptions_are_the_bodiless_framings(self):
        # A HEAD, a 204, a 304 (framing none) decode nothing whatever their Content-Length; a chunked or close body
        # has no declared length: (i) does not apply. A length body still open at the end is unfinished, not (i).
        self.assertEqual(proxy_checks.relation_problems(edit(journal(), 9, declared_len=500)), [])
        self.assertEqual(proxy_checks.relation_problems(edit(journal(), 13, framing='close')), [])
        self.assertEqual(proxy_checks.relation_problems(edit(journal(), 13, framing='length', declared_len=1000)),
                         [])

    def test_s2b_r6_fix1_r1200_relation_iv_the_last_body_offset_is_the_decoded_bytes(self):
        # R-1200 (Codex's probe2.jsonl, ended_extra_body): a body line of 300000 after the response's real 40 bytes,
        # its body_end still decoded_bytes 40: (iv) an ended response's last body offset is its decoded bytes. The
        # other relations hold (no wire byte moved), so (iv) alone names it.
        lines = journal()
        bad = lines[:6] + [{'seq': 99, 'kind': 'body', 'of': 4, 'offset': 300000}] + lines[6:]
        problems = proxy_checks.relation_problems(bad)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn('B4 iv', problems[0])
        none = [x for x in lines if x['kind'] != 'body']
        self.assertIn('B4 iv', ' '.join(proxy_checks.relation_problems(none)))
        self.assertEqual(proxy_checks.relation_problems(lines), [])

    def test_s2b_r6_missing_facts_are_named(self):
        bad = copy.deepcopy(journal())
        del bad[6]['wire_bytes']
        problems = proxy_checks.relation_problems(bad)
        self.assertTrue(any('facts are missing' in p for p in problems), problems)
        self.assertEqual(proxy_checks.relation_problems([None]), ['a journal line is not an object'])


if __name__ == '__main__':
    unittest.main()
