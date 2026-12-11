# Review record: M4 DC-CR046-TYPED slice S4 (the text guard keeps an auxiliary role)

## What

ADR-044 §8 row S4 and CR-053 §5. The three getRun text-guard tests stay with their assertions unchanged; their doc
comments now say the guard is auxiliary and that getRun's statement completeness is carried by G1 + G3. ADR-041's
C46-10 limits 1, 3 and 5 and M4T06S3-401 say so, and a closing section `DC-CR046-TYPED S4` points to ADR-044 and
CR-053.

Developer: the lead (Claude). The slice has no code line (doc comments and ADR text only), so one reviewer, not Claude.

## Round 1 (one reviewer, frozen candidate "the text guard keeps only an auxiliary role")

| Reviewer, ids | Verdict |
|---|---|
| agy, TS4-R-100..199 | PASS. No critical or high. The diff has no code line: call_chain.rs with its `///` lines stripped is byte-equal to the base. Compiler probes M1-M9 were all refused. The three text-guard tests and call_chain (26) are green on both trees. One medium, two lows. |

Findings:
- **100 (medium):** CR-053 §15 item 2's default was missed in S4. Item 2,
  `cr044_m4t02s3_300_get_run_call_chain_derives_the_guard_file_list`, did not itself assert that the derived chain has
  no `Reach::wrong` entry and no unresolved use. It relied on the text guard for both.
- **101 (low):** ADR-041 text precision: the `&dyn RouteReads` held on entering a CR-044 route function.
- **102 (low):** ADR-041 text precision: G6 is the four release open sites, plus the three debug observers, plus the
  runtime assertion over the three in-process sites.

Lead decisions (`.hoh-dev/m4t06/typed-s4-lead-decisions.md`):
- Round 1 passes: no critical or high finding.
- 100 is fixed under CR-053 §15.2's default, red first. If the real tree had either fault there would be a STOP; there
  is no allow list. Lows 101 and 102 are fixed in the same round.
- Fixer: agy. agy is not Claude, the author; it is the reviewer. The fix ran in two sessions: the first reached its
  deadline after the red commit, and a continuation finished it.

## Fix round 1 (agy), lead-checked

The fixer is not Claude, so per docs/19 the lead checked the fix with no further review round.

Change in call_chain.rs:
- Item 2's derivation moves into `check_get_run_call_chain`. It collects every non-empty `Reach::wrong` with its
  route, and `tree.unresolved_uses` over the chain's modules.
- Item 2 keeps all of its existing assertions: the required functions, the file list and `split_in`. It adds
  `wrong_reaches.is_empty()` and `unresolved_uses.is_empty()`.
- Two isolated negatives:
  - `cr053_s4_item2_refuses_wrong_reach`: the mutant mut_r101 adds `let _r101_probe = (max_seq)(tx)?;` to
    `commands::run_projection`.
  - `cr053_s4_item2_refuses_unresolved_use`: a compilable `use self::UnresolvedUseProbe as _` that the resolver cannot
    resolve.

ADR-041 l.339, 341, 603 and 606 are updated (100, 101, 102).

Lead check:
- Diff read: the one removed block is item 2's body moved into the check function. No assertion was dropped or
  loosened.
- Logs read in `hoh-wt/typed-s4/.hoh-dev/self-tests/typed-s4-fix1/`:
  - Red commit:
    - the two new negatives fail for the stated reasons (`[]` reported, 0 passed, 1 failed);
    - the real-tree item 2 passes;
    - static PASS;
    - bundle 1520 OK.
  - Committed green head, one slot batch:
    - call_chain whole: 28 passed (26 + 2);
    - the three text guards by full path: 1 passed each;
    - item 2 on the exported mut_r101 tree fails, naming `commands::run_projection: a call through an expression
      value`;
    - item 2 on the exported mut_unresolved_use tree fails, naming the unresolved use.
  - static PASS; bundle 1520 OK (skipped 3).
- The real tree has no `Reach::wrong` and no unresolved use, so no STOP and no allow list.

Commits (cite by subject; the rebase merge rewrites hashes):
- M4: DC-CR046-TYPED S4 the text guard keeps only an auxiliary role: getRun's statement completeness is G1 + G3;
  ADR-041's C46-10 limits 1, 3, 5 and M4T06S3-401 say so, and a section points to ADR-044
- M4: DC-CR046-TYPED S4 fix1 red: item 2 must refuse a wrong reach and an unresolved use itself (TS4-R-100)
- M4: DC-CR046-TYPED S4 fix1 item 2 refuses Reach::wrong and unresolved uses itself; ADR-041 precision (TS4-R-100,
  R-101, R-102)

Not run here: the live checks (no agent change). pre-pr runs on the record commit before the PR.
