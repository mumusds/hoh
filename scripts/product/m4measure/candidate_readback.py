"""Candidate-side readback outside the helper (ADR-042 decisions 1 and 3, lead ruling M4T03R-706, Q-helper-freeze).

The helper of the fixture identity set only reads generically: `m4-sqlite select --immutable|--readonly <db> <sql>`
returns the rows of one read-only statement. Every query and digest of the candidate side is here, outside the
identity set, so changing it never invalidates a prepared fixture.

- `fixture_fields`: the fields of the helper's `readback --fixture`, recomputed from rows with the same definitions,
  restricted to the authoritative rows of the fixture (events and their references with seq <= the fixture's largest
  seq). On an un-upgraded copy they must equal the manifest's readback (`m4_candidate_readback_matches_fixture_readback`);
  if the two implementations ever disagree the comparison is unequal and FAILs (closed direction).
- `invariants`: an upgraded clone against the manifest readback: the authoritative fields equal, the upgrade's own
  events listed by kind apart from them, and no Attempt dispatched by the candidate (`FIXTURE_NOT_QUIESCENT`). The
  outbox and the receipts are compared row by row against the clone's own snapshot (`outbox_before`, lead decision
  D-R23-1): every row unchanged in every column, except the fixture's PENDING runtime notices, which the candidate's
  runner must settle (ACKED, only their delivery columns changed) and which are listed apart.
- `index_digest`: the UI index tables' rows at one H (seq <= H where a table has a seq column), per table and overall,
  with the no-omission and no-duplicate counts of `ui_event_index`.
- `attempt_registrations` (R2, decision 1 identity readback): every committed `attempt.tracking` event of a measured
  project, the Attempt and the cgroup the host registered.

Nothing here opens the database itself, and no system sqlite3 is used: every row comes through `select`.
"""
from __future__ import annotations
import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

import deadline
import owned
from deadline import Deadline

# The readback fields that are a reading of the file, not of authoritative rows: compared only on an un-upgraded
# copy. `journal_mode_immutable` is recorded, never judged (CR042-402).
FILE_FIELDS = ('header', 'user_version', 'schema', 'tables', 'events_sequence')
NOT_JUDGED = ('journal_mode_immutable',)
# State tables an upgrade must leave as they are; the Attempt tables also prove no dispatch.
STATE_COUNTS = {
    'runs_by_state': "SELECT state, count(*) FROM runs GROUP BY state ORDER BY state",
    'tasks_by_role_state': "SELECT role, state, count(*) FROM tasks GROUP BY role, state ORDER BY role, state",
    'tasks_by_run_state': "SELECT r.state, t.state, count(*) FROM tasks t JOIN runs r ON r.run_id = t.run_id "
                          "GROUP BY 1, 2 ORDER BY 1, 2",
    'attempts_by_state': "SELECT state, count(*) FROM attempts GROUP BY state ORDER BY state",
    'effects_by_state': "SELECT state, count(*) FROM effects GROUP BY state ORDER BY state",
    'candidates_by_state': "SELECT state, count(*) FROM candidates GROUP BY state ORDER BY state",
    'reports_by_role_status_state': "SELECT role, status, state, count(*) FROM independent_reports "
                                    "GROUP BY role, status, state ORDER BY role, status, state",
    'artifacts_by_bytes': "SELECT bytes, count(*) FROM artifacts GROUP BY bytes ORDER BY bytes",
}
ATTEMPT_TRACKING = "SELECT seq, run_id, payload_json FROM events WHERE kind = 'attempt.tracking' ORDER BY seq"
# The outbox row by row (contracts/sql/001_initial.sql) with its event's kind, and the receipts (lead decision
# D-R23-1). Only the delivery columns of a settled runtime notice may differ after the upgrade.
OUTBOX_COLUMNS = ('message_id', 'event_seq', 'run_id', 'recipient_role', 'role_epoch', 'payload_json', 'state',
                  'attempt_count', 'next_retry_at', 'last_error')
DELIVERY_COLUMNS = ('state', 'attempt_count', 'next_retry_at', 'last_error')
OUTBOX_ROWS = ('SELECT ' + ', '.join(f'o.{c}' for c in OUTBOX_COLUMNS) + ", coalesce(e.kind, 'no-event') AS kind "
               'FROM outbox o LEFT JOIN events e ON e.seq = o.event_seq ORDER BY o.message_id')
