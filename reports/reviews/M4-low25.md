# Review record: M4 low package 25 (raw-byte keys and the native session identity in the live public-stream judge)

## Lead summary

Package 25 of the M4 low backlog. Two files of the live public-stream acceptance's test infrastructure:
`crates/hoh-app/tests/public_streams_live/observe.rs` and `driver.rs`. REQ-014 (AC-014-05), ADR-045 decisions 1 and
6, CR-061, DC-LOW21-OWN-FRAME O1.

It fixes:
- LOW22-R-100 (medium, pre-existing): the K4a merge across turns is keyed on raw path bytes.
- LOW22-R-105 (low): `GateFacts::verified` compares paths byte for byte.
- Three findings of the developer's key audit, each fixed red first:
  - `Proc::argv0` de-duplicates on raw bytes;
  - `compat_holds` compares paths byte for byte;
  - `native_session` matches raw bytes.

Round 1 found the package's critical: the native session check was a substring match. Fix 1 replaced it with the
identity frame of each family, decoded and compared by whole value. This judge is the one M4-T11's formal
adapter-live run uses, so the package is mainline-blocking for M4-T11 (owner directive 2026-12-14: a real blocking
defect).

Branch `task/M4-low25`, rebased by the lead onto main before the record.

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Codex gpt-6.3-astra, LOW25-R-100..199 | the package (2 commits) | FAIL: critical R-100; mediums R-101, R-102, R-104, R-105; low R-103 |
| 2 | Claude (fresh), LOW25-R-200..299 | fix 1 (2 commits) | PASS: low R-200 |

Author: agy (the package and fix 1). No reviewer is an author. A first round-2 session (Codex) stopped on its
provider's content filter before it wrote any finding. Round 2 was then run by Claude: the agent-fleet rule names
Grok or Claude after a content filter, and agy wrote the package.

Commits:
- 'M4: low25 red: K4a raw-byte merge, byte-exact gate/compat paths, and raw-byte argv0/native_session tests
  (LOW22-R-100, R-105) (REQ-014)'
- 'M4: low25: raw-byte K4a merge, byte-exact gate/compat paths, and raw-byte argv0/native_session (REQ-014)'
- 'M4: low25 fix1 red: native session identity from the identity frame and the cancel turn through judge_check
  (LOW25-R-100, R-104) (REQ-014)'
- 'M4: low25 fix1: native session identity from the family's identity frame, whole-value equality (LOW25-R-100,
  R-104) (REQ-014)'

## Round 1 (Codex): FAIL

- **LOW25-R-100 (critical, pre-existing, in the changed expression).** `judge_attempt` held the native session when
  the product's recorded `native_id` occurred as a substring anywhere in the raw stdout bytes. Three consequences:
  - an id that is a prefix of the real one was accepted;
  - an id that appeared only in an unrelated field was accepted. The end-to-end recipe replaced the init id six
    times and kept the old id only in a diagnostic field, and still got `native_session_held=true`;
  - a JSON-escaped equal id was rejected.

  This was a false-PASS hole in the formal AC-014-05 check.
- **LOW25-R-104 (medium, in the diff's call chain).** Mutant V5 (`judge_check` passes `None` for the cancel turn)
  survived.
- **To the M4 low backlog (lead decision):**
  - R-102 (medium, in the diff): a hash failure's rendered error text enters the merge key, so rows split by error
    text. This produces duplicate records only, never a false PASS.
  - R-101 and R-105 (medium, outside the diff).
  - R-103 (low).

## Fix 1 (agy, the author)

- **R-100.** `native_session_holds(family, log, raw_bytes, native_id)` reads the complete frames with the product's
  `hoh_agents::frame::FrameReader`. It then takes the session id from the identity frame each family names in
  ADR-045:183:
  - Claude's `system`/`init`;
  - Codex app-server's thread start/resume response;
  - Codex exec's identity frame;
  - Pi's new-session response or `get_state`.

  Further rules:
  - duplicate JSON keys inside an identity frame are refused;
  - the decoded value must equal the product's record exactly;
  - a missing identity frame fails, and so do conflicting ones, each with its family named.

  The red tests on the red commit failed for their stated reasons: prefix, wrong field, escaped, non-identity frame,
  no identity frame, conflicting frames, and the end-to-end mismatch recipe of round 1. All pass on the head.
- **R-104.** `low25_fix1_r104_judge_check_merges_cancel_turn_k4a_into_verdict` calls `judge_check`, the entry point
  the live driver calls. V5 fails it.

## Round 2 (Claude): PASS

The reviewer re-ran round 1's six-case matrix and end-to-end recipe on base and head:
- **Base:** rc 101 (the recipe's inserted file hash equals round 1's).
- **Head:** rc 0, and the recipe gives `native_session` FAIL.

It also ran three further checks:
- **Near-miss matrix:** 72 cases through `judge_attempt` over the four families, with no wrong verdict on head. Cases
  that should be refused were refused:
  - another family's frame shape;
  - a late or foreign identity frame;
  - duplicate and escaped keys;
  - non-string ids;
  - nested ids, NFD/NFC, and others.

  Cases that should be accepted were accepted.
- **Real logs, offline:** the parser ran over the 88 stdout logs of S2-d runs 2 and 3, read only. Every log yields
  exactly one distinct id per family, equal to the product's record wherever one was recorded. A prefix, another
  real id or an empty record is refused.
- **Mutants:**
  - substring matching restored: killed by 9 tests;
  - V5: killed by the R-104 test;
  - "any identity frame equal is enough": killed;
  - "first identity frame only": killed;
  - four fail-closed branches survived the whole non-live target (260 passed): duplicate keys, a missing id,
    Claude's `subtype == "init"`, and Codex's `method` exclusion.

- **LOW25-R-200 (low, test strength) → M4 low backlog.** The four surviving branches are correct today, and the
  reviewer's probes show their refusals hold. None of them can produce a false accept on logs the product writes. They
  only lack named tests.

## Checks

- **Developer evidence** is untracked in the worktree under `.hoh-dev/self-tests/m4-low25/` and `.../fix1/`:
  - reds rc 101 and greens rc 0 per test;
  - the package's six mutants and fix 1's mutants each killed by a named test;
  - static and bundle rc 0 before each commit.
- **Round 2 evidence:** `.hoh-dev/m4-low25/review2-claude-evidence/` in the main checkout (`cells.tsv`, `SHA256SUMS`).
- **Record commit:** runs the bundle and pre-pr (`.hoh-dev/m4-low25/final/`).
