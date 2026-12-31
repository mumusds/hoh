# Review record: M4-T07 and T08, the raw records of TEST-015-01 to 016-04 and the width cases that were missing

Component work for REQ-015 and REQ-016 before the next formal run. It accepts no AC. A finding keeps the rating its reviewer gave it. "Lead" means a Claude session.

## Parts
| Part | Written by | Checked by | Result |
|---|---|---|---|
| W: disagreeing width tables and last columns on the four real paths | Codex | lead, then agy with E and the join | PASS |
| E: one recorder, one list, one gate; two mediums of the key bindings | Claude | the same | PASS |
| Join of W and E | Codex | the same | PASS; T07AU-R-150 to R-152 low, backlog |
| Join with the Timeline's range filter: records of the keys g and G | lead | agy | PASS; two mediums and two lows, all four fixed |

## What was open

Every case of TEST-015-01 to 016-04 now leaves its own record: inputs, actions, each comparison with the value seen and the value expected, and the raw files with their digests. The function that asserts is the one that records. A gate holds the records against a committed list both ways (278 cases, 280 with the range's two keys); nothing is excused. On copies of two real runs a missing record, a missing digest, a changed record, a changed or missing raw file, an unlisted case and a listed case that did not run were each refused (32 of 32). No record of an older run was made afterwards. What the gate alone cannot see: a record and its digest rewritten together, or a directory used twice; the bound check gives each run a new directory and seals it.

agy's check of W, E and the join: PASS. All seven findings CLOSED, 188 places with a deleted line read, eight mutants of its own red.


## Runs
On the join of W and E: five test results of the whole `tui-pty.sh` green and both gates 0 in two runs that the lead's own session limit of 2700 s ended inside the width phase (exit 124; not counted as passed). The same content with package V's view on top: exit 0 in 2962 s of the check's 3600, 385 tests, 238 records, 47.8 MB. Records of all three checks: 65 MB. Bundle and static green on the committed head; the five modules touched also on four CPUs. `test_snapshot_faults`, red now and then under load in earlier bundles: five runs in turns with main, all green on both; its cause is not known and its limits are unchanged.

Evidence: `.hoh-dev/m4t07/au2/` (rulings.md, briefs, finals, evidence directories), `.hoh-dev/m4t07/join-ve/`, `.hoh-dev/m4t06/join-audit/`.

agy's check of the join with the range filter: PASS. T07AU-R-200 (medium): the list's count for a key held the limit of a wait, which was told only when the first look came too early; a quick answer left the record one short and a good run would have been refused. About 120 records hung on the same thing, so the wait itself was mended: it tells its limit on every look, no count in the list went down, and a bundle test keeps it so (red first). T07AU-R-201 (medium): the three fields of the range dialog were one comparison in the record; they are three now, and the list asks for 12 comparisons for key g instead of 10. T07AU-R-202 and R-203 (low): the pattern that finds the keys' own scenes takes longer names, and both records carry the measured posts and commands. Fixed by the lead (Claude), checked by the lead; by docs/19 no further round.
