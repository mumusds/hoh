# Review record: M4-T03 slice C5-FIX3 (the C5 noise residue: vanished tasks, concurrent bundle runs, the user manager, admission)

## Why this slice

C5 step 2 attempts 4 and 5 ran with the operator's CPU isolation (ADR-042 decision 4b) and measured debug_integration
1674/1520 s, release_build 124/133 s, fixture_verify 11.5 s and measure 254 s; the noise fell from 259 windows
(attempt 2) to 8, and every remaining sample was explained: short-lived runner descendants reaped before the
closing read of their identity bracket, other sessions' bundle runs starting real guardians and scopes (the bundle
took neither the slot nor the D4 lock), and the user manager's own process (it serves the measured run's systemd-run
requests and cannot be CPU-isolated: user@.service delegates no cpuset). Attempt 4 also showed a reference field a
phase read (old_schema_producer) that the feasibility admission did not require, and attempt 5 a feasibility path
reading frozen phase limits. Design correction DC-C5-NESTED. Developer: Claude. Process lifetime and admission: two
reviewers per round.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 A | agy, C5FIX3-R-100..199 (pidfd exit record, fail-closed boundaries) | FAIL: high 100 (a failed ancestry read became 'not a descendant' and the exit record then closed the bracket: an escaped descendant in a declared cgroup was let through); mediums 101, 102; low 103 |
| 1 B | Claude, C5FIX3-R-200..299 (admission, locks, text) | PASS; mediums 200, 201; lows 202-204 |
| 2 A | agy, 300..349 | FAIL: high 300 (the wrapper's fallback returned an existing final verdict without re-reading the user-manager binding); medium 301; low 302 |
| 2 B | Claude, 350..399 | PASS; mediums 350, 351 (the cleanup re-read recomputed a frozen final verdict: in-check OK, out-of-check NOISE); lows 352, 353 |
| 3 A | agy, 400..449 | PASS; low 400 |
| 3 B | Claude, 450..499 | PASS; lows 450-452 |

Lead decisions:
- DC-C5-NESTED (before the slice): the run's own nested measurements pass the outer mark (already true: a regression
  test only, no widening of what proves a scope); a task reaped after its state read closes its bracket on the
  kernel's pidfd exit record (PIDFD_INFO_EXIT: the cgroup id at reap), otherwise it stays load (fail closed); the
  admission requires every reference field a phase reads, and the feasibility backfill takes the feasibility cap;
  `scripts/check.sh --bundle/--reports` run under the shared D4 lock (an exclusive measurement now excludes them).
- The user manager: CR-028 §5.1's allowed set already includes measurement/system-necessary services declared item by
  item in the frozen environment, so it is declared (user@UID.service's init.scope) and admitted only for the
  manager's main process, bound by (MainPID, start time, InvocationID, the manager's Version, comm, cmdline): its exe
  is unreadable unprivileged here (the manager holds CAP_WAKE_ALARM, so the ptrace read check denies /proc/<pid>/exe).
  Any other process in init.scope stays load; an unreadable field fails closed. Not a gate change; reported to the
  owner, with the alternative (a cpuset Delegate drop-in for user@.service and a manager restart) if the owner prefers
  no declared exception.
- Round 2 (A-300, B-351): the measured window ends at verdict --final; the binding is read at admission and at the
  final verdict and a change between them voids the run; the final verdict is frozen once written and a later change
  (e.g. a manager restart before the wrapper's cleanup) is recorded, never recomputed, so the sealed in-check record and
  the out-of-check result agree.
- Round 3 passed on both sides; the developer's pre-pr on the fix-2 commit passed every stage. Lows 450 (a narrow
  deferred-file case written into ADR-042 item 22) and 452 (three comments) fixed by the lead in this batch; 400 and 451
  to the M4 low package.
