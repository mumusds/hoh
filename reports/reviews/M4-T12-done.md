# Review record: M4-T12 done (small-screen facts verified after the shared progress)

## Lead summary

M4-T12 (kind verify, owner_role qa; REQ-011; AC-011-04 / TEST-011-04; done_when C3 in
`contracts/development-tasks.json`) is done.

C3 asks for three things on one frozen candidate:
- the candidate holds both the M4-T02 display and the M4-T06 shared progress aggregation;
- the existing tui-pty check runs the full `test_011_04`: the four fact groups, the small-size interaction and the
  recovery;
- an `unknown` value is not counted as PASS.

The M4-T06 done run's tui-pty check meets all three. An independent read-only QA verification (Pi) checked the
evidence clause by clause and found no critical or high.

M4-T12 claims no acceptance and no check. AC-011-04 stays with M4-T02. M4-T04 takes this result into its independent
QA and review of all M4 ACs.

### Frozen candidate and check

- Candidate: `CAND-fcbd7db00bcb6348b3a75f584e20b26ddacaf295b410534f250a1232a8909846`, frozen at main d03716b69
  "M4-T05: done record: seven product checks on a frozen candidate, every TEST-012 row PASS, no open critical/high
  (REQ-012)". It is the M4-T06 done run's candidate (`reports/reviews/M4-T06-done.md`).
- Check: tui-pty, run by `tools/run_check.py --check-id tui-pty`.
  - Exit 0 in 910.7 s.
  - `source_unchanged: true`, `timed_out: false`, `missing_artifacts: []`.
- The prerequisites are ancestors of d03716b69:
  - the M4-T02 done record "M4-T02: done record: frozen-candidate integration and product checks, delivery status
    sync" and its display code;
  - every M4-T06 slice: S1, S2, S3, S4 (the shared progress aggregation in `status_projection.rs`, the statusline,
    the status page, and the removal of `test_011_04`'s `#[ignore]` (M4A-1504)), S4-201 (status-page wide-glyph
    wrapping and line scrolling) and S5.

### The row

- `tui-pty-1/artifacts/test-results.jsonl:63` is the one TEST-011-04 row:
  `test_011_04_progress_facts_requirements_blocked_open_reopened`, PASS.
- The test ran in the plan's debug phase:
  - `stdout.log:179` reads `test test_011_04_progress_facts_requirements_blocked_open_reopened ... ok`;
  - the block's summary at `stdout.log:234` reads `221 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out`.
- The two ignored tests are other tests: `s3b_checks::s3b_record_delivery_tables` and the t10tx debug RSS diagnostic.
  `crates/hoh-app/tests/tui_pty.rs` at d03716b69 has no `#[ignore`.
- The same test passed in both integration runs on this candidate:
  - integration-1: row 570 PASS, `stdout.log:2686` ok. This run exited 1, but its ten FAIL rows are all
    `m4_measure` rows: `stderr.log:25075-25076` `m4measure: t05: T05_STEP_FAILED step=handoff.payload` and
    `PHASE_FAILED phase=measure`. The lead registered that failure as FLAKE-108.
  - integration-r2-1: row 570 PASS, `stdout.log:2688` ok. This run exited 0.

### AC-011-04, clause by clause

The table maps each clause to its assertion in `crates/hoh-app/tests/tui_pty.rs` at d03716b69. It comes from the
auditor's table, and the lead read the cited lines.

| Clause | Assertion | Verdict |
|---|---|---|
| 80×24 with a draft and an anchor | :4466 `Pty::new(24,80)`; :4471-4472 draft "稿"; :4473-4487 anchor | asserted |
| Given: a role selection | team set up at :4314-4322; auditor added and removed at :4395-4425 before attach | set up, not asserted before the resize (T12AU-L2) |
| Resize to 40×8; "窗口过小" and "输入 / Ctrl+C退出" | :4491-4495 | asserted |
| At 40×8, "a" is accepted and not submitted | :4496-4497; proven by the restored draft at :4615 | asserted (T12AU-L4) |
| The status page opened, scrolled and closed | :4498 `hold.status_page` (pty/mod.rs:1125-1173) | asserted |
| The four omitted fact groups readable field by field | :4500-4529 mode/phase, task, `requirements 1/2 accepted`, `blocked 1`, `open 1`, `reopened 1` | asserted |
| unknown is not a PASS (status page) | :4530-4544 refuses an unknown phase, task, requirements, blocked, open or reopened | asserted |
| Resize to 1×1; only ASCII "!" | :4547-4549 | asserted |
| At 1×1, "a" is accepted | :4550-4551; proven at :4615 | asserted |
| Ctrl+P panel, scrolled one character at a time, ASCII diagnostic | :4552-4581 one Down per character up to `reopened=1`; starts with `small terminal/input/Ctrl+C exit`; is ASCII | asserted |
| English keys and values of the four groups (1×1) | :4582-4597 `mode=BUILD requirements=1/2 blocked=1 open=1 reopened=1 phase=implement task=<run>-work`; :4598-4608 refuse `=unknown` | asserted |
| Resize to 120×32: the draft has two new "a", the anchor holds | :4613-4617 `稿aa` with the anchor | asserted |
| Select the historically removed role; it is marked | :4618-4621 `focus_role("auditor")` shows "已移除" | asserted once, after the restore (T12AU-L2) |
| Ctrl+C select and detach reachable | :4623-4637 at 40×8 and at 1×1, exit code 0 | asserted |
| No Run revision change, nothing submitted | :4638-4649 equal revision and command count; `hold.check()` on every poll (s4/mod.rs:473-490) | asserted |
| No panic | :4637 exit code 0 (a panic exits 101) | asserted |
| No out-of-bounds | no assertion of its own: exit code 0 and every size's screen snapshot | indirect (T12AU-L3) |

