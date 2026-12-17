"""Record-only T05 clauses on a replayed S2-B model and independently bound inputs.

These functions do not certify replay or plan provenance, render a screen, or publish
release rows. The scenario must confirm each expected predicate by a complete frame
and check_chain before the replay model can contain its Sample.
"""
from contextlib import contextmanager, ExitStack
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import time
from urllib.parse import unquote

from judge import p95
import tui_judge
import tui_path

KINDS = ('message', 'task', 'tool', 'diff', 'test', 'evidence', 'decision', 'handoff')
DEBUG = ('t05::test_012_01_parametric_block_producer_markers_and_frame_bounds',
         't05::test_012_01_eight_kinds_product_pty_retained_bounds_and_draft',
         't05::test_012_01_t05_driver_captures_replays_and_restores_socket')
SHA = re.compile('[0-9a-f]{64}')


def _result(reason=None, **facts):
    return dict(mode='component', gate=False, status='FAIL' if reason else 'PASS', reason=reason, **facts)


def first_screens(model, plan):
    """Bind only openings to the per-kind plan. Every input, even navigation, must survive confirmation."""
    if not tui_path.sealed(model) or model.invalid or model.attach is None:
        return _result('OBSERVATION_INVALID')
    sent = [i for _, ids in model.sent for i in ids]
    confirmed = [s for _, samples in model.samples for s in samples]
    return _openings(sent, confirmed, plan)


def _openings(sent, confirmed, plan):
    if sent != [s.id for s in confirmed] or len(sent) != len(set(sent)):
        return _result('SAMPLE_LOST', sample_lost=len(set(sent) - {s.id for s in confirmed}))
    opened = [s for s in confirmed if s.expected.startswith('t05-first/')]
    if not isinstance(plan, (tuple, list)) or len(opened) != len(plan):
        return _result('OPENING_PLAN')
    timings = {k: [] for k in KINDS}
    targets = {}
    for sample, entry in zip(opened, plan):
        if not isinstance(entry, dict) or entry.get('kind') not in KINDS or entry.get('id') != sample.id:
            return _result('OPENING_ID')
        kind = entry['kind']
        ordinal = len(timings[kind]) + 1
        block, sha = entry.get('block_id'), entry.get('sha256')
        if (not isinstance(block, str) or not block or not isinstance(sha, str) or not SHA.fullmatch(sha)
                or type(entry.get('ordinal')) is not int or entry['ordinal'] != ordinal
                or targets.setdefault(kind, (block, sha)) != (block, sha)
                or sample.expected != f't05-first/{kind}/{ordinal}/{sha}/{block}'
                or sample.input != ('double_click' if ordinal == 1 else 'enter')):
            return _result('OPENING_TARGET')
        if (any(type(t) is not int for t in (sample.visible, sample.start, sample.read))
                or not 0 <= sample.start <= sample.read <= sample.visible):
            return _result('FRAME_CLOCK')
        timings[kind].append(sample.visible - sample.start)
    if any(len(ts) < 100 for ts in timings.values()) or len({b for b, _ in targets.values()}) != len(KINDS):
        return _result('SAMPLE_COUNT')
    stats = {k: dict(n=len(ts), p95_ns=p95(ts)) for k, ts in timings.items()}
    slow = [k for k, row in stats.items() if row['p95_ns'] > 500_000_000]
    return _result('FIRST_SCREEN_P95' if slow else None, kinds=stats, slow=slow, sample_lost=0)


@contextmanager
def _open_at(parent, name, flags):
    fd = os.open(name, flags | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=parent)
    try:
        yield fd
    finally:
        os.close(fd)


@contextmanager
def _exports(project, *, allow_missing=False):
    """Walk from / through every component without following even an intermediate link."""
    project = Path(project)
    if not project.is_absolute() or '..' in project.parts:
        raise ValueError('expected an absolute project path')
    with ExitStack() as scope:
        parent = None
        for part in (*project.parts, '.hoh'):
            parent = scope.enter_context(_open_at(parent, part, os.O_RDONLY | os.O_DIRECTORY))
        try:
            directory = scope.enter_context(_open_at(parent, 'exports', os.O_RDONLY | os.O_DIRECTORY))
        except FileNotFoundError:
            if not allow_missing:
                raise
            directory = None
        yield directory


