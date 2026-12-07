# Review record: M4 DC-CR046-TYPED slice S2b (getRun's remaining readers on typed handles)

## S2b round 1 (lead summary)

What: 49 read functions in 17 modules (questions, need, blockers, handover, team, staffing, series, resources,
spec_review, readiness, spec, trace, baseline, commands, activity_projection, issues, requirement_progress) converted
to `&dyn Reads` with 61 new `ReadSql` variants (`ALL` 26 -> 87); `trace::rows` and `activity_projection::latest_marks`
take `Arg::ReadSql`; CR-053 §3.10's activity measurement coverage (the variant-name set equality, no literal SQL, the
LIMIT); the call-chain guard's MS4_FROM, COMMANDER/MS6 and re-export mutants re-anchored and the runtime mutants
S01/X01 adjusted, each with before/after records; the S2a comparison script now checks the loop placement of a
prepare (TS2A-R-100) and a new S2b script compares 63 statements' bytes, preparation and loop position. Developer:
Codex. S2b changes existing checks, so two complementary reviewers (CR-053 §15 item 7) with disjoint ids.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 A | agy, TS2B-R-100..199 (conversion correctness) | PASS, no findings: `read_sql.rs` changed only in its slots; 49 functions byte-identical in text, preparation, loop placement, parameters and row mapping, inside getRun's one transaction; both comparison scripts re-run and 12 of its own mutations caught |
| 1 B | Pi, TS2B-R-200..299 (the changed checks) | PASS; lows 200 (the §3.10 name/literal matcher works on substrings: spaced or non-canonical spellings pass it, the same blind spots as the count it replaced; G1 covers them), 201 (the re-anchored injections are no longer compilable bypasses; they remain valid tests of the text guard, G1 is the primary kill), 202 (its baseline and X01 reruns NOT_RUN for the slot; the developer's before records compared byte for byte) |

Lead decisions:
- S2b converged on its final commit ("DC-CR046-TYPED S2b type remaining getRun readers"); the developer's pre-pr on that
  commit passed every stage.
- Low 200 goes to the M4 low package (tokenise the §3.10 matcher). 201 needs no change (a doc comment note optional).
  The runtime mutant OWN-write-other stays the known gap recorded since S1 (TS1-R-204); the S3 brief decides whether
  G6's runtime assertion also covers a direct `Connection::open` in route code.
- T06 S4's `status_projection.rs` (merged separately) is a new getRun component whose statements a later typed slice
  converts.

## batch10: integration onto main after M4-T06 S4

S4 (merged first) changed `activity_projection.rs`, a module S2b converted: `IN_FLIGHT` gained `a.resolved_model` and a
new statement `LATEST_SESSION_MODEL` was added. S2b's three commits were replayed onto main "M4-T06: S4 review record:
fix round 10, FLAKE-20"; commit 1 unchanged, commits 2 and 3 changed only by the conflict resolution (S4's `IN_FLIGHT`
text carried byte for byte into `ReadSql::ActivityInFlight`; `LATEST_SESSION_MODEL` became
`ReadSql::ActivityLatestSessionModel` read through `&dyn Reads`; `ALL` 87 -> 88). Two integrate commits on top:
"integrate S4 activity coverage and SQL comparisons" (CR-053 §3.10's coverage from four to five statements, red first;
the S2b comparison script names the new statement, red first; the S2a script gains a recheck path for an old side that
is already converted) and "integrate register arms in variant order" (the lead's: `sql()` listed the two activity arms
in the opposite order to the enum and `ALL`; three G2 template tests failed on the frozen candidate; only the two arms
swap). Developer: Codex (integration), the lead (arm order). `status_projection.rs` stays as S4 wrote it (a later typed
slice converts it); the guards name it through S4's unchanged lists.

| Step | Who | Result |
|---|---|---|
| Integration | Codex | rebase + the coverage/comparison commit; comparisons OLD = main, NEW = the integrated head: S2a 26 positions, S2b 64 positions, both S4 statements prepare-identical, loop placement unchanged |
| Lead finish | lead | G2 + activity tests, static, bundle, the arm-order commit; pre-pr on the integrated head: every stage ok |
| Integration review | Pi, BATCH10-R-100..199 | PASS, no critical/high. Reran both comparison scripts (S2b rc 0: IN_FLIGHT 223 bytes, LATEST_SESSION_MODEL 160 bytes, prepare, no loop; S2a rc 0, red with the pre-integrate script); query_sql 45, activity_projection 12, s3_one_h 9 (whole_stream, matrix, barriers, oracle, inventory), 16n 9, db_faults 22 (+5 privileged ignored), m4t06_s4 13; mutants M6a, M6b and M2a caught (script, script, type system). Lows: 100 (runtime mutants M1, M3, M4, M5, M7, M2b built but NOT_RUN: 98 minutes of slot waits), 101 (the S2a recheck mode prints its OUTSIDE count without asserting it; coverage comes from the S2b script's added <= used), 102 (the replayed commits 2 and the first integrate commit are red by design; green at the top), 103 (the lead's pre-pr log labels its build "dirty": untracked evidence files in the worktree, tracked changes 0), 104 (question: a literal prepare with `&Connection` signatures would be caught only by §3.10's literal check until S3 closes it by type) |

Lead decisions (batch10):
- PASS. Lows 100, 101 and 104 go to the M4 low package (100: run the reviewer's prebuilt runtime mutants when the slot
  is free; 101: the recheck mode asserts the OUTSIDE count; 104: S3 closes it by type, recorded there). 102 and 103 need
  no change.
- Rebased onto current main right before the push; main's delta since the integration base touches none of batch10's
  files.

## Verification

- S2b: developer report `.hoh-dev/m4t06/typed-s2b-codex-final.txt`; reviews `typed-s2b-review-agy-final.txt`,
  `typed-s2b-review-pi-final.txt` (main repo `.hoh-dev/m4t06/`).
- batch10: integration report `.hoh-dev/m4t06/batch10-integrate-codex-final.txt`; lead finish `.hoh-dev/m4t06/batch10-lead/`
  (run.txt, g2-activity.log, static.log, bundle.log, pre-pr.log); review `.hoh-dev/batch10/review-pi-final.txt`,
  `review-pi-report.json`, evidence `.hoh-dev/batch10/review-pi-evidence/`.
