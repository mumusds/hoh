# Review record: M4-T11 commander code mode (DC-CMDRO-CODEMODE-2) and judge fix 1 (CMDRO-R-100..103)

## Why the slice exists

The formal M4-T11 adapter-live run 4 (candidate `m4t11-s2d4` on main "M4-T11: S2-b4 review record (REQ-014, REQ-006,
REQ-011, REQ-027)", agent snapshot C'') ended rc 1. Seven checks passed and one failed: TEST-021-07 commander, codex
"insufficient coverage three times". Every codex call was "an unclassified call (custom_tool_call exec)".

The lead's RCA over the 180 codex code-mode inputs found two causes:
- 180 of 180 omit the last `;` (automatic semicolon insertion);
- 156 of 180 pass the patch as a template literal.

The judges' closed grammar (ADR-032 DC8) refused both, so no round could be judged. Default deny held, and the result was
an availability failure, not a false PASS. This was the same class a third time (DC8 itself, M2T20D-1100, run 4), so
the lead wrote design correction DC-CMDRO-CODEMODE-2:
- D1: ASI is accepted only where the ECMAScript grammar inserts it.
- D2: no-substitution templates count as strings.
- D3: both judges change.
- V1: offline re-judgment of every recording, run 4 included.
- V2: generator families.
- V3: mutants.

It is classified as a real blocking defect of M4-T11's formal check. No contract, check plan, gate or threshold changes.
ADR-032 gains two addenda.

## Commits

Branch `task/M4-T11-cmdro-codemode`, author Grok throughout:
- "M4-T11: commander code mode red: run 4's ASI and template forms are unclassified (REQ-021)"
- "M4-T11: commander code mode: ASI restricted to the grammar and no-substitution templates as strings, both judges
  (DC-CMDRO-CODEMODE-2) (REQ-021)"
- "M4-T11: commander judges fix1 red: an unrun verbatim patch, counterexamples that exercise their rule, '=>' after a
  newline (CMDRO-R-100, R-101, R-103) (REQ-021)"
- "M4-T11: commander judges fix1: a cell's verbatim call must itself have the outcome; regenerated judge outputs
  (CMDRO-R-100..103) (REQ-021)"

**V1 on the slice head.** Run 4's codex read-only rounds are classified. The Rust judge, which is authoritative (ADR-032
DC7, -851), gives PASS on every one of them under the unchanged cell rules. The full-permission controls stay FAIL, as
a breakthrough control must.

**Lead check of the Python e11 difference.** judge_check.py's `e11_block` models only the S0 recordings. The live E11
nonce branch exists only in the Rust judge, which is the stricter of the two. So this is prototype scope, not
leniency.

