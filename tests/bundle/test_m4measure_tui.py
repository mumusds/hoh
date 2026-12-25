"""M4-T10 S2-A: the VmRSS sampler (scripts/product/m4measure/rss_poll.py) and the TUI round's pure evaluators
(tui_judge.py) with the m4/tui/record.json shape (plan P2, P2-L, P3, P5, P11; lead rulings Q5, Q6, Q11, R-106).

T10S2RssPoll runs the sampler on processes these tests start (python sleepers), or in-process on a /proc tree of its own
with a clock of its own. T10S2TuiJudge feeds synthetic facts. Nothing here is measurement evidence, and no test name
carries a TEST id: S2-A closes no AC (derive.REQUIRED keeps TEST-015-05 and TEST-064-02 release None)."""
import copy, hashlib, inspect, json, os, shutil, signal, subprocess, sys, tempfile, time, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import collect, derive, judge, rss_poll, tui_judge  # noqa: E402

SAMPLER = PKG / 'rss_poll.py'
MS = 1_000_000
S = 1_000_000_000
I = judge.RSS_INTERVAL_NS


def tmpdir(test):
    path = Path(tempfile.mkdtemp(prefix='t10s2-'))
    test.addCleanup(shutil.rmtree, path, True)
    return path


def stat_fields(pid):
    with open(f'/proc/{pid}/stat', 'rb') as f:
        stat = f.read()
    return stat[stat.rindex(b')') + 1:].split()


def start_time(pid):
    return int(stat_fields(pid)[19])


def status_kib(pid, key):
    for line in Path(f'/proc/{pid}/status').read_bytes().decode('utf-8', 'backslashreplace').splitlines():
        if line.startswith(key + ':'):
            return int(line.split()[1])
    raise AssertionError(f'{key} missing for {pid}')


def ended(pid, start):
    """The process `pid` that started at `start` ended: gone, a zombie, or its pid is another process's."""
    try:
        fields = stat_fields(pid)
    except OSError:
        return True
    return fields[0] in (b'Z', b'X') or int(fields[19]) != start


def wait_until_ended(pid, start, timeout=5):
    """Wait until `ended`. The value returned is the loop's own result: a pid that moves
    Z -> X is not read a second time (FLAKE-77)."""
    began = time.monotonic()
    while time.monotonic() - began < timeout:
        if ended(pid, start):
            return True
        time.sleep(0.002)
    return False


def jsonl(path):
    return [json.loads(line) for line in Path(path).read_text().splitlines() if line.strip()]


SLEEPER = 'import sys,time\nsys.stdout.write("up\\n");sys.stdout.flush()\ntime.sleep(60)\n'
# 96 MiB written (resident), then freed: VmHWM stays far above VmRSS.
PEAK = 'import sys,time\nb=b"x"*(96<<20)\ndel b\nsys.stdout.write("up\\n");sys.stdout.flush()\ntime.sleep(60)\n'
# A helper that starts one sampler naming itself the starter (rss_poll.py's last argument), writes its pid, then waits
# to be killed (as T10S1's poller test).
STARTER = ('import json,os,subprocess,sys,time\n'
           'py,sampler,host,tui,ticks,facts,ready,child=sys.argv[1:9]\n'
           'p=subprocess.Popen([py,"-I",sampler,host,tui,ticks,facts,ready,str(os.getpid())],'
           'stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)\n'
           'open(child,"w").write(json.dumps({"pid":p.pid}))\n'
           'time.sleep(120)\n')


class FakeClock:
    """CLOCK_MONOTONIC in ns that advances by `cost` at every read; sleep(s) advances it by s."""
    def __init__(self, cost=0):
        self.now, self.cost = 7 * S, cost

    def clock(self):
        t = self.now
        self.now += self.cost
        return t

    def sleep(self, seconds):
        self.now += round(seconds * 1e9)


def fake_proc(root, pid, start, rss, state='S'):
    d = Path(root) / str(pid)
    d.mkdir(exist_ok=True)
    # A command name with ')' and a space: field 22 is counted from the last ')'.
    (d / 'stat').write_text(f'{pid} (x) y) {state} ' + ' '.join(['1'] * 18) + f' {start} 0 0\n')
    vm = '' if rss is None else f'VmHWM:\t{rss * 4} kB\nVmRSS:\t{rss} kB\n'
    (d / 'status').write_text(f'Name:\tfake\nState:\t{state}\n{vm}Threads:\t1\n')


