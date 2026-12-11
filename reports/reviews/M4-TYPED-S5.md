# Review record: M4 DC-CR046-TYPED slice S5 (getRun's handler reads only through a port it consumes)

## What

ADR-044 §8 row S5, D5 and §6's sketch of `crates/hoh-app/src/host/get_run_port.rs`; CR-053 §3.7 (S5 part), which takes
precedence over ADR-044's literal text.

- `GetRunPort` privately holds `Arc<Shared>` and has no `Clone`. `projection(self, ...)` consumes the port by value and
  holds the one traced read. `Found` carries `projection: Box<RunProjection>` and `proof_held: Value`. The box follows
  ruling TYPED-S5-BLOCK-002: a lint allowance would have loosened `-D warnings`. ADR-044 D5 notes the box in one line.
- The getRun handler takes `State<GetRunPort>` and the path. `get_run_answer` consumes the port once. Success and
  refusal answers are unchanged.
- G5 (`crates/hoh-app/tests/ui_queries/s5_get_run_port.rs`) pins:
  - the handler signature;
  - the port file's digest (bf973a94) and shape;
  - the single `mod get_run_port;` line.

  The traced-read check moved to the port (`s3_one_h.rs`): the handler has no `read(`, the port has exactly one traced
  read, and the six-entry forbidden table is unchanged.
- The red-light script's R1 text rows expect G6's current message (ruling TYPED-S5-BLOCK-001, its own commit pair).
  N9 is classified by form (E0382 / E0599).

Developer: Codex (runs 1-3 and fix round 1).

## Round 1 (two complementary reviewers, not Codex; ADR-044 §8 S5 row)

| Half | Reviewer, ids | Verdict |
|---|---|---|
| A: the TCB (get_run_port.rs, the handler, bypasses) | Grok, TS5-R-100..199 | PASS, no findings. Port fields are private; there is no Clone/Copy; `projection(self)` holds the one traced read. Success and refusal answers are pinned, ui_queries 49 vs 42 baseline. 8 bypass probes were all refused by the compiler (E0616, E0599, E0507) or a named guard. |
| B: the checks (G5, the moved check, the R1 literal, the N9 classifier) | Claude, TS5-R-200..299 | PASS. Medium 200, low 201. All 9 red rows reproduced; the forbidden table and its 5 negatives are byte-identical; the R1 literal and the N9 classifier are sound. |

Findings and lead decisions (`.hoh-dev/m4t06/typed-s5-lead-decisions.md`):
- **TS5-R-200 (medium) FIX:** G5's no-Clone/Copy check scanned only the text after the last `;` or `}` before the
  struct. Two forms passed it once the digest was updated: `#[derive(Clone)]` followed by a comment containing `;` or
  `}`, and `#[cfg_attr(debug_assertions, derive(Clone))]`. Fix (tightening): the port file must not contain the word
  `Clone` or `Copy` anywhere. `Arc::clone` is lower case and stays allowed.
- **TS5-R-201 (low) FIX in the same round (tightening, no false positive today):** the six-entry forbidden table
  applies to the whole port file, not only `projection`'s body.

## Fix round 1 (Codex), lead-checked

The fixer is not Claude, so per docs/19 the lead checked the fix with no further round.

- Red commit (four fixture negatives, guard unchanged). On 4e82b915 each failed with an empty problem list (0 passed,
  1 failed):
  - `#[derive(Clone)]` before a `;` comment;
  - `#[derive(Clone)]` before a `}` comment;
  - `cfg_attr(..., derive(Clone))`;
  - `shared.store.reader()` in `from_ref` without a `read(` call.

  Static and the bundle (1520, 3 skipped) passed on the red commit.
- Green, in two test files only:
  - `port_shape_problems` starts from `other_store_access(port)` over the whole file;
  - every existing shape assertion stays, and a whole-file `Clone`/`Copy` word check is added;
  - `other_store_access` in `s3_one_h.rs` becomes `pub(super)`, its six entries unchanged.

  Each negative now reports its own refusal: "the port file permits Clone or Copy" for the first three; "another store
  path: .store" and "reader()" for the fourth, with `read(` still counted once. The real port file stays green and its
  digest bf973a94 is unchanged; no product file changed. G5 module 9, ui_queries 53 passed / 3 ignored, static passed
  (`.hoh-dev/self-tests/typed-s5/fix1/` in the worktree).
- The developer's session ended with the green change uncommitted: its pre-commit bundle waited in the lane past the
  budget. The lead checked the diff against the ruling and ran the bundle on that exact tree (source hashes recorded
  before and after). The lead then committed it with the developer's prepared message
  (`.hoh-dev/m4t06/typed-s5-final/`). The lead changed no code.

Commits (cite by subject; the rebase merge rewrites hashes):
- M4: DC-CR046-TYPED S5 red-light R1 text rows expect G6's message since DC-TS3-G6DEBUG
- M4: DC-CR046-TYPED S5 red: G5, the moved traced-read check and N9
- M4: DC-CR046-TYPED S5 consume the getRun port and box its projection
- M4: DC-CR046-TYPED S5 fix1 red: cover copying and from_ref gaps (TS5-R-200, TS5-R-201)
- M4: DC-CR046-TYPED S5 fix1 harden G5 copying and storage checks (TS5-R-200, TS5-R-201)

The branch was rebased onto main before the record commit (`.hoh-dev/m4t06/typed-s5-final/range-diff.txt`). Not run
here: the live checks (no agent change). pre-pr runs on the record commit before the PR.
