"""M4-T10 S2-A (plan P2): the VmRSS sampler of the TUI round, a process of its own.

    python3 -I rss_poll.py <host pid> <tui pid> <ticks.jsonl> <facts.json> <ready.json> <starter pid>

The orchestrator starts it through its ledger (`Owned.popen`), outside the measured slice (CR-028 l.269: the driver and
the guardian are listed apart, "监护者另列"), and ends it with SIGTERM. It needs nothing but the standard library (isolated
mode: no module of this directory is imported), so the orchestrator's threads and GIL never delay a tick. It ends with
its starter, the process of that pid, as child_poll.py does (T10S1-R-301): once its SIGTERM handling is in place it
asks the kernel for SIGTERM when the starter ends (prctl PR_SET_PDEATHSIG through ctypes: a syscall, not ptrace), and
it samples not at all when the starter is already gone (its parent is no longer that pid). The facts name which ended
it (`ended_by`: 'stop' or 'starter ended').

Schedule: absolute, tick k at t0 + k x RSS_INTERVAL_NS on CLOCK_MONOTONIC (lead carry from S0: "a monotone schedule
t0 + k x interval"), never sleep(interval) after a read (that drifts by every read's cost). A tick that comes late is
taken at once and the schedule goes on from its slot; a whole slot missed is skipped, not caught up by a burst of
ticks (the gap stays visible to judge.rss_bounds, whose gap rule fails it). The sampler runs until its stop: the
driver stops it no earlier than one interval after the end of its last window ("through duration + interval").

Each tick reads, for the host and the TUI, field 22 of /proc/<pid>/stat (the start time: with the pid, the process's
identity) and the VmRSS line of /proc/<pid>/status (kB, i.e. KiB), both through one descriptor of the /proc/<pid>
directory: that descriptor stays bound to the process it was opened for, so the two reads are of one process and a
pid reused meanwhile is never read on as the same process. Every tick records the identity it read; an identity that
differs from the role's previous one is a new identity (facts: `roles.<role>.identities`). A gone process is recorded,
not raised: no /proc/<pid> (or one that ended between the open and the reads) is `gone: 'absent'`, an ended unreaped
one (a zombie: no VmRSS line) `gone: 'zombie'`. It never reads memory.current (CR-028 l.269: "不能把memory.current冒称RSS").

Output: <ticks.jsonl>, one line per tick in judge.rss_bounds' tick shape without its phase (the driver's windows label
the ticks: tui_judge.rss_phase_ticks) plus the tick's slot: {t_mono_ns, slot, source: proc_status_vmrss, host: {pid,
start_time, vm_rss_kib}, tui: {...}}. After the first tick it writes <ready.json> ({pid, t0_mono_ns, first_ns}); on
SIGTERM it writes <facts.json> (first and last tick, count, largest gap, skipped slots, largest lateness against the
schedule, the identities and gone ticks per role, its clock identity {boot_id, time_ns}, errors, `ended_by`, and the
length and SHA-256 of exactly the bytes it wrote to <ticks.jsonl>) and exits 0. Each JSON file is written whole under a
temporary name, then renamed. Facts only: nothing here judges.
"""
import ctypes
import errno
import hashlib
import json
import os
import signal
import sys
import time

RSS_INTERVAL_NS = 100_000_000    # CR-028 §5.1 "100ms采样"; equals judge.RSS_INTERVAL_NS (a bundle test binds them)
RSS_SOURCE = 'proc_status_vmrss'  # equals judge.RSS_SOURCE
ROLES = ('host', 'tui')           # judge.RSS_ROLES
PROC_ROOT = '/proc'
PR_SET_PDEATHSIG = 1              # linux/prctl.h: the signal the kernel sends once the parent thread ends
GONE = (errno.ENOENT, errno.ESRCH)
MAX_ERRORS = 50


def die_with_starter(starter):
    """PR_SET_PDEATHSIG(SIGTERM) for this process, then whether the starter `starter` is still its parent (as
    child_poll.die_with_starter). OSError when the request itself failed: the sampler then must not run unbound."""
    libc = ctypes.CDLL(None, use_errno=True)
    libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
    libc.prctl.restype = ctypes.c_int
    if libc.prctl(PR_SET_PDEATHSIG, signal.SIGTERM, 0, 0, 0) != 0:
        code = ctypes.get_errno()
        raise OSError(code, f'prctl(PR_SET_PDEATHSIG, SIGTERM): {os.strerror(code)}')
    return os.getppid() == starter


