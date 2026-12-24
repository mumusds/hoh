# Terminal width measurements

This is the tool part of M4-T07 S4 (CR-028 section 4, rules 2 and 6). It does not render the HoH TUI or constitute
AC-015-01 acceptance. The corpus generator and locked Unicode data are the earlier S0 delivery.

The measurer is Rust, built as the `terminal-width` example of the unpublished `hoh-terminal-width` workspace
member under this directory, with `test = true`. Its tiny library owns the fixed protocol parameters; the example
is development tooling, outside the shipped product lib/bin targets and their UI glyph inventory. The single-source
observation snapshot model and safety predicates (`classify()` / `classify_cases()`, CR-048 decision 2) live in
`crates/hoh-width/src/classify.rs` and are shared between the measurer and `hoh-width`'s table loader
(its scalar-decoding helpers are explicitly registered in `crates/hoh-client/tests/ui_glyph_inventory.rs`). The
measurer's fixed development version is separate from the four product release packages. All dependencies, including
vt100, PTY support and proptest, already exist in Cargo.lock; no external crate was added.

## Observation, not a width function

Every expanded corpus item is emitted twice, from its original scalar sequence without normalisation. Each probe
clears a 128-column, 8-row screen and observes four situations: column zero, column five with a left neighbour,
two adjacent copies, and the last column with a left neighbour. Each situation has a snapshot before and after the
ASCII ruler `0123456789`. Coordinates are zero based. An internal cursor column of 128 means a pending wrap at the
right margin; the raw value remains in the record.

- Direct: real bytes go into the locked vt100 0.18.1 parser; the tool reads its screen and cursor.
- SSH: the same executable's probe runs in the PTY allocated by a private loopback test sshd. It writes the bytes,
  sends `CSI 6n`, and reads the reply from that PTY. The private client sets `ObscureKeystrokeTiming=no` so its
  default 20ms interactive-input batching does not delay every machine-generated DSR reply; this is recorded in
  the identity. The local ssh client has a separate PTY. vt100 parses the actual
  client output; `Callbacks::unhandled_csi` answers DSR from that parser's current cursor. No remote width API runs.
- tmux: the probe runs in a pane of tmux 3.6, using a private socket and a private configuration. The pane replies to
  DSR; an independent control connection obtains `cursor_x/y`, `pane_left/top` and `capture-pane` rows. A normal
  attached client writes into the outer vt100 terminal. The controller observes the outer output separately.
- SSH inside tmux: SSH starts the private tmux session in its remote PTY. The pane observations are collected from
  that server and the local terminal parses the real SSH client output.

Inside tmux every stage takes the outer screen twice, because a user sees both. tmux draws an item as it reads it,
code point by code point, and only a redraw shows its final idea of the screen. The first look (`live`) is at a
passthrough marker the probe writes once the pane has replied, before anything asks tmux to draw again. The second
(`outer`) is at a second marker, behind `refresh-client`. Each screen is copied at the marker's last byte, because tmux
sets its terminal again right behind a marker, with the cursor at home for a moment, and where a read of the PTY ends is
chance. The bytes of a stage end at its second marker; tmux's return to the pane's cursor behind it begins the next one.

tmux also draws by itself: five seconds after a client attaches whose terminal does not say what it is (the first item
starts after that), and when a size, an option or a client changes. So `examples/measure/drawing.rs` reads every byte of
a stage, and what it does not know fails the measurement; it is never measured again silently.

- Between the return and the first marker stand the probe's own clear and tmux's first drawing of what the probe wrote.
  Every print there brings text of this stage that was not drawn yet, or it is a repaint. Between the prints CR, LF, BS
  and addresses in the item's row may stand, in the last-column case also `ESC [ 3 ; 1 H`, and tmux's fixed reset behind a
  cluster that became wider when it was drawn again. Behind the last print stands nothing but such a reset with the
  address of the pane's cursor.
- Between the two markers stands one whole redraw of the eight rows, in one of the six ways tmux writes it.

All 5,082,272 stages of both tmux paths pass. At the end of a run tmux is asked once for the sizes of its terminals and
panes. Not checked: a wrong drawing that brings new text of the probe with it (tmux has none that we know; if one came in the
same stage of both repetitions it could hide a drift, and the comparison with the committed table would show it); a reset more
behind a cluster that was two columns wide before it was drawn again from the start of a row (1,180 stages of a path could
hide one); and the text of the redrawn rows: the two looks are compared cell by cell, the outer screen and the pane by the text of
each row without its trailing blanks and by the cursor.

