# Review record: M4-T05 STALL-VERIFY-01 (a closable verification round is work that moves on its own)

## Lead summary

Task: M4-T05, raised by S5b-3 step 3e Q23. In one T05 preparation history, the runtime wrote `supervisor.retrigger
reason=STALLED` in a specific window: after the last verifier settled, and before the next reconcile closed the round
automatically. The owed wake then ran a real Commander turn, although the run was moving on its own. REQ-021, REQ-040
and REQ-042 apply.

The lead's design is DC-STALLVERIFY S1-S6 (`.hoh-dev/m4t05/dc-stallverify.md`, binding since 2026-12-18T00:47:33Z):
- "Nothing of its work moves on its own" is false while a verification round of the run is closable.
- Closability is decided by the same eligibility predicate the closing code uses, read in the caller's transaction.
- No extra reconcile, no sleep, no retry of the detector.
- No change to closing, to the stall counter K, to the question or retry rules, or to any event payload.

Commits (in order):
- 'M4-T05: stallverify red: a verification round the next reconcile closes is taken for a stall by the detector, the pace and an answer (STALL-VERIFY-01; DC-STALLVERIFY) (REQ-021, REQ-040, REQ-042)'
- 'M4-T05: stallverify: a closable verification round is work that moves on its own for the stall detector, the pace and an answer, by the reconcile's own eligibility (STALL-VERIFY-01; DC-STALLVERIFY) (REQ-021, REQ-040, REQ-042)'

The change:
- `closing::closable` is step (2)'s eligibility, moved out of the reconcile rather than copied.
- `closing::any_closable` reads the run's not-yet-closed rounds in the caller's transaction.
- `retry::idle` (the detector's (b) and an answer's `stall_reasons`) and the pace's own stalled judgement both gain the
  closable term.
- One hand-written test fixture now carries the `verdict` that every real close writes.

Authors:
- A fresh Claude session wrote the change.
- The lead rebased it onto main b5fc19d14; the patch-ids are equal to those of the developer's commits on 52d157fca.
- Reviewers: Grok and agy, never Claude. There were two complementary halves, because this is a runtime concurrency
  change (S6).

The developer's self-test, on 52d157fca:
- The 4 reds fail for their stated reason, and the 2 counterexamples pass on both commits.
- Mutants M1-M3 are each killed by a named test.
- hoh-core --lib 1734 passed. hoh-app passed attach 55, m3t10 141, m4t06_s4 18, supervision 8, tui_pty 215 and
  verification 67.
- The bundle ran 2269 tests, OK.

Report: `.hoh-dev/m4t05/stallverify-claude-final.txt`.

The developer's questions, with the lead's provisional rulings. Both reviewers confirmed all four (below).
- Q1 accepted: the pace and an answer judge closable rounds with an empty pending set.
- Q2 accepted: BLOCKED churn, as already happens while a verifier attempt runs.
- Q3: the ADR text note goes to a later docs CR.
- Q4: no change to `closing::closed`'s strict read.

## Round 1 (at 6c14f84e9 on main b5fc19d14)

| Half, reviewer, ids | Verdict |
|---|---|
| A, the predicate, every caller, the oracles, Q4; Grok; SV-R-100..149 | PASS; low SV-R-100 |
| B, host-tick concurrency and liveness, Q1/Q2; agy; SV-R-150..199 | PASS; lows SV-R-150, 151, 152 |

### Half A

Report: `.hoh-dev/m4t05/stallverify-reviewA-grok-final.txt`; evidence: `stallverify-reviewA-grok-evidence/`.

- `closable` is the boolean equivalent of base `closing.rs:498-512`'s skip condition, and the reconcile calls it.
- `any_closable` has the reconcile's own scope: this run, rounds not yet closed, superseded candidates, earlier
  rounds, and a missing verifier task counted as unsettled.
- The workspace was searched for the callers of `idle`, `in_flight`, `stall_reasons`, `closable`, `any_closable`
  and `closed`, independently of the developer's list. Each behaviour change is covered by a named test.
- The six tests' expectations are literals taken from ADR-031 E12 and `:97`, ADR-037 Q5, ADR-028 decisions 10-11
  and ADR-025 decision 5. None is computed with the product's predicate.
- The transaction order in the tests is the host tick's real order.
- The fixture edit at `stall/tests.rs:930-931` is a completion: the assertion is unchanged.
- Q4:
  - The product has one writer of `verification.round_closed`. Since `14c5ed133` it has always written both
    `round_id` and `verdict`.
  - The three M4 fixture stores were opened with `immutable=1`. Each holds 1000 round_closed events, and 0 of them
    lack a field.
- Mutants:
  - M-A, `any_closable` true for every open round, is killed by the BLOCKED-verifier test.
  - M-B, the term dropped from `stall_reasons` only, is killed by the answer test.
- Whole targets: hoh-core --lib 1734 passed; verification 67, supervision 8 and m4t06_s4 18 passed.

### Half B

Report: `.hoh-dev/m4t05/stallverify-reviewB-agy-final.txt`; evidence: `stallverify-reviewB-agy-evidence/`.

The reviewer enumerated where the last verifier can settle relative to the host tick: before the reconcile; between
the reconcile and the pace; between the pace and the detection; after the detection. It also covered two verifiers
settling in different ticks, a host restart, and concurrent WAL readers. None writes STALLED wrongly. The round
closes on the next reconcile and the run moves on.

Liveness, with probes P2(a)-(d) on a real store:
- A round that the predicate calls closable is closed by the reconcile.
- The closing paths were checked: a join that refuses, rejects or marks the run flaky; a candidate superseded
  mid-way; a source task CANCELLED or BLOCKED.
- No case hangs without STALLED where b5fc19d14 would have stalled.

Q1/Q2, probes P1:
- The disagreement between the pace and the detector was constructed: a candidate in pending backoff, not yet
  superseded.
- The run leaves BLOCKED once and is blocked again once after the close.
- During the backoff it emits 0 events: no churn and no hang.

S2 holds: no extra reconcile, no sleep or retry, no event-payload or K change, and no new write in the detector's
transaction.

Mutants:
- B2 (the pace's term dropped) is killed by the pace test.
- B1 (the closable read moved out of the detector's write transaction onto a WAL reader) survives: SV-R-150 below.

Whole targets: hoh-core --lib 1734, attach 55, m3t10 141, tui_pty 221.

## Deferred (lows; `.hoh-dev/m4-low-backlog-lead.md`)

- SV-R-100: ADR-031 correction C (b) (`docs/adr/ADR-031.md:89`) still quotes the four-term predicate without the
  closable term, and old retry.rs line numbers. A later docs CR corrects the text; no runtime change (= Q3).
- SV-R-150: no test kills mutant B1, which reads `any_closable` outside the detector's transaction. Today's code
  reads it inside BEGIN IMMEDIATE, so there is no race. A writer hook between a pre-read and the detection would pin
  it.
- SV-R-151: Q1/Q2 are covered by the reviewer's probes, not by `closable.rs`. The missing cases are AnswerQuestion
  through `submit_command` and a run that starts BLOCKED.
- SV-R-152 (pre-existing): the pace's WAITING_EXTERNAL parking does not exclude a closable round. Liveness is kept,
  because `verified_runs` includes WAITING_EXTERNAL.

## Result

Round 1 passed both halves with no critical, high or medium finding. The lows are deferred. The end-to-end check is
the T05 ABABAB on the rebased S5b-3 head (step 3f): one run, not acceptance. Formal acceptance of REQ-021, REQ-040 and
REQ-042 stays with M4-T05's formal checks and M4-T04.
