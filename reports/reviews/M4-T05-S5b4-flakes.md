# Review record: M4-T05 S5b-4 flake fixes on main (FLAKE-101, FLAKE-103)

## What

These are the flake fixes made on `task/M4-T05-S5b-4` in steps 3c, 3e and 3e-2. They are cherry-picked onto main ahead
of the S5b-4 PR, because FLAKE-101 fails the workspace section of `scripts/dev/pre-pr.sh` for unrelated branches (PK4a,
T07). The changes are test-side only: the S5b-4 matrix test (`crates/hoh-app/tests/m4t05_s5b/`), its debug chain, the
T05 setup check (`scripts/product/m4measure/t05_setup.py`) and their bundle tests. No product code, gate, threshold or
locked contract changes.

| Flake | Root cause | Fix |
|---|---|---|
| FLAKE-101 (matrix PTY test, four forms) | The client paints the terminal first and publishes the debug draft afterwards (`tui.rs` `paint_cycle`: draw, then the draft, then the frame); the test took the screen and the draft from two different observations, so a queued wheel, a history page or a cached expand could be judged on a stale pair | `check_frame` takes the draft and the screen from ONE observation (`Ui::read`), every caller uses that pair, and a history page counts only when the loaded-event count grows; every wait stays bounded and fails as `Err` on timeout |
| FLAKE-103 (T05 setup decision time) | The fixture assumed the decision's `decided_at` equals the envelope `at`; they come from two clock reads (the monotonic clock anchored at system time vs `SystemTime::now` at insertion) and can fall on either side of a second boundary | DC-FLAKE103 Amendment 1: the fixture's own window, `t0 = floor(time.time())` before the run is created and `t1 = ceil(time.time())` after `decision.applied` is read; strict UTC second form, `t0 <= decided_at <= t1`; every other field still compared exactly; the envelope `at` keeps its presence check |

Commits (in order, by subject):
- 'M4-T05: S5b-4 flake101 red: reproduce a queued wheel shifting the neighbor click (FLAKE-101; REQ-012)'
- 'M4-T05: S5b-4 flake101: wait for the painted history page before the next wheel or click (FLAKE-101; REQ-012)'
- 'M4-T05: S5b-4 flake3e: diagnose rejected fixture decisions without disclosing payloads (FLAKE-103; REQ-012)'
- 'M4-T05: S5b-4 flake3e red: reproduce PTY and draft arriving in either order (FLAKE-101; REQ-012)'
- 'M4-T05: S5b-4 flake3e: synchronize block paint and draft before page checks and arrow reveal (FLAKE-101; REQ-012)'
- 'M4-T05: S5b-4 flake3e2 red: exercise cross-second decisions and independent UTC bounds (FLAKE-103; REQ-012)'
- 'M4-T05: S5b-4 flake3e2: bound decision time by run creation and event read (FLAKE-103; REQ-012)'
- 'M4-T05: S5b-4 flake3e2: the preparation reasons' synthetic decision carries a valid UTC time inside a fixed fixture
  window (FLAKE-103; REQ-012)'

Author: Codex (gpt-6.3-astra), three developer sessions. The lead's rulings: DC-FLAKE103 and its Amendment 1, which
replaced attempt 1's lower bound after attempt 1 stopped (it is not provable across the two clocks). They also
authorised attempt 3's scope extension to `test_m4measure_t05.py` `PreparationReasons`, whose fixture used the
placeholder `'now'` as a decision time.

## Lead check

Detached exports, a private target each:

| Commit | Cells | Result |
|---|---|---|
| step 3c red | `test_012_01_neighbor_after_history_load` | rc 101: "wheel count 3, click y=39 hit the wrong block" |
| step 3e red | the three new deterministic tests | rc 101 each, for its named reason: "page paint acknowledged with a stale offset", "a queued wheel hides the task before K1", "K1 accepted the folded draft" |
| step 3e head | the four deterministic tests | rc 0 |
| step 3e head | the whole debug `m4t05_s5b` target | 3/3 green, 28 passed and 2 ignored each |
| S5b-4 head after the -r1 join | `test_m4measure_t05_setup` and `test_m4measure_t05` | 9 OK and 45 OK |

## Independent review (Grok, ids S5B4-R-300..349): PASS

- Scope: diff from the S5b-4 base before step 3c to the step 3e-2 head, frozen at the S5b-4 joined head.
- Result: no critical or high finding. The reviewer accepted FLAKE-101 by tracing the product order in `tui.rs`,
  `debug_hold.rs` and `app.rs`, and FLAKE-103 by working through the window, the form and the exact comparison of the
  other fields. It also found that a decision time outside the window or in an invalid form is now refused where the old
  check took it.
- Diagnosis: accepted. Only check names, key names and the fixed label `extra` leave, and only behind the debug switch,
  which is off on the measurement path.
- Cells:
  - the setup module, red 9 tests with failures=12 and errors=2, head 9 OK;
  - the T05 module, red 44 OK, head 45 OK;
  - the four deterministic tests, 1 passed each;
  - the whole `m4t05_s5b` target twice, 28 passed each;
  - `t05::test_012_01_seventh_role_and_eight_product_blocks`, 1 passed.
- Mutants:
  - the window without its lower bound: killed by `test_012_01_decision_before_window`;
  - a fractional-second form: killed by `test_012_01_decision_format`;
  - `check_frame` re-reading the draft after the paired wait: not killed, see S5B4-R-300.

Findings:
- S5B4-R-300 (medium): the four deterministic tests call `page_advanced`, `layer_loaded` or a scripted `ListPty`
  directly and never enter `check_frame`. A regression that re-reads the draft after the paired wait would pass them.
  The current `check_frame` uses the pair, so no predicate is loosened. Handled on the S5b-4 branch: a red-first test
  drives `check_frame`/`advanced` through a scripted PTY whose second read differs from the paired observation. It lands
  with the S5b-4 PR.
- S5B4-R-301 (low): `rejected()` does not reset `_record` between sub-tests, so one wrongly accepted value would mask
  the later format assertions of the same method. Moved to the M4 low batch.
