# Review record: M4-T03 slice C5-FIX (the wrapped integration path, noise proof, cleanup, measurement CPU isolation)

## Why this slice

The first wrapped run of C5 step 2 (`m4measure exclusive --feasibility -- cargo-tests.sh integration`) passed
debug_integration in 1639 s but stopped at `test_results --check-stdout` (the m4_setup driver printed to stdout) and the
guardian's verdict was NOISE: the product's own hosts run in transient `systemd-run --user --scope` units outside the
registered tree, and tests start transient services without a scope. Both were defects of a path no earlier run had
exercised. Developer: Claude (one session per round). Process lifetime, cgroups and file handling: two reviewers per
round.

## Rounds

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 A | Grok, C5FIX-100..149 (proof, guardian) | FAIL: highs 100 (an unreadable cgroup.procs let an incompletely read scope count as proven), 101 (the member's cgroup was read once before the two ancestry passes); medium 102 (a proven path stayed proven after the path got a new inode); lows 103, 104 |
| 1 B | Claude, C5FIX-200..249 (cleanup, lifetime); replaced a Codex session stopped by its provider's content filter | PASS; mediums 200 (sights keyed by path while the cleanup proves by inode; = 102), 201 (a first-sight registration persisted after the log); lows 202-206 |
| 2 A | Claude, C5FIX-350..399 | FAIL: highs 350, 351 (the CPU isolation inside the wrapper's lifetime left restrictions behind on death and signal paths), 355 (the new two-pass sampler loosened the noise observation); mediums 352-354, 356; lows 357-361 |
| 2 B | Grok, C5FIX-300..349 | FAIL: highs 300 (set-property took effect before the record was on disk), 301 (= 350); mediums 302, 303; low 304 |
| 3 A | Grok, C5FIX-400..449 | FAIL: high 400 (the operator tool's interrupted apply killed only sudo; the root systemctl could still apply after the rollback removed the intent file); mediums 401, 402; low 403 |
| 3 B | Claude, C5FIX-450..499 | PASS; lows 357 residual, 450, 451 |
| 4 (cap) A | Claude, C5FIX-550..599 | PASS; 357, 450, 451 and 402's wrapper side closed (357 and 402 reproduced end to end on the real guardian and wrapper with the test lock seams); lows 550 (systemd prints a non-contiguous AllowedCPUs space-separated), 551 (a second Ctrl-C during restore skipped status), 552 (unreaped_groups not validated) |
| 4 (cap) B | Grok, C5FIX-500..549 | PASS; mediums 500 (a second signal while the unreaped group is written), 501 (a reused pgid kept restore waiting) |

Lead decisions:
- Fix round 1 also carried C5-FIX2: a per-execution marker (HOH_M4_ORIGIN) proving transient services the measured run
  starts, objects keyed by (path, dev, ino), the registration persisted before anything else, vanished tasks recorded.
- Round 2: the isolation findings (350-354, 300-303) were one class: changing machine state inside the measured
  wrapper's lifetime makes every death and signal path a restore obligation. Design correction DC-C5-ISO: the CPU
  isolation leaves m4measure and becomes an operator tool (`scripts/dev/measure_isolation.py status|apply|restore`
  with a durable intent file) run before and after step 2 per docs/19; m4measure only observes and records the
  AllowedCPUs of the non-measurement units. 355: fail closed (a task gone before its cgroup read counts as load).
- Round 3: fix round 3 put each sudo/systemctl call in its own process group, waited for the whole group before any
  rollback, kept the intent while a group was not reaped, and turned step 2 into a script that restores on every
  path. The lead checked on this machine that sudo-rs 0.2.13 keeps its root child in sudo's process group and session
  when stdin is /dev/null (the fix's premise).
- Round 4 is the cap: no critical or high on either side, so C5-FIX passed. Its mediums 500 and 501 and the lows
  550-552 were fixed red first on the reviewers' own scenarios (fix round 4) and checked by the lead without another
  round: the diff read, test_measure_isolation 21 OK and test_m4measure's C5Fix classes green on an export of the
  fix-4 head. The developer's pre-pr on that head passed every stage.
- Lows 357-361 residuals, C5FIX4-R1..R5 (hidepid, forked children of a recorded group, intents written by the fix-3
  tool, real sudo paths only through stand-ins, Rust covered by pre-pr) go to the M4 low package; C5FIX-361 was
  already there.
- Next: C5 step 2 is rerun by the lead on the merged code under docs/19's procedure (status, apply, exclusive,
  restore, status).
