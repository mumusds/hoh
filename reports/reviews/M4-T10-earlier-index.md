# Review record: M4-T10, an index of the walk to a block's earlier bytes

Product: `crates/hoh-client/src/tui/app/blocks.rs`, `blocks/earlier_index.rs`, one call in `tui.rs`; document: `docs/m4-t05-s5b.md` 10.6. Design: DC-T10E with Amendments 1 and 2 (lead). Authors: Grok; the last fix the lead (Claude).

**Failure.** Every 256 KiB page of a large block, on the screen and in an export, walked the Run's Event pages from the newest event again. For a block of 25,600 parts one pass forward took 51,520 requests; an export of 100 MiB grew with the square of its length.

**Now.** The client remembers positions, not bytes: at most 1024 marks (event number, smallest offset so far) for each of at most four blocks, 64 KiB in all. A later read starts at the last mark that is safe for every history. The same pass takes 655 requests, or 1,232 with the real 100 MiB of text, where a page of events reaches its size limit first. The reading rules stay in one place and are unchanged.

## Round 1 (another design, reviewers Codex and Claude): FAIL

The first candidate kept the parts themselves in a cache of 512 KiB. Seven or more high findings with one cause (a budget, an eviction order and a second copy of the rules). Given up, replaced by DC-T10E.

## Round 2 (reviewers Codex and Claude): FAIL

| Finding | Severity | Disposition |
|---|---|---|
| T10E-R-201, R-250 | high | Fixed (Amendment 1): halving a full list again and again left the newer end almost without marks. A step now decides which part gets a mark, and it doubles with each halving |
| T10E-R-200 | high | Fixed: the vector's reserved memory was above the bound |
| T10E-R-202, R-203, R-204, R-251, R-252 | high, medium | Fixed: missing tests, each red against the reviewer's mutant |
| T10E-R-205 | medium | Fixed: a failed page changed the order of eviction |
| T10E-R-206, R-254, R-255, R-256 | low | Fixed; the token in the host's identity: backlog |
| T10E-R-253 | low | Backlog: an older version of a growing block keeps its place |

Bytes and errors were the same as without an index in more than a million reads.

## Round 3 (Codex, fix diff only): FAIL

4,800,000 compared reads over 300,000 histories: no byte, error or error text differs.

| Finding | Severity | Disposition |
|---|---|---|
| T10E-R-300 | high | Fixed: for a moment a fifth block's vector stood beside the four, 80 KiB; it now takes over the vector of the block it pushes out |
| T10E-R-301 | medium | The design's sentence was wrong and is corrected: a warm window costs less than one step at EACH of its two ends, not one step in all. The test measures each end; no acceptance criterion or limit is concerned |
| T10E-R-302 | medium | Fixed: an export of eight real windows over a thinned index, requests, events and every byte |
| T10E-R-303, R-304 | low | Fixed |

## Round 4 (Codex, fix diff only, the last by the cap)

PASS: no critical or high. 960,000 more compared reads, no difference; three mutants of the reviewer's, each found; at the moment of a replacement four vectors and 65,536 bytes.

| Finding | Severity | Disposition |
|---|---|---|
| T10E-R-350 | medium | Fixed red-first after the round and checked by the lead, by the cap's rule: a window that was read by itself and is read again asked for a whole last page, up to 99 events too many; the known history's end now bounds it |
| T10E-R-351 | medium | Accepted and written down in 10.6: the older end is counted in event numbers, so events that the query leaves out can make the last page bring a few more, never more than its 100. No byte and no request is concerned |

Reports: `.hoh-dev/m4t10/earlier/`.
