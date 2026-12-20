# Review record: UNIT-SHAPE-01 (group units checked by their unit type)

## What

UNIT-SHAPE-01 is a mainline regression from PK1 (DC-PK1-LIFE P1), found by the S5b-4 second feasibility run
(`.hoh-dev/m4t05/s5b4-c5/run2/run-1.log:26789-26790`): `Manifest.register` demanded ControlGroup, InvocationID and
MainPID of every group unit's `systemctl show`, but systemd prints MainPID only for unit types that have a main process
(services). Every formal or feasibility release phase therefore failed SETUP_UNREGISTERED at its first `.slice`. The
bundle's fake managers answered MainPID for every unit, so no check saw it.

The fix (lead ruling 'UNIT-SHAPE-01' in `.hoh-dev/m4-preqa/lead-rulings.md`), a closed world by the name's suffix, in
`scripts/product/m4measure/lifecycle.py` (`GROUP_UNIT_NEED`, `unit_type`, `group_unit_need`, and a `!` field form of
`Answer.refusal`: the property must be absent, printed even empty is refused, reading it is AnswerMisuse):
- `.service`: ControlGroup, InvocationID, MainPID, with PK1's main-process verification unchanged;
- `.slice` and `.scope`: ControlGroup and InvocationID, MainPID absent;
- any other suffix, a stemless or empty name: refused by name before the manager is asked.

InvocationID stays required of every group unit (ruling Q1): perpetual units such as the system manager's `init.scope`
print it empty, but every unit the measurement registers is started by a job (`systemctl start` or `systemd-run`) and
carries one, and `ours_to_stop` relies on it.

Commits (by subject):
- 'M4: unitshape red: Manifest.register refuses the run-1.log slice answer and a scope of the same shape ('no MainPID
  ...') ... (UNIT-SHAPE-01; REQ-064)'
- 'M4: unitshape: a group unit's show is checked by its unit type: ... (UNIT-SHAPE-01; REQ-064)'
- 'M4: unitshape: a slice's or scope's missing or empty ControlGroup or InvocationID, a stemless or empty name, and the
  real init.scope's reason are refused by name in the tests (UNITSHAPE-R-100, R-101, R-102; UNIT-SHAPE-01; REQ-064)'

Authors: a fresh Claude session (the first two commits; red shown on main's code, mutants M1-M4 each caught, pk1 152,
pk1_matrix 15, low24 150, guard 63 OK, pre-pr all ok); the lead (Claude) wrote the third commit, test cases only, for
the review's medium.

## Independent review (agy, gemini-4-neon-high; author differs): PASS

Frozen read-only checkout at the fix head (base 386c2d17c), ids UNITSHAPE-R-100..149, evidence
`.hoh-dev/m4-preqa/unitshape-review-agy-evidence/`. The reviewer confirmed the type rule is closed and no other
`answer()` caller uses the `!` form; opened every MainPID/main_pid site in `scripts/product/m4measure` (each a service,
or optional/record-only); traced all seven group-unit registration callers (one `.slice`, four `.service`, two
`.scope`, each job-started with a non-empty InvocationID); read the real system manager's answers (job-started slices
carry an InvocationID, perpetual ones print it empty, services print MainPID); checked the real-answer test skips by
name off CI and fails under CI (probed both ways). It reproduced the red, ran the whole files green, and ran seven
mutants: four killed, three survived.

| Finding | Severity | Disposition |
|---|---|---|
| UNITSHAPE-R-100: no test refuses a slice's or scope's missing or empty ControlGroup or InvocationID (mutants M5, M7 survive) | medium | Fixed by the lead, tests only (third commit): the new cases pass on the fix and fail on M5, M5b (scope InvocationID), M7, M7b (slice ControlGroup); evidence `.hoh-dev/m4-preqa/unitshape-lead-fix/` |
| UNITSHAPE-R-101: stemless names, a trailing dot and an empty name are not in the other-type cases (mutant M4 survives) | low | Fixed in the same commit (M4 now fails three cases) |
| UNITSHAPE-R-102: the real init.scope branch asserts only the absence of MainPID, not the reason it is refused | low | Fixed in the same commit (the lacking identity is asserted by name) |

Pass condition met: no critical or high finding; the medium is fixed and checked by the lead.

## The real system manager: the third S5b-4 feasibility run (lead)

The change was then run where UNIT-SHAPE-01 appeared: the third five-phase S5b-4 feasibility run, on the S5b-4 head
with this branch's first two commits cherry-picked (patch-ids equal; the third commit is tests only), an exclusive run on
a quiet machine, 2026-12-20T22:25:11Z to 23:08:54Z (evidence `.hoh-dev/m4t05/s5b4-c5/run3/`).

| Phase | Result | Seconds |
|---|---|---|
| debug_integration | PASS (2649 tests) | 1887.0 |
| release_build | PASS | 133.0 |
| fixture_verify | PASS | 11.4 |
| backfill | PASS (backfill-normal and backfill-kill) | 318.6 |
| measure | FAIL (see below) | 269.6 |

The second run stopped at the backfill setup (`SETUP_UNREGISTERED ... manager show: no MainPID` at the first `.slice`
registration). This run registered every group unit and passed the backfill. The guardian's verdict was OK: 146 scopes
adopted, 0 unproven, 0 unregistered workload. Cleanup was ok and isolation was restored.

The measure phase failed in the T05 replay: `t05-replay: the run is INVALID: replay_exit`, because the driver half's
metamorphic check found a `split` chunking difference (frame 228, count 2070). That is FLAKE-96. Its fix is on main
('M4: flake96: the screen holds back a UTF-8 scalar a read cut until its next bytes ...'), but S5b-4's base predates
it. The failure is not this change. The S5b-4 branch is rebased onto main, with this change and FLAKE-96's fix, before
its formal run.
