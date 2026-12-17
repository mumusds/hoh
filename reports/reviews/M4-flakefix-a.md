# Review record: M4 flake package A (test-side flakes FLAKE-70, FLAKE-72..FLAKE-77)

## What

Package A fixes the test-side flakes found by the pre-QA flake triage (`.hoh-dev/flake-triage/facts.md`, agy, research
only). Each is a test defect: the product rule the test checks is unchanged, and every fix keeps the assertion and
removes a race or a wrong expectation in the test itself.

| Flake | Test | Cause (triage, confirmed by the reds) | Fix |
|---|---|---|---|
| FLAKE-70, FLAKE-72 | tui_pty test_016_01 keyboard traversal and palette resume | `Client::fence()` returned before the PTY reader had drained, so the next key landed on a screen still drawing `读取中` | the fence drains the PTY (keyboard/mod.rs); the same latent twin in m4t05_s5a/mod.rs |
| FLAKE-73 | product.rs test_027_04 | a zero-loss `public.gap` with reason `public_storage_interrupted_at_process_end` is a legal end row (public_stream.rs FINISH_BUDGET/DRAIN_SHARE), and the test allowed only diagnostics | the helper `assert_public_diagnostics_or_one_end_gap` accepts exactly one legal all-zero end gap and refuses every other gap |
| FLAKE-74 | service.rs:1912 | the holder started after the client under CI load | the holder starts first |
| FLAKE-75 | public_streams_live driver.rs | `/proc/<pid>/environ` read empty before exec, so the shown child was "not left" | a handshake after exec before the scan; the test's own bounded ready read |
| FLAKE-76 | tui_pty supervision quiescence | `count(DISTINCT fingerprint) = 3` did not match the product rule (hoh-core supervise.rs: three Normal-wake prefixes, keyed by fingerprint; a HANDLED trigger needs a SETTLED turn) | the query states the product rule; every other clause kept |
| FLAKE-77 | test_m4measure_tui sampler | `ended()` accepted only Z; a second read saw X (EXIT_DEAD) and reported "outlived" | `ended()` accepts Z and X and the test does not re-read; test_snapshot.py `alive()` likewise |

FLAKE-71a (tui_pty test_010_03) moved to package B together with FLAKE-71b: its fix needs the product client's WAIT
bound, which FLAKE-71b changes. Its test text is kept for package B, which re-adds it red first.

Commits (in order):
- 'M4: flakefix-a red: deterministic reproductions of the test-side flakes (FLAKE-70, FLAKE-72, FLAKE-71a, FLAKE-73, FLAKE-74, FLAKE-75, FLAKE-76, FLAKE-77) (REQ-016, REQ-012, REQ-010, REQ-027, REQ-005, REQ-011)'
- 'M4: flakefix-a: drain the fence, allow one legal end gap, start the holder first, handshake environ, settle by prefix (FLAKE-70, FLAKE-72, FLAKE-73, FLAKE-74, FLAKE-75, FLAKE-76, FLAKE-77) (REQ-016, REQ-012, REQ-027, REQ-005, REQ-011)'
- 'M4: flakefix-a: FLAKE-71a moves to package B with FLAKE-71b (the guard needs the product client bound) (REQ-010)'
- 'M4: flakefix-a fix1: table-test the end-gap helper, handshake before the environ scan under a bound, one X frame for `ended`, a not-settled HANDLED row (FLA-R-100, FLA-R-101, FLA-R-102, FLA-R-103, FLA-R-105) (REQ-027, REQ-011, REQ-016, REQ-012)'

Authors:
- The reds and the fixes: a Grok session.
- The FLAKE-71a move: the lead.
- Fix 1: a Pi session. Pi's harness cannot hold a long lock session, so the lead ran Pi's prepared cell scripts
  detached, re-ran six cells it found invalid, and committed Pi's change with Pi's message.

## Round 1 (one reviewer, on the head with the 71a move)

| Reviewer, ids | Verdict |
|---|---|
| Pi, FLA-R-100..149 | PASS. Medium FLA-R-100; lows FLA-R-101..R-105. |

Pi's cells (`.hoh-dev/flakefix-a/review-pi-evidence/`, report `review-pi-report.md`):
- the reds: 9/9 fail on the red tree for their stated reason;
- the reproductions: 8/8 pass on the head;
- each original test 10 times: 70/70 pass;
- whole targets: service 40, public_streams_live 263, product 122, tui_pty 205; Python: test_snapshot 148 and
  test_m4measure_tui 121, all green;
- mutants killed: M70, M72, M70s, M76, MC1, MD2, MG3, MG5, PY-mut-6b and PY-mut-6c.

The findings:
- FLA-R-100 (medium): no test covered the negative branches of `assert_public_diagnostics_or_one_end_gap` (a second
  gap, a non-zero dropped count, another reason or block, a non-diagnostic row, no gap where one is required). The
  mutants gap_any and gap_two survived.
- FLA-R-101 (low): the `ended()` test's first fake frame was Z, so X was never exercised (PY-mut-6a survived).
- FLA-R-102 (low): the FLAKE-75 test scanned only after `ready`, so it repeated the original handshake.
- FLA-R-103 (low): the ready line's read had no bound of its own.
- FLA-R-104 (low, outside the diff): other Z-only liveness checks of the same shape (test_m4measure.py:1602 and :9998,
  recovery.rs:4562, world_smoke.rs:933, reaper.rs:240, spawn/tests.rs:670, discovery/tests.rs:58).
- FLA-R-105 (low): FLAKE-76's fixture had no row with a HANDLED trigger whose turn is not SETTLED.

## Fix 1 and the lead check

Fix 1 (Pi) handles FLA-R-100 (a 56-case table test with hand-stated verdicts), R-101 (frames [X, Z] and an `ended`
contract table), R-102 (a scan before the handshake, then after it), R-103 (a bounded ready read, and a test that a
child which never prints ready fails within the bound) and R-105 (the negative row). Under docs/19, a medium found in a
PASS round is fixed and checked by the lead, with no new round.

Lead check (`.hoh-dev/flakefix-a/lead-fix1-cells/`, `lead-fix1-rerun/`):
- every head cell is green: the bundle, product 123, public_streams_live 264, tui_pty 205, ui_glyph_inventory 35 and
  test_m4measure_tui 121;
- every kill cell is killed for its stated reason, except six cells that were invalid as first run. Their mutant test
  binaries pointed at a removed product binary, so they failed with DB_WAL_UNSUPPORTED. The lead re-ran them with the
  head binary restored at that path:
  - ME-new is killed ('a HANDLED trigger whose turn is not SETTLED counts as settled');
  - the old-test controls ME-old and MG1/MG2-old survive, as expected, because they show the gap the fix closes;
- MD3-orig and MD3pslall-orig were killed by a race that Pi expected to survive; that is not a defect of the new tests.

## Deferred

- FLA-R-104 goes to package B with FLAKE-71, under the low/flake batch before QA (owner directive 2026-12-14).
- QA runs tui_matrix with the tui-acceptance feature through the frozen check plan. The reviewer could not run it,
  because it is gated by HOH_CHECK_ID.

## Decision

PASS. There is no critical or high finding. The medium is fixed and lead-checked, and the lows are fixed or deferred
with a reason. The branch was rebased onto main 8fff6bc71 before the final runs, and `git patch-id --stable` is equal
before and after.
