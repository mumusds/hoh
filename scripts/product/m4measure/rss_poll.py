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
schedule, the identities and gone ticks per role, its clock identity {boot_id, time_ns}, errors, `ended_by`) and exits
0. Each JSON file is written whole under a temporary name, then renamed. Facts only: nothing here judges.
"""
import ctypes
import errno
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
    raise NotImplementedError


def clock_identity():
    """{boot_id, time_ns} of this process's CLOCK_MONOTONIC (derive.evaluate's CLOCK_IDENTITY; m4_measure's clock())."""
    raise NotImplementedError


def read(pid, proc_root=PROC_ROOT):
    """{pid, start_time, vm_rss_kib} of the process that holds `pid` now (see the module text); a gone process is
    {pid, start_time (null when unknown), vm_rss_kib: null, gone: 'absent' | 'zombie'}. Any other failure raises."""
    raise NotImplementedError


class Sampler:
    """The ticks of one TUI round. `clock` and `sleep` are CLOCK_MONOTONIC in ns and time.sleep in seconds (tests
    pass their own); `proc_root` is /proc."""


    def __init__(self, host_pid, tui_pid, proc_root=PROC_ROOT, clock=time.monotonic_ns, sleep=time.sleep):
        raise NotImplementedError

    def _account(self, role, rec, at):
        raise NotImplementedError

    def tick(self, slot):
        """One tick: the clock, then both roles' identity and VmRSS; a role whose read failed otherwise is recorded
        with its error (and in `errors`), never raised."""
        raise NotImplementedError

    def run(self, emit, stopped, ready=None):
        """Tick at t0 + k x RSS_INTERVAL_NS until stopped() holds (checked before each tick); emit(row) each tick,
        ready() once after the first."""
        raise NotImplementedError

    def facts(self, clock=None):
        raise NotImplementedError


def write(path, value):
    raise NotImplementedError


def main(argv):
    raise NotImplementedError


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
