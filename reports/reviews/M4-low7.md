# Review record: M4 low package 7 (T05 client library)

## Low package 7 (lead summary)

Scope: the lead-backlog and inventory lows of M4-T05's client library (`crates/hoh-client`: block_action, block_cache,
artifact, block_export, block_ui, the AC-012-03 PTY test). Developer and fixer: Pi. Reviewer: Claude (not an author).

- M4T05S4-303: every level of the export's directory chain (the project directory, `.hoh`, `exports`) is opened once,
  without following a symbolic link and without `O_DIRECTORY`; a link is the open's own `ELOOP`, anything else that is
  not a directory is what `fstat` of the held descriptor says. The refusal names the reason and carries no contradicting
  OS text ("it is a symbolic link; refusing to export through it", "it is not a directory; ...").
- M4T05S4-108: a failed directory sync after the rename is `PublishedUnsynced` (the file is published), not "export
  failed". It is reported only after the published name was verified to hold this export's file in the project's
  exports directory; a retry finds the file, syncs the directory and returns the same receipt, or fails the same way.
- M4T05S4-109: `exports_usage` opens the same no-follow chain, lists the entries on the held `exports` descriptor and
  stats each with `fstatat(AT_SYMLINK_NOFOLLOW)` on it; an entry gone between the listing and its stat (a concurrent
  export's temporary file renamed to its final name) is counted neither way, any other stat error is the call's error.
  Temporary-shaped files (`.export-*`) are listed apart from the exports; the count is by name shape and the docs say so.
- M4T05S4-112: the export test hooks are private to the module. M4T05S4-400/401, M4T05S3-201/202, M4T05S1-002: tests
  strengthened so the named mutants fail them. M4T05S4-110: the AC-012-03 PTY test stops a helper that does not exit
  after 60 s by its handle. M4T05S1-001/004/005, M4T05S0-F2-R1/R3, M4T05S0-F3-R1, M4T05S4-302: docs and a named bound.
  M4T05S2-204/401/402 and M4T05S0-F2-R2 were already fixed on main (commits cited in the developer report).
- M4T05S1-003 (a non-anchored block reclaimed without a signal) is a decision for T05 S5, carried with LOW7-R-107.

| Round | Reviewer | Verdict |
|---|---|---|
| 1 | Claude, LOW7-R-100..199, frozen candidate "M4: low7 M4T05S4-108, M4T05S4-109, ..." | PASS, no critical or high. One medium and seven lows, listed after this table. |

Round 1 findings:
- **LOW7-R-100 (medium, a regression of this package):** `exports_usage` lstat'ed every entry by path before the name
  filter, so a concurrent export's temporary file renamed in between made the whole call fail NotFound (probe P1: 370
  of 72052 calls; 0 on main).
- **Lows in the package's own code and tests:**
  - R-101: a retry after `PublishedUnsynced` returned the receipt without syncing the directory.
  - R-102: `PublishedUnsynced` could name a file that is not this export's.
  - R-103: two mutants (MY2, MY3) survived.
  - R-104: the refusal text contradicted itself ("symbolic link ... Not a directory") and was named from a second lstat.
  - R-105 (a)-(d): wording.
  - R-106: the 0o500/0o600 clauses as root.
  - R-107: advice for T05 S5.

Lead decisions (`.hoh-dev/m4-low7/lead-decisions.md`):
- Round 1 passes (docs/19). R-100 was fixed red-first in fix round 1 (Pi), and the lows of this package's own code
  and tests were folded into the same round: same files, and a low package should not spawn another one. R-107 goes to
  the T05 S5 brief (`.hoh-dev/m4t05/s5-carry.md`).
- Fix round 1, commits "M4: low7 fix1 red: ..." and "M4: low7 fix1: usage lists and stats on the held exports
  descriptor ...". The fixer is not Claude, so the lead, who is not an author, checked it:
  - **R-100:** the listing (`getdents64` on the held descriptor) and the `fstatat` per name both run on the held
    `exports` descriptor. Only ENOENT is skipped. A deterministic `cfg(test)` seam between listing and stat is red on
    the red commit (NotFound) and green on the fix. The widened-skip mutant is killed by the refused-stat test. Probe
    P1: 820 NotFound on the red commit, 0 on the fix in two runs.
  - **R-101 and R-102:** `sync_exports_dir` runs on both the rename path and the matching-EEXIST path. The identity
    and exports-directory checks precede `PublishedUnsynced`. Red tests P5 and P6 and three mutants are killed.
  - **R-104:** one open, no second look at the path.
  - **R-106:** euid 0 returns early with the reason printed; nothing is loosened for a non-root user.
  - **Runs:** 16 of 16 mutants were killed in one slot session (61 cells). `static.sh` exit 0 on both trees. The bundle
    on the fix ran 1458 tests, OK.
  - Accepted; no further round.
- Lead note LOW7-L-300 (low, to the M4 low package): `list_directory` grows its buffer on `EINVAL` and restarts with an
  empty name list, but the descriptor's offset has already moved past the names read in that pass. They would be lost.
  It cannot happen today, because one entry needs at most 280 bytes (NAME_MAX 255) and the buffer is 8 KiB. Fix
  direction: keep the names across the regrow, or rewind the descriptor.

## Rebase

The branch was rebased onto main "M4-T11: S2-c4 review record: PR #215's CI failure, DC-S2C4-WINDOW and round 3". There
was no conflict, and `range-diff` shows every commit "=".

## Verification

- Developer reports: `.hoh-dev/m4-low7/developer-pi-final.txt`, `fix1-pi-final.txt`. Self-tests are under the
  worktree's `.hoh-dev/self-tests/m4-low7/` (items.md; fix1/ with s3-index.txt, the mutants, the probes and
  bundle-b1.log), moved to `.hoh-dev/worktree-evidence/m4-low7/` after the merge.
- Review: `.hoh-dev/m4-low7/review1-claude-final.txt`, evidence `review1-claude-evidence/`.
- Pre-pr runs on the commit that adds this record (result in the PR description; log
  `.hoh-dev/m4-low7/final/pre-pr.log`).
