# Review record: M4-T10 S2-B r6 phase C (the report's binding of its own journal, the sealed Model, converters, docs view)

## Lead summary

Task: M4-T10 slice S2-B, r6 phase C (REQ-064 AC-064-01/02). Phases A and B (record `M4-T10-S2B.md`) delivered the TUI
round's driver and proxy, recorded at the system-call boundary and replayed through the producers' own code. Phase C
completes the record-only tooling:
- A1.7: the measured build's replay is bound in the measure phase.
- The report's own journal is digest-bound.
- The sealed Model and its converters, with R4's lifecycle table.
- The perturbation A/B arm (`--no-capture`).
- A real captured run held by its files' digests.
- The docs view of every Model and converter field.

It closes no AC and adds no measured seconds. The round in measure is S2-C, then S3-A and S4.

The binding design is DC-T10S2B-OBS r6 (`.hoh-dev/m4t10/dc-t10s2b-obs-r6.md`, owner-adopted 2026-12-14), with these
phase C amendments:
- **Amendment 8 (C15-C19).** One constructor seals a bound run. The read repeats every check of the bind. The binary's
  bytes are the hashed ones. R4 carries the producer lifecycle bounds (STOP_BOUND). The lows and the B7 docs patch.
- **Amendment 9 (C20-C24).** A Model's seal is its exact type and its values (no subclass forgery). The exact link
  rule (one name, or cargo's one second name). A B8 cross-journal stop order. C23: no existing assertion is weakened;
  each replaced assertion is the conjunction of the old ones, proven by before/after mutants. The replay_exit path and
  the docs wording.

No CR, contract, check plan, gate or threshold change.

## Authors and reviews

| Step | Author / reviewer | Result |
|---|---|---|
| Phase C implementation | fresh Claude | b0d344fcf .. bad15b028 (red/green pairs) |
| Round 1 | Grok half A (after Codex's content-filter stop), Pi half B | A FAIL (high R-1900..R-1906, medium R-1907, low R-1908); B no critical/high (medium R-1950, R-1951; lows R-1952..R-1956) -> Amendment 8 |
| Fix 1 | fresh Claude | f059b7dab red, 1f8fd50bf green |
| Round 2 | Grok half A, Codex half B | A FAIL (high R-2000, medium R-2001); B FAIL (high R-2050..R-2054, medium R-2055, low R-2056); two classes recurred -> Amendment 9 |
| Fix 2 | fresh Claude | 4d4226314 red, 6ef112425 green |
| Round 3 | Pi half A, Grok half B | A PASS (lows R-3A-2101..R-3A-2104); B FAIL (high R-2150: a replaced assertion accepted what the old one refused, C23; low R-2151 = FLAKE-81) |
| Fix 3 | fresh Claude | d5e000038 red, 82c03120c green |
| Round 4 (the cap) | agy | PASS, no findings |

Every review session differs from the author agent (owner rule 2026-12-09). Commits are cited by their subjects as on
the branch before the final rebase onto main. The rebase is diff-identical (`git patch-id --stable` of the branch
diff, before and after).

## Round 4 (the cap) result

agy, `.hoh-dev/m4t10/s2b-r6c-review4-agy-final.txt`, evidence `.hoh-dev/m4t10/s2b-r6c-review4-agy-evidence/`: PASS.
- **R-2150 RESOLVED.** Both refusal assertions (`test_m4measure_bound.py:186`, `test_m4measure_rebound.py:294`) are
  the conjunction of 1f8fd50bf's shape assertion and 6ef112425's words assertion. The reviewer's 11-row predicate
  table on all three trees has 0 violations: new accepts if and only if both old ones accept.
- **Mutants.** Grok's round-3 mutants and R1/R2/R5 die on 82c03120c. R1 also dies on the other four converters (8/8).
  The C15-relevant derive() mutants D2/D3 die at `bound:183`.
- **R-3A-2101..2103 RESOLVED.** A real-file race probe between lstat and open, at bind and at read, gave 0 violations.
- **Own mutants.** The reviewer's four mutants were all killed. The export's bytes were identical before and after.
- **Cells.** The eleven `test_m4measure_*.py` files: 279 OK. The bundle on a private clone of 82c03120c: 2265 OK,
  3 skipped.

## Deferred

M4 low backlog (`.hoh-dev/m4-low-backlog-lead.md`) or the named later slice:
- **R-1950** (medium): the one formal B7 A/B ran beside a bundle. Under the lead's B7 ruling it is INVALID for
  attribution. S2-C reruns it on a quiet machine.
- **R-1951** (medium, question): the capture's footprint inside the measured slice (memory.current 51-55 MB on vs
  9.5-10.4 MB off). The S3 A/B carries it. No phase C change.
- **R-3A-2104** (low): goes to the next probe script.
- **R-2151 = FLAKE-81**: `m4measure_tui` `t10s2_tui_runs_in_its_own_scope_with_the_pty_as_its_ctty` failed once.
  Flake package B.
- **BACKLOG-MODEL-97** (low, confirmed by round 4): `test_m4measure_model.py:97` `refused()` accepts the seal's words
  carried only on `error`. It predates phase C's first red commit, lies outside the fix diff and hides no high. Every
  converter's refusal shape is pinned by `bound.py:186`, `rebound.py:294` and the R-2150 guard.
- Resolved in fixes 1-3: R-1900..R-1908, R-1952..R-1956, R-2000/R-2001, R-2050..R-2056, R-3A-2101..R-3A-2103.

## Self-tests (not acceptance)

Fix 3 developer: bundle 2265 OK; 10/10 mutants; C23 table with 0 rows off. Fix 2 slot session: Rust m4measure_driver
45, sealed 16, replay 32, tui 41, example 65, glyph inventory 35. The final run of this PR (bundle, record commit,
pre-pr) is in `.hoh-dev/m4t10/s2bc-final/`.

This merges a slice; M4-T10 is not accepted by it. Acceptance is the task's done record on a frozen candidate, after
S2-C, S3-A and S4.
