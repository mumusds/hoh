# Review record: M4 low package 5 (tooling)

## Low package 5 (lead summary)

Scope: lead-backlog lows in tooling only (no TUI, width, getRun, measurer or check-rule file). Developer agy; fix
rounds Grok.

- FLAKE-10: `tests/bundle/test_product_bundle.py` ran `rustc -vV` at the repository root, where rust-toolchain.toml
  makes the rustup proxy install the pinned toolchain online on the CI bundle runner (which installs no toolchain); a
  failed download gave exit 1 with the output hidden. The test now asks rustc in its own test project (the same
  directory and toolchain its build uses) and every hidden-output subprocess call of that test reports the command,
  exit code, stdout and stderr on failure. No retry, no skip.
- CI151-001/002: the stale "25-30 min" comment is gone; the `cargo test --workspace` CI step has its own 80-minute
  timeout (measured 42.8-58.5 min; the 100-minute job timeout is unchanged).
- LEAD-LOW-4 and CR046I-703: m4measure bundle scratch lives under the caller's TMPDIR, else under the gitignored
  target/m4tmp within the socket-path budget, never /tmp; removal is registered at creation (addCleanup, atexit for
  this process's own dirs; the root is removed only when this process created it). A phase_timeout record without
  stop_signals reports the wrapper's stderr.
- LEAD-LOW-6: the measure guard refuses the remaining dynamic spellings (type(x)(), __class__, __getattribute__,
  __dict__, sys.modules[...], `import *`, globals(), getattr on those names, __builtins__.globals) and unbound Deadline
  members as values; the m4measure host duty is linked to the clients that create it, so a re-created host is stopped
  again and an unproven end is reported as unproven.
- CR046I-702: test_record's interrupt driver resets SIGINT to SIG_DFL before exec (a background job inherits it
  ignored).
- FLK21M-002 no longer applies (the driver was removed in M4-T03 rel; the Python replacement already writes its exit
  record atomically).

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Grok (one session with DC-SLOT-2), LOW5-100..199 | PASS; lows 100 (the SIGTERM cleanup tests did not prove the holder and a sibling survive: an rmtree of the parent passed), 101 (atexit removed a pre-existing empty target/m4tmp), 102 (getattr on dunder names and __builtins__.globals still passed the guard), 103 (question: one child did not exit within 15 s after SIGTERM in a full-module run) |

Lead decisions:
- Round 1 passed. Its lows are this package's own new tests, so they were fixed inside it (fix round 1, Grok,
  lead-checked): 100, 101 and 102 red first. 103 reproduced once in three full-module runs under a 12-way CPU load
  (the child slept in clock_nanosleep with SIGTERM caught and its handler not finished); no cause was found.
- Design decision on 103 (fix round 2, Grok): the SIGTERM/SIGHUP handlers that cleaned scratch on a signal changed the
  signal handling of every process importing the test module, the bundle runner included, and could hang; that risk
  is larger than the scratch they clean. They and the two tests that existed only for them were removed; an
  interrupted run leaves its scratch under target/m4tmp (removed with target), not in /tmp. Three full-module runs
  under the same load passed.
- The first pre-pr's workspace step failed in tui_pty on an unrelated flake (FLAKE-11: the cursor read after a
  text-only wait); the package changes no Rust. Bundle flakes seen during the rounds (FLAKE-12: m4measure timing bounds
  under load) are recorded for the next low package.
