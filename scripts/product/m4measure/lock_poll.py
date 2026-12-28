"""M4-T10 S3-A R4: the poller of the product's write lock, a process of its own.

    python3 -I lock_poll.py <host pid> <state.db-shm> <arm fifo> <edge fifo> <polls.jsonl> <facts.json> <ready.json>
                            <the product's CPUs: 0,1,2,3> <starter pid>

The round starts it through its ledger, outside the measured slice, and ends it with SIGTERM; it ends with its starter as
rss_poll.py does. It runs on the CPUs that are not the product's, or not at all.

What it reads: /proc/locks, whole, every POLL_NS on an absolute schedule. state.db's write lock in WAL mode is an exclusive
POSIX lock on byte 120 of the -shm file (lock_poll.WRITE_BYTE; wal.c WAL_WRITE_LOCK at WALINDEX_LOCK_OFFSET). The kernel
names a lock's file by its device and inode, so the file is pinned once, before the first poll.

What it writes, from memory at its end (a write on the way would be a gap of its own): one JSON value a line, in the order
things happened.
- `{"set": s, "locks": [...]}`: a set of the file's lock lines, the first time it is seen, each line as the kernel wrote it
  but its running number, which counts the machine's other locks: every owner, type and byte, not only what is looked for.
- `[a, b, s]`: a poll, its number the count of the polls before it: CLOCK_MONOTONIC just before and just after the read, and
  its set.
- `{"arm": pid, "mono_ns": t}`: the driver asked for the detach of the TUI `pid`.
- `{"edge": pid, "poll": n, "mono_ns": t, "said_mono_ns": u}`: the word was given, after poll n: the clock just before its
  write began and just after it had gone, whole (T10S3P3-R-101: the driver may have it, and have pressed its key, before
  this process runs again, so only the first one is before what the driver did; the second one is a diagnostic). A word
  that did not go whole has no row: the poller ends with its error.
Facts: its identity and clock, the pinned file, the length and digest of the journal, what ended it, its errors.

What it says: asked once, one word, at the first poll from then on at which the host has been seen holding the lock without a
break for HOLD_NS, the time between the start of the first positive poll and the start of this one. Without a break: no
negative poll between them, and no two neighbours more than POLL_GAP_NS apart, from the start of one to the end of the next
(tui_judge._holds' rule: what was not looked at was not seen held, T10S3P3-R-109, R-150). Nothing here judges:
tui_judge.detach_clause reads the polls again.
"""
import ctypes
import gc
import hashlib
import json
import os
import signal
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from rss_poll import clock_identity, die_with_starter, line, write  # noqa: E402

POLL_NS = 200_000                # the ruling's 1 ms with room for a late wake-up
HOLD_NS = 3_000_000              # R4: armed when a hold has lasted 3 ms
POLL_GAP_NS = 1_000_000          # R4: neighbouring polls of one hold
WRITE_BYTE = 120
PR_SET_TIMERSLACK = 29           # linux/prctl.h: a sleep's own lateness, 50 us by default


def pinned(path):
    """The file as /proc/locks names it (fs/locks.c: major and minor in hexadecimal, the inode in decimal)."""
    st = os.stat(path)
    return f'{os.major(st.st_dev):02x}:{os.minor(st.st_dev):02x}:{st.st_ino}'


def lines_of(raw, file):
    """The lock lines of `file` in /proc/locks' bytes, without their running numbers."""
    token = b' ' + file.encode() + b' '
    if token not in raw:
        return ()
    return tuple(text.split(b': ', 1)[1] for text in raw.splitlines() if token in text)


def writes(text, pid):
    """Whether one lock line is the host's own hold of the write byte: granted (a waiter's line has `->`), advisory POSIX,
    exclusive, its range over the byte."""
    fields = text.split()
    if len(fields) != 7 or fields[:3] != ['POSIX', 'ADVISORY', 'WRITE'] or fields[3] != str(pid):
        return False
    start, end = fields[5:]
    return int(start) <= WRITE_BYTE and (end == 'EOF' or WRITE_BYTE <= int(end))


def read_whole(fd):
    """The kernel gives /proc/locks a page at a time."""
    parts, at = [], 0
    while chunk := os.pread(fd, 65536, at):
        parts.append(chunk)
        at += len(chunk)
    return b''.join(parts)


