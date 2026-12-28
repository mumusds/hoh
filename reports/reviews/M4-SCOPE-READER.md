# Review record: M4, what the measuring tools read of a cgroup, and the toolchain of the bundle job

`scripts/product/m4measure/scopes.py`, `guardian.py`, their tests; one step of the `bundle` job. These parts came up while the bundle's tests were run beside each other (INT-SPEED-3). They stand on their own and are taken from that work's reviewed head `d08771f05`; the sharded runner itself is not part of this and is not merged. No assertion, limit or verdict rule is taken away.

Authors: Grok; the lead (Claude) for the CI step. Reviewers: Codex and Claude, both in each of five rounds.

| Finding | Severity | What it was | Disposition |
|---|---|---|---|
| INTSPD3-R-150 (FLAKE-127) | medium | A scope that could not be listed ended the guardian with an uncaught error | Fixed: such a look is incomplete and says so |
| INTSPD3-R-252 | medium | The same for the root of the walk, a second open and a stat | Fixed |
| INTSPD3-R-254 | medium | A slice that could not be listed when the watch began was passed over in silence | Fixed: the measurement does not begin |
| INTSPD3-R-350, R-451, R-452 | medium, low | A failure of the watch after its start, also after the clean-up's trigger, stayed in memory | Fixed: once for each path in the guardian's journal; it changes no verdict |
| INTSPD3-R-351 | medium | A process number that could not be held was read as a cgroup that is gone | Fixed |
| INTSPD3-R-155, R-253 | low, medium | The tests waited 60 s for a guardian that was dead, and did not say what it had said | Fixed (tests only) |
| FLAKE-131 | medium | The first test that called `cargo` in CI installed the toolchain under its own time limit | Fixed: the job installs it first; a test holds the order |
| INTSPD3-R-552 | low | A path counts as written before the journal took it | Backlog: the failure is on stderr, no verdict changes |

Last round (2026-12-27, fresh sessions): for these files no finding above low from either reviewer; the same round found three critical ways to a false green in the sharded runner, which is why that part stays out.

Verification: the files' own tests on Python 3.11.18 and 3.14.4 on `d08771f05` (12 tests of `test_m4measure_scopes.py`, rc 0); mutants "not noted after the trigger" and "noted more than once" killed; the whole bundle on this commit. Reports: `.hoh-dev/int-speed/speed3-review*-final.txt`.