RECEIPT_ROWS = 'SELECT consumer, message_id, applied_at, result_json FROM receipts ORDER BY consumer, message_id'
# Compared row by row against the clone's own snapshot, which is checked against these counts before the first start.
PER_ROW = ('outbox_by_kind_recipient_state',)
NOTICE_UNSETTLED = 'BACKFILL_NOTICE_UNSETTLED'
# Event kinds that mean the candidate dispatched or ran an Attempt.
DISPATCH_KINDS = ('schedule.round', 'attempt.created', 'attempt.moved', 'candidate_ready', 'verification.attempt_started')
# M4-T10 S1 (AC-064-01 "新增控制/reconcile事件单列", lead ruling Q1 A): the rows of the control Runs the release probe
# started on the normal clone, by their exact recorded ids, are counted apart from the fixture's state counts. Only the
# tables a Run's own rows live in: attempts and effects are never excluded, so an Attempt of a control Run still fails
# quiescence. With no control Run every statement and every output is the one before S1. Each statement leaves out the
# rows `outside(<its column>, ids)` keeps (rule N of DC-T10S1-CTLOBJ: a NULL run_id row is kept).
CONTROL_STATE_COUNTS = {
    'runs_by_state': ("SELECT state, count(*) FROM runs WHERE {kept} GROUP BY state ORDER BY state", 'run_id'),
    'tasks_by_role_state': ("SELECT role, state, count(*) FROM tasks WHERE {kept} "
                            "GROUP BY role, state ORDER BY role, state", 'run_id'),
    'tasks_by_run_state': ("SELECT r.state, t.state, count(*) FROM tasks t JOIN runs r ON r.run_id = t.run_id "
                           "WHERE {kept} GROUP BY 1, 2 ORDER BY 1, 2", 't.run_id'),
    'candidates_by_state': ("SELECT state, count(*) FROM candidates WHERE {kept} GROUP BY state ORDER BY state",
                            'run_id'),
    'reports_by_role_status_state': ("SELECT role, status, state, count(*) FROM independent_reports WHERE {kept} "
                                     "GROUP BY role, status, state ORDER BY role, status, state", 'run_id'),
}
CONTROL_TABLES = ('runs', 'tasks', 'candidates', 'independent_reports', 'iterations', 'commands', 'outbox')
# M4-T10 S1 fix3 (DC-T10S1-CTLOBJ rule O): the objects a control Run's own new events name, by the product's fields
# only (never by size, type or path). Kind -> (the field naming an artifacts row by its id, the field naming the object
# by its sha256), as the product's own root resolver reads them (crates/hoh-core/src/persistence/object_lifecycle/
# roots.rs, its `team.binding_*` and `resource.pinned` arms). Writers: a staffing judgment registers its evidence
# object (staffing.rs `register`, the artifacts row `<sha256>:<path>` and, through runner.rs `register`, its
# ui_object_metadata row) in the transaction of the event naming it (staffing.rs `probe`: probe_artifact_id,
# probe_sha256); a resource pin names the bundle it put (resources.rs `events`: bundle_sha256; no artifacts row).
CONTROL_OBJECT_FIELDS = {
    'resource.pinned': (None, 'bundle_sha256'),
    'team.binding_blocked': ('probe_artifact_id', 'probe_sha256'),
    'team.binding_change_pending': ('probe_artifact_id', 'probe_sha256'),
    'team.binding_fallback': ('probe_artifact_id', 'probe_sha256'),
}
CONTROL_ARTIFACTS_BY_BYTES = "SELECT bytes, count(*) FROM artifacts WHERE {kept} GROUP BY bytes ORDER BY bytes"
SHA256_HEX = re.compile('[0-9a-f]{64}')


class ReadbackError(Exception):
    pass


# A helper call outside any budget is bounded only by the measurement's own scope (RuntimeMaxSec <= 3600, decision 4).
HELPER_S = 3600.0
ROWS_S = 600.0           # one row-by-row read of a table (rows_of): a clone's budget clamps it further
REGISTRATIONS_S = 60.0   # the identity readback's attempt.tracking rows (decision 1)
_BUDGET = [None]   # the caller's budget (a Deadline: a backfill clone's deadline), else None


@contextlib.contextmanager
def budget(end):
    """Pattern a (M4T03R23-100): every helper call inside is clamped to what is left of `end` (a Deadline or its
    CLOCK_MONOTONIC end), and one that would start after it, or does not answer by it, is a ReadbackError."""
    previous, _BUDGET[0] = _BUDGET[0], end if isinstance(end, Deadline) or end is None else Deadline(end)
    try:
        yield
    finally:
        _BUDGET[0] = previous


def budget_end():
    return None if _BUDGET[0] is None else _BUDGET[0].end


def run_helper(argv, timeout=HELPER_S, stdin=None):
    """One helper call (owned.run, text output, `stdin` its input) within `timeout` s and the current budget (the tighter).
    DC-R23b item 1 (M4T03R23-303): its answer counts only if it completed by that bound, checked after the call returned."""
    bound = Deadline.after(timeout).earliest(_BUDGET[0])
    if bound.expired():
        raise ReadbackError(f'the budget ended before {argv[1:2]}')
    try:
        got = bound.call(lambda: owned.run([str(a) for a in argv], input=stdin, capture_output=True,
                                           text=True, timeout=bound.remaining()), success=lambda _result: True)
    except subprocess.TimeoutExpired:
        raise ReadbackError(f'{argv[1:2]} did not answer within its bound') from None
    if not got.ok:
        raise ReadbackError(f'{argv[1:2]} answered {round(got.late, 3)} s after its bound')
    return got.value


def select(helper, db, sql, mode='--immutable', columns=False, timeout=HELPER_S):
    """The rows (lists) of one read-only statement through `m4-sqlite select`; (columns, rows) when `columns`."""
    result = run_helper([helper, 'select', mode, db, sql], timeout)
    if result.returncode != 0:
        raise ReadbackError(f'm4-sqlite select failed ({result.returncode}): {result.stderr.strip()[-500:]} [{sql}]')
    try:
        out = json.loads(result.stdout)
        return (out['columns'], out['rows']) if columns else out['rows']
    except (ValueError, KeyError, TypeError) as exc:
        raise ReadbackError(f'm4-sqlite select: unexpected output ({exc}) [{sql}]') from None


