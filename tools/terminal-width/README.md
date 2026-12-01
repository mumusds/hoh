# Terminal width measurements

This is the tool part of M4-T07 S4 (CR-028 section 4, rules 2 and 6). It does not render the HoH TUI or constitute
AC-015-01 acceptance. The corpus generator and locked Unicode data are the earlier S0 delivery.

The measurer is Rust, built as the `terminal-width` example of the unpublished `hoh-terminal-width` workspace
member under this directory, with `test = true`. Its tiny library owns the fixed protocol parameters; the example
is development tooling, outside the shipped product lib/bin targets and their UI glyph inventory. Keeping all
sources inside their own workspace member also satisfies the source scanner without changing a scan rule. Its
fixed development version is separate from the four product release packages. All dependencies, including vt100,
PTY support and proptest, already exist in Cargo.lock; no external crate was added.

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

An owner-only Unix socket in the temporary directory carries probe commands and the received DSR coordinates. It
is a control/observation channel on this loopback machine, not a substitute for either terminal transport: measured
text and DSR requests/replies always use the application PTY. Keys, known_hosts, tmux config/socket and sshd config
are temporary. No default tmux socket, SSH user configuration or system sshd is used. The reader and child processes
have scoped guards; processes are registered by PID and kernel start time, directories by exact path/device/inode.

vt100 cells retain exact contents, wide/continuation flags and coordinates. tmux's capture rows retain its own
stored text; they are not re-parsed through another width model. Both its reported cursor and DSR remain available.
Zero standalone spans, neighbour dependence, missing/truncated text, overwritten cells and layer disagreement are
Unsafe. The original observations remain present even when the usable numeric value is absent.

## Canonical and raw records

Canonical tables contain an observation dictionary, inclusive ranges for single code points and individual sequence
entries. A range is created only after observing every member; it shares a dictionary entry only when every field
of the observations is equal. Text in observations is reversibly represented as scalar tokens: non-negative tokens
are literal scalars, `-1` refers to the first scalar of the item, `-2` to its second, etc. This is text substitution,
not inference about the unmeasured interior of a range. Expanded records must equal the original observations.

Raw reports are separate gzip JSONL files, `raw/<path>.jsonl.gz`, keyed by the hexadecimal scalar sequence. They
retain both repetitions and exact outer output bytes. Canonical references are that filename and the item key;
there are no clocks or temporary paths in canonical tables. Runtime and raw-file digests belong to the separate
run report. Large raw reports stay in the ignored self-test/evidence output directory rather than the repository.

The platform id comes from `/etc/os-release` ID/VERSION_ID and `uname -m`. The identity records full terminal and
wrapper versions, executable digests, the vt100 lock record (name/version/checksum, not the whole Cargo.lock),
the generator/measurer digests, Unicode data and corpus identity, the fixed locale/TERM/config, and DSR handling.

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

`regenerate.py --generate --out <fresh-evidence-directory>` runs the complete corpus into that directory. It takes
one shared test-slot session per path and never writes the source fixtures. The normal comparison mode also checks
the manifest identity and table digests, rebuilds the corpus from locked inputs, then compares every expanded field
and complete item set. A future caller already holding the test slot can pass `--slot-held`; this slice does not
register or modify the tui-pty check plan. All these results are developer self-tests, not acceptance.

Cancellation of the regeneration driver signals the PID/start-time-registered measurer first, so its owned gzip
process can finish the raw report. A queued wrapper with no measurer is stopped as its registered process group.
Three Python seam tests (`python3 -B tools/terminal-width/tests/test_regenerate.py`) exercise these cases and PID reuse.

The inventory's section 8.4 writes the combining example as precomposed `é`; CR-028 rule 1 names the raw decomposed
`é`. The locked corpus and these tables retain U+0065 U+0301 independently of U+00E9, with no normalisation. Section
8.1 reports `en_US.UTF-8` as available; the binding CR requires a fixed UTF-8 locale, so this tool fixes `C.UTF-8` and
records it. The inventory's earlier "data/tools absent" state is superseded by the S0 files already on this baseline.

## Committed platform

`tests/fixtures/terminal-width/ubuntu-26.04-x86_64/` contains all four measured tables and their common identity.
Each table expands to all 158,821 corpus items (154,998 single code points and 3,823 sequences), with two actual
probes per item. The manifest records table and raw-report digests. The original full raw reports remain under
`.hoh-dev/self-tests/m4t07/s4a-full-2/raw/`; they are local evidence, not source fixtures. A fresh regeneration
creates its own independent raw reports. All 95 printable ASCII characters measured safely as one cell on all
four paths. The table's `cells: null` plus nonempty `unsafe_reasons` is the explicit Unsafe representation.
