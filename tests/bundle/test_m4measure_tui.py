"""M4-T10 S2-A: the VmRSS sampler (scripts/product/m4measure/rss_poll.py) and the TUI round's pure evaluators
(tui_judge.py) with the m4/tui/record.json shape (plan P2, P2-L, P3, P5, P11; lead rulings Q5, Q6, Q11, R-106).

T10S2RssPoll runs the sampler on processes these tests start (python sleepers), or in-process on a /proc tree of its own
with a clock of its own. T10S2TuiJudge feeds synthetic facts. Nothing here is measurement evidence, and no test name
carries a TEST id: S2-A closes no AC (derive.REQUIRED keeps TEST-015-05 and TEST-064-02 release None)."""
import copy, inspect, json, os, shutil, signal, subprocess, sys, tempfile, time, unittest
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
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                return  # it ended after the checks above (FLK5152-R-101)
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


DETACH_CLOCKS = {'driver': CLOCK, 'lock_poller': CLOCK, 'proxy': CLOCK}   # every source of a round without a load agent
AGENT_CLOCKS = dict(DETACH_CLOCKS, agent=dict(CLOCK))                      # every source of a round with one
OTHER_NS = dict(CLOCK, time_ns='time:[4026532999]')                         # the same boot, another time namespace


def starts(kind, reader, n=3):
    return [{'kind': kind, 'id': f'80x24/{k}', 'start_reader': reader} for k in range(n)]


READERS = {'timer': TIMER, 'renderer': TUI, 'agent': AGENT}   # a round that declares a load agent
NO_AGENT = {'timer': TIMER, 'renderer': TUI}                  # a round that declares none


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
        self.assertEqual(tui_judge.detach_clause(detach_samples(), DETACH_CLOCKS, NO_AGENT)['status'], 'PASS')
        at_limit = detach_samples()
        at_limit[2] = detach_sample(enter=20 * S, took=S)   # "≤1s": inclusive
        got = tui_judge.detach_clause(at_limit, DETACH_CLOCKS, NO_AGENT)
        self.assertEqual((got['status'], got['max_ns']), ('PASS', S), got)
        for sample in (detach_sample(enter=20 * S, took=S + 1),
                       detach_sample(enter=20 * S, took=300 * MS, restore=S + 1)):   # the later of exit and restore
            with self.subTest(sample=sample):
                samples = detach_samples()
                samples[2] = sample
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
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
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'OBSERVATION_INVALID'), 2), got)

    def test_s3_detach_that_sent_pause_or_cancel_fails(self):
        send = command('SendInput', send_id(30 * S))
        for commands in ([send, command('PauseRun', 'pause-1')], [send, command('CancelRun', 'cancel-1')],
                         [command('CancelRun', 'cancel-1')], []):
            with self.subTest(commands=commands):
                samples = detach_samples()
                samples[4] = detach_sample(enter=30 * S, commands=commands)
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'DETACH_COMMAND'), 4), got)

    def test_s3_fewer_detach_samples_than_ruled_fail(self):
        for n in (0, 4, 6):
            with self.subTest(n=n):
                got = tui_judge.detach_clause(detach_samples(n), DETACH_CLOCKS, NO_AGENT)
                self.assertEqual((self.reason(got), got['count'], got['required']), (('FAIL', 'DETACH_SAMPLE_COUNT'), n, 5), got)

    def test_s2_detach_times_on_another_clock_fail_clock_identity(self):
        for clocks in (dict(DETACH_CLOCKS, lock_poller=dict(CLOCK, boot_id='b2')), dict(DETACH_CLOCKS, proxy=None),
                       {'lock_poller': CLOCK}):
            with self.subTest(clocks=clocks):
                self.assertEqual(self.reason(tui_judge.detach_clause(detach_samples(), clocks, NO_AGENT)), ('FAIL', 'CLOCK_IDENTITY'))

    def test_s3_detach_needs_the_clock_of_every_source(self):
        # S2A-R-106: the clock identities of the driver, the proxy and the lock poller each present and all equal (the
        # agent's too when the round has one); the driver's alone, or one source missing, is CLOCK_IDENTITY.
        # DC-T10S2A-CLOCKS D3: the round declares its load agent in `readers` (READERS, the last two rows and the PASS),
        # which makes 'agent' a required source; a null agent clock fails because it is required, not as an entry.
        for readers, clocks in ((NO_AGENT, {'driver': CLOCK}), (NO_AGENT, {'driver': CLOCK, 'proxy': CLOCK}),
                                (NO_AGENT, {'driver': CLOCK, 'lock_poller': CLOCK}), (NO_AGENT, {'proxy': CLOCK, 'lock_poller': CLOCK}),
                                (READERS, dict(DETACH_CLOCKS, agent=None)), (READERS, dict(DETACH_CLOCKS, agent=dict(CLOCK, boot_id='b2')))):
            with self.subTest(clocks=clocks):
                self.assertEqual(self.reason(tui_judge.detach_clause(detach_samples(), clocks, readers)), ('FAIL', 'CLOCK_IDENTITY'))
        self.assertEqual(tui_judge.detach_clause(detach_samples(), dict(DETACH_CLOCKS, agent=dict(CLOCK)), READERS)['status'], 'PASS')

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
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
                self.assertEqual(self.reason(got), (want, None if want == 'PASS' else 'CLOCK_ORDER'), got)
                if want == 'FAIL':
                    self.assertEqual(got['sample'], 2, got)

    def test_s3_detach_exit_and_restore_both_at_the_enter_fail_clock_order(self):
        # S2A-R-304, kills X13 (both end points equal to the Enter accepted): an exit and a restore at the Enter's own
        # instant are not after it: CLOCK_ORDER, as either one alone.
        enter = 20 * S
        samples = detach_samples()
        samples[2] = dict(detach_sample(enter=enter), exit_mono_ns=enter, restore_mono_ns=enter)
        got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
        self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'CLOCK_ORDER'), 2), got)

    def test_s3_detach_samples_are_distinct_observations(self):
        # S2A-R-107: five copies of one sample are one observation (Codex's repeated: PASS, samples=5). Each sample
        # carries its own id and its fresh TUI's (pid, start_time); an equal id or an equal TUI is DETACH_SAMPLE_DUPLICATE.
        one = detach_sample(enter=10 * S)
        got = tui_judge.detach_clause([copy.deepcopy(one) for _ in range(5)], DETACH_CLOCKS, NO_AGENT)
        self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'DETACH_SAMPLE_DUPLICATE'), 1), got)
        for key in ('id', 'tui'):
            with self.subTest(same=key):
                samples = detach_samples()
                samples[3][key] = copy.deepcopy(samples[1][key])
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
                self.assertEqual((self.reason(got), got['sample'], got['of'], got['same']),
                                 (('FAIL', 'DETACH_SAMPLE_DUPLICATE'), 3, 1, key), got)
        # Without its id or its TUI identity a sample is no observation of its own.
        for change in (lambda s: s.pop('id'), lambda s: s.update(id=''), lambda s: s.update(id=7), lambda s: s.pop('tui'),
                       lambda s: s.update(tui=None), lambda s: s.update(tui={'pid': 0, 'start_time': 1})):
            samples = detach_samples()
            change(samples[2])
            got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
            self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'SAMPLE_INVALID'), 2), got)

    def test_s3_detach_a_reused_pid_with_another_start_time_is_another_tui(self):
        # S2A-R-304, kills X07 (a duplicate by pid alone): a TUI is (pid, start_time), so a later TUI that got an earlier
        # one's pid back is another process and its sample counts: five samples, PASS.
        samples = detach_samples()
        samples[3]['tui'] = {'pid': samples[1]['tui']['pid'], 'start_time': samples[1]['tui']['start_time'] + 1}
        got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
        self.assertEqual((got['status'], got['samples']), ('PASS', 5), got)

    def test_s3_detach_samples_with_equal_enter_times_both_count(self):
        # S2A-R-304, kills X18 (samples merged on equal times): a sample is its own id and its own TUI, not its times;
        # two samples of distinct id and TUI with the same Enter instant both count: five samples, PASS.
        samples = detach_samples()
        samples[3] = dict(detach_sample(enter=samples[1]['enter_mono_ns']), id='detach@again',
                          tui={'pid': 4321, 'start_time': 98765})
        got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
        self.assertEqual((got['status'], got['samples']), ('PASS', 5), got)

    def test_s3_detach_counts_one_logical_sendinput_by_command_id(self):
        # Strict reading 3 refined: exactly one logical SendInput, the one outstanding at t_enter (by command id);
        # transport retries of that id count once; two command ids, or a SendInput of another id, are DETACH_COMMAND
        # (kills N20: a duplicate SendInput accepted).
        enter = 20 * S
        own = command('SendInput', send_id(enter))
        samples = detach_samples()
        samples[2] = detach_sample(enter=enter, commands=[own, dict(own), dict(own)])
        self.assertEqual(tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)['status'], 'PASS')
        for commands in ([own, command('SendInput', 'send-other')], [command('SendInput', 'send-other')],
                         [own, command('PauseRun', send_id(enter))]):
            with self.subTest(commands=commands):
                samples = detach_samples()
                samples[2] = detach_sample(enter=enter, commands=commands)
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'DETACH_COMMAND'), 2), got)
        for commands in (['SendInput'], [{'name': 'SendInput'}], [command('SendInput', '')], [command('', send_id(enter))]):
            with self.subTest(commands=commands):
                samples = detach_samples()
                samples[2] = detach_sample(enter=enter, commands=commands)
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'SAMPLE_INVALID'), 2), got)
        samples = detach_samples()
        samples[2] = detach_sample(enter=enter, send={'start_mono_ns': enter - MS, 'response_mono_ns': None})   # no id
        got = tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)
        self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'OBSERVATION_INVALID'), 2), got)

    def test_s3_detach_busy_proof_is_inclusive_at_both_ends(self):
        # Kills N02 (a lock released exactly at the end refused) and N03 (a SendInput sent exactly at the Enter
        # refused): the lock held over [t_enter, end] and the SendInput started at or before the Enter include equality.
        enter, took = 20 * S, 400 * MS
        samples = detach_samples()
        samples[2] = detach_sample(enter=enter, took=took, lock={'held_from_mono_ns': enter, 'held_until_mono_ns': enter + took},
                                   send={'command_id': send_id(enter), 'start_mono_ns': enter, 'response_mono_ns': None})
        self.assertEqual(tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT)['status'], 'PASS')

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
        otherwise (the timer read every start; five distinct detach samples); neither changes them."""
        before = copy.deepcopy((clocks, readers))
        start = tui_judge.start_identity('input', starts('input', TIMER), readers, clocks)
        detach = tui_judge.detach_clause(detach_samples(), clocks, readers)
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
                'detach': tui_judge.detach_clause(detach_samples(), DETACH_CLOCKS, NO_AGENT),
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
                     'detach': lambda: tui_judge.detach_clause(samples, DETACH_CLOCKS, NO_AGENT),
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



# ---- S2-B: tui_path.py, the release TUI path's launch, readback and facts ------------------------------------------
import private, tui_path  # noqa: E402
from private import SetupError  # noqa: E402


def proxy_request(**kw):
    """A request record in the shape `m4_measure proxy` writes (crates/hoh-app/examples/m4_measure/proxy.rs)."""
    r = {'type': 'request', 'conn': 1, 'seq': 1, 'method': 'GET', 'path': '/v1/artifacts/a1', 'query': {},
         'range': [0, 1023], 'command': None, 'start_mono_ns': 10 * MS, 'wire_in': 80, 'status': 206,
         'headers_mono_ns': 11 * MS, 'content_type': 'application/octet-stream', 'end_mono_ns': 12 * MS,
         'ended_by': 'body', 'bytes': 1024, 'wire_out': 1200, 'frames': 0, 'items': None,
         # DC-T10S2B-OBS r2 E2: the request's upload as read from the client and as written to the host.
         'body_state': 'complete', 'trailers': False, 'upload_bytes': 80, 'upload_state': 'delivered',
         # Fix 2b (Q5): the decoded query keys the request repeated (none).
         'query_repeated': []}
    r.update(kw)
    # DC-T10S2B-OBS r3 E3: when the request's upload was written to the host in full (its drain's completion on a full
    # close); a delivered upload has it, a truncated one is null.
    r.setdefault('upload_done_mono_ns', r['start_mono_ns'] if r['upload_state'] == 'delivered' else None)
    return r


def EVENTS(conn, frames=1, **kw):
    """The event stream's request (GET /v1/events) on `conn`, ended by the proxy's stop with `frames` events."""
    return proxy_request(conn=conn, seq=1, path='/v1/events', range=None, status=200, content_type='text/event-stream',
                         start_mono_ns=2 * MS, headers_mono_ns=3 * MS, end_mono_ns=100 * S, ended_by='proxy_stop',
                         body_state='truncated', bytes=45, frames=frames, **kw)


def driver_sample(size, k, start, latency, timer):
    """An input sample in the shape `m4_measure tui` writes (crates/hoh-app/examples/m4_measure/tui.rs)."""
    return {'kind': 'input', 'size': size, 'id': f'{size}/{k}', 'start_mono_ns': start,
            'visible_mono_ns': start + latency, 'latency_ns': latency, 'clock': 'outer_pty', 'timer': timer,
            'read_mono_ns': start + latency, 'start_reader': timer, 'input': 'char', 'expected': '> m'}


class T10S2BTuiPathFacts(unittest.TestCase):
    """The proxy's and the driver's records as tui_judge and judge read them (the S2-B shapes)."""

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

    def test_s2b_proxy_facts_feed_the_cache_clause(self):
        lines = [proxy_request(),
                 proxy_request(seq=2, path='/v1/runs/r1/events', query={'limit': '200', 'after': '0'}, range=None,
                               status=200, content_type='application/json', items=150, bytes=9000,
                               start_mono_ns=13 * MS, headers_mono_ns=14 * MS, end_mono_ns=15 * MS),
                 proxy_request(seq=3, path='/v1/runs/r1', range=None, status=200, start_mono_ns=9 * MS,
                               headers_mono_ns=9 * MS, end_mono_ns=10 * MS),
                 {'type': 'sse', 'conn': 2, 'seq': 41, 'id': '41', 'mono_ns': 16 * MS, 'data_bytes': 300,
                  'text_bytes': 0, 'json': True},
                 # DC-T10S2B-OBS r2 E1: an event belongs to its event-stream request (its connection's frames).
                 EVENTS(conn=2),
                 ]
        facts = tui_path.cache_facts(ev_of(proxy_log(lines), {'start_mono_ns': 8 * MS, 'stable_mono_ns': 20 * MS,
                                                              'head_seq': 40}))
        self.assertEqual([r['kind'] for r in facts['requests']], ['body', 'descriptors', 'run', 'events'])
        self.assertEqual(facts['requests'][1]['limit'], 200)
        self.assertEqual(facts['sse_frames'], [{'seq': 41, 'body_bytes': 0}])
        self.assertEqual(tui_judge.cache_clause(facts)['status'], 'PASS', tui_judge.cache_clause(facts))

    def test_s2b_an_abandoned_page_is_in_flight_until_its_close(self):
        # Two pages end by the client's close at 30 ms; a third starting at 20 ms is the third in flight. Ended at
        # their response heads (11 ms) they would not overlap it.
        pages = [proxy_request(seq=n, start_mono_ns=10 * MS, headers_mono_ns=11 * MS, end_mono_ns=30 * MS,
                               ended_by='client_close', bytes=100) for n in (1, 2)]
        pages.append(proxy_request(seq=3, start_mono_ns=20 * MS, headers_mono_ns=21 * MS, end_mono_ns=22 * MS))
        attach = {'start_mono_ns': 0, 'stable_mono_ns': 5 * MS, 'head_seq': 0}
        verdict = tui_judge.cache_clause(tui_path.cache_facts(ev_of(proxy_log(pages), attach)))
        self.assertEqual((verdict['status'], verdict['reason']), ('FAIL', 'CACHE_IN_FLIGHT'), verdict)
        at_head = [dict(p, end_mono_ns=p['headers_mono_ns']) for p in pages]
        self.assertEqual(tui_judge.cache_clause(tui_path.cache_facts(ev_of(proxy_log(at_head), attach)))['status'], 'PASS')

    def test_s2b_command_attempts_are_grouped_by_their_id(self):
        def post(seq, cid, start):
            return proxy_request(seq=seq, method='POST', path='/v1/commands', range=None, status=200,
                                 command={'name': 'SendInput', 'command_id': cid}, start_mono_ns=start,
                                 headers_mono_ns=start + MS, end_mono_ns=start + 2 * MS)
        facts = tui_path.command_facts(ev_of(proxy_log([post(1, 'c1', 10 * MS), post(2, 'c1', 20 * MS),
                                                         post(3, 'c2', 30 * MS), proxy_request(seq=4)])))
        self.assertEqual(facts['commands'], [{'name': 'SendInput', 'command_id': 'c1'},
                                             {'name': 'SendInput', 'command_id': 'c2'}])
        self.assertEqual([a['start_mono_ns'] for a in facts['by_id']['c1']['attempts']], [10 * MS, 20 * MS])
        self.assertEqual(facts['by_id']['c1']['attempts'][0]['response_mono_ns'], 11 * MS)

    def test_s2b_driver_samples_feed_terminal_p95_and_an_unseen_input_is_lost(self):
        # DC-T10S2B-OBS r3 V1 (samples.owner): the samples are timed by the run's driver, the TUI is the run's.
        timer, renderer = TIMER, TUI
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            (d / 'samples').mkdir()
            sent = {}
            for size in judge.TERMINAL_SIZES:
                # DC-T10S2B-OBS r2 F1: each sample records its frame index.
                rows = [dict(driver_sample(size, k, k * S, 20 * MS, timer), frame_index=k) for k in range(1, 1001)]
                (d / 'samples' / f'tui_input-{size}.jsonl').write_text(
                    ''.join(json.dumps(r) + '\n' for r in rows))
                sent[size] = [r['id'] for r in rows]
            # r2 E1: the samples pass the boundary with the driver's result.
            ev = ev_of(proxy_log([]), sent=sent, samples={
                size: tui_path.read_jsonl(d / 'samples' / f'tui_input-{size}.jsonl') for size in judge.TERMINAL_SIZES})
            samples = [s for size in judge.TERMINAL_SIZES for s in tui_path.input_samples(ev, size)['samples']]
            verdict = judge.terminal_p95('input', samples, renderer, sent, timer)
            self.assertEqual(verdict['status'], 'PASS', verdict)
            sent['80x24'].append('80x24/1001')
            verdict = judge.terminal_p95('input', samples, renderer, sent, timer)
            self.assertEqual(verdict['reason'], 'SAMPLE_LOST', verdict)


def proxy_log(records, **final):
    """A complete proxy log around `records` (request records and sse lines, as proxy.rs writes them): each request's
    `start` line before its record, a `connection` line per connection after its records with the events it recorded
    (DC-T10S2B-OBS r2 E1), the final summary last (DC-T10S2B-OBS O6)."""
    out = []
    for r in records:
        if r.get('type') == 'request':
            out.append({'type': 'start', 'conn': r['conn'], 'seq': r['seq'], 'method': r['method'], 'path': r['path'],
                        'start_mono_ns': r['start_mono_ns'], 'mono_ns': r['start_mono_ns']})
        out.append(r)
    conns = []
    for r in records:
        if r.get('type') in ('request', 'sse') and r.get('conn') not in conns:
            conns.append(r.get('conn'))
    for c in conns:
        out.append({'type': 'connection', 'conn': c, 'ended_by': 'ended', 'client_eof_mono_ns': 99 * S,
                    'host_eof_mono_ns': 99 * S, 'sse_frames': sum(r.get('type') == 'sse' and r.get('conn') == c
                                                                   for r in records), 'mono_ns': 99 * S})
    n = sum(r.get('type') == 'request' for r in records)
    summary = {'type': 'final', 'connections': len(conns), 'relays_started': len(conns), 'relays_joined': len(conns),
               'unjoined_relays': 0, 'connect_failed': 0, 'requests_started': n, 'requests_ended': n, 'requests': n,
               'uploads_truncated': 0, 'sse_frames': sum(r.get('type') == 'sse' for r in records), 'log_errors': 0,
               'swap': {'restored': True, 'removed_own_socket': True}, 'ok': True, 'mono_ns': 100 * S}
    summary.update(final)
    return out + [summary]


ATTACH = {'start_mono_ns': 0, 'stable_mono_ns': 5 * MS, 'head_seq': 0}


def run_timer(k):
    """Run k's driver (the outer timer) and TUI: one run per detach sample (DC-T10S2B-OBS r3 V1, R-402); run 0's are
    TIMER and TUI."""
    return {'pid': TIMER['pid'] + 10 * k, 'start_time': TIMER['start_time'] + k}


def run_tui(k):
    return {'pid': TUI['pid'] + 10 * k, 'start_time': TUI['start_time'] + k}


def driver_result(attach=ATTACH, proxy_exit=0, sent=None, seen=None, run=0):
    """The driver's result.json of a run (tui.rs `run`): done, valid, the proxy's exit, one boot, the attach settled quiet,
    every settle quiet (the first screen's and each size's end); run `run`'s driver and TUI."""
    sent = {} if sent is None else sent
    seen = dict(sent) if seen is None else seen
    return {'ended_by': 'done', 'driver': run_timer(run), 'tui': run_tui(run), 'clocks': {'driver': CLOCK, 'proxy': dict(CLOCK)},
            'attach': {'start_mono_ns': attach['start_mono_ns'], 'first_screen_mono_ns': attach['stable_mono_ns'],
                       'stable_mono_ns': attach['stable_mono_ns'], 'settled': 'quiet'},
            'sent': sent, 'seen': seen, 'unseen': [], 'retracted': [], 'interrupted': [], 'unconfirmed': [],
            'observation': {'status': 'valid'}, 'teardown': {'proxy': {'exit': proxy_exit}},
            'log': [{'settle': at, 'outcome': 'quiet'} for at in ['first-screen'] + [f'{size}/end' for size in sent]]}