def rows_of(helper, db, sql, mode):
    """The rows of one read-only statement as dicts by column name."""
    names, found = select(helper, db, sql, mode, columns=True, timeout=ROWS_S)
    return [dict(zip(names, r)) for r in found]


def counts(rows):
    """The helper's `json_counts`: the last column is the count, the others joined by '/' are the key."""
    return {'/'.join(str(v) for v in r[:-1]): r[-1] for r in rows}


def sha256_hex(data):
    return hashlib.sha256(data).hexdigest()


def header(db):
    with open(db, 'rb') as f:
        head = f.read(100)
    return {'write_version': head[18], 'read_version': head[19]}, int.from_bytes(head[60:64], 'big')


def object_files(objects):
    """(relative path, bytes, sha256) of every regular file under `objects`, sorted; anything else is an error."""
    out = []
    for dirpath, dirnames, filenames in os.walk(objects):
        for name in dirnames:
            if os.path.islink(os.path.join(dirpath, name)):
                raise ReadbackError(f'{os.path.join(dirpath, name)}: not a regular file')
        for name in filenames:
            path = Path(dirpath) / name
            if path.is_symlink() or not path.is_file():
                raise ReadbackError(f'{path}: not a regular file')
            data = path.read_bytes()
            out.append((str(path.relative_to(objects)), len(data), sha256_hex(data)))
    return sorted(out)


def sql_ids(ids):
    """The exact ids as one SQL list of string literals (each quote doubled)."""
    if not ids or any(not isinstance(i, str) or not i for i in ids):
        raise ValueError('control run ids must be non-empty strings')
    return ', '.join("'" + i.replace("'", "''") + "'" for i in sorted(ids))


def outside(column, ids):
    """The rows whose `column` is none of `ids` (an SQL list, `sql_ids`), a NULL one kept: `column NOT IN (...)` alone
    is NULL for a NULL value and would drop the row (rule N of DC-T10S1-CTLOBJ; the fixture's seq 1 has no Run)."""
    return f'({column} IS NULL OR {column} NOT IN ({ids}))'


def control_objects(helper, db, m, control_runs, mode, objects=None):
    """The objects the control Runs' own new events name (rule O of DC-T10S1-CTLOBJ): events with seq > `m` whose
    run_id is one of `control_runs`, read by CONTROL_OBJECT_FIELDS only. (listed, mismatches): one entry per object,
    {artifact_id, sha256, bytes, seq, kind, field, named_by}, its first naming event's seq, kind and field and the seqs
    of every event naming it, ordered by that first seq; an artifacts row by its id (sha256 and bytes its row's), a
    hash-only object (artifact_id None) by its sha256 (bytes its file's under `objects`, None when there is none or no
    `objects`). An id named with no artifacts row, or a row whose sha256 is not the one its naming event carries, is a
    BACKFILL_INVARIANT mismatch (`control.objects.<id>`); the unresolved id is not listed."""
    ids = sql_ids(control_runs)
    kinds = sql_ids(CONTROL_OBJECT_FIELDS)
    q = lambda sql: select(helper, db, sql, mode)
    named, claims = {}, []
    for seq, kind, raw in q(f'SELECT seq, kind, payload_json FROM events WHERE seq > {int(m)} AND run_id IN ({ids}) '
                            f'AND kind IN ({kinds}) ORDER BY seq'):
        try:
            payload = json.loads(raw)
        except (TypeError, ValueError):
            payload = None
        if not isinstance(payload, dict):
            continue
        by_id, by_sha = CONTROL_OBJECT_FIELDS[kind]
        artifact, sha = payload.get(by_id) if by_id else None, payload.get(by_sha)
        if isinstance(artifact, str) and artifact:
            key, field = ('artifact', artifact), by_id
            # probe_sha256 must equal the artifacts row (docs/m4-fixture-verification.md). Missing or null is not
            # that sha256: still claim it, so the mismatch is control.objects.<id> (T10S1-R-503).
            if by_sha:
                claims.append((artifact, sha, seq))
        elif isinstance(sha, str) and sha:
            key, field = ('sha256', sha), by_sha
        else:
            continue
        entry = named.setdefault(key, {'artifact_id': artifact if key[0] == 'artifact' else None,
                                       'sha256': sha if key[0] == 'sha256' else None, 'bytes': None, 'seq': seq,
                                       'kind': kind, 'field': field, 'named_by': []})
        entry['named_by'].append(seq)
    artifacts = sorted(k[1] for k in named if k[0] == 'artifact')
    rows = {a: (s, b) for a, s, b in q(f'SELECT artifact_id, sha256, bytes FROM artifacts WHERE artifact_id IN '
                                       f'({sql_ids(artifacts)})')} if artifacts else {}
    bad = []
    for key in sorted(named):
        entry = named[key]
        if key[0] == 'artifact':
            if key[1] not in rows:
                bad.append({'code': 'BACKFILL_INVARIANT', 'field': f'control.objects.{key[1]}',
                            'expected': {'artifacts_row': True, 'named_by': entry['named_by']}, 'actual': None})
                del named[key]
                continue
            entry['sha256'], entry['bytes'] = rows[key[1]]
        elif objects is not None and SHA256_HEX.fullmatch(key[1]):
            path = Path(objects) / 'sha256' / key[1][:2] / key[1]
            if path.is_file() and not path.is_symlink():
                entry['bytes'] = path.stat().st_size
    for artifact, sha, seq in claims:
        if artifact in rows and rows[artifact][0] != sha:
            bad.append({'code': 'BACKFILL_INVARIANT', 'field': f'control.objects.{artifact}',
                        'expected': {'seq': seq, 'sha256': sha}, 'actual': rows[artifact][0]})
    listed = sorted(named.values(), key=lambda e: (e['seq'], e['artifact_id'] or '', e['sha256'] or ''))
    return listed, bad


