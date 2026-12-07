"""ADR-042 decision 3 backfill: host.log read as a sequence of held segment inodes, never as a path (M4T03R-502, -601).

The host writes `host.log` and rotates it at `log_segment_bytes` into `host.log.1`..`host.log.<log_segments-1>`
(rename, then a new `host.log`; one write is cut at the boundary). The reader:

- first attach: opens every existing segment oldest to newest and holds its descriptor, then stats each path; the list is
  consistent only when every path still names the held inode and no new segment appeared, else it starts again;
- follow: opens `host.log` (DC-R23c item 4, M4T03R23-402: a segment's descriptor is held from its first observation;
  a stat of an inode this reader does not hold is never an observation, since that inode can be reused); the active
  inode is read on from its held descriptor; another inode is a rotation, checked by finding the previous active inode
  in `host.log.1` (or `host.log.k`, k>=2: the newer segments are held in between) in a snapshot whose descriptors are
  held while it is built (DC-R23b item 4, M4T03R23-304): every segment name is matched to a descriptor already held
  (a stat naming a held inode is that inode: a held inode cannot be reused) or opened, its identity is the fstat of
  that held descriptor, and the snapshot counts only when a new stat of every name still names those inodes. The
  descriptors stay held (pending) across failed snapshots, retries and polls until ownership moves to the held list,
  and so do their identity, order and largest length: every pending segment must be listed newer than the active one
  in each consistent snapshot, in the order any earlier pass saw it, never shorter; a pending segment that vanished
  before the hand-over fails the follow (M4T03R23-104, -304, -402);
- rotated segments must be exactly `log_segment_bytes` long and no held segment may shrink (`BACKFILL_LOG_REPLACED`);
  a previous active inode found nowhere after the slots were all filled by rotations is a lost segment
  (`BACKFILL_LOG_GAP`), with slots still free it cannot be a rotation (`BACKFILL_LOG_REPLACED`);
- the stream is the held segments concatenated, split at `\\n`; each line has a global offset and the (dev, ino) and
  offset of the segment it starts in. Descriptors are kept until the record is written, so a segment the product
  deletes while it is held is still read.

`records` parses the backfill grammar with torn-line recovery; `attribute` judges identity and order; `checkpoint`
applies the resume criteria (M4T03R-306). All pure data over real files and descriptors; no product code.
"""
from __future__ import annotations
from dataclasses import dataclass, field
import os
from pathlib import Path
import re

GRAMMAR = re.compile(rb'ui\.backfill\.(begin|progress) host_pid=([0-9]+) host_start_time=([0-9]+) '
                     rb'boot_id=([0-9a-f-]+) generation=(-?[0-9]+) indexed_through=(-?[0-9]+) '
                     rb'target_watermark=(-?[0-9]+) index_ready=(true|false)')
MARK = b'ui.backfill.'
ATTACH_TRIES = 100
LISTING_TRIES = 100


class LogError(Exception):
    """A held log that rotations cannot explain: `code` is one of the BACKFILL_LOG_* reasons."""
    def __init__(self, code, detail):
        super().__init__(f'{code}: {detail}')
        self.code, self.detail = code, detail


@dataclass
class Segment:
    fd: int
    dev: int
    ino: int
    name: str           # its name when first held
    data: bytearray = field(default_factory=bytearray)

    @property
    def id(self):
        return self.dev, self.ino


