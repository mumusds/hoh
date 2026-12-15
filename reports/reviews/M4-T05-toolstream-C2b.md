# Review record: M4-T05 TOOLSTREAM slice C2b (granted tool output: the reread job, publication, compat)

## What

DC-T05-TOOLSTREAM slice C2b, rules BR-3, BR-6, BR-13 and BR-14 with R-501 and R-502 (REQ-011 AC-011-05, REQ-027
AC-027-06). The design is draft 4 under r4 final, r5 and r5 final, a binding lead design in `.hoh-dev/m4t05/`.

C2b consumes C2a's grant. For a granted reduced Codex v2 `commandExecution` completion, the reread job does the
following:
- reads the frame's raw copy in two passes: the prefix digest, then whole-member verification;
- publishes the tool output in whole lines, redacted (BR-14), with exact gap reasons, `withheld_bytes`, ordinals and
  offsets;
- ends with an incomplete empty end on any refusal, change or unfinished read (BR-6.8, fail closed).

Compat changes for the `codex-app-server-v2` family:
- `mapping_revision` 1 -> 2, with the `reduced_output_reread` family flag (draft 4 Q2);
- five new stdout cases;
- a new public fixture, with its hash, the reviewed keys and the schema snapshot.

No CR, contract, check plan, gate or threshold change.

Developer: Codex, which wrote the slice, the Q-C2b-1 follow-up and fix 1. Commits:
- 'M4-T05: toolstream C2b red: pin reduced publication and stdout admission (REQ-011, REQ-027)'
- 'M4-T05: toolstream C2b: verify and publish granted tool output in whole lines (REQ-011, REQ-027)'
- 'M4-T05: toolstream C2b: pin both buffer capacities and verified entry counts (REQ-011, REQ-027)'
- 'M4-T05: toolstream C2b: the C2a tests' granted branches expect the BR-6.8 parts, low19's revision edits start from
  revision 2 (Q-C2b-1) (REQ-011, REQ-027)'
- 'M4-T05: toolstream C2b fix1 red: an abandon with a granted frame's job waiting, pass-one tamper after the prefix,
  judge constants (TS-C2B-R-100, R-101, R-104, R-150) (REQ-011, REQ-027)'
- 'M4-T05: toolstream C2b fix1: an abandoned or closed batch still names the granted job's bytes; judge constants from
  the product; doc exception (REQ-011, REQ-027)'

**Lead ruling Q-C2b-1.** The slice first came back BLOCKED on four existing assertions: G11, G14 and G16 of C2a pinned
C2a's interim refusal for the granted branch. BR-6.8 defines the granted outcome, so those branches now expect the
exact BR-6.8 parts. Every refusal, identity, order, duplicate and start-table assertion is kept. low19's revision
negatives now start from revision 2, the family's revision under Q2. This pins the approved behaviour; it is not a
loosening.

## Round 1 (two complementary reviewers: C2b changes reader-thread abandon/close and publication order)

Candidate: the Q-C2b-1 commit, on base main 'M4-T11: S2-b4 review record (REQ-014, REQ-006, REQ-011, REQ-027)'.

| Reviewer, ids | Half | Verdict |
|---|---|---|
| Claude, TS-C2B-R-100..149 | A: correctness, ordering and concurrency | PASS. No critical or high. Mediums R-100, R-101; lows R-102..R-105. hoh-agents 678, public_streams_live 260, glyph 35; the developer's 11 mutants killed |
| Grok, TS-C2B-R-150..199 | B: lifetime, budgets and compat | no report: the session ended at provider capacity after 18 minutes; replaced |
| agy, TS-C2B-R-150..199 (replacement) | B | PASS. Medium R-150 (= R-100, found independently); low R-151 |

Findings and lead decisions (DECISION C2b-R1 in `.hoh-dev/m4t05/lead-notes.md`):
- **R-100 = R-150 (medium) FIX.** If an abandon arrived while frame N's own part waited for queue room, the granted
  reread job was dropped (process.rs:1359). The result had no gap for the tool and no empty end, only the general
  `native_stream_unfinished`. BR-6.7 says every byte is named. agy's own mutant RM3, which drops the Closed branch
  count, survived all C2 tests.
- **R-101 (medium) FIX.** No test killed the removal of pass one's whole-member SHA-256. Every tamper point fell inside
  the first 4 KiB, which the prefix digest catches first.
- **R-104 and R-105 (lows owed by the slice) FIX.**
  - R-104 is slice D's D7: the judge's constants pinned to the product were to land with C2b.
  - R-105 is draft 4's doc update: docs/m4-native-public-streams.md:315 contradicted the C2b section.
- **Backlog:** R-102 (C11a needs a paused clock), R-103 (four untested branches), R-151 (all-withheld output plus an
  abandon in the yield window gives no empty end; fail closed; the BR-6.8 draft-text tension noted).

## Fix 1 (Codex; self-test, not acceptance)

- **R-100/R-150.** The Abandoned branch now publishes the job's two end facts without starting it
  (`RereadJob::abandon_unstarted`, reread.rs:330, no pass buffers):
  - `native_tool_output_unfinished` with `withheld_bytes` M, ordinal 1;
  - then the incomplete empty end, ordinal 2.

  New paused-clock tests cover both branches:
  - `..._abandon_while_the_granted_frames_batch_waits_names_the_output`: red on the base, 0 end facts against 2
    expected.
  - `..._close_while_the_granted_frames_batch_waits_counts_the_output`: green on the base; RM3 kills it.
- **R-101.** `test_011_05_reread_refuses_a_copy_changed_after_the_prefix` tampers at member offset 8192. Half A's
  `R1-pass1-sha` mutant now fails it: 4 parts published against 2 expected.
- **R-104.** `public_stream::reread_constants()` is a doc-hidden read-only accessor. The judge test
  `judge_reread_constants_match_the_product` compares LINE_CAP, PART_CAP and the 10 keywords, and the PART_CAP+1 mutant
  kills it.
- **R-105.** Doc exception at docs/m4-native-public-streams.md:315-318, plus the end facts when an abandon comes before
  the job starts (:804).
- **Mutants and targets.** 4 of 4 mutants killed. Whole targets: hoh-agents lib and 14 test targets 681 passed, 0
  failed, 17 ignored; public_streams_live 261 passed, 1 ignored; glyph 35. Static rc 0; bundle 1886 OK.
- **Unchanged.** No existing test function changed.
- **Logs.** In the worktree, `.hoh-dev/self-tests/m4t05/ts-c2b/fix1/`.

## Lead check of fix 1 (Claude; the author is Codex: docs/19, a non-Claude author's mediums, no further round)

- **The diff.** It is exactly the four items:
  - The Abandoned branch calls `try_publish(sender, job.abandon_unstarted())`. The Closed branch's count was already
    right and is now pinned.
  - `abandon_unstarted` builds the two end facts from the job's template: no `begin()` and no buffers.
  - `reread_constants` only reads; `PART` became `pub(super)`.
  - The judge test compares values and the judge still computes its parts on its own.
- **The revision bump (draft 4 item 6).** `tests/fixtures/protocol/families.json` gives `codex-app-server-v2`
  `mapping_revision` 2 and `reduced_output_reread` true. Recomputed SHA-256 of the public fixture, `reviewed-keys.json`
  and `schema-snapshot.json` equals the families entry. Both keys files carry `mapping_revision` 2. The recordings'
  `compat-manifest.json` holds no mapping revision, so it is unaffected.
- **Rust whole targets.** They run in `scripts/dev/pre-pr.sh` on the rebased head.

## Deferred (M4 low backlog)

TS-C2B-R-102, R-103, R-151.
