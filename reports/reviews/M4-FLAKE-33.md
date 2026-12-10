# Review record: FLAKE-33 (a /proc read that races a reap was taken for an inspection error)

## Lead summary

Why: typed S3's pre-pr run 1 failed `crates/hoh-app/tests/doctor.rs::slow_and_hung_commands_share_one_limit_and_stay_unknown`
with `Error: Os { code: 3, "No such process" }`. The test's cleanup asks `hoh_agents::identity::find` about an escaped
helper. `pidfd_open` succeeds, then `identity::start_id` reads `/proc/<pid>/stat`; a read that races the task's release
returns ESRCH, and `start_id` mapped only ENOENT to "no entry". The ESRCH became an `Err`, so `find` reported an
inspection error for a process that had simply exited. Every `find`/`ended` caller could see that spurious error in the
window.

The change:
- `crates/hoh-agents/src/identity.rs`: `start_id_from` and `reaped_from` read ESRCH like ENOENT (no entry); with no
  entry, the pidfd already held decides (`find_with_open`).
- `crates/hoh-client/src/signals/owned/descendants.rs` (the client's descendant sweep before signalling, CLT-1451): a
  scan that saw a descendant go no longer ends the sweep clean, in all three arms of the loop:
  - `start_id` finds no entry: the held pidfd's fdinfo decides (reaped: the scan is incomplete and the later table is
    read; otherwise the descendant cannot be confirmed: incomplete and alive);
  - `pidfd_open` answers ESRCH (gone before its pidfd opened): incomplete, not alive;
  - the start time names another process (the number was reused after a reap): incomplete, not alive, the pidfd let go.
  In each case the next scan reads the table that shows what the descendant forked as it exited.
- Test helpers with the same ESRCH class: the doctor test's `dying()` and the PTY and workspace test helpers.

Developer: Pi (red, fix, fix rounds 1 and 2).

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 A | Grok, FLAKE33-R-100..199 (soundness: the errno chain probed empirically, every product caller of start_id/reaped/find) | PASS; medium 100; low 101 |
| 1 B | agy, FLAKE33-R-200..299 (tests, mutants, the same flaw elsewhere, doctor determinism) | PASS; lows 200-204 |

The change concerns process lifetime (the identity of a process being reaped, used before signalling), so round 1 had
two complementary reviewers, both not Pi.

Lead decisions (`.hoh-dev/flake33/lead-decisions.md`):
- Round 1 passes: no critical or high finding.
  - R-100 (medium): in the descendant sweep, `Ok(None) => continue` dropped the pidfd, so a last descendant whose stat
    read met ESRCH ended the sweep clean and CLT-1451's later table was never read. Fixed red-first in fix round 1.
  - R-101 and R-201 (comments), R-200 (the new test's sleeping child and alive assertion), R-203 (the flaky doctor
    test's own `dying()` race and its stale comment: the test this task is about) and R-204 (the same ESRCH class in the
    PTY and workspace test helpers) were folded into fix round 1.
  - R-202 (missing unit seams for the unchanged `start_differs_in`/`running_with`) goes to the M4 low package.
- Fix round 1 (Pi, the author, not Claude) was checked by the lead, with no further round: red 3 tests for the stated
  reasons, then green; hoh-agents lib 425, hoh-client lib 568, doctor x10 and whole (28), tui_pty 151, workspace 18;
  4 mutants killed; static and bundles on the committed bytes.
- Same flaw elsewhere (docs/19 root cause): the developer's fix-1 report named two other arms of the same loop
  (`pidfd_open` ESRCH and a start time of another process) that also let a scan that saw its descendant go end the
  sweep. Fix round 2 (Pi), lead-checked:
  - six tests through `sweep_with` with the seams `AfterStat` and `reap`, red for the stated reasons (568 passed,
    exactly the six failed), then green (574 passed), doctor whole 28;
  - the four mutants prepared by the developer were run by the lead in one slot session on the fix commit, because the
    developer's session ended under the measurement marker: `a-continue` and `b-continue` (an arm back to a plain
    `continue`) were each killed by all three of their arm's tests; `a-alive` and `b-alive` (the descendant pushed to
    `alive`) were each killed by their arm's not-named-alive test; the tree was restored byte-identical after each
    (`.hoh-dev/flake33/fix2-mutants/`).
- FLAKE-34 (a bundle test, `test_m4measure` `work_scope` KeyError once on a loaded machine, out of this change's scope)
  goes to the flake backlog.

Commits (cite by subject; the rebase merge rewrites hashes):
- M4: FLAKE-33 red: a read of /proc/<pid>/stat that races a reap gives ESRCH, which start_id and reaped took for an
  inspection error
- M4: FLAKE-33 start_id and reaped read ESRCH (a read that found the process released since) as no entry; the pidfd
  decides
- M4: FLAKE-33 fix1 red / fix1 (FLAKE33-R-100, R-101, R-200, R-201, R-203, R-204)
- M4: FLAKE-33 fix2 red / fix2 (the two other arms of the sweep)

Not run here: the live checks (no agent change). pre-pr runs on the record commit before the PR.
