# Review record: M4-T05 TOOLSTREAM slice D (the live judge's B' branch)

## What

DC-T05-TOOLSTREAM (draft 4 under r4 final, r5 and r5 final; binding lead design, `.hoh-dev/m4t05/`) slice D, rule
BR-12 and the tests D1-D6, D8 of section 5.6 (REQ-027 AC-027-06, REQ-011). Test code only, under
`crates/hoh-app/tests/public_streams_live/` (`judge.rs`, `judge/reread.rs` new, `judge/native.rs`, `driver.rs`, and
compile-only struct literals in `judge/frames.rs`, `judge/replays.rs`), plus one note in `docs/adr/ADR-045.md`:
- the live judge re-reads a reduced Codex v2 `commandExecution` block from the attempt's raw stdout through the product
  reader's frames (BR-12.3 selection, BR-12.4 items 1-6: raw frame digest, strict-unique keys, thread/turn routing from
  exactly one success response each, the real `item/started`, the BR-6.8 success and failure shapes, no
  `native_frame_reduced` gap);
- a B' part never reaches the existing rules (BR-12.2: no fallback); every other part is judged as before.

No product behaviour changes. D7 (pinning the judge's L, P and keyword list to the product's) is deferred to slice C2b:
on main the product's `SECRET_KEYWORDS` is private and L/P do not exist yet; the judge keeps one constant block.

Developers: Grok (run 1, stopped by a rate limit), Codex (run 2, stopped by its content filter), Claude (run 3, a fresh
session, which kept run 2's fixtures with fixes and wrote the verifier itself). Commits: 'M4-T05: toolstream D red: the
live judge's B' tests D1-D6, D8 with old-behaviour stubs (REQ-027)', 'M4-T05: toolstream D: the live judge's B' branch
verifies reduced commandExecution blocks (BR-12) (REQ-027, REQ-011)'.

## Round 1 (one reviewer: test-side judge code, no file deletion, process lifetime or concurrency change)

| Reviewer, ids | Verdict |
|---|---|
| Pi (none of the three authors), TSD-R-100..199 | PASS. No critical, high or medium. Low R-100. |

The review verified BR-12.2 to BR-12.5 at each call site, the design questions Q-a..Q-e and the compile-only touches;
re-ran the red cells on the red commit (D1 red; D5, D6 red on the new interface; D2, D3, D4, D8 guards green), D1-D6
and D8 on the head, the whole `public_streams_live` target (233 passed, 1 ignored live test), the developer's ten
mutants (all killed) and four of its own (three killed); and a forged-block probe (shifted offsets, reordered or extra
part, wrong `withheld_bytes`, a body differing by one redacted keyword, a gap-only block, another item id: all FAIL
`frame_identity`).
- TSD-R-100 (low): `candidate()`'s `p.part >= 1` bound has no test on an accepted Reduced frame (the reviewer's
  `part >= 0` mutant survives D4 because D4's part 0 sits on a Line frame) -> M4 low backlog.

## Lead decisions

- Q-a: `no_invented_complete` uses `native_end_by` with the parts (a valid B' block's complete last part needs it);
  `native_end_in` and every non-B' verdict are unchanged (the whole target passes unchanged).
- Q-b: a BR-6.8 Closed block or a block whose body was dropped matches no BR-12.4 shape and FAILs `frame_identity`
  (BR-12.4 item 5 "anything else fails": a false FAIL is acceptable, a false PASS is not).
- Q-c..Q-e as written; the compile-only literals in `frames.rs`, `replays.rs` and `judge.rs` are accepted.
- Round 1 passes; TSD-R-100 deferred as a low. D7 lands with C2b.

## Checks

Developer run 3 (`.hoh-dev/self-tests/m4t05/ts-d/run3/` of the worktree): red cells as above; green D1-D6, D8 rc 0;
whole `public_streams_live` 233 passed, 1 ignored; m1-m10 killed (sources restored, sha256 checked); static and bundle
(1854 OK) rc 0 on the red and green trees; slot sessions left no `hoh __host`. Review evidence
`.hoh-dev/m4t05/ts-d-review1-pi-evidence/`. Branch rebased by the lead onto main "M4-T05: S5b-P review record (REQ-012,
REQ-064)" (2/2 '='). Record commit: bundle and pre-pr, see the PR.
