"""ADR-042 decision 3 `backfill`, the clone step (lead decision D-R3-1, R3B-001): an upgraded clone runs as the
fixture's own project.

The candidate host keys projects by repo_path (`begin_host`, persistence/commands.rs): it canonicalizes its project
directory and adopts the projects row of that path, or inserts a new one. A clone of fixture_verify step 6 lies at
another path than the fixture's `<R>/project`, so without this step the candidate host would run as a second project
(a new project_id, host epoch 1) beside the fixture's, and the fixture's Runs and PENDING notices would belong to a
project no runner waits on.

- `rebind`: before the candidate host first starts on a clone (and after fixture_verify's copy verification), the clone
  store must hold exactly one projects row; that row's repo_path is rewritten to the clone's canonical project path in
  one UPDATE (one row changed), recorded with the before and after rows and the project_id. Only the clone is written:
  the prepared fixture and its digest are never touched (a store under the fixture root is refused). The UPDATE is
  bounded and checked (lead decision D-R23-2): the database header's bytes 18 and 19 and its page count are recorded
  before and after it, and after it the helper's read-only `integrity <db>` (PRAGMA integrity_check) must answer ok,
  its result in the record; otherwise the clone fails and no host starts on it.
- `after_start`: once the host announced itself, the store still holds exactly one projects row, with the original
  project_id, and the host's host.json names that project_id.

Every SQL read goes through the helper, read-only (`select` through candidate_readback, and `integrity`); the header
facts are read from the file's bytes. The one write is this module's UPDATE,
through Python's sqlite3 module: no other engine available to the check writes a row (the helper is read-only and part
of the fixture identity set; the candidate has no command that moves a project). ADR-042 records it as the single
SQL write of the release measurement.
"""
from __future__ import annotations
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import time

import candidate_readback

CODE = 'BACKFILL_CLONE_PROJECT'
PROJECTS = 'SELECT project_id, repo_path, host_epoch FROM projects ORDER BY rowid'
BUSY_S = 30   # sqlite3's busy wait for the one UPDATE's write lock (no host runs on the clone yet)
UPDATE = 'UPDATE projects SET repo_path = ?1 WHERE project_id = ?2 AND repo_path = ?3'


class ProjectError(Exception):
    """The clone step failed; `record` is what it recorded when the UPDATE had already run."""
    code = CODE

    def __init__(self, message, record=None):
        super().__init__(message)
        self.record = record


def rows(helper, db) -> list[dict]:
    names, found = candidate_readback.select(helper, db, PROJECTS, '--readonly', columns=True,
                                             timeout=candidate_readback.REGISTRATIONS_S)
    return [dict(zip(names, r)) for r in found]


def header(db) -> dict:
    """From the database file itself, no SQLite: header bytes 18 and 19 (file format write and read versions, 2 in WAL
    mode), the page size and the page count (the in-header size where it is valid, else the file size by pages)."""
    with open(db, 'rb') as f:
        head = f.read(100)
    page_size = int.from_bytes(head[16:18], 'big')
    page_size = 65536 if page_size == 1 else page_size
    size = os.stat(db).st_size
    in_header = int.from_bytes(head[28:32], 'big')
    count = in_header if in_header and head[92:96] == head[24:28] else size // page_size
    return {'write_version': head[18], 'read_version': head[19], 'page_size': page_size, 'page_count': count,
            'file_bytes': size}


def integrity(helper, db) -> dict:
    """The helper's `integrity <db>` (PRAGMA integrity_check, the store opened read-only): its JSON answer."""
    result = candidate_readback.run_helper([helper, 'integrity', db], 1800)   # clamped to the backfill budget
    try:
        out = json.loads(result.stdout)
    except ValueError:
        out = None
    if not isinstance(out, dict) or 'ok' not in out:
        raise ProjectError(f'{db}: helper integrity exit {result.returncode}: {result.stderr.strip()[-500:]}')
    return out


def under(path: str, root: str) -> bool:
    return path == root or path.startswith(root.rstrip('/') + '/')


def rebind(helper, project, fixture_root=None) -> dict:
    """The clone store of `project` made the fixture's one project at the clone's canonical path. Returns the record;
    raises ProjectError (code BACKFILL_CLONE_PROJECT) when the store is not exactly one project or the write fails."""
    project = Path(project)
    db = project / '.hoh/state.db'
    target = os.path.realpath(project)
    if fixture_root is not None and under(os.path.realpath(db), os.path.realpath(fixture_root)):
        raise ProjectError(f'{db} lies under the fixture root {fixture_root}: the prepared fixture is never written')
    before = rows(helper, db)
    if len(before) != 1:
        raise ProjectError(f'{db}: {len(before)} projects rows before the first host start, exactly one expected: '
                           f'{before}')
    row = before[0]
    parameters = [target, row['project_id'], row['repo_path']]
    rec = {'project_id': row['project_id'], 'before': row, 'statement': UPDATE, 'parameters': parameters,
           'engine': f'python sqlite3 {sqlite3.sqlite_version}', 'db': str(db), 'header': {'before': header(db)}}
    conn = sqlite3.connect(db, isolation_level=None, timeout=BUSY_S)
    try:
        conn.execute('BEGIN IMMEDIATE')
        changed = conn.execute(UPDATE, parameters).rowcount
        if changed != 1:
            conn.execute('ROLLBACK')
            raise ProjectError(f'{db}: the UPDATE changed {changed} rows, one expected')
        conn.execute('COMMIT')
    except sqlite3.Error as exc:
        raise ProjectError(f'{db}: the UPDATE failed: {exc}') from None
    finally:
        conn.close()
    rec['changes'] = changed
    after = rows(helper, db)
    rec['after'] = after[0] if len(after) == 1 else after
    if after != [dict(row, repo_path=target)]:
        raise ProjectError(f'{db}: after the UPDATE the projects rows are {after}, '
                           f'expected {[dict(row, repo_path=target)]}', rec)
    rec['sidecars_after'] = sorted(s for s in ('-wal', '-shm', '-journal') if Path(f'{db}{s}').exists())
    rec['header']['after'] = header(db)
    started = time.monotonic()
    try:
        rec['integrity'] = integrity(helper, db)
    except ProjectError as exc:
        raise ProjectError(str(exc), rec) from None
    rec['integrity_s'] = time.monotonic() - started
    if rec['integrity'].get('ok') is not True:
        raise ProjectError(f'{db}: integrity_check after the UPDATE is not ok: {rec["integrity"]}', rec)
    return rec


def after_start(helper, project, record, host=None) -> list[dict]:
    """The failures (code BACKFILL_CLONE_PROJECT) when the started host does not run as the fixture's one project;
    the rows read and the host's project_id are appended to `record['after_start']` (one entry per host start)."""
    now = rows(helper, Path(project) / '.hoh/state.db')
    host_json = host or {}
    seen = {'rows': now, 'host_project_id': host_json.get('project_id'), 'host_epoch': host_json.get('host_epoch')}
    record.setdefault('after_start', []).append(seen)
    bad = []
    if [r['project_id'] for r in now] != [record['project_id']]:
        bad.append({'code': CODE, 'detail': f'after the host started the projects rows are {now}, expected only '
                                            f'{record["project_id"]}'})
    if host is not None and host.get('project_id') != record['project_id']:
        bad.append({'code': CODE, 'detail': f'host.json names project {host.get("project_id")}, not the fixture\'s '
                                            f'{record["project_id"]}'})
    return bad