def fixture_fields(helper, db, objects, max_seq, ranges=None, mode='--immutable', control_runs=frozenset(),
                   control_artifacts=frozenset()):
    """The readback fields from rows, authoritative rows only (seq <= `max_seq`); the rows of `control_runs` (exact
    ids) left out of the Run-owned state counts (CONTROL_STATE_COUNTS), none when it is empty; the artifacts rows of
    `control_artifacts` (the exact ids `control_objects` lists) left out of the artifacts readback (rows, bytes,
    digest, artifacts_by_bytes, references) but not out of the object files' comparison with their rows."""
    m = int(max_seq)
    q = lambda sql: select(helper, db, sql, mode)
    ids = sql_ids(control_runs) if control_runs else None
    apart = sql_ids(control_artifacts) if control_artifacts else None
    out = {}
    out['header'], out['user_version'] = header(db)
    out['schema'] = q("SELECT type, name, tbl_name FROM sqlite_master ORDER BY type, name")
    tables = [n for t, n, _ in out['schema'] if t == 'table' and not n.startswith('sqlite_')]
    out['tables'] = {}
    for name in tables:
        quoted = name.replace('"', '""')
        where = f' WHERE seq <= {m}' if name == 'events' else ''
        out['tables'][name] = q(f'SELECT count(*) FROM "{quoted}"{where}')[0][0]
    out['max_seq'] = q(f'SELECT max(seq) FROM events WHERE seq <= {m}')[0][0]
    sequence = q("SELECT seq FROM sqlite_sequence WHERE name = 'events'")
    out['events_sequence'] = sequence[0][0] if sequence else None
    out['events_by_kind'] = counts(q(f'SELECT kind, count(*) FROM events WHERE seq <= {m} GROUP BY kind ORDER BY kind'))
    for name, sql in STATE_COUNTS.items():
        if ids and name in CONTROL_STATE_COUNTS:
            statement, column = CONTROL_STATE_COUNTS[name]
            sql = statement.format(kept=outside(column, ids))
        elif apart and name == 'artifacts_by_bytes':
            sql = CONTROL_ARTIFACTS_BY_BYTES.format(kept=outside('artifact_id', apart))
        out[name] = counts(q(sql))
    out['outbox_by_kind_recipient_state'] = counts(q(
        "SELECT coalesce(e.kind, 'no-event'), o.recipient_role, o.state, count(*) FROM outbox o "
        f"LEFT JOIN events e ON e.seq = o.event_seq WHERE o.event_seq <= {m} GROUP BY 1, 2, 3 ORDER BY 1, 2, 3"))
    out['specs'] = q("SELECT spec_id, sha256, revision FROM specs ORDER BY revision")
    out['spec_changes'] = q(f"SELECT seq, run_id, payload_json FROM events WHERE kind = 'spec.changed' AND seq <= {m} "
                            "ORDER BY seq")
    out['iterations'] = q(
        "WITH closes AS (SELECT run_id, seq, json_extract(payload_json, '$.iteration') AS number, "
        "json_extract(payload_json, '$.candidate_id') AS candidate, json_extract(payload_json, '$.verdict') AS verdict "
        f"FROM events WHERE kind = 'iteration.completed' AND seq <= {m}) "
        "SELECT c.run_id, c.number, c.candidate, c.verdict, "
        "coalesce(lag(c.seq) OVER (PARTITION BY c.run_id ORDER BY c.seq), "
        f"(SELECT min(p.seq) FROM events p WHERE p.run_id = c.run_id AND p.kind = 'plan.imported' AND p.seq <= {m})) "
        "AS start_seq, c.seq AS close_seq, "
        "(SELECT i.iteration_id FROM iterations i WHERE i.run_id = c.run_id AND i.number = c.number) AS iteration_id "
        "FROM closes c ORDER BY c.run_id, c.seq")
    out['iteration_rows_unclosed'] = q(
        "SELECT i.iteration_id, i.run_id, i.number FROM iterations i WHERE NOT EXISTS (SELECT 1 FROM events e "
        f"WHERE e.kind = 'iteration.completed' AND e.seq <= {m} AND e.run_id = i.run_id "
        "AND json_extract(e.payload_json, '$.iteration') = i.number) "
        + (f"AND {outside('i.run_id', ids)} " if ids else '') + "ORDER BY i.run_id, i.number")
    out['fixture_attempts'] = q(
        "WITH f AS MATERIALIZED (SELECT json_extract(payload_json, '$.attempt_id') AS attempt_id, count(*) AS rows, "
        "sum(octet_length(event_id) + octet_length(kind) + octet_length(payload_json)) AS bytes, min(seq) AS first_seq, "
        f"max(seq) AS last_seq FROM events WHERE kind = 'adapter.item' AND seq <= {m} GROUP BY 1), "
        "moved AS MATERIALIZED (SELECT json_extract(payload_json, '$.attempt_id') AS attempt_id, max(seq) AS seq "
        f"FROM events WHERE kind = 'attempt.moved' AND seq <= {m} GROUP BY 1), "
        "ready AS MATERIALIZED (SELECT json_extract(payload_json, '$.attempt_id') AS attempt_id, "
        f"json_extract(payload_json, '$.candidate_id') AS candidate FROM events WHERE kind = 'candidate_ready' AND seq <= {m}) "
        "SELECT f.attempt_id, t.role, t.run_id, a.state, f.rows, f.bytes, f.first_seq, f.last_seq, "
        "mv.seq AS ended_seq, json_extract(e.payload_json, '$.to') AS ended_to, "
        "coalesce(r.candidate_id, rd.candidate) AS candidate "
        "FROM f LEFT JOIN attempts a ON a.attempt_id = f.attempt_id LEFT JOIN tasks t ON t.task_id = a.task_id "
        "LEFT JOIN moved mv ON mv.attempt_id = f.attempt_id LEFT JOIN events e ON e.seq = mv.seq "
        "LEFT JOIN ready rd ON rd.attempt_id = f.attempt_id "
        "LEFT JOIN independent_reports r ON r.attempt_id = f.attempt_id ORDER BY f.first_seq")
    artifacts = q("SELECT artifact_id, sha256, path, bytes, mime FROM artifacts ORDER BY artifact_id")
    # Every row, a control object's too, is the one its file is compared with (rule O).
    by_path = {p: (s, b) for _a, s, p, b, _m in artifacts}
    if control_artifacts:
        artifacts = [a for a in artifacts if a[0] not in control_artifacts]
    lines = sorted(f'{a} {s} {p} {b} {mi}\n' for a, s, p, b, mi in artifacts)
    out['artifacts'] = {'rows': len(artifacts), 'bytes': sum(max(r[3], 0) for r in artifacts),
                        'digest': sha256_hex(''.join(lines).encode())}
    files = object_files(objects)
    listed, unregistered, mismatched, seen = [], [], [], set()
    for rel, size, sha in files:
        path = f'.hoh/objects/{rel}'
        listed.append(f'{path} {size} {sha}\n')
        if path in by_path:
            seen.add(path)
            if by_path[path] != (sha, size):
                mismatched.append([path, size, sha])
        else:
            unregistered.append([path, size, sha])
    out['objects'] = {'files': len(files), 'bytes': sum(f[1] for f in files),
                      'digest': sha256_hex(''.join(listed).encode()), 'unregistered': unregistered,
                      'mismatched': mismatched, 'missing': [[p] for p in sorted(by_path) if p not in seen]}
    references = q("SELECT e.seq, json_extract(e.payload_json, '$.attempt_id'), json_extract(j.value, '$.artifact_id') "
                   "FROM events e, json_each(e.payload_json, '$.items') j "
                   f"WHERE e.kind = 'attempt.artifacts' AND e.seq <= {m} ORDER BY e.seq, j.key")
    ids = {a[0] for a in artifacts}
    named = {r[2] for r in references if r[2] is not None}
    referenced, unreferenced = {}, {}
    for a in artifacts:
        side = referenced if a[0] in named else unreferenced
        side[str(a[3])] = side.get(str(a[3]), 0) + 1
    out['references'] = {'items': len(references), 'rows_named': len(named),
                         'dangling': [r for r in references if r[2] is None or r[2] not in ids],
                         'referenced_by_bytes': dict(sorted(referenced.items(), key=lambda kv: int(kv[0]))),
                         'unreferenced_by_bytes': dict(sorted(unreferenced.items(), key=lambda kv: int(kv[0])))}
    if ranges is not None:
        out['ranges'] = range_rows(q, ranges, m)
    return out


