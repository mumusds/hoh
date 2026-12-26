# Review record: M4 INT-SPEED-2, the debug phase of the integration check

Tests under `crates/*/tests`, `docs/22-tooling.md`, and one product line (`crates/hoh-app/src/host/cgroup.rs`, by the lead). Author: Claude; fix 2 by the lead (Claude). No test, case, assertion, selector, limit or product timer changes.

**What changed.** Scripts by which the tests read and seed a store run in forks of a waiting `python3`; cases that already had a store, project and host each run beside each other, each on a thread with its name; two inventories read their sources once. `docs/22-tooling.md` names every such place and the rule for the next one. The phase took 1994.7 s in the last joint round; the estimate from the targets' medians is about 1770 s, and the next joint round measures it. The lead's wish of 1650 s is not reached: what would reach it checks less.

**The product line.** Each look at whether the host's cgroup is delegated to it makes a probe directory of its own name. With one name for a process, two hosts that one test process started at once took each other's probe for a refusal, and one of them went on without cgroups. The product starts one host in a process, so no user met it.

## Round 1 (Codex FAIL, Grok PASS)

| Finding | Severity | Disposition |
|---|---|---|
| INTSPD2-R-100 | critical | Fixed: twelve held-frame endings had been split from one Run into several, so a fault that shows from the ninth on was no longer found; back in one Run. The same question to every other change: the 1000 groups of `scheduling` are in one store again, the fifty kills of `recovery` in one project |
| INTSPD2-R-101 | high | Fixed: `test_010_02` has its writer of 90 s back |
| INTSPD2-R-102, R-103 | medium | Fixed: a started child is waited for; a thread and its errors have the case's name |
| INTSPD2-R-104 | medium | Fixed in the product (above) |
| INTSPD2-R-153 | medium | Fixed: whatever an early import raises is the script's own end |
| INTSPD2-R-105, R-150 to R-152, R-154 | low | Fixed |

## Round 2 (fix diff; Codex FAIL, Grok PASS)

| Finding | Severity | Disposition |
|---|---|---|
| INTSPD2-R-200 | critical | Fixed: eight cases of `ctxuse_chain` no longer went through one thread one after the other, so a reading kept in the thread was not found; the file is the base's again |
| INTSPD2-R-201 | medium | Fixed: an interpreter that failed is ended and waited for |
| INTSPD2-R-250, R-251 | medium | Fixed: only modules of the standard library are imported ahead of a script; an `os._exit`, a print or a change of directory by any other module is the script's own. Eight scripts are compared with a started `python3 -c` |
| INTSPD2-R-202, R-203, R-253, R-254 | low | Fixed: the 400 looks also run inside a delegated scope; ordinary errors name their case |
| INTSPD2-R-255 | low | Moot with R-200 |
| INTSPD2-R-252 | low | Backlog: no test makes the second child of `test_047_01` fail to start |

## Round 3 (narrow, fix 2 only; Codex)

PASS, no critical or high. R-200 is closed (the reading kept in the thread is found again by three cases), R-202's case fails on the old probe name, the labels stand.

| Finding | Severity | Disposition |
|---|---|---|
| INTSPD2-R-301, R-302, R-303 | medium | Fixed by a change of design, since it was the same class as R-250 and R-251: the waiting interpreter loads a fixed few modules before any script comes and runs nothing of a script; the script is a new `__main__` in its own process. Seen before: a user's module with a standard name ended or moved the interpreter, `import this` wrote into the next script's output, a script could read the one before |
| INTSPD2-R-300 | medium | Fixed: the kernel ends a running script with its interpreter; it went on after its caller had the error |
| INTSPD2-R-304 | medium | Fixed: the test's signal goes by a descriptor of the process it means |
| INTSPD2-R-305, R-306 | low | Fixed: the words on hashes and tracebacks; outside a delegated scope a collision of two looks is refused again |

Fixed red first and checked by the lead; no further round (docs/19).

## Checks

Lead, on fix 2: `hoh-app` lib 421, `ctxuse_chain` 17, `public_streams_live` 345, `service` 40, `verification` 67, `world_smoke` 87, `commander_live` 21, `ui_glyph_inventory` 116, clippy, fmt; bundle 3169 OK (3 skipped). On fix 3: the touched targets of `hoh-app` again (one run beside heavy builds had 14 tests over their waits; the same binaries passed all 276 of those targets at once afterwards), `ui_glyph_inventory` 116, clippy, bundle 3169 OK. `pre-pr.sh` runs on the commit that carries this record; the pull request names its result.
