# Review record: FLAKE-63 (the T10 S1 control test's only cmdline read of a git child was a 32-byte prefix)

## Lead summary

Trigger: low22's pre-pr (`.hoh-dev/m4-low22/final/pre-pr.log` l.26276-26290 in the main checkout) failed
`ui_queries::s1_control`'s control test `t10s1_control_run_during_first_backfill_answers_202_persists_and_dispatches_nothing`
at `children_are_workspace_git_reads`. A git child's only non-empty /proc cmdline read was a 32-byte prefix of its
argv, while git's trace2 start event of that pid held the complete argv. Amendment 1 of DC-T10S1-EXECTEAR selected
"the longest non-empty read that is a byte-prefix of T", which was that prefix, so the child classified as no workspace
git read.

This is the third time for the same class (T10S1-CI-TORN, FLAKE-49 with amendment 1, FLAKE-63), so the lead wrote
amendment 2 (`.hoh-dev/m4t10/dc-t10s1-exectear-amend2.md`), binding. It replaces D2'(a) with D2'': when trace2's start
argv T of the SAME pid is present and every non-empty read is consistent with T (D1), the selected argv is T, and any
inconsistent read gives None. D2'(b) (no T) is unchanged, and so are D1, D3, empty reads ignored and the stated
pid-reuse limit. Consequence 2 reverses amendment 1's consequence 1: with T present, `[P]` now gives `Some(T)`, a
DC-ruled change of the assertions that encoded the old rule.

Branch `task/M4-FLAKE-63` from main "M4-T05: toolstream A: FLAKE-59 fix review record (REQ-011)". REQ-064. Two files:
`crates/hoh-app/tests/ui_queries/s1_control.rs` (a test harness; no product code) and
`docs/m4-fixture-verification.md` (the D2'' sentence).

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Codex gpt-6.3-astra, FL63-R-100..149 | the slice (2 commits) | PASS: mediums R-100, R-101 (deferred, see below) |

Authors: the DC and its amendments by Claude (lead); the code by Pi. The reviewer is neither. There is one reviewer,
because the change is a test harness with no file deletion, process lifetime or concurrency change.

## Slice (Pi)

- Red, "M4: FLAKE-63 red: selected_argv D2'' vector and amendment-2 assertions (REQ-064)":
  - a new test with the FLAKE-63 vector (a 32-byte prefix and T of the same pid) expects `Some(T)` and
    `workspace_git_read == "status"`;
  - a new test checks that another pid's trace2 is not used;
  - the DC-ruled reversal applies to two existing tests: `t10s1_exectear_amend1_t_present_strict_prefix_returns_prefix`
    (two assertions) and `t10s1_exectear_amend1_same_first_byte_as_host_own` (one assertion), `Some(P)` -> `Some(T)`.
- Fix, "M4: FLAKE-63: selected_argv D2'' returns trace2 start T when all reads consistent (DC-T10S1-EXECTEAR
  amendment 2) (REQ-064)": `selected_argv` implements D2''; `traced_argv_for_pid` matches the full pid; the call-site
  comment and the docs sentence state D2''.

## Round 1 (Codex): PASS

The reviewer checked, against the DC:
- T is taken only for the same pid (the full hex value after the sid's last `-P`, compared as a number).
- Every non-empty read is checked with D1.
- D2'(b) is byte-identical to the base.
- The reversal covers exactly the three assertions named above. 65 existing assertions are unchanged, and the red and
  fix commits' assertions are identical.
- The red tree fails 3 of the 19 unit tests, the ones expected; the head passes all 19.
- Mutants: the DC's three (the longest-prefix rule restored, the consistency check skipped, another pid's T) and the
  empty-read case are killed by named tests.
- D2'' loosens nothing in the control test's combined verdict: a read contradicting T, a traced non-workspace git and
  an untraced torn git are each refused.
- In one slot session, the control test ran 5/5 green. Run 4 itself met a FLAKE-63-like 32-byte tear (`rev-parse HEAD`)
  and classified it correctly.
- `ui_queries` whole: 97 passed, 3 ignored. `ui_glyph_inventory`: 35 passed.

Mediums, both test-strength risks with correct behaviour on the head:
- FL63-R-100: a mutant that checks only the first non-empty read survives the 19 unit tests. The reviewer's probe
  `[P, inconsistent]` kills it.
- FL63-R-101: a mutant that matches the pid by hex prefix survives. The reviewer's probe, a short pid against a longer
  pid with the same prefix, kills it.

Lead ruling: both deferred to the M4 low backlog. AC-064-01's observable behaviour is correct, and the DC's mutants are
killed by the package's own tests. The next low package that touches `s1_control.rs` adds the reviewer's negatives
red-first: `[P, inconsistent]`, `[inconsistent, P]`, and the same with empty reads between; the pid-prefix collision.
The two surviving mutants are the red.

## Evidence

Reports and evidence under `.hoh-dev/m4t10/` in the main checkout: `flake63-pi-final.txt`,
`flake63-review-codex-final.txt` and `flake63-review-codex-evidence/` (98 files, SHA256SUMS). The developer's
self-tests are copied to `.hoh-dev/worktree-evidence/m4-flake63/` when the worktree is removed.