def ev_of(log, attach=ATTACH, proxy_exit=0, samples=None, sent=None):
    """DC-T10S2B-OBS r2 E1: the boundary's value for a proxy log, the driver's result around it and its samples (every
    converter takes only this value)."""
    return tui_path.evidence(log, driver_result(attach, proxy_exit, sent), samples or {}, attach['head_seq'])


def post(seq, name, cid, start, head=None, end=None, **kw):
    """A `POST /v1/commands` record (its response head at `head`, null when none came). Without a response the attempt
    ended at the client's close with no body byte (DC-T10S2B-OBS r3 V1, R-401: a body end or body bytes only after a
    response head; the detach's SendInput ends when its TUI exits)."""
    if head is None:
        kw = dict(dict(ended_by='client_close', body_state='cancelled', bytes=0, wire_out=0), **kw)
    return proxy_request(seq=seq, conn=seq, method='POST', path='/v1/commands', range=None, status=None if head is None else 200,
                         command=None if name is None else {'name': name, 'command_id': cid}, start_mono_ns=start,
                         headers_mono_ns=head, end_mono_ns=start + 2 * MS if end is None else end, **kw)


# DC-T10S2B-OBS r3 V1 (R-402): detach_verdict takes one run's evidence per sample. The red commit's adapter calls the
# round-3 API (one evidence, its samples as given) on 66173c1a.
R3_DETACH = 'runs' in inspect.signature(tui_path.detach_verdict).parameters


def detach_judge(runs, registered, enters, clocks=DETACH_CLOCKS, readers=NO_AGENT):
    """The round's detach samples as the round builds them (DC-T10S2B-OBS r2 E1, R-312; r3 V1, R-402): sample k from
    run k's evidence with the TUI run k's readback registered (tui_path.detach_sample: its commands by time window and
    ownership, never by the SendInput's id; the TUI's end, restore and the lock as detach_sample (this file) makes
    them), judged together (tui_path.detach_verdict)."""
    samples = []
    for ev, tui, (enter, _) in zip(runs, registered, enters):
        shape = detach_sample(enter=enter)
        samples.append(tui_path.detach_sample(ev, id=shape['id'], tui=tui, enter=enter, exit=shape['exit_mono_ns'],
                                              restore=shape['restore_mono_ns'], lock=shape['lock']))
    if R3_DETACH:
        return tui_path.detach_verdict(tuple(runs), samples, clocks, readers)
    return tui_path.detach_verdict(runs[0], samples, clocks, readers)


def detach_of(log, enters, attach=ATTACH):
    """The detach verdict of five runs that each recorded the proxy log `log` (run k: its own driver and TUI)."""
    runs = [tui_path.evidence(copy.deepcopy(log), driver_result(attach, run=k), {}, attach['head_seq'])
            for k in range(len(enters))]
    return detach_judge(runs, [run_tui(k) for k in range(len(enters))], enters)


