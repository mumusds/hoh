# Review record: serde_json 1.0.157 for RUSTSEC-2026-0649/0650 (PR #199)

Why: two RustSec advisories were published against serde_json 1.0.154 (0649: deserializing `RawValue` from a `Map`
skips JSON validation; 0650: input with `$serde_json::private::RawValue` bypasses the 128-level nesting limit and can
overflow the stack). `cargo deny --locked check` failed on main and on every branch (first seen in S2-b' final's and
S2-c fix2's pre-pr deny steps). PR #199 moved only serde_json to 1.0.157 with
`cargo update -p serde_json --precise 1.0.157` and refreshed the compat suite's Cargo.lock digest
(`crates/hoh-agents/src/compat/definition/cargo-lock.sha256`), as the precedent `M4-deny-yank.md` (PR #170) says.

| Step | Who | Result |
|---|---|---|
| Lock bump | lead | Cargo.lock: serde_json version and checksum only, dependencies unchanged; deny ok, workspace build ok, bundle 1406 OK |
| CI on the bump | GitHub | product-core-agents red: `the_lock_digest_is_the_workspace_lock` (the digest step was missed; docs24 candidate 48) |
| Digest refresh | lead | red locally, then compat_definition 3, compat_probe 27, codex_adapter 47, hoh-agents lib 373 green; bundle OK |
| Review | Grok, attempt `a788fd23` | PASS, no findings |

What the review checked:
- The lock diff is the one package (version and checksum; deps itoa, memchr, serde, serde_core, zmij unchanged) and
  both checksums match the local .crate files; the digest file equals the sha256 of the new lock plus a newline.
- 1.0.154..1.0.157: MSRV 1.71 and the license unchanged; default features unchanged. Behaviour changes are in
  `RawValue::from_borrowed` validation (new errors for nested/whitespace raw values), a bool map-key error message,
  `Value`'s `Display` buffering (output equal to `to_string`) and `arbitrary_precision`-only number code.
  `preserve_order` and `arbitrary_precision` are not enabled; hoh-agents' `float_roundtrip` parsing is unchanged; no
  product source or fixture uses `RawValue` or the private key; the product's own 128-level scan does not read
  serde_json's error text.
- Nothing else pins the old lock or the old definition digest.

Deviations:
- The PR was pushed while the local pre-pr was still running, because the advisory blocked every branch. The pre-pr on
  the final head passed bundle, static, build and deny and was then stopped while it waited for the congested test
  slot: CI on the same head (d7c0e914) had already run the remaining stages (workspace tests, both fault-matrix items
  with sudo -n, deployment), 20 of 20 green. Merged by rebase as main 1056c108.
- The record lands with the next PR (FLAKE-23's re-PR) so the security fix did not wait for another CI round.
- Evidence: `.hoh-dev/worktree-evidence/serde-adv/self-tests/serde-adv/` (main repo).