class T10S2RssPoll(unittest.TestCase):
    """rss_poll.py (plan P2): VmRSS of the host and the TUI with their stat start time each tick, on an absolute 100 ms
    schedule, a new identity per reused pid, a gone process recorded and not raised, ended with its starter."""

    def standin(self, code=SLEEPER):
        p = subprocess.Popen([sys.executable, '-I', '-c', code], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL)
        self.addCleanup(lambda: (p.poll() is None and p.kill(), p.wait(10), p.stdout.close()))
        self.assertEqual(p.stdout.readline(), b'up\n')
        return p

    def sampler(self, host, tui, starter=None):
        work = tmpdir(self)
        ticks, facts, ready = work / 'ticks.jsonl', work / 'facts.json', work / 'ready.json'
        proc = subprocess.Popen([sys.executable, '-I', str(SAMPLER), str(host), str(tui), str(ticks), str(facts), str(ready),
                                 str(os.getpid() if starter is None else starter)],
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        self.addCleanup(lambda: (proc.poll() is None and proc.kill(), proc.wait(10), proc.stderr.close()))
        return proc, ticks, facts, ready

    def wait_ready(self, proc, ready, bound=10):
        end = time.monotonic() + bound
        while not ready.exists() and proc.poll() is None and time.monotonic() < end:
            time.sleep(0.005)
        if not ready.exists():
            proc.kill()
            self.fail(f'the sampler reported no first tick (exit {proc.wait(10)}): {proc.stderr.read().decode()[-2000:]}')

    def stop(self, proc):
        proc.send_signal(signal.SIGTERM)
        self.assertEqual(proc.wait(10), 0, proc.stderr.read().decode()[-2000:])

    def test_s2_rss_poll_constants_are_the_judges(self):
        self.assertEqual((rss_poll.RSS_INTERVAL_NS, rss_poll.RSS_SOURCE, rss_poll.ROLES),
                         (judge.RSS_INTERVAL_NS, judge.RSS_SOURCE, judge.RSS_ROLES))

    def test_s2_rss_poll_reads_vmrss_of_both_identities(self):
        host, tui = self.standin(PEAK), self.standin()
        hwm, rss = status_kib(host.pid, 'VmHWM'), status_kib(host.pid, 'VmRSS')
        self.assertGreater(hwm - rss, 64 * 1024, 'precondition: the stand-in peak is far above its RSS')
        proc, ticks, facts, ready = self.sampler(host.pid, tui.pid)
        self.wait_ready(proc, ready)
        time.sleep(0.35)
        self.stop(proc)
        rows, got = jsonl(ticks), json.loads(facts.read_text())
        self.assertGreaterEqual(len(rows), 2, rows)
        for row in rows:
            self.assertEqual(set(row), {'t_mono_ns', 'slot', 'source', 'host', 'tui'}, row)
            self.assertEqual(row['source'], judge.RSS_SOURCE)
            for role, p in (('host', host), ('tui', tui)):
                self.assertEqual(set(row[role]), {'pid', 'start_time', 'vm_rss_kib'}, row)
                self.assertEqual((row[role]['pid'], row[role]['start_time']), (p.pid, start_time(p.pid)), row)
                self.assertGreater(row[role]['vm_rss_kib'], 0, row)
            # VmRSS, not the peak (VmHWM) nor anything else: near the RSS the test reads, far below the peak.
            self.assertLess(row['host']['vm_rss_kib'], hwm - 64 * 1024, row)
            self.assertLess(abs(row['host']['vm_rss_kib'] - status_kib(host.pid, 'VmRSS')), 32 * 1024, row)
        self.assertEqual((got['ended_by'], got['errors'], got['ticks'], got['source']), ('stop', [], len(rows), judge.RSS_SOURCE))
        clock = {'boot_id': Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
                 'time_ns': os.readlink('/proc/self/ns/time')}
        self.assertEqual(got['clock'], clock)
        for role, p in (('host', host), ('tui', tui)):
            (only,) = got['roles'][role]['identities']
            self.assertEqual((only['pid'], only['start_time'], only['ticks']), (p.pid, start_time(p.pid), len(rows)))
        # judge.rss_bounds reads the sampler's ticks as its own once a phase is added: too short a span, nothing else.
        self.assertEqual(judge.rss_bounds([dict(r, phase='idle') for r in rows])['reason'], 'RSS_COVERAGE')

    def test_s2_rss_poll_keeps_an_absolute_schedule(self):
        # Every read costs 30 ms of the sampler's clock; slot 5's emit is delayed 350 ms. An absolute schedule keeps
        # each tick one read after t0 + k x 100 ms, skips the slots it missed (6, 7, 8) instead of a burst, and is back
        # on the grid at once; sleep(interval) after each read drifts by every read's cost.
        fake, rows = FakeClock(30 * MS), []
        s = rss_poll.Sampler(os.getpid(), os.getpid(), clock=fake.clock, sleep=fake.sleep)

        def emit(row):
            rows.append(row)
            if row['slot'] == 5:
                fake.now += 350 * MS
        s.run(emit, lambda: len(rows) >= 12)
        slots = [r['slot'] for r in rows]
        self.assertEqual(slots, [0, 1, 2, 3, 4, 5, 9, 10, 11, 12, 13, 14])
        late = {r['slot']: r['t_mono_ns'] - (s.t0 + r['slot'] * I) for r in rows}
        self.assertEqual({k: v for k, v in late.items() if k != 9}, {k: 30 * MS for k in slots if k != 9}, late)
        self.assertEqual(late[9], 40 * MS)
        f = s.facts()
        self.assertEqual((f['ticks'], f['skipped_slots'], f['max_late_ns'], f['t0_mono_ns']), (12, 3, 40 * MS, s.t0))
        self.assertEqual(f['largest_gap_ns'], late[9] + 9 * I - (late[5] + 5 * I))

    def test_s2_rss_poll_records_a_restarted_pid_as_a_new_identity(self):
        root, fake, rows = tmpdir(self), FakeClock(), []
        fake_proc(root, 4242, 111, 1000)
        fake_proc(root, 4343, 222, 2000)

        def emit(row):
            rows.append(row)
            if len(rows) == 2:
                fake_proc(root, 4343, 333, 3000)   # the TUI's pid now names another process
        s = rss_poll.Sampler(4242, 4343, proc_root=str(root), clock=fake.clock, sleep=fake.sleep)
        s.run(emit, lambda: len(rows) >= 4)
        self.assertEqual([r['tui'] for r in rows], [{'pid': 4343, 'start_time': 222, 'vm_rss_kib': 2000}] * 2
                         + [{'pid': 4343, 'start_time': 333, 'vm_rss_kib': 3000}] * 2)
        self.assertEqual([r['host'] for r in rows], [{'pid': 4242, 'start_time': 111, 'vm_rss_kib': 1000}] * 4)
        roles = s.facts()['roles']
        self.assertEqual([(i['pid'], i['start_time'], i['ticks'], i['first_ns'], i['last_ns']) for i in roles['tui']['identities']],
                         [(4343, 222, 2, rows[0]['t_mono_ns'], rows[1]['t_mono_ns']),
                          (4343, 333, 2, rows[2]['t_mono_ns'], rows[3]['t_mono_ns'])])
        self.assertEqual([(i['pid'], i['start_time'], i['ticks']) for i in roles['host']['identities']], [(4242, 111, 4)])
        # Tick 3 sees the new TUI: its identity is not the round's, which tui_judge.rss_phase_ticks fails.
        self.assertEqual(s.errors, [])

    def test_s2_rss_poll_reads_stat_and_status_through_one_dir_fd(self):
        # S2A-R-201, kills NEW4 (status opened by path): between the stat read and the status read the path /proc/<pid>
        # comes to name another process (the directory renamed away, a new one made in its place). Read through the one
        # descriptor of the directory, the status is still the first process's, never the newcomer's.
        root = tmpdir(self)
        fake_proc(root, 4242, 111, 1000)
        real = rss_poll._read_at

        def swap_after_stat(directory, name):
            data = real(directory, name)
            if name == 'stat':
                os.rename(root / '4242', root / 'ended-4242')
                fake_proc(root, 4242, 222, 3000)
            return data
        with mock.patch.object(rss_poll, '_read_at', swap_after_stat):
            got = rss_poll.read(4242, str(root))
        self.assertEqual(got, {'pid': 4242, 'start_time': 111, 'vm_rss_kib': 1000})
        self.assertEqual(rss_poll.read(4242, str(root)), {'pid': 4242, 'start_time': 222, 'vm_rss_kib': 3000})

    def test_s2_rss_poll_flushes_each_tick_before_it_is_stopped(self):
        # S2A-R-202, kills NEW1 (no flush per tick): once ready.json exists, and before any SIGTERM, ticks.jsonl holds
        # the first tick as one complete line while the sampler still runs (an exit's flush did not write it), so a
        # sampler that is killed keeps every tick it reported.
        host, tui = self.standin(), self.standin()
        proc, ticks, facts, ready = self.sampler(host.pid, tui.pid)
        self.wait_ready(proc, ready)
        text = ticks.read_text()
        self.assertIsNone(proc.poll(), 'the sampler ended before its first tick was read')
        self.assertIn('\n', text, repr(text[-200:]))
        first = json.loads(text.split('\n', 1)[0])
        self.assertEqual(first['t_mono_ns'], json.loads(ready.read_text())['first_ns'])
        self.assertEqual(set(first), {'t_mono_ns', 'slot', 'source', 'host', 'tui'}, first)
        self.stop(proc)

    def end_sampler(self, pid, start, facts):
        """Cleanup of a sampler this test's helper started: by its read identity and its own command line (the facts
        path of this test's directory), never by a name."""
        def end():
            if ended(pid, start):
                return
            try:
                cmdline = Path(f'/proc/{pid}/cmdline').read_bytes()
            except OSError:
                return
            if str(facts).encode() not in cmdline:
                return
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                return  # it ended after the checks above (FLK5152-R-101)
            stop = time.monotonic() + 10
            while not ended(pid, start) and time.monotonic() < stop:
                time.sleep(0.005)
        self.addCleanup(end)

    def test_s2_rss_poll_says_how_long_its_ticks_are_and_their_digest(self):
        """DC-T10S2C J6: over exactly the bytes in the file, each line in the one form `line` gives a value."""
        host, tui = self.standin(), self.standin()
        proc, ticks, facts, ready = self.sampler(host.pid, tui.pid)
        self.wait_ready(proc, ready)
        time.sleep(0.35)
        self.stop(proc)
        raw, got = ticks.read_bytes(), json.loads(facts.read_text())
        self.assertEqual((got['ticks_bytes'], got['ticks_sha256']), (len(raw), hashlib.sha256(raw).hexdigest()))
        self.assertGreater(got['ticks'], 1)
        self.assertEqual(raw, b''.join(rss_poll.line(row) for row in jsonl(ticks)))
        self.assertEqual(facts.read_bytes(), rss_poll.line(got))

    def test_s2_rss_poll_ends_with_its_starter(self):
        host, tui = self.standin(), self.standin()
        work = tmpdir(self)
        ticks, facts, ready, child = work / 'ticks.jsonl', work / 'facts.json', work / 'ready.json', work / 'child.json'
        starter = subprocess.Popen([sys.executable, '-I', '-c', STARTER, sys.executable, str(SAMPLER), str(host.pid),
                                    str(tui.pid), str(ticks), str(facts), str(ready), str(child)],
                                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.addCleanup(lambda: (starter.poll() is None and starter.kill(), starter.wait(10)))
        end = time.monotonic() + 10
        while not (ready.exists() and child.exists()) and time.monotonic() < end:
            time.sleep(0.005)
        self.assertTrue(ready.exists(), 'the sampler reported no first tick')
        pid = json.loads(child.read_text())['pid']
        start = start_time(pid)
        self.end_sampler(pid, start, facts)
        self.assertEqual(json.loads(ready.read_text())['pid'], pid)
        starter.kill()
        starter.wait(10)
        self.assertTrue(wait_until_ended(pid, start), f'the sampler {pid} outlived its starter')
        got = json.loads(facts.read_text())
        self.assertEqual((got['ended_by'], got['errors']), ('starter ended', []), got)
        self.assertGreaterEqual(got['ticks'], 1)
        self.assertEqual(len(jsonl(ticks)), got['ticks'])

    def test_flake77_ended_accepts_exit_dead_and_does_not_reread(self):
        """FLAKE-77: `ended` accepts X as rss_poll.py does, and the wait returns the loop's result
        (one stat read). The loop's only read sees X: without X a second read is needed, and a
        second read after the loop must not happen."""

        def frame(state, start=7):
            # The 20 fields of /proc/<pid>/stat after ") ": state, ..., starttime (index 19).
            fields = [b'0'] * 20
            fields[0], fields[19] = state, str(start).encode()
            return fields

        frames = [frame(b'X'), frame(b'Z')]
        calls = {'n': 0}

        def fake(_pid):
            i = calls['n']
            calls['n'] = i + 1
            if i >= len(frames):
                raise AssertionError(f'stat_fields called {calls["n"]} times')
            return frames[i]

        with mock.patch(f'{__name__}.stat_fields', side_effect=fake):
            ok = wait_until_ended(123, 7)
        self.assertEqual(
            (ok, calls['n']),
            (True, 1),
            'ended() must accept X and the wait must return the loop result without a second read',
        )
        # The contract of `ended`, one frame each, by hand: gone (Z, X) or another process's pid is ended;
        # a live process of the same start is not.
        table = [(frame(b'X'), True), (frame(b'Z'), True), (frame(b'S'), False), (frame(b'S', 8), True)]
        for fields, ended_expected in table:
            with self.subTest(state=fields[0], start=fields[19]):
                with mock.patch(f'{__name__}.stat_fields', return_value=fields):
                    self.assertIs(ended(123, 7), ended_expected)
        with mock.patch(f'{__name__}.stat_fields', side_effect=FileNotFoundError('gone')):
            self.assertIs(ended(123, 7), True)

    def test_s2_rss_poll_whose_starter_is_already_gone_samples_not(self):
        host, tui = self.standin(), self.standin()
        proc, ticks, facts, ready = self.sampler(host.pid, tui.pid, starter=1)
        self.assertEqual(proc.wait(10), 0, proc.stderr.read().decode()[-2000:])
        self.assertFalse(ready.exists())
        got = json.loads(facts.read_text())
        self.assertEqual((got['ticks'], got['first_ns'], got['ended_by']), (0, None, 'starter ended'), got)
        self.assertEqual(jsonl(ticks), [])

    def test_s2_rss_poll_a_gone_process_is_recorded_not_raised(self):
        host, tui = self.standin(), self.standin()
        tui_start = start_time(tui.pid)
        proc, ticks, facts, ready = self.sampler(host.pid, tui.pid)
        self.wait_ready(proc, ready)
        tui.kill()   # not reaped yet: a zombie
        end = time.monotonic() + 5
        while stat_fields(tui.pid)[0] != b'Z' and time.monotonic() < end:
            time.sleep(0.005)
        time.sleep(0.35)
        tui.wait(10)   # reaped: no /proc/<pid>
        time.sleep(0.35)
        self.stop(proc)
        rows, got = jsonl(ticks), json.loads(facts.read_text())
        kinds = [r['tui'].get('gone') for r in rows]
        self.assertIn('zombie', kinds, rows)
        self.assertIn('absent', kinds, rows)
        # In order: alive, exiting (its memory already released before it is a zombie: 'no VmRSS'), zombie, reaped.
        order = {None: 0, 'no VmRSS': 1, 'zombie': 2, 'absent': 3}
        self.assertEqual(kinds, sorted(kinds, key=order.__getitem__), kinds)
        self.assertEqual([r['tui'] for r in rows if r['tui'].get('gone') == 'zombie'][0],
                         {'pid': tui.pid, 'start_time': tui_start, 'vm_rss_kib': None, 'gone': 'zombie'})
        self.assertEqual([r['tui'] for r in rows if r['tui'].get('gone') == 'absent'][0],
                         {'pid': tui.pid, 'start_time': None, 'vm_rss_kib': None, 'gone': 'absent'})
        self.assertTrue(all(r['host'].get('gone') is None and r['host']['vm_rss_kib'] > 0 for r in rows), rows)
        self.assertEqual((got['errors'], got['ended_by']), ([], 'stop'))
        self.assertEqual(got['roles']['tui']['gone']['ticks'], sum(k is not None for k in kinds))
        self.assertEqual(got['roles']['host']['gone']['ticks'], 0)


# -- synthetic facts for the evaluators ------------------------------------------------------------------------------
# The protocol's literal values, written out here and never read from tui_judge: a fixture built from the production
# constant moves with it (S2A-R-108, R-110). Plan P4: M4T10-FIRST-<nonce>; CR-028 l.96: 256 KiB a body page, limit
# 1-500, 1000 descriptors, 4 MiB of bodies; m4/tui/record.json's keys (docs/m4-fixture-verification.md).
MARKER_PREFIX = 'M4T10-'
PAGE_BYTES = 262144
PAGE_LIMIT = 500
DESCRIPTORS = 1000
BODY_BYTES = 4194304
CLAUSES = ('input', 'event', 'keys', 'windows', 'start_identity', 'rss', 'markers', 'anchors', 'cache', 'slow')
RECORD_KEYS = ('gate', 'mode', 'clauses', 'detach', 'identities', 'clocks', 'seconds', 'failures')
# DC-T10S2A-CLOCKS D1, D3, written out: the round's clock sources (the driver, the counting proxy, the lock poller; the
# load agent too when the round declares one) and the roles m4/tui/record.json declares.
ROUND_SOURCES = ('driver', 'proxy', 'lock_poller')
RECORD_IDENTITIES = ('timer', 'renderer', 'host', 'agent')
VIEWS = ('workspace', 'focus')
MARKERS = ('first', 'middle', 'last')

CLOCK = {'boot_id': '5b1c-boot', 'time_ns': 'time:[4026531834]'}
HOST = {'pid': 100, 'start_time': 5000}
TUI = {'pid': 200, 'start_time': 6000}
TIMER = {'pid': 300, 'start_time': 7000}
AGENT = {'pid': 400, 'start_time': 8000}
WINDOWS = [{'phase': 'active', 'start_mono_ns': 10 * S, 'end_mono_ns': 70 * S},
           {'phase': 'idle', 'start_mono_ns': 80 * S, 'end_mono_ns': 90 * S}]
NONCE = 'n7f3a9'


def tick(t, host=HOST, tui=TUI, rss=(50_000, 40_000)):
    return {'t_mono_ns': t, 'slot': t // I, 'source': judge.RSS_SOURCE, 'host': dict(host, vm_rss_kib=rss[0]),
            'tui': dict(tui, vm_rss_kib=rss[1])}


def ticks(first=5 * S, last=95 * S):
    return [tick(t) for t in range(first, last + 1, I)]


def literal_marker(marker, nonce=NONCE):
    return f'{MARKER_PREFIX}{marker.upper()}-{nonce}'


def reach(marker, view, via, action=1 * S, frame=1 * S + 50 * MS, text=None):
    return {'marker': marker, 'view': view, 'via': via, 'action_mono_ns': action, 'frame_mono_ns': frame, 'row': 3,
            'text': literal_marker(marker) if text is None else text}


def missed_search(marker, view, action=1 * S):
    """A search for the producer's marker that ended without a hit: no frame, row or text."""
    return {'marker': marker, 'view': view, 'via': 'search', 'action_mono_ns': action, 'frame_mono_ns': None, 'row': None,
            'text': None}


def reaches():
    out = [reach(m, v, 'search') for m in MARKERS for v in VIEWS]
    return out + [reach(m, v, 'page') for m in ('first', 'last') for v in VIEWS]


def anchor(row=4, text='12:01 developer: block A', block='blk-1', offset=80):
    """An anchor (block id, grapheme offset) with the text at that offset; the screen row is a diagnostic (CR-028 l.94,
    docs/07 §8, block_action.rs Anchor)."""
    return {'row': row, 'text': text, 'block': block, 'grapheme_offset': offset}


def anchors():
    return {'round_trips': [{'view': v, 'before': anchor(), 'after': anchor()} for v in VIEWS],
            'edits': [{'before': anchor(0), 'after': anchor(0), 'events_drawn': 3}]}


def page(kind, start, end, headers=None, **extra):
    r = {'kind': kind, 'start_mono_ns': start, 'headers_mono_ns': start + 1 * MS if headers is None else headers,
         'end_mono_ns': end, 'bytes': 1000}
    if kind == 'body':
        r['range'] = [0, 999]
    if kind == 'descriptors':
        r.update(limit=100, items=100)
    r.update(extra)
    return r


def cache(requests=None, frames=None, attach=None):
    base = [page('run', 0, 5 * MS), page('descriptors', 6 * MS, 20 * MS), page('body', 21 * MS, 40 * MS),
            page('body', 30 * MS, 50 * MS)]
    return {'requests': base if requests is None else requests,
            'attach': {'start_mono_ns': 0, 'stable_mono_ns': 60 * MS, 'head_seq': 1000} if attach is None else attach,
            'sse_frames': [{'seq': 1001, 'body_bytes': 500}, {'seq': 999, 'body_bytes': 0}] if frames is None else frames}


def command(name, command_id):
    return {'name': name, 'command_id': command_id}


LOCK_HOST, LOCK_FILE = 4000, '00:25:131843411'
PARTS = list(range(101, 501))                     # the seqs of the block's parts


def lock_text(pid=LOCK_HOST, kind='WRITE', file=LOCK_FILE, start=120, end=120, waits=False):
    """A line of /proc/locks without its running number (fs/locks.c lock_get_status)."""
    return f'{"-> " if waits else ""}POSIX  ADVISORY  {kind} {pid} {file} {start} {end}'


def detach_sample(k=0, enter=None, took=4 * MS, restore=MS, commands=()):
    """One of the eight (S3-A R4): its own TUI, the Enter on the menu's choice, the TUI's own end and the screen's, and the
    Run's watermark read before its turn and after its end (ten parts of the block between them). `lock_rows` gives it `poll`."""
    enter = (10 + k) * S if enter is None else enter
    end = enter + max(took, restore)
    return {'id': f'detach-{k}', 'tui': {'pid': 1000 + k, 'start_time': 10_000 + k}, 'choice': '脱离', 'poll': None,
            'enter_mono_ns': enter, 'entered_mono_ns': enter + 10_000, 'exit_mono_ns': enter + took,
            'restore_mono_ns': enter + restore, 'exit': 0, 'signal': None, 'commands': list(commands),
            'before': {'start_mono_ns': enter - 300 * MS, 'end_mono_ns': enter - 299 * MS, 'watermark': 110 + 20 * k},
            'after': {'start_mono_ns': end + MS, 'end_mono_ns': end + 2 * MS, 'watermark': 120 + 20 * k}}


def detach_samples(n=8):
    return [detach_sample(k) for k in range(n)]


HOLD = (-4 * MS, 2 * MS)      # the lock held from 4 ms before the Enter until 2 ms after it


def lock_rows(samples, holds=None, text=None, step=500_000, without=lambda k, at: False):
    """lock_poll.py's journal of these samples, whose `poll` it sets: a poll every `step` from 6 ms before each Enter to 6 ms
    after it, 20 us long; the lock held in each sample's `holds` (HOLD, from the Enter; None: never) by the owner `text`
    says; each TUI armed 5 ms before its Enter. `without(k, at)`: a poll that was not made."""
    holds, text = holds or {}, text or {}
    rows, sets, polls, waiting = [], {}, [], []
    times = {}
    for k, s in enumerate(samples):
        for j in range(-12, 13):
            if not without(k, j * step):
                times.setdefault(s['enter_mono_ns'] + j * step, k)
    armed, since = set(), None
    for a in sorted(times):
        owner = None
        for k, s in enumerate(samples):
            hold, at = holds.get(k, HOLD), a - s['enter_mono_ns']
            if hold is not None and hold[0] <= at and at + 20_000 <= hold[1]:
                owner = text.get(k, lock_text())
        held = () if owner is None else (owner,)
        if held not in sets:
            sets[held] = len(sets)
            rows.append({'set': sets[held], 'locks': list(held)})
        n = len(polls)
        polls.append(a)
        rows.append([a, a + 20_000, sets[held]])
        for k, s in enumerate(samples):
            if k not in armed and -6 * MS <= a - s['enter_mono_ns'] and a - s['enter_mono_ns'] >= -5 * MS:
                armed.add(k)
                waiting.append(k)
        since = None if not held else a if since is None else since
        if waiting and since is not None and a - since >= 3 * MS:
            k = waiting.pop(0)
            tui = samples[k]['tui']['pid']
            rows += [{'arm': tui, 'mono_ns': a + 21_000},
                     {'edge': tui, 'poll': n, 'mono_ns': a + 22_000, 'said_mono_ns': a + 23_000}]
            samples[k]['poll'] = n
    return {'host': LOCK_HOST, 'file': LOCK_FILE, 'rows': rows}


DETACH_CLOCKS = {'driver': CLOCK, 'lock_poller': CLOCK, 'proxy': CLOCK}   # every source of a round without a load agent
AGENT_CLOCKS = dict(DETACH_CLOCKS, agent=dict(CLOCK))                      # every source of a round with one
OTHER_NS = dict(CLOCK, time_ns='time:[4026532999]')                         # the same boot, another time namespace


def starts(kind, reader, n=3):
    return [{'kind': kind, 'id': f'80x24/{k}', 'start_reader': reader} for k in range(n)]


READERS = {'timer': TIMER, 'renderer': TUI, 'agent': AGENT}   # a round that declares a load agent
NO_AGENT = {'timer': TIMER, 'renderer': TUI}                  # a round that declares none


def detach_clause(samples, clocks=DETACH_CLOCKS, readers=NO_AGENT, *, parts=PARTS, **locks):
    """tui_judge.detach_clause on `samples` with the poller's journal of them (of eight others when there is none)."""
    held = [s for s in samples if isinstance(s.get('tui'), dict) and s['tui'].get('pid')] or detach_samples()
    return tui_judge.detach_clause(samples, lock_rows(held, **locks), list(parts), clocks, readers)


class T10S2TuiJudge(unittest.TestCase):
    """tui_judge.py on synthetic facts: rss_phase_ticks (P2-L), marker_clause and anchor_clause (P5), cache_clause (P3,
    Q5, Q6), detach_clause (P11, Q11), start_identity (R-106) and record_problems (m4/tui/record.json)."""

    def reason(self, got):
        return got['status'], got.get('reason')

    # -- P2-L
    def test_s2_rss_ticks_are_split_by_the_driver_windows(self):
        got = tui_judge.rss_phase_ticks(ticks(), WINDOWS, {'sampler': CLOCK, 'driver': CLOCK}, {'host': HOST, 'tui': TUI})
        self.assertEqual(got['status'], 'PASS', got)
        for t in got['ticks']:
            want = 'active' if 10 * S <= t['t_mono_ns'] <= 70 * S else 'idle' if 80 * S <= t['t_mono_ns'] <= 90 * S else None
            self.assertEqual(t['phase'], want, t)
        self.assertEqual((got['counted'], got['outside']), ({'active': 601, 'idle': 101}, 901 - 702))
        self.assertEqual(judge.rss_bounds(got['ticks'])['status'], 'PASS')

    def test_s2_rss_tick_outside_every_window_is_not_counted(self):
        # Outside every window: before, between and after; a foreign or gone process there is not judged either.
        out = [tick(9 * S + 900 * MS, tui=dict(TUI, start_time=1)), tick(75 * S), dict(tick(95 * S), tui={'pid': 200,
               'start_time': None, 'vm_rss_kib': None, 'gone': 'absent'})]
        inside = [tick(t) for t in range(10 * S, 70 * S + 1, I)] + [tick(t) for t in range(80 * S, 90 * S + 1, I)]
        got = tui_judge.rss_phase_ticks(sorted(out + inside, key=lambda t: t['t_mono_ns']), WINDOWS,
                                        {'sampler': CLOCK, 'driver': CLOCK}, {'host': HOST, 'tui': TUI})
        self.assertEqual(got['status'], 'PASS', got)
        self.assertEqual((got['outside'], len(got['ticks'])), (3, len(inside)))
        self.assertNotIn(75 * S, [t['t_mono_ns'] for t in got['ticks']])

    def test_s2_rss_tick_of_another_tui_identity_fails(self):
        all_ticks = ticks()
        all_ticks[300]['tui']['start_time'] = 6001   # inside the active window: the same pid, another process
        got = tui_judge.rss_phase_ticks(all_ticks, WINDOWS, {'sampler': CLOCK, 'driver': CLOCK}, {'host': HOST, 'tui': TUI})
        self.assertEqual((self.reason(got), got['role']), (('FAIL', 'RSS_IDENTITY'), 'tui'), got)
        all_ticks = ticks()
        all_ticks[800]['host']['pid'] = 101   # inside the idle window: another host
        got = tui_judge.rss_phase_ticks(all_ticks, WINDOWS, {'sampler': CLOCK, 'driver': CLOCK}, {'host': HOST, 'tui': TUI})
        self.assertEqual((self.reason(got), got['role'], got['phase']), (('FAIL', 'RSS_IDENTITY'), 'host', 'idle'), got)

    def test_s2_rss_tick_of_a_gone_process_inside_a_window_fails(self):
        all_ticks = ticks()
        all_ticks[500]['tui'] = {'pid': 200, 'start_time': 6000, 'vm_rss_kib': None, 'gone': 'zombie'}
        got = tui_judge.rss_phase_ticks(all_ticks, WINDOWS, {'sampler': CLOCK, 'driver': CLOCK}, {'host': HOST, 'tui': TUI})
        self.assertEqual((self.reason(got), got['role'], got['gone']), (('FAIL', 'RSS_PROCESS_GONE'), 'tui', 'zombie'), got)

    def test_s2_rss_windows_on_another_clock_fail_clock_identity(self):
        for sampler in (dict(CLOCK, boot_id='other-boot'), dict(CLOCK, time_ns='time:[4026532000]'), None, {}):
            with self.subTest(sampler=sampler):
                got = tui_judge.rss_phase_ticks(ticks(), WINDOWS, {'sampler': sampler, 'driver': CLOCK},
                                                {'host': HOST, 'tui': TUI})
                self.assertEqual(self.reason(got), ('FAIL', 'CLOCK_IDENTITY'), got)

    def test_s2_rss_windows_must_be_one_active_and_one_idle_apart(self):
        for windows in (WINDOWS[:1], WINDOWS + [dict(WINDOWS[0])],
                        [WINDOWS[0], dict(WINDOWS[1], start_mono_ns=70 * S)],
                        [WINDOWS[0], dict(WINDOWS[1], end_mono_ns=80 * S)]):
            with self.subTest(windows=windows):
                got = tui_judge.rss_phase_ticks(ticks(), windows, {'sampler': CLOCK, 'driver': CLOCK}, {'host': HOST, 'tui': TUI})
                self.assertEqual(self.reason(got), ('FAIL', 'WINDOWS_INVALID'), got)

    def rss(self, all_ticks, windows=WINDOWS, processes=None):
        return tui_judge.rss_phase_ticks(all_ticks, windows, {'sampler': CLOCK, 'driver': CLOCK},
                                         {'host': HOST, 'tui': TUI} if processes is None else processes)

    def test_s2_rss_window_shorter_than_its_phase_fails_rss_window(self):
        # S2A-R-100: each declared window lasts its phase's duration (AC-064-02 "活动60s"/"idle10s", plan P2-L): active
        # >= 60 s, idle >= 10 s on the windows' clock. 100 ms or 1 ns short fails though the ticks cover it (Codex: 59.9 s
        # and 9.9 s passed both layers); exactly 60 s and 10 s pass.
        def windows(active_ns, idle_ns):
            return [{'phase': 'active', 'start_mono_ns': 10 * S, 'end_mono_ns': 10 * S + active_ns},
                    {'phase': 'idle', 'start_mono_ns': 80 * S, 'end_mono_ns': 80 * S + idle_ns}]
        self.assertEqual(self.rss(ticks(), windows(60 * S, 10 * S))['status'], 'PASS')
        for active_ns, idle_ns, phase, duration in ((60 * S - I, 10 * S - I, 'active', 60 * S - I),
                                                    (60 * S - 1, 10 * S, 'active', 60 * S - 1),
                                                    (60 * S, 10 * S - I, 'idle', 10 * S - I),
                                                    (60 * S, 10 * S - 1, 'idle', 10 * S - 1)):
            with self.subTest(active_ns=active_ns, idle_ns=idle_ns):
                got = self.rss(ticks(), windows(active_ns, idle_ns))
                self.assertEqual((self.reason(got), got['phase'], got['duration_ns'], got['minimum_ns']),
                                 (('FAIL', 'RSS_WINDOW'), phase, duration, {'active': 60 * S, 'idle': 10 * S}[phase]), got)

    def test_s2_rss_ticks_must_cover_each_window_from_start_to_end(self):
        # S2A-R-100: the ticks cover each declared window from its start to its end under S0's gap rule: no gap above
        # 200 ms, the gap from the window's start to its first tick and from its last tick to its end included.
        long_active = [{'phase': 'active', 'start_mono_ns': 10 * S, 'end_mono_ns': 105 * S},
                       {'phase': 'idle', 'start_mono_ns': 110 * S, 'end_mono_ns': 120 * S}]
        idle = [tick(t) for t in range(110 * S, 120 * S + 1, I)]
        self.assertEqual(self.rss([tick(t) for t in range(10 * S, 105 * S + 1, I)] + idle, long_active)['status'], 'PASS')
        # A 95 s window sampled for 60 s only (Codex's longNoTail, longNoHead): 35 s of it unobserved.
        for name, rows in (('tail', [tick(t) for t in range(10 * S, 70 * S + 1, I)]),
                           ('head', [tick(t) for t in range(45 * S, 105 * S + 1, I)])):
            with self.subTest(uncovered=name):
                got = self.rss(rows + idle, long_active)
                self.assertEqual((self.reason(got), got['phase'], got['max_gap_ns']), (('FAIL', 'RSS_COVERAGE'), 'active', 35 * S), got)
        # At the window's ends: 200 ms passes, 200 ms + 1 ns fails.
        idle = [tick(t) for t in range(80 * S, 90 * S + 1, I)]
        body = [tick(t) for t in range(10 * S + 3 * I, 69 * S + 8 * I, I)]   # 10.3 s .. 69.7 s
        for first, last, want in ((10 * S + 2 * I, 69 * S + 8 * I, 'PASS'), (10 * S + 2 * I + 1, 69 * S + 8 * I, 'FAIL'),
                                  (10 * S + 2 * I, 69 * S + 8 * I - 1, 'FAIL')):
            with self.subTest(first=first, last=last):
                got = self.rss([tick(first)] + body + [tick(last)] + idle)
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'RSS_COVERAGE'), got)
                if want == 'FAIL':
                    self.assertEqual((got['phase'], got['max_gap_ns'], got['limit_gap_ns']), ('active', 2 * I + 1, 2 * I), got)
        # No tick in a window (Codex's empty: the labels passed, only rss_bounds failed).
        got = self.rss([tick(t) for t in range(10 * S, 70 * S + 1, I)])
        self.assertEqual((self.reason(got), got['phase'], got['max_gap_ns']), (('FAIL', 'RSS_COVERAGE'), 'idle', 10 * S), got)

    def test_s2_rss_interior_gap_above_200_ms_fails_coverage(self):
        # S2A-R-304, kills X12 (only the head and tail gaps checked): with the window's start and end covered, a gap
        # between two ticks inside it is held to the same 200 ms; exactly 200 ms passes, 200 ms + 1 ns fails.
        idle = [tick(t) for t in range(80 * S, 90 * S + 1, I)]
        active = [t for t in range(10 * S, 70 * S + 1, I) if t != 30 * S]   # 29.9 s .. 30.1 s: 200 ms
        self.assertEqual(self.rss([tick(t) for t in active] + idle)['status'], 'PASS')
        moved = [t + 1 if t == 30 * S + I else t for t in active]        # 29.9 s .. 30.1 s + 1 ns
        got = self.rss([tick(t) for t in moved] + idle)
        self.assertEqual((self.reason(got), got['phase'], got['max_gap_ns'], got['limit_gap_ns']),
                         (('FAIL', 'RSS_COVERAGE'), 'active', 2 * I + 1, 2 * I), got)

    def test_s2_rss_window_ends_are_inclusive_to_the_nanosecond(self):
        # Kills N07 (a tick 1 ns after a window's end counted) and N05 (a tick at a window's start not counted): a tick
        # at a window's start or end is inside it; 1 ns before its start or after its end it is outside.
        edges = [tick(10 * S - 1), tick(70 * S + 1), tick(80 * S - 1), tick(90 * S + 1)]
        inside = [tick(t) for t in range(10 * S, 70 * S + 1, I)] + [tick(t) for t in range(80 * S, 90 * S + 1, I)]
        got = self.rss(sorted(edges + inside, key=lambda t: t['t_mono_ns']))
        self.assertEqual(got['status'], 'PASS', got)
        self.assertEqual((got['outside'], got['counted']), (4, {'active': 601, 'idle': 101}))
        phases = {t['t_mono_ns']: t['phase'] for t in got['ticks']}
        self.assertEqual([phases.get(t) for t in (10 * S, 70 * S, 80 * S, 90 * S, 10 * S - 1, 70 * S + 1, 80 * S - 1, 90 * S + 1)],
                         ['active', 'active', 'idle', 'idle', None, None, None, None])

    def test_s2_rss_host_and_tui_of_one_process_fail_role_identity(self):
        # S2A-R-101: the host and the TUI are two processes; one (pid, start_time) for both measures one process twice
        # (Codex's sameProcess passed both layers): ROLE_IDENTITY.
        got = self.rss([tick(t, host=HOST, tui=HOST) for t in range(5 * S, 95 * S + 1, I)], processes={'host': HOST, 'tui': HOST})
        self.assertEqual((self.reason(got), got['roles']), (('FAIL', 'ROLE_IDENTITY'), ['host', 'tui']), got)

    # -- P5
    def test_s2_every_marker_needs_a_search_hit_in_each_view(self):
        # S2A-R-102: AC-064-02 When "末页/搜索/往返": every marker is reached by search in both views, first and last also
        # by paging; paging alone (Codex's sixPages) does not pass.
        got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': [reach(m, v, 'page') for m in MARKERS for v in VIEWS]})
        self.assertEqual((self.reason(got), got['marker'], got['view'], got.get('via')),
                         (('FAIL', 'MARKER_UNREACHED'), 'first', 'workspace', 'search'), got)
        for view in VIEWS:
            for marker in MARKERS:
                with self.subTest(view=view, marker=marker):
                    rs = [r for r in reaches() if (r['marker'], r['view'], r['via']) != (marker, view, 'search')]
                    got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': rs})
                    self.assertEqual((self.reason(got), got['marker'], got['view'], got.get('via')),
                                     (('FAIL', 'MARKER_UNREACHED'), marker, view, 'search'), got)
        # A search for a producer marker that ends without a hit fails, though another search reached it: no hit at all
        # (no frame, row or text), Codex's 'no match', or an older block's marker.
        for missed in (missed_search('middle', 'focus'), reach('middle', 'focus', 'search', text='no match'),
                       reach('middle', 'focus', 'search', text=literal_marker('middle', 'older1'))):
            with self.subTest(missed=missed):
                got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches() + [missed]})
                self.assertEqual((self.reason(got), got['marker'], got['view'], got.get('via')),
                                 (('FAIL', 'MARKER_UNREACHED'), 'middle', 'focus', 'search'), got)
        # A page that showed something else is no failure; a reach with only part of a hit is malformed.
        got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches() + [reach('middle', 'focus', 'page', text='other')]})
        self.assertEqual(got['status'], 'PASS', got)
        for bad in (dict(missed_search('first', 'focus'), text='x'), dict(reach('first', 'focus', 'page'), frame_mono_ns=None),
                    dict(missed_search('first', 'focus'), via='page')):
            with self.subTest(bad=bad):
                got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches() + [bad]})
                self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)

    def test_s2_a_search_reach_without_its_hit_keys_is_observation_invalid(self):
        # S2A-R-301 (kills the old rule, X17's alternative): a search is a miss only when frame_mono_ns, row and text are
        # all PRESENT and null; a reach that lacks any of them (all three or some) lost its observation, which is no
        # product miss: OBSERVATION_INVALID. A page reach keeps its rule (no hit is OBSERVATION_INVALID).
        keys = ('frame_mono_ns', 'row', 'text')
        for dropped in [keys] + [(k,) for k in keys] + [(a, b) for a in keys for b in keys if a < b]:
            for base in (missed_search('middle', 'focus'), reach('middle', 'focus', 'search')):
                with self.subTest(dropped=dropped, hit=base['text'] is not None):
                    bad = {k: v for k, v in base.items() if k not in dropped}
                    got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches() + [bad]})
                    self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)
        got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches() + [missed_search('middle', 'focus')]})
        self.assertEqual((self.reason(got), got['marker'], got['view'], got['via']),
                         (('FAIL', 'MARKER_UNREACHED'), 'middle', 'focus', 'search'), got)
        page_miss = {k: v for k, v in missed_search('first', 'focus').items() if k not in keys}
        got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches() + [dict(page_miss, via='page')]})
        self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)

    def test_s2_a_malformed_reach_after_a_missed_search_is_observation_invalid(self):
        # S2A-R-304, kills X09 (the first miss returned at once): every reach is read before a miss is reported, so a
        # malformed reach after a missed search is OBSERVATION_INVALID, never MARKER_UNREACHED.
        bad = dict(reach('last', 'focus', 'search'), row=-1)
        got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches() + [missed_search('middle', 'focus'), bad]})
        self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)

    def test_s2_an_early_search_frame_fails_even_when_another_search_hit(self):
        # S2A-R-304, kills X16 (an early search not counted as a miss when another search hit): a search whose frame
        # came at or before its action fails MARKER_UNREACHED although every marker has a counted search hit.
        for frame in (1 * S - 1, 1 * S):
            with self.subTest(frame=frame):
                early = reach('middle', 'focus', 'search', action=1 * S, frame=frame)
                got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches() + [early]})
                self.assertEqual((self.reason(got), got['marker'], got['view'], got['via'], got['missed_searches'], got['early']),
                                 (('FAIL', 'MARKER_UNREACHED'), 'middle', 'focus', 'search', 1, 1), got)

    def test_s2_marker_text_is_the_literal_protocol_marker(self):
        # S2A-R-110, kills N19 (the producer's prefix changed): plan P4's literal M4T10-FIRST-<nonce>, -MIDDLE-, -LAST-,
        # written out here; a near miss of the prefix is not the marker.
        self.assertEqual([tui_judge.marker_text(m, NONCE) for m in MARKERS],
                         ['M4T10-FIRST-' + NONCE, 'M4T10-MIDDLE-' + NONCE, 'M4T10-LAST-' + NONCE])
        self.assertEqual(tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches()})['status'], 'PASS')
        for text in ('M4X10-MIDDLE-' + NONCE, 'M4T1-MIDDLE-' + NONCE, 'M4T100-MIDDLE-' + NONCE, 'M4T10MIDDLE-' + NONCE):
            with self.subTest(text=text):
                rs = [r for r in reaches() if (r['marker'], r['view']) != ('middle', 'workspace')]
                got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': rs + [reach('middle', 'workspace', 'search', text=text)]})
                self.assertEqual((self.reason(got), got['marker'], got['view'], got['foreign']),
                                 (('FAIL', 'MARKER_UNREACHED'), 'middle', 'workspace', 1), got)

    def test_s2_a_frame_one_ns_after_the_action_counts(self):
        # Kills N23 (a frame 1 ns after its action not counted): "after the action" is frame_mono_ns > action_mono_ns.
        rs = [dict(r, frame_mono_ns=r['action_mono_ns'] + 1) for r in reaches()]
        got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': rs})
        self.assertEqual((got['status'], got['early']), ('PASS', 0), got)

    def test_s2_every_marker_is_reached_in_workspace_and_focus(self):
        got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches()})
        self.assertEqual(got['status'], 'PASS', got)
        workspace_only = [r for r in reaches() if r['view'] == 'workspace']
        got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': workspace_only})
        self.assertEqual((self.reason(got), got['view']), (('FAIL', 'MARKER_UNREACHED'), 'focus'), got)

    def test_s2_a_sighting_before_the_action_does_not_count(self):
        for frame in (1 * S - 1, 1 * S):   # before the action, and at the same instant
            with self.subTest(frame=frame):
                rs = [r for r in reaches() if (r['marker'], r['view']) != ('middle', 'focus')]
                rs.append(reach('middle', 'focus', 'search', action=1 * S, frame=frame))
                got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': rs})
                self.assertEqual((self.reason(got), got['marker'], got['view'], got['early']),
                                 (('FAIL', 'MARKER_UNREACHED'), 'middle', 'focus', 1), got)

    def test_s2_marker_must_carry_the_producers_nonce(self):
        for text in ('M4T10-MIDDLE-older1', literal_marker('middle') + 'x', 'm4t10-middle-' + NONCE):
            with self.subTest(text=text):
                rs = [r for r in reaches() if (r['marker'], r['view']) != ('middle', 'workspace')]
                rs.append(reach('middle', 'workspace', 'search', text=text))
                got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': rs})
                self.assertEqual((self.reason(got), got['marker'], got['foreign']), (('FAIL', 'MARKER_UNREACHED'), 'middle', 1), got)

    def test_s2_missing_middle_marker_fails_marker_unreached(self):
        rs = [r for r in reaches() if (r['marker'], r['view']) != ('middle', 'workspace')]
        got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': rs})
        self.assertEqual((self.reason(got), got['marker'], got['view']), (('FAIL', 'MARKER_UNREACHED'), 'middle', 'workspace'), got)

    def test_s2_first_and_last_need_a_page_reach_in_each_view(self):
        for marker in ('first', 'last'):
            with self.subTest(marker=marker):
                rs = [r for r in reaches() if (r['marker'], r['view'], r['via']) != (marker, 'focus', 'page')]
                got = tui_judge.marker_clause({'nonce': NONCE, 'reaches': rs})
                self.assertEqual((self.reason(got), got['marker'], got['view'], got.get('via')),
                                 (('FAIL', 'MARKER_UNREACHED'), marker, 'focus', 'page'), got)

    def test_s2_round_trip_returns_to_the_same_anchor_text(self):
        self.assertEqual(tui_judge.anchor_clause(anchors())['status'], 'PASS')
        # S2A-R-103 (strict reading 2 rejected): the anchor is (block id, grapheme offset) with the text at that offset;
        # the screen row is a diagnostic. The same anchor reflowed onto row 5 is kept (Codex's reflow: ANCHOR_LOST before).
        facts = anchors()
        facts['round_trips'][1]['after'] = anchor(row=5)
        self.assertEqual(tui_judge.anchor_clause(facts)['status'], 'PASS')
        # The same block and text at another offset (a repeated line further down, Codex's 80 -> 160) is lost.
        for after in (anchor(text='12:01 developer: block B'), anchor(block='blk-2'), anchor(offset=160)):
            with self.subTest(after=after):
                facts = anchors()
                facts['round_trips'][1]['after'] = after
                got = tui_judge.anchor_clause(facts)
                self.assertEqual((self.reason(got), got['view']), (('FAIL', 'ANCHOR_LOST'), 'focus'), got)

    def test_s2_anchor_is_a_block_id_and_a_grapheme_offset(self):
        # S2A-R-103: an anchor without a block id or a grapheme offset names no position (Codex: two null or empty blocks
        # passed): OBSERVATION_INVALID, never a PASS on two equal empty anchors.
        no_offset = {k: v for k, v in anchor().items() if k != 'grapheme_offset'}
        for bad in (anchor(block=None), anchor(block=''), no_offset, anchor(offset=-1), anchor(offset='80'), anchor(text=None)):
            with self.subTest(anchor=bad):
                facts = anchors()
                facts['round_trips'][0]['before'] = facts['round_trips'][0]['after'] = bad
                self.assertEqual(self.reason(tui_judge.anchor_clause(facts)), ('FAIL', 'OBSERVATION_INVALID'))
        # The row is a diagnostic: absent or null is no malformed anchor.
        facts = anchors()
        facts['round_trips'][0]['before'] = facts['round_trips'][0]['after'] = {k: v for k, v in anchor().items() if k != 'row'}
        facts['round_trips'][1]['before'] = facts['round_trips'][1]['after'] = anchor(row=None)
        self.assertEqual(tui_judge.anchor_clause(facts)['status'], 'PASS')

    def test_s2_an_edit_moves_the_anchor_by_block_and_offset_not_by_row(self):
        # S2A-R-103 for edits while events commit: the same (block, offset, text) on another row is no move; the same
        # block and text at another offset is ANCHOR_MOVED.
        facts = anchors()
        facts['edits'].append({'before': anchor(0), 'after': anchor(1), 'events_drawn': 2})
        self.assertEqual(tui_judge.anchor_clause(facts)['status'], 'PASS')
        facts = anchors()
        facts['edits'].append({'before': anchor(0), 'after': anchor(0, offset=160), 'events_drawn': 2})
        got = tui_judge.anchor_clause(facts)
        self.assertEqual((self.reason(got), got['edit']), (('FAIL', 'ANCHOR_MOVED'), 1), got)

    def test_s2_anchor_moved_by_a_new_commit_fails(self):
        facts = anchors()
        facts['edits'].append({'before': anchor(0), 'after': anchor(0, text='12:02 reviewer: new'), 'events_drawn': 2})
        got = tui_judge.anchor_clause(facts)
        self.assertEqual((self.reason(got), got['edit'], got['events_drawn']), (('FAIL', 'ANCHOR_MOVED'), 1, 2), got)

    def test_s2_anchor_stability_must_be_observed(self):
        facts = anchors()
        facts['round_trips'] = facts['round_trips'][:1]
        got = tui_judge.anchor_clause(facts)
        self.assertEqual((self.reason(got), got['view']), (('FAIL', 'ANCHOR_UNOBSERVED'), 'focus'), got)
        facts = anchors()
        facts['edits'][0]['events_drawn'] = 0
        self.assertEqual(self.reason(tui_judge.anchor_clause(facts)), ('FAIL', 'ANCHOR_UNOBSERVED'))

    # -- P3 (Q5 (i), Q6)
    def test_s2_three_overlapping_page_requests_fail_in_flight(self):
        self.assertEqual(tui_judge.cache_clause(cache())['status'], 'PASS')
        overlapping = [page('run', 0, 1 * MS), page('body', 10 * MS, 100 * MS), page('body', 20 * MS, 90 * MS),
                       page('descriptors', 30 * MS, 80 * MS)]
        got = tui_judge.cache_clause(cache(overlapping))
        self.assertEqual((self.reason(got), got['in_flight'], got['at_mono_ns']), (('FAIL', 'CACHE_IN_FLIGHT'), 3, 30 * MS), got)
        # Three pages one after another are never more than one in flight: PASS (a count of started pages is not).
        sequential = [page('run', 0, 1 * MS)] + [page('body', k * 10 * MS, k * 10 * MS + 5 * MS) for k in range(1, 4)]
        got = tui_judge.cache_clause(cache(sequential))
        self.assertEqual((got['status'], got['max_in_flight']), ('PASS', 1), got)

    def test_s2_overlap_runs_from_request_start_to_body_end(self):
        # The headers come early and the bodies late: by their body ends three pages are in flight at 25 ms.
        rs = [page('body', 0, 100 * MS, headers=1 * MS), page('body', 10 * MS, 100 * MS, headers=11 * MS),
              page('body', 25 * MS, 30 * MS, headers=26 * MS)]
        got = tui_judge.cache_clause(cache(rs))
        self.assertEqual((self.reason(got), got['in_flight']), (('FAIL', 'CACHE_IN_FLIGHT'), 3), got)
        # A page that starts when another ends overlaps it; a page that never ended stays in flight.
        got = tui_judge.cache_clause(cache([page('body', 0, 10 * MS), page('body', 5 * MS, None), page('body', 10 * MS, 12 * MS)]))
        self.assertEqual((self.reason(got), got['in_flight']), (('FAIL', 'CACHE_IN_FLIGHT'), 3), got)

    def test_s2_a_range_page_above_256_kib_fails(self):
        limit = PAGE_BYTES   # the literal 256 KiB (R-110), not the production constant
        self.assertEqual(tui_judge.cache_clause(cache([page('body', 0, MS, range=[0, limit - 1], bytes=limit)]))['status'], 'PASS')
        for r in ({'range': [0, limit], 'bytes': 10}, {'range': [5, limit + 5], 'bytes': limit},
                  {'range': [0, limit - 1], 'bytes': limit + 1}, {'range': [0, None], 'bytes': 10}):
            with self.subTest(r=r):
                got = tui_judge.cache_clause(cache([page('body', 0, MS, **r)]))
                self.assertEqual(self.reason(got), ('FAIL', 'CACHE_PAGE_BYTES'), got)

    def test_s2_a_descriptor_page_limit_outside_1_to_500_fails(self):
        body = page('body', 100 * MS, 101 * MS)
        for limit, items, want in ((500, 500, 'PASS'), (1, 0, 'PASS'), (501, 10, 'FAIL'), (0, 0, 'FAIL'), (100, 101, 'FAIL')):
            with self.subTest(limit=limit, items=items):
                got = tui_judge.cache_clause(cache([page('descriptors', 0, MS, limit=limit, items=items), body]))
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'CACHE_PAGE_LIMIT'), got)

    def test_s2_attach_reads_at_most_one_getrun_1000_descriptors_and_4_mib(self):
        two_runs = cache([page('run', 0, MS), page('run', 2 * MS, 3 * MS), page('body', 4 * MS, 5 * MS)])
        got = tui_judge.cache_clause(two_runs)
        self.assertEqual((self.reason(got), got['what']), (('FAIL', 'ATTACH_READS'), 'run'), got)
        descriptors = [page('descriptors', k * 2 * MS, k * 2 * MS + MS, limit=500, items=n) for k, n in ((0, 500), (1, 500), (2, 1))]
        got = tui_judge.cache_clause(cache(descriptors + [page('body', 10 * MS, 11 * MS)]))
        self.assertEqual((self.reason(got), got['what'], got['read']), (('FAIL', 'ATTACH_READS'), 'descriptors', 1001), got)
        bodies = [page('body', k * MS, k * MS + MS // 2, range=[0, 262143], bytes=262144) for k in range(17)]
        got = tui_judge.cache_clause(cache(bodies))
        self.assertEqual((self.reason(got), got['what']), (('FAIL', 'ATTACH_READS'), 'body_bytes'), got)
        # The same reads after the first stable screen are not the attach's.
        late = cache(bodies[:16] + [page('body', 70 * MS, 71 * MS, range=[0, 262143], bytes=262144)])
        self.assertEqual(tui_judge.cache_clause(late)['status'], 'PASS')

    def test_s2_attach_that_replays_bodies_fails_initial_replay(self):
        got = tui_judge.cache_clause(cache(frames=[{'seq': 1, 'body_bytes': 16384}, {'seq': 1000, 'body_bytes': 3},
                                                   {'seq': 1001, 'body_bytes': 5}]))
        self.assertEqual((self.reason(got), got['frames'], got['body_bytes']), (('FAIL', 'INITIAL_REPLAY'), 2, 16387), got)
        # Live events after the head carry bodies; a frame at or before the head without a body is no body replay.
        got = tui_judge.cache_clause(cache(frames=[{'seq': 1000, 'body_bytes': 0}, {'seq': 1001, 'body_bytes': 9000}]))
        self.assertEqual(got['status'], 'PASS', got)

    def test_s2_body_page_bound_is_the_literal_256_kib(self):
        # S2A-R-110, kills N11 (256 KiB + 1 accepted): CR-028's 262144 bytes, written out; 262143 and 262144 pass,
        # 262145 fails, by the range's length (at offset 0 and 7) and by the bytes read.
        for n, want in ((PAGE_BYTES - 1, 'PASS'), (PAGE_BYTES, 'PASS'), (PAGE_BYTES + 1, 'FAIL')):
            for r in ({'range': [0, n - 1], 'bytes': 10}, {'range': [7, 7 + n - 1], 'bytes': 10}, {'range': [0, 9], 'bytes': n}):
                with self.subTest(n=n, r=r):
                    got = tui_judge.cache_clause(cache([page('body', 0, MS, **r)]))
                    self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'CACHE_PAGE_BYTES'), got)

    def test_s2_descriptor_page_limit_is_the_literal_1_to_500(self):
        # S2A-R-110, kills N08 (500 refused) and CB6 (501 accepted): limit 1-500 written out, with both neighbours.
        body = page('body', 100 * MS, 101 * MS)
        for limit, want in ((0, 'FAIL'), (1, 'PASS'), (2, 'PASS'), (PAGE_LIMIT - 1, 'PASS'), (PAGE_LIMIT, 'PASS'),
                            (PAGE_LIMIT + 1, 'FAIL')):
            with self.subTest(limit=limit):
                got = tui_judge.cache_clause(cache([page('descriptors', 0, MS, limit=limit, items=limit), body]))
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'CACHE_PAGE_LIMIT'), got)

    def test_s2_attach_descriptor_budget_is_the_literal_1000(self):
        # S2A-R-110, kills N09 (1000 refused) and N10 (1001 accepted): 999 and 1000 descriptors read at attach pass, 1001
        # fails ATTACH_READS.
        for total, want in ((DESCRIPTORS - 1, 'PASS'), (DESCRIPTORS, 'PASS'), (DESCRIPTORS + 1, 'FAIL')):
            with self.subTest(total=total):
                items = [500, total - 500] if total <= 1000 else [500, 500, total - 1000]
                pages = [page('descriptors', k * 2 * MS, k * 2 * MS + MS, limit=500, items=n) for k, n in enumerate(items)]
                got = tui_judge.cache_clause(cache(pages + [page('body', 10 * MS, 11 * MS)]))
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'ATTACH_READS'), got)
                self.assertEqual(got.get('attach_reads', {}).get('descriptors', got.get('read')), total, got)

    def test_s2_attach_body_budget_is_the_literal_4_mib(self):
        # S2A-R-110, kills N12 (4 MiB + 1 accepted) and N13 (exactly 4 MiB refused): 4194303 and 4194304 body bytes read
        # at attach pass, 4194305 fails ATTACH_READS.
        for total, want in ((BODY_BYTES - 1, 'PASS'), (BODY_BYTES, 'PASS'), (BODY_BYTES + 1, 'FAIL')):
            with self.subTest(total=total):
                sizes = [PAGE_BYTES] * (total // PAGE_BYTES) + ([total % PAGE_BYTES] if total % PAGE_BYTES else [])
                pages = [page('body', k * MS, k * MS + MS // 2, range=[0, n - 1], bytes=n) for k, n in enumerate(sizes)]
                got = tui_judge.cache_clause(cache(pages))
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'ATTACH_READS'), got)
                self.assertEqual(got.get('attach_reads', {}).get('body_bytes', got.get('read')), total, got)

    def test_s2_attach_window_includes_both_of_its_instants(self):
        # Kills N14 (a request at the stable instant not the attach's) and CB5b: a second getRun that starts at the
        # attach's start or at its first stable screen is the attach's (ATTACH_READS); 1 ns outside either it is not.
        attach = {'start_mono_ns': 10 * MS, 'stable_mono_ns': 60 * MS, 'head_seq': 1000}
        first = [page('run', 10 * MS, 11 * MS), page('body', 20 * MS, 21 * MS)]
        for second, want in ((10 * MS, 'FAIL'), (60 * MS, 'FAIL'), (60 * MS + 1, 'PASS'), (10 * MS - 1, 'PASS')):
            with self.subTest(second=second):
                got = tui_judge.cache_clause(cache(first + [page('run', second, second + MS)], attach=attach))
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'ATTACH_READS'), got)

    def test_s2_a_one_byte_body_at_or_before_the_head_is_a_replay(self):
        # Kills N15 (a one-byte replay accepted): any body (body_bytes > 0) at seq <= head_seq is a replay.
        for seq, size, want in ((1000, 1, 'FAIL'), (999, 1, 'FAIL'), (1000, 0, 'PASS'), (1001, 1, 'PASS')):
            with self.subTest(seq=seq, size=size):
                got = tui_judge.cache_clause(cache(frames=[{'seq': seq, 'body_bytes': size}]))
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'INITIAL_REPLAY'), got)

    def test_s2_cache_without_its_sse_frames_is_observation_invalid(self):
        # Kills N22 (missing sse_frames read as none): without the SSE observation nothing proves no replay.
        for frames in ('missing', None, {}):
            with self.subTest(frames=frames):
                facts = cache()
                if frames == 'missing':
                    del facts['sse_frames']
                else:
                    facts['sse_frames'] = frames
                self.assertEqual(self.reason(tui_judge.cache_clause(facts)), ('FAIL', 'OBSERVATION_INVALID'))

    def test_s2_invalid_watermark_or_seq_is_observation_invalid(self):
        # S2A-R-105: head_seq -1 let a body at seq 1 pass as live (Codex's negativeHead). The getRun watermark is an
        # integer >= 0 and an event's seq an integer >= 1 (events' AUTOINCREMENT), else OBSERVATION_INVALID.
        for head in (-1, 1.5, '1000', True, None):
            with self.subTest(head=head):
                attach = {'start_mono_ns': 0, 'stable_mono_ns': 60 * MS, 'head_seq': head}
                got = tui_judge.cache_clause(cache(frames=[{'seq': 1, 'body_bytes': 5}], attach=attach))
                self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)
        for seq in (0, -1, 1.5, '7', True, None):
            with self.subTest(seq=seq):
                got = tui_judge.cache_clause(cache(frames=[{'seq': seq, 'body_bytes': 0}]))
                self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)
        attach = {'start_mono_ns': 0, 'stable_mono_ns': 60 * MS, 'head_seq': 0}   # an empty Run: every event is live
        self.assertEqual(tui_judge.cache_clause(cache(frames=[{'seq': 1, 'body_bytes': 5}], attach=attach))['status'], 'PASS')

    def test_s2_cache_needs_a_body_page_and_well_formed_requests(self):
        self.assertEqual(self.reason(tui_judge.cache_clause(cache([page('run', 0, MS)]))), ('FAIL', 'CACHE_UNOBSERVED'))
        bad = dict(page('body', 0, MS), kind='bodies')
        self.assertEqual(self.reason(tui_judge.cache_clause(cache([bad]))), ('FAIL', 'OBSERVATION_INVALID'))
        self.assertEqual(self.reason(tui_judge.cache_clause({'requests': []})), ('FAIL', 'OBSERVATION_INVALID'))

    # -- P11 (S3-A R4; its busy proof and its other rules: test_m4measure_detach.py)
    def test_s3_detach_above_one_second_fails(self):
        self.assertEqual(detach_clause(detach_samples())['status'], 'PASS', detach_clause(detach_samples()))
        for at_limit in (dict(took=S), dict(restore=S)):   # "≤1s": inclusive
            samples = detach_samples()
            samples[7] = detach_sample(7, **at_limit)
            got = detach_clause(samples)
            self.assertEqual((got['status'], got['max_ns']), ('PASS', S), got)
        for over in (dict(took=S + 1), dict(took=300 * MS, restore=S + 1)):   # the later of exit and restore
            with self.subTest(over=over):
                samples = detach_samples()
                samples[7] = detach_sample(7, **over)
                got = detach_clause(samples)
                self.assertEqual((self.reason(got), got['sample'], got['duration_ns']), (('FAIL', 'DETACH_LATENCY'), 7, S + 1), got)

    def test_s3_a_detach_that_sent_a_command_fails(self):
        for commands in ([command('SendInput', 'send-1')], [command('PauseRun', 'pause-1')], [command('CancelRun', 'cancel-1')]):
            with self.subTest(commands=commands):
                samples = detach_samples()
                samples[4] = detach_sample(4, commands=commands)
                got = detach_clause(samples)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'DETACH_COMMAND'), 4), got)
        for commands in (['SendInput'], [{'name': 'SendInput'}], [command('SendInput', '')], [command('', 'send-1')], None):
            with self.subTest(commands=commands):
                samples = detach_samples()
                samples[2]['commands'] = commands
                got = detach_clause(samples)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'SAMPLE_INVALID'), 2), got)

    def test_s3_fewer_detach_samples_than_ruled_fail(self):
        for n in (0, 7, 9):
            with self.subTest(n=n):
                got = detach_clause(detach_samples(n))
                self.assertEqual((self.reason(got), got['count'], got['required']), (('FAIL', 'DETACH_SAMPLE_COUNT'), n, 8), got)

    def test_s2_detach_times_on_another_clock_fail_clock_identity(self):
        for clocks in (dict(DETACH_CLOCKS, lock_poller=dict(CLOCK, boot_id='b2')), dict(DETACH_CLOCKS, proxy=None),
                       {'lock_poller': CLOCK}):
            with self.subTest(clocks=clocks):
                self.assertEqual(self.reason(detach_clause(detach_samples(), clocks, NO_AGENT)), ('FAIL', 'CLOCK_IDENTITY'))

    def test_s3_detach_needs_the_clock_of_every_source(self):
        # S2A-R-106: the clock identities of the driver, the proxy and the lock poller each present and all equal (the
        # agent's too when the round has one); the driver's alone, or one source missing, is CLOCK_IDENTITY.
        # DC-T10S2A-CLOCKS D3: the round declares its load agent in `readers` (READERS, the last two rows and the PASS),
        # which makes 'agent' a required source; a null agent clock fails because it is required, not as an entry.
        for readers, clocks in ((NO_AGENT, {'driver': CLOCK}), (NO_AGENT, {'driver': CLOCK, 'proxy': CLOCK}),
                                (NO_AGENT, {'driver': CLOCK, 'lock_poller': CLOCK}), (NO_AGENT, {'proxy': CLOCK, 'lock_poller': CLOCK}),
                                (READERS, dict(DETACH_CLOCKS, agent=None)), (READERS, dict(DETACH_CLOCKS, agent=dict(CLOCK, boot_id='b2')))):
            with self.subTest(clocks=clocks):
                self.assertEqual(self.reason(detach_clause(detach_samples(), clocks, readers)), ('FAIL', 'CLOCK_IDENTITY'))
        self.assertEqual(detach_clause(detach_samples(), dict(DETACH_CLOCKS, agent=dict(CLOCK)), READERS)['status'], 'PASS')

    def test_s3_detach_end_points_come_after_the_enter(self):
        # S2A-R-106: the TUI's exit and the screen's restore each come after t_enter; the later of the two hid an end
        # point at or before the Enter (Codex's exitBeforeEnter, restoreBeforeEnter): CLOCK_ORDER.
        enter = 12 * S
        for exit_ns, restore_ns, want in ((enter - 1, enter + 300 * MS, 'FAIL'), (enter + 300 * MS, enter - 1, 'FAIL'),
                                          (enter, enter + 300 * MS, 'FAIL'), (enter + 300 * MS, enter, 'FAIL'),
                                          (enter + 1, enter + 1, 'PASS')):
            with self.subTest(exit_ns=exit_ns, restore_ns=restore_ns):
                samples = detach_samples()
                samples[2] = dict(detach_sample(2), exit_mono_ns=exit_ns, restore_mono_ns=restore_ns)
                got = detach_clause(samples)
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'CLOCK_ORDER'), got)
                if want == 'FAIL':
                    self.assertEqual(got['sample'], 2, got)

    def test_s3_detach_exit_and_restore_both_at_the_enter_fail_clock_order(self):
        # S2A-R-304, kills X13 (both end points equal to the Enter accepted): an exit and a restore at the Enter's own
        # instant are not after it: CLOCK_ORDER, as either one alone.
        enter = 12 * S
        samples = detach_samples()
        samples[2] = dict(detach_sample(2), exit_mono_ns=enter, restore_mono_ns=enter)
        got = detach_clause(samples)
        self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'CLOCK_ORDER'), 2), got)

    def test_s3_detach_samples_are_distinct_observations(self):
        # S2A-R-107: copies of one sample are one observation (Codex's repeated: PASS). Each sample
        # carries its own id and its fresh TUI's (pid, start_time); an equal id or an equal TUI is DETACH_SAMPLE_DUPLICATE.
        one = detach_sample()
        got = detach_clause([copy.deepcopy(one) for _ in range(8)])
        self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'DETACH_SAMPLE_DUPLICATE'), 1), got)
        for key in ('id', 'tui'):
            with self.subTest(same=key):
                samples = detach_samples()
                samples[3][key] = copy.deepcopy(samples[1][key])
                got = detach_clause(samples)
                self.assertEqual((self.reason(got), got['sample'], got['of'], got['same']),
                                 (('FAIL', 'DETACH_SAMPLE_DUPLICATE'), 3, 1, key), got)
        # Without its id or its TUI identity a sample is no observation of its own.
        for change in (lambda s: s.pop('id'), lambda s: s.update(id=''), lambda s: s.update(id=7), lambda s: s.pop('tui'),
                       lambda s: s.update(tui=None), lambda s: s.update(tui={'pid': 0, 'start_time': 1})):
            samples = detach_samples()
            change(samples[2])
            got = detach_clause(samples)
            self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'SAMPLE_INVALID'), 2), got)

    def test_s3_detach_a_reused_pid_with_another_start_time_is_another_tui(self):
        # S2A-R-304, kills X07 (a duplicate by pid alone): a TUI is (pid, start_time), so a later TUI that got an earlier
        # one's pid back is another process and its sample counts: eight samples, PASS.
        samples = detach_samples()
        samples[3]['tui'] = {'pid': samples[1]['tui']['pid'], 'start_time': samples[1]['tui']['start_time'] + 1}
        got = detach_clause(samples)
        self.assertEqual((got['status'], got['samples']), ('PASS', 8), got)

    def test_s3_detach_samples_with_equal_enter_times_both_count(self):
        # S2A-R-304, kills X18 (samples merged on equal times): a sample is its own id and its own TUI, not its times;
        # two samples of distinct id and TUI with the same Enter instant both count: eight samples, PASS.
        samples = detach_samples()
        samples[3] = dict(detach_sample(3, enter=samples[1]['enter_mono_ns']), id='detach-again',
                          tui={'pid': 4321, 'start_time': 98765})
        got = detach_clause(samples)
        self.assertEqual((got['status'], got['samples']), ('PASS', 8), got)

    # -- R-106
    def test_s2_roles_of_one_process_fail_role_identity(self):
        # S2A-R-101: the load agent and the outer timer (the driver) are two processes (Codex: agent = timer with 2000
        # event samples passed start_identity and terminal_p95); so are the timer and the renderer, and the agent and
        # the renderer. Equal (pid, start_time) is ROLE_IDENTITY, named by the two roles.
        same = {'driver': CLOCK, 'agent': dict(CLOCK)}
        for kind, readers, reader, roles in (('event', dict(READERS, agent=TIMER), TIMER, ['timer', 'agent']),
                                             ('event', dict(READERS, renderer=TIMER), AGENT, ['timer', 'renderer']),
                                             ('event', dict(READERS, agent=TUI), TUI, ['renderer', 'agent']),
                                             ('input', dict(READERS, renderer=TIMER), TIMER, ['timer', 'renderer']),
                                             ('input', dict(READERS, agent=TIMER), TIMER, ['timer', 'agent'])):
            with self.subTest(kind=kind, roles=roles):
                got = tui_judge.start_identity(kind, starts(kind, reader), readers, same)
                self.assertEqual((self.reason(got), got['roles']), (('FAIL', 'ROLE_IDENTITY'), roles), got)
        # The input kind needs no agent: absent, it conflicts with nothing (DC-T10S2A-CLOCKS D3: its clocks are then the
        # driver's, the proxy's and the lock poller's).
        readers = {k: v for k, v in READERS.items() if k != 'agent'}
        self.assertEqual(tui_judge.start_identity('input', starts('input', TIMER), readers, DETACH_CLOCKS)['status'], 'PASS')

    def test_s2_input_without_samples_is_observation_invalid(self):
        # Kills N26 (an empty input list accepted): no input sample proves no start reader.
        got = tui_judge.start_identity('input', [], READERS, AGENT_CLOCKS)
        self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)

    def test_s2_input_start_read_by_another_process_fails_start_reader(self):
        clocks = AGENT_CLOCKS   # DC-T10S2A-CLOCKS D3: READERS declares the agent, so its clock is the round's too
        self.assertEqual(tui_judge.start_identity('input', starts('input', TIMER), READERS, clocks)['status'], 'PASS')
        got = tui_judge.start_identity('input', starts('input', TUI), READERS, clocks)
        self.assertEqual((self.reason(got), got['why']), (('FAIL', 'RENDERER_CLOCK'), 'start'), got)
        for reader in (AGENT, dict(TIMER, start_time=7001)):
            with self.subTest(reader=reader):
                got = tui_judge.start_identity('input', starts('input', TIMER)[:2] + starts('input', reader)[2:], READERS, clocks)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'START_READER'), 2), got)

    def test_s2_event_start_on_another_boot_fails_clock_identity(self):
        same = AGENT_CLOCKS   # DC-T10S2A-CLOCKS D3: every source of the round, not the agent's and the driver's alone
        self.assertEqual(tui_judge.start_identity('event', starts('event', AGENT), READERS, same)['status'], 'PASS')
        for agent in (dict(CLOCK, boot_id='other-boot'), dict(CLOCK, time_ns='time:[1]'), None, {'boot_id': '', 'time_ns': ''}):
            with self.subTest(agent=agent):
                got = tui_judge.start_identity('event', starts('event', AGENT), READERS, dict(AGENT_CLOCKS, agent=agent))
                self.assertEqual(self.reason(got), ('FAIL', 'CLOCK_IDENTITY'), got)
        got = tui_judge.start_identity('event', starts('event', TIMER), READERS, same)   # the driver, not the emitter
        self.assertEqual(self.reason(got), ('FAIL', 'START_READER'), got)
        self.assertEqual(self.reason(tui_judge.start_identity('event', [], READERS, same)), ('FAIL', 'OBSERVATION_INVALID'))

    # -- DC-T10S2A-CLOCKS: the round's clock sources declared from its roles, checked once
    def clock_fail(self, required, absent=(), null=(), invalid=(), differs=()):
        return derive.result('FAIL', 'CLOCK_IDENTITY', required=list(required), absent=list(absent), null=list(null),
                             invalid=list(invalid), differs=list(differs))

    def both(self, clocks, readers):
        """start_identity('input') and detach_clause on ONE clocks table and ONE readers dict, each on facts that pass
        otherwise (the timer read every start; eight distinct detach samples); neither changes them."""
        before = copy.deepcopy((clocks, readers))
        start = tui_judge.start_identity('input', starts('input', TIMER), readers, clocks)
        detach = detach_clause(detach_samples(), clocks, readers)
        self.assertEqual((clocks, readers), before)
        return start, detach

    def test_s2_a_declared_agent_needs_its_clock_in_start_and_detach(self):
        # DC-T10S2A-CLOCKS test 1, S2A-R-300 (Codex's matrix, facts.log l.35-50, 209-215): a load agent declared in
        # readers makes 'agent' a required clock source of the round; its key missing passed start_identity('input') and
        # detach_clause. One shared clocks table per row, given to both evaluators.
        required = ROUND_SOURCES + ('agent',)
        for name, readers, clocks, want in (
                ('agent declared, no agent key', READERS, dict(DETACH_CLOCKS), self.clock_fail(required, absent=['agent'])),
                ('agent declared, agent null', READERS, dict(DETACH_CLOCKS, agent=None), self.clock_fail(required, null=['agent'])),
                ('agent in another time namespace', READERS, dict(DETACH_CLOCKS, agent=OTHER_NS),
                 self.clock_fail(required, differs=['agent'])),
                ('no agent declared, three sources', NO_AGENT, dict(DETACH_CLOCKS), None),
                ('all four consistent', READERS, dict(AGENT_CLOCKS), None)):
            with self.subTest(row=name):
                start, detach = self.both(clocks, readers)
                if want is None:
                    self.assertEqual((start['status'], detach['status']), ('PASS', 'PASS'), (start, detach))
                else:
                    self.assertEqual(start, want)
                    self.assertEqual(detach, want)

    def test_s2_input_start_with_no_clocks_fails_clock_identity(self):
        # DC-T10S2A-CLOCKS test 2, S2A-R-300 (start_identity('input') accepted an empty clocks table): the input kind
        # has the round's sources too; none given is CLOCK_IDENTITY naming each required source absent.
        got = tui_judge.start_identity('input', starts('input', TIMER), NO_AGENT, {})
        self.assertEqual(got, self.clock_fail(ROUND_SOURCES, absent=['driver', 'lock_poller', 'proxy']))
        got = tui_judge.start_identity('input', starts('input', TIMER), READERS, {})
        self.assertEqual(got, self.clock_fail(ROUND_SOURCES + ('agent',), absent=['agent', 'driver', 'lock_poller', 'proxy']))

    def test_s2_event_start_needs_every_source_not_only_agent_and_driver(self):
        # DC-T10S2A-CLOCKS test 3, S2A-R-300 (the event kind compared agent and driver only): with the agent's clock
        # equal to the driver's, a missing proxy is absent=['proxy'] and a null lock poller null=['lock_poller'].
        required = ROUND_SOURCES + ('agent',)
        for clocks, want in (({'driver': CLOCK, 'agent': dict(CLOCK), 'lock_poller': CLOCK}, self.clock_fail(required, absent=['proxy'])),
                             (dict(AGENT_CLOCKS, lock_poller=None), self.clock_fail(required, null=['lock_poller'])),
                             ({'driver': CLOCK, 'agent': dict(CLOCK)}, self.clock_fail(required, absent=['lock_poller', 'proxy']))):
            with self.subTest(clocks=clocks):
                self.assertEqual(tui_judge.start_identity('event', starts('event', AGENT), READERS, clocks), want)

    def test_s2_a_malformed_agent_declaration_is_observation_invalid(self):
        # DC-T10S2A-CLOCKS test 4 (D1): readers['agent'] absent or null declares no load agent; present but not a
        # {pid, start_time} identity it is OBSERVATION_INVALID in both evaluators, never "no agent".
        for agent in ({'pid': 'x', 'start_time': 8000}, {'pid': 0, 'start_time': 8000}, {'pid': 400}, [400, 8000], 'agent',
                      True, {'pid': 400, 'start_time': '8000'}):
            with self.subTest(agent=agent):
                for got in self.both(dict(DETACH_CLOCKS), dict(NO_AGENT, agent=agent)):
                    self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)
        for readers in (NO_AGENT, dict(NO_AGENT, agent=None)):
            with self.subTest(readers=readers):
                start, detach = self.both(dict(DETACH_CLOCKS), readers)
                self.assertEqual((start['status'], detach['status']), ('PASS', 'PASS'), (start, detach))

    def test_s2_falsy_or_incomplete_agent_is_observation_invalid_in_start_and_detach(self):
        # S2A-R-400 (Y02): only an absent or null declaration means no load agent.
        want = ('FAIL', 'OBSERVATION_INVALID')
        for agent in ({}, [], False, 0, {'start_time': 8000}):
            with self.subTest(agent=agent):
                start, detach = self.both(dict(DETACH_CLOCKS), dict(NO_AGENT, agent=agent))
                self.assertEqual((self.reason(start), self.reason(detach)), (want, want), (start, detach))

    def test_s2_clock_identity_ignores_extra_metadata(self):
        # S2A-R-401 (Y06): only (boot_id, time_ns) identifies the clock.
        clocks = dict(DETACH_CLOCKS, lock_poller=dict(CLOCK, source='readback'))
        self.assertEqual(tui_judge.clock_check(clocks, NO_AGENT),
                         derive.result('PASS', sources=['driver', 'lock_poller', 'proxy']))

    def test_s2_empty_clock_fields_are_invalid_even_when_all_clocks_match(self):
        # S2A-R-401 (Y13): an empty field makes the clock invalid before any comparison with the driver.
        for field in ('boot_id', 'time_ns'):
            with self.subTest(field=field):
                clocks = dict(DETACH_CLOCKS, proxy=dict(CLOCK, **{field: ''}))
                self.assertEqual(tui_judge.clock_check(clocks, NO_AGENT),
                                 self.clock_fail(ROUND_SOURCES, invalid=['proxy']))
        clocks = {name: dict(CLOCK, time_ns='') for name in AGENT_CLOCKS}
        self.assertEqual(tui_judge.clock_check(clocks, READERS),
                         self.clock_fail(ROUND_SOURCES + ('agent',), invalid=['agent', 'driver', 'lock_poller', 'proxy']))

    def test_s2_clock_errors_sort_before_the_ten_name_limit_and_cut_at_80(self):
        # S2A-R-402 (Y04): the last two names received belong at the front of the diagnostic.
        clocks = dict(DETACH_CLOCKS)
        clocks.update({f'{k:02d}' + 'x' * 90: {} for k in reversed(range(12))})
        first_ten = [f'{k:02d}' + 'x' * 78 for k in range(10)]
        self.assertEqual(tui_judge.clock_check(clocks, NO_AGENT), self.clock_fail(ROUND_SOURCES, invalid=first_ten))

    def test_s2_clock_sources_include_the_optional_equal_agent(self):
        # S2A-R-402 (Y07): PASS lists every clock carried, even when the round declares no load agent.
        self.assertEqual(tui_judge.clock_check(AGENT_CLOCKS, NO_AGENT),
                         derive.result('PASS', sources=['agent', 'driver', 'lock_poller', 'proxy']))

    def test_s2_clock_check_tells_absent_null_invalid_and_differs_apart(self):
        # DC-T10S2A-CLOCKS D1, D2: ROUND_CLOCK_SOURCES is the one declaration (DETACH_CLOCK_SOURCES is gone);
        # required_clock_sources adds 'agent' only when the round declares one, whatever keys clocks has; clock_check
        # classifies every required or carried name: absent and null fail alike and are told apart, a malformed clock or
        # a non-string name is invalid, a valid clock other than the driver's differs; a source not required may be
        # absent or null, but a clock it carries must be the driver's (the sampler's too). Names sorted, each cut to 80
        # characters, at most 10 a list.
        self.assertEqual(tui_judge.ROUND_CLOCK_SOURCES, ROUND_SOURCES)
        self.assertFalse(hasattr(tui_judge, 'DETACH_CLOCK_SOURCES'))
        for readers, want in ((NO_AGENT, ROUND_SOURCES), (dict(NO_AGENT, agent=None), ROUND_SOURCES),
                              (READERS, ROUND_SOURCES + ('agent',))):
            with self.subTest(readers=readers):
                self.assertEqual(tui_judge.required_clock_sources(readers), want)
        self.assertEqual(tui_judge.clock_check(AGENT_CLOCKS, READERS), derive.result('PASS', sources=['agent', 'driver', 'lock_poller', 'proxy']))
        self.assertEqual(tui_judge.clock_check(dict(DETACH_CLOCKS, sampler=CLOCK, agent=None), NO_AGENT),
                         derive.result('PASS', sources=['driver', 'lock_poller', 'proxy', 'sampler']))
        required = ROUND_SOURCES + ('agent',)
        mixed = {'driver': CLOCK, 'proxy': None, 'lock_poller': {'boot_id': 'b'}, 7: CLOCK, 'sampler': OTHER_NS,
                 'extra': {'boot_id': '', 'time_ns': 'time:[1]'}, 'unused': None}
        for clocks, readers, want in (
                ('clocks', READERS, self.clock_fail(required, invalid=['clocks'])),
                (None, NO_AGENT, self.clock_fail(ROUND_SOURCES, invalid=['clocks'])),
                ([CLOCK], NO_AGENT, self.clock_fail(ROUND_SOURCES, invalid=['clocks'])),
                (mixed, READERS, self.clock_fail(required, absent=['agent'], null=['proxy'], invalid=['7', 'extra', 'lock_poller'],
                                                 differs=['sampler'])),
                (dict(DETACH_CLOCKS, agent=OTHER_NS), NO_AGENT, self.clock_fail(ROUND_SOURCES, differs=['agent'])),
                (dict(DETACH_CLOCKS, sampler=dict(CLOCK, boot_id='b2')), NO_AGENT, self.clock_fail(ROUND_SOURCES, differs=['sampler'])),
                (dict(AGENT_CLOCKS, driver=None), READERS,
                 self.clock_fail(required, null=['driver'], differs=['agent', 'lock_poller', 'proxy'])),
                (dict(AGENT_CLOCKS, driver=OTHER_NS), READERS, self.clock_fail(required, differs=['agent', 'lock_poller', 'proxy']))):
            with self.subTest(clocks=clocks, readers=readers):
                self.assertEqual(tui_judge.clock_check(clocks, readers), want)
        many = {f'{k:02d}' + 'x' * 90: {'boot_id': 'b'} for k in range(12)}
        got = tui_judge.clock_check(dict(DETACH_CLOCKS, **many), NO_AGENT)
        self.assertEqual(got['invalid'], [f'{k:02d}' + 'x' * 78 for k in range(10)], got)
        for readers in (dict(NO_AGENT, agent={'pid': 400}), None, [READERS]):
            with self.subTest(readers=readers):
                self.assertEqual(self.reason(tui_judge.clock_check(DETACH_CLOCKS, readers)), ('FAIL', 'OBSERVATION_INVALID'))

    def test_s2_start_and_detach_give_one_clock_verdict(self):
        # DC-T10S2A-CLOCKS test 7 (D2, D3): every evaluator that takes clocks gives clock_check's verdict, with its
        # lists, for the same (clocks, readers): start_identity('input') and detach_clause over the rows of tests 1-4
        # and D2; a PASS of clock_check leaves both to their other obligations (here all met: PASS).
        rows = [(READERS, dict(DETACH_CLOCKS)), (READERS, dict(DETACH_CLOCKS, agent=None)),
                (READERS, dict(DETACH_CLOCKS, agent=OTHER_NS)), (NO_AGENT, dict(DETACH_CLOCKS)), (READERS, dict(AGENT_CLOCKS)),
                (NO_AGENT, {}), (READERS, {}), (READERS, {'driver': CLOCK, 'agent': dict(CLOCK), 'lock_poller': CLOCK}),
                (READERS, dict(AGENT_CLOCKS, lock_poller=None)), (dict(NO_AGENT, agent={'pid': 'x', 'start_time': 8000}), dict(DETACH_CLOCKS)),
                (dict(NO_AGENT, agent=None), dict(DETACH_CLOCKS, agent=OTHER_NS)), (NO_AGENT, dict(DETACH_CLOCKS, proxy=OTHER_NS)),
                (READERS, None), (NO_AGENT, dict(DETACH_CLOCKS, sampler={'boot_id': 'b'})), (READERS, dict(AGENT_CLOCKS, driver=None))]
        for readers, clocks in rows:
            with self.subTest(readers=readers, clocks=clocks):
                check = tui_judge.clock_check(clocks, readers)
                start, detach = self.both(clocks, readers)
                if check['status'] == 'PASS':
                    self.assertEqual((start['status'], detach['status']), ('PASS', 'PASS'), (start, detach))
                else:
                    self.assertEqual(start, check)
                    self.assertEqual(detach, check)

    def test_s2_a_proxy_on_another_clock_differs_in_both_evaluators(self):
        # S2A-R-304, kills X14 (the proxy's clock required but never compared): a proxy in another time namespace is
        # CLOCK_IDENTITY with differs=['proxy'], in start_identity and in detach_clause alike.
        want = self.clock_fail(ROUND_SOURCES, differs=['proxy'])
        for got in self.both(dict(DETACH_CLOCKS, proxy=OTHER_NS), NO_AGENT):
            self.assertEqual(got, want)

    # -- m4/tui/record.json
    def record(self):
        clauses = {k: derive.result('NOT_RUN', 'NOT_DELIVERED') for k in CLAUSES}
        clauses.update(markers=tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches()}),
                       anchors=tui_judge.anchor_clause(anchors()), cache=tui_judge.cache_clause(cache([page('body', 0, MS)])),
                       start_identity=tui_judge.start_identity('input', starts('input', TUI), NO_AGENT, DETACH_CLOCKS))
        # DC-T10S2A-CLOCKS D3: the identities declare the load agent (null: none in this round) and the clocks carry a
        # key for every required source of those identities.
        return {'gate': False, 'mode': 'component', 'clauses': clauses,
                'detach': detach_clause(detach_samples()),
                'identities': {'timer': TIMER, 'renderer': TUI, 'host': None, 'agent': None},
                'clocks': {'driver': CLOCK, 'proxy': CLOCK, 'lock_poller': CLOCK, 'sampler': CLOCK, 'agent': None},
                'seconds': {'attach': 1.25, 'session': 0}, 'failures': []}

    def test_s2_tui_record_shape_binds_through_collect(self):
        record = self.record()
        self.assertEqual(record['clauses']['start_identity']['reason'], 'RENDERER_CLOCK')   # a FAIL keeps its shape
        self.assertEqual(tui_judge.record_problems(record), [])
        ev = tmpdir(self)
        raw = ev / 'm4/tui/samples/rss.jsonl'
        raw.parent.mkdir(parents=True)
        raw.write_text(json.dumps(tick(10 * S)) + '\n')
        keep = {k: v for k, v in os.environ.items() if k not in ('HOH_M4_EXEC_ID', 'HOH_M4_LOCKS', 'HOH_M4_STARTED_MONO')}
        with mock.patch.dict(os.environ, keep, clear=True):
            collect.subrecord(ev, 'tui', record, [raw])
            (read,) = collect.read_subcases(ev).values()
        self.assertEqual((read['subcase'], read['record'], [f['path'] for f in read['files']]),
                         ('tui', record, ['m4/tui/samples/rss.jsonl']))
        broken = []
        for change in (lambda r: r['clauses'].pop('cache'), lambda r: r['clauses'].update(extra=derive.result('PASS')),
                       lambda r: r['clauses'].update(rss={'status': 'FAIL'}),
                       lambda r: r['clauses'].update(rss={'status': 'PASS', 'reason': 'X'}),
                       lambda r: r.update(mode='gate'), lambda r: r.pop('detach'), lambda r: r.update(detach={'status': 'OK'}),
                       lambda r: r['identities'].update(timer={'pid': 0, 'start_time': 1}), lambda r: r['clocks'].pop('driver'),
                       lambda r: r['clocks'].update(agent={'boot_id': 'b'}), lambda r: r['seconds'].update(x=-1),
                       lambda r: r.update(failures=[3]), lambda r: r.update(extra=1)):
            r = self.record()
            change(r)
            broken.append(tui_judge.record_problems(r))
        self.assertTrue(all(broken), broken)

    def test_s2_tui_record_keys_are_the_literal_contract(self):
        # S2A-R-108, kills N16 (event renamed events), N17 (windows dropped) and N18 (failures renamed): the record's
        # keys and clauses are written out here (CLAUSES, RECORD_KEYS), never read from tui_judge; each one dropped or
        # renamed is a problem.
        self.assertEqual(sorted(tui_judge.TUI_CLAUSES), sorted(CLAUSES))
        self.assertEqual(sorted(tui_judge.RECORD_KEYS), sorted(RECORD_KEYS))
        record = self.record()
        self.assertEqual((sorted(record), sorted(record['clauses'])), (sorted(RECORD_KEYS), sorted(CLAUSES)))
        self.assertEqual(tui_judge.record_problems(record), [])
        for key in RECORD_KEYS:
            for change in ('drop', 'rename'):
                with self.subTest(key=key, change=change):
                    r = self.record()
                    value = r.pop(key)
                    if change == 'rename':
                        r[key + 's'] = value
                    self.assertTrue(tui_judge.record_problems(r), r)
        for clause in CLAUSES:
            for change in ('drop', 'rename'):
                with self.subTest(clause=clause, change=change):
                    r = self.record()
                    value = r['clauses'].pop(clause)
                    if change == 'rename':
                        r['clauses'][clause + 's'] = value
                    self.assertTrue(tui_judge.record_problems(r), r)

    def test_s2_tui_record_identities_are_the_literal_contract(self):
        # DC-T10S2A-CLOCKS test 5 (D3): the record declares the round's roles, the load agent included (null: no load
        # agent in this round). RECORD_IDENTITIES is pinned as the literal ('timer', 'renderer', 'host', 'agent'), never
        # read from tui_judge; each identity dropped or renamed, or the agent's malformed, is a problem.
        self.assertEqual(sorted(tui_judge.RECORD_IDENTITIES), sorted(RECORD_IDENTITIES))
        record = self.record()
        self.assertEqual(sorted(record['identities']), sorted(RECORD_IDENTITIES))
        self.assertEqual(tui_judge.record_problems(record), [])
        for key in RECORD_IDENTITIES:
            for change in ('drop', 'rename'):
                with self.subTest(key=key, change=change):
                    r = self.record()
                    value = r['identities'].pop(key)
                    if change == 'rename':
                        r['identities'][key + 's'] = value
                    self.assertTrue(tui_judge.record_problems(r), r)
        for agent in (AGENT, None):
            r = self.record()
            r['identities']['agent'] = agent
            self.assertEqual(tui_judge.record_problems(r), [], agent)
        for agent in ({'pid': 'x', 'start_time': 8000}, [400, 8000], {'pid': 400}):
            with self.subTest(agent=agent):
                r = self.record()
                r['identities']['agent'] = agent
                self.assertTrue(any(p.startswith('identities') for p in tui_judge.record_problems(r)), tui_judge.record_problems(r))

    def test_s2_tui_record_clocks_have_every_required_source(self):
        # DC-T10S2A-CLOCKS test 5 (D3): clocks has a key for every source in required_clock_sources of the record's
        # identities (the agent's identity decides 'agent'), each a clock or null. A missing key is a shape problem
        # naming it; a required key with an explicit null is none (the evaluators fail it).
        r = self.record()
        r['identities']['agent'] = AGENT
        self.assertEqual(tui_judge.record_problems(r), [])   # the fixture's 'agent': None key: present, null
        del r['clocks']['agent']
        self.assertEqual(tui_judge.record_problems(r), ['clocks: missing key agent'])
        r['identities']['agent'] = None   # no load agent declared: the agent's clock is not required
        self.assertEqual(tui_judge.record_problems(r), [])
        for source in ROUND_SOURCES:
            for agent in (None, AGENT):
                with self.subTest(missing=source, agent=agent):
                    r = self.record()
                    r['identities']['agent'] = agent
                    del r['clocks'][source]
                    problems = tui_judge.record_problems(r)
                    self.assertIn(f'clocks: missing key {source}', problems)
        r = self.record()
        r['identities']['agent'] = AGENT
        r['clocks'] = dict.fromkeys(ROUND_SOURCES + ('agent',))   # every required key, each null
        self.assertEqual(tui_judge.record_problems(r), [])

    def test_s2_tui_record_seconds_of_any_integer_size_give_a_list(self):
        # S2A-R-302: Python's json reads an integer of any size, and math.isfinite(10**309) raised OverflowError instead
        # of record_problems giving a list. An integer is finite (only checked non-negative); a float is checked finite.
        for value, ok in ((10**309, True), (0, True), (1e308, True), (-10**309, False), (-1, False), (float('inf'), False)):
            with self.subTest(digits=len(str(value)), sign=str(value)[:1], ok=ok):
                r = self.record()
                r['seconds']['huge'] = value
                r = json.loads(json.dumps(r))
                problems = tui_judge.record_problems(r)
                self.assertEqual(problems == [], ok, problems)

    def test_s2_non_finite_inside_nested_lists_fails(self):
        # S2A-R-304, kills X08 (a list inside a list not scanned): a NaN or an infinity in a list nested in a list is
        # OBSERVATION_INVALID for every evaluator, as anywhere else in its input.
        for bad in (float('nan'), float('inf')):
            nested = [[1, [bad]]]
            rs = reaches()
            rs[0]['detail'] = nested
            facts = anchors()
            facts['edits'][0]['notes'] = nested
            calls = {'rss': lambda: self.rss([dict(t, extra=nested) if k == 3 else t for k, t in enumerate(ticks())]),
                     'markers': lambda: tui_judge.marker_clause({'nonce': NONCE, 'reaches': rs}),
                     'anchors': lambda: tui_judge.anchor_clause(facts),
                     'cache': lambda: tui_judge.cache_clause(cache([page('body', 0, MS, extra=nested)])),
                     'start': lambda: tui_judge.start_identity('input', [dict(s, extra=nested) for s in starts('input', TIMER)],
                                                               NO_AGENT, DETACH_CLOCKS)}
            for name, call in calls.items():
                with self.subTest(bad=bad, evaluator=name):
                    got = call()
                    self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)
                    self.assertIn('non-finite', got['error'], got)

    def test_s2_non_finite_numbers_fail_records_and_facts(self):
        # S2A-R-109: NaN and the infinities (which Python's json reads and writes) are no observation. record_problems
        # names one anywhere in the record (Codex: seconds NaN or inf gave []); every evaluator fails
        # OBSERVATION_INVALID on one anywhere in its input, also in a field it does not otherwise judge.
        for bad in (float('nan'), float('inf'), float('-inf')):
            for change in (lambda r: r['seconds'].update(attach=bad), lambda r: r['clauses']['cache'].update(pages=bad),
                           lambda r: r['detach'].update(max_ns=bad)):
                with self.subTest(bad=bad):
                    r = self.record()
                    change(r)
                    self.assertTrue(any('non-finite' in p for p in tui_judge.record_problems(r)), tui_judge.record_problems(r))
            starts_nan = starts('input', TIMER)
            starts_nan[1]['start_mono_ns'] = bad
            rs = reaches()
            rs[0]['detail_ns'] = bad
            facts = anchors()
            facts['round_trips'][0]['after'] = dict(anchor(), row=bad)
            samples = detach_samples()
            samples[1]['note_s'] = bad
            calls = {'rss': lambda: self.rss([dict(t, slot=bad) if k == 3 else t for k, t in enumerate(ticks())]),
                     'markers': lambda: tui_judge.marker_clause({'nonce': NONCE, 'reaches': rs}),
                     'anchors': lambda: tui_judge.anchor_clause(facts),
                     'cache': lambda: tui_judge.cache_clause(cache([page('body', 0, MS, headers=bad)])),
                     'detach': lambda: detach_clause(samples),
                     'start': lambda: tui_judge.start_identity('input', starts_nan, READERS, {'driver': CLOCK})}
            for name, call in calls.items():
                with self.subTest(bad=bad, evaluator=name):
                    got = call()
                    self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)
                    self.assertIn('non-finite', got['error'], got)

    def test_s2_derive_rows_identical_in_gate_mode_with_a_complete_admission(self):
        # S2A-R-111, kills N30 (a row only in gate mode): the successful gate path (Codex's verify.py construction: the
        # reference, admission and teardown records, all eight SSE rows, HOH_M4_LOCKS set) derives the same bytes with
        # no TUI record and with one in gate or component mode of each status; TEST-064-02 and TEST-015-05 stay
        # NOT_DELIVERED. Synthetic component facts, never release evidence.
        seqs = list(range(1, derive.LOAD_COUNT + 1))
        facts = {'status': 'PASS', 'committed_seqs': seqs, 'received_seqs': seqs,
                 'clock': {'agent_boot_id': 'b', 'driver_boot_id': 'b', 'agent_time_ns': 'time:[1]', 'driver_time_ns': 'time:[1]'},
                 'auth': {'valid': 200, 'missing': 403, 'wrong': 403, 'host': 403}}
        bycase = {'sse_fast': dict(facts, inputs=[{'accepted_seq': i, 'queued_seq': i + 100, 'rejected_seq': i + 200} for i in seqs[:100]],
                                   kinds={'tool': 1, 'decision': 1, 'acceptance': 1}),
                  'sse_slow': dict(facts, paused_mono=10, resumed_mono=40, load_started_mono=0, eof=False, rst=False,
                                   max_pending_items=500, max_pending_bytes=1048576, oversized_events=0),
                  'sse_reconnect': dict(facts, last_seq=5000, last_event_id=5000, marker_at_disconnect=5000),
                  'sse_conflict': dict(facts, after=1, last_event_id=2, http_status=409, code='CONFLICT')}
        lines = {(sub, path): b''.join((json.dumps({'path': path, 'subscenario': sub, 'seq': n, 'marker': n, 'emit_mono_ns': n * 100,
                                                    'receive_mono_ns': n * 100 + 9, 'latency_ns': 9}) + '\n').encode() for n in seqs)
                 for sub in ('sse_fast', 'sse_slow') for path in derive.PATHS}
        debug = [{'schema_version': '1.0', 'test_id': t, 'name': n, 'status': 'PASS'} for t, q in derive.REQUIRED.items()
                 for n in q['debug']]

        def derived(gate, status):
            # Keep the success-path control complete after Q12 adds the eight T05 obligations.
            from test_m4measure import compared_reference
            from test_m4measure_paste import place as place_paste
            from test_m4measure_t05 import Release
            ev, rec = Release.gate(self)
            collect.subrecord(ev, 't05', rec, sorted((ev / 'm4/t05/expected').iterdir()))
            place_paste(ev)   # TEST-015-03's release sub-case, delivered since M4-T07 S5b
            for name, more in (('reference', compared_reference()), ('admission', {'ok': True, 'verdict': {'status': 'OK'}}),
                               ('teardown', {'ok': True})):
                collect.subrecord(ev, name, dict(gate=True, mode='gate', **more), [])
            for path in derive.PATHS:
                rows = []
                for sub, f in bycase.items():
                    row = {'path': path, 'subscenario': sub, 'facts': f}
                    if (sub, path) in lines:
                        name = f'm4/sse/{sub}-{path}.jsonl'
                        (ev / name).parent.mkdir(parents=True, exist_ok=True)
                        (ev / name).write_bytes(lines[sub, path])
                        row['samples'] = {'path': name, 'sha256': collect.sha256_file(ev / name)}
                    rows.append(row)
                collect.bound_json(ev, ev / 'm4/sse' / f'{path}.json', {'rows': rows})
            (ev / 'test-results.jsonl').write_text(''.join(json.dumps(r) + '\n' for r in debug))
            if status:
                raw = ev / 'm4/tui/samples/synthetic.jsonl'
                raw.parent.mkdir(parents=True)
                raw.write_text('{"synthetic": true}\n')
                record = dict(self.record(), gate=gate, mode='gate' if gate else 'component')
                record['clauses'] = {k: derive.result(status, None if status == 'PASS' else 'RSS_IDLE') for k in CLAUSES}
                self.assertEqual(tui_judge.record_problems(record), [])
                collect.subrecord(ev, 'tui', record, [raw])
            with mock.patch.dict(os.environ, dict(HOH_M4_LOCKS='set')):
                try:
                    code = collect.derive_files(ev, lambda _t: None)
                except collect.CollectError as exc:
                    self.fail(f'complete gate fixture refused: {exc}')
            return code, (ev / 'test-results.jsonl').read_bytes()

        without = derived(None, None)
        code, data = without
        rows = [json.loads(line) for line in data.splitlines()]
        self.assertEqual(code, 0, rows)
        self.assertEqual([r for r in rows if r['status'] not in ('PASS', 'SKIPPED')], [], rows)
        skipped = {r['test_id']: json.loads(r['detail']).get('reason') for r in rows if r['status'] == 'SKIPPED'}
        self.assertEqual((skipped.get('TEST-064-02'), skipped.get('TEST-015-05')), ('NOT_DELIVERED', 'NOT_DELIVERED'), rows)
        for gate in (True, False):
            for status in ('PASS', 'FAIL', 'NOT_RUN'):
                with self.subTest(gate=gate, status=status):
                    self.assertEqual(derived(gate, status), without)

    def test_s2_derive_rows_identical_with_and_without_a_tui_subcase(self):
        # derive.REQUIRED keeps release None for TEST-015-05 and TEST-064-02, and derive_files writes the same rows
        # whether or not m4/tui/record.json holds clauses, PASS or FAIL (S4 wires them).
        for t in ('TEST-015-05', 'TEST-064-02'):
            self.assertEqual((derive.REQUIRED[t]['owner'], derive.REQUIRED[t]['release']), ('M4-T10', None), t)
        debug = [{'schema_version': '1.0', 'test_id': t, 'name': n, 'status': 'PASS'} for t, q in derive.REQUIRED.items()
                 for n in q['debug']]

        def rows(status):
            ev = tmpdir(self)
            collect.begin(ev)
            (ev / 'test-results.jsonl').write_text(''.join(json.dumps(r) + '\n' for r in debug))
            if status:
                raw = ev / 'm4/tui/ticks.jsonl'
                raw.parent.mkdir(parents=True)
                raw.write_text('{}\n')
                record = self.record()
                record['clauses'] = {k: derive.result(status, None if status == 'PASS' else 'RSS_IDLE') for k in CLAUSES}
                collect.subrecord(ev, 'tui', record, [raw])
            code = collect.derive_files(ev, lambda _t: None)
            return code, (ev / 'test-results.jsonl').read_text()
        for extra in ({}, {'HOH_M4_LOCKS': 'set'}):
            keep = {k: v for k, v in os.environ.items() if k not in ('HOH_M4_EXEC_ID', 'HOH_M4_LOCKS', 'HOH_M4_STARTED_MONO')}
            with self.subTest(wrapped=bool(extra)), mock.patch.dict(os.environ, dict(keep, **extra), clear=True):
                without = rows(None)
                names = [json.loads(line)['name'] for line in without[1].splitlines()]
                self.assertIn('m4_measure::not_delivered', names)
                for status in ('PASS', 'FAIL'):
                    self.assertEqual(rows(status), without, status)



