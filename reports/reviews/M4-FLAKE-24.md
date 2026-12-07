# Review record: M4 flaky test FLAKE-24 (C5FIX-201's first-sight order judged on a stale snapshot)

## Lead summary

`tests/bundle/test_m4measure.py` `Exclusive.test_c5fix_201_a_guardian_killed_after_a_registration_leaves_its_scope_to_the_wrappers_cleanup`
failed once in a lead bundle (2026-12-07, batch10 record, "the first sight was logged before its registration was
durable"). A test-harness defect, no product change in this PR.

Mechanism (the lead's hypothesis, verified by the developer with a deterministic red and confirmed by the reviewer):
the test replaces `guardian.jsonl` with a FIFO and lets one record through at a time. Its reader read the FIFO to EOF;
when the guardian closed after one record and re-opened for the next before the reader had seen EOF, that open did not
block, so two records arrived in one read and the second, a `scope_first_sight` written after the registration was
durable, was judged against the `registered()` snapshot taken before the first.

| Step | Who | Result |
|---|---|---|
| Developer | Codex | Red `test_m4measure.FifoLogProtocol` (real `proc.write_json`/`append_jsonl`, delayed EOF read): rc 1 in 0.027 s on the stale-snapshot assertion. Fix: before releasing the blocked writer the reader keeps the old FIFO inode and atomically replaces the log path with a fresh FIFO, so the next open blocks; only the first record per blocked open is judged; every byte read is kept in `through` and the restored log; fds held until writer cleanup on error or timeout (no EPIPE). The mutant "log the first sight before persisting it" is caught before and after the fix. Target test 10/10, whole `test_m4measure.py` 389 OK, bundle 1409 OK. The 9 original assertions kept, timeouts unchanged, no product change |
| Review | agy, FLAKE24-R-001..099 | PASS; mechanism verified, red 3x deterministic, target Exclusive test 5x green, mutants (a) log-before-persist, (b) no fresh-FIFO swap (red comes back), (c) judge every record, (d) drop extra bytes from `through`, each caught. Lows 001 (the new fragmented-record test lacks reader cleanup and writer-thread join on its failure path), 002 (`retire_fifo` does not remove a stale `.next` FIFO left by an interrupted earlier call), 003 (one failure of `test_c5fix_201` at line 1006 in the reviewer's whole-module run, which its batch's outer timeout ended 16 s into the step; not reproduced, the module is rerun in pre-pr's bundle) |

Lead decisions:
- The developer reported its pre-pr BLOCKED: the brief's LOAD RULE ("every bundle run through the slot") collided with
  the required exact `scripts/dev/pre-pr.sh`, whose bundle step runs outside the slot by design (DC-SLOT-2). Ruled a
  brief-wording gap: pre-pr is exempt from the LOAD RULE; the lead ran it. Later briefs state the exemption.
- Lows FLAKE24-R-001, R-002 and R-003 go to the M4 low package (R-003 is checked by this PR's pre-pr bundle).

Deviations (accepted):
- The branch was rebased by the lead twice (onto c1c9ea58 before the review, onto 2c87a50b before the record), each
  `git range-diff` all `=`.

## Verification

- Developer report: `.hoh-dev/flake24/flake24-codex-final.txt` (main repo); evidence under the worktree's
  `.hoh-dev/self-tests/flake24/` (moved to `.hoh-dev/worktree-evidence/flake24/` after the merge).
- Review: `.hoh-dev/flake24/review-agy-report.json`, `review-agy-evidence/`.
- Lead rulings: `.hoh-dev/m4t06/s3-r1-lead-decisions.md` (entries naming FLAKE-24).
- The observed failure: `.hoh-dev/m4t06/batch10-lead/record-try1/bundle.log` (line ~1507).