def compare(expected, actual, fields, field=''):
    """[(field, expected, actual)] of every difference in `fields` (all keys of both when None), recursively."""
    out = []
    keys = sorted(set(expected) | set(actual)) if fields is None else fields
    for key in keys:
        a, b = expected.get(key), actual.get(key)
        name = f'{field}.{key}' if field else key
        if isinstance(a, dict) and isinstance(b, dict):
            out += compare(a, b, None, name)
        elif type(a) is not type(b) or a != b:
            out.append((name, a, b))
    return out


RANGES_AT_ONCE = 1000   # of 23,000: one argument of a process holds at most 128 KiB


def range_rows(q, ranges, last):
    """For each (before, after), in order: [before, after, rows, bytes, adapter.item rows, their bytes, first seq, last
    seq] of the events with before < seq <= after, no range going past `last`. Many ranges in one statement: a
    million-event fixture has 23,000, and a process for each took 70 s of the clone's readback."""
    size = 'octet_length(e.event_id) + octet_length(e.kind) + octet_length(e.payload_json)'
    ranges = [(int(before), min(int(after), last)) for before, after in ranges]
    out = []
    for at in range(0, len(ranges), RANGES_AT_ONCE):
        part = ranges[at:at + RANGES_AT_ONCE]
        got = q('WITH r(n, lo, hi) AS (VALUES ' + ', '.join(f'({n}, {b}, {a})' for n, (b, a) in enumerate(part)) + ') '
                f"SELECT r.n, count(e.seq), coalesce(sum({size}), 0), coalesce(sum(e.kind = 'adapter.item'), 0), "
                f"coalesce(sum(CASE WHEN e.kind = 'adapter.item' THEN {size} ELSE 0 END), 0), min(e.seq), max(e.seq) "
                'FROM r LEFT JOIN events e ON e.seq > r.lo AND e.seq <= r.hi GROUP BY r.n ORDER BY r.n')
        if len(got) != len(part):
            raise ReadbackError(f'{len(got)} rows for {len(part)} ranges')
        for n, row in enumerate(got):
            # Its number, four counts, and the first and last seq, both None for a range with no event.
            if not (isinstance(row, list) and len(row) == 7 and row[0] == n and all(isinstance(v, int) for v in row[:5])
                    and (row[5:] == [None, None] or all(isinstance(v, int) for v in row[5:]))):
                raise ReadbackError(f'row {n} of {len(part)} ranges is {row}')
        out += [[b, a, *row[1:]] for (b, a), row in zip(part, got)]
    return out


