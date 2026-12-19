# Review record: M4 pre-QA package PK8 (docs, one module comment, one exit hint, a docs/24 lesson)

## What

PK8 is a package of the M4 pre-QA program (lead rulings R1-R8 in `.hoh-dev/m4-preqa/lead-rulings.md`, on Pi's
inventory `.hoh-dev/m4-preqa/inventory.md`). It closes six low-backlog items. None of them changes product behaviour
except the exit hint of `scripts/product/cargo-tests.sh`.

| Item | Change |
|---|---|
| S2C2-FIX2-DOC-L43 | `docs/m4-native-public-streams.md` states the diagnostic aggregation key as `public_stream.rs` uses it, `(activity, frame_kind)` per native stream, at every place it is described |
| S2C4-R-200 | the module comment of `crates/hoh-app/tests/public_streams_live/e2e/frames.rs` describes what the product persists for the reduced codex exec item |
| S2E-MANIFEST-DOC | `docs/22-tooling.md` lists `tools/bundle_manifest.py` |
| FLK3639-R-302 | `docs/22-tooling.md` records that an empty `objdump -dr` listing fails a machine-code comparison, never "equal" |
| CARGO-TESTS-MKTEMP | when `cargo-tests.sh` created its own integration evidence directory, it prints once, at exit, a copyable command that removes exactly that directory (`rm -rf -- %q`); it never deletes anything and never changes the exit code; new `tests/bundle/test_preqa_pk8.py` |
| STALL-VERIFY | `docs/24-dev-lessons-to-product.md` 6.16: a test's scope follows what it reads (the glyph inventory reads every workspace member's MIR), not the crate it lives in |

Commits (in order):
- 'M4: preqa-pk8: red test for cargo-tests.sh exit removal hint (CARGO-TESTS-MKTEMP; REQ-064)'
- 'M4: preqa-pk8: print removal hint at exit for created m4-integration dir (CARGO-TESTS-MKTEMP; REQ-064)'
- 'M4: preqa-pk8: align diagnostic aggregation keys with public_stream.rs (S2C2-FIX2-DOC-L43; REQ-027)'
- 'M4: preqa-pk8: fix reduced codex exec module comment in e2e/frames.rs (S2C4-R-200; REQ-027)'
- 'M4: preqa-pk8: document tools/bundle_manifest.py in docs/22 (S2E-MANIFEST-DOC; REQ-066)'
- 'M4: preqa-pk8: record empty objdump -dr comparison rule in docs/22 (FLK3639-R-302; REQ-052)'
- 'M4: preqa-pk8: add docs/24 lesson on cross-crate test input scope (STALL-VERIFY; REQ-055)'
- 'M4: preqa-pk8 lead red: the printed removal command is run with rm stubbed and must remove exactly the created directory, also for a path with shell metacharacters (PK8-R-101, PK8-R-103; REQ-064)'
- 'M4: preqa-pk8 lead: the removal hint ends with its %q operand, and docs/24's lesson names every workspace member the glyph inventory reads (PK8-R-101, PK8-R-103, PK8-R-100; REQ-064, REQ-055)'

Authors:
- The package: agy.
- Fix 1 and the rulings: the lead (Claude).
- Reviewers: Grok in round 1 (agy wrote the package) and a fresh Grok session in round 2 (the fix is Claude-authored).

## Round 1 (Grok, PK8-R-100..149, at b56310676): FAIL

- PK8-R-101 (high): the test still passed with `%q` replaced by `%s`. A printed `rm` of a path with a space would then
  remove the wrong directory. The script itself was safe; its test did not pin the quoting.
- PK8-R-100 (medium): docs/24 6.16 said the inventory scans four crates. It scans every workspace member, including
  `tools/terminal-width`.
- PK8-R-102 (low): the `public_stream.rs:1020` comment; already backlog item PK8-OBS-001.
- PK8-R-103 (low): a `)` after the `%q` operand broke the copied command.

Lead fix 1 (red first): the test now takes the hint's `rm -rf -- ...` command from the printed line, runs it with
`bash --norc --noprofile` in an empty directory, with `PATH` only and `rm` stubbed to print its arguments, and requires
exactly `['-rf', '--', <the created directory>]`. A new case uses a directory name with spaces, `*`, `$HOME`, quotes and
`$(touch ...)`. The red failed 7 cases on b56310676. The hint now ends with its `%q` operand, and docs/24 names all
five members. Lead mutants (no printf; the script removes the directory; `%s`) were each killed
(`.hoh-dev/m4-preqa/pk8-lead-fix1/`); bundle 2678 OK.

## Round 2 (fresh Grok, PK8-R-150..199, fix diff b56310676..1101c7b1a): PASS

PK8-R-101, PK8-R-103 and PK8-R-100 closed. The red failed 7 cases on the red commit for the stated reason; the module
passed on the head. The reviewer's three mutants (`%s`, no `--`, another path) were each killed. A probe showed that a
command placed before `rm` on the line does not run, and the metacharacter directory name runs nothing. The two
unwrapped `cargo-tests.sh` tests of `test_m4measure.py` passed. Seven `cargo-tests.sh` tests that need
`m4measure exclusive` or real systemd were not run (barred in a review); by reading, none asserts the hint text.
Evidence: `.hoh-dev/m4-preqa/pk8-review2-grok-evidence/`.

## Deferred (M4 low backlog, `.hoh-dev/m4-low-backlog-lead.md`)

- PK8-OBS-001 = PK8-R-102: the `public_stream.rs:1020` comment (package PK4a).
- PK8-R-150 (low, outside the fix diff): `ui_glyph_inventory.rs`'s module header and DESCRIPTION still name four
  members; the code scans all five.
