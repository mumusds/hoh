"""M4-T10 S2-A: the VmRSS sampler (scripts/product/m4measure/rss_poll.py) and the TUI round's pure evaluators
(tui_judge.py) with the m4/tui/record.json shape (plan P2, P2-L, P3, P5, P11; lead rulings Q5, Q6, Q11, R-106).

T10S2RssPoll runs the sampler on processes these tests start (python sleepers), or in-process on a /proc tree of its own
with a clock of its own. T10S2TuiJudge feeds synthetic facts. Nothing here is measurement evidence, and no test name
carries a TEST id: S2-A closes no AC (derive.REQUIRED keeps TEST-015-05 and TEST-064-02 release None)."""
import copy, json, os, shutil, signal, subprocess, sys, tempfile, time, unittest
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
    for line in Path(f'/proc/{pid}/status').read_text().splitlines():
        if line.startswith(key + ':'):
            return int(line.split()[1])
    raise AssertionError(f'{key} missing for {pid}')


def ended(pid, start):
    """The process `pid` that started at `start` ended: gone, a zombie, or its pid is another process's."""
    try:
        fields = stat_fields(pid)
    except OSError:
        return True
    return fields[0] == b'Z' or int(fields[19]) != start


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
            os.kill(pid, signal.SIGTERM)
            stop = time.monotonic() + 10
            while not ended(pid, start) and time.monotonic() < stop:
                time.sleep(0.005)
        self.addCleanup(end)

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
        began = time.monotonic()
        while not ended(pid, start) and time.monotonic() - began < 5:
            time.sleep(0.002)
        self.assertTrue(ended(pid, start), f'the sampler {pid} outlived its starter')
        got = json.loads(facts.read_text())
        self.assertEqual((got['ended_by'], got['errors']), ('starter ended', []), got)
        self.assertGreaterEqual(got['ticks'], 1)
        self.assertEqual(len(jsonl(ticks)), got['ticks'])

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
CLAUSES = ('input', 'event', 'windows', 'start_identity', 'rss', 'markers', 'anchors', 'cache')
RECORD_KEYS = ('gate', 'mode', 'clauses', 'detach', 'identities', 'clocks', 'seconds', 'failures')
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
            'edits': [{'before': anchor(0), 'after': anchor(0), 'committed': 3}]}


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


def send_id(enter):
    return f'send@{enter}'


