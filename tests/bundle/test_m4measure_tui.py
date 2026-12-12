"""M4-T10 S2-A: the VmRSS sampler (scripts/product/m4measure/rss_poll.py) and the TUI round's pure evaluators
(tui_judge.py) with the m4/tui/record.json shape (plan P2, P2-L, P3, P5, P11; lead rulings Q5, Q6, Q11, R-106).

T10S2RssPoll runs the sampler on processes these tests start (python sleepers), or in-process on a /proc tree of its own
with a clock of its own. T10S2TuiJudge feeds synthetic facts. Nothing here is measurement evidence, and no test name
carries a TEST id: S2-A closes no AC (derive.REQUIRED keeps TEST-015-05 and TEST-064-02 release None)."""
import json, os, shutil, signal, subprocess, sys, tempfile, time, unittest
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


def reach(marker, view, via, action=1 * S, frame=1 * S + 50 * MS, text=None):
    return {'marker': marker, 'view': view, 'via': via, 'action_mono_ns': action, 'frame_mono_ns': frame, 'row': 3,
            'text': tui_judge.marker_text(marker, NONCE) if text is None else text}


def reaches():
    out = [reach(m, v, 'search') for m in tui_judge.MARKERS for v in tui_judge.VIEWS]
    return out + [reach(m, v, 'page') for m in ('first', 'last') for v in tui_judge.VIEWS]


def anchor(row=4, text='12:01 developer: block A', block='blk-1'):
    return {'row': row, 'text': text, 'block': block}


def anchors():
    return {'round_trips': [{'view': v, 'before': anchor(), 'after': anchor()} for v in tui_judge.VIEWS],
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


def detach_sample(enter=10 * S, took=400 * MS, restore=None, lock=None, send=None, commands=None):
    return {'enter_mono_ns': enter, 'exit_mono_ns': enter + took, 'restore_mono_ns': enter + (took if restore is None else restore),
            'lock': {'held_from_mono_ns': enter - 200 * MS, 'held_until_mono_ns': enter + 2 * S} if lock is None else lock,
            'send_input': {'start_mono_ns': enter - 50 * MS, 'response_mono_ns': None} if send is None else send,
            'commands': ['SendInput'] if commands is None else commands}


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

    # -- P5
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
        for text in ('M4T10-MIDDLE-older1', tui_judge.marker_text('middle', NONCE) + 'x', 'm4t10-middle-' + NONCE):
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
        for after in (anchor(text='12:01 developer: block B'), anchor(block='blk-2'), anchor(row=5)):
            with self.subTest(after=after):
                facts = anchors()
                facts['round_trips'][1]['after'] = after
                got = tui_judge.anchor_clause(facts)
                self.assertEqual((self.reason(got), got['view']), (('FAIL', 'ANCHOR_LOST'), 'focus'), got)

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
        limit = tui_judge.MAX_PAGE_BYTES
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

    def test_s2_cache_needs_a_body_page_and_well_formed_requests(self):
        self.assertEqual(self.reason(tui_judge.cache_clause(cache([page('run', 0, MS)]))), ('FAIL', 'CACHE_UNOBSERVED'))
        bad = dict(page('body', 0, MS), kind='bodies')
        self.assertEqual(self.reason(tui_judge.cache_clause(cache([bad]))), ('FAIL', 'OBSERVATION_INVALID'))
        self.assertEqual(self.reason(tui_judge.cache_clause({'requests': []})), ('FAIL', 'OBSERVATION_INVALID'))

    # -- P11 (Q11)
    def test_s3_detach_above_one_second_fails(self):
        self.assertEqual(tui_judge.detach_clause(detach_samples(), DETACH_CLOCKS)['status'], 'PASS')
        at_limit = detach_samples()
        at_limit[2] = detach_sample(enter=20 * S, took=tui_judge.DETACH_LIMIT_NS)   # "≤1s": inclusive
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
                   {'send': {'start_mono_ns': enter - 50 * MS, 'response_mono_ns': enter}},               # answered by then
                   {'send': {'start_mono_ns': enter + 1, 'response_mono_ns': None}},                      # sent after
                   {'send': {}}):
            with self.subTest(kw=kw):
                samples = detach_samples()
                samples[2] = detach_sample(enter=enter, **kw)
                got = tui_judge.detach_clause(samples, DETACH_CLOCKS)
                self.assertEqual((self.reason(got), got['sample']), (('FAIL', 'OBSERVATION_INVALID'), 2), got)

    def test_s3_detach_that_sent_pause_or_cancel_fails(self):
        for commands in (['SendInput', 'PauseRun'], ['SendInput', 'CancelRun'], ['CancelRun'], []):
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

    # -- R-106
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
        clauses = {k: derive.result('NOT_RUN', 'NOT_DELIVERED') for k in tui_judge.TUI_CLAUSES}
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
                record['clauses'] = {k: derive.result(status, None if status == 'PASS' else 'RSS_IDLE') for k in tui_judge.TUI_CLAUSES}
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