def _names(records):
    if set(records) != set(KINDS):
        raise ValueError('missing or unexpected kind')
    names = {}
    for kind, record in records.items():
        digest = record['sha256']
        if not isinstance(digest, str) or not SHA.fullmatch(digest):
            raise ValueError('bad expected digest')
        names[kind] = digest + '.txt'
    if len(set(names.values())) != len(KINDS):
        raise ValueError('reused expected body')
    return names


@dataclass(frozen=True)
class BeforeCopy:
    paths: tuple[tuple[str, Path], ...]
    at: int


def before_copy(project: Path, records: dict) -> BeforeCopy:
    """Call before sending any copy key. Refuse existing files, including dangling symlinks."""
    names = _names(records)
    with _exports(project, allow_missing=True) as directory:
        if directory is not None:
            for name in names.values():
                try:
                    os.stat(name, dir_fd=directory, follow_symlinks=False)
                except FileNotFoundError:
                    continue
                raise ValueError('preexisting export')
    paths = tuple((k, project / '.hoh/exports' / name) for k, name in names.items())
    return BeforeCopy(paths, time.monotonic_ns())


def _copied(directory, name, raw):
    with _open_at(directory, name, os.O_RDONLY | os.O_NONBLOCK) as fd:
        start = os.fstat(fd)
        if not stat.S_ISREG(start.st_mode) or start.st_nlink != 1 or start.st_size != len(raw):
            return False
        for offset in range(0, len(raw), 262144):
            chunk = raw[offset:offset + 262144]
            if os.pread(fd, len(chunk), offset) != chunk:
                return False
        end = os.stat(name, dir_fd=directory, follow_symlinks=False)
        return os.path.samestat(start, end) and start.st_ctime_ns == end.st_ctime_ns


def _routes():
    """Match whole OpenAPI paths. A parameter consumes exactly one nonempty segment."""
    paths = json.loads((Path(__file__).resolve().parents[3] / 'contracts/openapi.json').read_bytes())['paths']
    reads, pages = [], []
    for path, operations in paths.items():
        if 'get' not in operations:
            continue
        route = re.compile('/'.join(r'[^/?#]+' if part.startswith('{') and part.endswith('}') else re.escape(part)
                                    for part in path.split('/')))
        reads.append(route)
        if any(p.get('$ref') == '#/components/parameters/Cursor' or p.get('name') == 'cursor'
               for p in operations['get'].get('parameters', [])):
            pages.append(route)
    return reads, pages


# S2-B's path has no query. Its page classes also cover non-cursor reads (Range).
_READS, _PAGES = _routes()


def _read_only(r):
    return (r.method == 'GET' and r.command is None
            and any(route.fullmatch(r.path) for route in _READS))


def _last_check(driver):
    if type(driver) is list:
        for row in reversed(driver):
            if type(row) is not dict:
                break
            if row.get('kind') == 'check' and row.get('ok') is True:
                if type(row.get('mono_ns')) is int:
                    return row['mono_ns']
                break
    raise ValueError('missing successful replay check')


def replay_check(d: Path):
    """Take the clock only from read_driver on the replay, never a live log."""
    driver, problems = tui_path.read_driver(d)
    if problems:
        raise ValueError('invalid replay')
    return driver, _last_check(driver)


def _within(attach, detach, at):
    return (type(at) is int and detach is not None and detach.exit is not None
            and attach.stable <= at < detach.exit)


def _same_driver(model, driver, last_recheck_ns):
    # C16: the producer's compact journal must be the same one read_run bound.
    # Checking the time alone would admit a different journal with the same end.
    try:
        if last_recheck_ns != _last_check(driver):
            return False
        digest = hashlib.sha256()
        for line in driver:
            digest.update(json.dumps(line, separators=(',', ':'), ensure_ascii=False).encode() + b'\n')
        return digest.hexdigest() == dict(model.source.captures).get('driver.jsonl')
    except (ValueError, TypeError, RecursionError):
        return False


