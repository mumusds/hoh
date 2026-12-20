# Review record: M4 pre-QA package PK2b (test infrastructure, one scan rule, the CI contract test)

## What

PK2b is a package of the M4 pre-QA program (lead rulings in `.hoh-dev/m4-preqa/lead-rulings.md`, on Pi's inventory
`.hoh-dev/m4-preqa/inventory.md`, row PK2). It took twelve items from the low backlog, worked red first. Only the scan
rule of `scripts/product/persistence_scan.py` changes product-side behaviour, and only for a repository whose root
`.git` is a symlink.

| Item | Change |
|---|---|
| SCANGIT-100 (medium) | `persistence_scan.scan` refuses a root `.git` symlink with a `symlink` hit (CR-059 option (b)); a real repository file stays a hit in every layout; new `tests/bundle/test_persistence_scan.py` |
| LOW6-R-200 | `scripts/product/test_results.py` `CARGO_BINARY` matches cargo's whole `Running ... (...)` and `Doc-tests ...` headers, never a nested line in a failure report |
| LOW6-R-201 | `test_tools.TestResultsConverter` isolates the list, summary and ignored-row boundaries (mutants I, J, L, M) |
| LOW8-02 | `tests/bundle/helpers.py` puts `tests/bundle` before `tools/`, so named runs find the bundle's `test_bundle` |
| FLK5152-R-301 | `test_snapshot`'s swallow guard stops at a lambda and does not count a re-raising handler as tolerating (mutants O2, O3, RERAISE, LAMBDA) |
| S2BCI-R-100, S2BCI-R-101 | `test_ci_workflow` requires a locked `cargo fetch` before the first test of product-app and product-client, and its full validator accepts the real workflow (the SSH preparation here-document pinned by digest) |
| BACKLOG-MODEL-97 | `test_m4measure_model`'s refusal checks name each converter's verdict (`FAIL`, `OBSERVATION_INVALID`) besides the sealed reason |
| FLAKE-68 (occurrence 2, SIGINT) | `test_snapshot`'s mask assertion compares the exact set `_MaskedEntry` chooses from the inherited SIGINT disposition (`tools/agent_snapshot.py` unchanged) |

Found already fixed on the base, so nothing was changed for them (the developer's evidence, confirmed by the review):
- SCANGIT-101;
- SCANGIT-102 / M4T03REL-200;
- LOW9-OUT-1;
- CR046I-800.

LOW7-L-300 lives in `crates/hoh-client/src/block_export.rs`, which is outside this package. It stays in the backlog for
a Rust package.

Commits (in order):
- 'M4: preqa-pk2b red: expose a redirected Git index as a false hit (SCANGIT-100; REQ-062)'
- 'M4: preqa-pk2b: reject a symlink at the Git boundary before scanning files (SCANGIT-100; REQ-062)'
- 'M4: preqa-pk2b: validate the real workflow and require fetch before tests (S2BCI-R-100, S2BCI-R-101; REQ-069)'
- 'M4: preqa-pk2b: assert the entry mask for the inherited SIGINT disposition (FLAKE-68; REQ-064)'
- 'M4: preqa-pk2b: isolate list, summary and ignored-row boundaries (LOW6-R-201; REQ-062)'
- 'M4: preqa-pk2b: cargo's Running/Doc-tests headers matched whole, named runs find the bundle's test_bundle first, the swallow guard stops at a lambda and a re-raising handler, the model refusals name their verdict (LOW6-R-200, LOW8-02, FLK5152-R-301, BACKLOG-MODEL-97; REQ-062, REQ-064)'
- this review record

Authors:
- The package: Codex.
- Its session reached its report deadline with four items tested but not committed. Those four had their red, green
  and mutants done; their patch is `.hoh-dev/m4-preqa/pk2b-commit/pending.patch`, digest checked.
- The lead (Claude) rebased the branch onto main (PK1; patch-ids equal), applied that patch unchanged, and committed it
  as the sixth commit after the bundle passed.
- Reviewer: agy, which is neither Codex nor Claude.

## Review (agy, PK2B-R-100..149, at 9acdd9d85): PASS

agy found no critical, high or medium. What it confirmed:
- The last commit equals the developer's tested patch byte for byte.
- SCANGIT-100's red fails for the stated reason. Its layout probe covered a plain `.git` directory, a linked
  worktree's `.git` file, an in-tree `gitdir:` and a symlink. Each layout stays fail-closed, and a worktree is never
  refused.
- The new `CARGO_BINARY` matches every header of three real cargo logs (98 and 105 headers) and rejects injected
  nested headers.
- `test_bundle` is the only module name in both `tests/bundle` and `tools/`, and no Python code imports
  `tools/test_bundle.py`.
- The pinned SSH digest is the real workflow step's.
- `tools/agent_snapshot.py` is unchanged.
- No existing assertion was loosened. Every deletion is a tightening.
- The six modules pass whole.
- Six developer mutants and four of agy's own were killed.

Lows (deferred to the M4 low backlog):
- PK2B-R-100: `test_persistence_scan` has no linked-worktree `.git` file subcase. The code handles it, as agy's probe
  showed.
- PK2B-R-101: the swallow guard's flat `any()` over the handlers of one `try` treats a re-raising first handler,
  followed by a broader tolerating one, as tolerated.
- PK2B-R-102 (BACKLOG): `scripts/dev/m4_lifecycle_experiment.py:246-249` still kills a process group after `alive()`
  without catching `ProcessLookupError`. This file is outside PK2b.

Reports: `.hoh-dev/m4-preqa/pk2b-codex-final.txt` (developer) and `.hoh-dev/m4-preqa/pk2b-review-agy-final.txt`
(review).