def ranges_of(path):
    return [tuple(int(v) for v in line.split()) for line in Path(path).read_text().splitlines() if line.strip()]


def outbox_before(helper, db, manifest_readback, mode='--readonly'):
    """The clone's outbox (with each row's event kind) and receipts, row by row, read after the clone step and before
    the candidate host first starts on it (lead decision D-R23-1 item 1): ({'outbox', 'receipts'}, mismatches). The
    snapshot is tied to the fixture: its counts by kind, recipient and state must be the manifest readback's, else
    BACKFILL_INVARIANT (`outbox_before.counts`)."""
    before = {'outbox': rows_of(helper, db, OUTBOX_ROWS, mode), 'receipts': rows_of(helper, db, RECEIPT_ROWS, mode)}
    seen = snapshot_counts(before)
    expected = manifest_readback.get('outbox_by_kind_recipient_state')
    bad = [] if seen == expected else [{'code': 'BACKFILL_INVARIANT', 'field': 'outbox_before.counts',
                                        'expected': expected, 'actual': seen}]
    return before, bad


def snapshot_counts(before):
    seen = {}
    for r in before['outbox']:
        key = f"{r['kind']}/{r['recipient_role']}/{r['state']}"
        seen[key] = seen.get(key, 0) + 1
    return dict(sorted(seen.items()))


def snapshot_summary(before):
    """What the record keeps of the snapshot: its sizes, counts and digest."""
    return {'outbox_rows': len(before['outbox']), 'receipts': len(before['receipts']),
            'counts': snapshot_counts(before),
            'sha256': sha256_hex(json.dumps(before, sort_keys=True, separators=(',', ':')).encode())}


def listed(row):
    """The one exception of the outbox comparison: a runtime notice still PENDING in the fixture."""
    return row['state'] == 'PENDING' and row['recipient_role'] == 'runtime'


def outbox_changes(before, outbox, receipts, runs):
    """The outbox and receipts after the host stopped against the snapshot `before` (lead decision D-R23-1 items 2
    and 3): (mismatches, settled). Every before row exists with every column identical, except a listed row (PENDING,
    recipient `runtime`), which must end ACKED with only its delivery columns changed: it is settled, recorded by
    message_id with its kind, Run and the Run's state (`runs`), before and after delivery columns and the receipts
    written for it. A listed row not ACKED is NOTICE_UNSETTLED; any other changed, missing or new row, a new receipt
    for anything but a settled message, and a changed or missing receipt are BACKFILL_INVARIANT."""
    was = {r['message_id']: r for r in before['outbox']}
    now = {r['message_id']: r for r in outbox}
    bad, settled = [], {}
    for mid in sorted(set(was) - set(now)):
        bad.append({'code': 'BACKFILL_INVARIANT', 'field': f'outbox.missing.{mid}', 'expected': was[mid],
                    'actual': None})
    for mid in sorted(set(now) - set(was)):
        bad.append({'code': 'BACKFILL_INVARIANT', 'field': f'outbox.new.{mid}', 'expected': None, 'actual': now[mid]})
    for mid in sorted(set(was) & set(now)):
        a, b = was[mid], now[mid]
        exception = listed(a)
        changed = [c for c in OUTBOX_COLUMNS if a[c] != b[c] and not (exception and c in DELIVERY_COLUMNS)]
        if changed:
            bad.append({'code': 'BACKFILL_INVARIANT', 'field': f'outbox.changed.{mid}',
                        'expected': {c: a[c] for c in changed}, 'actual': {c: b[c] for c in changed}})
        elif exception and b['state'] != 'ACKED':
            bad.append({'code': NOTICE_UNSETTLED, 'field': f'outbox.unsettled.{mid}', 'expected': 'ACKED',
                        'actual': b['state']})
        elif exception:
            try:
                notice = json.loads(a['payload_json']).get('kind')
            except (ValueError, AttributeError):
                notice = None
            settled[mid] = {'message_id': mid, 'reason': 'runtime_notice_settled', 'kind': a['kind'],
                            'notice_kind': notice, 'run_id': a['run_id'], 'run_state': runs.get(a['run_id']),
                            'before': {c: a[c] for c in DELIVERY_COLUMNS}, 'after': {c: b[c] for c in DELIVERY_COLUMNS},
                            'receipts': []}
    old = {(r['consumer'], r['message_id']): r for r in before['receipts']}
    new = {(r['consumer'], r['message_id']): r for r in receipts}
    for key in sorted(set(old) - set(new)):
        bad.append({'code': 'BACKFILL_INVARIANT', 'field': f'receipts.missing.{key[0]}/{key[1]}', 'expected': old[key],
                    'actual': None})
    for key in sorted(new):
        if key in old:
            if new[key] != old[key]:
                bad.append({'code': 'BACKFILL_INVARIANT', 'field': f'receipts.changed.{key[0]}/{key[1]}',
                            'expected': old[key], 'actual': new[key]})
        elif key[1] in settled:
            settled[key[1]]['receipts'].append(new[key])
        else:
            bad.append({'code': 'BACKFILL_INVARIANT', 'field': f'receipts.new.{key[0]}/{key[1]}', 'expected': None,
                        'actual': new[key]})
    return bad, [settled[m] for m in sorted(settled)]