def cancelled(row, run_id, command_id):
    """Check the actual Chain.submit request and acceptance, including both identities."""
    try:
        request, response = row['request'], row['response']
        return (bool(run_id and command_id) and request['kind'] == 'CancelRun'
                and request['run_id'] == response['run_id'] == run_id
                and request['command_id'] == response['command_id'] == command_id
                and row['status'] == 202 and response['status'] == 'ACCEPTED')
    except (TypeError, KeyError):
        return False


def _window(model, last_recheck_ns, route_error, driver, teardown):
    """Return a subset of the sealed requests, leaving the Model and converters intact.

    The proxy names a command by name and id only. A proxied cancellation
    additionally needs Chain.submit's request and answer, matched to the
    attach getRun and the observed id. A post-restore cancel is checked by
    the fixture itself, outside the PTY.
    """
    if (not tui_path.sealed(model) or model.invalid or model.attach is None or model.attach.head_seq is None
            or not _within(model.attach, model.detach, last_recheck_ns)
            or not _same_driver(model, driver, last_recheck_ns)
            or any(s.visible > last_recheck_ns for _, samples in model.samples for s in samples)):
        return None, 'OBSERVATION_INVALID'
    run_id = next((unquote(r.path.split('/')[-1]) for r in model.requests if r.kind == 'run'
                   and model.attach.start <= r.start <= model.attach.stable and r.status == 200), None)
    reads = []
    saw_cancel = False
    for r in model.requests:
        if _read_only(r):
            if model.attach.start <= r.start <= last_recheck_ns:
                reads.append(r)
        elif (not saw_cancel and r.start > model.detach.exit and r.kind == 'command'
              and r.method == 'POST' and r.path == '/v1/commands' and r.command and r.command[0] == 'CancelRun'
              and r.status == 202 and r.head is not None and r.ended_by == 'body' and r.bytes > 0
              and cancelled(teardown, run_id, r.command[1])):
            saw_cancel = True
        else:
            return None, route_error
    if not reads:
        return None, 'OBSERVATION_INVALID'
    return tuple(reads), None


@dataclass(frozen=True)
class Barrier:
    """Pre-release and final watermarks, plus the designated attempt from the preparation record."""
    first: int
    last: int
    run_id: str
    attempt_id: str

    def _matches_window(self, run_id, events):
        # The caller supplies both watermarks independently of the observed events.
        # Never sort, filter out an intervening event, or infer the sender from row one.
        if (type(self.first) is not int or self.first < 0 or type(self.last) is not int
                or self.last != self.first + len(KINDS) or self.run_id != run_id
                or not isinstance(self.attempt_id, str) or not self.attempt_id.strip()):
            return False
        blocks = set()
        for event in events:
            seq = event.get('seq')
            if type(seq) is not int:
                return False
            if seq <= self.first:
                if blocks:
                    return False
                continue
            if seq > self.last:
                if len(blocks) != len(KINDS):
                    return False
                continue
            n = len(blocks) + 1
            payload = event.get('payload')
            if (seq != self.first + n or event['kind'] != 'public.message'
                    or event.get('attempt_id') != self.attempt_id or not isinstance(payload, dict)
                    or payload.get('attempt_id') != self.attempt_id
                    or payload.get('text') != f't05 appended block {n}'):
                return False
            block = payload.get('block_id')
            if not isinstance(block, str) or not block.strip() or block in blocks:
                return False
            blocks.add(block)
        return len(blocks) == len(KINDS)


