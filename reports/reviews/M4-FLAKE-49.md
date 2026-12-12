# Review record: FLAKE-49 (the T10 S1 control test's cmdline read torn across an exec)

## Lead summary

Trigger: PR #252's CI (run 48989363462, product-app) failed `ui_queries::s1_control`'s control test: the in-test /proc
poller read a git child's cmdline while the child was between fork and exec; the read was the first 32 bytes of the
HOST's own argv followed by git's argv from byte 32 on, so the child was classified as no workspace git read. The
earlier ruling T10S1-CI-TORN (a torn read is a byte-prefix of the complete argv) did not cover a tear ACROSS the exec:
the same class a second time, so the lead wrote the binding design correction DC-T10S1-EXECTEAR
(`.hoh-dev/m4t10/lead-notes.md`, the developer brief `.hoh-dev/dev-tasks/m4-flake49-pi.json`):
- D1: a read R is consistent with the complete argv A if R is a byte-prefix of A, or an exec tear O[:k] + A[k:len(R)]
  with 1 <= k <= len(R) and len(R) <= len(A), where O is the host's own cmdline, now recorded in the probe facts.
- D2 (as amended, below): how A is selected from the reads and git's trace2 start argv T of that pid.
- D3: nothing else loosened (`children_verdict` and every other rule unchanged).

Amendment 1 (`.hoh-dev/m4t10/dc-t10s1-exectear-amend1.md`, after FL49-R-100): the original D2 ("the longest read that
is not itself an exec tear") could not be evaluated before A is known. D2' replaces it:
- (a) T present: every non-empty read must be consistent with T; the selected argv is the longest non-empty read that
  is a byte-prefix of T, else T.
- (b) T absent: the selected argv is the unique candidate, among the non-empty reads that are not byte-prefixes of O,
  with which every non-empty read is consistent; otherwise None.
- Empty reads are ignored.

Branch `task/M4-FLAKE-49` from main "M4: low15 review record (REQ-064)", rebased onto main "M4-T10: S2-A review record
(REQ-064)" before round 1 and onto main "M4: low17 review record (REQ-011, REQ-014, REQ-064)" before this record
(range-diffs all '='). REQ-064. One file: `crates/hoh-app/tests/ui_queries/s1_control.rs` (a test harness; no product
code).

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | agy gemini-4-neon-high, FL49-R-100..199 | the slice (2 commits) | FAIL: high R-100, medium R-101, low R-102 |
| 2 | agy gemini-4-neon-high, FL49-R-200..299 | fix 1 (2 commits) | PASS: low R-200 |

Authors: the DC and its amendment by Claude (lead), the code by Pi (slice and fix 1). The reviewer is neither. One
reviewer: a test-harness change with no file deletion, process lifetime or concurrency change.

## Round 1 (agy): FAIL

- FL49-R-100 (high): `selected_argv` filtered candidates with `is_exec_tear(bytes, bytes, own)`, which reduces to
  "the read's first byte equals the host's first byte" (2,860/2,860 probe cases). Effects: with trace2, a truncated
  non-tear read sharing the host's first byte (an absolute `/usr/bin/git` against a `/...` host, or `git` against a
  `g...` host) was replaced by T (looser than the DC); without trace2, complete reads sharing the first byte were
  refused; an empty read could be selected. Root cause: the DC's D2 text. -> amendment 1.
- FL49-R-101 (medium): no test pinned "a strict prefix with T stays the prefix" or a same-first-byte argv; mutants RM5
  (always T when present) and RM10 (reversed prefix check) survived.
- FL49-R-102 (low): the call-site comment still stated T10S1-CI-TORN only.

## Fix 1 (Pi) and round 2 (agy): PASS

Fix 1 implements D2' (the read-against-itself filter removed), adds five tests (four red on the slice head; the
reversed-prefix guard passes there and kills RM10) and updates the comment. The reviewer's 2,013-case differential
probe: 0 looser than the DC, 0 false rejects; against the main before the slice: 655 same, 272 stricter as ruled,
1,086 looser as ruled (the exec tears D1 accepts). 18 of the reviewer's 19 mutants killed (the developer's 8, RM5,
RM6, RM10, the old first-byte filter and more).

On "distinct" in D2'(b) (asked by the lead): the reviewer proved that consistency is a partial order on byte strings,
so two byte-distinct candidates can never both be consistent with each other (also checked exhaustively on a 3-letter
alphabet: 1,727,880 antisymmetry and 340,470 transitivity cases, 0 violations). The fixer's de-duplication by argv value
equals de-duplication by bytes for every argv /proc can produce, and on a hand-made input with an embedded NUL it
fails closed (None) instead of depending on the read order. Kept as written, with the proof in a test comment.

- FL49-R-200 (low): no `[A, A]` case without T, so a mutant removing the candidates' de-duplication survives; the call
  site already de-duplicates the reads. -> M4 low backlog.

## Lead decisions

- Round 2 passes (no critical, high or medium); FL49-R-200 deferred as a low.
- The amendment's root cause was recorded: a selection rule must be computable from the recorded facts alone, never
  defined through the value it selects (lesson candidate for docs/24).

## Verification (self-test, not acceptance; no live agent started)

- Slice (Pi): 6 unit tests, 4 red on the base; the control test 5/5; `ui_queries` whole 81 passed, 3 ignored; 3
  mutants killed; static and bundle before both commits.
- Fix 1 (Pi): 11 unit tests green; the control test 3/3; `ui_queries` whole 86 passed, 3 ignored; 8 mutants killed;
  the reviewer's probe re-run (1,886 cases) with no case outside the rule; static and bundle before both commits.
- Round 2 (agy): the control test 2/2 at the head; its probe and mutants above. Evidence
  `.hoh-dev/m4t10/flake49-review-agy-evidence/`, `.hoh-dev/m4t10/flake49-rereview-agy-evidence/`; developer logs
  `.hoh-dev/self-tests/m4-flake49/` of the worktree (moved to `.hoh-dev/worktree-evidence/m4-flake49/` after the
  merge).
- Record commit: bundle and pre-pr, see the PR.

## Commits (cite by subject)

- M4: FLAKE-49 red: DC-T10S1-EXECTEAR selected_argv unit tests (REQ-064)
- M4: FLAKE-49 handle exec-torn cmdline reads per DC-T10S1-EXECTEAR (REQ-064)
- M4: FLAKE-49 fix1 red: DC-T10S1-EXECTEAR amendment 1 selected_argv tests (REQ-064)
- M4: FLAKE-49 fix1: implement DC-T10S1-EXECTEAR amendment 1 D2' (FL49-R-100, R-101, R-102) (REQ-064)
- M4: FLAKE-49 review record (REQ-064)
