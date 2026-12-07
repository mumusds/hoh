# Review record: M4 flaky test FLAKE-22 (m4_backfill rotation variants' torn-line check)

## Lead summary

m4_backfill_resume_checkpoint_first_attach_after_rotation failed once in the S3b rebase pre-pr on main
"M4-T06: S4 review record: fix round 10, FLAKE-20": every check true and status PASS except resume.py's
`no_torn_lines` (`rec['torn'] == []`). Status PASS meant `attribute()` had accepted the one torn fragment, which
ADR-042 decision 3 allows only between the killed identity's last record and the restarted identity's first record
(the kill boundary). The variants' check was stricter than the ADR in the wrong place. A test defect, no product
change.

Mechanism (developer's evidence, confirmed by the reviewer): in first_attach_after_rotation the kill window lies at
segment-2 offsets 508-1198 (no 4096 boundary in it), so a page-cut short write cannot occur there. The host's
diagnostic `writeln!(std::io::stderr(), "{line}")` issues the text and the newline as two write(2) calls (strace); a
SIGKILL between them leaves the diagnostic unterminated in front of the restarted host's begin: one torn prefix at the
kill boundary. Page-cut tears are real too (forced 10 times, all 4096-aligned, all inside the kill window). The
std stderr mutex keeps lines whole between threads, and one host writes host.log at a time, so the split is not a
product defect elsewhere.

| Step | Who | Result |
|---|---|---|
| Evidence and fix | Claude (developer) | `no_torn_lines` replaced in the rotation variants by `rotation_checks()`: (a) no torn fragment at or across a segment boundary, (b) at most one, placed by `attribute()`'s own kill boundary (`kill_boundaries`/`place_torn` extracted from `attribute()`, behaviour unchanged), (c) each forced-rotation begin is a record that crosses that segment's end (`MIN_BEGIN` = the shortest begin the grammar accepts). Red: a legitimate kill-boundary tear refused only by `no_torn_lines`. Green: bundle, the six m4_backfill tests, 15/15 repeats; pre-pr all ok |
| Review | agy, FLAKE22-R-100..103 | PASS; mediums 100 (mutants M6 crossing arithmetic, M7 left segment edge, M9 identity filter survive: edge cases missing), 101 (record.json is written with sort_keys, so re-evaluating a saved record pairs forced rotations with the wrong begins when the restarted pid sorts first); lows 102 (`attribute()` reads one-shot kills/torn twice), 103 (a negative segment order indexes from the end) |
| Fix r1 | lead | all four: begins in `rec['identities']` order, `0 <= k`, `attribute()` materialises its inputs, edge-case tests (a begin at or after the segment end, a begin before the prefill end, a tear starting exactly at a rotation, a negative order over three segments, an identity outside the clone, one-shot inputs, the observed diag-newline tear); docstring names both mechanisms (developer's FLAKE22-3). Red: R-101 and R-102 cases; green: BackfillLogReader 14/14; mutants M6, M7, M9, M10 (`0 <= k` dropped), M11 (offsets order) each caught |

Lead decisions:
- The checks are exact, not weaker: the only case newly accepted is ADR-042's one tear at the kill boundary; a tear at
  or across a rotation, a torn crossing begin and two tears stay refused. Refusing a kill-boundary tear that touches a
  segment boundary is deliberate: these variants' kill windows never contain one, and what they prove is that the
  rotation never tears a line.
- ADR-042's mechanism sentence names only the rotation's writes; its position rule already covers the diag-newline
  case, so the ADR text is not changed (developer's FLAKE22-2).
- Pre-existing, unchanged: the variants' crossing heuristic `b + 100 > hi` (FLAKE22-5).

## Verification

- Developer report: `.hoh-dev/flake22/flake22-claude-final.txt` (main repo); evidence under the worktree's
  `.hoh-dev/self-tests/flake22/` (force_tear, strace, kill-window lines, repeats).
- Review: `.hoh-dev/flake22/review-agy-final.txt`, `review-agy-report.json`, probes and mutants in
  `.hoh-dev/flake22/review-agy-scratch/`.
- Lead fix r1: `.hoh-dev/self-tests/flake22/lead-r1/` (red, green, mutations, static, bundle and the six tests, pre-pr).
