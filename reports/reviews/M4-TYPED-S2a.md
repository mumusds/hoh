# Review record: M4 DC-CR046-TYPED slice S2a (the acceptance family of getRun's readers on typed handles)

## S2a round 1 (lead summary)

What: 25 read functions of snapshot, results, closing, decide, verification, reports and retry converted to
`&dyn Reads` with 25 new `ReadSql` variants; `closing::evidence_where` split into a prepared-statement helper whose SQL
`candidate_evidence` now holds; `results::ids` taken as `Arg::ReadSql` (CR-053 §10.3). S1's entry conditions done red
first: TS1-R-100 (the G2 lexer advances by a char's UTF-8 length), TS1-R-101 (a module-qualified RouteSql parameter is
reported), TS1-R-200 (the typed alias kept recognised, with a positive test and negatives). The G2 anchor follows the
larger `ALL`; the mutant script re-anchored (S02/X02). A byte-comparison script (`scripts/dev/cr046_s2a_sql_compare.py`)
evaluates the real strings of both commits and compares raw bytes and the preparation: 26 statements equal, every new
variant covered. Developer: Codex. `read_sql.rs` changed only in its template's slots, so by docs/19's slot exception
and CR-053 §15 item 7 the slice had one reviewer, whose brief listed each check change with its before/after records.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | agy, TS2A-R-100..199 | PASS; low 100 (the comparison script walks a function's tokens flat: hoisting the per-iteration prepare out of `closing::evidence`'s loop is not caught; the product keeps it per iteration) |

Lead decisions:
- S2a converged on its final commit ("S2a type acceptance readers and preserve SQL bytes"); the developer's pre-pr on
  that commit passed every stage.
- Low 100 goes to the S2b brief (the comparison script asserts the loop nesting of a prepare it compares) and, if not
  taken there, to the M4 low package. The runtime mutant OWN-write-other stays the known gap recorded for S1.