def copy_and_commands(model, project, records, receipts, before, *, run_id, candidate_id, events,
                      last_recheck_ns, driver, teardown=None, barrier=None):
    checked = _export_and_commands(model, project, records, receipts, before, run_id=run_id,
                                   candidate_id=candidate_id, events=events, last_recheck_ns=last_recheck_ns,
                                   driver=driver, teardown=teardown, barrier=barrier)
    if checked['status'] != 'PASS':
        return checked
    # Require a confirmed frame of this very block for each receipt. A
    # navigation sample or a status remembered from another block cannot pay.
    copies = [s for _, samples in model.samples for s in samples
              if s.input == 'copy' or s.expected.startswith('t05-copy/')]
    if len(copies) != len(KINDS):
        return _result('COPY_FRAME')
    for kind, sample in zip(KINDS, copies):
        rec = records[kind]
        expected = f"t05-copy/{kind}/{rec['bytes']}/{rec['sha256']}/{rec['block_id']}"
        if sample.input != 'copy' or sample.expected != expected:
            return _result('COPY_FRAME', kind=kind)
    if type(before.at) is not int or before.at < 0 or before.at >= copies[0].start:
        return _result('COPY_START')
    return checked


def _export_and_commands(model, project, records, receipts, before, *, run_id, candidate_id, events,
                         last_recheck_ns, driver, teardown=None, barrier=None):
    """Byte and command subclause, also exercised by the writer-only DR5 fixture."""
    _, reason = _window(model, last_recheck_ns, 'COMMAND_ATTEMPT', driver, teardown)
    if reason:
        return _result(reason)
    if not isinstance(events, (list, tuple)) or any(
            not isinstance(e, dict) or e.get('run_id') != run_id
            or e.get('kind') not in ('public.message', 'public.activity', 'public.diagnostic') for e in events):
        return _result('UNEXPECTED_EVENT')
    if barrier is not None and (type(barrier) is not Barrier or not barrier._matches_window(run_id, events)):
        return _result('UNEXPECTED_EVENT')
    try:
        names = _names(records)
        if type(before) is not BeforeCopy or len(before.paths) != len(KINDS):
            return _result('COPY_SET')
        paths = dict(before.paths)
        if not run_id or not candidate_id or set(receipts) != set(KINDS) or set(paths) != set(KINDS):
            return _result('COPY_SET')
        if (records['test']['evidence_id'] != records['evidence']['evidence_id']
                or records['test']['artifact_id'] == records['evidence']['artifact_id']
                or len({r['block_id'] for r in records.values()}) != len(KINDS)):
            return _result('COPY_SOURCE')
        with _exports(project) as directory:
            for kind, name in names.items():
                rec, receipt = records[kind], receipts[kind]
                path = project / '.hoh/exports' / name
                fields = ['kind', 'block_id', 'seq', 'run_id', 'candidate_id', 'sha256', 'bytes']
                if kind in ('test', 'evidence'):
                    fields += ['artifact_id', 'evidence_id']
                if (type(rec['seq']) is not int or rec['seq'] < 1 or type(rec['bytes']) is not int
                        or paths[kind] != path or receipt['path'] != str(path) or rec['kind'] != kind
                        or rec['run_id'] != run_id or rec['candidate_id'] != candidate_id
                        or any(not rec[f] or type(rec[f]) is not type(receipt[f]) or rec[f] != receipt[f]
                               for f in fields)):
                    return _result('COPY_IDENTITY', kind=kind)
                raw = rec['raw']
                if (not isinstance(raw, bytes) or not raw or len(raw) != rec['bytes']
                        or hashlib.sha256(raw).hexdigest() != rec['sha256']):
                    return _result('EXPECTED_RECORD', kind=kind)
                raw.decode('utf-8')
                if not _copied(directory, name, raw):
                    return _result('COPY_MISMATCH', kind=kind)
    except (KeyError, TypeError, ValueError, OSError):
        return _result('COPY_INVALID')
    return _result(copies=len(names), commands=0)