class T10S2BFix1Facts(unittest.TestCase):
    """DC-T10S2B-OBS O6-O8 from raw proxy records to the final judge: complete evidence or OBSERVATION_INVALID, the
    converted facts bound (round-1 mutants Y1-Y6, Y8), commands per attempt, the route default limit."""

    def verdict(self, records, proxy_exit=0, attach=ATTACH, log=None):
        facts = tui_path.cache_facts(ev_of(proxy_log(records) if log is None else log, attach, proxy_exit))
        got = tui_judge.cache_clause(facts)
        return got['status'], got.get('reason'), got

    def test_s2b_fix1_incomplete_proxy_evidence_is_observation_invalid(self):
        # R-104: three pages in flight, the third's record missing (its relay blocked at the stop): peak 2 would PASS.
        pages = [proxy_request(conn=n, seq=n, start_mono_ns=10 * MS, end_mono_ns=50 * MS) for n in (1, 2, 3)]
        log = proxy_log(pages)
        self.assertEqual(self.verdict(None, log=log)[:2], ('FAIL', 'CACHE_IN_FLIGHT'))
        cut = [line for line in log if not (line.get('type') == 'request' and line['seq'] == 3)]
        cut[-1] = dict(cut[-1], requests_ended=2, requests=2)
        self.assertEqual(self.verdict(None, log=cut)[:2], ('FAIL', 'OBSERVATION_INVALID'), self.verdict(None, log=cut))
        good = [proxy_request()]
        self.assertEqual(self.verdict(good)[:2], ('PASS', None))
        broken = {
            'proxy exit 1': dict(proxy_exit=1),
            'proxy exit unknown': dict(proxy_exit=None),
            'no final line': dict(log=proxy_log(good)[:-1]),
            'final not last': dict(log=proxy_log(good)[-1:] + proxy_log(good)[:-1]),
            'final not ok': dict(log=proxy_log(good, ok=False)),
            'unjoined relay': dict(log=proxy_log(good, unjoined_relays=1)),
            'log write error': dict(log=proxy_log(good, log_errors=2)),
            'summary counts more': dict(log=proxy_log(good, requests_started=2)),
            'record without start': dict(log=[line for line in proxy_log(good) if line['type'] != 'start']),
            'stray host bytes': dict(log=proxy_log([proxy_request(), {'type': 'stray', 'conn': 1, 'side': 'host',
                                                                       'bytes': 9, 'mono_ns': 13 * MS}])),
            'connect failed': dict(log=proxy_log([proxy_request(), {'type': 'connect_failed', 'conn': 2,
                                                                     'error': 'refused', 'mono_ns': 13 * MS}])),
            'unreadable exchange': dict(log=proxy_log([proxy_request(invalid='chunk framing: chunk size')])),
            'no end': dict(log=proxy_log([proxy_request(end_mono_ns=None)])),
        }
        for name, kw in broken.items():
            with self.subTest(name):
                status, reason, got = self.verdict(good, **kw)
                self.assertEqual((status, reason), ('FAIL', 'OBSERVATION_INVALID'), got)
                ev = ev_of(kw.get('log', proxy_log(good)), ATTACH, kw.get('proxy_exit', 0))
                self.assertEqual(tui_path.cache_verdict(ev)['reason'], 'OBSERVATION_INVALID')

    def test_s2b_fix1_converted_facts_keep_every_value_the_judge_reads(self):
        # Round-1 mutants Y1-Y3, Y5, Y6, Y8: each converted value decides the verdict.
        body = proxy_request()
        cases = {
            # Y1: an SSE frame's public text is its body bytes: a replayed body.
            'replayed text': ([body, {'type': 'sse', 'conn': 2, 'seq': 5, 'id': '5', 'mono_ns': 4 * MS,
                                      'data_bytes': 90, 'text_bytes': 7, 'json': True}, EVENTS(conn=2)],
                              dict(ATTACH, head_seq=10), 'INITIAL_REPLAY'),
            # Y2: the range as requested, over 256 KiB.
            'range over the page': ([proxy_request(range=[0, 262144], bytes=1000)], ATTACH, 'CACHE_PAGE_BYTES'),
            # Y3: a record without its end is no page that ended at its head.
            'missing end': ([body, proxy_request(conn=2, seq=2, end_mono_ns=None)], ATTACH, 'OBSERVATION_INVALID'),
            # Y5: a descriptor page's items over its limit.
            'items over limit': ([body, proxy_request(conn=2, seq=2, path='/v1/runs/r1/events', range=None,
                                                      query={'limit': '100'}, items=150)], ATTACH, 'CACHE_PAGE_LIMIT'),
            # Y6: the body bytes forwarded, over 256 KiB.
            'bytes over the page': ([proxy_request(bytes=300_000)], ATTACH, 'CACHE_PAGE_BYTES'),
            # Y8: a page is in flight from its request start, not its response head (C's head comes after A's end).
            'start not head': ([proxy_request(conn=1, seq=1, start_mono_ns=10 * MS, headers_mono_ns=11 * MS, end_mono_ns=50 * MS),
                                proxy_request(conn=2, seq=2, start_mono_ns=20 * MS, headers_mono_ns=21 * MS, end_mono_ns=60 * MS),
                                proxy_request(conn=3, seq=3, start_mono_ns=30 * MS, headers_mono_ns=55 * MS, end_mono_ns=70 * MS)],
                               ATTACH, 'CACHE_IN_FLIGHT'),
            # Out of order: a page that ends before it starts.
            'end before start': ([body, proxy_request(conn=2, seq=2, start_mono_ns=30 * MS, headers_mono_ns=31 * MS,
                                                      end_mono_ns=20 * MS)], ATTACH, 'OBSERVATION_INVALID'),
        }
        for name, (records, attach, reason) in cases.items():
            with self.subTest(name):
                status, got_reason, got = self.verdict(records, attach=attach)
                self.assertEqual((status, got_reason), ('FAIL', reason), got)

    def test_s2b_fix1_retries_merge_only_when_their_names_agree(self):
        # R-105: five detach samples from raw records; the third's id carries a SendInput and then a CancelRun.
        enters = [((10 + 5 * k) * S, f'c{k}') for k in range(5)]
        # DC-T10S2B-OBS r2 E1 (R-312, D8): a SendInput is outstanding at its Enter when an attempt spans the Enter.
        good = [post(k + 1, 'SendInput', cid, enter - 50 * MS, end=enter + 500 * MS) for k, (enter, cid) in enumerate(enters)]
        clash = good + [post(6, 'CancelRun', 'c2', enters[2][0] - 10 * MS)]
        # DC-T10S2B-OBS r2 E1: invalid evidence gives no converted fact; the samples a merge by id would give, by hand.
        merged = [detach_sample(enter=enter, send={'command_id': cid, 'start_mono_ns': enter - 50 * MS,
                                                   'response_mono_ns': None},
                                commands=[command('SendInput', cid)] + ([command('CancelRun', cid)] if k == 2 else []))
                  for k, (enter, cid) in enumerate(enters)]
        naive = tui_judge.detach_clause(merged, DETACH_CLOCKS, NO_AGENT)
        self.assertNotEqual(naive['status'], 'PASS', f'a CancelRun merged into the SendInput of its id: {naive}')
        self.assertEqual(naive['reason'], 'DETACH_COMMAND', naive)
        got = detach_of(proxy_log(clash), enters)
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), got)
        ev = ev_of(proxy_log(good))
        facts = tui_path.command_facts(ev)
        self.assertEqual(facts.get('invalid'), [])
        self.assertEqual(detach_of(proxy_log(good), enters)['status'], 'PASS')
        unparsed = good + [post(6, None, None, enters[2][0] - 10 * MS)]
        ev = ev_of(proxy_log(unparsed))
        facts = tui_path.command_facts(ev)
        self.assertTrue(facts.get('invalid'), facts)
        # r2 E1: a command that does not parse makes the evidence invalid at the boundary: no command is converted.
        self.assertEqual(detach_of(proxy_log(unparsed), enters)['reason'], 'OBSERVATION_INVALID')

    def test_s2b_fix1_an_attempt_without_a_response_has_no_response_time(self):
        # Y4: the first attempt was cut (its end before the Enter, no response head) and the retry is outstanding:
        # the SendInput has no response, busy. Its end is no response.
        enter = 10 * S
        records = [post(1, 'SendInput', 'c0', enter - 300 * MS, end=enter - 200 * MS),
                   post(2, 'SendInput', 'c0', enter - 100 * MS, end=enter + 3 * S)]
        facts = tui_path.command_facts(ev_of(proxy_log(records)))
        self.assertEqual([a['response_mono_ns'] for a in facts['by_id']['c0']['attempts']], [None, None])
        enters = [(enter, 'c0')] + [((15 + 5 * k) * S, f'c{k + 1}') for k in range(4)]
        # r2 E1 (R-312, D8): each outstanding SendInput's attempt spans its Enter.
        records += [post(3 + k, 'SendInput', cid, at - 50 * MS, end=at + 500 * MS) for k, (at, cid) in enumerate(enters[1:])]
        got = detach_of(proxy_log(records), enters)
        self.assertEqual(got['status'], 'PASS', got)

    def test_s2b_fix1_a_descriptor_page_without_limit_reads_the_route_default(self):
        # R-112: crates/hoh-app/src/host/query.rs:261 and :499, parse_limit(params, 100, 500).
        body = proxy_request()
        for path in ('/v1/runs/r1/timeline', '/v1/runs/r1/events', '/v1/timeline', '/v1/project/events'):
            with self.subTest(path):
                page = proxy_request(conn=2, seq=2, path=path, range=None, query={'after': '0'}, items=100)
                self.assertEqual(self.verdict([body, page])[:2], ('PASS', None), self.verdict([body, page]))
                self.assertEqual(self.verdict([body, dict(page, items=101)])[:2], ('FAIL', 'CACHE_PAGE_LIMIT'))
        page = proxy_request(conn=2, seq=2, path='/v1/runs/r1/timeline', range=None, items=10)
        self.assertEqual(self.verdict([body, dict(page, query={'limit': 'abc'})])[:2], ('FAIL', 'OBSERVATION_INVALID'))
        # DC-T10S2B-OBS r3 V1 (R-408): a limit the host refuses (outside 1..=500) is no page it served as recorded.
        self.assertEqual(self.verdict([body, dict(page, query={'limit': '0'})])[:2], ('FAIL', 'OBSERVATION_INVALID'))

    def test_s2b_fix1_a_recorded_input_sample_names_its_start_reader(self):
        # R-114 compat: the driver's sample shape (tui.rs record) carries start_reader, the timer.
        timer, renderer = {'pid': 10, 'start_time': 5}, {'pid': 11, 'start_time': 6}
        samples = [driver_sample('80x24', k, k * S, 20 * MS, timer) for k in range(1, 4)]
        got = tui_judge.start_identity('input', samples, {'timer': timer, 'renderer': renderer}, DETACH_CLOCKS)
        self.assertEqual(got['status'], 'PASS', got)


# ---- DC-T10S2B-OBS r2 E1: one validation boundary, every converter on its validated value -------------------------
FIX2_ENTERS = [((10 + 5 * k) * S, f'c{k}') for k in range(5)]
FIX2_TIMER, FIX2_TUI = {'pid': 10, 'start_time': 5}, {'pid': 11, 'start_time': 6}
FIX2_SIZES = ('80x24', '180x40')


def fix2_set():
    """One valid evidence set in the shapes proxy.rs and tui.rs write: the proxy's log of one TUI run (a getRun, the
    event stream with one event, a body page, a descriptor page, five SendInputs the detach samples' Enters find in
    flight), the driver's result.json, its input samples per size and the getRun watermark."""
    records = [
        proxy_request(conn=1, seq=1, path='/v1/runs/r1', range=None, status=200, content_type='application/json',
                      start_mono_ns=9 * MS, headers_mono_ns=9 * MS, end_mono_ns=10 * MS, bytes=300),
        EVENTS(conn=2),
        {'type': 'sse', 'conn': 2, 'seq': 41, 'id': '41', 'mono_ns': 16 * MS, 'data_bytes': 31, 'text_bytes': 0,
         'json': True},
        proxy_request(conn=3, seq=1, start_mono_ns=13 * MS, headers_mono_ns=14 * MS, end_mono_ns=15 * MS),
        proxy_request(conn=4, seq=1, path='/v1/runs/r1/events', query={'limit': '200', 'after': '0'}, range=None,
                      status=200, content_type='application/json', items=150, bytes=9000, start_mono_ns=16 * MS,
                      headers_mono_ns=17 * MS, end_mono_ns=18 * MS),
    ] + [post(5 + k, 'SendInput', cid, t - 50 * MS, end=t + 500 * MS) for k, (t, cid) in enumerate(FIX2_ENTERS)]
    samples = {size: [dict(driver_sample(size, k, (30 + k) * S + n * 100 * S, 20 * MS, FIX2_TIMER), frame_index=k + 3)
                      for k in range(1, 4)] for n, size in enumerate(FIX2_SIZES)}
    settles = [{'settle': 'first-screen', 'outcome': 'quiet'}] + [{'settle': f'{size}/end', 'outcome': 'quiet'}
                                                                 for size in FIX2_SIZES]
    driver = {'ended_by': 'done', 'driver': FIX2_TIMER, 'tui': FIX2_TUI,
              'clocks': {'driver': CLOCK, 'proxy': dict(CLOCK)},
              'attach': {'start_mono_ns': 8 * MS, 'first_screen_mono_ns': 19 * MS, 'stable_mono_ns': 20 * MS,
                         'settled': 'quiet'},
              'sent': {size: [x['id'] for x in samples[size]] for size in FIX2_SIZES},
              'seen': {size: [x['id'] for x in samples[size]] for size in FIX2_SIZES},
              'unseen': [], 'retracted': [], 'interrupted': [], 'unconfirmed': [],
              'observation': {'status': 'valid'}, 'teardown': {'proxy': {'exit': 0}}, 'log': settles}
    return {'proxy': proxy_log(records), 'driver': driver, 'samples': samples, 'head_seq': 40}


