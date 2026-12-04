# Review record: M4 DC-CR046-TYPED slice S1 (typed read handles, G2 admission, CR-053 S1 check changes)

## S1 round 1 (lead summary)

What: ADR-044's first implementation slice under CR-053. New read_handle.rs (sealed Reads and RouteReads, the gated
preparations) and read_sql.rs (D2's template: ReadSql::H, twelve RouteSql variants each matching a StmtId);
RouteSql::text() and the two debug read functions; QueryStats::read_row*; CountedStatement::new by the connection's
address; max_seq on &dyn Reads and the ui route family on &dyn RouteReads (15 StmtId uses replaced by RouteSql); G2
parts 1-5 (D2's template, admission by SQLite's compiled program with the opcode, function and virtual-table
allowlists and the NUL pre-check, the parent files' declaration lines, read_handle.rs by digest and shape, the
REGISTER files build-independent), the SQLite 3.54.1 version pin as a TCB check; CR-053 items 1, 3, 4 and 6 taught
and item 9 (the mutant script) re-anchored with a `g1` subcommand. Developer: Claude. Each check red first with its
negatives (G2 part 1: 37 negatives and 6 positives; part 2: 70 negatives, 9 positives, 191 opcodes classified 135
read-only, 17 conditional, 39 refused; CR-053 item 3: 34 forms), recorded before and after teaching as CR-053 §10.1
asks. A TCB slice under the docs/19 rule: two complementary reviewers.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 A | agy, TS1-R-100..199 (TCB and admission) | PASS; lows 100 (the G2 lexer skips the rest of a file after a non-ASCII char literal), 101 (route_problems misses a module-qualified RouteSql parameter; still fails closed), 102 (trace::project_root delegates to Reads::project_root) |
| 1 B | Pi, TS1-R-200..299 (CR-053 check changes, byte identity, mutants) | PASS; lows 200 (a typed `let r: &dyn RouteReads = conn;` is recognised as a route binding), 201 (read_row* accepted for a &Connection binding too, as CR-053 §3.3 item 3 words it), 202 (the reviewer's own before-record reruns not run: slot contention), 203 (s5_impl5_703's substring match, pre-existing), 204 (the mutant OWN-write-other stays undetected, documented), 205 (= 102) |

Lead decisions:
- Both reviewers PASS: S1 converged on its final commit ("S1 SQLite version pin green"). The developer's pre-pr on
  that commit passed every stage.
- 100, 101 and 200 are S2a entry conditions (100: advance the lexer by the char's UTF-8 length; 101: recognise a
  module-qualified RouteSql parameter; 200: keep the typed alias recognised, since only RouteSql paths are accepted
  through it, and add a positive test for it). 201: as CR-053 words it; S3/S4 may restrict. 102/205 accepted (the
  delegation is removed when S2b converts its callers). 203, 204 to the M4 low package. 202 is an evidence note.
- The first commit of the fix that moved the admission tests under admission/tests.rs was amended once before any
  push (a stale staged comment); static and bundle ran on the amended content.