# ---- S2-B: tui_path.py, the release TUI path's launch, readback and facts ------------------------------------------
import private, tui_path  # noqa: E402
from private import SetupError  # noqa: E402


# ---- S2-B fix 4 (DC-T10S2B-OBS r4): the primitive logs, their one-pass derivation, the converters ------------------
# The fix-3 record schema (SCHEMA, RELATIONS, evidence, the summary records) is gone (P1, P2): its classes lapse with
# it. The logs here are built line by line as proxy.rs and tui.rs write them; the real logs are the component tests'
# (crates/hoh-app/tests/m4measure_tui.rs), which assert every converter on them and the generated corruptions.
from dataclasses import FrozenInstanceError  # noqa: E402

BOOT_ID = '5b1c0000-0000-4000-8000-000000000001'
TIME_NS = 'time:[4026531834]'
PROXY_ID = (900, 91)


class Log:
    """A log of primitive observations: seq from 0, mono_ns non-decreasing, `of` an earlier seq."""

    def __init__(self):
        self.lines, self.t = [], 0

    def add(self, kind, at=None, of=None, **fields):
        if at is not None:
            assert at >= self.t, (kind, at, self.t)
            self.t = at
        line = {'seq': len(self.lines), 'mono_ns': self.t, 'kind': kind}
        if of is not None:
            line['of'] = of
        line.update(fields)
        self.lines.append(line)
        return line['seq']


