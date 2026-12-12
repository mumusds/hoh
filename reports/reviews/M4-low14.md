# Review record: M4 low package 14 (getRun / ui_queries test precision, P-A5b)

## Low package 14 (lead summary)

Scope: the 10 items of package P-A5b of the M4 low inventory (`.hoh-dev/evidence/m4-low-inventory/inventory.md`),
branch `task/M4-low14` from main "M4-T10: S1 a torn cmdline read of an exiting git is the prefix of its complete argv,
never a different process (T10S1-CI-TORN)", rebased onto main "M4-T08: S3a review record (REQ-016)" before the record
(no conflicts). REQ-013 (AC-013-03), REQ-043. Tests and documentation only, plus one blank line in
`crates/hoh-core/src/persistence/commands.rs`.

| Role | Agent | Work |
|---|---|---|
| Developer | Grok | run 1 (the ten items) |
| Reviewer, round 1 | Pi (not the author) | LOW14-R-100..199, frozen read-only worktree `hoh-wt/m4-low14-review` |

One reviewer: the diff changes test files, ADR-041 and one blank line; it deletes no file and changes no process
lifetime, concurrency or getRun TCB behaviour (docs/19).

What run 1 delivered (per item: `.hoh-dev/self-tests/m4-low14/items.md` in the worktree; each item first checked to
still apply on the tree):
- **M4T06S2-701, stated:** ordered multiset equality fails on the real stream (one quiescent getRun at one H runs 117
  statements outside the inventory, 83 of them listed; every extra is a repeat of a listed statement). `whole_stream`
  and `variant_stream` are set membership plus at-least-once; the comments and ADR-041 limit 5 / `## M4 low14` say they
  compare neither order nor repeat counts, so a repeated listed statement stays green (the developer's mutant calling
  `run_live_attempts` twice survives: the stated limit). The item allowed narrowing the wording.
- **M4T06S2-703:** already fixed by "M4-T06: S3 fix1 101 104 green: register every matrix variant's conditional
  reads, the read-site table and the handler guard (REQ-014)" (`CONDITIONAL_READS` registers the round-only reads and
  the DC-CR046e state matrix exercises them); ADR pointer only.
- **M4T06S2-FIX3-L1:** needs a decision (see the lead decisions); no product edit in this package.
- **M4T06S2-FIX3-L2, -L3, CR046F7-01, stated:** `labelled_nodes` takes the caller's `artifact_of` (comment, unit test
  `low14_l2_evidence_label_follows_the_callers_artifact_of`, ADR-041); route/trace equality is asserted at the two live
  watermarks only (an older-H cursor and a REJECTED candidate are named as not covered); reads outside the named
  inventory stay covered per component (M4T06S2-700 stays open in P-A7b).
- **INT1-03, tested:** an Attempt alive at H stays in that getRun's `proof_held` until the next getRun and equals the
  `RunLiveAttempts` rows (`s3_low14_int1_03_attempt_alive_at_h_stays_listed_until_the_next_get_run`).
- **INT1-04, tested:** the hugging fixture's S1/S2 `RunLiveAttempts` rows are non-empty and equal; `proof_held` is
  empty and unchanged across before, reference and post (empty equality is stated as not proving the read reaches the
  output; INT1-03 covers that).
- **INT1-05:** the blank line before `run_live_attempts`'s doc, pinned by a test.
- **CR046I-800, tested:** the one-H oracle meta-test perturbs a same-value integer/float in both directions (56 <-> 56.0)
  when the value round-trips in 53 bits.

## Review (Pi, round 1): PASS

No existing assertion removed or loosened, no vacuous test, no overstated sentence, no hidden product change (byte diff
of `commands.rs`: one blank line). The reviewer re-derived the 117/83 fact (138 inner statements, 21 inventory, 117
outside, 83 listed, 69 unique, 0 unlisted), confirmed -703 by reading, and ran the developer's four mutants (three
killed, the stated 701 one survives) plus four of its own (INT1-03 live list, INT1-04 non-empty, 800 float direction,
INT1-05 blank line): all killed.
- LOW14-R-100 (low): `same_magnitude()` (s3_one_h.rs) relies on saturating `as` casts without an explicit 2^53 bound,
  so i64::MAX, u64::MAX and 2^64 pass the round trip and even integers above 2^53 pass despite the "53-bit" comment;
  only the meta-test's perturbation generator is affected -> M4 low backlog.
- LOW14-R-101 (low, question) = M4T06S2-FIX3-L1, below.

## Lead decisions

- M4T06S2-701: the stated limit is accepted (the item offered it; the wording is exact). A per-entry count bound was
  feasible but is not required by the item; it stays a possible tightening in the backlog note of P-A7b, not a finding.
- M4T06S2-FIX3-L1 / LOW14-R-101: no product change. `REJECTED` is the verification verdict over the whole candidate;
  `INVALID` is an integrity veto of evidence. A PASS row of the current, REJECTED candidate is a legal chain for that
  TEST until a successor is frozen (then it is orphan or stale by the existing rules); `broken` keeps meaning a missing,
  vetoed or failed link. Follow-up (M4 low backlog): one ADR-041 sentence stating this and a test pinning the label of
  a REJECTED current candidate's PASS row.
- One reviewer, one round: PASS with lows only; no fix round.

## Verification (self-test, not acceptance; no live agent started)

- Developer: red 701/800/INT1-05 (rc 101 each, for the stated reasons); slot sessions: ui_queries 74/0/3, m4t06_s2 21,
  persistence::commands:: 2; mutants; static 0; bundle 1699 OK (3 skipped) on the red tree and on the final head (lane
  2).
- Reviewer (one slot session, evidence `.hoh-dev/m4-low14/review-pi-evidence/`): ui_queries 74/0/3, m4t06_s2 21/0,
  persistence::commands:: 2/0, eight mutant cells as above. Its bundle ran on a `git archive` export: 0 failures, 3
  skips, 5 errors in test_m4measure from the export's missing `.git` (expected there; the developer's and the record
  commit's bundles ran in a checkout).
- pre-pr on the record commit: see the PR.

## Commits (cite by subject)

- M4: low14 red: 701 repeated statement, 800 missing 56/56.0, INT1-05 blank line (REQ-013, REQ-043)
- M4: low14 701 800 INT1-03 INT1-04 INT1-05 L2 L3 CR046F7-01: getRun test precision (REQ-013, REQ-043)
- M4: low14 review record (REQ-013, REQ-043)
