# Review record: FLAKE-42 (the fast Esc/Enter pair's arrival gap exceeds its bound under load)

## Lead summary

Trigger: `tui_pty`'s `direct_names::s1_keyboard_escape_timing_all_scopes` failed twice for the same reason: the 20 ms
fast pair's measured arrival gap was 33.0 ms (`esc-list`, the lead's S2-e pre-pr, beside two other builds) and then
36.4 ms (`esc-editor`, PR #253's CI run 48995935181) against `FAST_PAIR_BOUND` = 30 ms. The bound is the precondition
of the fast-pair sub-case (T07S3B-R-203), not a product property: while the application is stopped, a descheduled test
thread can write CR more than 30 ms after ESC arrived, and the harness then failed although the product was never
asked anything. Two occurrences, so the lead wrote the binding design correction DC-FLAKE42-INCONCLUSIVE (in the
developer brief `.hoh-dev/dev-tasks/m4-flake42-codex.json`):
- D1: an attempt whose measured arrival gap is >= `FAST_PAIR_BOUND` is INCONCLUSIVE: no product assertion is made on
  it and it never counts as a pass; it is finished cleanly and the whole sub-case is retried from a fresh client and
  fresh state, at most `MAX_FAST_PAIR_ATTEMPTS` = 5 attempts.
- D2: the first conclusive attempt (requested <= gap < bound) runs every existing product assertion unchanged; a
  product failure fails at once and is never retried; a gap shorter than requested stays a hard failure, never retried.
- D3: all attempts inconclusive -> FAIL listing every gap (never skipped, never PASS); every attempt is printed on
  stderr with its label, number and gap.
- D4: nothing is loosened: the 30 ms bound, the 0 ms single-write branch, the 50/100/500 ms slow branches, the
  Enter+ALT decode assertion and every assertion after it stay.

Branch `task/M4-FLAKE-42` from main "M4-T10: S2-A review record (REQ-064)", rebased onto main "M4: low17 review record
(REQ-011, REQ-014, REQ-064)" before the review (range-diff 2/2 '='). REQ-015 (AC-015-02). Test files only:
`crates/hoh-app/tests/keyboard/mod.rs`, `crates/hoh-app/tests/s5/mod.rs`, `crates/hoh-app/tests/direct_names/mod.rs`.

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Pi, FL42-R-100..199 | the slice (2 commits) | PASS, no findings |

Authors: the DC by Claude (lead), the code by Codex gpt-6.3-astra. The reviewer is neither. One reviewer: a test-harness
change; the retried attempt's process handling reuses the existing fixture teardown (no product process lifetime
change).

## Round 1 (Pi): PASS

The reviewer checked D1-D4 against the code: an inconclusive attempt closes its client and returns before the Alt
decode wait and every product check; only a conclusive attempt returns success; `gap < requested` and any product error
propagate at once; the loop makes at most 5 attempts and the exhaustion error lists all gaps. Fresh state per attempt:
S1 drops the old fixture (its host shut down, its temp dir removed) and rebuilds it; S5 builds a new runtime, world,
host, recording agent and client. `Stopped` resumes the application on drop and `close` waits for exit 143 and checks the
terminal restoration. The delayed CR is a test-only argument (`Duration::ZERO` on every real path; 40 ms only on attempt
1 of the new PTY regression). Every pre-existing assertion compared one by one: unchanged.

Cells: the 5 policy tests and the PTY retry test (attempt 1 at 40.05 ms inconclusive, attempt 2 at 10.02 ms
conclusive); `s1_keyboard_escape_timing_all_scopes` 3 times; both `s5` picker tests; the whole `tui_pty` target 179
passed, 0 failed, 1 ignored; 0 leaked `hoh __host` processes. Mutants (7, all killed by a named test): retrying a
product failure, an inconclusive attempt counted as a pass, `MAX` 6 and 4, the `gap < requested` failure dropped,
`gap > FAST_PAIR_BOUND` instead of `>=`, and the reviewer's own: one client reused across attempts.

## Lead decisions

- Round 1 passes (no critical, high, medium or low).
- The class (a timing precondition checked as a product assertion) is closed for this sub-case by D1-D4; a later
  occurrence with every attempt inconclusive fails loudly with its gaps, never PASS.

## Verification (self-test, not acceptance; no live agent started)

- Developer (Codex): 6 new tests red on the base for the stated reasons, then green; 6 mutants killed;
  `s1_keyboard_escape_timing_all_scopes` and both `s5` picker tests 5 times each on the head; the whole `tui_pty` target
  172 passed, 0 failed, 1 ignored; clippy, fmt, static; the bundle before each commit; candidate
  `CAND-c20a6e72a6e10c2b48440f2179afcc5318f0b94ea30d8aa40e9eaaa929f8192e` at the pre-rebase head. Evidence
  `.hoh-dev/self-tests/m4-flake42/` of the worktree (moved to `.hoh-dev/worktree-evidence/m4-flake42/` after the
  merge).
- Reviewer (Pi): `.hoh-dev/m4-flake42/review-pi-evidence/` (`slot_summary.tsv`).
- Record commit: bundle and pre-pr, see the PR.

## Commits (cite by subject)

- M4: FLAKE-42 red: reproduce late Esc/Enter arrivals and pin retry limits (REQ-015)
- M4: FLAKE-42 retry only inconclusive fast Esc/Enter arrivals (REQ-015)
- M4: FLAKE-42 review record (REQ-015)
