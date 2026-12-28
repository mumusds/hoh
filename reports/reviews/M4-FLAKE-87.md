# Review record: M4, FLAKE-87, the PTY tests' frame barrier

Tests only: `crates/hoh-app/tests/{keyboard,m4t05_s5a,pty}/mod.rs`, `tui_pty.rs`. Author: the lead (Claude). Reviewer: Grok. Requirement: REQ-010's terminal tests; no product code, no acceptance claim.

Symptom: "S1 frame barrier timeout" twice (2026-12-17 and 2026-12-28), 20 s each, in whole `tui_pty` runs. The second one had the diagnostics that flake package B added: one frame drawn since the signal, the draft record's time unchanged.

Cause: a debug build publishes the record of each frame as a new file renamed over the last. Two records made within one tick of the kernel's clock have the same modification time (measured on neighbouring pairs: up to 12 of 3999 on tmpfs, about half on ext4). The barrier compared the time alone, so it waited for a frame that had already come.

Fix: the barrier compares the time and the inode (`pty::published`); of the same pairs none are equal in both. The other barrier with the same condition (`m4t05_s5a`) uses the same function. No bound and no assertion is changed. A publish that fails still ends in the timeout.

| Finding | Severity | Disposition |
|---|---|---|
| FL87-R-100 | low | The test did not hold its own premise, that both records have one time. Fixed: it is asserted |

Round 1 (2026-12-28): PASS, no finding above low; the reviewer found no third place in `crates/*/tests` that waits for a published file by its time alone. The log of the failure does not hold the inode, so a late reader cannot be excluded from that one line; in that case the new barrier fails as the old one did.

Verification: the test red with the inode left out, green with it; clippy for all targets of `hoh-app` and the whole bundle on this commit; the whole `tui_pty` in `pre-pr.sh`. Evidence: `.hoh-dev/flake87/`.
