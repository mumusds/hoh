# Review record: M4 pre-QA package PK2a (test_m4measure.py: the limits table, the 108 guard, the read-only scratch)

## What

PK2a is a package of the M4 pre-QA program (lead rulings in `.hoh-dev/m4-preqa/lead-rulings.md`, on Pi's inventory
`.hoh-dev/m4-preqa/inventory.md`, row PK2, the items inside `tests/bundle/test_m4measure.py`). It changes that one test
file only. No product code, fixture file, gate, threshold or locked contract changes.

| Item | Change |
|---|---|
| SPLAN-R-100 | `environment_limits_problem`'s table requires `hard_match` to hold exactly `reference.HARD_KEYS`, each with a value; review round 1's PK2A-R-101 added a whole positive in ADR-042's value shapes (strings, lists, nested objects, `memory_swap_max=0`, `release_lto=False`) |
| LOW15-R-102 | the M4T03F1-108 guard (the fixture root's store is opened only `--immutable`) fails closed on an argv it cannot read whole |
| BUNDLE-SCRATCH-RO | `IntegrationDispatch.fixture` makes its copy of `scripts/product` the user's to write and remove, so a read-only checkout's scratch goes with its cleanup (the IntegrationDispatch errors seen in frozen read-only review worktrees before this package were this item, not export artefacts) |
| LOW15-R-100 | not changed: the premise is wrong (cgroup `populated=0` precedes `exit_notify`, LOW23-R-101); a narrower rule stays in the backlog as LOW15-R-100b |

The 108 guard needed two design corrections over three review rounds (below). Its final form is a closed world:
- `FIXTURE_SHA256` pins the sha256 of every `*.py` under `scripts/product/m4measure/fixture` and the set of names;
- `LAUNCH_CENSUS` lists the 17 process launches of those files, recomputed from the source and compared as a multiset;
- `fixture_store_problems` wants exactly one store open, the census's `readback --fixture --immutable` row;
- `fixture_db_opens` (the AST classifier) stays as the classifier of the pinned sites and no longer carries the
  completeness.

The files under `fixture/` are fixture identity files (`prepare.py` `IDENTITY_DIRS`; `fixture_verify`
`FIXTURE_PROVENANCE`), so a runtime guard in them would have invalidated the prebuilt fixture: the correction is
test-only. Any change to `fixture/` now fails the test with the instruction to re-review its launches and update both
pins in the same commit.

Commits (in order):
- 'M4: preqa-pk2a red: environment_limits_problem takes a hard_match missing a HARD_KEYS member, ...' (SPLAN-R-100)
- 'M4: preqa-pk2a: environment_limits_problem requires hard_match to hold exactly reference.HARD_KEYS, ...'
- 'M4: preqa-pk2a red: the 108 guard does not see a variable command word, a tuple argv, ...' (LOW15-R-102)
- 'M4: preqa-pk2a: the 108 guard fails closed on an argv it cannot read whole: ...'
- 'M4: preqa-pk2a red: in a read-only checkout IntegrationDispatch.fixture's copy keeps r-x directories, ...'
  (BUNDLE-SCRATCH-RO)
- 'M4: preqa-pk2a: IntegrationDispatch.fixture makes its copy of scripts/product the user's to write and to remove, ...'
- 'M4: preqa-pk2a fix1 red: the 108 guard misses a helper argv whose subcommand is no constant, ...' (PK2A-R-100)
- 'M4: preqa-pk2a fix1: the 108 guard finds the helper's argv by its executable ...'
- 'M4: preqa-pk2a fix1: Limits' table holds a whole hard_match in ADR-042's value shapes ...' (PK2A-R-101)
- 'M4: preqa-pk2a fix2 red: a bare list expression headed by the helper launches nothing yet ...' (PK2A-R-151)
- 'M4: preqa-pk2a fix2: an expression statement is no argv parent of the 108 guard, ...'
- 'M4: preqa-pk2a fix2 red: fixture/*.py pinned by sha256 (FIXTURE_SHA256) and their 17 launches as a reviewed
  census (LAUNCH_CENSUS); ...' (PK2A-R-150)
- 'M4: preqa-pk2a fix2: fixture_launch_problems fails closed on any change of fixture/*.py: ...'
- this review record

## Round 1 (Codex, PK2A-R-100..149, at the package head): FAIL

- Accepted: SPLAN-R-100's check, BUNDLE-SCRATCH-RO, LOW15-R-100 as premise wrong.
- **PK2A-R-100 high:** the 108 guard considered a list only when one element was a whole store-subcommand constant, so
  `'sel' + 'ect'` and `*'select --readonly'.split()` beside the valid readback were unseen. Not a regression (the base
  missed them too), but the stated rule was not met. Same class as the item itself (an enumerated list of escaping
  forms). The lead's design correction DC-PK2A-108: find the helper's argv by its executable, require a known constant
  subcommand (from `sqlite-helper/src/main.rs:72-94`), and make every other `m4-sqlite` constant a bad row.
- **PK2A-R-101 medium:** the limits table's whole positive had all values 1; fixed with ADR-042's value shapes.

## Round 2 (Codex, PK2A-R-150..199, at fix 1): FAIL

- R-100 and R-101 closed.
- **PK2A-R-150 high**, confirmed by the lead in the code and reproduced by the reviewer through the real test with
  `prepare.py` amended in memory: table dispatch of `integrity` and `select --readonly` was accepted when the helper
  path came from `binaries['m4-sqlite']['path']`, a dict-key index, a for-table row or a docstring (fix 1's label and
  docstring exemptions plus a subcommand that is no constant).
- This was the third finding of one class (LOW15-R-102, R-100, R-150: an open-world classifier of Python forms). Per
  docs/19 the lead stopped patching the classifier: DC-PK2A-108 Amendment 1, the closed world described above (A1 the
  digests and name set, A2 the launch census, A3 exactly one immutable store open, A4 the amended-source negatives, A5
  `ast.Expr` is no argv parent).
- **PK2A-R-151 low** (a bare list expression counted as an argv) was folded into fix 2 as A5.

## Lead checks

- Fix 1: 9 + 4 developer mutants killed; round 1's probe accepted 0 of 5 forms.
- Fix 2 (`.hoh-dev/m4-preqa/pk2a-fix2-lead/`, exports): `FixturePrepare` on the red commit fails 38 subtests (the four
  mapping forms and a second immutable open return no problem there); the head passes. Lead mutants each killed by a
  named subtest: LM1 (the census compared without the first argument), LM2 (digests never compared), LM3 (the store row
  not tied to the census line), LM4 (no launcher prefixes).

## Round 3 (Codex, PK2A-R-200..249, at fix 2): PASS

- R-150 resolved: each of round 2's ten forms, inserted into the real `prepare.py`, is refused on the head with a
  census row added and a digest mismatch; on the red commit four of them returned no problem (the red is real). R-100's
  eight forms likewise.
- R-151 resolved.
- The reviewer recomputed the 17-row census from all 583 calls of the pinned files (indirect calls through
  `build.build_helper` and `prepare.git` included) and found it equal; 21 real file-set changes (added, nested, hidden,
  each file removed or renamed, one byte appended, CRLF, the insertion anchor's spacing, an argument's source) are all
  refused. A launch alias and a dynamically fetched callee escape the census rule but are caught by the digest (A1's
  role).
- No assertion loosened: every corpus, escaping, beside and quiet row keeps its text and expectation; `len(found) >= 1`
  became exactly one row.
- Its two mutants (only the names still present iterated; launches with a subscript argument skipped) were killed.
- New: **PK2A-R-200 low, BACKLOG** (the closed-world test asserts its insertion anchor before reporting the real
  sources' A1 diagnosis, so a removed `prepare.py` gives a `KeyError` instead of the re-review instruction; the test
  still fails).

## Deferred

- PK2A-R-200 (low): to the low backlog.
- LOW15-R-100b (low): to the low backlog (as ruled at delivery).
- Out of M4T03F1-108's scope by the lead's ruling: launches outside `fixture/` (`fixture_verify`, release callers on
  clones) and the Rust driver `m4_fixture.rs` (the writer); non-Python files of `fixture/` and file modes.

## Authors and independence

- Package, fix 1 and fix 2: fresh Claude sessions, a new one each time.
- Lead (Claude): rulings, both design corrections, lead checks, this record.
- Reviewer: Codex in all three rounds (not Claude).

The branch was rebased by the lead onto main 327640acd before the first push (13 commits, patch-ids equal).

Self-test, not acceptance: the bundle and pre-pr results are in the PR.
