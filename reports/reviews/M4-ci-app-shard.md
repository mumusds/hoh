# M4 CI-APP-SHARD: product-app becomes two parallel CI shards

Scope: REQ-062's CI contract. In PR #336 the step `workspace tests` of product-app took 74 of its 80 minutes. `product-app-listed` runs six named integration tests,
`product-app` everything else, computed from `cargo metadata` by scripts/dev/ci_app_shard.py. No limit, required check name or test changes. Test and CI code only.

Author: Grok; the fixes after the review: Claude (lead session). Reviewer: Pi.

| Round | Reviewer | Result |
|---|---|---|
| 1 (2026-12-23), aacafc33c's content | Pi | PASS: no critical or high; two mediums, six lows |

| Id | Severity | Disposition |
|---|---|---|
| CIAPP-R-101 | medium | Fixed, red first: a shard step holds LC_ALL, the script, the guard and its cargo commands, and no other line |
| CIAPP-R-102 | medium | Fixed, red first, stricter than proposed: a target with required-features is refused by name in every mode, never skipped without a word |
| CIAPP-R-103 | low | Fixed: the script's text says which examples and benches it leaves to clippy |
| CIAPP-R-104, R-105, R-106 | low | Backlog: a substring match in the aggregator check that the behaviour check backs up; doc tests wait for the first cargo command; a listed name that is also an example fails closed |
| CIAPP-R-107 | low | No change: scripts/dev/pre-pr.sh stays one command; docs/24's sentence is dated history |
| CIAPP-R-108 | low | Answered by this PR's own CI run: both shards' minutes are in the PR |
| Lead | medium | Fixed: the three planting tests renamed and wrote files of the tree they ran from (Cargo.toml, tui_pty.rs); a killed run would have left it damaged. They plant in a skeleton of the workspace in a temporary directory, and a test compares its targets with the real tree's |

## Verification

- Pi: both sets computed independently (70 targets: 6 + 61 + 3, each once), the steps' own bash run with a stand-in cargo, five mutants, the features of both commands.
- The lead: 12 failures on the red tests for the stated reasons, 66 passed on the fix.
- Report and evidence: `.hoh-dev/m4-preqa/ci-appshard-review1-pi*`.