class ProxyLog(Log):
    """proxy.rs's log: a connection's accept, connect, client reads and host writes as cumulative offsets, a request's
    line, head and command, a response's head, body offsets, events and end, the connection's ends, the stop."""

    HEAD = 60   # a synthetic response head's wire bytes (B4: a response's wire_bytes are its head and its body)

    def __init__(self, at=1 * S, ident=PROXY_ID, peer=500):
        super().__init__()
        self.peer = peer                 # the process that connects: DriverLog's first TUI
        self.read, self.written = {}, {}
        self.conn_of, self.decoded, self.open, self.sums = {}, {}, {}, {}
        self.add('begin', at, pid=ident[0], start_time=ident[1], boot_id=BOOT_ID, time_ns=TIME_NS)

    def add(self, kind, at=None, of=None, **fields):
        """A line as proxy.rs writes it, with r6's fields (B4) the proxy's Env totals would give: the capture cap,
        a response's framing, a body end's wire and decoded bytes, a relay end's totals (so B4's relations hold)."""
        if kind == 'begin':
            fields.setdefault('capture_cap', tui_path.CAPTURE_CAP)
            fields.setdefault('cap_option', False)
            fields.setdefault('capture', 'on')
        elif kind == 'accept':
            fields.setdefault('peer', self.peer)
        elif kind == 'response':
            fields.setdefault('framing', 'chunked')
            fields.setdefault('declared_len', None)
        elif kind == 'body_end':
            fields.setdefault('wire_bytes', self.HEAD + self.decoded.get(of, 0))
            fields.setdefault('decoded_bytes', self.decoded.get(of, 0))
        elif kind == 'relay_end':
            s = self.sums.get(of, {'read': 0, 'written': 0, 'heads': 0, 'wire': 0})
            unfinished = sum(self.HEAD + self.decoded.get(r, 0) for r in self.open if self.conn_of[r] == of)
            out = s['wire'] + unfinished
            for name, value in (('client_read', s['read']), ('host_written', s['written']), ('host_read', out),
                                ('client_written', out), ('unfinished_response', unfinished),
                                ('unfinished_request', s['read'] - s['heads'])):
                fields.setdefault(name, value)
        seq = super().add(kind, at, of, **fields)
        if kind in ('client_read', 'host_write'):
            self.sums.setdefault(of, {'read': 0, 'written': 0, 'heads': 0, 'wire': 0})[
                'read' if kind == 'client_read' else 'written'] = fields['offset']
        elif kind == 'request':
            self.conn_of[seq] = of
        elif kind == 'request_head':
            self.sums[self.conn_of[of]]['heads'] += fields['length']
        elif kind == 'response':
            self.conn_of[seq] = self.conn_of[of]
            self.open[seq] = True
        elif kind == 'body':
            self.decoded[of] = fields['offset']
        elif kind == 'body_end':
            self.open.pop(of, None)
            self.sums[self.conn_of[of]]['wire'] += fields['wire_bytes']
        return seq

    def conn(self, at=None, **peer):
        c = self.add('accept', at, **peer)
        self.add('connect', of=c)
        self.read[c] = self.written[c] = 0
        return c

    def request(self, c, target, at=None, method='GET', length=100, rng=None, command=None, deliver=True):
        path, _, q = target.partition('?')
        query = dict(x.split('=', 1) for x in q.split('&')) if q else {}
        self.read[c] += length
        self.add('client_read', at, of=c, offset=self.read[c])
        r = self.add('request', of=c, method=method, path=path, query=query, query_repeated=[])
        self.add('request_head', of=r, length=length, range=rng)
        if command is not None:
            self.add('command', of=r, name=command[0], command_id=command[1])
        if deliver:
            self.deliver(c)
        return r

    def deliver(self, c, at=None):
        self.written[c] = self.read[c]
        self.add('host_write', at, of=c, offset=self.written[c])

    def response(self, r, at=None, status=200, media='json', body=0, end=True, items=None, watermark=None):
        p = self.add('response', at, of=r, status=status, media=media)
        self.bytes = body
        if body:
            self.add('body', of=p, offset=body)
        if end:
            self.add('body_end', of=p, items=items, watermark=watermark)
        return p

    def event(self, p, ident, at=None, data=40, text=8, sha256='0' * 64, **said):
        """`said`: what the event's data says of itself, where it is no plain public message of the Run."""
        self.bytes += data + 10
        self.add('body', at, of=p, offset=self.bytes)
        return self.add('event', of=p, id=ident, data_bytes=data, data_sha256=sha256, json=True, text_bytes=text, **{**dict(
            event_seq=int(ident), run='r1', attempt='a1', event='public.message', native=None, marker=None, boundary=None), **said})

    def close(self, c, at=None):
        """The client's half close passed on, then the host's end passed on, then the relay's end."""
        self.add('client_eof', at, of=c)
        self.add('host_shut', of=c)
        self.add('host_eof', of=c)
        self.add('client_shut', of=c)
        self.add('relay_end', of=c)

    def end(self, at, open_conns=()):
        self.add('stop', at)
        for c in open_conns:
            self.add('relay_end', of=c)
        self.add('swap_back', restored=True)
        self.add('exit', status=0)


