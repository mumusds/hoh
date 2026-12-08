# Review record: FLAKE-25 (end facts of an interrupted public drain; the end gap's count)

## Lead summary

Why: a Pi retry cut (product_public_streams::chain::test_011_05_pi_retry_is_not_settled_through_product_runner) failed
intermittently: when the attempt ended with parts still queued for the public drain, the drain's one-second budget
expired and queued end facts (a native gap, registrations, generated diagnostics) were lost, so the stream read as
incomplete without its gap (FLAKE25-R-001), and the end gap's count included parts the writer had in fact committed
(F3-05). The R-002 publisher close did not wait for the exit delivery.

Change (developer Codex, two rounds): the drain hands every unwritten end fact (a part with no native body: gaps,
registrations, generated diagnostics and notices, every empty part) to the attempt's end transaction, which writes it
with the native identity the drain would have used (a fact the writer committed first is not written twice; FLAKE-25,
extending CR-054 section 3.6); bodies are never kept and stay counted in the end gap; the end gap's
`unrecorded_parts`/`dropped_bytes` subtract the kept parts that transaction actually wrote, from its own snapshot
(F3-05). Fix round 1: a completion (`complete=true`, empty or not) is not handed over while an earlier body of its
block (same attempt, native stream and `block_key`) is still queued -- both stay counted (R-100); a fact the drain
settled after finish began is never left in the handover store (R-151, pinned on a real Store with `shared: Some`).
The one-second finish budget, the 800 ms drain share, `UNWRITTEN_MAX`, `synchronous=FULL` and the other limits are
unchanged. docs/m4-native-public-streams.md describes the rule.

Commits: "M4: FLAKE-25 reproduce lost end facts and incorrect loss counts (REQ-011, REQ-014)" (red), "M4: FLAKE-25
preserve queued facts in the attempt end transaction (REQ-011, REQ-014)", "M4: FLAKE-25 fix1 reproduce premature block
completion (REQ-011, REQ-014)" (red), "M4: FLAKE-25 fix1 keep completion behind unwritten block bodies (REQ-011,
REQ-014)". Developer evidence: .hoh-dev/worktree-evidence/flake25/ (self-tests flake25, flake25-fix1, flake25-fix1b):
the original Pi cut 20/20 then 10/10; mutants m1-m3, n1 and M-B1b each killed by its named test (rc 101, 0 passed /
1 failed); core public 32, agents lib 421, app lib 336, the 12 named product regressions; bundle 1409 OK.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | A: Claude (FLAKE25-R-100..149), B: agy (FLAKE25-R-150..199), frozen hoh-wt/flake25-review at the first fix | PASS both; mediums R-100 (an empty completion marker handed over ahead of its unwritten body marks the block complete), R-151 (the handover unit tests ran with `shared: None`, so premature retention was untested); lows R-101, R-102, R-150, R-152 |

Lead decisions:
- Round 1 has no critical or high finding: passed. The two mediums were fixed in fix round 1 and checked by the lead
  (no re-review, docs/19 审查收敛): R-100's rule (unsettled_facts filters a completion behind a queued body of its
  block; Unwritten::keep applies the same rule to a batch) and its red (end_facts n1: "a block reads complete with no
  stored body or block gap"); R-151's real-Store test kills M-B1b at the Unwritten assertion (1 vs 0), for both the
  settled reply and the settle_native path.
- Lead observation (low, backlog FLAKE25-LEAD-OBS-1): a body lost before it was queued (a failed or cancelled send)
  is no longer in `queued`, so a later completion of its block is not held back by R-100's rule; the drain writes such
  a completion the same way when it runs normally, so this is the drain's general loss rule, not the handover's; the
  end gap counts the body.
- Lows R-101 (end gap reason after a facts-only loss), R-102 (ended()-level pins rm5-rm7), R-150 (codex::start keeps
  a sender clone in the ended task), R-152 (pi::start's turn.public = None not pinned): M4 low package.
- The developer's pre-pr on the pre-rebase head was stopped by the lead (the branch was rebased onto main 0f7fcaa9,
  range-diff 4/4 '='); pre-pr runs once on the head with this record.
