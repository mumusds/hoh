# Review record: M4-T05 TOOLSTREAM slice E (tool output routes, the host's re-read diagnostics, Tool20MiB frames)

## What

This is slice E of DC-T05-TOOLSTREAM (draft 4, binding lead design, `.hoh-dev/m4t05/`). It covers REQ-011 AC-011-05,
with REQ-027 AC-027-06 and REQ-012 AC-012-01 related.

The product changes:
- The host writes one `DEBUG tool_reread {...}` line from the attempt's `StreamReport` (lead ruling Q9-C2a). The
  counters are granted, refused, by_reason, timeouts, starts_refused, jobs and peak.
- The Tool20MiB reader produces its frames.

The tests E1-E4 (with P1) drive a large tool output through the product runner to the public routes and check it
byte-identical. Mutant E1-no-end keeps F13 (zero ToolEnd).

Developer: Codex. Commits:
- 'M4-T05: toolstream E red: exercise tool output routes, host diagnostics and the Tool20MiB reader (REQ-011, REQ-012)'
- 'M4-T05: toolstream E: report stdout rereads and produce Tool20MiB frames (REQ-011, REQ-012)'

Deviation, stated: on f2fad213, E1-E3 are red because the Q9 host line is missing, not because no ToolEnd arrives
(slice C2b already reads the block back). Draft 4 section 5.7's "Red: no ToolEnd (F13)" label is stale; F13 is kept
as mutant E1-no-end.

## Round 1 (one reviewer: a `FnOnce` callback before the facts projection is the only lifetime-adjacent change)

| Reviewer, ids | Verdict |
|---|---|
| Pi (author Codex), frozen checkout at fea487d5, TS-E-R-100..149 | PASS. No critical or high. Medium R-100; lows R-101, R-102, R-104; info R-103. |

The reviewer confirmed these expected values independently:
- 5,242,920 = 81,920 x 64 + 40.
- 21 parts.
- 307,201 and 262,091.
- The redaction by `str::replace`.

Findings:
- TS-E-R-100 (medium): E4 does not assert the refused branch's Q9 debug line. The product-side mutants R-debug-refused
  and R-debug-reason survive E1-E4.
- R-101 (low): the 936,237 B peak bound has no derivation.
- R-102 (low): this is the residual of draft 4 section 9 item 1, confirmed. The block fails closed with exact counts
  only when the agent exits right after the completion. E1's job takes 2.27 s in debug against `drain_grace` 2 s. The
  release timing is measured in S5b.
- R-104 (low): an assertion inside an async block hides its reason behind the fd-2 redirect.
- R-103 (info): the Err and None paths write no line. This is unreachable on the product path.

Review evidence: `.hoh-dev/m4t05/ts-e-review1-pi-report.txt`, `.hoh-dev/m4t05/ts-e-review1-pi-evidence/`.

## Fix 1 (author Codex) and lead check

Lead decision (`.hoh-dev/m4t05/lead-notes.md`, 2026-12-15T22:01:43Z): round 1 passes. The author fixes R-100, R-101,
R-103 (comment only) and R-104, red first, using the reviewer's mutants. A lead check follows, with no further round,
because the medium is fixed by a non-Claude author.

Commits:
- 'M4-T05: toolstream E fix1 red: the refused branch's debug line and a re-read-free turn's silence are pinned (TS-E-R-100) (REQ-011)'
- 'M4-T05: toolstream E fix1: the refused-branch debug line asserted, the peak bound derived, failures inside async blocks reported (TS-E-R-100, R-101, R-103, R-104) (REQ-011)'

What the fix does:
- E4 asserts the whole counters object of the refused branch:
  `{"attempt_id":"S2BP-TOOL5M/attempt-1","granted":0,"refused":1,"by_reason":{"not_this_turn":1},"timeouts":0,"starts_refused":0,"jobs":0,"peak":0}`.
  Each field cites the protocol and product source that fixes it.
- A new test replays the original recorded read-file turn and asserts zero re-read debug lines.
- The 936,237 B bound is derived in a comment and observed in E1-E3:
  65,536 + 262,144 + 4,096 x 48 + 411,949.
- `catch_unwind` around the async turn restores fd 2 before it reports. Under mutant D-E1-artifact the failure text
  `wrong artifact bytes` now reaches the test output.
- `log.rs` gets one comment (R-103). There is no production behaviour change.

The lead check (CTO, Claude; the author is Codex) read the fix diff fea487d5..006a2de0, which touches the test file and
one doc comment:
- No existing assertion is loosened.
- The Recorded case returns early only after asserting one complete end, the byte-identical body and zero debug lines.
- `check_raw`'s extra `"0"` applies only to the Recorded case.

Developer evidence (worktree `.hoh-dev/self-tests/m4t05/ts-e/fix1/attempt2/`, manifest sha256 `6edb809c...`):
- E1-E4 and the zero-line test: 1 passed each.
- Four mutants killed: R-debug-refused, R-debug-reason, X-debug-empty, D-E1-artifact. Sources restored byte-identical.
- The `product` target and the bundle exit 0.

Lead decisions:
- R-100, R-101, R-103 and R-104 are RESOLVED.
- R-102 stays a low under the S5b release measurement (Tool20MiB release timing NOT_RUN here).
- Slice E passes.

## Checks

- Developer self-tests: `.hoh-dev/self-tests/m4t05/ts-e/` of the worktree.
  - Slice run: whole hoh-app and hoh-agents 3197 passed, glyph inventory 35, bundle 2056 OK, 15/15 mutants killed.
  - Fix 1 attempt 2: as above.
- The branch was rebased by the lead onto main 'M4: FLAKE-48 review record (REQ-064)' before its first push
  (range-diff 4/4 '='). The record commit has the bundle and pre-pr; see the PR.