def clock_identity():
    """{boot_id, time_ns} of this process's CLOCK_MONOTONIC (derive.evaluate's CLOCK_IDENTITY; m4_measure's clock())."""
    with open('/proc/sys/kernel/random/boot_id') as f:
        boot = f.read().strip()
    return {'boot_id': boot, 'time_ns': os.readlink('/proc/self/ns/time')}


def _read_at(directory, name):
    fd = os.open(name, os.O_RDONLY, dir_fd=directory)
    try:
        parts = []
        while True:
            chunk = os.read(fd, 65536)
            if not chunk:
                return b''.join(parts)
            parts.append(chunk)
    finally:
        os.close(fd)


def _read_process(pid, proc_root):
    directory = os.open(f'{proc_root}/{pid}', os.O_RDONLY | os.O_DIRECTORY)
    try:
        stat = _read_at(directory, 'stat')
        status = _read_at(directory, 'status')
    finally:
        os.close(directory)
    fields = stat[stat.rindex(b')') + 1:].split()
    state, start = fields[0].decode(), int(fields[19])
    for line in status.splitlines():
        if line.startswith(b'VmRSS:'):
            value, unit = line.split()[1:3]
            if unit != b'kB':
                raise ValueError(f'VmRSS unit {unit!r}')
            return {'pid': pid, 'start_time': start, 'vm_rss_kib': int(value)}
    return {'pid': pid, 'start_time': start, 'vm_rss_kib': None, 'gone': 'zombie' if state in ('Z', 'X') else 'no VmRSS'}


def read(pid, proc_root=PROC_ROOT):
    """{pid, start_time, vm_rss_kib} of the process that holds `pid` now (see the module text); a gone process is
    {pid, start_time (null when unknown), vm_rss_kib: null, gone: 'absent' | 'zombie'}. Any other failure raises."""
    try:
        return _read_process(pid, proc_root)
    except OSError as exc:
        if exc.errno in GONE:
            return {'pid': pid, 'start_time': None, 'vm_rss_kib': None, 'gone': 'absent'}
        raise