def _owners_ok(samples):
    # owner_sample: transcript + blocks, including reservations, reader and page slots.
    budgets = {0: 1000, 1: 4 << 20, 2: 8 << 20, 3: 1000, 25: 1000, 29: 4 << 20,
               30: 4 << 20, 31: 2, 53: 64, 55: 2}
    last = [0] * 88
    if not isinstance(samples, (list, tuple)):
        return False
    for sample in samples:
        if not isinstance(sample, dict):
            return False
        for field, n in [('resident', 88), ('peak', 88), ('paint', 6)]:
            values = sample.get(field)
            if not isinstance(values, list) or len(values) != n or any(type(v) is not int or v < 0 for v in values):
                return False
        row, peak, paint = sample['resident'], sample['peak'], sample['paint']
        if (any(p < max(r, high) for p, r, high in zip(peak, row, last))
                or any(peak[i] > limit for i, limit in budgets.items())
                or paint[0] > 2 * paint[5] or paint[3] > 512 << 10):
            return False
        last = peak
    return last[0] > 0 and last[1] > 0


def pages_and_debug(model, debug, owners, *, tool_artifacts, last_recheck_ns, driver, teardown=None):
    """Reapply S2-B's Range, length, descriptor and attach bounds, then include other read pages."""
    window, reason = _window(model, last_recheck_ns, 'UNEXPECTED_ROUTE', driver, teardown)
    if reason:
        return _result(reason)
    facts = tui_path.cache_facts(model)
    if facts['invalid'] or len(facts['requests']) != len(model.requests):
        return _result('OBSERVATION_INVALID')
    # C15: slice only the public conversion. Keep its attach and SSE facts.
    allowed = set(window)
    pages = [fact for r, fact in zip(model.requests, facts['requests']) if r in allowed]
    cache = tui_judge.cache_clause(dict(facts, requests=pages))
    if cache.get('status') != 'PASS':
        return _result(cache.get('reason') or 'CACHE_INVALID')
    if not isinstance(tool_artifacts, (list, tuple)) or not tool_artifacts:
        return _result('TOOL_UNOBSERVED')
    tool_seen = False
    edges = []
    for r in window:
        if r.kind not in tui_judge.PAGE_KINDS and not any(route.fullmatch(r.path) for route in _PAGES):
            continue
        if r.kind == 'body':
            if r.status != 206 or not r.bytes or r.bytes > r.range[1] - r.range[0] + 1:
                return _result('BODY_RESPONSE')
            if unquote(r.path.split('/')[-1]) in tool_artifacts and r.ended_by == 'body':
                tool_seen = True
        elif r.status != 200:
            return _result('PAGE_RESPONSE')
        # Start before end on ties. Header, close and kill never retire an unfinished page.
        edges.append((r.start, 0, 1))
        if r.ended_by == 'body':
            edges.append((r.end, 1, -1))
    count = peak = 0
    for _, _, step in sorted(edges):
        count += step
        peak = max(count, peak)
    if peak > tui_judge.MAX_IN_FLIGHT_PAGES:
        return _result('CACHE_IN_FLIGHT', peak=peak)
    if not tool_seen:
        return _result('TOOL_UNOBSERVED')
    if not isinstance(debug, (list, tuple)) or any(not isinstance(r, dict) for r in debug):
        return _result('DEBUG_ROWS')
    for name in DEBUG:
        rows = [r for r in debug if r.get('name') == name]
        if len(rows) != 1 or rows[0].get('status') != 'PASS' or rows[0].get('test_id') != 'TEST-012-01':
            return _result('DEBUG_ROWS', name=name)
    if not _owners_ok(owners):
        return _result('DEBUG_OWNERS')
    return _result(peak=peak, debug_rows=len(DEBUG), paints=len(owners))


def release(model, expectations):
    """Map §3's expected openings to the closed driver input stream."""
    sent = [s for _, samples in model.samples for s in samples if s.expected.startswith('t05-first/')]
    targets = [dict(kind=b['kind'], block_id=b['block_id'], sha256=b['sha256'], ordinal=n)
               for b in expectations['blocks'] for n in range(1, expectations['openings'] + 1)]
    return first_screens(model, [dict(row, id=s.id) for row, s in zip(targets, sent)])