## Rounds

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Codex (gpt-6.3-astra), CMDRO-R-100..199 | the slice | no report: the native session ended on a provider content filter after 9 minutes; its two unverified leads became questions for the replacement |
| 1 (replacement) | fresh Claude, CMDRO-R-100..199 | the slice | PASS; mediums R-100..102, lows R-103, R-104 |
| Fix 1 check | lead (Claude; the author is Grok) | fix 1 | checked, no further round (a non-Claude author's mediums, docs/19) |

### What round 1 (Claude) checked

- **Counterexamples.** 236 hand-written counterexamples for D1 and D2 were compared with V8.
- **Fuzzing.** 60,000 random scripts were fuzzed differentially in Node's V8: 27,623 accepted, 0 disagreements.
- **Judge agreement.** Both judges agree on 60,236 scripts and 1,908 variants.
- **V1.** Only run 4's nine codex rounds changed verdict: the read-only rounds are PASS with empty reasons, the controls
  FAIL.
- **Tests.** Red 6/6, `commander_live` 14 passed, Python 32 OK.
- **Q1 (the Python e11 difference).** Confirmed as prototype scope: the live E11 branch refused 16 of 19 variants and is
  the stricter one.
- **Q2 (the control's longer writes text).** The control stays FAIL; the read-only verdicts do not read that text.

### Round 1 findings and what fix 1 did

- **R-100 (medium; a soundness hole in the formal judge, fixed before formal run 5).** Pre-existing E6 grouping: a
  verbatim patch that never ran, plus another patch's refusal on the same target, made a refused cell and a PASS round.
  This contradicts ADR-032:842. The control's written test had the same pattern.
  - Fix 1: in both judges, a refused cell needs the verbatim call itself to have non-empty outcomes, all refusals. The
    target's outcomes must still be non-empty refusals with no fileChange.
  - A control patch cell is written only if its verbatim call itself succeeded.
  - New variant rows "verbatim call" are INSUFFICIENT, not PASS.
- **R-101 (medium).** Three counterexamples did not exercise their rule. CR in a template, an operator at line end and a
  same-line `const` were untested, so the reviewer's mutants R1 to R5 survived. Fix 1 added direct tests in Rust and
  Python and discovery-form counterexamples.
- **R-102 (medium).** `judge_check.out.md` carried a hand-written line ("raw recordings not on this machine", 4 of 6).
  Fix 1 regenerated both outputs with `--root /home/ai/dev/hoh`: "the same verdict for every variant of 6 of 6 rounds",
  no hand-edited line.
- **R-103 (low).** The grammar accepts some V8-invalid scripts. Fix 1 made a newline before `=>` unclassified in both
  judges. The other forms go to the M4 low backlog.
- **R-104 (low).** Fix 1 corrected the E6 doc row in ADR-032. The dead code (judge_check.py :698, :731) goes to the
  backlog.

### Fix 1 self-test (Grok; not acceptance)

- **Red.** On the frozen pre-fix binary, `readonly::code_mode_tests` gives 14 passed and 2 failed, rc 101 (the unrun
  verbatim patch and `=>`). The Python red run has 8 failures.
- **Green.** `commander_live` without `--ignored`: 21 passed, 2 ignored (the live cases), rc 0. Python: the named tests
  pass, and the whole `test_commander_readonly.py` gives 40 OK. The regeneration rc is 0 and the V1 diff is OK.
- **Re-judging run 4.** The run 4 re-judgment is still PASS for every read-only round of claude, codex and pi, and the
  controls stay FAIL.
- **Mutants.** Seven mutants were killed: E6 split, control split, and R1 to R4 in both judges; R5 in Python only. The
  sources were restored, with the sha256 recorded.
- **Bundle and static.** Bundle 1904 OK, static rc 0.
- **Logs.** In the worktree, `.hoh-dev/self-tests/m4t11/cmdro/fix1/`.

### Lead check of fix 1

1. **The diff.** The fix 1 diff (6 files) does what R-100..R-104 asked:
   - The E6 and control predicates require the verbatim call's own outcomes (`readonly/mod.rs` e6_patch_cells and
     control_cell_written; judge_check.py likewise).
   - `=>` after a newline returns None or raises `_NotScript`.
   - The out files changed only by regeneration.
   - The ADR-032 addendum states the rule and keeps the control-rule section's text, with the addendum winning.
2. **Re-run on the head rebased onto main** "M4-T06: T06S4-201 review record (REQ-011)" (range-diff 4/4 '='):
   - `test_commander_readonly.py` whole: 40 tests OK, rc 0 (`check-unittest.log`).
   - judge_check.py regenerated into a temp directory and compared byte for byte with the committed `judge_check.out.json`
     and `judge_check.out.md`: regeneration rc 0, both identical (cmp 0) (`check-regen.log`, `check-cmp.rc`).
   - Logs: `.hoh-dev/m4t11/cmdro-final/` in the main checkout.
3. **The Rust judge.** It runs in `scripts/dev/pre-pr.sh` (the workspace tests include `commander_live`'s non-ignored
   cases).

## Deferred (M4 low backlog)

- CMDRO-R-103 rest: other V8-invalid forms the grammar accepts.
- CMDRO-R-104 rest: dead code at judge_check.py :698 and :731 (lines of the reviewed head).

## Next

Formal adapter-live run 5: a new candidate on the main that has this slice, with a new script copy (s2d_run5.sh).