def detach_sample(enter=10 * S, took=400 * MS, restore=None, lock=None, send=None, commands=None):
    """One detach sample: its own id and fresh TUI (pid, start_time) (R-107), and the one logical SendInput by its
    command id (strict reading 3 refined); all derived from the Enter's time, so a replaced sample keeps its slot."""
    return {'id': f'detach@{enter}', 'tui': {'pid': 1000 + enter // S, 'start_time': 10_000 + enter // S},
            'enter_mono_ns': enter, 'exit_mono_ns': enter + took, 'restore_mono_ns': enter + (took if restore is None else restore),
            'lock': {'held_from_mono_ns': enter - 200 * MS, 'held_until_mono_ns': enter + 2 * S} if lock is None else lock,
            'send_input': {'command_id': send_id(enter), 'start_mono_ns': enter - 50 * MS, 'response_mono_ns': None}
            if send is None else send,
            'commands': [command('SendInput', send_id(enter))] if commands is None else commands}


def detach_samples(n=5):
    return [detach_sample(enter=(10 + 5 * k) * S) for k in range(n)]


DETACH_CLOCKS = {'driver': CLOCK, 'lock_poller': CLOCK, 'proxy': CLOCK}


def starts(kind, reader, n=3):
    return [{'kind': kind, 'id': f'80x24/{k}', 'start_reader': reader} for k in range(n)]


READERS = {'timer': TIMER, 'renderer': TUI, 'agent': AGENT}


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
        facts['edits'].append({'before': anchor(0), 'after': anchor(1), 'committed': 2})
        self.assertEqual(tui_judge.anchor_clause(facts)['status'], 'PASS')
        facts = anchors()
        facts['edits'].append({'before': anchor(0), 'after': anchor(0, offset=160), 'committed': 2})
        got = tui_judge.anchor_clause(facts)
        self.assertEqual((self.reason(got), got['edit']), (('FAIL', 'ANCHOR_MOVED'), 1), got)

    def test_s2_anchor_moved_by_a_new_commit_fails(self):
        facts = anchors()
        facts['edits'].append({'before': anchor(0), 'after': anchor(0, text='12:02 reviewer: new'), 'committed': 2})
        got = tui_judge.anchor_clause(facts)
        self.assertEqual((self.reason(got), got['edit'], got['committed']), (('FAIL', 'ANCHOR_MOVED'), 1, 2), got)

    def test_s2_anchor_stability_must_be_observed(self):
        facts = anchors()
        facts['round_trips'] = facts['round_trips'][:1]
        got = tui_judge.anchor_clause(facts)
        self.assertEqual((self.reason(got), got['view']), (('FAIL', 'ANCHOR_UNOBSERVED'), 'focus'), got)
        facts = anchors()
        facts['edits'][0]['committed'] = 0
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

    # -- P11 (Q11)
    def test_s3_detach_above_one_second_fails(self):
        self.assertEqual(tui_judge.detach_clause(detach_samples(), DETACH_CLOCKS)['status'], 'PASS')
        at_limit = detach_samples()
        at_limit[2] = detach_sample(enter=20 * S, took=S)   # "≤1s": inclusive
        got = tui_judge.detach_clause(at_limit, DETACH_CLOCKS)
        self.assertEqual((got['status'], got['max_ns']), ('PASS', S), got)
        for sample in (detach_sample(enter=20 * S, took=S + 1),
                       detach_sample(enter=20 * S, took=300 * MS, restore=S + 1)):   # the later of exit and restore
            with self.subTest(sample=sample):
                samples = detach_samples()
                samples[2] = sample
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
                self.assertEqual((self.reason(got), got['sample'], got['duration_ns']), (('FAIL', 'DETACH_LATENCY'), 2, S + 1), got)

    def test_s3_detach_without_the_lock_held_is_observation_invalid(self):
        enter = 20 * S
        for kw in ({'lock': {'held_from_mono_ns': enter - MS, 'held_until_mono_ns': enter + 399 * MS}},   # released early
                   {'lock': {'held_from_mono_ns': enter + 1, 'held_until_mono_ns': enter + 2 * S}},       # taken late
                   {'lock': {}},
                   {'send': {'command_id': send_id(enter), 'start_mono_ns': enter - 50 * MS, 'response_mono_ns': enter}},  # answered by then
                   {'send': {'command_id': send_id(enter), 'start_mono_ns': enter + 1, 'response_mono_ns': None}},         # sent after
                   {'send': {}}):
            with self.subTest(kw=kw):
                samples = detach_samples()
                samples[2] = detach_sample(enter=enter, **kw)
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'OBSERVATION_INVALID'), 2), got)

    def test_s3_detach_that_sent_pause_or_cancel_fails(self):
        send = command('SendInput', send_id(30 * S))
        for commands in ([send, command('PauseRun', 'pause-1')], [send, command('CancelRun', 'cancel-1')],
                         [command('CancelRun', 'cancel-1')], []):
            with self.subTest(commands=commands):
                samples = detach_samples()
                samples[4] = detach_sample(enter=30 * S, commands=commands)
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'DETACH_COMMAND'), 4), got)

    def test_s3_fewer_detach_samples_than_ruled_fail(self):
        for n in (0, 4, 6):
            with self.subTest(n=n):
                got = tui_judge.detach_clause(detach_samples(n), DETACH_CLOCKS)
                self.assertEqual((self.reason(got), got['count'], got['required']), (('FAIL', 'DETACH_SAMPLE_COUNT'), n, 5), got)

    def test_s2_detach_times_on_another_clock_fail_clock_identity(self):
        for clocks in (dict(DETACH_CLOCKS, lock_poller=dict(CLOCK, boot_id='b2')), dict(DETACH_CLOCKS, proxy=None),
                       {'lock_poller': CLOCK}):
            with self.subTest(clocks=clocks):
                self.assertEqual(self.reason(tui_judge.detach_clause(detach_samples(), clocks)), ('FAIL', 'CLOCK_IDENTITY'))

    def test_s3_detach_needs_the_clock_of_every_source(self):
        # S2A-R-106: the clock identities of the driver, the proxy and the lock poller each present and all equal (the
        # agent's too when the round has one); the driver's alone, or one source missing, is CLOCK_IDENTITY.
        for clocks in ({'driver': CLOCK}, {'driver': CLOCK, 'proxy': CLOCK}, {'driver': CLOCK, 'lock_poller': CLOCK},
                       {'proxy': CLOCK, 'lock_poller': CLOCK}, dict(DETACH_CLOCKS, agent=None),
                       dict(DETACH_CLOCKS, agent=dict(CLOCK, boot_id='b2'))):
            with self.subTest(clocks=clocks):
                self.assertEqual(self.reason(tui_judge.detach_clause(detach_samples(), clocks)), ('FAIL', 'CLOCK_IDENTITY'))
        self.assertEqual(tui_judge.detach_clause(detach_samples(), dict(DETACH_CLOCKS, agent=dict(CLOCK)))['status'], 'PASS')

    def test_s3_detach_end_points_come_after_the_enter(self):
        # S2A-R-106: the TUI's exit and the screen's restore each come after t_enter; the later of the two hid an end
        # point at or before the Enter (Codex's exitBeforeEnter, restoreBeforeEnter): CLOCK_ORDER.
        enter = 20 * S
        for exit_ns, restore_ns, want in ((enter - 1, enter + 300 * MS, 'FAIL'), (enter + 300 * MS, enter - 1, 'FAIL'),
                                          (enter, enter + 300 * MS, 'FAIL'), (enter + 300 * MS, enter, 'FAIL'),
                                          (enter + 1, enter + 1, 'PASS')):
            with self.subTest(exit_ns=exit_ns, restore_ns=restore_ns):
                samples = detach_samples()
                samples[2] = dict(detach_sample(enter=enter), exit_mono_ns=exit_ns, restore_mono_ns=restore_ns)
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'CLOCK_ORDER'), got)
                if want == 'FAIL':
                    self.assertEqual(got['sample'], 2, got)

    def test_s3_detach_samples_are_distinct_observations(self):
        # S2A-R-107: five copies of one sample are one observation (Codex's repeated: PASS, samples=5). Each sample
        # carries its own id and its fresh TUI's (pid, start_time); an equal id or an equal TUI is DETACH_SAMPLE_DUPLICATE.
        one = detach_sample(enter=10 * S)
        got = tui_judge.detach_clause([copy.deepcopy(one) for _ in range(5)], DETACH_CLOCKS)
        self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'DETACH_SAMPLE_DUPLICATE'), 1), got)
        for key in ('id', 'tui'):
            with self.subTest(same=key):
                samples = detach_samples()
                samples[3][key] = copy.deepcopy(samples[1][key])
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
                self.assertEqual((self.reason(got), got['sample'], got['of'], got['same']),
                                 (('FAIL', 'DETACH_SAMPLE_DUPLICATE'), 3, 1, key), got)
        # Without its id or its TUI identity a sample is no observation of its own.
        for change in (lambda s: s.pop('id'), lambda s: s.update(id=''), lambda s: s.update(id=7), lambda s: s.pop('tui'),
                       lambda s: s.update(tui=None), lambda s: s.update(tui={'pid': 0, 'start_time': 1})):
            samples = detach_samples()
            change(samples[2])
            got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
            self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'SAMPLE_INVALID'), 2), got)

    def test_s3_detach_counts_one_logical_sendinput_by_command_id(self):
        # Strict reading 3 refined: exactly one logical SendInput, the one outstanding at t_enter (by command id);
        # transport retries of that id count once; two command ids, or a SendInput of another id, are DETACH_COMMAND
        # (kills N20: a duplicate SendInput accepted).
        enter = 20 * S
        own = command('SendInput', send_id(enter))
        samples = detach_samples()
        samples[2] = detach_sample(enter=enter, commands=[own, dict(own), dict(own)])
        self.assertEqual(tui_judge.detach_clause(samples, DETACH_CLOCKS)['status'], 'PASS')
        for commands in ([own, command('SendInput', 'send-other')], [command('SendInput', 'send-other')],
                         [own, command('PauseRun', send_id(enter))]):
            with self.subTest(commands=commands):
                samples = detach_samples()
                samples[2] = detach_sample(enter=enter, commands=commands)
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'DETACH_COMMAND'), 2), got)
        for commands in (['SendInput'], [{'name': 'SendInput'}], [command('SendInput', '')], [command('', send_id(enter))]):
            with self.subTest(commands=commands):
                samples = detach_samples()
                samples[2] = detach_sample(enter=enter, commands=commands)
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'SAMPLE_INVALID'), 2), got)
        samples = detach_samples()
        samples[2] = detach_sample(enter=enter, send={'start_mono_ns': enter - MS, 'response_mono_ns': None})   # no id
        got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
        self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'OBSERVATION_INVALID'), 2), got)

    def test_s3_detach_busy_proof_is_inclusive_at_both_ends(self):
        # Kills N02 (a lock released exactly at the end refused) and N03 (a SendInput sent exactly at the Enter
        # refused): the lock held over [t_enter, end] and the SendInput started at or before the Enter include equality.
        enter, took = 20 * S, 400 * MS
        samples = detach_samples()
        samples[2] = detach_sample(enter=enter, took=took, lock={'held_from_mono_ns': enter, 'held_until_mono_ns': enter + took},
                                   send={'command_id': send_id(enter), 'start_mono_ns': enter, 'response_mono_ns': None})
        self.assertEqual(tui_judge.detach_clause(samples, DETACH_CLOCKS)['status'], 'PASS')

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
        # The input kind needs no agent: absent, it conflicts with nothing.
        readers = {k: v for k, v in READERS.items() if k != 'agent'}
        self.assertEqual(tui_judge.start_identity('input', starts('input', TIMER), readers, {'driver': CLOCK})['status'], 'PASS')

    def test_s2_input_without_samples_is_observation_invalid(self):
        # Kills N26 (an empty input list accepted): no input sample proves no start reader.
        got = tui_judge.start_identity('input', [], READERS, {'driver': CLOCK})
        self.assertEqual(self.reason(got), ('FAIL', 'OBSERVATION_INVALID'), got)

    def test_s2_input_start_read_by_another_process_fails_start_reader(self):
        clocks = {'driver': CLOCK}
        self.assertEqual(tui_judge.start_identity('input', starts('input', TIMER), READERS, clocks)['status'], 'PASS')
        got = tui_judge.start_identity('input', starts('input', TUI), READERS, clocks)
        self.assertEqual((self.reason(got), got['why']), (('FAIL', 'RENDERER_CLOCK'), 'start'), got)
        for reader in (AGENT, dict(TIMER, start_time=7001)):
            with self.subTest(reader=reader):
                got = tui_judge.start_identity('input', starts('input', TIMER)[:2] + starts('input', reader)[2:], READERS, clocks)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'START_READER'), 2), got)

    def test_s2_event_start_on_another_boot_fails_clock_identity(self):
        same = {'driver': CLOCK, 'agent': dict(CLOCK)}
        self.assertEqual(tui_judge.start_identity('event', starts('event', AGENT), READERS, same)['status'], 'PASS')
        for agent in (dict(CLOCK, boot_id='other-boot'), dict(CLOCK, time_ns='time:[1]'), None, {'boot_id': '', 'time_ns': ''}):
            with self.subTest(agent=agent):
                got = tui_judge.start_identity('event', starts('event', AGENT), READERS, {'driver': CLOCK, 'agent': agent})
                self.assertEqual(self.reason(got), ('FAIL', 'CLOCK_IDENTITY'), got)
        got = tui_judge.start_identity('event', starts('event', TIMER), READERS, same)   # the driver, not the emitter
        self.assertEqual(self.reason(got), ('FAIL', 'START_READER'), got)
        self.assertEqual(self.reason(tui_judge.start_identity('event', [], READERS, same)), ('FAIL', 'OBSERVATION_INVALID'))

    # -- m4/tui/record.json
    def record(self):
        clauses = {k: derive.result('NOT_RUN', 'NOT_DELIVERED') for k in CLAUSES}
        clauses.update(markers=tui_judge.marker_clause({'nonce': NONCE, 'reaches': reaches()}),
                       anchors=tui_judge.anchor_clause(anchors()), cache=tui_judge.cache_clause(cache([page('body', 0, MS)])),
                       start_identity=tui_judge.start_identity('input', starts('input', TUI), READERS, {'driver': CLOCK}))
        return {'gate': False, 'mode': 'component', 'clauses': clauses,
                'detach': tui_judge.detach_clause(detach_samples(), DETACH_CLOCKS),
                'identities': {'timer': TIMER, 'renderer': TUI, 'host': None},
                'clocks': {'driver': CLOCK, 'sampler': CLOCK, 'agent': None},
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
                     'detach': lambda: tui_judge.detach_clause(samples, DETACH_CLOCKS),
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
            ev = tmpdir(self)
            collect.begin(ev)
            for name, more in (('reference', {'match': 'hard'}), ('admission', {'ok': True, 'verdict': {'status': 'OK'}}),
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
            code = collect.derive_files(ev, lambda _t: None)
            return code, (ev / 'test-results.jsonl').read_bytes()
        keep = {k: v for k, v in os.environ.items() if k not in ('HOH_M4_EXEC_ID', 'HOH_M4_LOCKS', 'HOH_M4_STARTED_MONO')}
        with mock.patch.dict(os.environ, dict(keep, HOH_M4_LOCKS='set'), clear=True):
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


if __name__ == '__main__':
    unittest.main()