class HostLog:
    def __init__(self, directory, segment_bytes, segments):
        if segment_bytes <= 0 or not 2 <= segments <= 64:
            raise ValueError('host.log needs a positive segment size and 2..64 segments')
        self.dir = Path(directory)
        self.limit, self.count = segment_bytes, segments
        self.held: list[Segment] = []
        self.attach_listing = None
        self.attach_retries = 0
        self.rotations = 0
        self.newer_seen: list = []   # (dev, ino) of the segments newer than the held active one, as last listed
        self.pending: dict = {}      # (dev, ino) -> Segment opened by a follow, held until ownership moves (304)
        self.observed: dict = {}     # (dev, ino) -> the largest length seen of a pending segment (held, 402)
        self.orders: list = []       # the pending segments in the order each pass saw them, failed passes too (402)
        self.lengths: dict = {}      # (dev, ino) -> the largest length seen through a held descriptor

    def names(self):
        return [f'host.log.{k}' for k in range(self.count - 1, 0, -1)] + ['host.log']

    def _open(self, name):
        fd = os.open(self.dir / name, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
        try:
            st = os.fstat(fd)
        except BaseException:
            os.close(fd)
            raise
        return Segment(fd, st.st_dev, st.st_ino, name)

    def _length(self, s):
        """The held descriptor's length, which never decreases while it is held (no reuse: a real truncation)."""
        size = os.fstat(s.fd).st_size
        if size < max(self.lengths.get(s.id, 0), self.observed.get(s.id, 0), len(s.data)):
            raise LogError('BACKFILL_LOG_REPLACED', f'segment {s.name} ({s.dev},{s.ino}) is {size} bytes, shorter than '
                                                     f'{max(self.lengths.get(s.id, 0), self.observed.get(s.id, 0), len(s.data))} '
                                                     'observed before: replaced or truncated')
        self.lengths[s.id] = size
        return size

    def _observe(self, seg):
        """A pending segment observed through its held descriptor: it must stay listed until it is owned, and its
        length never decreases."""
        self.observed[seg.id] = self._length(seg)

    def _first(self, name):
        """The segment at `name` held from this first observation (opened; matched to a descriptor this reader already
        holds by the fstat of the new one, which is then closed), or None when there is no such name."""
        try:
            seg = self._open(name)
        except FileNotFoundError:
            return None
        known = self._held(seg.id)
        if known is not None:
            os.close(seg.fd)
            return known
        self.pending[seg.id] = seg
        self._observe(seg)
        return seg

    def open_count(self):
        return len(self.held) + len(self.pending)

    def _held(self, ident):
        return next((s for s in self.held if s.id == ident), None) or self.pending.get(ident)

    def snapshot(self):
        """{name: Segment} of every existing segment name, each held (matched to a held or pending descriptor, else
        opened and kept pending), when a new stat of every name still names those inodes; None when a name moved in
        between (the caller lists again; what was opened stays pending)."""
        opened = {}
        for name in self.names():
            st = self._stat(name)
            seg = self._held(st[:2]) if st is not None else None
            if seg is None:
                seg = self._first(name)
                if seg is None:
                    continue
            self._length(seg)
            if seg.id in self.pending:
                self._observe(seg)
            opened[name] = seg
        # DC-R23c item 4: the order this pass saw its pending segments in is kept, whether or not the pass counts.
        seen = tuple(seg.id for seg in opened.values() if seg.id in self.pending)
        if seen and seen not in self.orders:
            self.orders.append(seen)
        current = {n: s[:2] for n in self.names() if (s := self._stat(n)) is not None}
        if current != {n: seg.id for n, seg in opened.items()}:
            return None
        return opened

    def _stat(self, name):
        try:
            st = os.stat(self.dir / name, follow_symlinks=False)
        except FileNotFoundError:
            return None
        return st.st_dev, st.st_ino, st.st_size

    def attach(self):
        """First attach (M4T03R-601): hold every existing segment, oldest first, with a consistent list."""
        for attempt in range(ATTACH_TRIES):
            opened = []
            try:
                for name in self.names():
                    try:
                        opened.append(self._open(name))
                    except FileNotFoundError:
                        continue
                present = {n: s[:2] for n in self.names() if (s := self._stat(n)) is not None}
            except BaseException:
                for s in opened:
                    os.close(s.fd)
                raise
            if present == {s.name: s.id for s in opened}:
                self.held = opened
                self.attach_retries = attempt
                self.attach_listing = [{'name': s.name, 'dev': s.dev, 'ino': s.ino} for s in opened]
                for s in opened[:-1] if opened and opened[-1].name == 'host.log' else opened:
                    self._full(s)
                self._read()
                return
            for s in opened:
                os.close(s.fd)
        raise LogError('BACKFILL_LOG_REPLACED', f'no consistent segment list in {ATTACH_TRIES} tries')

    def _full(self, s):
        size = os.fstat(s.fd).st_size
        if size != self.limit:
            raise LogError('BACKFILL_LOG_REPLACED', f'rotated segment {s.name} ({s.dev},{s.ino}) is {size} bytes, '
                                                     f'not {self.limit}')

    def _read(self):
        for s in self.held:
            size = os.fstat(s.fd).st_size
            if size < len(s.data):
                raise LogError('BACKFILL_LOG_REPLACED', f'segment {s.name} ({s.dev},{s.ino}) shrank from '
                                                         f'{len(s.data)} to {size} bytes')
            self.lengths[s.id] = max(size, self.lengths.get(s.id, 0))
            while len(s.data) < size:
                chunk = os.pread(s.fd, size - len(s.data), len(s.data))
                if not chunk:
                    break
                s.data += chunk

    def poll(self):
        """Read what is new; follow rotations. The first call that finds a host.log is the first attach."""
        if not self.held:
            self.attach()
            return
        active = self.held[-1]
        now = self._first('host.log')   # held from this first observation (M4T03R23-402)
        if now is active and not (self.pending or self.observed or self.orders or self.newer_seen):
            # DC-R23d item 4 (M4T03R23-601): only with no pending, observed or ordering state; else the active inode
            # back at host.log goes through the snapshot and continuity checks below.
            self._read()
            return
        for _ in range(LISTING_TRIES):
            snap = self.snapshot()
            if snap is None:
                continue
            at = [n for n, seg in snap.items() if seg.id == active.id]
            if not at:
                rotated = [n for n in snap if n != 'host.log']
                code = 'BACKFILL_LOG_GAP' if len(rotated) == self.count - 1 else 'BACKFILL_LOG_REPLACED'
                raise LogError(code, f'the active segment ({active.dev},{active.ino}) is in no segment name: '
                                     f'{ {n: seg.id for n, seg in snap.items()} }')
            k = 0 if at[0] == 'host.log' else int(at[0].rsplit('.', 1)[1])
            newer = [f'host.log.{j}' for j in range(k - 1, 0, -1) if f'host.log.{j}' in snap] + \
                (['host.log'] if k and 'host.log' in snap else [])
            order = [snap[n].id for n in newer]
            # M4T03R23-104: a rotation only renames down and adds at host.log, so every segment an earlier listing of
            # this follow showed newer than the active one is still there, in the same order, first among the newer;
            # M4T03R23-304: and every segment observed newer (at host.log, by its held descriptor) is still listed.
            if order[:len(self.newer_seen)] != self.newer_seen:
                raise LogError('BACKFILL_LOG_REPLACED', f'a segment listed newer than ({active.dev},{active.ino}) was '
                                                        f'lost or moved out of order: {self.newer_seen} then {order}')
            lost = [i for i in self.observed if i not in order]
            if lost:
                raise LogError('BACKFILL_LOG_REPLACED', f'segments held newer than ({active.dev},{active.ino}) are in '
                                                        f'no segment name: {lost} (listed now: {order})')
            # M4T03R23-402: every pass, failed ones included, saw its pending segments in their order.
            unordered = [seq for seq in self.orders if not subsequence(seq, order)]
            if unordered:
                raise LogError('BACKFILL_LOG_REPLACED', f'segments held newer than ({active.dev},{active.ino}) were '
                                                        f'seen in another order: {unordered} (listed now: {order})')
            for n in newer:
                self._observe(snap[n])
            self.newer_seen = order
            self.orders = [tuple(order)] if order else []
            if at == ['host.log']:
                self._read()
                return
            # The previous active segment is no longer written once renamed: read it to its end, then the newer ones.
            self._read()
            self._full(active)
            if not newer or newer[-1] != 'host.log':
                return   # between two renames: the newer ones stay pending; the next poll finds the new host.log
            added = [snap[n] for n in newer]
            for seg in added[:-1]:
                self._full(seg)
            # Ownership moves: the newer segments are held, every other pending descriptor is closed.
            for seg in added:
                self.pending.pop(seg.id, None)
            self.held.extend(added)
            self.rotations += len(added)
            for seg in self.pending.values():
                os.close(seg.fd)
            self.pending = {}
            self.newer_seen = []
            self.observed = {}
            self.orders = []
            self._read()
            return
        raise LogError('BACKFILL_LOG_REPLACED', f'no consistent segment list in {LISTING_TRIES} tries while following')

    def reread(self):
        """The whole stream again from offset 0 of the first held segment to the end of the active one."""
        self.poll()
        for s in self.held:
            size = os.fstat(s.fd).st_size
            data = bytearray()
            while len(data) < size:
                chunk = os.pread(s.fd, size - len(data), len(data))
                if not chunk:
                    break
                data += chunk
            if not data.startswith(s.data):
                raise LogError('BACKFILL_LOG_REPLACED', f'segment {s.name} ({s.dev},{s.ino}) changed bytes already read')
            s.data = data
        return self.stream()

    def stream(self):
        return b''.join(bytes(s.data) for s in self.held)

    def locate(self, offset):
        """The (dev, ino) of the held segment global `offset` falls in, and the offset within it."""
        base = 0
        for s in self.held:
            if offset < base + len(s.data):
                return s.id, offset - base
            base += len(s.data)
        return (self.held[-1].id, offset - base + len(self.held[-1].data)) if self.held else (None, offset)

    def lines(self):
        """[(global offset, line bytes without its newline)] of the complete lines of the stream."""
        data, out, at = self.stream(), [], 0
        while (end := data.find(b'\n', at)) >= 0:
            out.append((at, data[at:end]))
            at = end + 1
        return out

    def summary(self):
        return {'log_segment_bytes': self.limit, 'log_segments': self.count, 'attach': self.attach_listing,
                'attach_retries': self.attach_retries, 'rotations': self.rotations,
                'segments': [{'order': i, 'name_when_held': s.name, 'dev': s.dev, 'ino': s.ino,
                              'bytes': len(s.data), 'deleted_while_held': os.fstat(s.fd).st_nlink == 0}
                             for i, s in enumerate(self.held)],
                'total_bytes': sum(len(s.data) for s in self.held)}

    def close(self):
        """Every descriptor this reader holds, owned and pending (the clone's descriptors duty)."""
        for s in [*self.held, *self.pending.values()]:
            os.close(s.fd)
        self.held = []
        self.pending = {}


def subsequence(seq, order) -> bool:
    """`seq` appears in `order` in the same relative order."""
    it = iter(order)
    return all(any(x == y for y in it) for x in seq)


@dataclass
class Record:
    offset: int
    kind: str
    identity: tuple
    generation: int
    indexed_through: int
    target_watermark: int
    index_ready: bool
    segment: tuple = None
    segment_offset: int = 0


def records(lines, locate=None):
    """(backfill records, torn fragments) of complete lines [(global offset, bytes)]. A record matches the grammar to
    the end of its line; a line whose valid record starts after its beginning keeps that record and the bytes before
    it as a torn fragment; a line with `ui.backfill.` and no valid record suffix is torn as a whole. `locate` maps a
    global offset to (segment (dev, ino), offset in it)."""
    found, torn = [], []
    for offset, line in lines:
        if MARK not in line:
            continue
        start = -1
        at = line.find(MARK)
        while at >= 0:
            if GRAMMAR.fullmatch(line, at):
                start = at
                break
            at = line.find(MARK, at + 1)
        if start < 0:
            torn.append({'offset': offset, 'bytes': len(line), 'whole_line': True})
            continue
        if start > 0:
            torn.append({'offset': offset, 'bytes': start, 'whole_line': False})
        m = GRAMMAR.fullmatch(line, start)
        segment, within = locate(offset + start) if locate else (None, offset + start)
        found.append(Record(offset + start, m[1].decode(), (int(m[2]), m[3].decode(), m[4].decode()),
                            int(m[5]), int(m[6]), int(m[7]), m[8] == b'true', segment, within))
    return found, torn


def attribute(found, torn, identities, kills):
    """Codes of the ownership and order rules. `identities`: the (host_pid, host_start_time, boot_id) records of every
    host of the clone, in start order; `kills`: [(killed identity, restarted identity)]."""
    kills, torn = list(kills), list(torn)  # each is read twice below (FLAKE22-R-102)
    bad = []
    known = set(identities)
    for r in found:
        if r.identity not in known:
            bad.append(('BACKFILL_LOG_UNATTRIBUTED', f'record at {r.offset} of unknown host {r.identity}'))
    per = {i: [r for r in found if r.identity == i] for i in identities}
    for i, rs in per.items():
        begins = [r for r in rs if r.kind == 'begin']
        if len(begins) != 1:
            bad.append(('BACKFILL_LOG_ORDER', f'host {i} has {len(begins)} begin records'))
        elif any(r.offset < begins[0].offset for r in rs if r.kind == 'progress'):
            bad.append(('BACKFILL_LOG_ORDER', f'host {i} has progress before its begin'))
    allowed = kill_boundaries(found, identities, kills)
    for (killed, restarted), (last, _first) in zip(kills, allowed):
        begin = min((r.offset for r in per.get(restarted, []) if r.kind == 'begin'), default=None)
        if last is not None and begin is not None and not last < begin:
            bad.append(('BACKFILL_LOG_ORDER', f'killed host {killed} wrote at {last} after the restarted begin {begin}'))
    for t, at in zip(torn, place_torn(torn, allowed)):
        if at is None:
            bad.append(('BACKFILL_LOG_UNATTRIBUTED', f'torn line at {t["offset"]} outside a kill boundary'))
    return bad


def kill_boundaries(found, identities, kills):
    """[(last, first)] per kill (killed, restarted) of `attribute`: the global offset of the killed identity's last
    record and of the restarted identity's first record (None where it has none; an identity outside `identities` has
    none). A torn fragment at `offset` belongs to that kill boundary when last < offset <= first."""
    known = set(identities)

    def offsets(ident):
        return [r.offset for r in found if r.identity == ident] if ident in known else []
    return [(max(offsets(killed), default=None), min(offsets(restarted), default=None)) for killed, restarted in kills]


def place_torn(torn, boundaries):
    """Per torn fragment, the index of the kill boundary `attribute` accepts it in (the first one not used yet that
    holds its offset; each boundary accepts at most one), else None."""
    used = [False] * len(boundaries)
    placed = []
    for t in torn:
        at = None
        for n, (last, first) in enumerate(boundaries):
            if not used[n] and last is not None and first is not None and last < t['offset'] <= first:
                used[n] = True
                at = n
                break
        placed.append(at)
    return placed


def checkpoint(found, killed, restarted, p_seen):
    """The resume criteria (M4T03R-306): (codes, values). P_last is the killed host's last progress in the reread."""
    bad, values = [], {'P_seen': p_seen}
    progress = [r for r in found if r.identity == killed and r.kind == 'progress']
    begins = [r for r in found if r.identity == restarted and r.kind == 'begin']
    if not progress or not begins:
        return [('BACKFILL_LOG_ORDER', 'no killed progress or no restarted begin')], values
    last, begin = progress[-1], begins[0]
    values.update(g_kill=last.generation, P_last=last.indexed_through, g_r=begin.generation,
                  T_r=begin.indexed_through, h_r=begin.target_watermark, ready_r=begin.index_ready,
                  unobserved=begin.indexed_through - last.indexed_through)
    if begin.index_ready:
        bad.append(('BACKFILL_KILL_MISSED', 'the restarted host found the index ready'))
    if last.indexed_through < p_seen:
        bad.append(('BACKFILL_CHECKPOINT', f'P_last {last.indexed_through} < P_seen {p_seen}'))
    if begin.generation != last.generation:
        bad.append(('BACKFILL_CHECKPOINT', f'restarted generation {begin.generation} != killed {last.generation}'))
    if not begin.indexed_through >= last.indexed_through > 0:
        bad.append(('BACKFILL_CHECKPOINT', f'T_r {begin.indexed_through} does not resume from P_last {last.indexed_through}'))
    if not begin.indexed_through < begin.target_watermark:
        bad.append(('BACKFILL_KILL_MISSED', f'T_r {begin.indexed_through} reached h_r {begin.target_watermark}'))
    return bad, values
