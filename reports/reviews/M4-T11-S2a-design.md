# Review record: M4-T11 slice S2-a design (ADR-045: the check-only installation snapshot C', the live driver, the verdict)

## Rounds (lead summary)

What: ADR-045 designs S2 of M4-T11 (ADR-043 left it as a named boundary): a check-only, read-only, hash-registered
complete installation snapshot of each agent (C'), how it is made without touching the user's installation and how
the updater and Pi's managed root are neutralised and proven at runtime; the formal live driver for TEST-014-05 and
the live part of TEST-006-03 (three normal tool turns and a separate controlled cancel turn through the real
Host/Product/runner/Persistence); the quota per run; the BLOCKED/FAIL synthesis; the slices. Designer: Pi (draft and
revisions 1-5, each a fresh session). Snapshot handling and cleanup touch process lifetime and file deletion: two
complementary reviewers per round.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 A | agy, S2D-R-100..199 (snapshot) | FAIL: highs 100-105 (no cross-check of the executed snapshot with the candidate's frozen environment; CLI executions of the copies not neutralised; neutralisation proofs could read the wrong process; closure hash over regular files only; an escape mapped to BLOCKED; no safe delete protocol); mediums 106, 107; low 108 |
| 1 B | Claude, S2D-R-200..299 (driver, evidence) | FAIL: highs 200 (= 100), 201 (BLOCKED taken from values under test; no FAIL-first precedence), 202 (usage judged from the product's own output), 207 (= 101); mediums 203-206, 208, 209; lows 210-212 |
| 2 A | agy, 300..349 | PASS; mediums 300-303; lows 304-306 |
| 2 B | Claude, 350..399 | FAIL: highs 350 (doctor 'missing' from the product's own verdict), 351 (= 202 left over); mediums 352-357; lows 358-361 |
| 3 A | agy, 400..449 | PASS; mediums 400-402; lows 403-405 |
| 3 B | Claude, 450..499 | FAIL: highs 450 (Claude's SIGINT result read as a quota frame), 451 (doctor 'missing' supported by a quota frame); mediums 452-454; lows 455-458 |
| 4 (cap) A | agy, 500..549 | PASS; mediums 500, 501; lows 502-504 |
| 4 (cap) B | Claude, 550..599 | FAIL: high 550 (the lead's correction rev 2 item (4) let product defects after a fault frame pass as BLOCKED); mediums 551-553; lows 554-557 |
| Final (fresh) A | agy, S2D-F-100..199 | PASS; mediums F-100..102; lows F-103..105 |
| Final (fresh) B | Claude, S2D-F-200..299 | FAIL: highs F-200 (an agent refused before start for its login gets FAIL, not BLOCKED), F-201 (doctor's row lets an auth frame turn a misclassification into BLOCKED); mediums F-202..205; lows F-206..208; question F-209 |

Lead decisions:
- Design corrections, each binding text the revisions copied: DC-S2-USAGE (usage before the end equals the fold of
  parts mapped one to one to raw frames, else unknown) and DC-S2-EVIDENCE (round 2: BLOCKED needs independent raw
  evidence); DC-S2-EVIDENCE rev 2 and DC-S2-MARKERS (round 3: fault rules pinned by the recorded fault fixtures,
  conclusion-evidence pairing, markers asserted on the persisted side); DC-S2-EVIDENCE rev 3 (round 4, the cap's
  root-cause correction: only assertions needing the agent's own output after a fault-caused cancel are BLOCKED;
  the product's later actions are judged; the scope of the fault).
- The final fresh round still had two highs in the same area. Under the owner's standing rule (2026-11-23: review
  escalations are executed on the lead's recommendation and reported after) the CTO decided DC-S2-VERDICT: the
  BLOCKED/FAIL synthesis is one pure function over a closed input set, written as an ordered decision table with FAIL
  rows first, a BLOCKED row for a turn refused before start for its login with independent evidence (F-200), doctor's
  row paired by tag (F-201, with the F-102 ruling that service frames count there too), and a default row FAIL
  'unknown_case' (fail closed: a missing case shows as FAIL, never as a hidden BLOCKED). S2-c implements the table as
  code with one test per row and replays every cited recording through the product adapters (re-recorded on the
  snapshot versions in S2-b); two reviewers there. Revision 5 wrote it; the lead checked revision 5 against the
  decision log and the final reports, corrected one sentence of invariant 6 (missing auth is turn-level, row (d), not
  a check-level precondition) and adopted the ADR. Reported to the owner.
- Owner items carried in the ADR's open items: Codex App Server 0.171.0's moderation/display semantics (until slice
  S2-b' the live codex turn is reported FAIL; if the semantics prove undecidable, v1 cannot complete on 0.171.0 and
  that goes to the owner).
- No CR is needed by default (no locked file, check-plan entry or gate changes); CR-054 only if the optional items the
  ADR names are chosen.