An owner-only Unix socket in the temporary directory carries probe commands and the received DSR coordinates. It
is a control/observation channel on this loopback machine, not a substitute for either terminal transport: measured
text and DSR requests/replies always use the application PTY. Keys, known_hosts, tmux config/socket and sshd config
are temporary. No default tmux socket, SSH user configuration or system sshd is used. The reader and child processes
have scoped guards; processes are registered by PID and kernel start time, directories by exact path/device/inode.

vt100 cells retain exact contents, wide/continuation flags and coordinates. tmux's capture rows retain its own
stored text; they are not re-parsed through another width model. Both its reported cursor and DSR remain available.
Zero standalone spans, neighbour dependence, missing/truncated text, overwritten cells and layer disagreement are
Unsafe. The original observations remain present even when the usable numeric value is absent.
The last-column case must have the same span, plus exactly one empty margin cell only when a wide head wraps.
Pane captures must include all eight rows; row/column comparisons subtract the pane origin. Occupied cells before
the probe start are refused in both snapshots, except for the unchanged single-cell left neighbour.

## Canonical and raw records

Canonical tables contain an observation dictionary, inclusive ranges for single code points and individual sequence
entries. A range is created only after observing every member; it shares a dictionary entry only when every field
of the observations is equal. Text in observations is reversibly represented as scalar tokens: non-negative tokens
are literal scalars, `-1` refers to the first scalar of the item, `-2` to its second, etc. This is text substitution,
not inference about the unmeasured interior of a range. Expanded records must equal the original observations.
Tables use compact JSON with a final newline; formatting never drops observation fields. The client loader checks
at least two repetitions, a matching raw filename and nonempty key convention, all four case shapes, nonempty
tables and complete use of the observation dictionary, in addition to the range/sequence and safety checks.

A stage has the field `live` only where the first look at the outer screen differs from the second, in a cell or in the
cursor. The loader refuses a `live` that equals `outer`, one on a path or a stage without a pane, and `null`: a stage has
one spelling. After a glyph in the last column the pane's cursor and the live one both wait there for the wrap (column
128), and a redraw puts the outer cursor on column 127; where the pane says that it waits, these are one place. A live
cursor that waits while the pane does not is a difference. A case with a `live` screen is Unsafe with the reason
`live-outer-drift`, in `crates/hoh-width` and, written separately, in `tools/width-oracle`. `schema_version` stays
`1.0`: the tables and their readers are one source tree, and an older reader refuses the unknown field.

Raw reports are separate gzip JSONL files, `raw/<path>.jsonl.gz`, keyed by the hexadecimal scalar sequence. They
retain both repetitions and exact outer output bytes, inside tmux those of both looks, with the markers between
(`CSI 998 n` and `CSI 999 n`). Canonical references are that filename and the item key;
there are no clocks or temporary paths in canonical tables. Runtime and raw-file digests belong to the separate
run report. Large raw reports stay in the ignored self-test/evidence output directory rather than the repository.

The platform id comes from `/etc/os-release` ID/VERSION_ID and `uname -m`. The identity records full terminal and
wrapper versions and executable digests, the vt100 lock record (name/version/checksum, not the whole Cargo.lock),
the generator/measurer source digests, Unicode data and corpus identity, the fixed locale/TERM/config, and DSR handling.
Because `crates/hoh-width/src/classify.rs` and `crates/hoh-width/src/width_serde.rs` are bound into the
measurer's `SOURCES` (`measurer.sources_sha256` in `identity.json` and `manifest.json`), any edit to those files
produces measurer identity drift and requires a real four-path re-measurement via `regenerate.py --generate`
(never hand-editing digests in `identity.json` or `manifest.json`).
The committed `identity.json` is the provenance of the last complete run: the re-measurement of 2026-12-24 (783 s, four
paths side by side) after every byte of a stage was read, tmux's first drawing before the first marker and one redraw
behind it (commits "S4b-2 2b-2 S4 fix 2"). All four tables came out byte-equal to the ones of 2026-12-23, the run that
brought the second look at the outer screen: the two tmux tables carry `live` screens, and nine sequences became Unsafe on
both.
The measurer executable's digest belongs only to `run.json`: rebuilding the same sources with the same toolchain
in a different checkout must not create identity drift. The tool locates the repository at run time from its working
directory (or an ancestor). `HOH_TEST_INFRA` can select an existing infrastructure registration; otherwise it reads
`.hoh-dev/test-infra.json` in that repository. The remote `probe` requires only its explicit socket, not a repository.