def fix2_text(lines):
    """The proxy log as its file holds it: objects one per line, a str line as written (a cut or a non-object)."""
    return ''.join((line if isinstance(line, str) else json.dumps(line)) + '\n' for line in lines)


def fix2_consumers(es):
    """Every converter's verdict on one evidence set: `cache` (cache_verdict), `detach` (detach_verdict on the five
    samples, its commands selected by time window), `samples` (the input samples of each size, OBSERVATION_INVALID
    when the converter refuses them). The proxy log is read from its file by tui_path.read_jsonl."""
    out = {}
    with tempfile.TemporaryDirectory(prefix='t10s2bf-') as tmp:
        log = Path(tmp) / 'proxy.jsonl'
        log.write_text(fix2_text(es['proxy']))
        d = Path(tmp) / 'd'
        (d / 'samples').mkdir(parents=True)
        for size, rows in es['samples'].items():
            (d / 'samples' / f'tui_input-{size}.jsonl').write_text(fix2_text(rows))
        # The boundary's API (r2 E1; the red commit's adapter called the round-2 converters on raw records). Run k
        # (r3 V1, R-402: one run per detach sample) recorded the same files under its own driver and TUI.
        runs = [tui_path.evidence(tui_path.read_jsonl(log), fix2_rekey(es['driver'], k), {
            size: fix2_rekey(tui_path.read_jsonl(d / 'samples' / f'tui_input-{size}.jsonl'), k)
            for size in es['samples']}, es['head_seq']) for k in range(len(FIX2_ENTERS))]
        ev = runs[0]
        for name, run in (
                ('cache', lambda: tui_path.cache_verdict(ev)),
                ('detach', lambda: fix2_detach(runs)),
                ('samples', lambda: fix2_samples([tui_path.input_samples(ev, size) for size in FIX2_SIZES]))):
            try:
                got = run()
                out[name] = got.get('reason') or got['status']
            except Exception as exc:   # a converter that raises gave no verdict
                out[name] = f'raised {type(exc).__name__}'
    return out


def fix2_rekey(value, k):
    """Run k's copy of a run-0 record: FIX2_TIMER and FIX2_TUI become run k's driver and TUI (run 0 unchanged)."""
    if k == 0:
        return value
    if value == FIX2_TIMER:
        return {'pid': FIX2_TIMER['pid'] + 100 * k, 'start_time': FIX2_TIMER['start_time'] + k}
    if value == FIX2_TUI:
        return {'pid': FIX2_TUI['pid'] + 100 * k, 'start_time': FIX2_TUI['start_time'] + k}
    if isinstance(value, dict):
        return {key: fix2_rekey(v, k) for key, v in value.items()}
    if isinstance(value, list):
        return [fix2_rekey(v, k) for v in value]
    return value


def fix2_detach(runs):
    """The detach verdict of the five runs, sample k registered with run k's TUI as its readback gave it."""
    registered = [fix2_rekey(FIX2_TUI, k) for k in range(len(runs))]
    return detach_judge(runs, registered, FIX2_ENTERS)


def fix2_samples(got):
    if any(x['invalid'] for x in got):
        return {'status': 'FAIL', 'reason': 'OBSERVATION_INVALID'}
    return {'status': 'PASS'} if all(x['samples'] for x in got) else {'status': 'FAIL'}


def fix2_lines(es, kind):
    return [line for line in es['proxy'] if isinstance(line, dict) and line.get('type') == kind]


def fix2_request(es, conn):
    return next(line for line in fix2_lines(es, 'request') if line.get('conn') == conn)


def fix2_final(es):
    return fix2_lines(es, 'final')[-1]


def fix2_drop(es, line):
    es['proxy'].remove(line)


def fix2_rows():
    """(name, the one fact changed, the expected verdict per converter; 'INVALID' for all three by default)."""
    send0 = lambda es: fix2_request(es, 5)   # noqa: E731
    cancel = lambda cid, at: post(10, 'CancelRun', cid, at)   # noqa: E731

    def add(*records, **final):
        def edit(es):
            body = [line for line in es['proxy'] if line.get('type') in ('request', 'sse')] + list(records)
            es['proxy'] = proxy_log(body, **final)
        return edit

    def setf(**kw):
        return lambda es: fix2_final(es).update(kw)

    def req(conn, **kw):
        return lambda es: fix2_request(es, conn).update(kw)

    def limit(raw):
        return req(4, query={'limit': raw, 'after': '0'})

    rows = [
        # The proxy's exit and summary (integrity.log D1-D3, C1).
        ('D1 no final line', lambda es: fix2_drop(es, fix2_final(es))),
        ('D2 proxy exit 1', lambda es: es['driver']['teardown']['proxy'].update(exit=1)),
        ('proxy exit unknown', lambda es: es['driver']['teardown']['proxy'].pop('exit')),
        ('D3 final not ok', setf(ok=False, unjoined_relays=1)),
        ('C1 relays_joined', setf(relays_joined=0)),
        ('C1 relays_started', setf(relays_started=3)),
        ('C1 connections', setf(connections=12)),
        ('C1 requests', setf(requests=8)),
        ('requests_started', setf(requests_started=10)),
        ('requests_ended', setf(requests_ended=8)),
        ('log errors', setf(log_errors=1)),
        ('uploads truncated in the summary', setf(uploads_truncated=1)),
        ('events in the summary', setf(sse_frames=2)),
        ('final not last', lambda es: es['proxy'].insert(0, es['proxy'].pop())),
        # Every request: one start, one end, start <= end, the start line agreeing (D4, D6, D7, C2-C4, raw-facts).
        ('D4 a CancelRun start without its record, exit 1',
         lambda es: (add(cancel('c0', FIX2_ENTERS[0][0] - MS))(es),
                     fix2_drop(es, fix2_request(es, 10)),
                     es['driver']['teardown']['proxy'].update(exit=1))),
        ('D6 an attempt without its end', lambda es: send0(es).update(end_mono_ns=None)),
        ('D7 an end before its start', lambda es: send0(es).update(end_mono_ns=1)),
        ('C2 starts without conn and seq',
         lambda es: [line.pop(k, None) for line in fix2_lines(es, 'start') for k in ('conn', 'seq')]),
        ('C3 a start line of another request',
         lambda es: fix2_lines(es, 'start')[2].update(start_mono_ns=0, method='POST', path='/v1/commands')),
        ('C4 a record without its start time', lambda es: fix2_request(es, 3).pop('start_mono_ns')),
        ('raw: a start line without its start time', lambda es: fix2_lines(es, 'start')[0].pop('start_mono_ns')),
        ('raw: a record start contradicting its start line',
         lambda es: fix2_request(es, 3).update(start_mono_ns=fix2_request(es, 3)['end_mono_ns'] - 1)),
        ('a record twice', lambda es: es['proxy'].insert(-1, dict(fix2_request(es, 3)))),
        ('a start line twice', lambda es: es['proxy'].insert(0, dict(fix2_lines(es, 'start')[0]))),
        ('a record before its start line',
         lambda es: es['proxy'].insert(0, es['proxy'].pop(es['proxy'].index(fix2_request(es, 3))))),
        ('C6 a line of an unknown type', lambda es: fix2_request(es, 3).update(type='x')),
        ('C7 an unhashable seq', lambda es: fix2_request(es, 3).update(seq=[])),
        ('a request marked invalid', req(3, invalid='chunk framing: chunk size')),
        ('one boot_id: the proxy on another boot',
         lambda es: es['driver']['clocks']['proxy'].update(boot_id='another-boot')),
        # Events: per connection the count the proxy recorded, each one JSON (C5, C13, raw-facts, R-313).
        ('C5 an event-stream request without its event line', lambda es: fix2_drop(es, fix2_lines(es, 'sse')[0])),
        ('raw: a connection line omitted', lambda es: fix2_drop(es, fix2_lines(es, 'connection')[1])),
        ('an event line twice', lambda es: es['proxy'].insert(-1, dict(fix2_lines(es, 'sse')[0]))),
        ('an event on a connection without its event stream', lambda es: fix2_lines(es, 'sse')[0].update(conn=3)),
        ('R-313 an event that is not JSON', lambda es: fix2_lines(es, 'sse')[0].update(json=False)),
        ('an event without its JSON fact', lambda es: fix2_lines(es, 'sse')[0].pop('json')),
        # E2: an upload not delivered; a connect that failed.
        ('E2 an upload truncated', req(3, upload_state='truncated', wire_in=40)),
        # The client closed inside its body: every byte read was written, the upload still short of its length.
        ('E2 an upload the client cut', req(3, upload_state='truncated')),
        ('E2 an upload written short of the bytes read', req(3, wire_in=40)),
        ('E2 a failed connect', lambda es: es['proxy'].insert(-1, {'type': 'connect_failed', 'conn': 11,
                                                                   'why': 'proxy_stop', 'mono_ns': 99 * S})),
        # Commands per attempt (D5, D9, R-304).
        ('D5 one id, two names', add(cancel('c0', FIX2_ENTERS[0][0] - MS))),
        ('D9 a command that does not parse', add(dict(cancel('c9', FIX2_ENTERS[0][0] - MS), command=None))),
        ('R-304 an attempt without its response fact', lambda es: send0(es).pop('headers_mono_ns')),
        # R-308: an explicit limit by the host's grammar (query.rs:179-197: usize::from_str, then 1..=500).
        ('C11 limit 1_0', limit('1_0')),
        ('C11 limit with a leading blank', limit(' 10')),
        ('C11 limit in full-width digits', limit('１０')),
        ('C11 limit abc', limit('abc')),
        # DC-T10S2B-OBS r3 V1 (R-408): the host refuses a limit outside 1..=500 (query.rs parse_limit), so such a
        # page was never served as recorded: the boundary refuses it (round 2 judged it CACHE_PAGE_LIMIT).
        ('C11 limit 0', limit('0')),
        ('C11 limit 501', limit('501')),
        ('C11 limit +200', limit('+200'), {'cache': 'PASS', 'detach': 'PASS', 'samples': 'PASS'}),
        # Fix 2b (Q5): the host refuses a repeated query key (query.rs:54-75, Duplicate), so a repeated key is never a
        # page the host served as recorded: a repeated `limit` (the key a converter reads) or any other repeated key is
        # OBSERVATION_INVALID, and so is a record without the fact or with a malformed one.
        ('Q5 a repeated limit', req(4, query_repeated=['limit'])),
        ('Q5 a repeated key no converter reads', req(4, query_repeated=['after'])),
        ('Q5 a record without its repeated keys', lambda es: fix2_request(es, 4).pop('query_repeated')),
        ('Q5 repeated keys that are not a list of names', req(4, query_repeated='limit')),
        # Real verdicts on valid evidence: a replayed body (C12), the busy proof (D8), a control command of another
        # id inside a sample's window (R-312).
        ('C12 a replayed body', lambda es: fix2_lines(es, 'sse')[0].update(seq=40, id='40', text_bytes=7),
         {'cache': 'INITIAL_REPLAY', 'detach': 'PASS', 'samples': 'PASS'}),
        ('D8 the SendInput cut before its Enter',
         lambda es: send0(es).update(end_mono_ns=FIX2_ENTERS[0][0] - MS, ended_by='client_close',
                                     body_state='cancelled'),
         {'cache': 'PASS', 'detach': 'OBSERVATION_INVALID', 'samples': 'PASS'}),
        ('R-312 a CancelRun of another id in a sample\'s window', add(cancel('cancel-x', FIX2_ENTERS[2][0] - 10 * MS)),
         {'cache': 'PASS', 'detach': 'DETACH_COMMAND', 'samples': 'PASS'}),
        # The driver: the attach window (C8-C10), every settle (R-311), the observation, the samples.
        ('C8 attach capped, no stable time',
         lambda es: es['driver']['attach'].update(settled='cap') or es['driver']['attach'].pop('stable_mono_ns')),
        ('C9 attach at the TUI\'s end, no stable time',
         lambda es: es['driver']['attach'].update(settled='eof') or es['driver']['attach'].pop('stable_mono_ns')),
        ('C10 attach capped with a stable time', lambda es: es['driver']['attach'].update(settled='cap')),
        ('R-311 a size\'s end capped', lambda es: es['driver']['log'][1].update(outcome='cap')),
        ('R-311 an input\'s end at the TUI\'s end',
         lambda es: es['driver']['log'].append({'settle': '80x24/2', 'outcome': 'eof'})),
        ('R-311 a size\'s end without its settle', lambda es: es['driver']['log'].pop(2)),
        ('the observation invalid',
         lambda es: es['driver'].update(observation={'status': 'OBSERVATION_INVALID', 'why': 'x'})),
        ('the driver ended by a signal', lambda es: es['driver'].update(ended_by='signal')),
        ('a sample twice', lambda es: es['samples']['80x24'].append(dict(es['samples']['80x24'][0]))),
        ('a seen id without its sample', lambda es: es['samples']['80x24'].pop()),
        ('a sample without its frame index', lambda es: es['samples']['80x24'][0].pop('frame_index')),
        ('a sample whose latency is not visible - start',
         lambda es: es['samples']['80x24'][0].update(latency_ns=1)),
        ('a sample read after it was visible',
         lambda es: es['samples']['80x24'][0].update(read_mono_ns=es['samples']['80x24'][0]['visible_mono_ns'] + 1)),
        # read_jsonl: a cut line, a non-object line (raw-facts.log).
        ('raw: a cut line', lambda es: es['proxy'].insert(-1, '{"type": "final"')),
        ('raw: a non-object line', lambda es: es['proxy'].insert(-1, '[]')),
    ]
    invalid = {'cache': 'OBSERVATION_INVALID', 'detach': 'OBSERVATION_INVALID', 'samples': 'OBSERVATION_INVALID'}
    return [(row[0], row[1], row[2] if len(row) > 2 else invalid) for row in rows]


