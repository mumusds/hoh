# Review record: M4, main's CI after S3-A, and the end of INT-SPEED-3

Development tooling and tests; no product code, no requirement accepted by it.

| Commit (subject) | Author | Review |
|---|---|---|
| M4: CI: the bundle job's hang guard is 90 minutes (FLAKE-138); the gap of the children poller is said (FLAKE-137) | Claude (lead) | Grok: PASS, no finding |
| M4: a test's process shows its command line before the test lists processes by it (FLAKE-139) | Claude (lead) | Codex, rounds 1 and 2 |
| M4: INT-SPEED-3 ends as a local quick self-test | Grok | Codex, rounds 1 and 2 |
| M4: the quick self-test's warning is the last thing of every run (the fixes) | Claude (lead) | Codex, round 2; R-120 lead-checked |

## INT-SPEED-3: the owner's decision (2026-12-28)

The sharded runner had three false passes left in its final round (INTSPD3-R-500: a suite that can be walked once; R-501: a `json.py` beside the tests; R-502: a skip that looks at `__main__.__file__`): one process per file can be green where the one discovery is red. The owner decided: it stays only as a quick self-test that a person starts by hand and that says it can miss failing tests; CI, pre-pr, the commit check and formal checks keep the whole original run; the three cases are kept as tests; no more speed rounds. `scripts/check.sh` is unchanged. A test reads CI, scripts, the check plan, the hooks, the skills and the contracts and fails when one names the runner.

## Findings

| Finding | Severity | Disposition |
|---|---|---|
| M4CIF-R-100 | high | Fixed: Ctrl-C after the result left `OK` as the last line; signals are only noted until the last warning is out |
| M4CIF-R-101 | high | Fixed: a traceback stood after the last warning |
| M4CIF-R-102 | high | Fixed: a command line that is not empty can still be the parent's; the exact argv is waited for |
| M4CIF-R-103 | medium | Fixed: a child that never shows it is killed and waited for |
| M4CIF-R-104 | medium | Fixed: an agent that a check starts has none of the check's variables; a delegated session is refused by its own mark |
| M4CIF-R-120 | medium (reviewer: high) | Fixed, lead-checked, no further round. A signal during the last write of a finished run left status 0. Lead's reason for the severity: every test had run and the result printed is the true one; the tool is no evidence and no gate reads its status |
| M4CIF-R-121, R-122 | low (reviewer: medium) | Backlog: child processes not waited for on a failing path of the tool and of one test; the kernel ends them |

## FLAKE-139: what is known

main's CI run 52295138732 failed once in `low21_mut_attach_106s_stop_guard_terms_the_exact_hosts_and_kills_what_ignores_it` (the first host was in none of the guard's two listings). Shown: after `spawn` returned, `/proc/<pid>/cmdline` can be empty or the parent's for a moment (up to 53 ms with the CPUs taken). Not shown: the CI failure itself (24 runs, 2158 simulated starts here). If it is seen again with the exact argv waited for, this cause is refuted.

## Verification

- Red first: `test_m4cif_r100_*`, `_r101_*` (two), `_r120_*`; the refusal by `HOH_DELEGATED_TASK`. The runner's 113 tests also with `CI=true` on four processors.
- `world_smoke`: 88 passed. clippy with `-D warnings` and fmt: 0.
- Reports: `.hoh-dev/m4ci/followup-review1-codex-final.txt`, `followup-review2-codex-final.txt`; ruling `.hoh-dev/int-speed/dc-intspd3-local.md`.
