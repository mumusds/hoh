# Review record: ADAPTER-ITEM-RAW (adapter.* content fields were sent in clear on /v1/events)

## Lead summary

Why: `/v1/events` serves stored event payloads through `sse_event_json`. `public.tool_completed` and
`public.diagnostic` redact agent and tool content, but the same content went out unredacted on the same stream inside
`adapter.*` events (Codex App Server `adapter.item` command, aggregatedOutput and file changes; Codex exec
aggregated_output; and, found by the developer's audit, five more kinds). That breaks REQ-011 AC-011-05 (no secret or
hidden field in a client-readable model) and CR-028's public-field rule.

The developer audited every producer of the 14 `adapter.*` kinds in the four adapters, every content field, where it is
stored, whether it is sent, and which product code reads it (`.hoh-dev/adapter-item-raw/audit.md`). No product reader
needs a held field through the API: the timeline summary, the TUI rows, the Focus refresh and the ADR-032 read-only
judge read only the kind, HoH codes or the store.

The change (`crates/hoh-core/src/persistence/commands.rs`): the one `RAW_AUDIT_ONLY` table of M4-T11 S2-b' fix 1 grows
from 2 to 8 rows. These fields stay in the store and the raw audit, never go to a client, and the sent payload names them
in `raw_audit_only`:

| Kind | Fields held back |
|---|---|
| `adapter.item` | command, aggregatedOutput, aggregated_output, changes |
| `adapter.ui_request`, `adapter.ui_data` | request |
| `adapter.error`, `adapter.prompt_refused` | error |
| `adapter.turn_failed` | error, errorMessage |

Tests drive the real producer paths with secret-shaped values (the public stream's own redaction vectors): a hoh-core
unit test of `sse_event_json`; Codex App Server and exec producers (`crates/hoh-agents/tests/codex_adapter.rs`); Pi
(`pi_adapter.rs`); and one HTTP `GET /v1/events` read through a real `hoh __host`
(`crates/hoh-app/tests/product_public_streams/mod.rs`). Each asserts the stored row keeps the value, the SSE JSON has
neither the value nor the field, and `raw_audit_only` names it. `hold.rs` changes only the visibility of `client_sse`.

Developer: agy (implementation; evidence continuation in a second session after the measurement gate cleared).

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Pi, AIRAW-R-100..199 (completeness against every producer, no loss for any reader, tests and mutants) | PASS; lows 100-106 |

One reviewer: the change is a field filter (no deletion, process lifetime or concurrency).

Evidence:
- Developer: the 4 new tests red on the red commit's bytes for the stated reason (the SSE leak assertions) and green on
  the fix; hoh-core lib 1527 passed, hoh-agents lib 422 passed; the hold and focus regressions; all 10 mutants (each
  removes one entry or field) killed by the unit test and their producer test; static and bundles on the committed bytes.
- Reviewer: an independent producer inventory (65 sites); red x4 for the stated reasons on a separately built red
  export, green x4, the same whole libs, and its own mutant kill matrix (30 cells, all as expected).

Lead decisions (`.hoh-dev/adapter-item-raw/lead-decisions.md`): round 1 passes (no critical, high or medium). The lows
go to the M4 low package:
- R-100: the table is a per-kind deny list of top-level keys, while CR-028 asks for an allow list; a new or renamed
  content field would pass unnoticed. Candidate: hold `adapter.*` payloads by default and allow listed metadata, or a
  guard test that classifies every key each producer writes.
- R-101: docs/m4-native-public-streams.md still names only head/frame.
- R-102: a null field is named in `raw_audit_only`.
- R-103: `adapter.degraded.reason` interpolates Codex's pre-turn initialize error text.
- R-104: provider error text in `attempts.failure_reason` and input rejection reasons (a spec question for AC-011-05).
- R-105: the shared-target pitfall for red/green exports (process; already a brief rule).
- R-106: HTTP end-to-end coverage for `adapter.turn_failed` and `adapter.prompt_refused`.

Commits (cite by subject; the rebase merge rewrites hashes):
- M4: ADAPTER-ITEM-RAW red: assert SSE withholds raw adapter.* content fields
- M4: ADAPTER-ITEM-RAW withhold unredacted adapter.* content fields on SSE

Not run here: the live checks (no adapter behaviour change; the store and raw audit are unchanged). pre-pr runs on the
record commit before the PR.