Temporary infrastructure uses `HOH_WIDTH_TEMP_PARENT` when set, otherwise the development directory beside the
Git common directory. In a non-Git export it falls back to the `--out` parent; its unit tests use the export's parent.
Choose that parent under `/home/ai/dev` on this VM. For long evidence paths, set `HOH_WIDTH_TEMP_PARENT` to a short
existing directory (here `/home/ai/dev`) so the private Unix socket paths fit the OS limit.
Non-Git regeneration uses `--slot-held` under the registered
machine test slot. Both the Rust measurer and Python driver refuse output inside the checkout except fresh children
of `.hoh-dev/self-tests` or `.hoh-dev/evidence`; resolved paths prevent a symlink or `..` from entering source directories.

## Scope boundary

These are reproducible emulator measurements, not measurements of xterm/VTE/GUI fonts. Rules 3–5, renderer embedding,
actual spans in TUI output, the PTY acceptance matrix, UI glyph/Chinese paragraph rendering, and every `test_015_*`
test remain S4b after T06. The inventory describes the combined S4; CR-028's per-layer and repeat requirements apply
to this tool even where the inventory abbreviates them. This preparation does not claim the task or freeze a candidate.

## Build and self-tests

From the repository root (after loading the development environment), these commands build outside the shared
machine test slot and run the fault tests inside it. Use the slot path registered by your development checkout.

```sh
cargo build -p hoh-terminal-width --locked --release --example terminal-width
cargo test -p hoh-terminal-width --locked --example terminal-width --no-run
flock "$HOH_TEST_SLOT" python3 scripts/product/m4measure shared -- \
  cargo test -p hoh-terminal-width --locked --example terminal-width
```

The deliberate-fault tests cover disagreement between repetitions; missing paths/items, extra/duplicate items,
changed observation values, version/configuration/corpus drift; an anomalous middle point; named-cluster coverage;
and a valid table rejected by an unimplemented client loader. A fixed-seed, 256-case property test round-trips
synthetic records without dropping their arbitrary fields. Terminal tests inject cursor repositioning into an
ASCII sequence and the pending-margin/visible-column distinction. Emoji observations are never expected widths
in tests. A separate error-path test requires the completed raw records and gzip trailer to survive an error.

`regenerate.py` stays one path after another. Its bytes are the measurer identity (`regenerator_sha256`). A side-by-side
run is `side_by_side.py --side-by-side`, which owns all four children: one failure or a signal stops and reaps the
other three, and each path keeps its log. Without that flag the run is `regenerate.py` unchanged.
`regenerate.py --generate --out <fresh-evidence-directory>` runs the complete corpus into that directory. It takes
one shared test-slot session per path and never writes the source fixtures. The normal comparison mode also checks
the manifest identity and table digests, rebuilds the corpus from locked inputs, then compares every expanded field
and complete item set. A caller that already holds the test slot passes `--slot-held`; the driver then takes neither
the slot nor the D4 lock again.

`scripts/product/tui-pty.sh`, after its cargo tests and their gates and only when `Cargo.toml` is present, builds the
release example and runs `side_by_side.py --side-by-side --slot-held` with the one binary cargo names for that build
(`built_example.py`). The output is `$HOH_EVIDENCE_DIR/terminal-width`; when that variable is unset it is a fresh
directory below `.hoh-dev/self-tests`, removed after the phase passed and otherwise kept and named on stderr. The pass bit
is `regenerate.py`'s identity plus the canonical tables. A path's `run.json` must name that path and its raw report must
be nonempty and match `raw_sha256`; raw traces are kept and not compared with earlier ones. Drift, a missing path, a
missing platform or a tool failure exits nonzero and is never 78. All these results are developer self-tests, not acceptance.

