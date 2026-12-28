# M4 FLAKE-14: a stopped attempt's group was lost track of while /proc was scanned; FLAKE-125, 130, 134, 135 (tests)

Scope: REQ-041, AC-041-02; ADR-019 decision 8 (a group whose leader is reaped stays the attempt's only while two looks at it are at most `HELD_FOR`, 100 ms, apart), ADR-021 decision 8d. The /proc tracking mode, which a host without a delegated cgroup uses. No threshold changes.

Author: the lead (Claude). Reviewers: Grok, Codex, agy.

## FLAKE-14, a product defect (medium)

- Symptom: `a_group_is_watched_through_its_settle_however_slow_the_writes` now and then ended in `lease.lost_track`. It was closed on 2026-12-27 as a busy machine that did not run the thread. That was wrong.
- Cause: before a stop (`host/reconcile.rs`) and in every look of a cancel (`host/control.rs`) the host scans all of /proc for the attempt's processes outside its group. Nothing looked at the group meanwhile. The scan reads every process and may wait 100 ms for ending ones, which alone is `HELD_FOR`.
- Measured: 20 settles, a thread that asked for 5 ms never waited longer; all 13 scans over 100 ms lost the group, all 7 under it kept it.
- Effect for a user: on a busy machine the members a stopped agent leaves behind got no signal, and its slot stayed taken.
- Fix: the group is looked at every 20 ms while the scan lists, reads, sweeps, waits, follows parents and pins (`Outside::scan_beside`).
- Old against new, alternating under the same fork load, 12 runs each: old 16 tries lost and 4 runs failed, new none.

## Rounds

| Round | Reviewer | Result |
|---|---|---|
| 1, a first patch (ten tries instead of three) | Grok | PASS, 1 medium, 2 low (FL14-R-100 to R-102). Its own logs showed tries lost with no pause: the patch was withdrawn, the cause looked for again |
| 2, safety | Codex | No report: its content filter ended the session. Its evidence stands: R-200 (critical), R-201 (medium) |
| 2, coverage and tests | Grok | PASS, 1 low (R-300) |
| 3, safety, with the fixes of R-200 and R-201 | agy | PASS, 1 medium (R-400). It went through every loop and wait between two looks and gave each its longest time; this one was left |
| 4, the test of FLAKE-125 | Grok | PASS, 2 low (R-500, R-501) |

| Id (FL14-) | Severity | Disposition |
|---|---|---|
| R-100, R-101 | medium, low | Gone with the withdrawn patch |
| R-102 | low | The comment says what the wait is for |
| R-200 | critical | Fixed: a group seen empty has given its number back. Another group that got the number within 100 ms was taken for it and signalled. `Found` now keeps Empty for good. Never merged |
| R-201 | medium | Fixed: one process with very many threads and one with very many descendants were loops without a look |
| R-300 | low | Fixed: a test holds the look in the loop that pins |
| R-400 | medium | Fixed red-first, checked by the lead: a judgement of an unreadable process walks its parent chain (up to 4096 links, three times) without a look; now it looks at every link and before it reads the live attempts. What stays: one read of that small list that alone takes over 80 ms. The group is then lost track of as before: no signal, the slot kept, never a wrong signal |
| R-500 | low | Fixed: the test looks at the group also while it waits for the leader to be reaped |
| R-501 | low | Backlog, older than this change: the SIGTERM walk over a delegated cgroup may take up to 1 s without a look. The group is then watched by its number and ended by the cgroup |

Codex's four probes against the final code: all pass; the longest time between two looks fell from 203 ms to 21 ms.

## The tests' own races (test only)

- FLAKE-125: `a_group_that_churns_is_never_seen_empty_until_it_is` had been given ten tries, as if the machine had not run its thread. Measured: in each of 55 lost tries the test's own scan of /proc (163 to 264 ms) stood between two looks, and the thread's wait of 1 ms took at most 4.4 ms. The scans now run in a thread beside the looks and the retries are gone: every look must find the group held. Under one fork load the old test failed in 5 of 6 runs, all ten tries lost, and the new one passed 160 of 160. A product that calls a group empty by a scan fails it at the first look.
- FLAKE-130: the stand-in child ended before the test held its stdout (a zombie's fd directory is root's). It waits until the test has it.
- FLAKE-134, FLAKE-135: the tool's bound was set to 0.4 s, and on a busy machine the stand-in had not yet done what the test is about. One helper, `popen_until`, gives the probe back once it has. Every assertion and bound stays. With stand-ins 0.6 s late the old tests fail and the new ones pass.

## Verification

- Red first: each new Rust test fails without its part of the fix.
- The final code: clippy clean; hoh-app's library 425 passed; hoh-agents' library 628 passed (its file did not change after that run). Bundle and `scripts/dev/pre-pr.sh` on the head of the PR.
- Evidence: `.hoh-dev/flake14/` (`cause`, `fix`, `review1-grok-*`, `review2-codex-evidence`, `review2-codex-lab`, `review2-grok-*`, `review3-agy-*`).
