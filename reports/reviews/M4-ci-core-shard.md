# M4 CI-CORE-SHARD: product-core-agents becomes product-core and product-agents

Scope: REQ-062's CI contract. In PR #339 the test step of product-core-agents was cancelled at its 40 minute limit; two other runs of the same commit needed 36 min 25 s and 38 min 20 s. `product-core` runs hoh-core's tests and the fault matrix's item 7,
`product-agents` runs hoh-agents and hoh-terminal-width. No limit, required check name or test changes.

Author: agy. Reviewer: Pi. The comment fix after the review: the lead (Claude).

| Round | Reviewer | Result |
|---|---|---|
| 1 (2026-12-24), content of "M4: CI-CORE-SHARD: split product-core-agents into product-core and product-agents" | Pi | PASS: no critical or high; one medium, nine lows |

| Id | Severity | Disposition |
|---|---|---|
| CICS-R-101 | medium | Deferred: the slowest run so far would have taken 1766 of product-core's 2400 s (1.36 times), less room than the other shards have. The limit is not raised here. Trigger for the next step (faster hoh-core unit tests, not a higher limit): one passing step above 32 minutes, or one cancelled at the limit |
| CICS-R-102, R-105 | low | Fixed in the comments: the self-test's 61 and 67 s come from two other runs, hoh-core is built alone now, the measured numbers are from the combined build |
| CICS-R-104 | low | Closed by this PR's own CI run: the first one that builds and tests hoh-core alone |
| CICS-R-103, R-201 to R-205 | low | Backlog: order and comments in the setup check, a `ref:` on checkout, unpinned actions and Python, a job level `env:`, the user manager step's need, pre-pr without the shards' builds |

## Verification

- Pi: old and new job compared unit by unit (each once), all comment numbers but one confirmed from the job logs, eight mutants run: four caught by named tests, four only by the digest pin (R-103, R-201, R-202).
- agy: 41 failures on the red tests, 66 passed on the fix, six named mutants killed, the bundle.
- Report and evidence: `.hoh-dev/m4-preqa/ci-coreshard-review1-pi*`.
