# Review record: M4 context usage (P1, REQ-014; owner directive 2026-12-15 items 1-3)

## What

P1 separates the agent's current context occupancy from accumulated token use. Before it, the projection built the
displayed context from accounting fields (T11S2D5-R-105), so a Run's history and repeated reads could inflate the
"上下文" value. After it:
- each producer (hoh-agents `claude.rs`, `public_stream.rs`) writes `context_used` from its family's native semantics;
- the projection and the activity view (hoh-core `public_output.rs`, `verification/activity_view.rs`) read only that
  field;
- a compaction boundary clears the current sample only, and a message id already seen in the native session never
  becomes the sample again;
- an unknown value is shown as unknown with its reason, never as a guessed 0% or a capped percentage.

The acceptance side is an independent judge (`crates/hoh-app/tests/public_streams_live/judge/**`) that derives the
expected value from the raw native frames by its own code and shares no table or state with the producer, plus
real-PTY chains (`crates/hoh-app/tests/ctxuse_chain.rs`) that read what the user sees (Focus header, status page, custom
status line) from the view the test chose, against hand-derived values.

Binding design: `.hoh-dev/m4t11/dc-ctxuse.md` (DC-CTXUSE and its Amendments 2, 4, 5, 7, 8, 9, 12, 14, 15 and 16 for
P1). The docs section of record is `docs/m4-native-public-streams.md` ("Claude 的上下文样本：先认身份", DC-S2BP-REUSE/-DUP).

Commits (in order):
- 'M4: context usage red: the projection uses accounting fields (T11S2D5-R-105) (REQ-014)'
- 'M4: context usage: context_used per producer, the projection reads only it (T11S2D5-R-105) (REQ-014)'
- 'M4: context usage fix1 red: seen ids, judge refusal, whole field, 150 percent, session, hand totals, family replay, checked sums (CTXUSE-R-100..R-107) (REQ-014)'
- 'M4: context usage fix1: seen ids, independent judge, whole field, 150 percent, session, hand totals, explicit families, checked sums (CTXUSE-R-100..R-107) (REQ-014)'
- 'M4: context usage fix2 red: message identity before measurement, declared init session (CTXUSE-R-200, R-203..R-205) (REQ-014)'
- 'M4: context usage fix2: identity before measurement keyed by session, init session as a reviewed key (DC-CTXUSE Amendment 5 E1-E2; CTXUSE-R-200, R-203..R-205) (REQ-014)'
- 'M4: context usage fix2 red: the judge accepts wrong usage, the PTY assertion accepts another role's field, E1 chain cases (CTXUSE-R-200..R-202) (REQ-014)'
- 'M4: context usage fix2: an independent judge and role-bound PTY assertions (DC-CTXUSE Amendment 5 E3-E4; CTXUSE-R-201, R-202) (REQ-014)'
- 'M4: context usage fix3 red: the judge accepts a wrong value in 12 hand cases, the terminal reading accepts history and body decoys (CTXUSE-R-300..R-304) (REQ-014)'
- 'M4: context usage fix3: a complete, closed judge with its own shape review and a current-panel terminal reading (DC-CTXUSE Amendment 8 J1-J8; CTXUSE-R-300..R-304) (REQ-014)'
- 'M4: context usage fix4 red: the judge decides malformed shapes and finds the panel by text (CTXUSE-R-400..R-406) (REQ-014)'
- 'M4: context usage fix4: the judge decides only real native shapes, reuse by its own scan, the terminal read by layout (DC-CTXUSE Amendment 9 J9-J11; CTXUSE-R-400..R-406) (REQ-014)'
- 'M4: context usage fix4: the 40606 lock starts from a recorded init (DC-CTXUSE Amendment 9 J9) (REQ-014)'
- 'M4: context usage fix4b: the reuse gap set is compared both ways and a recorded frame with unreviewed members is outside G (DC-CTXUSE Amendment 12 K1-K2; LOW19-R-100) (REQ-014)'
- 'M4: context usage fix5 red: non-G frames behind a shared UUID, folded types, an inferred view, obligations from summaries and prefixes (CTXUSE-R-500..R-506) (REQ-014)'
- 'M4: context usage fix5: one closed gate before any evaluation, obligations from the raw frames by identity, the view given by the caller (DC-CTXUSE Amendment 14 M1-M3; CTXUSE-R-500..R-506) (REQ-014)'
- 'M4: context usage fix5b red: one frame source, transport faults oblige gaps (DC-CTXUSE Amendment 15 N1) (REQ-014)'
- 'M4: context usage fix5b: the judge reads frames only through the FrameReader and transport faults oblige gaps; LOW19 S03 expects the K2 error (DC-CTXUSE Amendment 15 N1-N2) (REQ-014)'
- 'M4: context usage fix5c red: reduced reuse, J5 and focused terminal fields (DC-CTXUSE Amendment 16 P1-P4; CTXUSE-R-600, R-601, R-650, R-651) (REQ-014)'
- 'M4: context usage fix5c: track reduced IDs and verify Focus and custom bars (DC-CTXUSE Amendment 16) (REQ-014)'

Authors:
- The first two commits: an agy session.
- Fix 1: a Grok session.
- Fix 2: Part A (the producer, E1-E2) a Claude session; Part B (the judge and PTY, E3-E4) an agy session, whose second
  commit the lead ran from agy's prepared change.
- Fixes 3, 4 and 4b: Grok sessions.
- Fixes 5, 5b and 5c: fresh Codex sessions (none of them wrote the producer or fixes 3-4b).

## Rounds

