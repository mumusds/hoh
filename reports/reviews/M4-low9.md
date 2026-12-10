# Review record: M4 low package 9 (object GC, host log, artifact Range, the terminal-width measurer)

## Low package 9 (lead summary)

Scope: the lows of M4-T03 slice 4 (object GC, host log, artifact Range; REQ-064) and of M4-T07 S4a (the terminal-width
measurer; REQ-015). Developer: Pi (two sessions). Reviewers, round 1: Claude (half A, object GC deletion safety) and
Grok (half B, host log, Range, measurer); the package deletes objects and changes a stderr/thread lifetime, so it had
two complementary reviewers. Fixer: Grok. Re-reviewer: Claude. No reviewer was an author of what it reviewed.

What was delivered (per-item record: the worktree's `.hoh-dev/self-tests/m4-low9/items.md`):
- **M4T03S4-202:** the sweep resolves a manifest that appeared or changed after the mark, up to 64 documents, instead
  of failing the round. A document it cannot resolve keeps every orphan.
- **M4T03S4-203, -208:** an object diagnostic is reported once per round, and a repeated one once per process and
  project. Later rounds print a count.
- **M4T03S4-205:** the artifact route's Range unit is case-insensitive.
- **M4T03S4-206:** the host log drain restores fd 2 on every exit but a completed drain.
- **M4T03S4-211:** the log re-partition reads only the kept tail.
- **M4T03S4-213:** the GC verification test proves that the verification does not hold the writer, and that the round
  makes exactly one verification call, before the release.
- **T07S4A-300, -302, -400, -401:**
  - the measurer names its argument in every refusal of an output directory;
  - regenerate.py refuses before it writes anything when there is no git checkout or the slot is held;
  - the measurer's last-column and pane-capture checks gained the tests their mutants needed;
  - `wrapped_wide` needs a span of at least 2 and a paired continuation.
- **T07S4A-301:** README text (recovery after SIGKILL).
- **T07S4A-402:** already fixed on main, re-run.
- **M4T03S4-403 (medium), decision (i):** today's behaviour is the spec's conservative reading:
  - AC-064-03 "解析失败保留诊断";
  - CR-028 §5 "未知载荷/解析失败保护可能涉及的对象并诊断";
  - REQ-064's failure mode "GC 无法确定安全时保留".

  No code change. docs/05 states the behaviour and the recovery path.
- **M4T03S4-209 (mark not cancellable):** deferred to the M4 low backlog with the developer's sketch. It needs a stop
  token through Store, beyond this package's files.
- **LOW9-DEV-1:** the developer's red and green of each item share one commit, because the bundle lane admitted one
  bundle per commit. The reviewers re-derived red by reverting each item's product hunk.

| Round | Reviewer | Diff | Verdict |
|---|---|---|---|
| 1 A | Claude, LOW9-R-100..199 | the package, object GC half | FAIL: one high (a test gap), four lows. |
| 1 B | Grok, LOW9-R-200..299 | the package, host log / Range / measurer half | PASS: one medium, two lows. |
| 2 | Claude, LOW9-R-300..399 | fix round 1 | PASS: three lows. |

Round 1 findings:
- **LOW9-R-100 (high, test gap; the product was right):** the only test of a late manifest resolved in the sweep put
  no reference in it. So mutant M202b (late document digest-checked, contents not walked) passed the whole observability
  target, and an orphan referenced only by a late manifest could be deleted unnoticed. Rated high by the M4T03S4-200
  precedent: a deletion-safety invariant without a test that can catch it.
- **R-101 (low):** an object row was marked as listed at mark time. A round whose report was then lost never showed
  the path.
- **R-102 (low, doc):** docs/05 overstated where an unparsable report root comes from.
- **R-103 (low):** an always-true assertion in the 213 test.
- **R-104, R-105 (low, not measured):** the sweep's late documents have no total-byte budget, and diagnostics are
  de-duplicated in O(n·m). Both go to the M4 low backlog.
- **R-200 (medium):** `fallback.try_clone().ok()` dropped the drain's stderr guard when dup failed (fd table full),
  so a read error left fd 2 on a pipe with no reader. The lead verified it at `log.rs`.
- **R-201 (low):** no test pinned that a drain ended by EOF leaves fd 2 alone.
- **R-202 (low):** `wrapped_wide`'s two conjuncts were not pinned one by one.

Lead decisions (`.hoh-dev/m4-low9/lead-decisions.md`):
- Half A fails on R-100, so there is a fix round for both halves, with one fixer.
- The fixer is Grok, not Pi and not the Claude reviewer. The re-review goes to Claude, the fix diff only.
- R-101..R-103 and R-200..R-202 were fixed in the same round. R-104 and R-105 go to the backlog.

Fix round 1 (Grok), commits "M4: low9 fix1 red: late manifest names orphans; unreported round must list the path;
collector still verifying ...", "M4: low9 fix1 list retained objects after the report is delivered ...", "M4: low9
fix1 red: stderr stays restored when dup fails; eof leaves fd 2 ...", "M4: low9 fix1 borrow the held stderr fallback
in the drain guard ..." and "M4: low9 fix1 pin both wrapped_wide conjuncts ...":
- Product code changed only in `gc.rs` (an object is marked listed after its report is delivered) and `log.rs` (the
  guard borrows the fallback the caller holds, so no dup can fail).
- The fixer's static and bundle runs passed on the committed bytes (1506 tests, OK). Its slot cells did not run, so
  the re-reviewer ran them.

Round 2 (Claude), PASS, report `.hoh-dev/m4-low9/review2-claude-final.txt`:
- All seven items were confirmed resolved, each by red and green and by mutants. One batched slot session ran 57 cells.
  - Red: gc.rs from before the fix fails "path was never reported"; log.rs from the red commit fails "stderr still
    pointed at the pipe".
  - The fixer's 11 mutants were all killed. Of the reviewer's 12, 10 were killed.
  - Whole targets on the fix head: observability 45, `host::log::tests` 6, hoh-client `width::` 47, hoh-core
    `test_064_03` 3.
- R-101's delivery semantics: a path is marked only where the report returns to the host. A failed batch drops the
  whole report and marks nothing.
- R-200's borrow outlives the guard, and every exit path of the drain is covered.
- The EMFILE child test lowers RLIMIT_NOFILE only in its env-gated child.
- Nothing was loosened: the only removed assertion was the always-true one.
- Lows:
  - LOW9-R-300: the new `!collector.is_finished()` assertion sits before `barrier.release()`, so a regression hangs to
    the timeout instead of failing;
  - R-301: the two other marking paths (every batch; roots changed) have no test of their own; G2 and G4 survive;
  - R-302: the child-process tests' parents check only the exit status, so a renamed child passes vacuously.

  All three go to the M4 low backlog (docs/19: lows deferred by default; each is a test-quality item, and the product
  is correct on the head).

## Rebase

The branch was rebased onto main before round 1 (range-diff all "=") and again before this record (see the PR
description).

## Verification

- Developer and fixer reports: `.hoh-dev/m4-low9/developer-pi-final.txt`, `developer-pi-b-final.txt`,
  `fix1-grok-final.txt`. Self-tests are under the worktree's `.hoh-dev/self-tests/m4-low9/` (items.md, cells.tsv,
  logs/, fix1/), moved to `.hoh-dev/worktree-evidence/m4-low9/` after the merge.
- Reviews: `.hoh-dev/m4-low9/review1-claude-final.txt` and `review1-claude-evidence/`, `review1b-grok-final.txt`,
  `review1b-grok-report.json` and `review1-grok-evidence/`, `review2-claude-final.txt` and `review2-claude-evidence/`.
- Pre-pr runs on the commit that adds this record (result in the PR description).
