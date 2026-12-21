# Review record: M4-T07 TUI-MATRIX-TMUX-01 (the ubuntu-26.04 tui-matrix manifest after Ubuntu's tmux update)

## What

The M4-T05 done run's tui-pty check failed `test_015_02_tmux` and `test_015_02_ssh_tmux` (TEST-015-02, AC-015-02)
because `/usr/bin/tmux` no longer matched the digest the platform manifest pins: `79c1ab4e...` in the manifest,
`16e5a035...` on the machine. `/var/log/dpkg.log` shows tmux `3.6a-2ubuntu0.2` upgraded to `3.6a-2ubuntu0.3` on
2026-12-18 07:54. The version string is still `tmux 3.6`.

The lead re-recorded the manifest with the existing T07 S3b recorder instead of editing it by hand. The command was
`HOH_S3B_WRITE_MANIFEST=1 cargo test -p hoh-app --locked --features tui-acceptance --test tui_pty -- --ignored --exact
s3b_checks::s3b_record_delivery_tables`. It recorded six variants with 21 rows each. The only change is the two
`terminal.sha256` fields of the `tmux` and `ssh-tmux` paths. Every delivery table, not-applicable clause, tmux config
digest, locale, term and version is byte-identical. The formal matrix never rewrites the manifest (T07S3B-R-210/R-214),
so a changed binary is a failing comparison until it is re-recorded and reviewed.

Commit (by subject):
- 'M4-T07: TUI-MATRIX-TMUX-01: re-record the ubuntu-26.04 tui-matrix manifest after Ubuntu's tmux 3.6a-2ubuntu0.3
  changed /usr/bin/tmux (REQ-015)'

## Runs (lead, test slot, `.hoh-dev/m4t07/tmuxpin/`)

| Run | Script | Matrix | Gate |
|---|---|---|---|
| 1 | `record.sh` | 30/30 | void: `2>&1` merged stderr into the libtest log, so the result lines could not be read |
| 2 | `gate2.sh` | 29/1, rc 101 | not run |
| 3 | `gate3.sh` | 30/30 | `test_results.py --check-stdout` rc 0, `tui_matrix_gate.py` rc 0 |

Run 2 failed `test_015_02_tmux` in its second variant (tmux, mouse on): `deliver drained: open /proc/<app pid>/fd/0:
No such file or directory`. The application was gone while the delivered bytes drained. This is registered as
FLAKE-107 in the lead backlog. The manifest comparison runs before the keyboard cases, and the digest takes part only
in that metadata comparison, so it cannot cause this failure. FLAKE-107 stays open for the flake batch, which will
name the failing step in the error and then find the root cause.

## Review

Independent reviewer: Codex (gpt-6.3-astra; not the author). Frozen checkout `hoh-wt/m4t07-tmuxpin-review` at the
commit, diff `192d85ebc..` the commit, ids TMUXPIN-R-100..129. Report `.hoh-dev/m4t07/tmuxpin-review-codex-final.txt`,
evidence `.hoh-dev/m4t07/tmuxpin-review-codex-evidence/` (`SHA256SUMS`, 13 files).

Verdict: **PASS**, critical 0, high 0, medium 0, low 1.

- **Only the two digests changed.** An expected file built from the base blob with only the two digest lines replaced
  is byte-equal to the candidate blob (`cmp` rc 0, 14,609 bytes each). The six delivery tables, 126 rows, are
  byte-identical to the base.
- **The new digest is the installed tmux.** `sha256sum /usr/bin/tmux` gives `16e5a035...`, `tmux -V` gives
  `tmux 3.6`, and dpkg-query shows `3.6a-2ubuntu0.3`. dpkg.log:1019 and :1361-1364 show the upgrade at 07:54:09-24.
- **The procedure is right.** The recorder is opt-in, measures each variant and writes the manifest; the formal
  matrix refuses the write switch and compares. The reviewer's own diff, the lead's `manifest.diff` and the chain's
  `commit.diff` are byte-equal, and the recorded `manifest.json` equals the committed file (sha256 `5d17953f...`).
- **Run 3 passes and run 2 does not.** The reviewer re-ran `test_results.py --check-stdout` and `tui_matrix_gate.py`
  on run 3's logs (rc 0). The same gate on run 2's logs gives rc 1, `tmux (tmux mouse on): no finished-variant record`.
- **TMUXPIN-R-100 (low, fixed in the backlog):** FLAKE-107 first named the mouse-off variant. The failure was in the
  mouse-on variant, which runs after the finished mouse-off one. The backlog entry is corrected.

The reviewer did not re-run the recorder or the PTY matrix: the existing artifacts, the byte comparisons and the log
replays answered every question.

## Checks

- pre-pr on the commit: all ok on 8325a5494 ('== pre-pr: all ok') (`.hoh-dev/m4t07/tmuxpin/prepr/pre-pr.log`).
- The record commit changes only this file. Before that commit, the bundle and `scripts/product/static.sh` ran on its tree
  in a bundle lane, and both had to exit 0 (`.hoh-dev/m4t07/tmuxpin/record/bundle.log`, `static.log`).
