"""Candidate-side readback of a measured project's database, outside the helper (ADR-042 decisions 1 and 3, M4T03R-706).

The queries and what is concluded from their rows live here; the rows come from the frozen helper's generic read-only
subcommand `m4-sqlite select --readonly|--immutable <db> <sql>` (the candidate's own SQLite engine, one statement the
authorizer allows). Nothing here opens the database itself, and no system sqlite3 is used.
"""
from __future__ import annotations
import json, subprocess
from pathlib import Path

ATTEMPT_TRACKING = "SELECT seq, run_id, payload_json FROM events WHERE kind = 'attempt.tracking' ORDER BY seq"


class ReadbackError(Exception):
    pass


def select(helper: Path, db: Path, sql: str, mode: str = '--readonly', timeout: float = 60) -> list[dict]:
    """The rows of one read-only statement, as dicts by column name."""
    r = subprocess.run([str(helper), 'select', mode, str(db), sql], capture_output=True, text=True, timeout=timeout)
    if r.returncode != 0:
        raise ReadbackError(f'm4-sqlite select ({r.returncode}): {r.stderr.strip()[-500:]}')
    try:
        out = json.loads(r.stdout)
        return [dict(zip(out['columns'], row)) for row in out['rows']]
    except (ValueError, KeyError, TypeError) as exc:
        raise ReadbackError(f'm4-sqlite select: unexpected output ({exc})') from None


def attempt_registrations(helper: Path, db: Path) -> list[dict]:
    """Every committed `attempt.tracking` event: the Attempt, how it is tracked and the cgroup the host registered."""
    rows = []
    for r in select(helper, db, ATTEMPT_TRACKING):
        payload = json.loads(r['payload_json'])
        rows.append({'seq': r['seq'], 'run_id': r['run_id'], 'attempt_id': payload.get('attempt_id'),
                     'tracking': payload.get('tracking'), 'cgroup': payload.get('cgroup'), 'payload': payload})
    return rows


def under(child: str, parent: str) -> bool:
    """`child` is a strict sub-cgroup of `parent` (both absolute /sys/fs/cgroup paths or both cgroup paths)."""
    return child.startswith(parent.rstrip('/') + '/')
