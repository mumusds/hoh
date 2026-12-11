# Review record: M4 low package 10 (native public streams, readiness and spawn test pins)

## Low package 10 (lead summary)

Scope: lows from FLAKE-25, M4-T11 S2-b-pre (S2BP), M4-T09 (T09R), READY-01 and FLAKE-30 (REQ-011, REQ-013, REQ-014,
REQ-016, REQ-027, REQ-031). Developer: Codex (runs 1-3). The lead finished run 3's last commit mechanically (below).
Reviewer, round 1: Claude (not Codex), LOW10-R-100..199.

What was delivered (per-item table: the developer's run 1 report `.hoh-dev/m4-low10/codex-final.txt`):
- **FLAKE25-R-150 (fixed):** after Codex `start` hands the stdout reader over, a Turn still held by the gate no
  longer keeps the Publisher, so the public receiver sees EOF (`codex.rs`).
- **S2BP-R-654 (fixed):** once the public queue is closed, a mode whose normalizer does not judge stops normalizing;
  native frame delivery, receive positions and loss counts continue in every mode (`process.rs`).
- **T09R-107 (fixed):** `settled` is per turn. Each mode's native turn-start frame clears it (Claude `system/init` or
  `system/turn_starting`, exec `turn.started`, App Server `turn/started`, Pi `agent_start`). What settles a turn is
  unchanged; retries and `agent_end` still do not settle. An EOF before the current turn settles is
  `native_stream_unfinished`. The doc states the multi-turn rule.
- **T09R-600 (fixed):** a segment's `redacted` flag comes from the byte ranges of the markers the redactor introduced,
  never from searching the text. A marker that straddles a 1 MiB boundary flags both segments; an agent's own
  `[redacted]` text flags nothing. No marker byte is removed or changed.
- **Test pins:**
  - FLAKE25-R-152: Pi's public EOF while the turn is held;
  - T09R-601 / T09R-701: the exact-byte retention window;
  - S2BP-R-601: the reader's `Withheld` reasons for unreadable frames;
  - READY01-M5: a shared spec does not cross Run task boundaries. This test kills the compound mutant that removes both
    the SQL Run condition and the `planned` filter. The SQL-condition-only mutant survives behind the filter, as the
    developer stated; no claim is made that it is killed.
  - READY01-R-002 / F4: a review pass keeps Commander-unavailable and blocked-capability states;
  - FLAKE30-R-001 / R-002: spawn registration under a concurrent start, and the explicit owner until wait.
- **Closed with no change:**
  - S2BP-R-201: the single-family assumption is already a fail-closed guard.
  - M4T06S3-111: the original mutants were not archived, so a first-red record of merged tests cannot be produced
    after the fact. The 11 tests pass. No invented mutant is labelled the reviewer's.

Lead finish of run 3: the T09R-600 fix was staged by the developer (tree f394c201; bytes equal to run 2's green
snapshots, checked by the lead), static passed, and only its pre-commit bundle was not run. The lead ran the bundle on
that exact staged tree (1520 OK, the tree unchanged before and after) and committed the two staged paths with the
developer's planned subject. The lead changed no code (`.hoh-dev/m4-low10/lead-finish/`).

| Round | Reviewer | Diff | Verdict |
|---|---|---|---|
| 1 | Claude, LOW10-R-100..199 | 7b73b1c0..b791d92b (6 commits, 11 files) | PASS: six lows, no critical, high or medium. |

The reviewer's evidence:
- One slot session. Baseline: hoh-agents lib 438 passed, hoh-core readiness 26, spawn 21, hoh-app readiness 18,
  product_public_streams 23.
- Mutants:
  - T09R-107: one per mode, each killed by its own mode's test.
  - T09R-600: search-by-text, first-segment-only and whole-block clone, all three killed.
  - Spot checks of 8 run-1 items, all killed as claimed.
- The lead-finished commit's files are byte-equal to run 3's green snapshots.
- Report: `.hoh-dev/m4-low10/review-claude-final.txt`; evidence: `.hoh-dev/m4-low10/review-claude-evidence/`.

Findings (all low), lead decision: deferred to the M4 low backlog (`.hoh-dev/m4-low-backlog-lead.md`), per docs/19:
- **LOW10-R-100:** the current-turn tests cover only start/end/start. Two mutants survive: clearing `settled` on every
  frame, and counting `agent_end` as settled. Add an end, then a non-start frame, then EOF case per mode, and a Pi
  `agent_end` EOF case.
- **R-101:** no case where a marker ends or starts exactly at a 1 MiB segment boundary; the `<=` overlap mutant
  survives.
- **R-102:** the T09R-701 test's comment overstates what it alone detects. The whole suite still detects the
  cut-only mutant.
- **R-103:** `publish` re-segments a `PublicPart` with an empty marker list. Unreachable today: every production part
  is already segmented by the Normalizer.
- **R-104:** a test helper still compares `redacted` with a text search. It agrees with the inputs used today.
- **R-105:** a doc sentence places Pi's Handled/State in the public-stream `settled` paragraph; they belong to the
  Attempt verdict. No behaviour change.

Commits (cite by subject; the rebase merge rewrites hashes):
- M4: low10 FLAKE25-R-150, FLAKE25-R-152, T09R-601, T09R-701, S2BP-R-601, S2BP-R-654: pin stream lifetimes and
  boundaries
- M4: low10 READY01-M5, READY01-R-002, FLAKE30-R-001, FLAKE30-R-002, S2BP-R-601: pin isolation tests and retain
  stream assertions
- M4: low10 red: T09R-107 pin current-turn EOF gaps / M4: low10 T09R-107 reset settlement at each native turn start
- M4: low10 red: T09R-600 pin per-segment marker provenance / M4: low10 T09R-600 carry introduced marker ranges
  through segmentation

The branch was rebased onto main at the DC-CR046-TYPED S4 review record with no conflicts. The range-diff is all
`=` (`.hoh-dev/m4-low10/rebase-range-diff.txt`). Not run here: the live checks (no live-agent behaviour is claimed).
pre-pr runs on the record commit before the PR.