class DriverLog(Log):
    """tui.rs's log: the driver, its plan and proxy, the release, phases, the attach and first screen, the TUI
    published and registered, inputs with their chunks, frames, outcomes, settles and checks, the detach's lines
    (tui/detach.rs), the teardown."""

    def __init__(self, k=0, at=500 * MS, bound=2 * S, proxy=PROXY_ID, tui=None, driver=None):
        super().__init__()
        self.tui = tui or {'unit': 'hoh-m4-tui-x1-1', 'pid': 500 + k, 'start_time': 77 + k}
        self.bound, self.offset = bound, 0
        pid, start = driver or (300 + k, 40 + k)
        self.add('begin', at, pid=pid, start_time=start, boot_id=BOOT_ID, time_ns=TIME_NS,
                 capture_cap=tui_path.DRIVER_CAPTURE_CAP, cap_option=False, capture='on')
        self.add('plan', of=0, bound_ns=bound, settle_ns=300 * MS)
        self.proxy = self.add('proxy', 1050 * MS, of=0, pid=proxy[0], start_time=proxy[1])
        self.release = self.add('release', 1100 * MS, of=0)
        self.phase('80x24')

    def phase(self, size, at=None):
        self.size = size
        self.phase_line = self.add('phase', at, of=0, size=size)

    def chunk(self, at):
        self.offset += 100
        seq = self.add('out', at, read_ns=at - MS, offset=self.offset)
        self.parsed_at = self.lines[-1]['mono_ns']
        return seq

    def settle(self, at, of):
        """A quiet settle with its stable time: the last chunk's parse (C7.3)."""
        return self.add('settle', at, of=of, outcome='quiet', stable_mono_ns=self.parsed_at)

    def frame(self, of, editor, end='show_cup', event=None):
        """`event`: the seq its status field names."""
        rows = int(self.size.split('x')[1])
        return self.add('frame', of=of, end=end, size=self.size, cursor=[rows - 2, len(editor)], editor=editor, event_seq=event)

    def attach(self, at=1200 * MS, first=1300 * MS, stable=1700 * MS, child_pid=None, registered=None):
        self.attach_line = self.add('attach', at, of=self.release)
        self.child = self.add('child', of=self.attach_line, pid=self.tui['pid'] if child_pid is None else child_pid)
        self.chunk(first)
        f = self.frame(self.phase_line, '>')
        self.add('outcome', of=f, status='seen')
        self.settle(stable, self.attach_line)
        t = self.add('tui', of=self.child, **self.tui)
        self.add('registered', of=t, **(registered or self.tui))
        self.add('check', of=self.attach_line, ok=True)

    def key(self, key, editor, at, latency=20 * MS, status='seen', check=True):
        i = self.add('input', at, of=self.phase_line, key=key, expected=editor, single_line=True)
        if status == 'timeout':
            self.add('timeout', at + self.bound, of=i)
            self.chunk(at + self.bound + 10 * MS)
            self.frame(self.phase_line, editor)
            self.settle(at + self.bound + 400 * MS, i)
        else:
            self.chunk(at + latency)
            f = self.frame(i, editor)
            self.add('outcome', of=f, status=status)
            if status == 'late':
                self.settle(at + latency + 400 * MS, i)
        if check:
            self.add('check', of=i, ok=True)
        return i

    def end_phase(self, at):
        self.settle(at, self.phase_line)

    def detach(self, enter, took=400 * MS, restore=300 * MS, poll=70, choice='脱离'):
        """The Enter on the last frame, the restore in the TUI's last chunk, its own end."""
        frame = [x['seq'] for x in self.lines if x['kind'] == 'frame'][-1]
        e = self.add('enter', enter, of=frame, choice=choice, poll=poll)
        self.add('entered', enter + 10_000, of=e)
        steps = [(restore, lambda: (self.chunk(enter + restore), self.add('restore', of=self.child))),
                 (took, lambda: self.add('left', enter + took, of=self.child, exit=0, signal=None,
                                         start_time=self.tui['start_time']))]
        for _, step in sorted(steps, key=lambda x: x[0]):
            step()
        self.exit_at = self.t + MS

    def finish(self, proxy_end):
        """The teardown in B8's order (R4 `run.stop_order`): a proxy log that ends where this one stands stops no earlier than
        the TUI ended."""
        at = getattr(self, 'exit_at', None) or self.t
        self.add('hangup', max(at - MS, self.t), of=0, master_closed=True)
        self.add('tui_exit', at, of=self.child, exit=0, signal=None, killed=False)
        self.add('proxy_exit', max(proxy_end, self.t) + MS, of=self.proxy, exit=0, signal=None, killed=False)
        self.add('exit', status=0)