class Poller:
    def __init__(self, host, file, read, asked, say, clock=time.monotonic_ns):
        self.host, self.file, self.read, self.asked, self.say, self.clock = host, file, read, asked, say, clock
        self.rows, self.sets, self.polls = [], {}, 0
        self.since = self.armed = self.before = None

    def poll(self):
        a = self.clock()
        held = lines_of(self.read(), self.file)
        b = self.clock()
        known = self.sets.get(held)
        if known is None:
            text = [x.decode('ascii', 'replace') for x in held]
            known = self.sets[held] = len(self.sets), any(writes(x, self.host) for x in text)
            self.rows.append({'set': known[0], 'locks': text})
        self.rows.append((a, b, known[0]))
        if self.since is None or b - self.before > POLL_GAP_NS:
            self.since = a
        if not known[1]:
            self.since = None
        self.before = a
        if self.armed is None:
            self.armed = self.asked()
            if self.armed is not None:
                self.rows.append({'arm': self.armed, 'mono_ns': self.clock()})
        if self.armed is not None and self.since is not None and a - self.since >= HOLD_NS:
            began = self.clock()
            self.say(f'{self.armed} {self.polls}\n'.encode())
            self.rows.append({'edge': self.armed, 'poll': self.polls, 'mono_ns': began, 'said_mono_ns': self.clock()})
            self.armed = None
        self.polls += 1

    def run(self, stopped, ready=None):
        t0, slot = self.clock(), 0
        while not stopped():
            self.poll()
            if ready is not None and self.polls == 1:
                ready()
            now = self.clock()
            slot = max(slot + 1, (now - t0) // POLL_NS)
            time.sleep(max(0, t0 + slot * POLL_NS - now) / 1e9)

    def journal(self):
        return b''.join(json.dumps(r, separators=(',', ':'), sort_keys=True).encode() + b'\n' for r in self.rows)


def asked_on(fd):
    """The next question on the FIFO, or None."""
    def asked():
        try:
            return int(os.read(fd, 64))
        except BlockingIOError:
            return None
    return asked


def tell_on(fd):
    """A word written on the FIFO, whole or not at all said."""
    def tell(word):
        if os.write(fd, word) != len(word):
            raise OSError('the word did not go whole')
    return tell


def main(argv):
    host, shm, arm, edge, out, facts, ready, product, starter = argv
    ended, errors, poller, clock = [], [], None, None
    signal.signal(signal.SIGTERM, lambda *_a: ended.append(True))
    try:
        follows = die_with_starter(int(starter))
    except OSError as exc:
        print(f'lock_poll: {type(exc).__name__}: {exc}', file=sys.stderr)
        return 2
    raw = b''
    said = dict(pid=os.getpid(), start_time=int(open('/proc/self/stat').read().rsplit(')', 1)[1].split()[19]))
    try:
        clock = clock_identity()
        cpus = os.sched_getaffinity(0) - {int(cpu) for cpu in product.split(',')}
        if not cpus:
            raise RuntimeError('no CPU beside the product\'s')
        os.sched_setaffinity(0, cpus)
        ctypes.CDLL(None).prctl(PR_SET_TIMERSLACK, ctypes.c_ulong(1), 0, 0, 0)
        file = pinned(shm)
        said.update(host=int(host), file=file, cpus=sorted(cpus), poll_ns=POLL_NS, hold_ns=HOLD_NS, gap_ns=POLL_GAP_NS)
        # Both ends of each FIFO are open here, so neither open waits for the driver and neither end is ever closed under it.
        with open('/proc/locks', 'rb', 0) as locks, open(arm, 'r+b', 0) as ask, open(edge, 'r+b', 0) as tell:
            for fifo in (ask, tell):
                os.set_blocking(fifo.fileno(), False)
            poller = Poller(int(host), file, lambda: read_whole(locks.fileno()), asked_on(ask.fileno()),
                            tell_on(tell.fileno()))
            gc.collect()
            gc.disable()
            if follows:
                poller.run(lambda: bool(ended), lambda: write(ready, said))
        if pinned(shm) != file:
            errors.append('the pinned file is no longer the database\'s')
    except Exception as exc:  # noqa: BLE001 -- recorded: the judge takes a poller that failed as such
        errors.append(f'{type(exc).__name__}: {exc}'[:300])
    if poller is not None:
        raw = poller.journal()
        with open(out, 'xb') as f:
            f.write(raw)
    ended_by = 'stop' if follows and os.getppid() == int(starter) else 'starter ended'
    write(facts, dict(said, clock=clock, polls=poller.polls if poller else 0, bytes=len(raw),
                      sha256=hashlib.sha256(raw).hexdigest(), ended_by=ended_by, errors=errors))
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
