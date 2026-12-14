# Review record: M4-T05 TOOLSTREAM slice C2a (driver grants for reduced command completions)

## What

DC-T05-TOOLSTREAM (draft 4 under r4 final, r5 and r5 final; binding lead design, `.hoh-dev/m4t05/`) slice C2a, rules
BR-4 (4.1-4.7), BR-15, R-402, R-503 and BR-16/Q9 (REQ-011 AC-011-05, REQ-027 AC-027-06). Code under
`crates/hoh-agents/src` only (`process.rs`, `codex/app_server.rs`, `frame.rs`, `public_stream.rs`, and a closure type
in `codex/tests.rs`):
- the stdout reader hands a candidate frame (a reduced Codex v2 `commandExecution` completion with a raw copy) to the
  driver with an ask, waits for the answer (30 s, abandon first in a biased select) and only then maps and publishes it;
- the driver computes the grant before it dispatches the frame: per-turn start table (64 ids, 256 B each), strict
  unique keys of the completion, the start and the thread/turn responses, turn and thread routing, the seq binding;
- the reader keeps its own start table (R-402: full refuses new ids only and counts them; no eviction);
- `StreamReport` counts `reread_granted`, `reread_refused` and `reread_refused_by_reason` (a closed set of 15 static
  reasons whose sum equals `reread_refused`; Q9 ruling: the host writes the debug line from it in slice E).

C2a computes, returns and counts grants only. Public output is unchanged for a grant and for a refusal: no new public
part, event kind, SQL or persisted format. C2b consumes the grant. No CR.

Developer: Codex (the C2a run, the Q9 follow-up and fix 1). Commits: 'M4-T05: toolstream C2a red: pin driver handoff and
reader ordering (REQ-011, REQ-027)', 'M4-T05: toolstream C2a: bind reduced completions to driver grants (REQ-011,
REQ-027)', 'M4-T05: toolstream C2a: pass a command flag to the start table (REQ-011, REQ-027)', 'M4-T05: toolstream C2a
red: refusal reasons as StreamReport data (REQ-011)', 'M4-T05: toolstream C2a: refusal reasons as StreamReport data (Q9)
(REQ-011)', 'M4-T05: toolstream C2a: the production drive loop answers a reader ask (TS-C2A-R-100) (REQ-011)'.

## Round 1 (two complementary reviewers: C2a changes concurrency and process lifetime)

Candidate: the Q9 green commit. Diff: from the slice's base on main ('M4-T05: toolstream A: FLAKE-59 fix review record
(REQ-011)') to that commit, with the two red commits listed above.

| Reviewer, ids | Half | Verdict |
|---|---|---|
| Claude, TS-C2A-R-100..149 | A: concurrency and ordering (BR-4.3, BR-4.4-4.6, R-402, R-503, Q9) | PASS. No critical or high. Medium 100; lows 101-106. The developer's 23 mutants killed; 8 of 13 own mutants killed. hoh-agents lib 483 passed, 0 failed, 3 ignored; glyph inventory 35 passed. |
| Pi, TS-C2A-R-150..199 | B: process lifetime (BR-4.7, BR-15, drop paths, test timeouts, test temp files) | PASS. No critical or high. Lows 150-154. 18/18 mutants killed (11 developer, 7 own); probes R-158 (driver gone, Process dropped with the ask queued) and R-159 (a real child exits while the ask is held: Exit after the 2 s drain grace, no orphans) pass. |

Both reviewers checked the five questions of their half against code and cells and found no counter-example:
- the candidate is delivered once and published only after the answer; later frames do not overtake it;
- `Process::next` drops the routing and the ask is refused at once (`dropped_ask`);
- every grant input the reviewers forged (another turn's completion, escaped duplicate keys, stale or late starts) was
  refused;
- both tables are bounded and the counters always sum.

Findings and lead decisions (`.hoh-dev/m4t05/lead-notes.md`; docs/19 审查收敛):
- **TS-C2A-R-100 (medium) FIX:** no test ran the production `drive` loop answering a reader's ask; mutant R5 (`drive`
  passes `ask: None`) survived the C2a tests and the whole lib. A one-line regression would refuse every product
  candidate as `dropped_ask` with nothing failing until slice E. Fixed in fix 1 by the author; the lead checked it and
  ran no new round (docs/19: a medium after a passing round). New test
  `codex::app_server::toolstream_c2a::test_011_05_drive_answers_the_readers_ask`: only the peer is scripted, the real
  `drive` answers the real reader's ask, and the test asserts `reread_granted == 1` with no refusal. Mutant R5 makes it
  fail (rc 101, `reader refusals: {"dropped_ask": 1}`); green rc 0.
- **Lows to the M4 low backlog** (`.hoh-dev/m4-low-backlog-lead.md`, batched before milestone QA):
  - TS-C2A-R-101: abandon's priority over a ready answer is not pinned (mutant R6).
  - TS-C2A-R-102: the grant's `deadline_at` check is not pinned (mutant R11).
  - TS-C2A-R-103: the "no top-level id" half of check 3 is not pinned (mutant R12).
  - TS-C2A-R-104: "no raw copy, no ask" is C2b's C8(d); C8(d) must assert that no ask is sent.
  - TS-C2A-R-105: the driver forgets a completed id; the reader's hold covers it today.
  - TS-C2A-R-106: `start_table_full` counts in `reread_refused`; slice E's debug line must explain it.
  - TS-C2A-R-150: `for_family` hard-codes the Codex v2 family; C2b moves it to the families field
    `reduced_output_reread` (carried into the C2b brief).
  - TS-C2A-R-151: `Refused` answers are not bound to the seq (never a grant; reason attribution only).
  - TS-C2A-R-152: the driver table's 64 entries count text items too (as BR-4.4/BR-15 state; a change needs a CR).
  - TS-C2A-R-153: G14's "not read before the answer" assertion depends on tokio's `Chain::poll_read`.
  - TS-C2A-R-154: the test tee copy lives in the system temp dir and is unlinked at once (answered, no defect).

## Lead check of fix 1 (2026-12-14)

The diff from the Q9 green commit to fix 1 is two files, test code only: `codex/app_server.rs` +74 lines inside
`#[cfg(test)] mod toolstream_c2a`, and in `process.rs` the fixture `fn completion` of the `#[cfg(test)] mod
toolstream_c2a` made `pub(crate)` so the new test can build the frame. The developer's evidence
(`.hoh-dev/self-tests/m4t05/ts-c2a/fix1/` of the worktree): R5 red rc 101 and green rc 0 as stated, the mutated
source restored byte for byte (sha256), `cargo test -p hoh-client --locked --test ui_glyph_inventory` 35 passed, the
worktree clean.

## Checks

- C2a run (Codex, `.hoh-dev/self-tests/m4t05/ts-c2a/`): G0-G16 red on the red commit, green on the head; 22 mutants
  killed by their named tests; full targets 1453 passed, 0 failed, 29 ignored; static and bundle rc 0 before each
  commit.
- Q9 (Codex, `.../ts-c2a/q9/`): the Q9 test red on its red commit (`missing reread_refused_by_reason`), green on the head;
  static and bundle rc 0 before both commits.
- Fix 1 as above. The record commit runs the bundle and pre-pr (`.hoh-dev/m4t05/tsc2a-final/`).