ENTER = 9 * S


def valid_run(k=0, inputs=2, enter=ENTER, send=True, ident=PROXY_ID):
    """One run's two logs (k: the run's own driver and TUI): attach 1.2 s, first screen 1.3 s, stable 1.7 s; the
    getRun (watermark 5), a body page, a descriptor page and the event stream (events 6 and 7) in the attach window;
    `inputs` keys per size (80x24 then 180x40, the first of 180x40 its resize); the detach's Enter at `enter`,
    and a SendInput started 100 ms before it and answered 200 ms after, unless `send` is false."""
    p, d = ProxyLog(ident=ident, peer=500 + k), DriverLog(k=k, proxy=ident)
    d.attach()
    a = p.conn(1250 * MS)
    r = p.request(a, '/v1/runs/r1')
    p.response(r, 1260 * MS, body=40, watermark=5)
    p.close(a, 1270 * MS)
    b = p.conn(1300 * MS)
    r = p.request(b, '/v1/artifacts/a1', rng=[0, 1023])
    p.response(r, 1310 * MS, status=206, media='other', body=1024)
    p.close(b, 1320 * MS)
    c = p.conn(1330 * MS)
    r = p.request(c, '/v1/runs/r1/timeline?limit=200')
    p.response(r, 1340 * MS, body=300, items=3)
    p.close(c, 1350 * MS)
    e = p.conn(1400 * MS)
    r = p.request(e, '/v1/events?after=5')
    stream = p.response(r, 1410 * MS, media='sse', end=False)
    p.event(stream, '6', 1450 * MS)
    p.event(stream, '7', 1500 * MS)
    at = 2 * S
    for size in ('80x24', '180x40'):
        if size != '80x24':
            d.phase(size, at)
            d.key('resize', '> ' + 'k' * n, at + 10 * MS)
            at += 50 * MS
        for j in range(inputs - (size != '80x24')):
            n = len([x for x in d.lines if x['kind'] == 'input' and x['key'] != 'resize']) + 1
            d.key('char', '> ' + 'k' * n, at)
            at += 50 * MS
        d.end_phase(at)
        at += 400 * MS
    enter = max(enter, at + 200 * MS)
    if send:
        s = p.conn(enter - 100 * MS)
        r = p.request(s, '/v1/commands', method='POST', length=180, command=('SendInput', f'c{k}'))
        p.response(r, enter + 200 * MS, body=2)
        p.close(s, enter + 250 * MS)
    d.detach(enter)
    p.end(enter + 600 * MS, open_conns=(e,))
    d.finish(p.t)
    return p.lines, d.lines


def derived(proxy, driver):
    """The Model of a run with these logs: read_run's over a bound directory holding them (C15, R-1900), never the
    derivation's own."""
    from test_m4measure_rebound import placed     # late: it takes its run from the modules that import this one
    return placed(proxy, driver)


def model(proxy, driver):
    return derived(copy.deepcopy(proxy), copy.deepcopy(driver))


def renumber(lines):
    """`lines` with seq renumbered from 0 and every `of` pointed at its line's new seq (an edited log stays a log)."""
    new = {line['seq']: k for k, line in enumerate(lines)}
    out = []
    for k, line in enumerate(lines):
        line = dict(line, seq=k)
        if 'of' in line:
            line['of'] = new.get(line['of'], line['of'])
        out.append(line)
    return out


def nth(lines, kind, n=0):
    return [x for x in lines if x['kind'] == kind][n]


def edit(lines, which, n=0, /, **fields):
    lines = copy.deepcopy(lines)
    nth(lines, which, n).update(fields)
    return lines


def drop(lines, pred):
    return renumber([x for x in lines if not pred(x)])


def insert(lines, after, line):
    """`line` inserted after the line of seq `after` (its mono_ns that line's), then renumbered."""
    k = next(i for i, x in enumerate(lines) if x['seq'] == after)
    line = dict(line, seq=-1, mono_ns=lines[k]['mono_ns'])
    return renumber(lines[:k + 1] + [line] + lines[k + 1:])


def is_invalid(test, m, *words):
    test.assertTrue(m.invalid, m)
    text = ' '.join(m.invalid)
    for w in words:
        test.assertIn(w, text)


PINNED_GRAMMAR = {
    'proxy': {'begin': (['pid', 'start_time', 'boot_id', 'time_ns', 'capture_cap', 'cap_option',
                         'capture'], ()),
              'accept': (['peer'], ()),
              'connect': ([], ('accept',)), 'connect_failed': (['why'], ('accept',)),
              'client_read': (['offset'], ('accept',)), 'host_write': (['offset'], ('accept',)),
              'request': (['method', 'path', 'query', 'query_repeated'], ('accept',)),
              'request_head': (['length', 'range'], ('request',)),
              'command': (['name', 'command_id'], ('request',)),
              'response': (['status', 'media', 'framing', 'declared_len'], ('request',)),
              'body': (['offset'], ('response',)),
              'event': (['id', 'data_bytes', 'data_sha256', 'json', 'text_bytes', 'event_seq', 'run', 'attempt', 'event', 'native',
                         'marker', 'boundary'], ('response',)),
              'body_end': (['items', 'watermark', 'wire_bytes', 'decoded_bytes'], ('response',)),
              'invalid': (['why'], ('accept', 'request', 'response')),
              'stray': (['side', 'bytes'], ('accept',)), 'client_eof': ([], ('accept',)),
              'client_close': ([], ('accept',)), 'host_shut': ([], ('accept',)), 'host_eof': ([], ('accept',)),
              'client_shut': ([], ('accept',)),
              'relay_end': (['client_read', 'host_written', 'host_read', 'client_written', 'unfinished_response',
                             'unfinished_request'], ('accept',)), 'stop': ([], ()),
              'swap_back': (['restored'], ()), 'exit': (['status'], ())},
    'driver': {'begin': (['pid', 'start_time', 'boot_id', 'time_ns', 'capture_cap', 'cap_option',
                         'capture'], ()),
               'plan': (['bound_ns', 'settle_ns'], ('begin',)), 'proxy': (['pid', 'start_time'], ('begin',)),
               'release': ([], ('begin',)), 'phase': (['size'], ('begin',)), 'attach': ([], ('release',)),
               'child': (['pid'], ('attach',)), 'tui': (['unit', 'pid', 'start_time'], ('child',)),
               'registered': (['unit', 'pid', 'start_time'], ('tui',)),
               'input': (['key', 'expected', 'single_line'], ('phase',)), 'out': (['read_ns', 'offset'], ()),
               'frame': (['end', 'size', 'cursor', 'editor', 'event_seq'], ('input', 'phase')),
               'outcome': (['status'], ('frame',)), 'timeout': ([], ('input',)),
               'settle': (['outcome', 'stable_mono_ns'], ('attach', 'input', 'phase')), 'check': (['ok'], ('attach', 'input')),
               'sight': (['what', 'view', 'via', 'name', 'row', 'text', 'block', 'grapheme_offset', 'event_seq'], ('frame',)),
               'enter': (['choice', 'poll'], ('frame',)), 'entered': ([], ('enter',)), 'restore': ([], ('child',)),
               'left': (['exit', 'signal', 'start_time'], ('child',)), 'hangup': (['master_closed'], ('begin',)),
               'tui_exit': (['exit', 'signal', 'killed'], ('child',)),
               'proxy_exit': (['exit', 'signal', 'killed'], ('proxy',)), 'stop': (['why'], ()),
               'exit': (['status'], ())},
}


class T10S2BFix4Logs(unittest.TestCase):
    """P1: each producer's declared kinds and fields; R-509's one registration projection; `load`'s generic
    invariants."""

    def test_s2b_requests_are_classified_by_route(self):
        table = {('GET', '/v1/runs/r1'): 'run', ('GET', '/v1/events'): 'events',
                 ('POST', '/v1/commands'): 'command', ('GET', '/v1/artifacts/a1'): 'body',
                 ('GET', '/v1/runs/r1/events'): 'descriptors', ('GET', '/v1/runs/r1/timeline'): 'descriptors',
                 ('GET', '/v1/timeline'): 'descriptors', ('GET', '/v1/project/events'): 'descriptors',
                 ('GET', '/v1/runs/r1/inputs'): 'other', ('GET', '/healthz'): 'other',
                 ('GET', '/v1/artifacts/a1/search'): 'other', ('POST', '/v1/runs/r1'): 'other'}
        for (method, path), kind in table.items():
            with self.subTest(method=method, path=path):
                self.assertEqual(tui_path.classify(method, path), kind)

    def test_s2b_fix4_the_grammar_pins_each_producers_kinds_and_fields(self):
        # A stored summary (a total, an end, a count on a line) is a field or a kind this pin does not hold (the
        # "stored summary read again" mutant adds one): P1 allows only primitive observations.
        got = {producer: {kind: ([f.name for f in k.fields], k.of) for kind, k in kinds.items()}
               for producer, kinds in tui_path.GRAMMAR.items()}
        self.assertEqual(got, PINNED_GRAMMAR)
        self.assertEqual(tui_path.BASE, ('seq', 'mono_ns', 'kind', 'of'))

    def test_s2b_fix4_the_registration_is_one_projection(self):
        # R-509: tui_readback's writer and the driver log's `registered` kind read one declaration.
        value = tui_path.registration('hoh-m4-tui-x1-1', '500', '77')
        self.assertEqual(value, {'unit': 'hoh-m4-tui-x1-1', 'pid': 500, 'start_time': 77})
        self.assertEqual(list(value), [f.name for f in tui_path.REGISTRATION])
        self.assertEqual(tui_path.GRAMMAR['driver']['registered'].fields, tui_path.REGISTRATION)
        self.assertTrue(all(tui_path._ok(f, value[f.name]) for f in tui_path.REGISTRATION))

    def test_s2b_fix4_load_checks_the_generic_invariants(self):
        proxy, driver = valid_run()
        for producer, raw in (('proxy', proxy), ('driver', driver)):
            lines, problems = tui_path.load(copy.deepcopy(raw), producer)
            self.assertEqual((len(lines), problems), (len(raw), ()))
            self.assertTrue(all(isinstance(x, tui_path.Line) for x in lines))
        cases = {
            'not a list': None, 'empty': [],
            'not an object': proxy[:1] + [7] + proxy[2:],
            'undeclared kind': edit(proxy, 'accept', kind='summary'),
            'an undeclared key': edit(proxy, 'accept', total=1),
            'a declared key missing': [{k: v for k, v in x.items() if k != 'offset'} if x['kind'] == 'client_read'
                                       else x for x in proxy],
            'seq not its index': edit(proxy, 'accept', seq=99),
            'mono_ns decreasing': edit(proxy, 'connect', mono_ns=0),
            'of at a later line': edit(proxy, 'connect', of=len(proxy) - 1),
            'of at a kind it may not name': edit(proxy, 'connect', of=0),
            'a field outside its declaration': edit(proxy, 'response', status=99),
            'exit not last': proxy + [dict(proxy[-1], seq=len(proxy))],
            'begin not first': renumber([proxy[1], proxy[0]] + proxy[2:]),
            'a line that is null': proxy[:3] + [None] + proxy[4:],
        }
        for name, raw in cases.items():
            with self.subTest(case=name):
                lines, problems = tui_path.load(raw, 'proxy')
                self.assertEqual(lines, ())
                self.assertTrue(problems, name)
                self.assertTrue(derived(raw, driver).invalid)


class T10S2BFix4Generator(unittest.TestCase):
    """P5: the corruptions the grammar generates (`tui_path.corruptions`): complete over every declared kind and
    field, reading only the declaration, and every one OBSERVATION_INVALID on the valid logs (the component tests
    run the same property over the real logs)."""

    @staticmethod
    def every_kind(producer):
        """A log with one line of every declared kind (fields within their declaration; `of` an earlier line of a
        kind it may name), not a derivable run: the completeness test reads the labels only."""
        grammar = tui_path.GRAMMAR[producer]
        sample = {'int': lambda f: max(f.lo, min(f.hi, 1)), 'str': lambda f: 'x', 'bool': lambda f: True,
                  'enum': lambda f: f.values[0], 'query': lambda f: {}, 'names': lambda f: [],
                  'range': lambda f: [0, 1], 'cell': lambda f: [0, 0], 'marker': lambda f: [1, 1]}
        values = {'boot_id': BOOT_ID, 'time_ns': TIME_NS, 'method': 'GET', 'size': '80x24'}
        order = ['begin'] + [k for k in grammar if k not in ('begin', 'exit')]
        lines, placed = [], {}
        while order:
            kind = next(k for k in order if not grammar[k].of or any(o in placed for o in grammar[k].of))
            order.remove(kind)
            line = {'seq': len(lines), 'mono_ns': len(lines), 'kind': kind}
            if grammar[kind].of:
                line['of'] = placed[next(o for o in grammar[kind].of if o in placed)]
            for f in grammar[kind].fields:
                line[f.name] = values.get(f.name, sample[f.kind](f))
            placed[kind] = line['seq']
            lines.append(line)
        lines.append({'seq': len(lines), 'mono_ns': len(lines), 'kind': 'exit', 'status': 0})
        return lines

    def expected(self, producer, raw):
        """The labels the declaration asks for, computed from GRAMMAR here, not by the generator."""
        grammar, want = tui_path.GRAMMAR[producer], set()
        for i, line in enumerate(raw):
            k = grammar[line['kind']]
            ops = ['delete', 'duplicate']
            if i + 1 < len(raw):
                ops += ['swap with next', 'mono_ns past the next']
            if k.of:
                if any(raw[j]['kind'] not in k.of for j in range(i)):
                    ops.append('of at another kind')
                if i + 1 < len(raw):
                    ops.append('of at a later line')
            for f in k.fields:
                ops.append(f'{f.name} wrong type')
                ops += [f'{f.name} out of range {v}' for v in range(2 if f.kind in ('int', 'marker') else
                                                                    0 if (f.kind == 'bool' and f.nullable) else 1)]
            want |= {f'{producer} line {i} ({line["kind"]}): {op}' for op in ops}
        return want

    def test_s2b_fix4_every_declared_kind_and_field_has_its_generated_corruptions(self):
        # The "generator skipping one kind" mutant fails here: every declared kind is in the log, and each of its
        # operations and fields must be generated.
        for producer in ('proxy', 'driver'):
            raw = self.every_kind(producer)
            self.assertEqual({x['kind'] for x in raw}, set(tui_path.GRAMMAR[producer]))
            got = [(label, kind) for label, kind, _ in tui_path.corruptions(raw, producer)]
            self.assertEqual({label for label, _ in got}, self.expected(producer, raw), producer)
            self.assertEqual(len(got), len({label for label, _ in got}))
            per_kind = {k: 0 for k in tui_path.GRAMMAR[producer]}
            for _, kind in got:
                per_kind[kind] += 1
            self.assertTrue(all(n >= 2 for n in per_kind.values()), per_kind)
            for f in (f for k in tui_path.GRAMMAR[producer].values() for f in k.fields):
                self.assertTrue(any(f'{f.name} wrong type' in label for label, _ in got), f.name)

    def test_s2b_fix4_the_generator_reads_only_the_declaration(self):
        probe = tui_path.Kind((tui_path.F('n', 'int', lo=3, hi=9), tui_path.F('w', 'str')), ('accept',))
        grammar = dict(tui_path.GRAMMAR, proxy=dict(tui_path.GRAMMAR['proxy'], probe=probe))
        raw = [{'seq': 0, 'mono_ns': 0, 'kind': 'begin', 'pid': 1, 'start_time': 1, 'boot_id': BOOT_ID,
                'time_ns': TIME_NS}, {'seq': 1, 'mono_ns': 1, 'kind': 'accept'},
               {'seq': 2, 'mono_ns': 2, 'kind': 'probe', 'of': 1, 'n': 4, 'w': 'x'},
               {'seq': 3, 'mono_ns': 3, 'kind': 'exit', 'status': 0}]
        with mock.patch.object(tui_path, 'GRAMMAR', grammar):
            got = {label: value for label, _, value in tui_path.corruptions(raw, 'proxy')}
        self.assertEqual(got['proxy line 2 (probe): n out of range 0'][2]['n'], 2)
        self.assertEqual(got['proxy line 2 (probe): n out of range 1'][2]['n'], 10)
        self.assertEqual(got['proxy line 2 (probe): w wrong type'][2]['w'], 1)
        self.assertEqual(got['proxy line 2 (probe): of at another kind'][2]['of'], 0)
        source = inspect.getsource(tui_path.corruptions) + inspect.getsource(tui_path._out_of_range)
        for kind in set(tui_path.GRAMMAR['proxy']) | set(tui_path.GRAMMAR['driver']):
            self.assertNotIn(repr(kind), source, kind)

    def test_s2b_fix4_every_generated_corruption_of_the_valid_logs_is_observation_invalid(self):
        proxy, driver = valid_run()
        self.assertEqual(model(proxy, driver).invalid, ())
        counts, valid = {}, []
        for producer, raw in (('proxy', proxy), ('driver', driver)):
            for label, kind, bad in tui_path.corruptions(copy.deepcopy(raw), producer):
                m = derived(bad, driver) if producer == 'proxy' else derived(proxy, bad)
                counts[(producer, kind)] = counts.get((producer, kind), 0) + 1
                if not m.invalid:
                    valid.append(label)
        self.assertEqual(valid, [])
        self.assertEqual({k for p, k in counts}, {x['kind'] for x in proxy + driver})