class T10S2BFix2Boundary(unittest.TestCase):
    """DC-T10S2B-OBS r2 E1: one validation boundary in tui_path.py turns the raw proxy and driver records into a
    validated evidence value or OBSERVATION_INVALID; every converter takes only that value."""

    def test_s2b_fix2_the_valid_set_passes_every_converter(self):
        self.assertEqual(fix2_consumers(fix2_set()), {'cache': 'PASS', 'detach': 'PASS', 'samples': 'PASS'})

    def test_s2b_fix2_one_changed_fact_is_observation_invalid_in_every_converter(self):
        wrong = []
        for name, edit, expected in fix2_rows():
            es = copy.deepcopy(fix2_set())
            edit(es)
            got = fix2_consumers(es)
            if got != expected:
                wrong.append(f'{name}: {got}')
        self.assertEqual(wrong, [], '\n'.join(wrong))

    def test_s2b_fix2_no_converter_reads_raw_records(self):
        # Structural: outside the boundary (`evidence` and the `_raw_*` helpers only it calls) no function of the
        # facts section reads a record (`.get(`, a subscript by a string, isinstance(.., dict)); each converter's
        # first parameter is the validated type and a raw list is refused.
        import ast, inspect, typing
        source = (PKG / 'tui_path.py').read_text()
        section = source.split('# -- the proxy\'s facts', 1)
        self.assertEqual(len(section), 2, 'tui_path.py has no facts section')
        tree = ast.parse(source)
        start = source[:source.index('# -- the proxy\'s facts')].count('\n') + 1
        boundary = {'evidence'}
        raw_helpers = {f.name for f in tree.body if isinstance(f, ast.FunctionDef) and f.name.startswith('_raw_')}
        found = []
        for f in tree.body:
            if not isinstance(f, ast.FunctionDef) or f.lineno < start or f.name in boundary | raw_helpers \
                    or f.name == 'read_jsonl':
                continue
            for node in ast.walk(f):
                if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute) and node.func.attr == 'get':
                    found.append(f'{f.name}:{node.lineno} .get(')
                elif isinstance(node, ast.Subscript) and isinstance(node.slice, ast.Constant) \
                        and isinstance(node.slice.value, str):
                    found.append(f'{f.name}:{node.lineno} [{node.slice.value!r}]')
                elif isinstance(node, ast.Name) and node.id in raw_helpers:
                    found.append(f'{f.name}:{node.lineno} calls {node.id}')
        self.assertEqual(found, [], 'raw-record access outside the boundary')
        self.assertTrue(hasattr(tui_path, 'evidence') and hasattr(tui_path, 'Evidence'), 'no boundary function')
        for name in ('cache_facts', 'cache_verdict', 'command_facts', 'detach_sample', 'detach_verdict',
                     'input_samples', 'attach_window'):
            fn = getattr(tui_path, name, None)
            self.assertIsNotNone(fn, name)
            first = next(iter(inspect.signature(fn).parameters))
            # DC-T10S2B-OBS r3 V1 (R-402): the detach verdict takes one run's evidence per sample.
            want = tuple[tui_path.Evidence, ...] if name == 'detach_verdict' else tui_path.Evidence
            self.assertEqual(typing.get_type_hints(fn).get(first), want, name)


# ---- DC-T10S2B-OBS r3 V1/V2/V3: the declared schema, the generated single-fact corruptions, the converters -------------
FIX3_ALL_INVALID = {'attach': 'INVALID', 'cache_facts': 'INVALID', 'cache': 'OBSERVATION_INVALID',
                    'commands': 'INVALID', 'detach_sample': 'INVALID', 'detach': 'OBSERVATION_INVALID',
                    'samples': 'OBSERVATION_INVALID'}
FIX3_ALL_VALID = {'attach': 'VALID', 'cache_facts': 'VALID', 'cache': 'PASS', 'commands': 'VALID',
                  'detach_sample': 'VALID', 'detach': 'PASS', 'samples': 'PASS'}
DELETE = object()      # a corruption that removes the field


def fix3_set():
    """The recorded evidence every converter's valid set is (fix2_set plus one record of every declared type the fix 2
    set lacks): an input of 80x24 unseen as late (its settle before the size's end), an input of 180x40 retracted, a
    hold released, the attach's read of the first screen and the child's pid."""
    es = fix2_set()
    d = es['driver']
    d['sent']['80x24'].append('80x24/4')
    d['sent']['180x40'].append('180x40/4')
    d['unseen'] = [{'size': '80x24', 'id': '80x24/4', 'status': 'late'}]
    d['retracted'] = [{'size': '180x40', 'id': '180x40/4'}]
    d['log'] = [{'settle': 'first-screen', 'outcome': 'quiet'}, {'settle': '80x24/4', 'outcome': 'quiet'},
                {'settle': '80x24/end', 'outcome': 'quiet'}, {'hold': 'h1', 'off': {'released_mono_ns': 33 * S}},
                {'settle': '180x40/end', 'outcome': 'quiet'}]
    d['attach'].update(first_screen_read_mono_ns=18 * MS, child_pid=4242)
    return es


def fix3_bytes(lines):
    """A JSON-lines file's bytes: an object as JSON, a str or bytes line as written (a non-object, a non-UTF-8 line)."""
    out = b''
    for line in lines:
        if isinstance(line, bytes):
            out += line + b'\n'
        else:
            out += (line if isinstance(line, str) else json.dumps(line)).encode() + b'\n'
    return out


def fix3_files(es, tmp):
    """Write the set's proxy log and sample files and read them back as the round does (tui_path.read_jsonl)."""
    log = Path(tmp) / 'proxy.jsonl'
    log.write_bytes(fix3_bytes(es['proxy']))
    lines = tui_path.read_jsonl(log)
    samples = {}
    for size, rows in es['samples'].items():
        path = Path(tmp) / f'tui_input-{size}.jsonl'
        path.write_bytes(fix3_bytes(rows))
        samples[size] = tui_path.read_jsonl(path)
    return lines, samples


def fix3_runs(es, tmp, driver_edits=None):
    """The five runs of the round (r3 V1, R-402): run k recorded the set's files under its own driver and TUI
    (fix2_rekey); `driver_edits` {k: edit} changes run k's driver result first."""
    lines, samples = fix3_files(es, tmp)
    runs = []
    for k in range(len(FIX2_ENTERS)):
        driver = fix2_rekey(copy.deepcopy(es['driver']), k)
        if driver_edits and k in driver_edits:
            driver_edits[k](driver)
        runs.append(tui_path.evidence(copy.deepcopy(lines), driver, fix2_rekey(copy.deepcopy(samples), k),
                                      es.get('head_seq')))
    return runs


def fix3_round(runs, registered=None, edit=None):
    """The round's detach samples, sample k built by detach_sample from run k with its registered TUI, then `edit`."""
    registered = [fix2_rekey(FIX2_TUI, k) for k in range(len(runs))] if registered is None else registered
    samples = []
    for ev, tui, (enter, _) in zip(runs, registered, FIX2_ENTERS):
        shape = detach_sample(enter=enter)
        samples.append(tui_path.detach_sample(ev, id=shape['id'], tui=tui, enter=enter, exit=shape['exit_mono_ns'],
                                              restore=shape['restore_mono_ns'], lock=shape['lock']))
    if edit is not None:
        edit(samples)
    return samples


def fix3_detach(runs, samples):
    if R3_DETACH:
        return tui_path.detach_verdict(tuple(runs), samples, DETACH_CLOCKS, NO_AGENT)
    return tui_path.detach_verdict(runs[0], samples, DETACH_CLOCKS, NO_AGENT)


def fix3_label(got):
    return got.get('reason') or got['status']


def fix3_consumers(es):
    """Every public converter on one evidence set: attach_window, cache_facts, cache_verdict, command_facts,
    detach_sample (every sample of the round), detach_verdict (five runs) and input_samples (every size); with run 0's
    evidence. A raised exception is the outcome `raised <type>`."""
    out, ev = {}, None
    with tempfile.TemporaryDirectory(prefix='t10s2bg-') as tmp:
        try:
            runs = fix3_runs(es, tmp)
        except Exception as exc:
            return {name: f'raised {type(exc).__name__}' for name in FIX3_ALL_VALID}, None
        ev = runs[0]
        samples = []

        def built():
            samples[:] = fix3_round(runs)
            return 'INVALID' if any('invalid' in s for s in samples) else 'VALID'

        for name, run in (
                ('attach', lambda: 'INVALID' if 'invalid' in tui_path.attach_window(ev) else 'VALID'),
                ('cache_facts', lambda: 'INVALID' if tui_path.cache_facts(ev)['invalid'] else 'VALID'),
                ('cache', lambda: fix3_label(tui_path.cache_verdict(ev))),
                ('commands', lambda: 'INVALID' if tui_path.command_facts(ev)['invalid'] else 'VALID'),
                ('detach_sample', built),
                ('detach', lambda: fix3_label(fix3_detach(runs, samples))),
                ('samples', lambda: fix3_label(fix2_samples([tui_path.input_samples(ev, size) for size in FIX2_SIZES])))):
            try:
                out[name] = run()
            except Exception as exc:   # a converter that raises gave no verdict
                out[name] = f'raised {type(exc).__name__}'
    return out, ev


def fix3_records(es):
    """Every declared record type's records in the set: (type, its records, the list holding them or None)."""
    d, proxy = es['driver'], es['proxy']
    log = d.get('log') if isinstance(d.get('log'), list) else []
    out = {kind: ([r for r in proxy if isinstance(r, dict) and r.get('type') == kind], proxy)
           for kind in ('start', 'request', 'sse', 'connection', 'final')}
    out['driver'] = ([d], None)
    out['clock'] = ([d['clocks']['driver'], d['clocks']['proxy']], None)
    out['attach'] = ([d['attach']], None)
    out['observation'] = ([d['observation']], None)
    out['teardown'] = ([d['teardown']], None)
    out['proxy_exit'] = ([d['teardown']['proxy']], None)
    out['settle'] = ([e for e in log if 'settle' in e], log)
    out['hold'] = ([e for e in log if 'hold' in e], log)
    out['state'] = ([e for name in ('retracted', 'interrupted', 'unconfirmed') for e in d[name]], d['retracted'])
    out['unseen'] = (list(d['unseen']), d['unseen'])
    out['sample'] = (list(es['samples']['80x24']), es['samples']['80x24'])
    out['watermark'] = ([es], None)
    return out


def fix3_wrong(f, value):
    """The out-of-declaration values of a field by its kind: (name, value) pairs."""
    kind, out = f.kind, []
    wrong = {'int': '1', 'str': 1, 'enum': 1, 'bool': 1, 'flag': 1, 'object': [], 'list': {}, 'entries': {},
             'query': [], 'names': 'x', 'range': 'x', 'command': [], 'identity': [], 'ids': []}
    out.append(('type', wrong[kind]))
    if kind == 'int':
        out += [('below', f.lo - 1), ('above', f.hi + 1), ('bool', True)]
    elif kind == 'str':
        out.append(('long', 'x' * (tui_path.TEXT_MAX + 1)))
        if f.grammar is not None:
            out.append(('grammar', f'{value} '))
    elif kind == 'enum':
        out.append(('value', f'not-{f.values[0]}'))
    elif kind == 'flag':
        out.append(('false', False))
    elif kind == 'entries':
        out.append(('item', [1]))
    elif kind == 'query':
        out.append(('value', {'limit': 1}))
    elif kind == 'names':
        out.append(('item', [1]))
    elif kind == 'range':
        out += [('order', [5, 1]), ('length', [1])]
    elif kind == 'command':
        out.append(('keys', {'name': 'SendInput'}))
    elif kind == 'identity':
        out += [('pid', {'pid': 0, 'start_time': 1}), ('bool', {'pid': True, 'start_time': 1})]
    elif kind == 'ids':
        out += [('size', {'80x24 ': []}), ('id', {'80x24': ['80x24/0']})]
    return out


