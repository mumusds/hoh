# Review record: M4 flake package B (FLAKE-71a, FLAKE-71b, FLAKE-78, FLAKE-80..84, FLAKE-87, FLA-R-104)

## What

Package B fixes the flakes found by the second pre-QA flake triage (`.hoh-dev/flake-triage2/facts.md`, Pi, research
only). One of them was a product defect.

FLAKE-71b (product, AC-010-03, ADR-021 decision 4) was the defect. In `submit_with`, a late retry that got no answer
outlived the 10 s window. It then replaced the host's last refusal (`DB_FULL`) with `GONE`; the red measured 14.6 s.

The first fix bounded every step by the one window end. Review round 1 showed that this reading was wrong, and the lead
wrote the design correction DC-FLAKE71B (`.hoh-dev/flakefix-b/dc-flake71b.md`, binding since 2026-12-17T08:10:10Z):
- E1: attempts start only inside the window.
- E2: each started attempt is awaited to its own start + 10 s, on every path (connect, write, headers, body).
- E3: the last attempt decides the outcome. A last attempt that gets no answer, after the host answered an earlier
  one, is ADR-041 decision 41's "结果未知、未确认受理".

Fix 1 recorded the outcome rule as the ADR-041 decision 40 supplement (2026-12-17, DC-FLAKE71B).

The other items are test-side:
- FLAKE-71a: the hold guard waits for the product's own bound and always lets the worker go.
- FLAKE-81, FLAKE-84 and FLAKE-87: failures name their own files and both replay halves; the frame barrier's timeout
  says what it saw.
- FLAKE-84 and FLFB1b-1: a killed guardian's run has two legal endings, and the test forces each.
- FLAKE-78, FLAKE-80, FLAKE-82 and FLAKE-83: deterministic recipes.
- FLA-R-104: X counts as ended.

The connect bound uses rustix's `net` feature (`crates/hoh-client/Cargo.toml`, same crate and version, one feature
added, `Cargo.lock` unchanged), so no helper thread is needed.

Commits (in order):
- 'M4: flakefix-b red: a late retry without an answer outlives the 10 s window and loses DB_FULL, the hold guard misses a worker inside the product's bound and keeps the hold, failures say nothing of their own files, X is taken as alive (FLAKE-71a, FLAKE-71b, FLAKE-81, FLAKE-84, FLA-R-104) (REQ-010, REQ-064)'
- 'M4: flakefix-b: the hold guard waits for the product's own bound and always lets the worker go, the failures say their files' ends, X is ended (FLAKE-71a, FLAKE-81, FLAKE-84, FLA-R-104) (REQ-010, REQ-064)'
- 'M4: flakefix-b: every attempt of a submission ends with its one 10 s window, and the host's last refusal outlives a retry cut off there (FLAKE-71b) (REQ-010)'
- 'M4: flakefix-b fix1 red: a last attempt the host commits after the window is reported as refused, an unanswered one is said as "nothing was written", a health answer in parts and a full listen backlog outlive their bound, a hold is nobody's before its wait (FLB-R-100, FLB-R-101, FLB-R-102, FLB-R-103, FLB-R-104, FLB-R-105, FLB-R-106) (REQ-010)'
- 'M4: flakefix-b fix1: every attempt started inside the window is awaited to its own 10 s, and one without an answer after an earlier one is an unknown result (DC-FLAKE71B; FLB-R-100, FLB-R-101, FLB-R-102, FLB-R-104) (REQ-010)'
- 'M4: flakefix-b fix1 tests: the hold guard owns its hold from the creation and says a release that failed, the frame barrier's timeout says what it saw, package B's lows (FLB-R-106, FLB-R-107, FLB-R-150, FLB-R-151, FLB-R-152, FLAKE-87) (REQ-010)'
- 'M4: flakefix-b fix1b red: a connect whose time ran out on a full listen backlog leaves its helper thread behind (FLB-R-102) (REQ-010)'
- 'M4: flakefix-b fix1b: a connect is bounded by the socket's send timeout, without a thread of its own (DC-FLAKE71B E2; FLB-R-102) (REQ-010)'
- 'M4: flakefix-b fix1b: FLAKE-81 names both replay halves' reasons (FLAKE-81) (REQ-010)'
- 'M4: flakefix-b fix1c: a killed guardian's run has two endings, and the test forces each (FLFB1b-1, FLAKE-84) (REQ-064)'
- 'M4: flakefix-b fix2: the interrupted connect is interrupted until it returns, so a restarted timeout fails (FLB-R-200) (REQ-010)'

