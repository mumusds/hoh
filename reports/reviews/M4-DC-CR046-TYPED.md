# Review record: DC-CR046-TYPED (ADR-044, typed read access for getRun)

## Why

M4-T06 S3's static text guard over getRun's statements failed five review rounds in a row (aliases, globs,
re-exports, macros, function values, operator traits, renamed receivers...). At S3's round cap the CTO made the
root-cause correction its own design stream: getRun's chain gets only a restricted read handle that executes
registered statements, so the compiler proves the inventory instead of a text scanner. Design: Claude (draft 1 and
revisions 1-4, each in a fresh session). Q1-Q6 ruled by the lead at the defaults (implement after S3 merges; S4 retires
the text guard's completeness role; the handler port in this stream; another connection stays residual R1; equal texts
merge into one variant; the red-case script stays outside pre-pr).

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 A | agy, draft 1 (type closure), DCT-R-100..199 | FAIL: highs 100 (macro_rules! under persistence/ is refused by persistence_scan), 101 (the mutant script needs a whitelist entry); mediums 102 (the handler port allowed two reads), 103 (unsealed Reads); lows 104, 105. The type closure itself held: 22/22 listed forms and 18 new ones failed to compile |
| 1 B | Claude, revision 1 (inventory, guard retirement, D9, slices), DCT-R-200..299 | FAIL: highs 200 (the S3 text guard turns red at S1: the slices could not stay green), 201 (CR-044 guards named by CR-046 §8.2 turn red; loosening them would let Plain statements into CR-044 routes); medium 202; lows 203-209 |
| 2 | agy (fix re-review of revision 1), DCT-RR1-300..399 | FAIL: high 300 (the read_sql.rs grammar read three fragments and checked text(), not source()); medium 301; low 302 |
| 3 | agy + Claude (fix re-review of revision 2), DCT-RR2-400..499 | FAIL: highs 400 (the parent-declaration pin bypassed by cfg-wrapped modules), 401 (a leading SQL comment let `COMMIT` pass as readonly), 450 (the CR-044 route guard did not treat &dyn Reads as a binding); medium 402 (CR-053 pre-judged as narrowing nothing); lows 403, 451-453 |
| 4 (cap) | agy + Claude (fix re-review of revision 3), DCT-RR3-500..599 | FAIL: highs 500 (`SELECT * FROM pragma_optimize(...)` admitted, writes sqlite_stat1), 550 (a Plain statement into a route through a lifetime-carrying QueryStats), 551 (the TCB handed the raw connection to counted.rs); mediums 501, 552, 553; lows 554, 555 |
| Final (fresh) | Grok (type closure; replaced a Codex session stopped by its provider's content filter) + Pi (admission, CR-053 scope), DCT-F-100..299 | PASS both; Pi lows 200-205 |

Lead decisions:
- Same class twice (round 2 then 3: text rules over the TCB's own source; rounds 1B, 3 and 4: a property kept by
  teaching text guards new forms) -> design correction DC-TYPED-TCB: the threat model is split. G1 (types) closes the
  chain, i.e. all code outside the TCB, against every form; the TCB's tripwires catch accidental edits only; a
  deliberate or obfuscated edit of the TCB or its module tree is residual R6, covered by two reviewers on any TCB diff.
  S4 keeps split_in's static check, so CR-053 narrows no check (402).
- Highs at the cap from both reviewers -> root-cause correction DC-TYPED-ROOT: the TCB never hands a connection out
  (551); CR-044 routes are entered only through a TCB-owned `GetRunTx::route` with `A: 'static` arguments (550, 553);
  every file holding a REGISTER text the chain runs joins the TCB (552); a statement is admitted by SQLite's compiled
  program (EXPLAIN opcodes from a fixed read-only allowlist, virtual tables json_each/json_tree only), fail closed, the
  text rules only as pre-checks (401, 500). Then one final fresh-session round, which passed.
- Pi's final lows 200-205 are design refinements S1/S2 must carry: they are ADR-044 §13 "S1 entry conditions" (lead
  edit), not the low package.
- Residuals stated in the ADR: R1 (another connection), R6 (deliberate TCB edits), an unbounded recursive CTE.
- Next: CR-053 (the guard changes per slice, D9) is written, reviewed and approved before S1; implementation slices
  S1-S5 as §8 plans them, S1 and S3 with two reviewers.