def fix3_field_corruptions():
    """V2: from SCHEMA, for every declared field of every record type, the single-fact corruptions of its first record
    in the set: delete (a required field), null (a field that is not nullable), a wrong type, out of range or grammar
    (by its kind), and for an optional refusal field its presence. Each: (key, edit, the problem tags one of which the
    evidence's reasons must start with)."""
    out = []
    for kind, fields in tui_path.SCHEMA.items():
        for f in fields:
            tags = ('log.types',) if f.name == 'type' else (f'{kind}.{f.name}',)
            if kind in ('settle', 'hold') and f.name in ('settle', 'hold'):
                tags += ('settle.points',)      # the entry is then neither a settle nor a hold
            values = []
            if f.required:
                values.append(('delete', DELETE))
            if not f.nullable:
                values.append(('null', None))
            values += fix3_wrong(f, None)
            if not f.required and kind == 'request':
                values.append(('present', 'x' if f.kind == 'str' else True))
                tags += ('request.readable',)
            for how, bad in values:
                def edit(es, kind=kind, name=f.name, bad=bad, how=how):
                    record = fix3_records(es)[kind][0][0]
                    if bad is DELETE:
                        record.pop(name)
                    elif how == 'grammar':
                        record[name] = f'{record[name]} '
                    else:
                        record[name] = copy.deepcopy(bad)
                out.append((f'{kind}.{f.name}:{how}', edit, tags))
    return out


def fix3_list_corruptions():
    """V2: from SCHEMA, a duplicate record of every record type the set holds in a list, and a reorder of every type
    whose order is declared (the log ends at its summary; settles and samples in order)."""
    tags = {'start': ('start.unique',), 'request': ('request.unique',), 'sse': ('final.counts', 'connection.events'),
            'connection': ('connection.unique',), 'final': ('final.last',), 'settle': ('settle.points',),
            'state': ('inputs.terminal',), 'unseen': ('inputs.terminal',), 'sample': ('samples.seen',)}
    out = []
    for kind, tag in tags.items():
        def dup(es, kind=kind):
            records, holder = fix3_records(es)[kind]
            holder.insert(holder.index(records[0]) + 1, copy.deepcopy(records[0]))
        out.append((f'{kind}:duplicate', dup, tag))
    for kind in ('start', 'request', 'sse', 'connection'):
        def after_final(es, kind=kind):
            records, holder = fix3_records(es)[kind]
            holder.remove(records[0])
            holder.append(records[0])
        out.append((f'{kind}:reorder', after_final, ('final.last',)))
    out.append(('final:reorder', lambda es: es['proxy'].insert(0, es['proxy'].pop()), ('final.last',)))
    out.append(('settle:reorder', lambda es: es['driver']['log'].reverse(), ('settle.points',)))
    out.append(('sample:reorder', lambda es: es['samples']['80x24'].reverse(), ('samples.seen',)))
    return out


def fix3_line(es, kind, **match):
    return next(r for r in es['proxy'] if isinstance(r, dict) and r.get('type') == kind
                and all(r.get(k) == v for k, v in match.items()))


def fix3_set_line(kind, match, **values):
    return lambda es: fix3_line(es, kind, **match).update(values)


def fix3_before_final(line):
    return lambda es: es['proxy'].insert(-1, copy.deepcopy(line))


def fix3_final(**values):
    return lambda es: fix2_final(es).update(values)


def fix3_bump_final(**deltas):
    def edit(es):
        final = fix2_final(es)
        for key, delta in deltas.items():
            final[key] += delta
    return edit


def fix3_replay(es):
    # p95.log "same conn/seq pair replayed, totals match": the first start line and record repeated, the summary's
    # request totals raised to match.
    start, record = fix3_line(es, 'start', conn=1), fix3_line(es, 'request', conn=1)
    at = es['proxy'].index(record) + 1
    es['proxy'][at:at] = [copy.deepcopy(start), copy.deepcopy(record)]
    fix3_bump_final(requests=1, requests_started=1, requests_ended=1)(es)


def fix3_conn6(es):
    # p95.log "conn 6 absent": the first request's start line and record on a connection the log has no line for.
    for kind in ('start', 'request'):
        fix3_line(es, kind, conn=1)['conn'] = 12


def fix3_drop(kind, **match):
    return lambda es: es['proxy'].remove(fix3_line(es, kind, **match))


def fix3_driver(edit):
    return lambda es: edit(es['driver'])


def fix3_sample(index, **values):
    return lambda es: es['samples']['80x24'][index].update(values)


def fix3_relation_corruptions():
    """V2: per declared relation (tui_path.RELATIONS) the values that contradict a related record; the reviewer's
    round-3 probes (raw-facts.log, extra.log, p95.log) are named rows. Each: (key, edit, tags)."""
    other = {'pid': 77, 'start_time': 77}
    rows = [
        ('log.objects', 'a non-object line (raw-facts.log nonobject)', fix3_before_final('[]')),
        ('log.objects', 'a line cut inside its object (raw-facts.log broken)', fix3_before_final('{"type":"final"')),
        ('log.objects', 'a non-UTF-8 line (raw-facts.log nonutf8, R-407)', lambda es: es['proxy'].insert(-1, b'\xff')),
        ('log.types', 'a line of an undeclared type', fix3_before_final({'type': 'other', 'conn': 1})),
        ('log.refused', 'unattributed accepted bytes (R-406, extra.log partial-line)',
         fix3_before_final({'type': 'unattributed', 'conn': 3, 'bytes': 25, 'mono_ns': 99 * S})),
        ('log.refused', 'stray bytes', fix3_before_final({'type': 'stray', 'conn': 3, 'bytes': 4, 'mono_ns': 99 * S})),
        ('log.refused', 'a failed connect', fix3_before_final({'type': 'connect_failed', 'conn': 11, 'mono_ns': 99 * S})),
        ('final.last', 'a second summary', lambda es: es['proxy'].append(copy.deepcopy(fix2_final(es)))),
        ('final.ok', 'the summary not ok', fix3_final(ok=False)),
        ('final.ok', 'a truncated upload counted', fix3_final(uploads_truncated=1)),
        ('final.ok', 'an unjoined relay counted', fix3_final(unjoined_relays=1)),
        ('final.relays', 'a relay not joined', fix3_bump_final(relays_joined=-1)),
        ('final.requests', 'a request started, not ended', fix3_bump_final(requests_started=1)),
        ('final.counts', 'an event counted the log lacks', fix3_bump_final(sse_frames=1)),
        ('start.time', 'a start line stamped before its start', fix3_set_line('start', {'conn': 3}, mono_ns=MS)),
        ('start.unique', 'a start line twice', lambda es: es['proxy'].insert(1, copy.deepcopy(es['proxy'][0]))),
        ('request.start', 'a record without its start line (raw-facts.log no start timestamp)',
         fix3_drop('start', conn=3)),
        ('request.start', 'a start line of another method', fix3_set_line('start', {'conn': 3}, method='HEAD')),
        ('request.start', 'a start contradicting its record (raw-facts.log real 3 pages)',
         fix3_set_line('request', {'conn': 3}, start_mono_ns=14 * MS)),
        ('request.unique', 'the same (conn, seq) replayed, totals match (p95.log, R-405)', fix3_replay),
        ('request.connection', 'a request on a connection the log lacks (p95.log conn 6 absent, R-405)', fix3_conn6),
        ('request.span', 'an end before the start', fix3_set_line('request', {'conn': 3}, end_mono_ns=12 * MS)),
        ('request.span', 'an upload done before the start', fix3_set_line('request', {'conn': 3}, upload_done_mono_ns=MS)),
        ('request.head', 'the head time erased, 200 and body kept (raw-facts.log, extra.log erased, R-401)',
         fix3_set_line('request', {'conn': 3}, headers_mono_ns=None)),
        ('request.head', 'the status erased, the head kept (p95.log request status None)',
         fix3_set_line('request', {'conn': 3}, status=None)),
        ('request.head', 'no response, a body end', fix3_set_line('request', {'conn': 5}, ended_by='body')),
        ('request.head', 'no response, body bytes', fix3_set_line('request', {'conn': 5}, bytes=10)),
        ('request.upload', 'an upload truncated', fix3_set_line('request', {'conn': 3}, upload_state='truncated')),
        ('request.upload', 'an upload written short', fix3_set_line('request', {'conn': 3}, wire_in=40)),
        ('request.upload', 'an upload without its done time (E3)',
         fix3_set_line('request', {'conn': 3}, upload_done_mono_ns=None)),
        ('request.readable', 'the proxy could not read the request', fix3_set_line('request', {'conn': 3}, invalid='x')),
        ('request.readable', 'an event that is not JSON (raw-facts.log conflicting json)',
         fix3_set_line('sse', {'conn': 2}, json=False)),
        ('request.query', 'a repeated key (Q5)', fix3_set_line('request', {'conn': 4}, query_repeated=['limit'])),
        ('request.query', 'limit 0 (extra.log wire query, R-408)',
         fix3_set_line('request', {'conn': 4}, query={'limit': '0', 'after': '0'})),
        ('request.query', 'limit 501 (extra.log wire query, R-408)',
         fix3_set_line('request', {'conn': 4}, query={'limit': '501', 'after': '0'})),
        ('request.query', "limit ' 200' (extra.log wire query)",
         fix3_set_line('request', {'conn': 4}, query={'limit': ' 200', 'after': '0'})),
        ('request.query', 'limit of 4500 digits (p95.log long int, R-407)',
         fix3_set_line('request', {'conn': 4}, query={'limit': '1' * 4500, 'after': '0'})),
        ('request.command', 'a command without its name', fix3_set_line('request', {'conn': 5}, command={
            'name': '', 'command_id': 'c0'})),
        ('request.command', 'a command on a GET', fix3_set_line('request', {'conn': 3}, command={
            'name': 'SendInput', 'command_id': 'x'})),
        ('request.command', 'one id, two names (raw-facts.log retry conflict)', fix3_set_line('request', {'conn': 6}, command={
            'name': 'CancelRun', 'command_id': 'c0'})),
        ('request.range', 'a body page without its range (p95.log request range None)',
         fix3_set_line('request', {'conn': 3}, range=None)),
        ('request.frames', 'events counted on a body page', fix3_set_line('request', {'conn': 3}, frames=1)),
        ('connection.unique', 'a connection line twice', lambda es: es['proxy'].insert(
            -1, copy.deepcopy(fix3_line(es, 'connection', conn=1)))),
        ('connection.unique', 'a connection line omitted (raw-facts.log one connection omitted)',
         fix3_drop('connection', conn=1)),
        ('connection.events', 'an event line omitted (raw-facts.log one sse omitted)', fix3_drop('sse', conn=2)),
        ('connection.events', 'a connection counting another number of events',
         fix3_set_line('connection', {'conn': 2}, sse_frames=2)),
        ('sse.stream', 'an event before its stream\'s head', fix3_set_line('sse', {'conn': 2}, mono_ns=MS)),
        ('sse.id', 'an id that is not its seq (raw-facts.log SSE id6 seq101, R-400)',
         fix3_set_line('sse', {'conn': 2}, seq=101)),
        ('sse.order', "a seq not above its stream's after (R-400)",
         fix3_set_line('request', {'conn': 2}, query={'after': '41'})),
        ('sse.bytes', 'more text than data (raw-facts.log SSE negative size, in range)',
         fix3_set_line('sse', {'conn': 2}, text_bytes=32)),
        ('run.identity', 'the TUI is the driver', fix3_driver(lambda d: d.update(tui=copy.deepcopy(d['driver'])))),
        ('run.boot', 'the proxy on another boot', fix3_driver(lambda d: d['clocks']['proxy'].update(boot_id='other'))),
        ('run.boot', 'the proxy in another time namespace', fix3_driver(
            lambda d: d['clocks']['proxy'].update(time_ns='time:[1]'))),
        ('attach.window', 'stable before the first screen', fix3_driver(
            lambda d: d['attach'].update(stable_mono_ns=10 * MS))),
        ('attach.window', 'the first screen read after the first screen', fix3_driver(
            lambda d: d['attach'].update(first_screen_read_mono_ns=19 * MS + 1))),
        ('inputs.terminal', 'a seen input also retracted (p95.log seen also retracted, R-404)', fix3_driver(
            lambda d: d['retracted'].append({'size': '80x24', 'id': '80x24/1'}))),
        ('inputs.terminal', 'a seen input also unconfirmed (p95.log, more.py conflicting driver observation)',
         fix3_driver(lambda d: d['unconfirmed'].append({'size': '80x24', 'id': '80x24/1'}))),
        ('inputs.terminal', 'an input sent twice (more.py duplicate sent)', fix3_driver(
            lambda d: d['sent']['80x24'].append('80x24/1'))),
        ('inputs.terminal', 'an input sent without a state', fix3_driver(lambda d: d['sent']['80x24'].append('80x24/9'))),
        ('inputs.terminal', 'an input sent under another size', fix3_driver(
            lambda d: d['sent']['80x24'].append('180x40/9'))),
        ('settle.points', 'the settles reversed (p95.log reverse settlement sequence, R-404)',
         fix3_driver(lambda d: d['log'].reverse())),
        ('settle.points', 'a settle twice (p95.log duplicate settlement)', fix3_driver(
            lambda d: d['log'].append(copy.deepcopy(d['log'][1])))),
        ('settle.points', 'no first-screen settle', fix3_driver(lambda d: d['log'].pop(0))),
        ('settle.points', 'a settle of no point', fix3_driver(lambda d: d['log'].append({'settle': 'x', 'outcome': 'quiet'}))),
        ('settle.points', "a late input settled after its size's end", fix3_driver(
            lambda d: d['log'].insert(3, d['log'].pop(1)))),
        ('settle.points', 'a log entry neither a settle nor a hold', fix3_driver(lambda d: d['log'].append({'x': 1}))),
        ('samples.seen', 'the samples reversed (p95.log reverse samples, R-404)',
         lambda es: es['samples']['80x24'].reverse()),
        ('samples.seen', 'a sample lost (p95.log lost control)', lambda es: es['samples']['80x24'].pop()),
        ('samples.seen', "a sample in another size's file", lambda es: es['samples']['180x40'].append(
            copy.deepcopy(es['samples']['80x24'][0]))),
        ('samples.time', 'a latency that is not visible - start', fix3_sample(0, latency_ns=20 * MS + 1)),
        ('samples.time', 'a sample started before the attach was stable', fix3_driver(
            lambda d: d['attach'].update(stable_mono_ns=40 * S))),
        ('samples.time', 'a read after the visible time', fix3_sample(0, read_mono_ns=31 * S + 21 * MS)),
        ('samples.frame', 'the same frame for two inputs (p95.log, R-404)', fix3_sample(1, frame_index=4)),
        ('samples.owner', 'a sample timed by another process (more.py missing timer, bound)', fix3_sample(0, timer=other)),
        ('samples.owner', 'a sample whose start was read by another process', fix3_sample(0, start_reader=other)),
    ]
    return [(f'{rel}:{label}', edit, (rel,)) for rel, label, edit in rows]


