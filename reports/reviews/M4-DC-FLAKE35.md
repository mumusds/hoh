# Review record: design correction DC-FLAKE35 (the host as child subreaper, verified lineage, proof holders shown)

## DC-FLAKE35 (lead summary)

Why: FLAKE-3 (drafting: "state CANCEL_REQUESTED, not CANCELLED within 15s") and FLAKE-5 (ten control.rs cancel and
settle tests stuck on "processes outside the group" never gone) were one class twice: an Attempt's termination proof
in proc mode waited for processes it could not read (a non-dumpable process such as Codex's native binary, or another
test's process) and so never settled. CTO direction (no CONTRACT change, no gate lowered; the owner's 2026-11-08
decision concerns the proc scan's soundness window, this is liveness): the product host becomes
PR_SET_CHILD_SUBREAPER, unreadable processes are excluded from an Attempt's proof only by verified ancestry (outside
the host's subtree, or inside another live Attempt's leader subtree), and getRun names the processes that still hold a
proof (option 3). Design: ADR-021 decision 8d note, ADR-022 item 19, experiments under the designer's self-test
directory (49 checks, then 15 and 23 after the fix rounds, nothing left running). Implementation S1-S6: lineage rules
with a live source and a floor; an owner-tagged spawn ledger for every host spawn site; a bounded reaper with SIGCHLD
reaping (it waits only for in-flight main-thread starts, at most 100 ms); hold points; proof_held in getRun and a
PROOF_HELD diagnostic at most every 5 s; holders on the unreaped reconciles; the TUI count; docs/12. FLAKE-3/5 go red
to green in the dedicated tests/proof_holders.rs beside decoy services (systemd-run --user, a binary-wide lock), and
the FLAKE-3/5 scenario stays green beside a non-dumpable process.

| Round | Reviewers, sessions | Verdict |
|---|---|---|
| Design 1 | agy `728e6ceb` (soundness, DCF35R-100..199); Claude (subreaper, reaping, tests, DCF35R-200..299) | FAIL: agy criticals 100 (ledger entries owned by another Attempt excluded), 101 (a dead host's unreaped Attempts judged by the current host), 102 (host_epoch as identity), 103 (the reaper against run_tests and spawn-failure reaps), highs 104 (host::run is not the entry; the subreaper flag), 105 (reaper pin and lock order), medium 106, low 108; Claude high 200 (= 104), mediums 201-206, lows 207-208 |
| Design 2 | agy `d6c16f0c` (DCF35R-300..399); Claude `781f722b` (400..499) | FAIL: agy high 300 (a static ledger and leader snapshot in the lineage), mediums 301-302, low 303; Claude PASS with mediums 400 (= 301), 401 (an unbounded reaper wait stalls host-wide starts), 402, 403, lows 404-409 |
| Design 3 | agy `020bb563` (DCF35R-500..599); Claude `bb8a32f3` (600..699) | PASS: mediums 500, 600, 601 (implementation-level), lows 501-502, 602-607, 610 |
| Implementation 1 | Claude, attempt `1b54b2a6` (lifetime: ledger, RAII, reaper, subreaper, decoys; DCF35I-100..199); agy, attempt `ca7a000f` (lineage soundness, proof semantics; 200..299) | PASS: Claude lows 100-103 (its mutants A, B, C, D2, E, F2, H caught); agy mediums 200 (the TUI kept a stale proof-held count), 201 (a pidfd poll error counted as alive: fail open), lows 202-204 |

Lead decisions:
- Design round 1: fix round with the CTO's steer (owner-tagged spawn ledger for every host spawn site, a per-Attempt
  launching-host record that chooses the rules on every path, the subreaper set and verified in Host::start, an
  explicit reaper order with SIGCHLD, linked chain reads, a corrected test plan). Accepted departures after it: only
  the product host is a subreaper (in-process test hosts record subreaper:false and use the ancestry rules; a
  non-reaping subreaper would leave group-holding zombies); unowned ledger entries are excluded too; the pre-leader git
  descendants that M2R-500's leader bound missed are covered by the floor in the implementation, red first.
- Design round 2: fix round resolving 300 and every medium; accepted: the reaper waits only for in-flight main-thread
  starts (at most 100 ms, then skips); FLAKE-3/5 red to green and all decoys live in tests/proof_holders.rs under a
  binary-wide lock.
- Design round 3 passed; its mediums were fixed red first inside the implementation slices, lead-checked.
- Incident DCF35-01 (design session): the designer's first root experiment sent SIGKILL as root to the host's pid 1
  (it read a nested namespace's getpid()==1 as its own registration); the kernel ignored it (init protection) and the
  system was verified running. Since then review and design briefs forbid sudo/root and require pid plus start-time
  verification before any kill (docs/24 candidate 17).
- Implementation round 1 passed. Mediums 200 and 201, plus 202 (user-visible wrong text) and Claude's 101 (decoy and
  product-host units without a runtime bound would poll forever after a SIGKILL), fixed red first, lead-checked, no
  further round: the TUI clears the count when getRun no longer names a holder; a pidfd poll error is not alive;
  RuntimeMaxSec bounds the units. The fix session ended at its timeout without a final report; the lead checked the
  commits, red logs and mutants from the worktree, and its detached pre-pr passed. Lows 100, 102, 103, 203, 204 go to
  the M4 low package (LEAD-LOW-15).
- Integration finding at the rebase onto f824c167 (DCF35-INT-1, lead, medium): getRun read the projection in one read
  transaction and then, when a proof was held, opened a second one in proof_held(), which CR-046's one-transaction rule
  forbids; the guards stayed green only because no one-H fixture held a proof. Fixed red first and lead-checked: the
  debug getRun trace covers every read() of the getRun handler (it covered run_projection only), a debug seam holds a
  proof, the new one-H test fails with two reads on the old code; getRun now reads the live attempts inside its one
  read transaction and filters proof_held by them. The CR-046 mutant script: 55 of 56 red (the remaining one is the
  recorded limit). INT1-01 (medium, deferred by AC: a read through another store path in the handler would still be
  invisible; a source guard is added with the state-matrix correction DC-CR046e) and lows INT1-03..05 go to
  LEAD-LOW-18.
- The interim rule "no Codex sessions while slot tests run" ends when this merges.