class Sampler:
    """The ticks of one TUI round. `clock` and `sleep` are CLOCK_MONOTONIC in ns and time.sleep in seconds (tests
    pass their own); `proc_root` is /proc."""

    def __init__(self, host_pid, tui_pid, proc_root=PROC_ROOT, clock=time.monotonic_ns, sleep=time.sleep):
        self.pids = {'host': int(host_pid), 'tui': int(tui_pid)}
        self.proc_root, self.clock, self.sleep = proc_root, clock, sleep
        self.t0 = self.first_ns = self.last_ns = None
        self.slot = -1         # the latest tick's
        self.ticks = self.skipped = self.largest_gap_ns = self.max_late_ns = 0
        self.roles = {role: {'pid': pid, 'identities': [], 'gone': {'ticks': 0, 'first_ns': None, 'last_ns': None}}
                      for role, pid in self.pids.items()}
        self.size, self.digest = 0, hashlib.sha256()      # of the bytes in the file of ticks
        self.errors = []
        self.ended_by = None   # 'stop' (the SIGTERM the orchestrator sent) or 'starter ended'

    def _account(self, role, rec, at):
        facts = self.roles[role]
        if rec.get('gone') is not None:
            gone = facts['gone']
            gone['ticks'] += 1
            gone['first_ns'] = at if gone['first_ns'] is None else gone['first_ns']
            gone['last_ns'] = at
        if rec.get('start_time') is None:
            return
        ids = facts['identities']
        if not ids or (ids[-1]['pid'], ids[-1]['start_time']) != (rec['pid'], rec['start_time']):
            ids.append({'pid': rec['pid'], 'start_time': rec['start_time'], 'first_ns': at, 'last_ns': at, 'ticks': 0})
        ids[-1]['last_ns'] = at
        ids[-1]['ticks'] += 1

    def tick(self, slot):
        """One tick: the clock, then both roles' identity and VmRSS; a role whose read failed otherwise is recorded
        with its error (and in `errors`), never raised."""
        at = self.clock()
        row = {'t_mono_ns': at, 'slot': slot, 'source': RSS_SOURCE}
        for role, pid in self.pids.items():
            try:
                rec = read(pid, self.proc_root)
            except (OSError, ValueError, IndexError) as exc:
                rec = {'pid': pid, 'start_time': None, 'vm_rss_kib': None, 'error': f'{type(exc).__name__}: {exc}'[:300]}
            row[role] = rec
        self.take(row)
        return row

    def take(self, row):
        """One tick's row into the facts: the sampler's own as it is made, or one read back from its file."""
        at, slot = row['t_mono_ns'], row['slot']
        for role in self.pids:
            if 'error' in row[role]:
                self.errors.append(f'{role}: {row[role]["error"]}')
            self._account(role, row[role], at)
        if self.last_ns is not None:
            self.largest_gap_ns = max(self.largest_gap_ns, at - self.last_ns)
        self.first_ns = at if self.first_ns is None else self.first_ns
        self.last_ns = at
        self.ticks += 1
        self.max_late_ns = max(self.max_late_ns, at - (self.t0 + slot * RSS_INTERVAL_NS))
        self.skipped += slot - self.slot - 1
        self.slot = slot

    def wrote(self, raw):
        """These bytes are in the file of ticks, after those before."""
        self.size += len(raw)
        self.digest.update(raw)

    def run(self, emit, stopped, ready=None):
        """Tick at t0 + k x RSS_INTERVAL_NS until stopped() holds (checked before each tick); emit(row) each tick,
        ready() once after the first."""
        self.t0 = self.clock()
        slot = 0
        while not stopped():
            emit(self.tick(slot))
            if ready is not None and self.ticks == 1:
                ready()
            now = self.clock()
            # The next slot, or the latest one already due when a whole slot was missed (skipped, not caught up).
            slot = max(slot + 1, (now - self.t0) // RSS_INTERVAL_NS)
            self.sleep(max(0, self.t0 + slot * RSS_INTERVAL_NS - now) / 1e9)
        self.skipped += slot - self.slot - 1    # those before a tick that the stop took

    def facts(self, clock=None):
        return {'source': RSS_SOURCE, 'interval_ns': RSS_INTERVAL_NS, 'clock': clock, 'pids': dict(self.pids),
                't0_mono_ns': self.t0, 'ticks': self.ticks, 'first_ns': self.first_ns, 'last_ns': self.last_ns,
                'largest_gap_ns': self.largest_gap_ns, 'skipped_slots': self.skipped, 'max_late_ns': self.max_late_ns,
                'roles': self.roles, 'ended_by': self.ended_by, 'errors': self.errors[:MAX_ERRORS],
                'error_count': len(self.errors), 'ticks_bytes': self.size, 'ticks_sha256': self.digest.hexdigest()}


def line(value):
    """The one form a value has in this process's files."""
    return (json.dumps(value, sort_keys=True) + '\n').encode()


def write(path, value):
    part = path + '.partial'
    with open(part, 'wb') as f:
        f.write(line(value))
    os.replace(part, path)


def main(argv):
    host_pid, tui_pid, ticks_path, out, ready, starter = argv
    starter = int(starter)
    ended = []
    # The handler first: a SIGTERM the kernel sends at once (the starter ended meanwhile) must find it in place.
    signal.signal(signal.SIGTERM, lambda *_a: ended.append(True))
    try:
        follows = die_with_starter(starter)
    except OSError as exc:   # not tied to its starter, the sampler would be an orphan: it does not run
        print(f'rss_poll: {type(exc).__name__}: {exc}', file=sys.stderr)
        return 2
    sampler = Sampler(host_pid, tui_pid)
    clock = None
    try:
        clock = clock_identity()
    except OSError as exc:
        sampler.errors.append(f'clock: {type(exc).__name__}: {exc}'[:300])
    try:
        with open(ticks_path, 'xb') as ticks:
            def emit(row):
                raw = line(row)
                ticks.write(raw)
                ticks.flush()
                sampler.wrote(raw)
            if follows:
                sampler.run(emit, lambda: bool(ended), lambda: write(ready, {
                    'pid': os.getpid(), 't0_mono_ns': sampler.t0, 'first_ns': sampler.first_ns}))
        # Which ended it: the orchestrator's SIGTERM with the starter alive, or the starter's end (before the first
        # tick, or the kernel's SIGTERM since).
        sampler.ended_by = 'stop' if follows and os.getppid() == starter else 'starter ended'
    except Exception as exc:   # recorded: the judge treats a sampler that failed as such
        sampler.errors.append(f'sampler: {type(exc).__name__}: {exc}'[:300])
    write(out, sampler.facts(clock))
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