def fix3_round_corruptions():
    """V2: the detach relations (detach.runs, detach.bound: R-402) over the round of five runs: each (key, runs edit,
    registered edit, samples edit, the detach verdict's reason)."""
    def same_run(runs):
        return [runs[0]] * len(runs)

    def drop_one(runs):
        return runs[:-1]

    def rows(es, tmp):
        base = fix3_runs(es, tmp)
        tuis = [fix2_rekey(FIX2_TUI, k) for k in range(len(base))]
        shared = fix3_runs(es, tmp, {1: lambda d: d.update(driver=fix2_rekey(FIX2_TIMER, 0))})
        shared_tui = fix3_runs(es, tmp, {1: lambda d: d.update(tui=fix2_rekey(FIX2_TUI, 0))})
        invalid = fix3_runs(es, tmp, {2: lambda d: d['observation'].update(status='invalid')})
        boot = fix3_runs(es, tmp, {3: lambda d: [c.update(boot_id='other-boot') for c in d['clocks'].values()]})
        return [
            # raw-facts.log "single proxy relabelled as five owners": one run's evidence, five registered TUIs.
            ('detach.bound:one run relabelled as five owners (raw-facts.log, R-402)', same_run(base), tuis, None,
             'OBSERVATION_INVALID'),
            # raw-facts.log "bound owner repeated": one run's evidence and its TUI for all five samples.
            ('detach.runs:one run bound five times (raw-facts.log bound owner repeated, R-402)', same_run(base),
             [tuis[0]] * len(base), None, 'OBSERVATION_INVALID'),
            ('detach.bound:a registered TUI not its run\'s', base, [tuis[1]] + tuis[1:], None, 'OBSERVATION_INVALID'),
            ('detach.bound:samples swapped between runs', base, tuis,
             lambda s: s.__setitem__(slice(0, 2), [s[1], s[0]]), 'OBSERVATION_INVALID'),
            ('detach.bound:a sample changed after its build', base, tuis,
             lambda s: s[0].update(enter_mono_ns=s[0]['enter_mono_ns'] + 1), 'OBSERVATION_INVALID'),
            ('detach.bound:a sample not built by detach_sample', base, tuis,
             lambda s: s.__setitem__(0, dict(s[0])), 'OBSERVATION_INVALID'),
            ('detach.runs:four runs for five samples', drop_one(base) + [None], tuis, None, 'OBSERVATION_INVALID'),
            ('detach.runs:two runs share a driver', shared, tuis, None, 'OBSERVATION_INVALID'),
            ('detach.runs:two runs share a TUI', shared_tui, [tuis[0], tuis[0]] + tuis[2:], None,
             'OBSERVATION_INVALID'),
            ('detach.runs:one run invalid', invalid, tuis, None, 'OBSERVATION_INVALID'),
            ('detach.runs:one run on another boot', boot, tuis, None, 'CLOCK_IDENTITY'),
        ]
    return rows


def fix3_round_verdict(runs, registered, edit):
    """The detach verdict of a corrupted round (a None run: the runs are one fewer than the samples)."""
    built = [r for r in runs if r is not None]
    samples = fix3_round([r if r is not None else built[0] for r in runs], registered, edit)
    return fix3_label(fix3_detach(built, samples))


def fix3_corruptions():
    return fix3_field_corruptions() + fix3_list_corruptions() + fix3_relation_corruptions()


class T10S2BFix3Schema(unittest.TestCase):
    """DC-T10S2B-OBS r3 V1/V2: the boundary is a declared schema (record types, fields, relations); single-fact
    corruptions are generated from it over the valid recorded set, and every one is OBSERVATION_INVALID in every
    converter that consumes it, never PASS, never an exception."""

    def schema(self):
        schema = getattr(tui_path, 'SCHEMA', None)
        self.assertIsNotNone(schema, 'tui_path declares no schema (DC-T10S2B-OBS r3 V1)')
        return schema

    def test_s2b_fix3_the_valid_set_passes_every_converter(self):
        got, ev = fix3_consumers(fix3_set())
        self.assertEqual(got, FIX3_ALL_VALID, ev and ev.invalid)

    def test_s2b_fix3_the_schema_declares_every_type_field_and_relation(self):
        # Completeness: every declared type has a record in the valid set, every declared field and relation at
        # least one generated corruption; every validated value's field comes from declared fields (DERIVED) and
        # no other field exists on it.
        import dataclasses
        schema = self.schema()
        records = fix3_records(fix3_set())
        self.assertEqual(set(records), set(schema))
        self.assertEqual([k for k, (rs, _) in records.items() if not rs], [], 'a declared type without a record')
        keys = [key for key, _, _ in fix3_corruptions()]
        fields = {f'{kind}.{f.name}' for kind, fs in schema.items() for f in fs}
        self.assertEqual(sorted(x for x in fields if not any(k.startswith(x + ':') for k in keys)), [])
        relations = set(tui_path.RELATIONS)
        with tempfile.TemporaryDirectory(prefix='t10s2bg-') as tmp:
            rounds = [row[0] for row in fix3_round_corruptions()(fix3_set(), tmp)]
        self.assertEqual(sorted(r for r in relations if not any(k.startswith(r + ':') for k in keys + rounds)), [])
        for cls, derived in tui_path.DERIVED.items():
            declared = {f.name for f in dataclasses.fields(getattr(tui_path, cls))}
            self.assertEqual(set(derived), declared, cls)
            self.assertEqual([s for sources in derived.values() for s in sources if s not in fields], [], cls)
        self.assertEqual({f.name for f in dataclasses.fields(tui_path.Evidence)},
                         {'invalid', 'run', 'requests', 'events', 'attach', 'samples', 'sent'})

    def test_s2b_fix3_every_generated_corruption_is_invalid_in_every_converter(self):
        # The property over the generated corruptions (V2): each, applied alone to the valid set, makes every
        # converter OBSERVATION_INVALID (the boundary refuses the whole set), with a reason naming its field or
        # relation, and raises nothing.
        self.schema()
        wrong, counts = [], {}
        for key, edit, tags in fix3_corruptions():
            es = copy.deepcopy(fix3_set())
            edit(es)
            got, ev = fix3_consumers(es)
            reasons = () if ev is None else ev.invalid
            if got != FIX3_ALL_INVALID or not any(str(p).startswith(t) for p in reasons for t in tags):
                wrong.append(f'{key}: {got} {list(reasons)[:3]}')
            counts[key.split(':')[0].split('.')[0]] = counts.get(key.split(':')[0].split('.')[0], 0) + 1
        self.assertEqual(wrong, [], '\n'.join(wrong))
        print(f'\nfix3 generated corruptions: {sum(counts.values())} {json.dumps(counts, sort_keys=True)}',
              file=sys.stderr)

    def test_s2b_fix3_every_round_corruption_fails_the_detach(self):
        # The detach relations over the round's five runs (R-402): never PASS; the other converters read one run.
        wrong = []
        with tempfile.TemporaryDirectory(prefix='t10s2bg-') as tmp:
            rows = fix3_round_corruptions()(fix3_set(), tmp)
            for key, runs, registered, edit, reason in rows:
                try:
                    got = fix3_round_verdict(runs, registered, edit)
                except Exception as exc:
                    got = f'raised {type(exc).__name__}'
                if got != reason:
                    wrong.append(f'{key}: {got}')
        self.assertEqual(wrong, [], '\n'.join(wrong))

    def test_s2b_fix3_the_reviewers_probes_are_generated_rows(self):
        # The round-3 probes (raw-facts.log, extra.log, p95.log for R-400..R-405, R-407, R-408) are generator keys.
        self.schema()
        keys = {key for key, _, _ in fix3_corruptions()}
        with tempfile.TemporaryDirectory(prefix='t10s2bg-') as tmp:
            keys |= {row[0] for row in fix3_round_corruptions()(fix3_set(), tmp)}
        probes = [
            'sse.id:an id that is not its seq (raw-facts.log SSE id6 seq101, R-400)',
            'sse.seq:delete', 'sse.seq:null', 'sse.text_bytes:below',
            'request.readable:an event that is not JSON (raw-facts.log conflicting json)',
            'request.conn:type', 'request.conn:delete', 'request.frames:null', 'request.bytes:null',
            'request.head:the head time erased, 200 and body kept (raw-facts.log, extra.log erased, R-401)',
            'request.head:the status erased, the head kept (p95.log request status None)',
            'request.range:a body page without its range (p95.log request range None)',
            'driver.tui:delete',
            'detach.bound:one run relabelled as five owners (raw-facts.log, R-402)',
            'detach.runs:one run bound five times (raw-facts.log bound owner repeated, R-402)',
            'settle.points:the settles reversed (p95.log reverse settlement sequence, R-404)',
            'settle.points:a settle twice (p95.log duplicate settlement)',
            'samples.seen:the samples reversed (p95.log reverse samples, R-404)',
            'samples.frame:the same frame for two inputs (p95.log, R-404)', 'sample.frame_index:below',
            'inputs.terminal:a seen input also retracted (p95.log seen also retracted, R-404)',
            'inputs.terminal:a seen input also unconfirmed (p95.log, more.py conflicting driver observation)',
            'inputs.terminal:an input sent twice (more.py duplicate sent)', 'sample.timer:delete',
            'attach.first_screen_mono_ns:delete',
            'request.connection:a request on a connection the log lacks (p95.log conn 6 absent, R-405)',
            'request.unique:the same (conn, seq) replayed, totals match (p95.log, R-405)',
            'log.objects:a non-UTF-8 line (raw-facts.log nonutf8, R-407)',
            'request.query:limit of 4500 digits (p95.log long int, R-407)', 'clock.boot_id:type', 'settle.settle:type',
            'request.query:limit 0 (extra.log wire query, R-408)', 'request.query:limit 501 (extra.log wire query, R-408)',
        ]
        self.assertEqual([p for p in probes if p not in keys], [])

    def test_s2b_fix3_the_reviewers_probes_are_observation_invalid(self):
        # The probes as the reviewer ran them (their own edits on the valid set), each OBSERVATION_INVALID in every
        # converter (round 3: VALID, PASS or an exception).
        cases = {
            'SSE id6 seq101 (R-400)': fix3_set_line('sse', {'conn': 2}, seq=101),
            'SSE missing seq': fix3_set_line('sse', {'conn': 2}, seq=None),
            'SSE negative size': fix3_set_line('sse', {'conn': 2}, text_bytes=-1),
            'no request conn': lambda es: [fix3_line(es, k, conn=1).update(conn=88) for k in ('start', 'request')],
            'unhashable conn (R-407)': lambda es: [fix3_line(es, k, conn=1).update(conn=[]) for k in ('start', 'request')],
            'no frames': fix3_set_line('request', {'conn': 1}, frames=None),
            'request bytes None': fix3_set_line('request', {'conn': 3}, bytes=None),
            'request range None': fix3_set_line('request', {'conn': 3}, range=None),
            'request status None': fix3_set_line('request', {'conn': 3}, status=None),
            'request headers_mono_ns None (R-401)': fix3_set_line('request', {'conn': 3}, headers_mono_ns=None),
            'erased SendInput head, 200 and body (R-401)': fix3_set_line('request', {'conn': 5}, status=200,
                                                                         ended_by='body'),
            'conn 6 absent (R-405)': fix3_conn6,
            'same conn/seq pair replayed, totals match (R-405)': fix3_replay,
            'long int (R-407)': fix3_set_line('request', {'conn': 4}, query={'limit': '1' * 4500, 'after': '0'}),
            'boot id array (R-407)': fix3_driver(lambda d: d['clocks']['proxy'].update(boot_id=[])),
            'settle key array (R-407)': fix3_driver(lambda d: d['log'][0].update(settle=[])),
            'nonutf8 (R-407)': lambda es: es['proxy'].insert(-1, b'\xff'),
            'reorder settles (R-404)': fix3_driver(lambda d: d['log'].reverse()),
            'duplicate settle (R-404)': fix3_driver(lambda d: d['log'].append(copy.deepcopy(d['log'][1]))),
            'duplicate sent (R-404)': fix3_driver(lambda d: d['sent']['80x24'].append('80x24/1')),
            'reorder samples (R-404)': lambda es: es['samples']['80x24'].reverse(),
            'missing timer (R-402)': lambda es: es['samples']['80x24'][0].pop('timer'),
            'repeated frame (R-404)': fix3_sample(1, frame_index=4),
            'negative frame (R-404)': fix3_sample(0, frame_index=-1),
            'seen is also retracted (R-404)': fix3_driver(lambda d: d['retracted'].append({'size': '80x24',
                                                                                          'id': '80x24/1'})),
            'missing first screen': fix3_driver(lambda d: d['attach'].pop('first_screen_mono_ns')),
            'conflicting driver observation': fix3_driver(lambda d: d['unconfirmed'].append({'size': '80x24',
                                                                                            'id': '80x24/1'})),
            'wire query limit 0 (R-408)': fix3_set_line('request', {'conn': 4}, query={'limit': '0', 'after': '0'}),
            'wire query limit 501 (R-408)': fix3_set_line('request', {'conn': 4}, query={'limit': '501', 'after': '0'}),
            'no owner (R-402)': fix3_driver(lambda d: d.pop('tui')),
        }
        wrong = []
        for name, edit in cases.items():
            es = copy.deepcopy(fix3_set())
            edit(es)
            got, _ = fix3_consumers(es)
            if got != FIX3_ALL_INVALID:
                wrong.append(f'{name}: {got}')
        self.assertEqual(wrong, [], '\n'.join(wrong))