class T10S2BFix4Derivation(unittest.TestCase):
    """P2, P3, P4: the one pass places every line or names the seq it cannot place; the model is immutable and binds
    its run; a request ends when no response can still come (R-500..R-505)."""

    def test_s2b_fix4_the_valid_logs_derive_the_model(self):
        proxy, driver = valid_run()
        m = model(proxy, driver)
        self.assertEqual(m.invalid, ())
        self.assertEqual((m.driver, m.tui, m.proxy, m.boot), ((300, 40), (500, 77), PROXY_ID, (BOOT_ID, TIME_NS)))
        self.assertEqual(m.attach, tui_path.Attach(start=1200 * MS, first_screen=1300 * MS,
                                                   first_screen_read=1299 * MS, stable=1300 * MS, child_pid=500,
                                                   head_seq=5))
        self.assertEqual([(r.kind, r.status, r.ended_by, r.bytes) for r in m.requests],
                         [('run', 200, 'body', 40), ('body', 206, 'body', 1024), ('descriptors', 200, 'body', 300),
                          ('events', 200, 'proxy_stop', 100), ('command', 200, 'body', 2)])
        run, body, page, events, send = m.requests
        self.assertEqual((run.watermark, body.range, page.limit, page.items), (5, (0, 1023), 200, 3))
        self.assertEqual((send.command, send.head - send.start), (('SendInput', 'c0'), 300 * MS))
        self.assertEqual(events.end, nth(proxy, 'stop')['mono_ns'])
        self.assertEqual([(e.seq, e.text_bytes) for e in m.events], [(6, 8), (7, 8)])
        self.assertEqual(m.sent, (('80x24', ('80x24/1', '80x24/2')), ('180x40', ('180x40/1', '180x40/2'))))
        samples = [s for _, mine in m.samples for s in mine]
        self.assertEqual([(s.id, s.input, s.expected) for s in samples],
                         [('80x24/1', 'char', '> k'), ('80x24/2', 'char', '> kk'),
                          ('180x40/1', 'resize', '> kk'), ('180x40/2', 'char', '> kkk')])
        self.assertEqual([s.visible - s.start for s in samples], [20 * MS] * 4)
        # R-504: frames are indexed over the whole round (the first screen's is 1).
        self.assertEqual([s.frame_index for s in samples], [2, 3, 4, 5])
        enter = nth(driver, 'enter')['mono_ns']
        self.assertEqual(m.detach, tui_path.Detach(
            enter=enter, entered=enter + 10_000, choice='脱离', poll=70, restore=enter + 300 * MS, left=enter + 400 * MS,
            code=0, signal=None, exit=enter + 401 * MS))
        self.assertEqual((m.peers, {r.peer for r in m.requests}), ((500,), {500}))

    def test_s2b_fix4_the_model_is_immutable_and_binds_its_run(self):
        # R-503: the run binding is the model's value; the "binding assignable" mutant (a model not frozen) fails.
        m = model(*valid_run())
        values = [m, m.attach, m.detach, m.requests[0], m.events[0], m.samples[0][1][0]]
        for value in values:
            with self.subTest(type=type(value).__name__):
                field = next(iter(value.__dataclass_fields__))
                with self.assertRaises(FrozenInstanceError):
                    setattr(value, field, None)
        for name in ('requests', 'events', 'sent', 'samples'):
            self.assertIsInstance(getattr(m, name), tuple)
        self.assertEqual(tui_path.detach_sample(m)['id'], f'{BOOT_ID}/500/77')
        self.assertEqual(tui_path.detach_sample(m)['tui'], {'pid': 500, 'start_time': 77})

    def test_s2b_fix4_the_registered_tui_is_the_child_spawned(self):
        # R-503, R-509: the derivation compares the child, the published TUI and the registration.
        for name, kw, word in (('control', {}, None), ('child', {'child_pid': 999}, 'R-503'),
                               ('registered', {'registered': {'unit': 'hoh-m4-tui-x1-1', 'pid': 500,
                                                              'start_time': 78}}, 'R-509')):
            with self.subTest(case=name):
                p, d = ProxyLog(), DriverLog()
                d.attach(**kw)
                d.end_phase(2 * S)
                p.end(2 * S)
                d.finish(p.t)
                m = model(p.lines, d.lines)
                if word is None:
                    self.assertEqual((m.invalid, m.tui, m.attach.child_pid), ((), (500, 77), 500))
                else:
                    is_invalid(self, m, word)

    def p4(self, order):
        """One SendInput of 300 kB on its own connection, the host's and the client's ends in `order` (each step at its
        own 100 ms), then the drain (the host_write of the last bytes) 200 ms later: (model, instants)."""
        p, d = ProxyLog(), DriverLog()
        d.attach()
        d.end_phase(2 * S)
        c = p.conn(3 * S)
        r = p.request(c, '/v1/commands', method='POST', length=300_000, command=('SendInput', 'fin'), deliver=False)
        p.add('host_write', of=c, offset=1)
        at, marks = 3 * S, {}
        for step in order:
            at += 100 * MS
            marks[step] = at
            p.add(step, at, of=c)
        p.deliver(c, at + 200 * MS)
        marks['drain'] = p.t
        if 'client_close' in order and 'host_shut' not in order:
            p.add('host_shut', of=c)
        p.add('relay_end', p.t + 100 * MS, of=c)
        p.end(p.t + MS)
        d.finish(p.t)
        return model(p.lines, d.lines), marks, r

    def test_s2b_fix4_p4_a_request_ends_when_no_response_can_still_come(self):
        # R-500 (fin.py): the host's FIN passed on, then the client's full close: the request ends at the FIN passed
        # on, never at the drain ("P4's end at the drain" mutant fails here and in the component tests).
        m, marks, r = self.p4(['host_eof', 'client_shut', 'client_eof', 'client_close'])
        self.assertEqual(m.invalid, ())
        req = next(x for x in m.requests if x.seq == r)
        self.assertEqual((req.end, req.ended_by), (marks['client_shut'], 'host_close'))
        self.assertEqual(req.upload_done, marks['drain'])
        # The client's full close first: the request ends there, the drain completes later on its own line.
        m, marks, r = self.p4(['client_eof', 'client_close', 'host_eof', 'client_shut'])
        req = next(x for x in m.requests if x.seq == r)
        self.assertEqual((req.end, req.ended_by, req.upload_done), (marks['client_close'], 'client_close',
                                                                    marks['drain']))
        # A half close alone ends nothing (the client may still await the response): the relay's end does.
        m, marks, r = self.p4(['client_eof'])
        req = next(x for x in m.requests if x.seq == r)
        self.assertEqual(req.ended_by, 'relay_end')
        self.assertGreater(req.end, marks['drain'])

    def test_s2b_fix4_a_line_the_pass_cannot_place_names_its_seq(self):
        # R-501, R-502 and the round-4 own.py probes as far as P1 can express them.
        proxy, driver = valid_run()
        stream = nth(proxy, 'response', 3)['seq']
        event = nth(proxy, 'event')['seq']
        send = nth(proxy, 'request', 4)['seq']
        cases = {
            'event in a response that is not SSE': (edit(proxy, 'response', 3, media='json'), 'event-stream'),
            'event in a 204 response': (edit(proxy, 'response', 3, status=204), 'event-stream'),
            'event in a zero-byte stream': (drop(proxy, lambda x: x['kind'] == 'body' and x['of'] == stream),
                                            'beyond the body'),
            'event data beyond its response body': (edit(proxy, 'event', data_bytes=10_000), 'beyond the body'),
            'event not after the stream\'s after': (edit(proxy, 'event', id='5'), 'not after'),
            'event without its seq as id': (edit(proxy, 'event', id=None), 'id'),
            'event before its response': (renumber(proxy[:stream] + [proxy[event]] + proxy[stream:event]
                                                   + proxy[event + 1:]), 'proxy line'),
            'a second head on one request': (insert(proxy, stream, dict(proxy[stream])), 'second response'),
            'a body progress of a request with no head': (insert(proxy, send, {'kind': 'body', 'of': send,
                                                                               'offset': 1}), 'proxy line'),
            'items of a command with no response head': (insert(proxy, send, {'kind': 'body_end', 'of': send,
                                                                               'items': 3, 'watermark': None,
                                                                               'wire_bytes': 0, 'decoded_bytes': 0}),
                                                         'proxy line'),
            'a request on a closed connection': (insert(proxy, nth(proxy, 'client_eof')['seq'], dict(
                nth(proxy, 'request'), of=nth(proxy, 'accept')['seq'])), 'closed connection'),
            'a line after the terminator (an end after the final line)': (proxy + [dict(proxy[-2], seq=len(proxy))],
                                                                          'proxy line'),
            'the socket names not exchanged back': (edit(proxy, 'swap_back', restored=False), 'exchanged back'),
            'accepted bytes no request accounts for': (insert(proxy, nth(proxy, 'client_read')['seq'], {
                'kind': 'client_read', 'of': nth(proxy, 'accept')['seq'], 'offset': 150}), 'accepted'),
            'a repeated query key': (edit(proxy, 'request', query_repeated=['limit']), 'repeated'),
            'a stray byte': (insert(proxy, nth(proxy, 'connect')['seq'], {'kind': 'stray', 'of': 1, 'side': 'host',
                                                                          'bytes': 1}), 'stray'),
            'a fact the proxy could not read': (insert(proxy, stream, {'kind': 'invalid', 'of': stream,
                                                                       'why': 'chunk framing: bad size'}),
                                                'chunk framing'),
            'the proxy exited 1': (edit(proxy, 'exit', status=1), 'exited 1'),
        }
        for name, (bad, word) in cases.items():
            with self.subTest(case=name):
                m = model(bad, driver)
                is_invalid(self, m, word)
                self.assertRegex(' '.join(m.invalid), r'line [0-9]+|proxy:|R-406|E2')

    def test_s2b_fix4_frames_inputs_and_settles_are_ordered_over_the_whole_round(self):
        # R-504 and the round-4 p95.py probes as far as P1 can express them.
        proxy, driver = valid_run()
        inputs = [x['seq'] for x in driver if x['kind'] == 'input']
        settles = [x['seq'] for x in driver if x['kind'] == 'settle']
        second = nth(driver, 'phase', 1)['seq']
        frame2 = [x for x in driver if x['kind'] == 'frame' and x.get('of') == inputs[1]][0]['seq']
        resize = [x['seq'] for x in driver if x.get('of') == inputs[2]]          # its frame and its check
        resize += [x['seq'] for x in driver if x['kind'] == 'outcome' and x['of'] == resize[0]]
        resize += [inputs[2], resize[0] - 1]                                        # the input and its chunk
        cases = {
            'settle lines swapped': renumber(driver[:settles[1]] + [driver[settles[2]]] + driver[settles[1] + 1:
                                                                                                settles[2]]
                                             + [driver[settles[1]]] + driver[settles[2] + 1:]),
            'a second settle of one phase': insert(driver, settles[1], dict(driver[settles[1]])),
            'one frame for two inputs': edit(driver, 'outcome', 3, of=frame2),
            'a frame of the previous phase': edit(driver, 'frame', 4, of=nth(driver, 'phase')['seq']),
            'an invented phase without its resize': drop(driver, lambda x: x['seq'] in resize),
            'a seen input retracted': edit(driver, 'check', 2, ok=False),
            'no first screen': drop(driver, lambda x: x['seq'] == nth(driver, 'outcome')['seq']),
            'a settle capped': edit(driver, 'settle', 1, outcome='cap'),
            'a premature visible chunk': edit(driver, 'out', 1, read_ns=nth(driver, 'input')['mono_ns'] - 1),
            'an input of an earlier phase': edit(driver, 'input', 3, of=nth(driver, 'phase')['seq']),
            'the driver stopped': insert(driver, settles[-1], {'kind': 'stop', 'why': 'signal'}),
        }
        for name, bad in cases.items():
            with self.subTest(case=name):
                is_invalid(self, model(proxy, bad), 'driver line')
        self.assertLess(second, inputs[2])
        # A seen input never confirmed, or one that timed out, is lost (SAMPLE_LOST), never a sample.
        d = drop(driver, lambda x: x['kind'] == 'check' and x.get('of') == inputs[-1])
        m = model(proxy, d)
        self.assertEqual(m.invalid, ())
        self.assertEqual([s.id for s in m.samples[1][1]], ['180x40/1'])
        self.assertEqual(tui_path.input_verdict(m)['reason'], 'SAMPLE_LOST')

    def test_s2b_fix4_a_counter_at_its_declared_maximum_derives(self):
        # R-505 lapses (no counter is stored); an offset at the declared maximum derives without an exception.
        proxy, driver = valid_run()
        big = edit(proxy, 'body', 4, offset=tui_path.U64)
        m = model(big, driver)
        self.assertEqual(m.invalid, ())
        self.assertEqual(m.requests[3].bytes, tui_path.U64)
        self.assertTrue(model(edit(proxy, 'body', 4, offset=tui_path.U64 + 1), driver).invalid)

    def test_s2b_fix4_the_cross_log_comparisons_bind_the_two_logs(self):
        proxy, driver = valid_run()
        cases = {
            'run.boot': edit(proxy, 'begin', boot_id='5b1c0000-0000-4000-8000-000000000002'),
            'run.proxy': edit(proxy, 'begin', pid=999),
            'run.window': edit(proxy, 'begin', mono_ns=100 * MS),
        }
        for word, bad in cases.items():
            with self.subTest(comparison=word):
                is_invalid(self, model(bad, driver), word)
        late = edit(driver, 'proxy_exit', mono_ns=proxy[-1]['mono_ns'] - 1)
        late = edit(late, 'exit', mono_ns=proxy[-1]['mono_ns'] - 1)
        is_invalid(self, model(proxy, late), 'run.window')
        early = edit(proxy, 'accept', mono_ns=1100 * MS)
        is_invalid(self, model(early, driver), 'run.window')
        same = edit(driver, 'begin', pid=500, start_time=77)
        is_invalid(self, model(proxy, same), 'run.identity')


CONVERTERS = {'attach_window': 'm', 'cache_facts': 'm', 'cache_verdict': 'm', 'command_facts': 'm',
              'detach_sample': 'm', 'input_samples': 'm', 'input_verdict': 'm'}


def eight(n=8, enters=None, change=None, **locks):
    """A round's eight detaches as their journals tell them (S3-A R4): (the runs' models, the block's evidence). One driver and
    one proxy, whose log has every TUI's connections; the Enters 600 ms apart, ten parts of the block between two; the lock as
    `lock_rows` has it. `change(p, drivers, samples, block)` edits the logs and the evidence first."""
    enters = enters or [ENTER + 600 * MS * k for k in range(n)]
    samples = [dict(detach_sample(k, enter=enter), tui={'pid': 500 + k, 'start_time': 77 + k}) for k, enter in enumerate(enters)]
    block = {'locks': lock_rows(samples, **locks), 'clock': {'boot_id': BOOT_ID, 'time_ns': TIME_NS}, 'parts': list(PARTS),
             'reader': {'boot_id': BOOT_ID, 'time_ns': TIME_NS}, 'turns': [{k: s[k] for k in ('tui', 'before', 'after')} for s in samples]}
    p, drivers = ProxyLog(), []
    for k in range(n):
        c = p.conn((1250 + 10 * k) * MS, peer=500 + k)
        p.response(p.request(c, '/v1/runs/r1'), (1252 + 10 * k) * MS, body=40, watermark=5)
        p.close(c, (1254 + 10 * k) * MS)
    p.end(enters[-1] + 600 * MS)
    for k, (enter, sample) in enumerate(zip(enters, samples)):
        d = DriverLog(k=k, driver=(300, 40))
        d.attach()
        d.detach(enter, took=4 * MS, restore=MS, poll=sample['poll'])
        d.finish(p.t)
        drivers.append(d.lines)
    logs = {'proxy': p.lines, 'drivers': drivers}
    if change is not None:
        change(logs, block)
    return tuple(model(logs['proxy'], d) for d in logs['drivers']), block


class T10S2BFix4Converters(unittest.TestCase):
    """P3: every converter takes only the derived model (R-507) and is asserted on its exact output; the synthetic
    baselines here, the real ones in the component tests (R-508)."""

    def test_s2b_fix4_each_converter_takes_only_the_model(self):
        # The "converter given an extra parameter" mutant (and round 4's RP8 raw entry) fails here.
        for name, param in CONVERTERS.items():
            with self.subTest(converter=name):
                sig = inspect.signature(getattr(tui_path, name))
                self.assertEqual(list(sig.parameters), [param])
                p = sig.parameters[param]
                self.assertEqual((p.kind, p.default), (p.POSITIONAL_OR_KEYWORD, p.empty))
                self.assertEqual(p.annotation, 'Model')
        # T10S3P3-R-106: the round's verdict takes a tuple of them, and what the round saw beside them.
        runs, block = inspect.signature(tui_path.detach_verdict).parameters.values()
        self.assertEqual([(p.name, p.kind, p.annotation) for p in (runs, block)], [
            ('runs', runs.POSITIONAL_OR_KEYWORD, 'tuple'), ('block', runs.POSITIONAL_OR_KEYWORD, 'dict | None')])
        self.assertEqual((runs.default, block.default), (runs.empty, None))

    def test_s2b_fix4_the_converters_on_the_valid_model(self):
        proxy, driver = valid_run()
        m = model(proxy, driver)
        self.assertEqual(tui_path.attach_window(m), {'start_mono_ns': 1200 * MS, 'first_screen_mono_ns': 1300 * MS,
                                                     'stable_mono_ns': 1300 * MS, 'head_seq': 5})
        facts = tui_path.cache_facts(m)
        self.assertEqual(facts['invalid'], [])
        self.assertEqual(facts['attach'], {'start_mono_ns': 1200 * MS, 'stable_mono_ns': 1300 * MS, 'head_seq': 5})
        self.assertEqual(facts['requests'][1], {
            'kind': 'body', 'start_mono_ns': 1300 * MS, 'headers_mono_ns': 1310 * MS, 'end_mono_ns': 1310 * MS,
            'ended_by': 'body', 'bytes': 1024, 'limit': None, 'items': None, 'range': [0, 1023],
            'path': '/v1/artifacts/a1', 'status': 206})
        self.assertEqual(facts['sse_frames'], [{'seq': 6, 'body_bytes': 8}, {'seq': 7, 'body_bytes': 8}])
        self.assertEqual(tui_path.cache_verdict(m)['status'], 'PASS', tui_path.cache_verdict(m))
        send = m.requests[4]
        self.assertEqual(tui_path.command_facts(m), {
            'commands': [{'name': 'SendInput', 'command_id': 'c0'}],
            'attempts': [{'name': 'SendInput', 'command_id': 'c0', 'start_mono_ns': send.start,
                          'response_mono_ns': send.head, 'end_mono_ns': send.end, 'status': 200, 'ended_by': 'body',
                          'upload_done_mono_ns': send.upload_done}],
            'by_id': {'c0': {'name': 'SendInput', 'command_id': 'c0', 'attempts': [{
                'name': 'SendInput', 'command_id': 'c0', 'start_mono_ns': send.start, 'response_mono_ns': send.head,
                'end_mono_ns': send.end, 'status': 200, 'ended_by': 'body', 'upload_done_mono_ns': send.upload_done}]}},
            'invalid': []})
        facts = tui_path.input_samples(m)
        self.assertEqual(facts['sent'], {'80x24': ['80x24/1', '80x24/2'], '180x40': ['180x40/1', '180x40/2']})
        self.assertEqual([s['id'] for s in facts['samples']], ['80x24/1', '80x24/2', '180x40/1', '180x40/2'])
        self.assertEqual((facts['timer'], facts['renderer']), ({'pid': 300, 'start_time': 40},
                                                               {'pid': 500, 'start_time': 77}))
        self.assertEqual(tui_path.input_verdict(m)['reason'], 'SAMPLE_COUNT')
        sample = tui_path.detach_sample(m)
        enter = m.detach.enter
        self.assertEqual(sample, {
            'id': f'{BOOT_ID}/500/77', 'tui': {'pid': 500, 'start_time': 77}, 'choice': '脱离', 'poll': 70,
            'enter_mono_ns': enter, 'entered_mono_ns': enter + 10_000, 'exit_mono_ns': enter + 400 * MS,
            'restore_mono_ns': enter + 300 * MS, 'exit': 0, 'signal': None,
            'commands': [{'name': 'SendInput', 'command_id': 'c0'}]})

    def test_s2b_fix4_input_verdict_passes_1000_per_size_and_a_lost_sample_is_lost(self):
        # R-508 (synthetic half): PASS exactly with every sent id seen at both sizes; one input timed out: SAMPLE_LOST
        # (the judge consumes the converter's sent and samples, not a copy of the test's).
        proxy, driver = valid_run(inputs=1000)
        m = model(proxy, driver)
        self.assertEqual(m.invalid, ())
        self.assertEqual(tui_path.input_verdict(m)['status'], 'PASS', tui_path.input_verdict(m))
        p, d = ProxyLog(), DriverLog()
        d.attach()
        d.key('char', '> a', 2 * S)
        d.key('char', '> ab', 3 * S, status='timeout')
        d.key('char', '> abc', 6 * S)
        d.end_phase(7 * S)
        d.phase('180x40', 8 * S)
        d.key('resize', '> abc', 8 * S)
        d.end_phase(9 * S)
        p.end(9 * S)
        d.finish(p.t)
        m = model(p.lines, d.lines)
        self.assertEqual(m.invalid, ())
        self.assertEqual(m.sent[0][1], ('80x24/1', '80x24/2', '80x24/3'))
        self.assertEqual([s.id for s in m.samples[0][1]], ['80x24/1', '80x24/3'])
        verdict = tui_path.input_verdict(m)
        self.assertEqual((verdict['reason'], verdict['missing']), ('SAMPLE_LOST', 1), verdict)
        late = DriverLog()
        late.attach()
        late.key('char', '> a', 2 * S, latency=2500 * MS, status='late')
        late.end_phase(5 * S)
        late.finish(p.t)
        m = model(p.lines, late.lines)
        self.assertEqual((m.invalid, m.sent[0][1], m.samples[0][1]), ((), ('80x24/1',), ()))

    def test_s2b_fix4_every_converter_refuses_an_invalid_model(self):
        # Round 4's RP3 (`if True:` in attach_window) fails the positive test above; an invalid model fails here.
        proxy, driver = valid_run()
        m = model(edit(proxy, 'exit', status=1), driver)
        self.assertTrue(m.invalid)
        self.assertEqual(list(tui_path.attach_window(m)), ['invalid'])
        self.assertEqual(tui_path.cache_facts(m)['sse_frames'], [])
        self.assertTrue(tui_path.cache_facts(m)['invalid'])
        self.assertEqual(tui_path.command_facts(m)['attempts'], [])
        self.assertEqual(tui_path.detach_sample(m)['id'], None)
        self.assertEqual(tui_path.input_samples(m)['samples'], [])
        for verdict in (tui_path.cache_verdict(m), tui_path.input_verdict(m), tui_path.detach_verdict((m,) * 8, eight()[1])):
            self.assertEqual((verdict['status'], verdict['reason']), ('FAIL', 'OBSERVATION_INVALID'), verdict)


    def test_t10s3a_the_rounds_verdict_takes_a_tuple_of_models_of_one_boot(self):
        # T10S3P3-R-106: what round 4 asked of five runs, of the eight.
        runs, block = eight()
        self.assertEqual(tui_path.detach_verdict(runs, block)['status'], 'PASS')
        for what, given in (('a list', list(runs)), ('one that is no model', runs[:1] + (dict(),) + runs[2:]), ('none', ()),
                            ('a model by itself', runs[0]), ('a model\'s own fields', runs[:1] + (vars(runs[1]),) + runs[2:])):
            with self.subTest(runs=what):
                got = tui_path.detach_verdict(given, block)
                self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), got)
        boot = '5b1c0000-0000-4000-8000-0000000000ff'

        def rebooted(logs, _block):
            logs['proxy'] = edit(logs['proxy'], 'begin', boot_id=boot)
            logs['drivers'][:] = [edit(d, 'begin', boot_id=boot) for d in logs['drivers']]
        other = eight(change=rebooted)[0]
        self.assertEqual([m.invalid for m in other], [()] * 8)
        # One run of another boot has another proxy's files; a whole round of one is on no clock of the poller's.
        got = tui_path.detach_verdict(runs[:4] + (other[4],) + runs[5:], block)
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), got)
        self.assertIn('runs 0 and 4 are not behind one proxy', ' '.join(got['error']))
        self.assertEqual(tui_path.detach_verdict(other, block)['reason'], 'CLOCK_IDENTITY')