def invariants(helper, db, objects, manifest_readback, ranges, mode='--immutable', *, before, control_runs=frozenset()):
    """An upgraded clone against the fixture's readback and the clone's own outbox snapshot `before`
    (`outbox_before`): (mismatches [{code, field, expected, actual}], facts). With `control_runs` (the exact ids the
    release probe recorded) their Run-owned rows are counted apart (facts['control']): left out of the state counts,
    their new outbox rows and the receipts of those rows listed instead of compared; their events after H listed by
    kind (the total stays in events_after_upgrade_by_kind); the objects their own new events name (`control_objects`)
    left out of the artifacts readback and listed (facts['control']['objects']), their files still compared with
    their rows. Attempts are never left out. facts['compared']: what was held against `manifest_readback`, whole."""
    m = manifest_readback['max_seq']
    named, named_bad = control_objects(helper, db, m, control_runs, mode, objects) if control_runs else ([], [])
    now = fixture_fields(helper, db, objects, m, ranges, mode, control_runs=control_runs,
                         control_artifacts=frozenset(o['artifact_id'] for o in named if o['artifact_id'] is not None))
    bad = []
    authoritative = [k for k in manifest_readback if k not in FILE_FIELDS + NOT_JUDGED + PER_ROW and k != 'objects']
    for name, a, b in compare(manifest_readback, now, authoritative):
        code = 'FIXTURE_NOT_QUIESCENT' if name.split('.')[0] in ('attempts_by_state', 'effects_by_state') else \
            'BACKFILL_INVARIANT'
        bad.append({'code': code, 'field': name, 'expected': a, 'actual': b})
    # Object files: every fixture object unchanged; the upgrade's own files apart.
    objects_before = manifest_readback['objects']
    for key in ('mismatched', 'missing'):
        if now['objects'][key] != objects_before[key]:
            bad.append({'code': 'BACKFILL_INVARIANT', 'field': 'objects.' + key, 'expected': objects_before[key],
                        'actual': now['objects'][key]})
    bad += named_bad
    q = lambda sql: select(helper, db, sql, mode)
    added = counts(q(f'SELECT kind, count(*) FROM events WHERE seq > {int(m)} GROUP BY kind ORDER BY kind'))
    dispatched = {k: v for k, v in added.items() if k in DISPATCH_KINDS}
    if dispatched:
        bad.append({'code': 'FIXTURE_NOT_QUIESCENT', 'field': 'events_after_upgrade', 'expected': {},
                    'actual': dispatched})
    new_attempts = q(f"SELECT count(*) FROM attempts")[0][0] - sum(manifest_readback['attempts_by_state'].values())
    if new_attempts:
        bad.append({'code': 'FIXTURE_NOT_QUIESCENT', 'field': 'attempts', 'expected': 0, 'actual': new_attempts})
    runs = {run: state for run, state in q('SELECT run_id, state FROM runs')}
    outbox, receipts = rows_of(helper, db, OUTBOX_ROWS, mode), rows_of(helper, db, RECEIPT_ROWS, mode)
    apart = None
    if control_runs:
        outbox, receipts, apart = control_apart(helper, db, mode, m, before, outbox, receipts, control_runs)
    changes, settled = outbox_changes(before, outbox, receipts, runs)
    bad += changes
    facts = {'max_seq_before': m, 'events_after_upgrade_by_kind': added,
             'outbox_rows_before': len(before['outbox']), 'outbox_settled': settled,
             'object_files_after': now['objects']['files'], 'object_files_before': objects_before['files'],
             'unregistered_after': now['objects']['unregistered'],
             'compared': {'actual': now, 'added': added, 'runs': runs, 'before': before, 'outbox': outbox,
                          'receipts': receipts}}
    if apart is not None:
        facts['control'] = dict(apart, objects=named)
    return bad, facts


