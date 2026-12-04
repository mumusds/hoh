# Review record: CI-SPLIT (the product CI job split into parallel shards)

## Lead summary

Why: the product job's `cargo test --workspace` step took 59.5 to more than 80 minutes on GitHub's runners (PR #180)
and the job's 100-minute timeout was close; ui_glyph_inventory alone took about 17 minutes. Developer agy; later
rounds' fixes by the lead.

What: (1) ui_glyph_inventory emits MIR with `-Zno-codegen` (the 12 .mir outputs, dev and release for the six shipped
targets, are byte-identical with and without it; locally 497 -> 344 s). (2) The heavy parts run in parallel shard
jobs product-static (static check, cargo deny), product-app (hoh-app tests and the privileged db_faults matrix),
product-client (hoh-client tests incl. the inventory) and product-core-agents (hoh-core, hoh-agents,
hoh-terminal-width and the selftest fault item); the required check `product` is a light final job with `needs:` on
every shard and `if: always()` that fails unless every shard's result is exactly `success`. GitHub re-runs a job's
dependents when a job is re-run, so a shard re-run re-runs `product`. Branch protection keeps the same required check
names. (3) tests/bundle/test_ci_workflow.py checks the workflow structurally with its own fail-closed YAML-subset
reader: product's needs and always(), the aggregator's behaviour in bash, unconditional and really executed shard
steps, every package and test target exactly once, the timeouts; it refuses any character outside printable ASCII
and LF, any escape, constructs outside the subset, custom step shells and defaults, here-documents, functions,
eval/source/exec in shard scripts, and it pins the workflow by sha256.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Codex, CISPLIT-100..149 | FAIL; high 100 (the first design verified the shards through the Actions API: re-running a shard alone left `product`'s old success); mediums 101 (the verifier followed cross-origin redirects with the token), 103 (short pages); low 102 |
| 2 | Codex, CISPLIT-200..249 | FAIL; high 200 (the YAML parser dropped the backslash of unsupported escapes) |
| 3 | Claude, CISPLIT-300..349 | FAIL; highs 300, 301 (Unicode spaces and YAML line breaks read differently by Python than by YAML/GitHub/bash), low 302 |
| 4 (cap) | Codex, CISPLIT-400..449 | FAIL; high 400 (escapes re-introduced refused characters after decoding) |
| Final fresh round | Codex, CISPLIT-500..549 | FAIL; highs 500 (whitespace-only block-scalar line), 501 (a required command inside a here-document or an unused function counted as run), 502 (a custom step shell `bash -n {0}`) |

Lead decisions:
- Round 1: the API verifier was replaced by GitHub job dependencies (which also removed 101 and 103).
- Rounds 2-4 were the same class (the contract read text differently from GitHub and bash); the round-4 root-cause
  correction removed the escape mechanism instead of extending it.
- The final fresh round still found highs; by the round cap rule this went to the owner, whose standing instruction
  for review escalations is to execute the lead's recommendation and report after. Recommendation executed: refuse
  every form the contract does not model (custom shells, defaults, here-documents, functions, eval/source/exec,
  whitespace-only block lines) and pin the workflow by digest, so any workflow edit must update the digest in the
  same commit and is reviewed together with the contract. Stated limit: the contract is a regression guard for
  reviewed edits, not a proof that an arbitrary workflow text runs what it appears to run.
- The first PR run with the new workflow must show the four shards and `product` with the expected results; the lead
  checks the job graph and durations there.

## After the review: the first PR run (lead, 2026-12-04)

- PR #182's first runs failed in `product-client`: `ui_glyph_inventory` runs `cargo metadata --offline`, which needs
  every package of `Cargo.lock` for all targets; `cargo test -p hoh-client` downloads only what it builds, and the
  single job had the rest from `cargo deny` in `static.sh`. Reproduced with an empty `CARGO_HOME` (a host-target-only
  fetch leaves `cargo metadata --offline` at rc 101; `cargo fetch --locked` makes it rc 0). Lead fix: the shard fetches
  every package before its tests (`cargo fetch --locked`), `WORKFLOW_SHA256` follows; commit "M4: CI-SPLIT the
  product-client shard fetches every package of Cargo.lock before its tests". Lead-checked (red/green reproduction,
  the contract test fails on the old digest and passes on the new one), no review round: a one-step workflow addition
  inside the modelled forms.
- The rerun showed the expected job graph: four shards and `product` green on both the push and the pull_request run
  (product-static ~12 min, product-client ~16 min, product-core-agents ~12-14 min, product-app 33-38 min). One push
  run's `product-app` hung in `apt-get update` for the 100-min job timeout (infrastructure; CI-APT-HANG in the M4 low
  package: a step timeout for the strace install); its rerun passed.
