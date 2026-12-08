# Review record: M4-T03 slice C5-SSE (group commit of already-waiting public parts)

## Lead summary

C5 attempt 9 failed TEST-064-05's sse rows on emit-to-receive latency (p95 ~0.9-1.0 s against the 500 ms bound): every
public part was one FULL commit, so a burst queued behind one fsync per part. C5-SSE groups the parts that are already
waiting into one transaction (no timer, bounded by CR-028 5.1's 500 rows / 1 MiB), keeps each part's events, order,
idempotency, gaps, object files and UI index exactly as one-commit-per-part produced them, and falls back to the single
path on any group error. The design is DC-C5SSE in ADR-042 with its corrections DC-C5SSE-COUNT, DC-C5SSE-SPACE and
DC-C5SSE-END. The release-form dry runs (lead, component evidence, not acceptance) moved sse_fast p95 from 915/967 ms
(service/scope) to 23/25 ms, and 25/26 ms after fix round 2's incremental meter. Acceptance is C5 attempt 10 on the
merged main.

| Round | Who | Result |
|---|---|---|
| Developer | Grok | Red: group-commit tests fail on one commit per part. Group of already-waiting parts (<= 8 parts, one FULL commit, per-part fallback), DC-C5SSE in ADR-042 |
| Review 1 | Codex (A, writer, R-100..199), Claude (B, drain, R-200..299) | FAIL. High R-100 (the per-part fallback re-ran the space preflight for objects the group had sealed), R-101 (transaction invariants untested), R-200 (three product fault tests injected only on the job name "Public"); medium R-102 (no writer-side 500 rows / 1 MiB bound), R-201 (grouped ledger/backpressure untested); lows R-202..205. The developer's pre-pr also failed hoh-app's begun spawn scan (a debug lock thread) |
| Fix 1 | Grok (two sessions; the first timed out after its red commit) | Sealed preflight, writer-side bound (BatchLimit -> single path), fault hooks see the group job, end gap removes committed parts through the writer FIFO, guard released before diagnostics, no-timer test, begun-scan fix; named mutants of both reviewers caught |
| Review 2 | Codex (A, R-300..349), Claude (B, R-350..399) | FAIL. High R-100 again and R-300 = R-350 (the group's usage check summed over the events history: cost grew with the history), R-102 again (the bound counted only some rows); lead finding LEAD-01 (the debug part counter reached getRun's call chain). Same class twice: lead design corrections DC-C5SSE-COUNT (the writer meters rows changed and value bytes written on every group-path statement, no aggregate over any history table) and DC-C5SSE-SPACE (the preflight charges only newly written bytes; sealed objects neither charged nor deleted), with R-203/R-351/R-352 as DC-C5SSE-END (bounded reconciliation inside the 1 s end budget) |
| Fix 2 | Claude | The three corrections as written; history-cost regression test (100 vs 50 182 events); 13/13 named mutants caught |
| Review 3 | Grok (A, writer, R-400..449), Pi (B, drain/END, R-450..499) | PASS (no critical/high). Medium R-450 (the committed process-end gap lost `unrecorded_upper_bound`, so an upper-bound count looked exact); lows R-400..403, R-451..455 |
| Fix 3 | Claude | Rebase onto main 2c87a50b with four semantic conflicts against S2-b' (held final answers' registration, its end gap, eviction, executor_lost drain finish) and a pin that a group holding a registration is metered whole; R-450 (the committed gap carries `unrecorded_upper_bound` with the reason, one host log line); lows R-401, R-403, R-451, R-452, R-453 (DB_BUSY fixture in one write, 20/20), R-455; 12/12 mutants caught |
| Review 4 (cap) | agy (R-500..549) | PASS. Rebase resolution compared per conflicted file with both parents; R-450 exact; developer mutants n1, n4, n5, no-floor, bytes-not-times-rows and the reviewer's m1, m2, m3, m5 (product), m6 caught; R-453's two DB_BUSY tests 10/10; core lib, app lib, product, agents and the bundle (1406 OK) green. Lows R-500 (the host-log test does not pin the attempt id or the stderr write: mutants rv-m4, rv-m8 survive) and R-501 (no test pins that a group of only already-stored parts skips the commit: rv-m7 survives) |

Lead decisions:
- The 500 ms bound, emit-based timing, the phase limits and `synchronous=FULL` are not changed by this slice.
- Fix 3's failure value is `reconciliation_failed: <error>` (label, colon, error text), as the doc states.
- R-452's n6 (an abort not awaited) is a known untested ordering: the race sits inside one drain poll on another
  worker, with no deterministic hook short of a product seam.
- S2-b''s end gap counts queued registrations as unrecorded although the end transaction writes them (main's semantics,
  observed by the fix-3 developer): carried to the FLAKE-25 fix, whose ruling is that the end transaction writes the
  queued-but-unwritten gap events.
- Lows deferred to the M4 low package: R-355, R-400, R-402, R-454, R-500, R-501 (round 4), and the developer's F3 notes.

Deviations (accepted):
- Fix 3 ran the bundle on the rebased head and the final head only (both OK), static before every commit: the slot
  queue was 66-120 minutes.
- The branch was rebased by the lead onto c1c9ea58 (before round 3) and onto e1a9887d (before this record, FLAKE-24
  only, test-only), `git range-diff` all `=` each time; fix 3's own rebase onto 2c87a50b was semantic and is what
  round 4 reviewed.

## Verification

- Lead rulings and the round-by-round account: `.hoh-dev/m4t03/c5-lead-decisions.md` (entries naming C5-SSE).
- Developer reports: `.hoh-dev/m4t03/c5sse-grok-final.txt`, `c5sse-fix1-grok-final.txt`, `c5sse-fix1b-grok-final.txt`,
  `c5sse-fix2-claude-final.txt`, `c5sse-fix3-claude-final.txt` (main repo); evidence under the worktree's
  `.hoh-dev/self-tests/m4t03/` (moved to `.hoh-dev/worktree-evidence/m4t03-sse/` after the merge).
- Reviews: `.hoh-dev/m4t03/c5sse-review-{a-codex,b-claude,a2-codex,b2-claude,a3-grok,b3-pi,a4-agy}-*` with their
  evidence directories.
- Release-form dry runs (component evidence): `.hoh-dev/m4t03/c5sse-after-release/`, `c5sse-fix2-after-release/`.
- Pre-pr: all ok on fix 3's head; again on this record's head before the push.