Authors:
- Every commit: fresh Claude sessions, one per step (the package, fix 1, fix 1b, fix 1c, fix 2).
- DC-FLAKE71B and the rulings: the lead (Claude).
- Reviewers: Codex, Pi and agy, never Claude.

## Round 1 (two complementary reviewers, at 161b5e385)

| Half, reviewer, ids | Verdict |
|---|---|
| A, product client and PTY tests, Codex, FLB-R-100..149 | FAIL. Highs FLB-R-100 and R-101; mediums R-102, R-103, R-105, R-107; lows R-104, R-106. |
| B, diagnostics and the tool tests, Pi, FLB-R-150..199 | PASS. Lows R-150..R-153. |

The highs:
- FLB-R-100: cutting the last attempt off at the window end and reporting the last real 503 as the refusal is false
  when the host commits that attempt later. Codex reproduced it on a real PTY, host, client and SQLite: one screen
  showed `input.accepted`, `QUEUED` and "输入未接受", and the draft could be sent again.
- FLB-R-101: a health check without a registered Connection read with per-read timeouts, so a segmented answer took
  12.6 s.

The lead ruled the round in DC-FLAKE71B (above):
- R-100..R-107 and R-150..R-152 were fixed in fix 1.
- R-107 (the Ctrl+R S1 barrier timeout) got diagnostics only.
- R-153 was ruled no action until it recurs.

## Fix 1, fix 1b and fix 1c (lead-checked)

- Fix 1 implemented E1..E3 red first.
- Fix 1b followed the lead's ruling Q1 on fix 1: the connect is bounded by the kernel's `SO_SNDTIMEO` through rustix
  `net`, with no helper thread (thread count 2 -> 2). The red shows the leftover helper thread on the full-backlog
  case.
- Fix 1c found the root cause of FLFB1b-1, a bundle failure seen during fix 1b. The wrapper's cleanup sends the
  workload's bash SIGTERM twice (`lifecycle.py` pidfd, then scope member). Depending on timing, the EXIT trap either
  writes `m4-measurements.json` or not. Both endings are legal under ADR-042 decision 4 (steps 3 and 5). The test now
  forces each ending behind the `--barrier` seam: 50/50 runs, 4 mutants caught.
- Lead ruling Q1 on fix 1c: ACCEPTED. A missing measurements file shows the failure through missing subcases, null
  totals and FAIL rows, linked by `post_seal.exec_id` to `wrapper.json` reason `guardian_died`.
- Fix 1c lows FLFB1c-1 and FLFB1c-2 went to the backlog.

The branch was then rebased onto 1a42e3648 with equal patch-ids, giving head 4831372be.

## Round 2 (two complementary reviewers, at 4831372be)

| Half, reviewer, ids | Verdict |
|---|---|
| A, product client and its tests, agy, FLB-R-200..249 | FAIL. High FLB-R-200; lows R-201, R-202. |
| B, the tests, Pi, FLB-R-250..299 | PASS. Every round 1 finding RESOLVED, R-153 open by ruling; lows R-250, R-252; infos R-251, R-253. |

FLB-R-200 (high, test only): the EINTR deadline test sent 5 STOP/CONT pulses (1.10 s in total). A mutant that restarts
the timeout after each EINTR passed it, at 3.15 s < 4 s. The product itself held the deadline: 2.001 s in a 25-pulse
storm.