def control_apart(helper, db, mode, m, before, outbox, receipts, control_runs):
    """The control Runs' rows apart (M4-T10 S1): (outbox rows to compare, receipts to compare, listed). Only outbox rows
    new since the snapshot and naming a control Run whose event is new too (event_seq above H) and is that same control
    Run's event (the events table's own run_id, T10S1-R-110), and the receipts of exactly those rows, leave the
    comparison; a changed or missing fixture row still fails it."""
    ids = sql_ids(control_runs)
    q = lambda sql: select(helper, db, sql, mode)
    was = {r['message_id'] for r in before['outbox']}
    new = [r for r in outbox if r['message_id'] not in was and r['run_id'] in control_runs
           and isinstance(r['event_seq'], int) and r['event_seq'] > int(m)]
    seqs = sorted({r['event_seq'] for r in new})
    event_run = dict(q(f'SELECT seq, run_id FROM events WHERE seq IN ({", ".join(str(s) for s in seqs)})')) if seqs else {}
    own = sorted(r['message_id'] for r in new if event_run.get(r['event_seq']) == r['run_id'])
    kept_outbox = [r for r in outbox if r['message_id'] not in own]
    kept_receipts = [r for r in receipts if r['message_id'] not in own]
    rows = {t: q(f'SELECT count(*) FROM "{t}" WHERE run_id IN ({ids})')[0][0] for t in CONTROL_TABLES}
    rows['receipts'] = len(receipts) - len(kept_receipts)
    rows['events'] = q(f'SELECT count(*) FROM events WHERE run_id IN ({ids})')[0][0]
    events = counts(q(f'SELECT kind, count(*) FROM events WHERE seq > {int(m)} AND run_id IN ({ids}) '
                      'GROUP BY kind ORDER BY kind'))
    return kept_outbox, kept_receipts, {'runs': sorted(control_runs), 'events_by_kind': events, 'rows': rows,
                                        'outbox': own}


def index_digest(helper, db, h, mode='--immutable', control_runs=frozenset()):
    """Digest of the UI index tables' rows at H, per table and overall, and ui_event_index's coverage of 1..H. With
    `control_runs` (M4-T10 S1) the rows naming one of those exact Run ids are left out of every table with a run_id
    column (a NULL run_id kept, rule N), and the rows keyed by the sha256 of an object the control Runs' own new events
    name (`control_objects`, rule O) out of every table with an object_sha256 column (the ui_object_* tables), each
    counted per table (`control_rows`); with none every statement and the result are the ones before S1."""
    q = lambda sql: select(helper, db, sql, mode)
    h = int(h)
    ids = sql_ids(control_runs) if control_runs else None
    shas = None
    if ids:
        named, _bad = control_objects(helper, db, h, control_runs, mode)
        shas = sql_ids({o['sha256'] for o in named}) if named else None
    apart = {}
    tables = [r[0] for r in q("SELECT name FROM sqlite_master WHERE type = 'table' AND (name LIKE 'ui\\_%' ESCAPE '\\' "
                              "OR name LIKE 'public\\_%' ESCAPE '\\') ORDER BY name")]
    per = {}
    for name in tables:
        if name == 'ui_index_generations':
            continue
        quoted = name.replace('"', '""')
        columns, _ = select(helper, db, f'SELECT * FROM "{quoted}" LIMIT 0', mode, columns=True)
        kept = [f'seq <= {h}'] if 'seq' in columns else []
        if ids and 'run_id' in columns:
            kept.append(outside('run_id', ids))
            apart[name] = q(f'SELECT count(*) FROM "{quoted}" WHERE run_id IN ({ids})')[0][0]
        if ids and 'object_sha256' in columns:
            if shas:
                kept.append(outside('object_sha256', shas))
            own = q(f'SELECT count(*) FROM "{quoted}" WHERE object_sha256 IN ({shas})')[0][0] if shas else 0
            apart[name] = apart.get(name, 0) + own
        where = ' WHERE ' + ' AND '.join(kept) if kept else ''
        rows = q(f'SELECT * FROM "{quoted}"{where}')
        lines = sorted(json.dumps(r, separators=(',', ':')) + '\n' for r in rows)
        per[name] = {'rows': len(rows), 'sha256': sha256_hex(''.join(lines).encode())}
    generation = q("SELECT generation, indexed_through, target_watermark, index_ready, active FROM ui_index_generations "
                   "WHERE active = 1")
    events = q(f'SELECT count(*) FROM events WHERE seq <= {h}')[0][0]
    indexed = q(f'SELECT count(*), count(DISTINCT seq) FROM ui_event_index WHERE seq <= {h} '
                'AND generation = (SELECT generation FROM ui_index_generations WHERE active = 1)')[0]
    overall = sha256_hex(json.dumps(per, sort_keys=True).encode())
    out = {'h': h, 'tables': per, 'digest': overall, 'active': generation, 'events': events,
           'indexed': indexed[0], 'indexed_distinct': indexed[1],
           'complete': bool(generation) and indexed[0] == indexed[1] == events}
    if ids:
        out['control_rows'] = apart
    return out


def attempt_registrations(helper, db, mode='--readonly', timeout=REGISTRATIONS_S):
    """Every committed `attempt.tracking` event: the Attempt, how it is tracked and the cgroup the host registered."""
    names, rows = select(helper, db, ATTEMPT_TRACKING, mode, columns=True, timeout=timeout)
    out = []
    for row in rows:
        r = dict(zip(names, row))
        payload = json.loads(r['payload_json'])
        out.append({'seq': r['seq'], 'run_id': r['run_id'], 'attempt_id': payload.get('attempt_id'),
                    'tracking': payload.get('tracking'), 'cgroup': payload.get('cgroup'), 'payload': payload})
    return out


def under(child: str, parent: str) -> bool:
    """`child` is a strict sub-cgroup of `parent` (both absolute /sys/fs/cgroup paths or both cgroup paths)."""
    return child.startswith(parent.rstrip('/') + '/')
