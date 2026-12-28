# Review record: M4, main's CI after S3-A, and the end of INT-SPEED-3

Development tooling and tests; no product code, no requirement accepted by it.

| Commit (subject) | Author | Review |
|---|---|---|
| M4: CI: the bundle job's hang guard is 90 minutes (FLAKE-138); the gap of the children poller is said (FLAKE-137) | Claude (lead) | Grok: PASS, no finding |
| M4: a test's process shows its command line before the test lists processes by it (FLAKE-139) | Claude (lead) | Codex, rounds 1 and 2 |
| M4: INT-SPEED-3 ends as a local quick self-test | Grok | Codex, rounds 1 and 2 |
| M4: the quick self-test's warning is the last thing of every run (the fixes) | Claude (lead) | Codex, rounds 2 to 4 |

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
| M4CIF-R-120 | high | Fixed: a signal during the last write of a finished run left status 0. The lead had first rated it medium and planned no further round; the owner decided that the reviewer's rating stands and that a high gets an independent re-check before the merge. That re-check (round 3) found R-130 |
| M4CIF-R-130 | high | Fixed: when a child had ended by a signal, the runner chose that signal before the last warning was written, so its own signal in that write did not count. Chosen now after the last write, with the default handlers back; both kinds of child are tested. Round 4 (Codex, PASS): R-120 and R-130 resolved, 150 of 150 runs with real back pressure on stderr end by the right signal |
| M4CIF-R-121 | medium | Deferred: a worker is not waited for when `run()` raises. Only on a path that fails anyway and is red; the kernel ends the worker with the runner; no result, gate or AC depends on it. No more development of the runner (owner) |
| M4CIF-R-122 | medium | Deferred: `world_smoke`'s started processes are not waited for when a later start of the same list fails. Only in a test that is red by then; they end by SIGPIPE. Backlog, with the test-tool items before QA |
| M4CIF-R-140 | low | Backlog: the new test does not tell the choice after the default handlers are back from one just before it; the reviewer's own probe does |

The ratings are the reviewer's. Round 4 ran on a snapshot whose tree is this commit's for `tools/` and `tests/`; its worktree lacked the copies of the environment files (the lead's omission), so it used the session's Python 3.14.4.

## FLAKE-139: what is known

main's CI run 52295138732 failed once in `low21_mut_attach_106s_stop_guard_terms_the_exact_hosts_and_kills_what_ignores_it` (the first host was in none of the guard's two listings). Shown: after `spawn` returned, `/proc/<pid>/cmdline` can be empty or the parent's for a moment (up to 53 ms with the CPUs taken). Not shown: the CI failure itself (24 runs, 2158 simulated starts here). If it is seen again with the exact argv waited for, this cause is refuted.

## Verification

- Red first: `test_m4cif_r100_*`, `_r101_*` (two), `_r120_*`, `_r130_*`; the refusal by `HOH_DELEGATED_TASK`. The runner's 114 tests also with `CI=true` on four processors.
- CI on 493100fb6 was red in every bundle job that ended, by one test of the runner: `test_timeout_kill_reaches_a_module_that_ignores_term` wanted 137, which is what uutils' `timeout` here returns; GNU's kills its own group and ends by the signal, 137 in a shell too. Reproduced with `gnutimeout`; the test takes the shell's status, and all 114 pass with either `timeout`. The one red product-app job is FLAKE-109, known, in code this change does not touch.
- `world_smoke`: 88 passed. clippy with `-D warnings` and fmt: 0.
- Reports: `.hoh-dev/m4ci/followup-review1-codex-final.txt`, `followup-review2-codex-final.txt`, `followup-review3-codex-final.txt`, `followup-review4-codex-final.txt`; ruling `.hoh-dev/int-speed/dc-intspd3-local.md`.