class T10S2BFix3Converters(unittest.TestCase):
    """DC-T10S2B-OBS r3 V3 (R-411): each public converter's positive test (its exact output on the valid set) and a
    negative test per invalid path it owns; RP3 (attach always invalid), RP4 (the command end time dropped) and RP8 (a
    raw-input entry) killed by name."""

    def run0(self, es=None):
        with tempfile.TemporaryDirectory(prefix='t10s2bg-') as tmp:
            return fix3_runs(fix3_set() if es is None else es, tmp)

    def invalid(self):
        es = fix3_set()
        fix3_set_line('sse', {'conn': 2}, seq=101)(es)
        return self.run0(es)[0]

    def test_s2b_fix3_attach_window_reads_the_attach_and_refuses_invalid_evidence(self):
        # RP3 (`if True:` in attach_window: always invalid) fails the positive half.
        self.assertEqual(tui_path.attach_window(self.run0()[0]), {
            'start_mono_ns': 8 * MS, 'first_screen_mono_ns': 19 * MS, 'stable_mono_ns': 20 * MS, 'head_seq': 40})
        got = tui_path.attach_window(self.invalid())
        self.assertEqual(list(got), ['invalid'])
        self.assertTrue(got['invalid'] and all(isinstance(x, str) for x in got['invalid']), got)

    def test_s2b_fix3_cache_facts_are_the_validated_requests_and_events(self):
        facts = tui_path.cache_facts(self.run0()[0])
        self.assertEqual(facts['invalid'], [])
        self.assertEqual([r['kind'] for r in facts['requests']], ['run', 'events', 'body', 'descriptors'] + ['command'] * 5)
        body, page = facts['requests'][2], facts['requests'][3]
        self.assertEqual(body, {'kind': 'body', 'start_mono_ns': 13 * MS, 'headers_mono_ns': 14 * MS,
                                'end_mono_ns': 15 * MS, 'ended_by': 'body', 'bytes': 1024, 'limit': None,
                                'items': None, 'range': [0, 1023], 'path': '/v1/artifacts/a1', 'status': 206})
        self.assertEqual((page['limit'], page['items'], page['end_mono_ns']), (200, 150, 18 * MS))
        self.assertEqual(facts['sse_frames'], [{'seq': 41, 'body_bytes': 0}])
        self.assertEqual(facts['attach'], {'start_mono_ns': 8 * MS, 'stable_mono_ns': 20 * MS, 'head_seq': 40})
        bad = tui_path.cache_facts(self.invalid())
        self.assertEqual((bad['requests'][0]['kind'], bad['sse_frames']), (None, []))
        self.assertTrue(bad['invalid'], bad)

    def test_s2b_fix3_cache_verdict_passes_the_valid_set_and_refuses_invalid_evidence(self):
        self.assertEqual(tui_path.cache_verdict(self.run0()[0])['status'], 'PASS')
        got = tui_path.cache_verdict(self.invalid())
        self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'OBSERVATION_INVALID'), got)
        self.assertTrue(got['error'], got)

    def test_s2b_fix3_command_facts_keep_each_attempts_end(self):
        # RP4 (`_attempt` without end_mono_ns) fails here: a detach verdict reads the end (E3, R-403).
        facts = tui_path.command_facts(self.run0()[0])
        self.assertEqual(facts['invalid'], [])
        want = [{'name': 'SendInput', 'command_id': cid, 'start_mono_ns': t - 50 * MS, 'response_mono_ns': None,
                 'end_mono_ns': t + 500 * MS, 'status': None, 'ended_by': 'client_close'} for t, cid in FIX2_ENTERS]
        self.assertEqual(facts['attempts'], want)
        self.assertEqual(facts['commands'], [{'name': 'SendInput', 'command_id': cid} for _, cid in FIX2_ENTERS])
        self.assertEqual(facts['by_id']['c2'], {'name': 'SendInput', 'command_id': 'c2', 'attempts': [want[2]]})
        bad = tui_path.command_facts(self.invalid())
        self.assertEqual((bad['commands'], bad['attempts'], bad['by_id']), ([], [], {}))
        self.assertTrue(bad['invalid'], bad)

    def test_s2b_fix3_detach_sample_is_built_from_its_own_run(self):
        runs = self.run0()
        shape = detach_sample(enter=FIX2_ENTERS[0][0])
        kw = dict(id=shape['id'], enter=FIX2_ENTERS[0][0], exit=shape['exit_mono_ns'], restore=shape['restore_mono_ns'],
                  lock=shape['lock'])
        got = tui_path.detach_sample(runs[0], tui=dict(FIX2_TUI), **kw)
        self.assertEqual(dict(got), {'id': shape['id'], 'tui': FIX2_TUI, 'enter_mono_ns': FIX2_ENTERS[0][0],
                                     'exit_mono_ns': shape['exit_mono_ns'], 'restore_mono_ns': shape['restore_mono_ns'],
                                     'lock': shape['lock'],
                                     'send_input': {'command_id': 'c0', 'start_mono_ns': FIX2_ENTERS[0][0] - 50 * MS,
                                                    'response_mono_ns': None},
                                     'commands': [{'name': 'SendInput', 'command_id': 'c0'}]})
        for name, ev, tui, extra in (('invalid evidence', self.invalid(), FIX2_TUI, {}),
                                     ("another run's TUI (R-402)", runs[0], fix2_rekey(FIX2_TUI, 1), {}),
                                     ('a time that is not an integer', runs[0], FIX2_TUI, {'enter': '10'})):
            with self.subTest(name):
                try:
                    bad = tui_path.detach_sample(ev, tui=dict(tui), **dict(kw, **extra))
                except Exception as exc:   # R-407: a verdict, never an exception
                    self.fail(f'detach_sample raised {type(exc).__name__}')
                self.assertEqual((bad['send_input'], bad['commands']), (None, []))
                self.assertTrue(bad.get('invalid'), bad)

    def test_s2b_fix3_detach_verdict_judges_five_bound_runs(self):
        with tempfile.TemporaryDirectory(prefix='t10s2bg-') as tmp:
            runs = fix3_runs(fix3_set(), tmp)
        samples = fix3_round(runs)
        got = fix3_detach(runs, samples)
        self.assertEqual((got['status'], got['samples']), ('PASS', 5), got)
        if R3_DETACH:
            got = tui_path.detach_verdict(list(runs), samples, DETACH_CLOCKS, NO_AGENT)
            self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'OBSERVATION_INVALID'), 'runs not a tuple')

    def test_s2b_fix3_input_samples_are_the_declared_fields_of_one_size(self):
        ev = self.run0()[0]
        got = tui_path.input_samples(ev, '80x24')
        self.assertEqual(got['invalid'], [])
        self.assertEqual(got['sent'], ['80x24/1', '80x24/2', '80x24/3', '80x24/4'])
        self.assertEqual(got['samples'], [dict(driver_sample('80x24', k, (30 + k) * S, 20 * MS, FIX2_TIMER),
                                               frame_index=k + 3) for k in range(1, 4)])
        self.assertEqual(tui_path.input_samples(ev, '99x99'), {'samples': [], 'sent': [], 'invalid': []})
        bad = tui_path.input_samples(self.invalid(), '80x24')
        self.assertEqual((bad['samples'], bad['sent']), ([], []))
        self.assertTrue(bad['invalid'], bad)

    def test_s2b_fix3_the_converters_take_only_the_validated_value(self):
        # RP8 (a raw-input parameter added to a converter) fails here: the facts section's public functions and each
        # converter's parameters are pinned; the boundary `evidence` is the one entry taking raw records.
        import ast, inspect
        source = (PKG / 'tui_path.py').read_text()
        start = source[:source.index('# -- the proxy\'s facts')].count('\n') + 1
        public = sorted(f.name for f in ast.parse(source).body
                        if isinstance(f, ast.FunctionDef) and f.lineno >= start and not f.name.startswith('_'))
        self.assertEqual(public, ['F', 'attach_window', 'cache_facts', 'cache_verdict', 'classify', 'command_facts',
                                  'detach_sample', 'detach_verdict', 'evidence', 'input_samples', 'read_jsonl'])
        P, K = inspect.Parameter.POSITIONAL_OR_KEYWORD, inspect.Parameter.KEYWORD_ONLY
        pinned = {
            'attach_window': [('ev', P)], 'cache_facts': [('ev', P)], 'cache_verdict': [('ev', P)],
            'command_facts': [('ev', P)], 'input_samples': [('ev', P), ('size', P)],
            'detach_sample': [('ev', P)] + [(n, K) for n in ('id', 'tui', 'enter', 'exit', 'restore', 'lock')],
            'detach_verdict': [('runs', P), ('samples', P), ('clocks', P), ('readers', P)],
            'evidence': [('proxy_lines', P), ('driver', P), ('samples', P), ('head_seq', P)],
        }
        for name, params in pinned.items():
            got = [(p.name, p.kind) for p in inspect.signature(getattr(tui_path, name)).parameters.values()]
            self.assertEqual(got, params, name)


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
            return read, p, (d / 'tui-registered.json').exists()

    def test_s2b_tui_readback_registers_the_scope_and_the_process(self):
        read, p, released = self.readback('/s/hoh-m4-x1.slice/' + self.UNIT)
        self.assertTrue(all(read['checks'].values()), read['checks'])
        self.assertEqual([(r['kind'], r['role'], r['group']) for r in p.registered],
                         [('unit', 'tui', 'release'), ('process', 'tui', 'release')])
        self.assertEqual(p.registered[0]['name'], self.UNIT)
        self.assertEqual((p.registered[1]['pid'], p.registered[1]['start']), (500, '77'))
        self.assertTrue(released)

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
