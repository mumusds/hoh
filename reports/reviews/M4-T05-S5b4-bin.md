# Review record: M4-T05 S5b-4 DC-S5B4-BIN (the measured binary removed by this execution's own teardown)

## What

Formal run 2 (frozen candidate, reference match=hard) passed all five phases (debug_integration 1892.288 s of 2090,
release_build 134.683 of 160, fixture_verify 11.943 of 20, backfill 306.753 of 400, measure 269.774 of 330) and the T05
record, then ended `m4measure: FAIL: T05 unbound replay or plan`. Chain: `cargo-tests.sh integration_exit` runs
`teardown --group release` before `verdict --final`, `derive` and `collect`; the teardown removed this execution's release
root, which held the measured `m4_measure`; `collect._subcases` -> `t05_round.validate` -> `tui_path.read_run` ->
`derive.bound_replay` -> `tui_chain.digest(path)` then raised `FileNotFoundError`, which became Unbound. With that one
digest stubbed, the same artifacts bind and T05 is PASS for all eight kinds.

Design correction DC-S5B4-BIN, option A (`.hoh-dev/m4t05/dc-s5b4-bin.md`, lead): `bound_replay` admits an absent
measured binary only when `lstat` gives ENOENT, the path is strictly inside THIS execution's release root
(`m4/release-root.json` read through `collect.read_bound`), and THIS execution's `m4/teardown/record.json` lists that root
once as `removed`. A present binary is re-hashed as before; every other state stays Unbound with a closed reason.
Options B (keep the root until after collect) and C (copy the binary into evidence) were rejected. ADR-042 is unchanged
(its rule "build the model only from a replay.json whose binding was re-checked" still holds; the "digest now" step is
in `docs/m4-fixture-verification.md`, which this change updates).

Commits (by subject):
- 'M4-T05: S5b-4 bin red: a TUI replay binds after this execution's teardown removed its release root; every other state stays Unbound with a closed reason (DC-S5B4-BIN; REQ-012)'
- 'M4-T05: S5b-4 bin: bound_replay admits the measured binary removed with this execution's release root by its own teardown; a present one is re-hashed (DC-S5B4-BIN; REQ-012)'

Author: fresh Claude developer (`.hoh-dev/m4t05/s5b4-bin-claude-final.txt`): 14 new bundle tests
(`tests/bundle/test_m4measure_binroot.py`), bundle 2948 OK; end to end on a copy of run 2's artifacts: base scripts
OBSERVATION_INVALID 0/8, fixed scripts T05 PASS 8/8. Lead rulings: BIN-Q1 keep the stricter checks (one plain file,
absolute path, strictly inside the root, listed once, `subcase == 'teardown'`); BIN-Q2 a replay outcome `absent` stays
Unbound; BIN-Q3 ADR-042 unchanged.

## Review

Independent reviewer: fresh Grok (not the author), frozen checkout `hoh-wt/m4t05-s5b4-bin-review` at the fix commit,
diff `aabb0f1de..` fix, ids S5B4-R-400..449. Report `.hoh-dev/m4t05/s5b4-bin-review-grok-final.txt`, evidence
`.hoh-dev/m4t05/s5b4-bin-review-grok-evidence/`.

Verdict: **PASS**, no critical/high/medium.

- Fidelity: ENOENT only enters the removed path; any other `OSError`/`ValueError` refuses by type; `..`, a leading
  `//`, a path outside the root stay Unbound; a present file with a different digest (through a symlink) is refused;
  EACCES is refused.
- No loosening: the record/replay checks before the new step are unchanged; three pre-existing refusal tests pass on
  the red commit; adjacent suites on the head: bound 14, rebound 49, t05 45, captured 3, model 18, all OK.
- Red: on the red commit the new module fails as expected (`the measured m4_measure: m4_measure: FileNotFoundError`).
- End to end (reviewer, on a copy of run 2's artifacts): head scripts T05 PASS 8/8, base scripts 0/8, copy unchanged.
- Mutants: `removed()` accepting any teardown record, accepting `not_proven`, dropping the inside-the-root check: each
  killed by a named test. Treating `PermissionError` as ENOENT survives the suite (S5B4-R-401).

Lead check: read `e2e-head.log` (`pass_n 8 of 8`, `copy_unchanged True`), `e2e-base.log` (`pass_n 0 of 8`) and
`head-binroot.log` (Ran 14 OK) at head `2a2ca4d7e`; the reviewer's export directory is gone.

## Findings and dispositions

| Id | Severity | Summary | Disposition |
|---|---|---|---|
| S5B4-R-400 | low | `docs/m4-fixture-verification.md` names `steps.roots` of record.json where the code reads the envelope's `record.steps.roots` with `subcase == 'teardown'`; the sentence on links reads as refusing every link while C21's one cargo partner hard link is still accepted | Deferred to the M4 low batch (PK7) |
| S5B4-R-401 | low | The errno test covers ENOTDIR, ELOOP, ENAMETOOLONG only; a mutant treating `PermissionError` as ENOENT survives (the product refuses EACCES) | Deferred to the M4 low batch (PK7) |
| S5B4-R-402 | low | After ENOENT, `removed()` does not `lstat` again: a file reappearing between the first `lstat` and the record checks binds without a re-hash; this execution's own `removed` proof is still required and the EXIT order is single-threaded | Deferred to the M4 low batch (PK7) |

Next: pre-pr on the rebased head, then formal run 3 (fresh candidate, log `.hoh-dev/m4t05/s5b4-formal/run3`, evidence
`.hoh-dev/evidence/m4t05-s5b4-formal3/`), recorded in the S5b-4 record before the PR.