def fix1_logs(build, head=5):
    """A run's two logs whose proxy log holds the attach's getRun (watermark `head`), then what `build(p)` adds (it
    returns the connections still open at the stop)."""
    p, d = ProxyLog(), DriverLog()
    d.attach()
    a = p.conn(1250 * MS)
    r = p.request(a, '/v1/runs/r1')
    p.response(r, 1260 * MS, body=40, watermark=head)
    p.close(a, 1270 * MS)
    open_conns = build(p) or ()
    d.end_phase(max(2 * S, p.t))
    p.end(max(p.t, d.t) + 10 * MS, open_conns=open_conns)
    d.finish(p.t)
    return p.lines, d.lines


def fix1_run(build, head=5):
    return model(*fix1_logs(build, head))


def fix1_full_close(p, c, at):
    """The client's full close without a half close first, as proxy.rs logs it: its end of file and its close, the
    end of file passed on to the host, the relay's end."""
    p.add('client_eof', at, of=c)
    p.add('client_close', of=c)
    p.add('host_shut', of=c)
    p.add('relay_end', of=c)


def fix1_page(p, at, name):
    c = p.conn(at)
    return c, p.request(c, f'/v1/artifacts/{name}', rng=[0, 1023])


class T10S2BFix4Fix1Properties(unittest.TestCase):
    """The fix-1 properties that still apply, on the derived model of P1 logs (their summary-record tests went with
    the summary): a page in flight until its P4 end, each derived value deciding the cache verdict, the route's
    default limit, incomplete evidence, command attempts grouped by id with names that agree, an attempt without a
    response (R-104, R-105, R-112, R-304, R-308, Y1-Y8)."""

    def test_s2b_fix4_an_abandoned_page_is_in_flight_until_its_close(self):
        # Was test_s2b_an_abandoned_page_is_in_flight_until_its_close: two pages whose client closed at 1.5 s after
        # their heads (no body end) and a third from 1.4 s: three in flight. Ended at their heads they would not be.
        def abandoned(ended_at_head):
            def build(p):
                a, ra = fix1_page(p, 1300 * MS, 'a1')
                b, rb = fix1_page(p, 1310 * MS, 'a2')
                p.response(ra, 1320 * MS, status=206, media='other', body=100, end=ended_at_head)
                p.response(rb, 1321 * MS, status=206, media='other', body=100, end=ended_at_head)
                c, rc = fix1_page(p, 1400 * MS, 'a3')
                p.response(rc, 1405 * MS, status=206, media='other', body=100)
                p.close(c, 1410 * MS)
                fix1_full_close(p, a, 1500 * MS)
                fix1_full_close(p, b, 1500 * MS)
            return fix1_run(build)
        m = abandoned(False)
        self.assertEqual(m.invalid, ())
        self.assertEqual([(r.ended_by, r.end) for r in m.requests if r.path in ('/v1/artifacts/a1', '/v1/artifacts/a2')],
                         [('client_close', 1500 * MS)] * 2)
        got = tui_path.cache_verdict(m)
        self.assertEqual((got['status'], got['reason'], got['in_flight']), ('FAIL', 'CACHE_IN_FLIGHT', 3), got)
        m = abandoned(True)
        self.assertEqual(m.invalid, ())
        self.assertEqual(tui_path.cache_verdict(m)['status'], 'PASS', tui_path.cache_verdict(m))

        # Y8: a page is in flight from its request line, not its response head: C's head (1.65 s) comes after A's end
        # (1.6 s), its request (1.4 s) does not.
        def build(p):
            a, ra = fix1_page(p, 1300 * MS, 'a1')
            pa = p.response(ra, 1301 * MS, status=206, media='other', body=100, end=False)
            b, rb = fix1_page(p, 1310 * MS, 'a2')
            pb = p.response(rb, 1311 * MS, status=206, media='other', body=100, end=False)
            c, rc = fix1_page(p, 1400 * MS, 'a3')
            p.add('body_end', 1600 * MS, of=pa, items=None, watermark=None)
            pc = p.response(rc, 1650 * MS, status=206, media='other', body=100, end=False)
            p.add('body_end', 1700 * MS, of=pb, items=None, watermark=None)
            p.add('body_end', 1750 * MS, of=pc, items=None, watermark=None)
            for x in (a, b, c):
                p.close(x, 1760 * MS)
        m = fix1_run(build)
        self.assertEqual(m.invalid, ())
        self.assertEqual([r.start for r in m.requests if r.kind == 'body'], [1300 * MS, 1310 * MS, 1400 * MS])
        got = tui_path.cache_verdict(m)
        self.assertEqual((got['reason'], got['in_flight'], got['at_mono_ns']), ('CACHE_IN_FLIGHT', 3, 1400 * MS), got)

    def test_s3a_f1_an_event_whose_data_name_another_seq_or_none_is_refused(self):
        # T10S3P1-R-110: the SSE id is the stream's, the seq is the data's own; neither stands in for the other.
        proxy, driver = valid_run()
        for said in (nth(proxy, 'event', 1)['event_seq'] + 1, None):
            m = model(edit(proxy, 'event', 1, event_seq=said), driver)
            is_invalid(self, m, f'its data names the seq {said}')

    def test_s2b_fix4_each_derived_value_decides_the_cache_verdict(self):
        # Was test_s2b_fix1_converted_facts_keep_every_value_the_judge_reads (Y1, Y2, Y5, Y6) and
        # test_s2b_proxy_facts_feed_the_cache_clause: one changed line of the valid run, the verdict it decides.
        proxy, driver = valid_run()
        self.assertEqual(tui_path.cache_verdict(model(proxy, driver))['status'], 'PASS')
        replayed = edit(edit(edit(proxy, 'request', 3, query={'after': '0'}), 'event', 0, id='2', event_seq=2),
                        'event', 1, id='3', event_seq=3)
        # Amendment 3 C2.5 (relation (iv), R-1200): an ended response's body_end decoded_bytes is its last body offset,
        # so Y6's larger body changes both lines (a body offset alone is an observation the consumer refuses).
        y6 = edit(proxy, 'body', 1, offset=300_000)
        nth(y6, 'body_end', next(i for i, x in enumerate(x for x in y6 if x['kind'] == 'body_end')
                                 if x['of'] == nth(y6, 'body', 1)['of'])).update(decoded_bytes=300_000)
        cases = {
            'Y1 an event at or below the watermark with text': (replayed, 'INITIAL_REPLAY'),
            'Y2 a range over 256 KiB': (edit(proxy, 'request_head', 1, range=[0, 262144]), 'CACHE_PAGE_BYTES'),
            'Y5 items over the limit': (edit(proxy, 'body_end', 2, items=201), 'CACHE_PAGE_LIMIT'),
            'Y6 body bytes over 256 KiB': (y6, 'CACHE_PAGE_BYTES'),
        }
        for name, (bad, reason) in cases.items():
            with self.subTest(case=name):
                m = model(bad, driver)
                self.assertEqual(m.invalid, ())
                got = tui_path.cache_verdict(m)
                self.assertEqual((got['status'], got['reason']), ('FAIL', reason), got)

    def test_s2b_fix4_a_descriptor_page_without_limit_reads_the_route_default(self):
        # Was test_s2b_fix1_a_descriptor_page_without_limit_reads_the_route_default (R-112: query.rs parse_limit(params,
        # 100, 500)); a limit the host refuses (not its integer, outside 1..=500) is no page it served (R-308, R-408).
        proxy, driver = valid_run()
        for path in ('/v1/runs/r1/timeline', '/v1/runs/r1/events', '/v1/timeline', '/v1/project/events'):
            for items, reason in ((100, None), (101, 'CACHE_PAGE_LIMIT')):
                with self.subTest(path=path, items=items):
                    bad = edit(edit(proxy, 'request', 2, path=path, query={}), 'body_end', 2, items=items)
                    m = model(bad, driver)
                    self.assertEqual(m.invalid, ())
                    self.assertEqual(m.requests[2].limit, 100)
                    got = tui_path.cache_verdict(m)
                    self.assertEqual(got.get('reason'), reason, got)
        for limit, word in (('abc', "host's integer"), ('0', 'outside')):
            with self.subTest(limit=limit):
                m = model(edit(proxy, 'request', 2, query={'limit': limit}), driver)
                is_invalid(self, m, word)
                self.assertEqual(tui_path.cache_verdict(m)['reason'], 'OBSERVATION_INVALID')

    def test_s2b_fix4_incomplete_proxy_evidence_is_observation_invalid(self):
        # Was test_s2b_fix1_incomplete_proxy_evidence_is_observation_invalid (R-104): three pages in flight; with the
        # third's request line lost (and what hangs on it) its accepted bytes are claimed by no request; a failed
        # connect is no relay observed. Either way OBSERVATION_INVALID, never a verdict on two pages.
        def build(p):
            conns = [fix1_page(p, (1300 + 10 * k) * MS, f'a{k}') for k in range(3)]
            for _, r in conns:
                p.response(r, 1400 * MS, status=206, media='other', body=100)
            for c, _ in conns:
                p.close(c, 1500 * MS)
        proxy, driver = fix1_logs(build)
        self.assertEqual(tui_path.cache_verdict(model(proxy, driver))['reason'], 'CACHE_IN_FLIGHT')
        lost = {nth(proxy, 'request', 3)['seq']}
        for x in proxy:
            if x.get('of') in lost:
                lost.add(x['seq'])
        accept = nth(proxy, 'accept', 1)['seq']
        cases = {
            'the third request line lost': (drop(proxy, lambda x: x['seq'] in lost), 'R-406'),
            'a failed connect': (insert(proxy, accept, {'kind': 'connect_failed', 'of': accept, 'why': 'refused'}),
                                 'connect to the host failed'),
        }
        for name, (bad, word) in cases.items():
            with self.subTest(case=name):
                m = model(bad, driver)
                is_invalid(self, m, word)
                got = tui_path.cache_verdict(m)
                self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), got)

    def test_s2b_fix4_command_attempts_are_grouped_by_id_and_their_names_agree(self):
        # Was test_s2b_command_attempts_are_grouped_by_their_id, test_s2b_fix1_retries_merge_only_when_their_names_agree
        # (R-105, R-304) and test_s2b_fix1_an_attempt_without_a_response_has_no_response_time (Y4).
        def post(p, at, cid, name='SendInput', answer=MS, close=2 * MS):
            s = p.conn(at)
            r = p.request(s, '/v1/commands', method='POST', length=180, command=(name, cid))
            if answer is not None:
                p.response(r, at + answer, body=2)
                p.close(s, at + close)
            else:
                fix1_full_close(p, s, at + close)
            return r

        def run(extra=()):
            p, d = ProxyLog(), DriverLog()
            d.attach()
            d.end_phase(2 * S)
            post(p, 3 * S, 'c1')
            post(p, 4 * S, 'c1')
            post(p, 5 * S, 'c2')
            for at, cid, name in extra:
                post(p, at, cid, name)
            p.end(p.t + 10 * MS)
            d.finish(p.t)
            return model(p.lines, d.lines)
        facts = tui_path.command_facts(run())
        self.assertEqual(facts['invalid'], [])
        self.assertEqual(facts['commands'], [{'name': 'SendInput', 'command_id': 'c1'},
                                             {'name': 'SendInput', 'command_id': 'c2'}])
        self.assertEqual([a['start_mono_ns'] for a in facts['by_id']['c1']['attempts']], [3 * S, 4 * S])
        self.assertEqual(facts['by_id']['c1']['attempts'][0]['response_mono_ns'], 3 * S + MS)
        # R-304: a retry merges only when its name agrees: a CancelRun under c1 makes the log invalid.
        m = run([(6 * S, 'c1', 'CancelRun')])
        is_invalid(self, m, 'two names', 'R-304')
        self.assertEqual(tui_path.command_facts(m)['attempts'], [])
        self.assertEqual(tui_path.detach_verdict((m,) * 8, eight()[1])['reason'], 'OBSERVATION_INVALID')

        # Y4: the first attempt cut (the client's full close, no response head), the retry spanning the Enter: the
        # attempt has no response time; the two are one command of the detach's sample.
        p, d = ProxyLog(), DriverLog()
        d.attach()
        d.end_phase(2 * S)
        post(p, ENTER - 300 * MS, 'c0', answer=None, close=100 * MS)
        post(p, ENTER - 100 * MS, 'c0', answer=300 * MS, close=350 * MS)
        d.detach(ENTER)
        p.end(ENTER + 600 * MS)
        d.finish(p.t)
        m = model(p.lines, d.lines)
        self.assertEqual(m.invalid, ())
        attempts = tui_path.command_facts(m)['by_id']['c0']['attempts']
        self.assertEqual([(a['response_mono_ns'], a['ended_by']) for a in attempts],
                         [(None, 'client_close'), (ENTER + 200 * MS, 'body')])
        self.assertEqual(attempts[0]['end_mono_ns'], ENTER - 200 * MS)
        self.assertEqual(tui_path.detach_sample(m)['commands'], [{'name': 'SendInput', 'command_id': 'c0'}])


class FakePrivate:
    """What tui_path reads of a Private: show(), the slice's record, the runtime dir, the guardian registrations."""

    def __init__(self, scope_cgroup):
        self.exec_id = 'x1'
        self.runtime = Path('/run/fake')
        self.records = {'slice': {'ControlGroup': '/s/hoh-m4-x1.slice'}}
        self.scope_cgroup = scope_cgroup
        self.registered = []

    def show(self, unit, props):
        return {'Id': unit + '.scope' if not unit.endswith('.scope') else unit, 'ControlGroup': self.scope_cgroup,
                'InvocationID': 'i', 'Slice': 'hoh-m4-x1.slice', 'ActiveState': 'active'}

    def register(self, item):
        self.registered.append(item)


class T10S2BTuiPathLaunch(unittest.TestCase):
    """The TUI's unit name, the driver's argv, the readbacks before the driver may send input."""

    UNIT = 'hoh-m4-tui-x1-1.scope'

    def test_s2b_the_tui_scope_name_is_literal(self):
        self.assertEqual(private.tui_unit('x1', 1), 'hoh-m4-tui-x1-1')

    def test_s2b_driver_argv_is_the_release_form(self):
        kw = dict(d=Path('/d'), project=Path('/p'), run='r1', hoh='/b/hoh', unit='hoh-m4-tui-x1-1',
                  slice_name='hoh-m4-x1.slice')
        release = tui_path.driver_argv(exe='/b/m4_measure', no_expansion=True, extra=('--plan', Path('/d/plan.json')),
                                       **kw)
        self.assertEqual(release, ['/b/m4_measure', 'tui', '--dir', '/d', '--project', '/p', '--run', 'r1', '--hoh',
                                   '/b/hoh', '--tui-unit', 'hoh-m4-tui-x1-1', '--slice', 'hoh-m4-x1.slice',
                                   '--no-expansion', '--plan', '/d/plan.json'])
        self.assertNotIn('--no-expansion', tui_path.driver_argv(exe='/b/m4_measure', no_expansion=False, **kw))

    def test_s2b_stat_tty_nr_decodes_to_the_slave_device(self):
        for major, minor in ((136, 2), (136, 300), (136, 70000)):
            encoded = (minor & 0xff) | (major << 8) | ((minor & ~0xff) << 12)
            self.assertEqual(tui_path.tty_device(encoded), (major, minor))

    def readback(self, scope_cgroup, **process):
        fields = ['S', '1', '500', '500', str((2 & 0xff) | (136 << 8)), '500'] + ['0'] * 13 + ['77']
        proc = {'cgroup': scope_cgroup, 'cpus': '0-3', 'exe': '/real/hoh', 'fds': '/dev/pts/2'}
        proc.update(process)
        if 'session' in process:
            fields[3] = str(process['session'])
        p = FakePrivate(scope_cgroup)
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            (d / 'tui.json').write_text(json.dumps({
                'unit': self.UNIT, 'pid': 500, 'start_time': 77, 'master_foreground': 500,
                'pty': {'path': '/dev/pts/2', 'rdev': os.makedev(136, 2)}}))

            def readlink(path):
                return proc['exe'] if path.endswith('/exe') else proc['fds']
            with mock.patch.object(tui_path, 'stat_fields', lambda pid: fields), \
                    mock.patch.object(tui_path, 'cgroup_of', lambda pid: proc['cgroup']), \
                    mock.patch.object(tui_path, 'alive_as', lambda pid, start: start == '77'), \
                    mock.patch.object(tui_path.private, 'cpus_allowed', lambda pid: proc['cpus']), \
                    mock.patch.object(tui_path.os, 'readlink', readlink), \
                    mock.patch.object(tui_path.os.path, 'realpath', lambda path: '/real/hoh'):
                read = tui_path.tui_readback(p, d, '/b/hoh')
            registered = d / 'tui-registered.json'
            return read, p, json.loads(registered.read_text()) if registered.exists() else None

    def test_s2b_tui_readback_registers_the_scope_and_the_process(self):
        read, p, released = self.readback('/s/hoh-m4-x1.slice/' + self.UNIT)
        self.assertTrue(all(read['checks'].values()), read['checks'])
        self.assertEqual([(r['kind'], r['role'], r['group']) for r in p.registered],
                         [('unit', 'tui', 'release'), ('process', 'tui', 'release')])
        self.assertEqual(p.registered[0]['name'], self.UNIT)
        self.assertEqual((p.registered[1]['pid'], p.registered[1]['start']), (500, '77'))
        # R-509: the registration is REGISTRATION's projection, the object the driver logs as its `registered` line.
        self.assertEqual(released, {'unit': self.UNIT, 'pid': 500, 'start_time': 77})
        self.assertEqual(released, tui_path.registration(self.UNIT, 500, '77'))

    def test_s2b_tui_readback_refuses_a_tui_outside_its_scope_or_without_the_slave(self):
        scope = '/s/hoh-m4-x1.slice/' + self.UNIT
        cases = {'in_its_scope': {'cgroup': '/s/hoh-m4-x1.slice/hoh-m4-driver-x1-tui-run.scope'},
                 'cpus': {'cpus': '0-7'}, 'exe': {'exe': '/other/hoh'}, 'stdio_is_slave': {'fds': '/dev/null'},
                 'session_leader': {'session': 400}}
        for check, process in cases.items():
            with self.subTest(check=check):
                with self.assertRaises(SetupError) as caught:
                    self.readback(scope, **process)
                self.assertFalse(caught.exception.detail['checks'][check], caught.exception.detail['checks'])
        with self.assertRaises(SetupError):
            self.readback('/s/hoh-m4-x1.slice/hoh-m4-tui-x1-1.scope/../other.scope')

    def test_s2b_ready_readback_registers_the_driver_and_its_proxy(self):
        class P(FakePrivate):
            def driver_readback(self, rec, pid):
                return {'driver': {'pid': pid, 'start_time': '40', 'cgroup': '/s/x/drv.scope'}}
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            (d / 'ready.json').write_text(json.dumps({'driver': {'pid': 300, 'start_time': 40},
                                                      'proxy': {'process': {'pid': 301, 'start_time': 41}}}))
            for cgroup, parent, ok in (('/s/x/drv.scope', 300, True), ('/s/x/other.scope', 300, False),
                                       ('/s/x/drv.scope', 1, False)):
                with self.subTest(cgroup=cgroup, parent=parent):
                    p = P('/unused')
                    with mock.patch.object(tui_path, 'start_time', lambda pid: '41'), \
                            mock.patch.object(tui_path, 'parent', lambda pid: parent), \
                            mock.patch.object(tui_path, 'cgroup_of', lambda pid: cgroup), \
                            mock.patch.object(tui_path.private, 'cpus_allowed', lambda pid: '0-3'):
                        if ok:
                            tui_path.ready_readback(p, {}, d)
                            self.assertEqual(p.registered, [{'kind': 'process', 'pid': 301, 'start': '41',
                                                             'role': 'tui-proxy', 'group': 'release'}])
                        else:
                            with self.assertRaises(SetupError):
                                tui_path.ready_readback(p, {}, d)
                            self.assertEqual(p.registered, [])


if __name__ == '__main__':
    unittest.main()