agy also ran the whole targets on the clean head: hoh-client lib 925, tui_pty 221 and ui_glyph_inventory 35, all
passed.

Pi's cells were run by the lead, because Pi's harness cannot hold a lock session. The evidence is in
`.hoh-dev/flakefix-b/review2-B-pi-evidence/slot/cells.tsv`, with lead runs `review2-B-pi-lead-run`, `-run2` and
`-run3`:
- reds and mutants: rc 101 as stated;
- head cells: rc 0;
- whole targets: tui_pty 221 and m4measure_tui 43 passed;
- whole test_m4measure.py: 607 OK;
- flake84: 20 of 20 runs OK.

Two lead-run defects were found and redone, never counted:
- A run without `.hoh-dev/env.sh` failed two whole cells with rc 127 and FACILITY_MISSING. Those logs are kept as
  `*.noenv.*`.
- A one-commit export could not read the pin commit, which gave 4 errors (git exit 128). Those cells were re-run in a
  git worktree.

## Fix 2 (test only)

The test now interrupts the connect until it returns. BOUND was raised from 2 s to 3 s so the "minus half" mutant
fails; MARGIN stays 2 s. The lead accepted BOUND 3 s as stricter for the defects AC-010-03 names.

The developer's checks: the old test passes on agy's mutant, and the new test fails on it and on two more mutants. The
new test passed 20 of 20 runs on the head, and hoh-client --lib passed 925.

## Round 3 (fix-diff re-review by the reviewer who raised FLB-R-200, at 607199c50)

| Reviewer, ids | Verdict |
|---|---|
| agy, FLB-R-300..349 | PASS, no findings. FLB-R-200 RESOLVED. |

agy's evidence is in `.hoh-dev/flakefix-b/review3-agy-evidence/`, one batched slot session of 11 min 12 s:

| Cell | Result |
|---|---|
| Old test on `m-e2-no-deadline` | rc 0, 3.12 s: the defect reproduced |
| New test on `m-e2-no-deadline` | KILLED, rc 101, 9.00 s |
| `mut-half` | KILLED, rc 101, 6.00 s |
| `mut-never` (no `SO_SNDTIMEO`) | KILLED, rc 101, ended by SIGKILL at 12.37 s, no leftover process |
| `mut-no-eintr` | KILLED, rc 101, 240.69 ms |
| `mut-70pct` | survived as the stated limit: rc 0, 4.29 s < 5 s |

On the clean head:
- the new test passed 20 of 20 runs (3.00-3.01 s);
- hoh-client --lib passed 925;
- ui_glyph_inventory passed 35.

agy compared the assertions side by side with 4831372be and main: TimedOut, elapsed >= BOUND, elapsed < BOUND +
MARGIN, and the child's "1 passed" are all kept.

## Deferred (low backlog, `.hoh-dev/m4-low-backlog-lead.md`)

- FLB-R-153: no action; a recurrence decides.
- FLB-R-201: the 403 re-discovery branch calls `running_by` before checking `left() >= RETRY_FLOOR`.
- FLB-R-202: `said_outcome`'s marks lack "结果未知" and "未确认".
- FLB-R-250: the `Ends::Window` table cases accept elapsed >= due - MARGIN.
- FLB-R-252: `echo_before_202` waits up to 60 s for the worker's hold.
- FLFB1c-1: the double SIGTERM usually truncates the EXIT trap's diagnostics; the verdict is unaffected.
- FLFB1c-2: a guardian that dies during phase registration leaves a traceback.

The remaining limit of the EINTR test (a restart that subtracts at least about 70 % of the elapsed time stays inside
MARGIN; `mut-70pct`) is stated, not hidden.

## Result

Round 3 passed with no critical, high or open medium finding. Merge after the bundle, pre-pr and green CI. Formal
acceptance of the affected ACs (AC-010-03) stays with the owning tasks' formal checks.
