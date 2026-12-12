# Review record: M4-T10 host slice (committed Event pages, newest-first Timeline pages, input state by ID)

## Lead summary

Task: M4-T10, host slice (REQ-005, REQ-064) of the bounded TUI attach approved in CR-062 (baseline revision 43; record
`reports/reviews/M4-T10-CR062.md`), designed by the lead's binding design correction DC-T10-TRANSCRIPT
(`.hoh-dev/m4t10/dc-t10-transcript.md` §1, §3, §6; amended after CR062-R-100 and R-101). The slice adds the host side
of the three API refinements:
- **E**: `GET /v1/runs/{run_id}/events` and `GET /v1/project/events` return committed Events as `EventPage`s at a
  pinned watermark H: `limit` 1-500 (default 100), at most 256 KiB per serialized page with the envelope, a single
  larger Event alone with `oversize: true` (never truncated or dropped), exclusive `after_seq`/`before_seq`, `asc` or
  `desc`, `kinds`, and `attempt_id` on the Run route only; items byte-identical to the SSE data objects; 503
  `index_rebuilding` without a ready generation or while `indexed_through < H`; 410 `CURSOR_EXPIRED` with
  `snapshot_watermark` on a generation change; the cursor binds the scope, filters, order, limit, H, the generation and
  the host's project identity.
- **T**: `order=desc` on `listTimeline` and `listProjectTimeline` (the H13 union exact in both directions, the cursor
  binds the direction).
- **I**: `input_id` on `listInputStates`, read at the latest applied seq.
- ADR-041 decision 31's sentence follows the new reads.

Every new read is a registered statement in `query_sql` with plan tests (ADR-044, DC-CR046-TYPED): 9 Event statements
and the descending Timeline statements; `input_id` reuses the registered input reads. Files:
`crates/hoh-app/src/host/http.rs`, `host/query.rs`, `crates/hoh-app/tests/host.rs`,
`crates/hoh-core/src/persistence/event_page.rs` (new), `input_page.rs`, `mod.rs`, `query_sql.rs`,
`query_sql/tests.rs`, `timeline.rs`, `docs/adr/ADR-041.md`.

Branch `task/M4-T10-host`. Run 1 started on the CR-062 draft; the lead rebased its T and I commits onto main "M4:
low15 review record (REQ-064)" (CR-062 approved) with `rebase --onto` (range-diff 2/2 '='); before this record the
branch was rebased onto main "M4-T10: S2-A review record (REQ-064)" (range-diff 4/4 '='; main changed no file of the
slice in between).

| Role | Agent | Work |
|---|---|---|
| Developer | Codex gpt-6.3-astra | run 1: T and I (E stopped: the branch then carried the draft contract); run 2: E on the approved contract |
| Reviewer, round 1 half A | agy gemini-4-neon-high | T10H-R-100..199: contract exactness and HTTP semantics |
| Reviewer, round 1 half B | Pi | T10H-R-200..299: registered reads, plans, bounds and concurrency |

Two complementary reviewers because the slice changes `query_sql` (the ADR-044 trust base). Neither is Claude (the
DC and the ADR texts are Claude-written) nor Codex (the code's author).

## Round 1 half A (agy): PASS

A 62-check HTTP probe against a debug host built from the reviewer's export passed: the page-bound neighbours
262,143/262,144/262,145 and CR062-R-100's 262,188/262,189/262,190 bytes (with and without a real `next_cursor`), the
pinned and future watermarks, exclusive bounds, `desc` equal to the reversed `asc`, `kinds` refusals, `attempt_id`
(404 `BAD_REQUEST` for another Run's attempt; 400 `QUERY_INVALID` on the project route), 403, both 503 cases, 410
after a real rebuild (an ordinary restart keeps the generation), byte identity with the SSE `data:` objects, a cursor
replayed across two hosts with the same generation, Run, seq and H refused, the Timeline `desc` union on both routes,
`input_id` at several watermarks. Whole `host` and `ui_queries` targets and the developer's named tests passed; 9 own
mutants killed.
- T10H-R-100 (low): `input_page::query_filtered` accepts `input_id == Some("")` below HTTP (HTTP refuses it with 404
  `BAD_REQUEST` at `query.rs`); `event_page::query` refuses an empty `attempt_id` at the same layer.

## Round 1 half B (Pi): PASS

All new statements registered; with QPSG off and on and on a 10,000-row history after `ANALYZE` every plan is a
`SEARCH` on its declared index (no `SCAN`, no temp B-tree), `run_id IS ?1` serves the project (NULL) and Run scopes.
The page bound holds without loading payloads first (positions only, then one `EventBySeq` at a time; 500 x 20 KiB
events stay within 256 KiB; a 300 KiB Event alone with `oversize`); a 15-kind `desc` merge with `attempt_id` exact.
One read transaction per page; pinned H against concurrent commits, 410 on a generation switch and 503 while
rebuilding verified. Mutants: a residual kind filter, a missing per-kind LIMIT and an unregistered read killed.
- T10H-R-200 (low): removing the page's read transaction (mutant M3) is not caught by a test; `query_in_tx` could
  `debug_assert!(!conn.is_autocommit())` as `ui_projection.rs` and `ui_task.rs` do.

## Lead decisions

- Round 1 passes: both halves PASS, no critical, high or medium (docs/19 审查收敛).
- T10H-R-100 and T10H-R-200 -> M4 low backlog (defence below the HTTP layer and a single-snapshot guard; the HTTP
  contract and the one-transaction read are correct today).
- Q-b (DC-T10-TRANSCRIPT): `projection.activity`'s bindings carry no `attempt_id` (`activity_view.rs`), so the client
  slice decides how an Attempt's page is opened from the activity view.

## Verification (self-test, not acceptance; no live agent started)

- Developer run 1 (T, I): 4 new tests red -> green by full path; 7 mutants killed (reverse, inclusive, direction,
  duplicates, watermark, id-binding, plan); related targets 261 passed; clippy, fmt, static; bundle 1704 OK on each
  commit (scratch relock of the draft contract at the time). Evidence `.hoh-dev/self-tests/m4t10/host/`.
- Developer run 2 (E): 12/12 named E/T/I tests; related modules and targets 346 passed, 0 failed, 4 ignored; 18/18
  mutants (11 E, 7 T/I); 9 new registered statements, 13 EXPLAIN scenarios; all registered plans 119/119 with QPSG
  off and on; clippy, fmt, static; bundle 1723 OK (3 skipped) on both commits; candidate
  `CAND-a72c4ea3f0f551841f1ff0d642ed0cedc7c03c39ce754c55421167daa2bb76e1` at the pre-rebase head. Evidence
  `.hoh-dev/self-tests/m4t10/host/e/` (moved to `.hoh-dev/worktree-evidence/m4t10-host/` after the merge).
- Reviewers: `.hoh-dev/m4t10/host-review-a-agy-evidence/`, `.hoh-dev/m4t10/host-review-b-pi-evidence/`.
- Record commit: bundle and pre-pr, see the PR.

## Commits (cite by subject)

- M4-T10: host red: pin Timeline direction and input lookups at H (REQ-005, REQ-064)
- M4-T10: host seek Timeline pages in either direction and read input state by ID (REQ-005, REQ-064)
- M4-T10: host red: specify committed Event pages, registered reads and bounds (REQ-005, REQ-064)
- M4-T10: host page committed Run and project Events at a pinned watermark (REQ-005, REQ-064)
- M4-T10: host slice review record (REQ-005, REQ-064)
