# M4-T08 closing slice: the audit's open test and document points

Scope: AC-016-01 and the findings T08AU-M-001, T08AU-M-002, T08AU-L-003 (readiness audit), T08S3B-R-100 and T08S3B-R-101 (S3b review).
Tests in `crates/hoh-app/tests/keyboard/` and section c of `docs/adr/ADR-041.md`; no product code changes.

Author: Claude (delegated developer session).

## Round 1 (2026-12-23, commit 'close: the status line shows `stale [~]` on the real screen', reviewer Pi)

PASS: no critical, high or medium; two lows. By the brief the reviewer read the code and the author's logs and ran no build or test.

| Id | Severity | Disposition |
|---|---|---|
| T08AU-M-001 | medium (audit) | Fixed: after the host stops, the real screen's status line shows `stale [~]` |
| T08AU-M-002 | medium (audit) | Fixed: ADR-041 states the marker line, the gutter and its narrow-width limit as PK5a left them |
| T08AU-L-003 | low (audit) | Fixed: an empty PTY stream is refused by the stream check |
| T08S3B-R-100 | low | Fixed: a refused save leaves the names in `.hoh/` unchanged |
| T08S3B-R-101 | low | Fixed: the mode of `host.sock` returns through a Drop guard, also after a panic |
| T08C-R-100 | low | Accepted: an unrelated file that appears in `.hoh/` during the refused save fails the test; it can never pass wrongly. If it happens, find the cause; no exception list |
| T08C-R-101 | low | M4 T07 low batch: name the third marker rule in ADR-041 and state one width threshold |
| T08C-D-001 | low | PK5a part 2: the Timeline header says `stale` without `[~]` |

## Verification

- The author's self-tests: five mutants, all caught, each for its expected reason; the changed PTY tests 10 of 10; 67 keyboard tests.
- Reports and evidence: `.hoh-dev/m4t08/close-review1-pi*`. The result of the pre-pr on the combined branch is in the PR description.
