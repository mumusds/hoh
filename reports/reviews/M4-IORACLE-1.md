# Review record: M4 IORACLE part 1 (independent oracles for the block and Timeline facts a user reads; CR-065)

## What

The owner's directive of 2026-12-15, item 3, asks that user-visible data have expected values that do not come from
the product, checked on the real host and terminal. An independent-oracle audit (Pi, IAUD-001..014;
`.hoh-dev/indep-audit/facts.md`, lead triage `.hoh-dev/indep-audit/lead-triage.md`) found that several lines of the
block view and the Timeline had no value assertion.

Part 1 covers IAUD-004 and IAUD-011:
- the observation lines (`让出内存`, `在展开视图中`, `条未列出`);
- a file's byte count and sha256 reference;
- a body over the bound with its window, and `读取中 k/M 字节`;
- the empty-Timeline notices and the public gap row.

Each line has a hand-derived expected value, written as a constant with a one-line derivation and never computed by
product code. Each is asserted twice: in the drawn buffer (hoh-client) and on a real host's terminal (hoh-app
tui_pty).

Two product defects were found and fixed on the way:
- **IAUD-005 / IORA-A-001** (REQ-013). The host cut a public summary at 512 bytes (128 for an unknown kind) with no
  mark, so users could not tell the text was cut. The lead approved **CR-065** under CR-003 D1
  (`docs/cr/CR-065-summary-cut-mark.md`; no locked file, no relock). A cut summary now ends with `…` (U+2026) within the
  N-byte bound, cut at the largest character boundary of at most N-3 bytes. An uncut summary is unchanged.
  `crates/hoh-core/src/persistence/timeline.rs` `sanitise_public_text`.
- **IORA-A-002** (REQ-012). The displayed `读取中 k/M 字节` stayed at its first value while pages arrived:
  `Blocks::poll` did not report an arrived page as a change. It now does, and still does not redraw while nothing
  arrives. `crates/hoh-client/src/tui/app/blocks.rs`.

Commits (in order):
- 'M4: ioracle-a: the block and Timeline facts a user reads have hand-derived oracles in the drawn buffer and on a real host's terminal (IAUD-004, IAUD-011) (REQ-011, REQ-012)'
- 'M4: ioracle-a fix red: a cut public summary shows no mark and a body read's count is not drawn when its page arrives (CR-065; IAUD-005, IORA-A-002) (REQ-012, REQ-013)'
- 'M4: ioracle-a: a cut public summary ends with a mark (CR-065; IAUD-005) (REQ-013)'
- 'M4: ioracle-a: a body read's progress is drawn when a page arrives (IORA-A-002) (REQ-012)'
- 'M4: ioracle-a: the PTY oracle reads the raw bytes, so a replacement character is seen (IORA-R pty-summary-oracle-cannot-see-ufffd) (REQ-013)'

Authors:
- part 1: a fresh Claude session;
- fix 1 (CR-065, IORA-A-002): a fresh Claude session;
- fix 2 (the review's medium): a fresh Grok session.

## Review

One independent review by Pi on f08ffa12d (`.hoh-dev/indep-audit/review-pi-final.txt`, evidence
`.hoh-dev/indep-audit/review-pi-evidence/`). Verdict: **PASS** (no critical or high).

- **Independence.** All 22 tests have hand constants. Pi recomputed each one in plain Python:
  - 509 = 512 - 3; 169 x 3 = 507;
  - 16 lines of 65536 bytes stay within 1 MiB;
  - 5 MiB + 17 bytes;
  - the PTY layer's 32 - 4 - 5 = 23 rows;
  - both sha256 values, with `printf | sha256sum`.

  No test calls or copies product code. No existing assertion is loosened.
- **Coverage.** Every facts.md line is asserted at both layers.
- **Medium, pty-summary-oracle-cannot-see-ufffd.** The PTY test read the screen through vt100 0.18.1, which drops
  U+FFFD. A host that cut on a byte boundary therefore passed at the PTY layer; only the unit test killed it.
  - FIXED by fix 2. The PTY test also asserts the raw bytes the host wrote: no EF BF BD, and E2 80 A6 after each cut
    summary's own last character.
  - In private exports, mutant B fails with 'U+FFFD at byte 7991' and mutant C fails on the missing mark; the head
    passes.
  - The lead checked the diff (test code only) with no new round, under the convergence rule for a medium in a PASS
    round.
- **Lows.** Seven lows go to the M4 low backlog (`.hoh-dev/m4-low-backlog-lead.md`, "IORA-R lows"):
  - gap-row seq from record_public;
  - the unreachable max_bytes < 3 edge;
  - no quiet assertion in the PTY progress test;
  - layout re-measure per arrived page;
  - FLAKE-82;
  - the brief's identity header;
  - the cells left for the lead to run.

## Cells (the reviewer's session.sh, run by the lead; addendum `review-pi-evidence/session-lead-addendum.md`)

- Head, 22 named tests: each 1 passed.
- Red export (7db13beac): R01-R03, R05 and R07-R09 fail; the controls R04 and R06 pass.
- Mutants:
  - no mark: killed at both layers;
  - byte-boundary cut: killed by the unit test (the PTY blind spot is the medium, fixed);
  - off-by-one bound: killed;
  - exact-N cut: killed;
  - poll never/always reports: D1 and E1 killed.
- D2/E2 do not count as mutant evidence: those PTY cells ran the head client binary. M-E at the PTY layer is covered by
  the developer's fix-1 run.
- Whole targets on f08ffa12d:
  - hoh-core lib: 1655 passed;
  - hoh-client lib: 896 passed;
  - ui_glyph_inventory: 35 passed;
  - tui_pty: 208 passed.
- The lead's first run had 35 cells with rc 127 because cargo was not on PATH. They are recorded as invalid and were
  re-run.

## Self-tests (not acceptance)

Fix 2:
- whole tui_pty: 206 passed and 2 failed. The two failures are FLAKE-69, whose fix (PR #291) is not in this branch's
  base, and the FLAKE-70 sibling; each passed 3 of 3 runs alone.
- glyph inventory: 35 passed.
- bundle: 2178 OK.

The final run of this PR (bundle, record commit, pre-pr) is in `.hoh-dev/indep-audit/ioracle-a-final/`.

## Status

This merges IORACLE part 1. Part 2 (IAUD-003, 006, 009, 010, 012 and the D4/D5 tests) follows after P1 and P2 merge.
M4-T05, T06 and T12 are not accepted by this PR.