Cancellation of the regeneration driver signals the PID/start-time-registered measurer first, so its owned gzip
process can finish the raw report. `side_by_side.py` uses that same stop for every path it started, then waits for
each of them. A queued wrapper with no measurer is stopped as its registered process group.
It never escalates to SIGKILL, which would orphan the private sshd and tmux: the wait is bounded by the limit of the
check that runs it (`tui-pty`'s `timeout_seconds`, then `run_check`'s grace). When that limit kills the driver,
"Recovery after SIGKILL" below applies.
Python seam tests (`python3 -B tools/terminal-width/tests/test_regenerate.py`) exercise these cases, PID reuse and
output isolation. The bundle loads that same file through `tests/bundle/test_terminal_width_regenerate.py`
(`load_tests`), so `bash scripts/check.sh --bundle` runs these seams. `tests/bundle/test_terminal_width_s1.py` runs
`side_by_side.py` over a stand-in measurer (refusals, stop and reap) and `tui-pty.sh` over stand-ins; it needs no
Rust build. The comparison rules of the real `compare` have the example's own Rust tests, and
`tools/terminal-width/tests/compare_dirs.rs` runs the command itself on copies of the committed tables. The owner record is read as text and the
`/proc/<pid>/stat` start time as bytes; a reused PID whose start time differs is not signalled. The
compressor has its own process group, so a foreground group SIGINT leaves it alive until the
measurer closes its input and waits for its trailer. A subprocess regression sends SIGINT to the real driver group
and then decompresses the completed record. Another regression loads all four committed tables and requires all
65 unique named clusters, independently of the synthetic compression test.

## Recovery after SIGKILL

SIGKILL cannot run destructors: a private sshd listener, the private tmux server and its `tmux -C` control client
can each survive the driver (which of them do depends on timing; in one reviewed run all tmux children had exited on
their own, in another the server and the control client stayed with parent PID 1), and the temporary directory can
remain. Preserve the measurement log and raw reports before cleanup. The log names the exact infrastructure
directory; do not find or kill processes by a name pattern. Reconcile only this attempt's registrations:

1. Check the directory's `owner.json`: its path, device and inode must still match the directory. Check the creator's
   PID and kernel start time against `/proc/<pid>/stat` (field 22, parsed after the last `) `). If that same creator is
   still running, stop here and let its normal cancellation/guards finish.
2. Read `tmux.owner.json`, `socket.owner.json`, `sshd.owner.json`, `client.owner.json`, `control.owner.json` and
   `probe.owner.json` when present. Before signalling any PID, compare its current kernel start time with the exact
   registered value. Missing processes need no signal; a different start time means a reused PID and must not be
   signalled. For the private tmux server, verify the registered server PID/start time and use only that directory's
   socket and configuration to stop the server. Never use the user's default tmux server or system sshd.
3. End any surviving registered client, probe, control or sshd, verify their exit, and retain this reconciliation
   in the evidence. `gzip.owner.json` is in the measurement output, not the infrastructure directory: EOF normally
   lets gzip finish after SIGKILL. Wait for that registered process to finish and verify the gzip trailer before
   archiving; a partial or corrupt raw report remains failure evidence, never a successful measurement.
4. Recheck the directory's path/device/inode and that no registered resource remains live before deleting only
   that owned directory. Keep the output reports. The lead archives raw reports with worktree evidence before
   disposing of the worktree; this tool does not delete the evidence.

The inventory's section 8.4 writes the combining example as precomposed `é`; CR-028 rule 1 names the raw decomposed
`é`. The locked corpus and these tables retain U+0065 U+0301 independently of U+00E9, with no normalisation. Section
8.1 reports `en_US.UTF-8` as available; the binding CR requires a fixed UTF-8 locale, so this tool fixes `C.UTF-8` and
records it. The inventory's earlier "data/tools absent" state is superseded by the S0 files already on this baseline.

## Committed platform

`tests/fixtures/terminal-width/ubuntu-26.04-x86_64/` contains all four measured tables and their common identity.
Each table expands to all 158,821 corpus items (154,998 single code points and 3,823 sequences), with two actual
probes per item. The manifest records table and raw-report digests, and where the raw reports of that run are on the
machine that made them; they are local evidence, not source fixtures. A fresh regeneration
creates its own independent raw reports. All 95 printable ASCII characters measured safely as one cell on all
four paths. The table's `cells: null` plus nonempty `unsafe_reasons` is the explicit Unsafe representation.