| Round | Reviewer, ids | Verdict | Notes |
|---|---|---|---|
| 1 | Codex, CTXUSE-R-100..R-107 | FAIL | highs R-100..R-103 (a compaction boundary forgot the seen message ids, the judge shared the producer's tables, the PTY assertion matched part of a field, no over-window case such as 150 over a limit of 100); the recorded 12%, 15% and 4% frames were already right. -> Amendment 4, fix 1. |
| 2 | fresh Codex, R-200..R-205 | FAIL | critical R-204, highs R-200..R-202, medium R-203; second round on R-100..R-102's class -> design correction Amendment 5 (E1-E4) first, then fix 2. |
| 3 | fresh Codex, R-300..R-304 | FAIL | the PRODUCER passed 32/32 hand cases; every high was in the acceptance code (judge 12/32 pairs, PTY whole-screen fallback): same class again -> Amendment 8 (J1-J8), fix 3. |
| 4 (cap) | fresh Codex, R-400..R-406 | FAIL | producer right again; highs R-400..R-403 in the judge and the terminal reading -> root-cause correction Amendment 9 (J9-J11), fix 4 and 4b (Amendment 12), one final fresh round. |
| final fresh | fresh Codex, R-500..R-506 | FAIL | highs R-500..R-504, mediums R-505/R-506; producer right on every new hand case. Owner blocker under Amendment 12, executed by the lead under the no-popups rule (Amendment 14: the judge's structure, M1-M3), reported to the owner in five states. |
| verification (two halves on fix 5/5b, authored by Codex) | Pi half J (M1/M2), CTXUSE-R-600..R-649; agy half T (M3), R-650..R-699 | PASS | no critical/high. Half J: medium R-600, low R-601. Half T: mediums R-650, R-651, lows R-652, R-653; R-502 and R-506 RESOLVED; every round-5 counterexample refused for its exact reason. |

Verification evidence:
- half J: `.hoh-dev/ctxuse/ctxuse-review6-j-pi-evidence/`. Pi's slot cells were run by the lead because Pi's harness
  cannot detach. As Pi predicted, only rv5_non_g (R-601) and ownj_c (R-600) failed; public_streams_live 311, agents
  590 and glyph 35 were green, and 10/10 mutants were killed. Its lane bundle's five errors came from the git-less
  export; half T's bundle on the frozen checkout was 2267 OK.
- half T: `.hoh-dev/ctxuse/ctxuse-review6-t-agy-final.txt`, with the hand derivation of the run-5 chain values.

## Fix 5c and the lead check

Amendment 16 rules the verification findings (P1-P5):
- P1 (R-600): a reduced item/completed still makes its id terminal (DC-S2BP-REUSE), so the judge's reuse scan reads
  reduced frames' ids; fix 5b's n1b test had asserted the opposite in its second half and is corrected to the docs
  sentence.
- P2 (R-601): the error text is `non-conformant <kind>, <line> (J5: <reason>)`.
- P3 (R-650): the Focus header is read to its body boundary.
- P4 (R-651): the status line is read as the client draws it, with real-PTY rows.
- P5 (R-652): comments cite the client by name.

Under docs/19, mediums found in a PASS round are fixed and checked by the lead, with no new round.

Fix 5c (Codex, `.hoh-dev/ctxuse/ctxuse-fix5c-codex-final.txt`; self-tests `.hoh-dev/self-tests/m4-ctxuse/fix5c/` in the
worktree): six reds red on the fix-5b head for their stated reasons; 24 named greens; 14/14 mutants killed with every
restore sha256 equal; public_streams_live 313 (1 ignored live), ctxuse_chain 17, tui_pty 211, ui_glyph_inventory 35;
bundle 2267 OK before each commit. Test code only (eight files); no producer, client or contract change.

Lead check (`.hoh-dev/ctxuse/fix5c-lead-check/`):
- the diff read against Amendment 16. n1b's "cannot supply an item" half is verbatim, and its seed-reuse half now
  requires the reduction gap at 0 plus final_answer_item_id_reused and gap message/L at 1.
- every changed existing assertion is stricter or restates a corrected expectation:
  - fix3/fix5 J5 checks go from a substring to the exact text;
  - R202's second context next to the cost is now refused as a forged header, with the same decoy kept as a legal
    wrapped body;
  - R502's status-page row is no longer accepted as the status line.
- the red logs fail for the stated reasons. The evidence manifest (383 files) verifies.
- P4's hand values recomputed by the lead: 31506*100/258400 = 12.19 -> 12%; 39714*100/258400 = 15.37 -> 15%;
  2+1337+39267 = 40606, 40606/1000000 -> 4%.
- `cargo test -p hoh-app --locked --test ctxuse_chain` on the head in the lead's own slot session: 17 passed. This
  includes the real-PTY Codex and Claude chains with the custom status line on first attach, update and reconnect.

## Deferred

- R-653 is FLAKE-83, a single unpolled read in tui_pty keybindings outside P1's diff. It goes to flake package B
  (`.hoh-dev/m4-low-backlog-lead.md`, flake triage 2).
- Live confirmation on real agents is adapter-live run 6, which comes after P1 and P2 merge, on a new candidate. It is
  not part of this record.
- P2 (context history, task/M4-ctxhist) merges after this branch and resolves the known merge conflict with it.

## Decision

PASS. The verification round has no critical or high finding. Its mediums are fixed by fix 5c and lead-checked, and
its lows are fixed or deferred with a reason. The producer gave the hand value in every round. Self-test and review
only: formal acceptance of REQ-014's ACs needs the new candidate's checks and adapter-live run 6.
