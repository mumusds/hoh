"""M4-T10 S1: pure evaluators of TEST-064-01's release-scale clauses (1)-(5) (AC-064-01; CR-028 §5.1; ADR-042 §9).

(1) fixture_clause: fixture_verify <= 600 s, the manifest digest equal to m4_reference.fixture, no unregistered file
    in the fixture root (-wal/-shm/-journal included), each item's hash and the readback equal to the manifest, the
    readback's own counts (100 Runs x 10 rounds, >= 1,000,000 events, 10,000 x 16 KiB registered objects) and
    integrity_check = ok on both clones; a missing fixture is FAIL, never SKIPPED.
(2) backfill_clause: both clones and the stop/restart within <= 600 s, each first open listed, the kill at
    0 < indexed_through < H, the resume without resetting the clock, kill->reconcile and host-ready <= 30 s without the
    full index, the new control/reconcile events listed apart, both clones' final index equal at the same H.
(3) rebuild_control_clause: during the rebuild Pause/Cancel answer 202 and persist, getRun says rebuilding (200) and
    the paging routes answer 503 DB_BUSY index_rebuilding (CR-044 CR044-104); the control Run dispatches nothing and
    every host child in the window is one of the cancel workspace record's git reads, ended (lead rulings G1, G2).
(4) paging_clause and explain_clause: pages <= limit, <= 256 KiB, seq complete against the authoritative events at
    the chain's H, H fixed per chain, the error codes of both routes, the empty input pages of the fixture Runs; the
    plans of the registered timeline statements use their named indexes.
(5) query_p95_clause: per filter and limit >= 100 samples after the index is ready, p95 <= 500 ms on the outer HTTP
    clock of a timer that is not the host.

Each function takes facts the caller read from retained raw files and records (each verified by
collect.checked_file) and returns derive.result(): PASS only when the facts prove every obligation; a missing or
malformed fact is FAIL with its reason, never a PASS. No function reads the `status` of a record it judges, opens a
file, starts a process or reads a clock. The AC's numbers are module constants, not parameters. Nothing here registers
an obligation: derive.REQUIRED['TEST-064-01']['release'] stays None, so no result here becomes a test row (S1 closes
no AC; S4 wires them).
"""
from __future__ import annotations

from derive import result
import judge

# AC-064-01 Then: "fixture_verify≤600s", "backfill阶段含两克隆/停机重启总计≤600s".
CAP_S = 600
# AC-064-01 Then: "100Run×10轮、≥1,000,000事件、10,000×16KiB已登记对象".
FIXTURE_RUNS = 100
FIXTURE_ROUNDS = 10
FIXTURE_EVENTS = 1_000_000
FIXTURE_OBJECTS = 10_000
FIXTURE_OBJECT_BYTES = 16 * 1024
TERMINAL = ('CANCELLED', 'COMPLETED', 'FAILED', 'INCOMPLETE')
CLONES = ('backfill-normal', 'backfill-kill')
SIDECARS = ('-wal', '-shm', '-journal')
# CR042-402: recorded, never judged.
READBACK_NOT_JUDGED = ('journal_mode_immutable',)
# AC-064-01 Then: "各首次open单列", "kill→reconcile和host-ready各≤30s"; CR-028 l.317 "首次ready≤30s".
FIRST_READY_S = 30
KILL_RECONCILE_S = 30
KILL_READY_S = 30
CLOCK_TOLERANCE_S = 1e-6   # float rounding of index_ready_mono - t0_mono against the recorded index_ready_s
# AC-064-01 Then "新增控制/reconcile事件单列": what a host start writes after H besides a control Run's events. The
# diagnostics count equals the fixture's attempt.tracking count (lead notes D-R23-6, Q10): a count from the readback,
# never a literal.
RECONCILE_KINDS = ('reconcile.completed', 'reconcile.started')
DIAGNOSTIC_KIND = 'runner.diagnostic'
TRACKING_KIND = 'attempt.tracking'
HEADS_TABLE = 'ui_task_heads'
_INVALID = (KeyError, TypeError, ValueError, AttributeError, IndexError)


def _num(value) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def _int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _guard(fn):
    def wrapped(*args):
        try:
            return fn(*args)
        except _INVALID as exc:
            return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])
    wrapped.__name__, wrapped.__doc__ = fn.__name__, fn.__doc__
    return wrapped


@_guard
def fixture_clause(phase, record, facts):
    """Clause (1). `phase`: m4/phases/fixture_verify.json (elapsed_seconds, limit_seconds); `record`: the `record` of
    m4/fixture/record.json (`copied`); `facts`: {reference_digest (m4_reference.fixture), manifest_sha256 (of the
    retained manifest.json), manifest (parsed), listings ([listing-1 rows, listing-2 rows]), readback (the helper's
    readback.stdout), integrity ({clone: integrity_check rows})}. A missing phase or record is FIXTURE_MISSING (FAIL)."""
    raise NotImplementedError('M4-T10 S1 clause (1)')


@_guard
def backfill_clause(phase, clones, fixture_readback, control):
    """Clause (2). `phase`: m4/phases/backfill.json (elapsed_seconds, limit_seconds); `clones`: {clone name: the
    `backfill` record of m4/backfill/<clone>.json}; `fixture_readback`: the manifest's readback (max_seq = H,
    events_by_kind, tasks_by_role_state); `control`: the control Run ids the S1 probe recorded (normal clone only).
    integrity_s (taken after the rebind UPDATE, before t0) is listed per clone inside the phase total (Q12, D-R23-2)."""
    raise NotImplementedError('M4-T10 S1 clause (2)')
