# Review record: FLAKE-96 (TUI replay metamorphic split difference)

## What

FLAKE-96 is the `metamorphic_difference chunking split` refusal of the m4measure TUI replay (B6): replaying the same
capture in reads cut at seeded places gave another screen than the whole stream. It recurred on unrelated branches'
pre-pr (`t05::test_012_01_t05_driver_captures_replays_and_restores_socket`) and was promoted to a dedicated fix.

Root cause (reproduced): `vte 0.15.0` (through `vt100 0.18.1`), `advance_partial_utf8` (`src/lib.rs:692-701`) returns
`valid_bytes - old_bytes` instead of the reassembled scalar's length, so when one `process()` call ends inside a
multi-byte scalar, the byte after that scalar is skipped on the next call (a cut UTF-8 C1 control is also printed, not
executed). The fix is in the measurement harness only: `crates/hoh-app/examples/m4_measure/screen.rs` holds back a
scalar a read cut (`carry`, at most three bytes, `cut_scalar`) until its next bytes arrive, so vt100 parses every
scalar in one call; frame ends are ASCII CSI final bytes and flush the carry with them. B6 is unchanged: no assertion,
gate or threshold was loosened. The r6c test of `m4measure_tui.rs` and the T05 driver test print the driver's own
refusal reasons (no environment values, no capture bytes), for FLAKE-104 and S5B4-DRIVER-UNDER-LOAD's next occurrence.

Commits (in order, by subject):
- 'M4: flake96 red: a UTF-8 scalar cut by a read must give the whole stream's screen and frame ends (FLAKE-96; REQ-064)'
- 'M4: flake96: the screen holds back a UTF-8 scalar a read cut until its next bytes, so vt100 parses every scalar in
  one call; the r6c and T05 driver tests print the driver's refusal reasons (FLAKE-96, FLAKE-104,
  S5B4-DRIVER-UNDER-LOAD; REQ-064)'

Authors: Codex (gpt-6.3-astra) reproduced it with a seed sweep over the dr3 capture (29 of 16384 seeds INVALID, all
`split`) and was then stopped by its content filter before a commit; a Claude continuation adopted the worktree,
re-swept independently (the same 29 seeds), wrote the red tests and the fix. Self-tests on the fix head: example suite
68 passed; `m4measure_tui` 43 passed / 1 ignored x2; `m4t05_s5b` 24 passed / 2 ignored x2; sweep 0..16384: 0 INVALID;
static and bundle green; pre-pr all ok.

## Independent review (agy, gemini-4-neon-high; author differs): PASS

Frozen read-only checkout at the fix head (base 327640acd), ids FLAKE96-R-100..149, evidence
`.hoh-dev/m4-preqa/flake96-review-agy-evidence/` (SHA256SUMS). The reviewer read the installed vte source and reproduced
the root cause on raw `vt100::Parser` (`"· 已"` cut after `\xc2` loses the space; `\xc2\x85z` cut loses `z` and prints
U+0085); ran its own property test (617 streams, 17,758 splits: the fixed Screen equals the uncut raw parser in frame
ends, rows, cursor and formatted contents; carry never above three bytes); swept the dr3 capture 0..16384 (0 INVALID);
ran five mutants (four killed; M2 'carry only 2-byte leads' survives as an equivalent mutant under vte 0.15.0); and
agreed with every family judgment (today's pre-pr failure and S5B4 diag-load1 same by elimination; FLAKE-104 unknown;
S5B4 load3/4/6 and FLAKE-102 different).

| Finding | Severity | Disposition |
|---|---|---|
| FLAKE96-R-100: `tools/terminal-width/examples/measure/transport.rs:91` (T07's width measurement tool) feeds each PTY read to vt100 and is exposed (115 corpus sequences can form the pattern at `copies == 2`). The four committed ubuntu-26.04-x86_64 tables are NOT affected: all 158,821 entries compared, `ssh == direct` and `ssh-tmux == tmux` with 0 differences, and `direct` is fed whole. A re-measurement could abort on unequal repeats or mark a Safe entry Unsafe, never a wrong width. | medium | Deferred (no observable effect on any AC today: the committed tables are verified unaffected): the same carry goes into the measurement tool before any re-measurement; registered in the M4 low batch as a precondition of re-measuring. |
| FLAKE96-R-101: `crates/hoh-app/tests/t10tx_pty/diagnostic.rs:306` feeds incremental PTY bytes to vt100; its ignored diagnostic test matches ASCII markers only, unaffected today. | low | Backlog (M4 low batch). |
| FLAKE96-R-102: `cut_scalar` has no white-box unit test for 3/4-byte cuts and invalid tails (mutant M2 survives as equivalent under vte 0.15.0). | low | Backlog (M4 low batch). |

Pass condition met: no critical or high finding; the medium is deferred with the evidence above.

## Not done here

Reporting the vte defect upstream is an external action and the owner's call (UPSTREAM-VTE-UTF8).