The facts come from the real host and its persistence, with the world's scripted agent CLIs (plan, tasks, verifier
report). `s4_wait_run` (:4430-4452) cross-checks them against SQLite (blocked=1, one work attempt RUNNING). This is a
product check, not a live one.

### Independent QA verification

- Pi, read-only, finding ids T12AU-*: **PASS**, no critical or high.
- Report: `.hoh-dev/m4t12/t12-audit-pi-final.txt`. Notes, digests and the recompute script:
  `.hoh-dev/m4t12/t12-audit-pi-evidence/`. Brief generator: `.hoh-dev/m4t12/mk_t12_audit.py`.
- The auditor recomputed every digest in the eight `execution.json` files. All of them match:
  - candidate manifest `5f82d5ea...`;
  - requirements `efa868d4...` and check plan `6f126504...` (both from `git show d03716b69:<path>`);
  - git tree `2f976fc1...` (the tree of d03716b69);
  - all 3350 candidate source files, through `git cat-file --batch`;
  - `candidate_id`.
- Secret scan of tui-pty-1 and both integration runs, by pattern class: 0 hits.

| Finding | Severity | Ruling |
|---|---|---|
| T12AU-M1: the candidate's environment is `.hoh-dev/environment.json`. The file is gitignored, so it is not in the tree of d03716b69. Its sha256 `20528046...` matches the main checkout's copy on disk. The run's worktree copy was removed. | medium | stated here: the environment is a disk artifact bound by sha256 (the same digest in `candidate.json` and in every `execution.json`), not a commit artifact. The main checkout's file still has that digest. |
| T12AU-L2: the role selection is set up before the resize and asserted only once, after the restore at 120×32 | low | stated in the table; the AC's then clause asks for the mark after the restore, which is asserted |
| T12AU-L3: out-of-bounds has no assertion of its own | low | stated in the table (exit code and snapshots) |
| T12AU-L4: `screen.contains('a')` at 40×8 alone is weak | low | stated in the table; the restored `稿aa` proves acceptance. Test-tightening -> M4 low batch |
| T12AU-L5: `producer_attempt_id` equals `record_id`: a bootstrap check record is its own producer | low | stated: `tools/run_check.py` writes it so; no separate attempt is claimed |
| T12AU-L6: the logs do not say FLAKE-108 | low | this record cites the log lines; FLAKE-108 is the lead's label |
| T12AU-L7: tui-pty-1 has artifacts the plan does not declare (tui-matrix-variants.jsonl, test-007-01-*.txt, s5-cells/, s5-facts/) | low | stated; the declared `test-results.jsonl` is present and its digest matches |
| T12AU-L8: the comment at tui_pty.rs:4868 still says `test_011_04` "stays ignored (M4A-1504)" | low | M4 low batch (wording) |

## Evidence locations

- The run's evidence was archived by the lead from the warm worktree `hoh-wt/m4t05-s5b4-c5/.hoh-dev/evidence/m4t06-done/`.
  - It is now at `.hoh-dev/evidence/m4t06-done/`, with `candidate.json` and `ARCHIVED-FROM.txt`, and was identical by
    `diff -rq` before the worktree was removed.
  - It holds `tui-pty-1`, `integration-1`, `integration-r2-1`, `recovery-1`, `build-1`, `static-1`, `unit-1` and
    `deployment-1`.
- Run logs: `.hoh-dev/m4t06/done/`, `done2/`, `done-rest/`, `done-all/`, `done-all2/`.
- M4-T06's record (`reports/reviews/M4-T06-done.md`) gives the warm worktree's path. The archive above is the
  surviving copy.

## Verification

- **README:** this commit updates the delivery status (57 of 73 tasks; M4-T12 accepted).
- **Pre-pr:** runs on the commit that adds this record. The result is in the PR description.
