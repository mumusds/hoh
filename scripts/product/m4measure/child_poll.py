"""M4-T10 S1 (DC-T10S1-CHILDREN rule 1b): the poll of the release host's processes, a process of its own.

    python3 -I child_poll.py <host pid> <host start time> <cgroup or ''> <out.json> <ready.json>

The probe starts it through its clone's ledger (`Owned.popen`), right before StartRun, and ends it with SIGTERM once the
host process has ended (a bounded wait whose outcome the probe records). It needs nothing but the standard library
(isolated mode: no module of this directory is imported), so the probe's own threads and GIL never delay a poll.

Source: the processes of the host's unit cgroup and every cgroup below it (`cgroup`, a ControlGroup path: the release
path), or else the host itself and the children of the host's threads. Every CHILD_POLL_S it lists the source and reads
each listed process once: its start time (field 22 of /proc/<pid>/stat) and its command line, recorded as the argv
read, the host's own argv (a child between fork and exec) or empty (an ended, unreaped child). The host itself is
never listed among the processes; whether it was in the source is recorded per poll (first and last). Each poll's
CLOCK_MONOTONIC reading is kept as first, last, count and the largest gap between two consecutive polls. A cgroup, a
thread or a process that ended between its listing and its read is no error (GONE); any other read failure is.

After the first poll it writes <ready.json> (the first poll's facts); on SIGTERM it polls once more, writes
<out.json> (each file whole under a temporary name, then renamed) and exits 0. Facts only: nothing here judges.
"""
import errno
import json
import os
import signal
import sys
import time

CHILD_POLL_S = 0.001
CGROUP_ROOT = '/sys/fs/cgroup'
MAX_ERRORS = 50
# A cgroup, thread or process that ended between its listing and its read: no error (ENODEV is a removed cgroup's
# open file, ESRCH a thread's /proc entry after it ended).
GONE = (errno.ENOENT, errno.ENODEV, errno.ESRCH)


def start_time(pid):
    """Field 22 of /proc/<pid>/stat as text; None when there is no such process."""
    try:
        with open(f'/proc/{pid}/stat', 'rb') as f:
            stat = f.read()
    except OSError:
        return None
    try:
        return stat[stat.rindex(b')') + 1:].split()[19].decode()
    except (ValueError, IndexError):
        return None


def cmdline(pid):
    """The raw /proc/<pid>/cmdline (b'' for a zombie), None when unreadable."""
    try:
        with open(f'/proc/{pid}/cmdline', 'rb') as f:
            return f.read()
    except OSError:
        return None


def source(host_pid, host_start, cgroup, errors):
    """(the pids of the source without the host, whether the host was in it)."""
    pids = set()
    if cgroup:
        top = CGROUP_ROOT + '/' + cgroup.strip('/')

        def failed(exc):
            if exc.errno not in GONE:
                errors.append(f'walk: {type(exc).__name__}: {exc}'[:300])
        for d, _dirs, _files in os.walk(top, onerror=failed):
            try:
                with open(os.path.join(d, 'cgroup.procs')) as f:
                    pids |= {int(x) for x in f.read().split()}
            except OSError as exc:
                if exc.errno not in GONE:
                    errors.append(f'{d}: {type(exc).__name__}: {exc}'[:300])
            except ValueError as exc:
                errors.append(f'{d}: {type(exc).__name__}: {exc}'[:300])
        host = host_pid in pids and start_time(host_pid) == host_start
    else:
        host = start_time(host_pid) == host_start
        if host:
            try:
                tasks = os.listdir(f'/proc/{host_pid}/task')
            except OSError as exc:
                tasks = []
                if exc.errno in GONE:
                    host = False
                else:
                    errors.append(f'task: {type(exc).__name__}: {exc}'[:300])
            for tid in tasks:
                try:
                    with open(f'/proc/{host_pid}/task/{tid}/children') as f:
                        pids |= {int(x) for x in f.read().split()}
                except OSError as exc:
                    if exc.errno not in GONE:
                        errors.append(f'children: {type(exc).__name__}: {exc}'[:300])
                except ValueError as exc:
                    errors.append(f'children: {type(exc).__name__}: {exc}'[:300])
    pids.discard(host_pid)
    return pids, host


class Poll:
    def __init__(self, host_pid, host_start, cgroup):
        self.host_pid, self.host_start, self.cgroup = int(host_pid), str(host_start), cgroup or None
        self.own = cmdline(self.host_pid)
        self.procs = {}
        self.errors = []
        self.polls = 0
        self.first_ns = self.last_ns = None
        self.largest_gap_ns = 0
        self.host_at_first = self.host_at_last = None

    def once(self):
        pids, host = source(self.host_pid, self.host_start, self.cgroup, self.errors)
        at = time.monotonic_ns()
        if self.last_ns is not None:
            self.largest_gap_ns = max(self.largest_gap_ns, at - self.last_ns)
        self.polls += 1
        if self.first_ns is None:
            self.first_ns, self.host_at_first = at, host
        self.last_ns, self.host_at_last = at, host
        for pid in sorted(pids):
            start = start_time(pid)
            raw = cmdline(pid)
            entry = self.procs.setdefault(f'{pid}/{start}', {
                'pid': pid, 'start_time': start, 'first_poll': self.polls, 'first_ns': at, 'argvs': [],
                'own': False, 'empty': False, 'unreadable': False})
            entry['last_poll'], entry['last_ns'] = self.polls, at
            if raw is None:
                entry['unreadable'] = True
            elif raw == self.own:
                entry['own'] = True
            elif not raw.strip(b'\0'):
                entry['empty'] = True
            else:
                argv = [a.decode('utf-8', 'replace') for a in raw.split(b'\0') if a]
                if argv not in entry['argvs']:
                    entry['argvs'].append(argv)

    def facts(self):
        try:
            with open('/proc/sys/kernel/pid_max') as f:
                pid_max = int(f.read())
        except (OSError, ValueError):
            pid_max = None
        return {'source': 'cgroup' if self.cgroup else 'children', 'cgroup': self.cgroup,
                'host': {'pid': self.host_pid, 'start_time': self.host_start}, 'polls': self.polls,
                'first_ns': self.first_ns, 'last_ns': self.last_ns, 'largest_gap_ns': self.largest_gap_ns,
                'host_at_first': self.host_at_first, 'host_at_last': self.host_at_last, 'pid_max': pid_max,
                'poll_s': CHILD_POLL_S, 'errors': self.errors[:MAX_ERRORS], 'error_count': len(self.errors),
                'procs': [self.procs[k] for k in sorted(self.procs)]}


def write(path, value):
    part = path + '.partial'
    with open(part, 'w') as f:
        f.write(json.dumps(value, sort_keys=True) + '\n')
    os.replace(part, path)


def main(argv):
    host_pid, host_start, cgroup, out, ready = argv
    ended = []
    signal.signal(signal.SIGTERM, lambda *_a: ended.append(True))
    poll = Poll(host_pid, host_start, cgroup)
    try:
        poll.once()
        write(ready, {'first_ns': poll.first_ns, 'host_at_first': poll.host_at_first})
        while True:
            time.sleep(CHILD_POLL_S)
            if ended:   # the stop was asked for: only the next poll is after it
                break
            poll.once()
        poll.once()   # the last poll, after the stop was asked for
    except Exception as exc:   # recorded: the probe judges a poller that failed
        poll.errors.append(f'poller: {type(exc).__name__}: {exc}'[:300])
    write(out, poll.facts())
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
