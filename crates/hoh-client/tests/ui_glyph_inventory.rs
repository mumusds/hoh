//! The UI glyph inventory (CR-028 §4 rules 4 and 6): the non-ASCII glyphs read from compiler-visible production
//! constants and selected ratatui borders, enumerated by this scan rather than hand-picked, must equal the committed
//! `tests/fixtures/terminal-width/ui-glyphs.json`. A glyph added to the code and not to the file fails, and so does one
//! the file keeps after the code dropped it. The width slice checks each entry against the measured tables.
//!
//! The scan reads what the compiler compiled (DC-M4T07S0d): rustc's MIR of every shipped target, in the dev and the
//! release profile, from the pinned toolchain. Macro expansion (`macro_rules!` splicing included), name resolution,
//! `cfg` and `cfg_attr`, `#[path]`, `include!`/`include_str!`/`include_bytes!`, `concat!`, `env!` and build-script
//! output are resolved before MIR exists, so nothing of the source is reconstructed here.
//!
//! Facts the scan relies on, each established on rustc 1.99.1 (58cf8f9c3 2026-10-13) by experiment:
//! - The command. `cargo rustc --offline [--locked] -p <package> {--lib|--bin <name>} --profile {dev|release}
//!   --target-dir <its own> -- --cap-lints=allow --emit=mir=<file> -Ztrim-diagnostic-paths=false -Zinline-mir=no
//!   -Zno-codegen -Zchecksum-hash-algorithm=sha256`, with
//!   `RUSTC` set to the rustc beside the test's `CARGO` and `RUSTC_BOOTSTRAP=<the member crates>` (the four `-Z`
//!   options are unstable; the value names only the member crates, so no dependency or build script sees nightly).
//!   `-Zno-codegen` stops rustc after MIR optimization and `--emit=mir=<file>`, skipping LLVM codegen and linking of
//!   the target crate whose `.rlib`/binary is never read (byte-for-byte identical MIR across all 6 workspace targets in
//!   both dev and release on rustc 1.99.1).
//!   cargo leaves a fresh unit alone, so every scan writes to paths of its own (beside the target directory), which
//!   makes cargo ask for rustc again. cargo builds what the target needs and says how it would run rustc for the target
//!   itself (`ASK`, its wrapper for the workspace's crates); the scan runs that command, with its own arguments where
//!   cargo put its mark, twice at once: for the MIR and for the HIR tree. Run by cargo, one HIR tree after the other
//!   passed through it under its lock (hoh-core's, 1.7 GB: 57 s, 31 s without cargo). Nothing is kept from one scan for
//!   the next: every scan has rustc read the sources again. cargo hashes a path package by its path relative to the
//!   workspace root, so the synthetic workspaces of the tests, sharing one target directory, run one at a time and
//!   `cargo clean -p` their path packages first.
//! - `--profile check` gives no MIR: `cargo rustc --offline --locked -p hoh-core --lib --profile check -- --emit=mir=F`
//!   exits 101 with "missing optimized MIR for `serde_json::from_str::<'_, serde_json::Value>` in the crate
//!   `serde_json` (was the crate `serde_json` compiled with `--emit=metadata`?)". Both profiles are full builds.
//! - Text. A `&str` constant prints as `const "é"` in Debug escapes (`"a\u{301}"`, `"ŧ\n"`), a char as `const '─'`, a
//!   byte string as `const b"\xe2\x94\x80x"`; a C string as `const Slice { alloc_id: alloc8, meta: 3 }: &CStr` with
//!   the dump `alloc8 (size: 3, align: 1) { c3 a7 00 }`. `concat!("a", "\u{301}")` is `const "a\u{301}"`,
//!   `include_str!("t.txt")` the file's text, `env!("CARGO_PKG_NAME")` `const "p"`. `format!("é{}ü{x:>5}→", x)` is the
//!   template `const b"\x02\xc3\xa9\xc0\x02\xc3\xbc\xc3 \x00\x00(\x05\x00\x03\xe2\x86\x92\x00"`, whose pieces and fill characters are decoded using the template grammar below. A named constant prints by its path (`const ratatui::symbols::border::THICK`) and its body where it is
//!   defined (`const C: &str = const "é";`). A macro never invoked, `#[cfg(test)]` code, documentation
//!   (`#[doc = include_str!(..)]`) and a value no code uses (`let _ = "↓";`) are not in it. A const item whose value
//!   rustc prints on one line is dumped without the allocations that value refers to: `pub const I: &CStr = c"é";`
//!   is `const I: &std::ffi::CStr = const Slice { alloc_id: alloc1, meta: 3 }: &std::ffi::CStr;` and no `alloc1`
//!   (a static, `static V: &CStr = c"ü";`, is a body with its dump).
//! - Allocations. Every allocation that holds a `&str`'s, `&[u8]`'s or `&CStr`'s bytes has alignment 1 (the real tree's
//!   dev and release MIR dump 37621 of alignment 1 and 569 wider ones, `Scan::guard`). A wider one is other data:
//!   `alloc14138 (size: 16, align: 8) { __ .. 00 ca 9a 3b __ .. }` in hoh-core is an `Option<Duration>`'s niche
//!   (1_000_000_000 nanoseconds), whose bytes read as UTF-8 hold `ʚ`; any text such data refers to is a pointer to an
//!   allocation of its own.
//! - Paths. Enum variants, calls and types print by path: `_3 = Double; _0 = ratatui::widgets::Block::<'_>::
//!   border_type(move _1, move _3)` (the lead's `_4 = B::Double; bt(move _4)`). By default rustc trims a name unique
//!   in the crate graph (`Gauge::<'_>::ratio`, `Double`, `format(move _2)`), local declarations aside. On the real
//!   tree (five targets, dev) the trimmed and the `-Ztrim-diagnostic-paths=false` MIR differ in 113599 lines, only in
//!   paths: 32 trimmed names are ratatui items (`Paragraph`, `Rect`, `Length`, `KeyCode`, ..), each with one full path.
//!   So a trimmed name equal to a ratatui item name is that item there, but reading it needs every name of every
//!   ratatui item, local items are trimmed too (`AcSpec` for hoh-core's `verification::AcSpec`), and a renamed
//!   re-export is trimmed to its new name (`is_manifest_temp` for `hoh_agents::compat::is_temp`): the scan reads the
//!   untrimmed form, where every item of another crate starts with a crate name.
//! - Printed names. rustc prints an item by its shortest visible path. Member a's `pub use ratatui::widgets::Gauge as
//!   G;` makes member b print `a::G::<'_>::ratio` (and `pub use ratatui::symbols::DOT as D` `const a::DOT`), even when
//!   b depends on ratatui itself; `extern crate tui as tt;` prints `tt::widgets::Gauge`, and `pub extern crate tui as
//!   reexp;` makes b print `a::ratatui::widgets::Gauge`. A dependency renamed in the manifest (`tui = { package =
//!   "ratatui" }`) alone prints `ratatui::widgets::Gauge`; adding `extern crate tui;` or `extern crate tui as tui;`
//!   instead prints `tui::widgets::Gauge`. Cargo renames are therefore refused outright. A private `use .. as`
//!   changes nothing.
//! - The HIR tree. `-Zunpretty=hir-tree` prints each `use` item with its resolution (`DefId(64:2298 ~
//!   ratatui_widgets[bf28]::gauge::Gauge)`) and its visibility span (`vis_span: a/src/lib.rs:2:1: 2:4 (#0)` for `pub`,
//!   an empty span or `no-location` for a private one), and `extern crate tui as tt;` as `ExternCrate(Some("tui"),
//!   tt#0)`. serde's derive expands to `extern crate serde as _serde;`.
//! - Inlining. Release MIR (mir-opt-level 2) inlines callee bodies of std and ratatui into product bodies: it names
//!   `ratatui::prelude::Position`, `ratatui::widgets::Shadow` or `ratatui::symbols::merge::MergeStrategy::Replace`
//!   from inside `Frame` and `Block`, and std's `Chars::next` puts `char::from_u32_unchecked` into 20 product bodies.
//!   Those are the callee crates' code, read by the table (ratatui) or holding no UI text (std): with
//!   `-Zinline-mir=no` each body is the one its own crate was compiled from, and each crate's constants are in its own
//!   MIR.
//! - Wall time: rustc's printing of the HIR trees dominates this test. The profiles run beside each other, and so do the
//!   targets of one, as many as there are processors (`place`). The inventory test prints per-profile and total
//!   product-scan times; libtest reports the whole file's wall time. Synthetic workspaces share their own target
//!   directory and run serially under SCRATCH, beside the product scan. The file also runs in `cargo test --workspace`
//!   (`scripts/check.sh --product` and scripts/dev/pre-pr.sh); reported self-test timings distinguish test execution
//!   from waiting for the machine-wide test slot.
//!
//! Template grammar: the pinned rustc 1.99.1 source (commit 58cf8f9c35b355199727627d07ae34a4e2846d67),
//! `library/core/src/fmt/mod.rs:642-711`, describes length-prefixed UTF-8 pieces (1..=0x7f, or 0x80 then u16 LE),
//! placeholders (0b11xxxxxx; bits 0..3 add u32 flags, u16 width, u16 precision, u16 arg_index) and a final zero.
//! The fill is flags & 0x1fffff (`mod.rs:293-309,493-497`), not UTF-8. Byte strings and alignment-1 allocations
//! that parse completely contribute only their pieces and non-ASCII fills; control fields contribute no glyphs.
//! Only a failed template parse falls back to maximal UTF-8 segments. Adjacent pieces are joined before grapheme
//! segmentation (rustc can split a long piece at a UTF-8 boundary inside a grapheme).
//!
//! The rules:
//! - Targets: `cargo metadata --offline --all-features` (with `--locked` for this repository), run with the test's
//!   `CARGO`, names every workspace member (the product crates hoh-core, hoh-agents, hoh-client and hoh-app: a fixed
//!   message of hoh-core reaches the TUI as a notice) and its lib, bin and proc-macro targets. Test-only code is not
//!   compiled, so needs no classification. A failing command, an unexpected shape or target kind refuse the scan.
//! - Toolchain: the MIR text format is unstable, so the scan refuses unless `rustc -vV` of the rustc it builds with is
//!   the release `rust-toolchain.toml` pins and, where `.hoh-dev/environment.json` is, the version it recorded.
//! - Completeness guard: every line of a MIR file is a comment of the dump, an item header (`fn`, `const`, `static`,
//!   or an anonymous const's `path: type = ..`), a body line by its first token (`STATEMENTS`, a place, a block), a
//!   `// DBG:` debuginfo statement or an allocation dump (`allocN (size: S, align: A) {`, `(static: ..)`, `(fn: ..)`,
//!   `(vtable: ..)`, its hex lines); every `const` in a line is a pointer type, a raw borrow, an item header or a
//!   constant of a classified form (`const_form`: text, byte string, number, bool, tuple, array, zero-sized,
//!   allocation, raw bits of a type that cannot be text, path); every allocation a constant or a dump's pointer
//!   refers to is dumped in the file. Anything else refuses the scan, naming the file and line; the classified forms
//!   are counted (`Scan::guard`, printed by the inventory test).
//! - Collected: the decoded text of every string, char and C-string constant on every line of every body, the UTF-8
//!   runs of non-template byte strings and alignment-1 allocations, and each template's pieces and non-ASCII fills.
//!   A glyph is an extended grapheme cluster holding a non-ASCII code point; a cluster of whitespace or controls only (U+2028) is listed apart as `not_glyphs`.
//! - What ratatui draws by itself: every path of a MIR line whose head is a ratatui crate (every package named
//!   `ratatui*`) is looked up in `RATATUI`, the table of the items the product may use under every path rustc prints
//!   for them, with what each draws by default, cited from the locked ratatui 0.30.2 sources; an item missing refuses
//!   the scan, and every missing item is reported at once. An impl's module prefix (`ratatui_core::terminal::init::
//!   <impl ratatui::Terminal<..>>::new`) is not an item: its self type is a path of its own.
//! - Printed names: a ratatui item prints under a path that does not start at a ratatui crate only through a visible
//!   re-export or an `extern crate` alias. A crate that is no member and reaches a ratatui crate at any depth refuses
//!   the scan (it also draws from code product MIR does not show). In a member that reaches ratatui, the HIR tree's
//!   `use` items with a ratatui resolution and unrestricted `pub` visibility (written or from a macro), and its
//!   `extern crate` items of a ratatui crate that rename it or are visible refuse the scan. Cargo dependency renames
//!   of any ratatui-family package in any member are refused too; an extern targeting a noncanonical ratatui name
//!   is refused even without `as`. The path lookup also checks every potential extern spelling. Only source text
//!   exactly `pub` is unrestricted; `pub(crate)`, `pub(super)` and `pub(in ..)` are allowed. An unreadable or
//!   unclassified relevant visibility span refuses the scan.
//! - Width names (Amendment 11 D1, D2). Every member's HIR is read, not only members that reach ratatui. A public
//!   `use` resolving into crate `hoh_width` fails, except hoh-client's crate-root `pub use hoh_width as width;`
//!   (item span `crates/hoh-client/src/lib.rs:63:1: 63:28`, resolution `DefId(116:0 ~ hoh_width[3993])`). An
//!   `extern crate` of `hoh_width` fails in every member. A `use` inside package `hoh-width` is intra-crate
//!   (`pub use classify::{CaseResult, CaseResults}`, `DefId(0:483 ~ hoh_width[e084]::classify::CaseResult)` and
//!   `DefId(0:503 ~ hoh_width[e084]::classify::CaseResults)`); it does not invent a foreign prefix. Cargo metadata
//!   `rename` of package `hoh-width` fails. The adopting seam is exempt only for package `hoh-width` and the exact
//!   MIR body `embedded::build_intersection_adopting` (`fn embedded::build_intersection_adopting(_1: bool) ->
//!   core::result::Result<Intersection, TableError>`), plus that body's two promoted constants
//!   (`const embedded::build_intersection_adopting::{constant#0}: bool = const true` and `{constant#1}: bool = const false`).
//!   A scratch inventory that writes `crates/hoh-client/src/lib.rs` is not the product: the one-item count runs only
//!   when `crates/hoh-width/src/lib.rs` is in the same root. `as_width_item` accepts a `hoh_width` segment that is not
//!   last — the spelling this rustc printed, `hoh_width::…` and `hoh_client::hoh_width::…` — plus `hoh_client::width::`
//!   and, inside hoh-client, `width::`. A source call written with those last two printed the `hoh_width` spelling.
//! - Border sets, read from the ratatui crate the client is built with, on MIR operands: a `border_type` call whose
//!   last argument is a `BorderType::Variant` constant (`const ..::BorderType::Variant`, or a local assigned once from
//!   one) selects that variant's set; any other `border_type` argument and any other use of `BorderType` (a type, a
//!   parameter, a parsed value, a variant not passed to `border_type`) select all 12. A `symbols::border::NAME`
//!   constant selects that named set, and a `border_set` call whose argument is no such constant every named set.
//!   `Borders` and `Block::bordered` select the default (Plain). An unknown variant or set name and `merge_borders`
//!   refuse the scan.
//! - Run-time chars (DC-M4T07S0d rule 5): casts to char, char::from_u32/from_u32_unchecked/from_digit,
//!   From/TryFrom to char (including generic Self that could be instantiated with char), Into/TryInto<char>,
//!   Range/RangeInclusive/RangeFrom<char> used as an iterator, char as Step, and char/str case mapping all require
//!   a COMPUTED_CHARS body entry and reason. Taking the conversion/iterator method as a function pointer counts
//!   too. An unlisted site or stale entry refuses the scan. Five hoh-core case-mapping entries account for all six current
//!   str::to_lowercase calls, including both choice-ID and choice-label comparisons in one closure.
//! - Computed constants: a const item or inline const body that computes a potentially text-bearing value via a
//!   call or byte indexing is refused with a request to make it a static or a literal. This includes unknown aggregate
//!   result types, which can hide text. Numeric scalar/function-pointer results, selection of already-read str/char
//!   literals, transparent standard wrappers and known numeric constructors do not create text. CTFE MIR does not
//!   contain the evaluated text. Statics and their promoted initializers are allowed: references carry evaluated allocations,
//!   whose alignment-1 byte data is read. A one-line CStr const with a missing allocation is refused too, even when
//!   used in a function; making it static or inlining the literal in a function exposes its bytes.
//! - External constants: every qualified const-path operand and every `(static: path)` allocation header is checked.
//!   Paths of members (including their local definitions/types), the ratatui family, or EXTERNAL_CONSTS are allowed;
//!   other paths refuse the scan. Metadata identifies member/dependency crate names and aliases; the per-file
//!   prepass identifies member-local paths, which rustc prints without their own crate prefix. EXTERNAL_CONSTS lists
//!   today's non-UI prefixes and reasons, component-wise like RATATUI. Every listed prefix must occur in the full
//!   locked dev/release scan, or it is stale and refuses. Static headers also go through the ratatui path rule.
//!
//! Completeness within these boundaries: every member's production target is compiled in both shipped profiles;
//! every retained MIR text token, format template and alignment-1 byte allocation is read, with member constant
//! bodies read at their definition. The guard refuses unknown line/constant forms, missing allocations, computed
//! CTFE text, unregistered computed-char sites and external paths. Cargo/HIR restrictions keep ratatui names within
//! the audited path table. This establishes coverage of those supported compiler-visible forms, not of every string
//! arbitrary code can calculate or obtain at run time.
//!
//! Known limits: glyphs computed from run-time data are not enumerated: the registered char conversions, char-range
//! steps and case mappings; user/Agent text, files or network input; char::decode_utf16/str::from_utf8 of computed
//! data. A non-member dependency function's returned text (even fixed text in its body) is not in member MIR. The
//! named values of explicitly permitted external prefixes are not followed into their defining crate: their reasons
//! must remain valid when dependencies or uses change. Member re-exports of non-ratatui dependency values are still
//! member paths under this rule, so they do not expose the dependency's definition. Text written as integer bytes
//! (`[0xc3, 0xa9]`) is not generally decoded from scalar operands. Text joined at run time (format!, push_str) is
//! seen as its constant parts; a combining mark kept apart from its base is its own entry. Only the default shipped
//! features and host target are built. The scan over-approximates what the TUI draws (CLI, log, prompt and protocol
//! text is included too); the later width slice must show each entry safe or justify an exclusion in review.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use ratatui::symbols::border;
use ratatui::widgets::BorderType;
use unicode_segmentation::UnicodeSegmentation;

/// The product crates (CR-028 §4 rule 6's production UI constants may come from any of them); the scan reads every
/// workspace member, and these must be among them.
const PRODUCT_CRATES: &[&str] = &[
    "crates/hoh-core",
    "crates/hoh-agents",
    "crates/hoh-client",
    "crates/hoh-app",
];
const INVENTORY: &str = "tests/fixtures/terminal-width/ui-glyphs.json";
const ME: &str = "crates/hoh-client/tests/ui_glyph_inventory.rs";
/// The profiles the product ships from: dev (`debug_assertions` on) and release (off).
const PROFILES: &[&str] = &["dev", "release"];

// ---------------------------------------------------------------------------------------------------------------
// What ratatui draws by itself

/// An item of the table: the paths rustc prints for it, what it draws and the cited sources.
type Entry = (
    &'static [&'static [&'static str]],
    Draws,
    &'static [&'static str],
);

/// What a ratatui item draws without the code handing it the text.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Draws {
    /// No glyph of its own: it lays out, styles or writes the cells and text the code gives it.
    Nothing,
    /// The default `BorderType`'s set, for a bordered block.
    DefaultBorder,
    /// A `BorderType`: what the border-set rules select.
    BorderType,
    /// The module of the named border sets: the set named after it.
    NamedSets,
}

/// The ratatui items the product may use, by every path rustc prints for them in MIR (a path going on into one, as
/// `ratatui::widgets::Block::bordered` or `ratatui::layout::Constraint::Length`, is that item), with what each draws
/// by default and the files of the locked ratatui 0.30.2 sources that show it. An item missing here refuses the scan:
/// read its source and add it. `the_ratatui_table_cites_the_locked_sources` checks that each file is in the locked
/// package and that the compiled code of an item drawing nothing holds no non-ASCII constant;
/// `the_paths_of_one_ratatui_item_name_one_item` checks that the paths of an entry are one item.
const RATATUI: &[Entry] = &[
    (
        &[&["ratatui", "Frame"]],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/terminal/frame.rs"],
    ),
    // What `Terminal::draw` returns: the buffer and area of the frame just drawn.
    (
        &[&["ratatui", "CompletedFrame"]],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/terminal/frame.rs"],
    ),
    (
        &[&["ratatui", "Terminal"]],
        Draws::Nothing,
        &[
            "ratatui-core-0.1.2/src/terminal.rs",
            "ratatui-core-0.1.2/src/terminal/init.rs",
            "ratatui-core-0.1.2/src/terminal/render.rs",
            "ratatui-core-0.1.2/src/terminal/buffers.rs",
            "ratatui-core-0.1.2/src/terminal/cursor.rs",
        ],
    ),
    (
        &[
            &["ratatui", "backend", "CrosstermBackend"],
            &["ratatui", "prelude", "CrosstermBackend"],
        ],
        Draws::Nothing,
        &["ratatui-crossterm-0.1.2/src/lib.rs"],
    ),
    (
        &[
            &["ratatui", "buffer", "Buffer"],
            &["ratatui", "prelude", "Buffer"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/buffer/buffer.rs"],
    ),
    // The debug-only TestBackend frame hook (ADR-041 decision 71): the cells of a buffer, each
    // returning the symbol it was given (its non-ASCII text is in doc comments and tests only).
    (
        &[&["ratatui", "buffer", "Cell"]],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/buffer/cell.rs"],
    ),
    (
        &[&["ratatui", "buffer", "CellDiffOption"]],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/buffer/cell.rs"],
    ),
    // The same hook draws on a TestBackend: it stores the cells it is given into its buffer and
    // draws nothing of its own (non-ASCII text only in its tests).
    (
        &[&["ratatui", "backend", "TestBackend"]],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/backend/test.rs"],
    ),
    (
        &[&["ratatui", "buffer", "CellWidth"]],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/buffer/cell_width.rs"],
    ),
    // The crossterm crate ratatui re-exports: it writes what it is given.
    (
        &[&["ratatui", "crossterm"]],
        Draws::Nothing,
        &["ratatui-crossterm-0.1.2/src/lib.rs"],
    ),
    (
        &[
            &["ratatui", "layout", "Constraint"],
            &["ratatui", "prelude", "Constraint"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/layout/constraint.rs"],
    ),
    (
        &[
            &["ratatui", "layout", "Layout"],
            &["ratatui", "prelude", "Layout"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/layout/layout.rs"],
    ),
    (
        &[
            &["ratatui", "layout", "Rect"],
            &["ratatui", "prelude", "Rect"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/layout/rect.rs"],
    ),
    // The hit map's cell coordinate (tui/app/click.rs): two u16 fields; its Display writes them in ASCII.
    (
        &[
            &["ratatui", "layout", "Position"],
            &["ratatui", "prelude", "Position"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/layout/position.rs"],
    ),
    // `Modifier` and `Borders` are bitflags types: release MIR evaluates their constants to values, which rustc
    // prints with the bitflags internals' own path (`ratatui::style::_::InternalBitFlags`).
    (
        &[
            &["ratatui", "style", "Modifier"],
            &["ratatui", "prelude", "Modifier"],
            &["ratatui", "style", "_", "InternalBitFlags"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/style.rs"],
    ),
    (
        &[
            &["ratatui", "style", "Style"],
            &["ratatui", "prelude", "Style"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/style.rs"],
    ),
    // A style's foreground or background colour (ADR-041 decision 80): a cell attribute the backend writes as SGR,
    // never a symbol (its non-ASCII text is in its tests only).
    (
        &[
            &["ratatui", "style", "Color"],
            &["ratatui", "prelude", "Color"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/style/color.rs"],
    ),
    (
        &[
            &["ratatui", "text", "Line"],
            &["ratatui", "prelude", "Line"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/text/line.rs"],
    ),
    (
        &[
            &["ratatui", "text", "Span"],
            &["ratatui", "prelude", "Span"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/text/span.rs"],
    ),
    // A block draws its border set when bordered: the border-set rules select it. Its other drawing options need
    // items this table does not hold: `merge_borders` (refused by name) and a `Shadow` other than the default overlay,
    // which only restyles cells (ratatui-widgets-0.3.2/src/block/shadow.rs).
    (
        &[&["ratatui", "widgets", "Block"]],
        Draws::Nothing,
        &["ratatui-widgets-0.3.2/src/block.rs"],
    ),
    (
        &[&["ratatui", "widgets", "BorderType"]],
        Draws::BorderType,
        &["ratatui-widgets-0.3.2/src/borders.rs"],
    ),
    (
        &[
            &["ratatui", "widgets", "Borders"],
            &["ratatui_widgets", "borders", "_", "InternalBitFlags"],
        ],
        Draws::DefaultBorder,
        &["ratatui-widgets-0.3.2/src/borders.rs"],
    ),
    (
        &[&["ratatui", "widgets", "Clear"]],
        Draws::Nothing,
        &["ratatui-widgets-0.3.2/src/clear.rs"],
    ),
    (
        &[&["ratatui", "widgets", "Paragraph"]],
        Draws::Nothing,
        &[
            "ratatui-widgets-0.3.2/src/paragraph.rs",
            "ratatui-widgets-0.3.2/src/reflow.rs",
        ],
    ),
    (
        &[&["ratatui", "widgets", "Wrap"]],
        Draws::Nothing,
        &["ratatui-widgets-0.3.2/src/paragraph.rs"],
    ),
    (
        &[
            &["ratatui", "widgets", "Widget"],
            &["ratatui", "prelude", "Widget"],
        ],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/widgets/widget.rs"],
    ),
    (
        &[&["ratatui", "symbols", "border"]],
        Draws::NamedSets,
        &["ratatui-core-0.1.2/src/symbols/border.rs"],
    ),
];

/// The non-ASCII constants the compiled code of a cited file of an item drawing nothing holds without drawing them,
/// and why.
const NOT_DRAWN: &[(&str, &[&str], &str)] = &[(
    "ratatui-core-0.1.2/src/buffer/cell_width.rs",
    &["\u{FF9E}", "\u{FF9F}"],
    "the halfwidth sound marks cell_width compares a measured string's chars with; it writes no cell",
)];

/// The named sets of `symbols::border` (its `pub const NAME: Set`s; its single symbols are refused);
/// `the_ratatui_table_cites_the_locked_sources` checks the list against the compiled crate.
const NAMED_SETS: [&str; 18] = [
    "PLAIN",
    "ROUNDED",
    "DOUBLE",
    "THICK",
    "LIGHT_DOUBLE_DASHED",
    "HEAVY_DOUBLE_DASHED",
    "LIGHT_TRIPLE_DASHED",
    "HEAVY_TRIPLE_DASHED",
    "LIGHT_QUADRUPLE_DASHED",
    "HEAVY_QUADRUPLE_DASHED",
    "QUADRANT_OUTSIDE",
    "QUADRANT_INSIDE",
    "ONE_EIGHTH_WIDE",
    "ONE_EIGHTH_TALL",
    "PROPORTIONAL_WIDE",
    "PROPORTIONAL_TALL",
    "FULL",
    "EMPTY",
];

fn named_set(name: &str) -> Option<border::Set<'static>> {
    Some(match name {
        "PLAIN" => border::PLAIN,
        "ROUNDED" => border::ROUNDED,
        "DOUBLE" => border::DOUBLE,
        "THICK" => border::THICK,
        "LIGHT_DOUBLE_DASHED" => border::LIGHT_DOUBLE_DASHED,
        "HEAVY_DOUBLE_DASHED" => border::HEAVY_DOUBLE_DASHED,
        "LIGHT_TRIPLE_DASHED" => border::LIGHT_TRIPLE_DASHED,
        "HEAVY_TRIPLE_DASHED" => border::HEAVY_TRIPLE_DASHED,
        "LIGHT_QUADRUPLE_DASHED" => border::LIGHT_QUADRUPLE_DASHED,
        "HEAVY_QUADRUPLE_DASHED" => border::HEAVY_QUADRUPLE_DASHED,
        "QUADRANT_OUTSIDE" => border::QUADRANT_OUTSIDE,
        "QUADRANT_INSIDE" => border::QUADRANT_INSIDE,
        "ONE_EIGHTH_WIDE" => border::ONE_EIGHTH_WIDE,
        "ONE_EIGHTH_TALL" => border::ONE_EIGHTH_TALL,
        "PROPORTIONAL_WIDE" => border::PROPORTIONAL_WIDE,
        "PROPORTIONAL_TALL" => border::PROPORTIONAL_TALL,
        "FULL" => border::FULL,
        "EMPTY" => border::EMPTY,
        _ => return None,
    })
}

/// Every `BorderType`. The match has no wildcard: a variant a newer ratatui adds, or one it drops, fails to compile
/// here, so the list is the locked enum's.
fn every_border_type() -> Vec<BorderType> {
    let all = [
        BorderType::Plain,
        BorderType::Rounded,
        BorderType::Double,
        BorderType::Thick,
        BorderType::LightDoubleDashed,
        BorderType::HeavyDoubleDashed,
        BorderType::LightTripleDashed,
        BorderType::HeavyTripleDashed,
        BorderType::LightQuadrupleDashed,
        BorderType::HeavyQuadrupleDashed,
        BorderType::QuadrantInside,
        BorderType::QuadrantOutside,
    ];
    for b in all {
        match b {
            BorderType::Plain
            | BorderType::Rounded
            | BorderType::Double
            | BorderType::Thick
            | BorderType::LightDoubleDashed
            | BorderType::HeavyDoubleDashed
            | BorderType::LightTripleDashed
            | BorderType::HeavyTripleDashed
            | BorderType::LightQuadrupleDashed
            | BorderType::HeavyQuadrupleDashed
            | BorderType::QuadrantInside
            | BorderType::QuadrantOutside => {}
        }
    }
    all.to_vec()
}

fn border_type(variant: &str) -> Option<BorderType> {
    every_border_type()
        .into_iter()
        .find(|b| format!("{b:?}") == variant)
}

/// What the production code selects border sets with.
#[derive(Clone, Debug)]
enum Selection {
    Type(BorderType),
    EveryType,
    Named(String),
    EveryNamed,
}

impl Selection {
    fn sets(&self) -> Vec<(String, border::Set<'static>)> {
        match self {
            Selection::Type(b) => vec![(b.to_string(), b.to_border_set())],
            Selection::EveryType => every_border_type()
                .into_iter()
                .map(|b| (b.to_string(), b.to_border_set()))
                .collect(),
            Selection::Named(name) => named_set(name)
                .map(|s| (name.clone(), s))
                .into_iter()
                .collect(),
            Selection::EveryNamed => NAMED_SETS
                .iter()
                .filter_map(|n| Some(((*n).to_owned(), named_set(n)?)))
                .collect(),
        }
    }
}

/// External constant paths whose locked definitions carry no UI glyphs. Prefixes are component-wise, as in
/// RATATUI. A new external prefix is refused; a full locked scan also refuses every prefix no longer encountered.
const EXTERNAL_CONSTS: &[(&[&str], &str)] = &[
    (
        &["i32"],
        "primitive integer MIN/MAX boundaries; numeric, no text",
    ),
    (
        &["i64"],
        "primitive integer MIN/MAX boundaries; numeric, no text",
    ),
    (
        &["u8"],
        "primitive integer MIN/MAX boundaries; numeric, no text",
    ),
    (
        &["u16"],
        "primitive integer MIN/MAX boundaries; numeric, no text",
    ),
    (
        &["u32"],
        "primitive integer MIN/MAX boundaries; numeric, no text",
    ),
    (
        &["u64"],
        "primitive integer MIN/MAX boundaries; numeric, no text",
    ),
    (
        &["usize"],
        "primitive integer MIN/MAX boundaries; numeric, no text",
    ),
    (&["core", "f64"], "floating-point numeric limits; no text"),
    (&["core", "num"], "integer limits; no text"),
    (
        &["core", "cmp"],
        "ordering variants; no text (no_std spelling of std::cmp)",
    ),
    (
        &["core", "ops"],
        "range aggregates; their operands are read separately (no_std spelling of std::ops)",
    ),
    (
        &["core", "option"],
        "Option aggregates; their operands are read separately (no_std spelling of std::option)",
    ),
    (
        &["core", "result"],
        "Result aggregates; their operands are read separately (no_std spelling of std::result)",
    ),
    (
        &["httparse", "EMPTY_HEADER"],
        "HTTP parser's empty header sentinel; ASCII/empty bytes",
    ),
    (&["hyper", "StatusCode"], "HTTP status numbers; no text"),
    (&["hyper", "header"], "standard HTTP header names are ASCII"),
    (
        &["rusqlite", "MAIN_DB"],
        "the C string \"main\" (rusqlite 0.41.0 src/lib.rs:357); ASCII",
    ),
    (
        &["rusqlite", "OpenFlags"],
        "SQLite open-mode bit flags; no text",
    ),
    (
        &["rusqlite", "config", "DbConfig"],
        "SQLite configuration option numbers (rusqlite 0.41.0 src/config.rs); no text",
    ),
    (
        &["rusqlite", "StatementStatus"],
        "SQLite statement counter selectors; no text",
    ),
    (
        &["rusqlite", "trace", "TraceEventCodes"],
        "SQLite trace event bit flags (rusqlite 0.41.0 src/trace.rs; CR-047's debug-only getRun observer); no text",
    ),
    (
        &["rusqlite", "TransactionBehavior"],
        "SQLite transaction mode variants; no text",
    ),
    (
        &["rusqlite", "libsqlite3_sys"],
        "SQLite numeric result codes; no text",
    ),
    (
        &["rustix", "event"],
        "poll flags and timeout values; no text",
    ),
    (&["rustix", "fd"], "file descriptor constants; no text"),
    (
        &["rustix", "fs"],
        "filesystem flags, descriptors and mode variants; no text",
    ),
    (&["rustix", "io"], "numeric errno values; no text"),
    (
        &["rustix", "net"],
        "socket families, flags and timeout selectors; no text",
    ),
    (
        &["rustix", "pipe"],
        "pipe flag bits (PipeFlags::CLOEXEC is O_CLOEXEC); no text",
    ),
    (&["rustix", "process"], "signals and wait flags; no text"),
    (&["rustix", "time"], "clock identifier variants; no text"),
    (
        &["signal_hook", "consts"],
        "signal numbers and the forbidden-signal list; no text",
    ),
    (&["std", "cmp"], "ordering variants; no text"),
    (
        &["std", "env", "consts"],
        "host OS and architecture names are ASCII",
    ),
    (
        &["std", "io"],
        "error kind and seek position variants; no text",
    ),
    (&["std", "marker"], "PhantomData has no stored value"),
    (
        &["std", "mem", "SizedTypeProperties"],
        "compiler layout SIZE and ALIGN constants; numeric, no text",
    ),
    (
        &["std", "ops"],
        "range aggregates; their operands are read separately",
    ),
    (
        &["std", "option"],
        "Option aggregates; their operands are read separately",
    ),
    (&["std", "path"], "zero-sized StripPrefixError; no text"),
    (
        &["std", "result"],
        "Result aggregates; their operands are read separately",
    ),
    (
        &["std", "sync", "atomic"],
        "atomic ordering variants; no text",
    ),
    (
        &["std", "task"],
        "Poll aggregates; their operands are read separately",
    ),
    (&["std", "time"], "durations and timestamps; no text"),
];

/// The product's computed-char/conversion/range/case-mapping sites, by package and MIR body, with reasons.
/// Generic From/TryFrom bodies are conservatively included because their Self may be instantiated with char.
/// Every site must be listed, and an entry no site matches is stale. One body entry can describe multiple sites.
const COMPUTED_CHARS: &[(&str, &str, &str)] = &[
    (
        "hoh-core",
        "integer::<impl at crates/hoh-core/src/integer.rs:11:1: 11:49>::visit_u64",
        "integer.rs:19: conservatively registered generic TryFrom<u64>; deserializes numeric schema members, no drawn text",
    ),
    (
        "hoh-core",
        "persistence::join::join",
        "join.rs:144: lowercases the ASCII classification Debug name for event JSON",
    ),
    (
        "hoh-core",
        "persistence::closing::reconcile_in::{closure#12}",
        "closing.rs:644: lowercases the ASCII classification Debug name for event JSON",
    ),
    (
        "hoh-core",
        "persistence::questions::choose",
        "questions.rs:659: normalizes the runtime reply for choice matching; no generated UI text",
    ),
    (
        "hoh-core",
        "persistence::questions::choose::{closure#1}",
        "questions.rs:663: two sites normalize the runtime choice ID and label for reply matching; no generated UI text",
    ),
    (
        "hoh-core",
        "persistence::pages::b64url_encode",
        "pages.rs:268-274: the base64url alphabet bytes (B64URL) of a page cursor, cast to char: ASCII only",
    ),
    (
        "hoh-core",
        "verification::acceptance::normalise",
        "acceptance.rs:320: normalizes runtime acceptance names for matching; no generated UI text",
    ),
    (
        "hoh-client",
        "tui::corpus::slot::{closure#0}",
        "debug builds only (`NOT_IN_RELEASE`; corpus.rs slot): the code points of a corpus item in a test's file; every one is drawn from the \
         measured table and judged by that test",
    ),
    (
        "hoh-client",
        "client::encode::{closure#0}",
        "the unreserved ASCII bytes of a percent-encoded path segment or query value (client.rs encode): ASCII only",
    ),
    (
        "hoh-client",
        "tui::input::csi_u",
        "the key a terminal reports in a CSI u sequence (tui/input.rs csi_u): what the user types, drawn as the user's \
         own text",
    ),
    (
        "hoh-client",
        "tui::input::single",
        "Ctrl with a letter or 4 to 7, and the printable ASCII bytes 0x20..=0x7e (tui/input.rs single): ASCII only",
    ),
    (
        "hoh-width",
        "check",
        "the code points of the width table's ranges, checked to be scalar values (width.rs check): none is drawn",
    ),
    (
        "hoh-width",
        "expand",
        "the code points of the width table's ranges, as the keys of their measured widths (width.rs expand): none \
         is drawn",
    ),
    (
        "hoh-width",
        "classify::decode::{closure#0}",
        "reversible scalar-token decoding of recorded terminal cell/pane snapshots (width/classify.rs decode): \
         classifier verification only, not generated UI text; none is drawn",
    ),
    (
        "hoh-width",
        "classify::text::{closure#0}",
        "reconstructing the measured corpus item from its scalar code points for snapshot verification \
         (width/classify.rs text): classifier verification only, not generated UI text; none is drawn",
    ),
    (
        "hoh-width",
        "observed::<impl at crates/hoh-width/src/observed.rs:263:1: 263:23>::push_unicode",
        "JSON \\uXXXX decoding while rejecting a duplicate key (width/observed.rs push_unicode): the key bytes \
         are compared, not drawn",
    ),
    (
        "hoh-width",
        "observed::<impl at crates/hoh-width/src/observed.rs:783:1: 783:15>::from_measurements_json::{closure#1}",
        "the checked scalar values of a measured table's sequence keys (width/observed.rs): runtime input from \
         the canonical table, not generated UI text; none is drawn by the loader",
    ),
];

// ---------------------------------------------------------------------------------------------------------------
// The toolchain

/// The cargo the test runs under and the rustc beside it, which every build of the scan is given.
#[derive(Clone, Debug)]
struct Toolchain {
    cargo: PathBuf,
    rustc: PathBuf,
}

fn toolchain() -> Result<Toolchain, String> {
    let cargo = PathBuf::from(
        std::env::var_os("CARGO").ok_or("CARGO is not set: the inventory runs under cargo test")?,
    );
    let rustc = cargo.with_file_name("rustc");
    Ok(Toolchain { cargo, rustc })
}

/// The toolchain `rust-toolchain.toml` pins (`channel = "X"`).
fn pinned_channel(repo: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(repo.join("rust-toolchain.toml"))
        .map_err(|e| format!("rust-toolchain.toml: {e}"))?;
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("channel"))
        .filter_map(|r| r.trim().strip_prefix('='))
        .map(|v| v.trim().trim_matches('"').to_owned())
        .next()
        .ok_or_else(|| "rust-toolchain.toml: no channel".to_owned())
}

/// Refuses unless `rustc -vV` (given as text) is the pinned release, and, when the environment description is there,
/// the version it recorded: the MIR text format is unstable, so the scan reads it only from the toolchain it was
/// written for.
fn check_toolchain(vv: &str, pin: &str, environment: Option<&str>) -> Result<(), String> {
    let release = vv
        .lines()
        .find_map(|l| l.strip_prefix("release: "))
        .ok_or_else(|| format!("rustc -vV: no release line: {vv:?}"))?;
    if release != pin {
        return Err(format!(
            "rustc {release} is not the pinned toolchain {pin} (rust-toolchain.toml): the MIR the inventory reads is \
             that toolchain's format"
        ));
    }
    if let Some(env) = environment {
        let parsed: serde_json::Value =
            serde_json::from_str(env).map_err(|e| format!("environment.json: {e}"))?;
        let recorded = parsed["probes"]["rustc"]["text"].as_str().unwrap_or("");
        let first = vv.lines().next().unwrap_or("");
        if recorded != first {
            return Err(format!(
                "rustc -vV says {first:?}, the environment description recorded {recorded:?}: refresh it or use \
                 the pinned toolchain"
            ));
        }
    }
    Ok(())
}

/// `rustc -vV` of the given rustc, checked against the pin of this repository.
fn verify(rustc: &Path) -> Result<(), String> {
    let out = Command::new(rustc)
        .arg("-vV")
        .output()
        .map_err(|e| format!("{}: {e}", rustc.display()))?;
    if !out.status.success() {
        return Err(format!("{} -vV failed ({})", rustc.display(), out.status));
    }
    let repo = repository();
    let environment = std::fs::read_to_string(repo.join(".hoh-dev/environment.json")).ok();
    check_toolchain(
        &String::from_utf8_lossy(&out.stdout),
        &pinned_channel(&repo)?,
        environment.as_deref(),
    )
}

// ---------------------------------------------------------------------------------------------------------------
// The workspace

/// `path` with `.` and `..` resolved lexically.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn parent(path: &Path) -> PathBuf {
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// `path` relative to the workspace root, for messages.
fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// A production target of a member: its package, crate name and the `cargo rustc` selection of it.
#[derive(Clone, Debug)]
struct Target {
    package: String,
    krate: String,
    select: Vec<String>,
}

#[derive(Debug)]
struct Workspace {
    root: PathBuf,
    /// The member directories, relative to the root.
    members: Vec<String>,
    targets: Vec<Target>,
    /// The crate names of the ratatui crates in the graph (every package named `ratatui*`).
    family: BTreeSet<String>,
    /// Every crate name in the resolved graph, plus dependency aliases and the implicit standard crates.
    crates: BTreeSet<String>,
    /// The names a member's code can give a ratatui crate in an `extern crate`: the crate names and the names a
    /// manifest renames a ratatui dependency to.
    externs: BTreeSet<String>,
    /// The packages from a path (members and path dependencies), by name.
    path_packages: BTreeSet<String>,
    /// The dependencies met that `MEASURING_DEPENDENCIES` lists.
    measuring: BTreeSet<String>,
}

fn names_of_standard_crates() -> BTreeSet<String> {
    ["std", "core", "alloc"]
        .map(str::to_owned)
        .into_iter()
        .collect()
}

/// `cargo metadata` of the workspace at `root` with the resolve of every feature, run with the given cargo.
fn cargo_metadata(root: &Path, tc: &Toolchain, locked: bool) -> Result<serde_json::Value, String> {
    let mut command = Command::new(&tc.cargo);
    command
        .args([
            "metadata",
            "--format-version",
            "1",
            "--offline",
            "--all-features",
        ])
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .env("RUSTC", &tc.rustc);
    if locked {
        command.arg("--locked");
    }
    let out = command
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata of {} failed ({}): {}",
            root.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: not JSON: {e}"))
}

/// The members of the workspace at `root`, their production targets and the ratatui crates, as cargo has them; and
/// the dependency check: a normal or build dependency that is no member and reaches a ratatui crate at any depth
/// refuses the scan, since such a crate draws glyphs from its own code, which product MIR does not show, and could
/// re-export ratatui items under its own paths.
fn workspace(root: &Path, tc: &Toolchain, locked: bool) -> Result<Workspace, String> {
    let meta = cargo_metadata(root, tc, locked)?;
    let shape = |what: &str| format!("cargo metadata: an unexpected shape ({what})");
    let ws_root = normal(Path::new(
        meta["workspace_root"]
            .as_str()
            .ok_or_else(|| shape("workspace_root"))?,
    ));
    let packages = meta["packages"]
        .as_array()
        .ok_or_else(|| shape("packages"))?;
    let mut names: BTreeMap<&str, &str> = BTreeMap::new();
    let mut family = BTreeSet::new();
    let mut crates = names_of_standard_crates();
    let mut path_packages = BTreeSet::new();
    for p in packages {
        let id = p["id"].as_str().ok_or_else(|| shape("a package id"))?;
        let name = p["name"].as_str().ok_or_else(|| shape("a package name"))?;
        names.insert(id, name);
        for t in p["targets"].as_array().ok_or_else(|| shape("targets"))? {
            if let Some(n) = t["name"].as_str() {
                crates.insert(n.replace('-', "_"));
            }
        }
        for d in p["dependencies"]
            .as_array()
            .ok_or_else(|| shape("dependencies"))?
        {
            if let Some(n) = d["rename"].as_str() {
                crates.insert(n.replace('-', "_"));
            }
        }
        if p["source"].is_null() {
            path_packages.insert(name.to_owned());
        }
        if name.starts_with("ratatui") {
            for t in p["targets"].as_array().ok_or_else(|| shape("targets"))? {
                if let Some(n) = t["name"].as_str() {
                    family.insert(n.replace('-', "_"));
                }
            }
        }
    }
    // The normal and build dependencies of each package, by id.
    let mut deps: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for n in meta["resolve"]["nodes"]
        .as_array()
        .ok_or_else(|| shape("resolve nodes"))?
    {
        let id = n["id"].as_str().ok_or_else(|| shape("a node id"))?;
        let mut of = Vec::new();
        for d in n["deps"].as_array().ok_or_else(|| shape("node deps"))? {
            let pkg = d["pkg"].as_str().ok_or_else(|| shape("a dependency id"))?;
            let kinds = d["dep_kinds"]
                .as_array()
                .ok_or_else(|| shape("dependency kinds"))?;
            if kinds.iter().any(|k| k["kind"].as_str() != Some("dev")) {
                of.push(pkg);
            }
        }
        deps.insert(id, of);
    }
    let name = |id: &str| {
        names
            .get(id)
            .copied()
            .ok_or_else(|| shape("a node without its package"))
    };
    let reached = |from: &str| -> Result<Vec<&str>, String> {
        let mut seen = BTreeSet::from([from]);
        let mut todo = vec![from];
        let mut out = Vec::new();
        while let Some(p) = todo.pop() {
            for &next in deps.get(p).into_iter().flatten() {
                if seen.insert(next) {
                    out.push(name(next)?);
                    todo.push(next);
                }
            }
        }
        Ok(out)
    };
    let ids: Vec<&str> = meta["workspace_members"]
        .as_array()
        .ok_or_else(|| shape("workspace_members"))?
        .iter()
        .map(|i| i.as_str().ok_or_else(|| shape("a member id")))
        .collect::<Result<_, _>>()?;
    if ids.is_empty() {
        return Err("cargo metadata: no workspace members".to_owned());
    }
    let member_names: BTreeSet<&str> = ids.iter().map(|i| name(i)).collect::<Result<_, _>>()?;
    let (mut members, mut targets) = (Vec::new(), Vec::new());
    let mut measuring = BTreeSet::new();
    let externs = family.clone();
    for id in &ids {
        let member = name(id)?;
        // The oracle is a workspace member so its isolation check can build it.
        // It is not product UI. `hoh-width` is the width crate and is scanned (W8).
        if member == "hoh-width-oracle" {
            continue;
        }
        for &dep in deps.get(id).into_iter().flatten() {
            let dep_name = name(dep)?;
            if member_names.contains(dep_name) || dep_name.starts_with("ratatui") {
                continue;
            }
            let below = reached(dep)?;
            if let Some(r) = below.iter().find(|n| n.starts_with("ratatui")) {
                return Err(format!(
                    "{member}: depends on {dep_name}, which depends on {r}: the inventory reads ratatui through the \
                     product's own MIR only"
                ));
            }
            if let Some(r) = below.iter().find(|n| DRAW_PACKAGES.contains(n)) {
                if !MEASURING_DEPENDENCIES.iter().any(|(n, _)| *n == dep_name) {
                    return Err(format!(
                        "{member}: depends on {dep_name}, which depends on {r}: the draw-path guard reads widths \
                         through the product's own MIR only (MEASURING_DEPENDENCIES)"
                    ));
                }
                measuring.insert(dep_name.to_owned());
            }
        }
        let p = packages
            .iter()
            .find(|p| p["id"].as_str() == Some(id))
            .ok_or_else(|| shape("a member without its package"))?;
        let manifest = normal(Path::new(
            p["manifest_path"]
                .as_str()
                .ok_or_else(|| shape("a manifest path"))?,
        ));
        members.push(rel(&ws_root, &parent(&manifest)));
        for d in p["dependencies"]
            .as_array()
            .ok_or_else(|| shape("dependencies"))?
        {
            if d["name"]
                .as_str()
                .is_some_and(|n| n.starts_with("ratatui") || DRAW_PACKAGES.contains(&n))
                && let Some(alias) = d["rename"].as_str()
            {
                return Err(format!(
                    "{member}: a dependency rename of {} as {alias}: ratatui-family packages and the crates that draw \
                     or measure must keep their Cargo name",
                    d["name"].as_str().unwrap_or_default()
                ));
            }
            if d["name"].as_str() == Some("hoh-width")
                && let Some(alias) = d["rename"].as_str()
            {
                return Err(format!(
                    "{member}: rule=D1 item=rename alias={alias}: a dependency on package hoh-width must keep its Cargo name"
                ));
            }
        }
        let mut any = false;
        for t in p["targets"].as_array().ok_or_else(|| shape("targets"))? {
            let tname = t["name"].as_str().ok_or_else(|| shape("a target name"))?;
            let kinds = t["kind"]
                .as_array()
                .filter(|k| !k.is_empty())
                .ok_or_else(|| shape("a target kind"))?;
            let mut select = None;
            for k in kinds {
                let this = match k.as_str().ok_or_else(|| shape("a target kind"))? {
                    "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" => {
                        Some(vec!["--lib".to_owned()])
                    }
                    "bin" => Some(vec!["--bin".to_owned(), tname.to_owned()]),
                    "test" | "bench" | "example" | "custom-build" => None,
                    other => {
                        return Err(format!(
                            "cargo metadata: {member}: a target kind the inventory does not know: {other}"
                        ));
                    }
                };
                if select.is_some() && select != Some(this.clone()) {
                    return Err(shape("a target of production and other kinds"));
                }
                select = Some(this);
            }
            if let Some(Some(select)) = select {
                any = true;
                targets.push(Target {
                    package: member.to_owned(),
                    krate: tname.replace('-', "_"),
                    select,
                });
            }
        }
        if !any {
            return Err(format!("{member}: no lib, bin or proc-macro target"));
        }
    }
    Ok(Workspace {
        root: ws_root,
        members,
        targets,
        family,
        crates,
        externs,
        path_packages,
        measuring,
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Asking rustc

/// How a scan builds: the profiles, its own target directory, whether the lock file is binding, the crates the
/// unstable printing options are enabled for (`RUSTC_BOOTSTRAP`, one value for every build sharing the target
/// directory, so cargo does not rebuild dependencies between them), and the computed-char sites it accepts.
struct Options {
    profiles: &'static [&'static str],
    target_dir: PathBuf,
    locked: bool,
    bootstrap: Option<String>,
    rustc: Option<PathBuf>,
    computed: &'static [(&'static str, &'static str, &'static str)],
    /// Whether the path packages are cleaned first: cargo hashes a path package by its path relative to the
    /// workspace root, so two workspaces sharing a target directory share the artifacts of a same-named member.
    clean: bool,
    /// Whether the HIR trees are read. Only what is taken from the MIR alone may go without them (`production_edges_of`).
    hir: bool,
}

/// What stands between cargo and the pinned rustc for the workspace's own crates: the rustc command that has the mark
/// `HOH_SCAN_MARK` in it is written down (arguments, environment, directory) and not run; every other one is run in the
/// wrapper's place, so its status, its input and its signals are its own. The arguments and the environment are the bytes
/// the kernel holds: Python adds a variable of its own (`LC_CTYPE`) to what it shows as the environment, and a shell
/// leaves out the variables whose names are no shell names (`cargo::rustc-env=UI-CAPTION=..`). What goes wrong is named by
/// its kind alone: a message of Python's could hold a value.
///
/// It writes only in the scan's own directory, which no one else can enter (`scan`). A run that is killed may leave that
/// directory, with the values of an environment in it; no later scan reads or removes it.
const ASK: &str = r#"#!/usr/bin/python3 -IB
import os, signal, sys


def kernel(what):
    with open("/proc/self/" + what, "rb") as f:
        text = f.read()
    return text[:-1].split(b"\0") if text else []


def ended(entries):
    return b"".join(entry + b"\0" for entry in entries)


try:
    # The interpreter, its options and this file come first.
    args = kernel("cmdline")[3:]
    given = kernel("environ")
    env = dict(entry.split(b"=", 1) for entry in given)
    if len(env) != len(given):
        raise ValueError
    mark, asked = env.get(b"HOH_SCAN_MARK"), env.get(b"HOH_SCAN_ASKED")
    if mark and asked and mark in args:
        os.umask(0o077)
        for ending, text in (
            (b".env", ended(given)),
            (b".args", ended(args)),
            (b".dir", os.getcwdb() + b"\n"),
        ):
            with open(asked + ending, "wb") as f:
                f.write(text)
    else:
        # Python ignores these two whatever it was started with, and what it runs would too. cargo starts a command with
        # SIGPIPE at its default; a SIGXFSZ that was ignored before is not known here, and is at its default from here on.
        signal.signal(signal.SIGPIPE, signal.SIG_DFL)
        signal.signal(signal.SIGXFSZ, signal.SIG_DFL)
        os.execvpe(args[0], args, env)
except BaseException as e:
    sys.exit("the wrapper of the scan: " + type(e).__name__)
"#;

/// The variables rustc does not get back when the scan runs it: the scan's own two, and cargo's job server, whose pipes
/// ended with cargo. Code that reads one is refused (`env_as_cargo_gave`).
const TAKEN_OUT: &[&str] = &["HOH_SCAN_MARK", "HOH_SCAN_ASKED", "CARGO_MAKEFLAGS"];

/// The files of one unit of a scan (a target in a profile): what the wrapper writes down, and what rustc writes. They are
/// named by the target's number in the list of targets, in a directory of the profile's: names joined together can be
/// one name for two targets (package `a` with the binary `b---lib`, package `a---bin-b` with a library).
struct Files {
    /// What the wrapper puts its endings after.
    asked: PathBuf,
    env: PathBuf,
    args: PathBuf,
    dir: PathBuf,
    mir: PathBuf,
    dep_info: PathBuf,
    hir_stderr: PathBuf,
}

impl Files {
    fn of(out: &Path, profile: &str, number: usize) -> Files {
        let asked = out.join(profile).join(number.to_string());
        let ending = |e: &str| PathBuf::from(format!("{}.{e}", asked.display()));
        Files {
            env: ending("env"),
            args: ending("args"),
            dir: ending("dir"),
            mir: ending("mir"),
            dep_info: ending("d"),
            hir_stderr: ending("hir-stderr"),
            asked,
        }
    }

    fn all(&self) -> [&PathBuf; 7] {
        [
            &self.asked,
            &self.env,
            &self.args,
            &self.dir,
            &self.mir,
            &self.dep_info,
            &self.hir_stderr,
        ]
    }
}

/// No two files of a scan have one path: its units run beside each other, and one would read what another wrote.
fn apart<'a>(units: impl Iterator<Item = &'a Files>) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for path in units.flat_map(Files::all) {
        if !seen.insert(path) {
            return Err(format!(
                "two files of the scan have one path: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Writes [`ASK`] beside the target directory: cargo counts the path into what it builds of the workspace's crates, so
/// it is the same for every scan, and has a digest of the text in it: what another wrapper had built is not used. Written
/// in `dir`, the caller's own, and moved there whole.
fn write_ask(opts: &Options, dir: &Path) -> Result<PathBuf, String> {
    use std::hash::Hasher as _;
    use std::os::unix::fs::PermissionsExt as _;
    let mut digest = std::hash::DefaultHasher::new();
    digest.write(ASK.as_bytes());
    let ask = PathBuf::from(format!(
        "{}-ask-{:016x}",
        opts.target_dir.display(),
        digest.finish()
    ));
    if std::fs::read(&ask).is_ok_and(|there| there == ASK.as_bytes()) {
        return Ok(ask);
    }
    let fresh = dir.join("ask");
    std::fs::write(&fresh, ASK)
        .and_then(|()| {
            std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755))?;
            std::fs::rename(&fresh, &ask)
        })
        .map_err(|e| format!("{}: {e}", ask.display()))?;
    Ok(ask)
}

/// The rustc command cargo has for one target in one profile, its dependencies built.
struct Asked {
    args: Vec<OsString>,
    /// Where cargo put the scan's own argument, the mark.
    mark: usize,
    /// All that cargo gave, `TAKEN_OUT` too.
    env: Vec<(OsString, OsString)>,
    dir: PathBuf,
}

/// Has cargo build what a target needs and say how it would run rustc for the target itself (`cargo rustc`). It holds its
/// lock on the profile's directory only that long, and does not pass on the gigabytes of a HIR tree; the scan runs the
/// command (`Asked::rustc`). The lints are capped there: they decide nothing about the code.
fn ask(
    ws: &Workspace,
    tc: &Toolchain,
    opts: &Options,
    bootstrap: &str,
    t: &Target,
    profile: &str,
    files: &Files,
) -> Result<Asked, String> {
    // This scan's own (see `scan`), so cargo never takes the target for fresh.
    let mark = format!("--cfg=hoh_scan=\"{}\"", files.asked.display());
    let wrapper = json(
        &write_ask(opts, &parent(&files.asked))?
            .display()
            .to_string(),
    );
    let mut c = Command::new(&tc.cargo);
    c.current_dir(&ws.root)
        .args(["rustc", "--quiet", "--offline", "--manifest-path"])
        .arg(ws.root.join("Cargo.toml"))
        .args(["-p", &t.package])
        .args(&t.select)
        .args(["--profile", profile, "--target-dir"])
        .arg(&opts.target_dir)
        .args(["--config", "build.rustc-wrapper=\"\""])
        .arg("--config")
        .arg(format!("build.rustc-workspace-wrapper={wrapper}"));
    if opts.locked {
        c.arg("--locked");
    }
    c.args(["--", &mark])
        .env("HOH_SCAN_MARK", &mark)
        .env("HOH_SCAN_ASKED", &files.asked)
        .env("RUSTC", &tc.rustc)
        .env("RUSTC_BOOTSTRAP", bootstrap)
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER");
    let what = format!(
        "cargo rustc -p {} {} ({profile})",
        t.package,
        t.select.join(" ")
    );
    run(c, &what)?;
    // The environment's values are this user's alone, and no longer on the disk than it takes to read them.
    let read = |file: &Path| {
        let there = std::fs::read(file);
        let _ = std::fs::remove_file(file);
        there.map_err(|e| format!("{what}: cargo asked for no rustc: {e}"))
    };
    let list = |bytes: Vec<u8>| -> Vec<Vec<u8>> {
        let whole = bytes.strip_suffix(b"\0").unwrap_or(&bytes);
        whole.split(|b| *b == 0).map(<[u8]>::to_vec).collect()
    };
    // cargo reads rustc's messages as JSON; a refusal of the scan holds them as rustc writes them for people.
    let args: Vec<OsString> = list(read(&files.args)?)
        .into_iter()
        .filter(|a| !a.starts_with(b"--error-format=") && !a.starts_with(b"--json="))
        .map(OsString::from_vec)
        .collect();
    if args.first() != Some(&tc.rustc.clone().into_os_string()) {
        return Err(format!("{what}: not the pinned rustc: {:?}", args.first()));
    }
    let at = args
        .iter()
        .position(|a| *a == *mark)
        .ok_or_else(|| format!("{what}: a rustc command without the scan's mark"))?;
    let mut env = Vec::new();
    for entry in list(read(&files.env)?) {
        let eq = entry
            .iter()
            .position(|b| *b == b'=')
            .ok_or_else(|| format!("{what}: an environment entry without a value"))?;
        let value = OsString::from_vec(entry[eq + 1..].to_vec());
        env.push((OsString::from_vec(entry[..eq].to_vec()), value));
    }
    let cwd = read(&files.dir)?;
    Ok(Asked {
        args,
        mark: at,
        env,
        dir: PathBuf::from(OsStr::from_bytes(cwd.strip_suffix(b"\n").unwrap_or(&cwd))),
    })
}

impl Asked {
    /// The command with the scan's arguments where cargo put the mark. It runs without cargo's lock: cargo counted the mark
    /// into the names of the files it writes, so none of them is one that cargo or another rustc reads.
    fn rustc(&self, scan_args: &[String]) -> Command {
        let mut c = Command::new(&self.args[0]);
        c.args(&self.args[1..self.mark])
            .arg("--cap-lints=allow")
            .args(scan_args)
            .args(&self.args[self.mark + 1..])
            .env_clear()
            .envs(
                self.env
                    .iter()
                    .filter(|(name, _)| TAKEN_OUT.iter().all(|out| name != out))
                    .map(|(name, value)| (name, value)),
            )
            .current_dir(&self.dir);
        c
    }

    /// Whether every variable the code read at compile time was as cargo gave it. rustc names each in the dep-info
    /// (`# env-dep:NAME=VALUE`, `# env-dep:NAME` for one that is not set; a backslash, a line feed and a carriage return
    /// are written `\\`, `\n` and `\r`). A variable that a macro's own process reads is not among them. The refusal names
    /// the variable and shows no value.
    ///
    /// The dep-info counts only when it is this unit's and not cut off: it has the rule of the unit's MIR file, whose first
    /// source is the root (`OUTPUT: ROOT MODULE ..`, a space in a source written `\ `), and the root's checksum. rustc
    /// writes the rules, then the variables, then one checksum for each source (`# checksum:HASH file_len:N SOURCE`), so
    /// a file cut off before the root's could lack a variable, and one cut off after it lacks no more than checksums. A line
    /// taken out of the middle is not noticed.
    fn env_as_cargo_gave(&self, files: &Files, what: &str) -> Result<(), String> {
        let escaped = |text: &OsStr| -> Vec<u8> {
            let mut out = Vec::new();
            for b in text.as_bytes() {
                match b {
                    b'\\' => out.extend(b"\\\\"),
                    b'\n' => out.extend(b"\\n"),
                    b'\r' => out.extend(b"\\r"),
                    other => out.push(*other),
                }
            }
            out
        };
        let given: BTreeMap<Vec<u8>, Vec<u8>> = self
            .env
            .iter()
            .map(|(name, value)| (escaped(name), escaped(value)))
            .collect();
        let text = std::fs::read(&files.dep_info)
            .map_err(|e| format!("{}: {e}", files.dep_info.display()))?;
        let lines = || text.split(|b| *b == b'\n');
        let output = [files.mir.as_os_str().as_bytes(), b": "].concat();
        let sources = lines().find_map(|line| line.strip_prefix(&output[..]));
        let root = self.args[1..].iter().find_map(|arg| {
            let source = arg.to_str()?.replace(' ', "\\ ").into_bytes();
            let rest = sources?.strip_prefix(&source[..])?;
            (!source.is_empty() && (rest.is_empty() || rest[0] == b' ')).then_some(source)
        });
        let Some(root) = root else {
            return Err(format!(
                "{what}: the dep-info has no rule for this target's output and root source file"
            ));
        };
        let whole = lines().any(|line| {
            line.starts_with(b"# checksum:") && line.splitn(4, |b| *b == b' ').nth(3) == Some(&root)
        });
        if !whole {
            return Err(format!(
                "{what}: the dep-info is cut off before the root source file's checksum"
            ));
        }
        for line in lines() {
            let Some(read) = line.strip_prefix(b"# env-dep:") else {
                continue;
            };
            let mut parts = read.splitn(2, |b| *b == b'=');
            let (name, value) = (parts.next().unwrap_or_default(), parts.next());
            let shown = String::from_utf8_lossy(name);
            if TAKEN_OUT.iter().any(|out| name == out.as_bytes()) {
                return Err(format!(
                    "{what}: the code reads {shown} at compile time, which the scan's rustc does not get as cargo's does"
                ));
            }
            if given.get(name).map(Vec::as_slice) != value {
                let or = if value.is_some() {
                    ", or a name with `=` in it: the record is ambiguous"
                } else {
                    ""
                };
                return Err(format!(
                    "{what}: the code read another value of {shown} at compile time than cargo gave{or}"
                ));
            }
        }
        Ok(())
    }
}

/// One of as many places as there are processors: what a scan runs of rustc, with the reading of what it prints, takes one,
/// so scans beside each other do not start all of it at once.
struct Place;

static TAKEN: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static FREED: std::sync::Condvar = std::sync::Condvar::new();

fn place() -> Place {
    let places = std::thread::available_parallelism().map_or(1, usize::from);
    let poisoned = std::sync::PoisonError::into_inner;
    let mut taken = TAKEN.lock().unwrap_or_else(poisoned);
    while *taken >= places {
        taken = FREED.wait(taken).unwrap_or_else(poisoned);
    }
    *taken += 1;
    Place
}

impl Drop for Place {
    fn drop(&mut self) {
        *TAKEN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) -= 1;
        FREED.notify_one();
    }
}

fn run(mut c: Command, what: &str) -> Result<(), String> {
    let out = c.output().map_err(|e| format!("{what}: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = stderr.lines().rev().take(40).collect();
        return Err(format!(
            "{what} failed ({}):\n{}",
            out.status,
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Reading MIR: tokens

/// A token of a MIR line. Strings, byte strings and chars are decoded from the Debug escapes rustc prints them with.
#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Colons,
    Lt,
    Gt,
    Arrow,
    Text(String),
    Bytes(Vec<u8>),
    Life,
    Num(String),
    P(char),
}

/// The values of a quoted literal starting after its opening quote, and the index after its closing one.
fn quoted(c: &[char], mut i: usize, end: char) -> Result<(Vec<u32>, usize), String> {
    let mut out = Vec::new();
    loop {
        let ch = *c.get(i).ok_or("an unterminated literal")?;
        i += 1;
        if ch == end {
            return Ok((out, i));
        }
        if ch != '\\' {
            out.push(u32::from(ch));
            continue;
        }
        let e = *c.get(i).ok_or("an unterminated escape")?;
        i += 1;
        out.push(match e {
            'n' => 10,
            'r' => 13,
            't' => 9,
            '0' => 0,
            '\\' => 92,
            '"' => 34,
            '\'' => 39,
            'x' => {
                let h: String = c
                    .get(i..i + 2)
                    .ok_or("a short \\x escape")?
                    .iter()
                    .collect();
                i += 2;
                u32::from_str_radix(&h, 16).map_err(|_| format!("a \\x escape {h:?}"))?
            }
            'u' => {
                if c.get(i) != Some(&'{') {
                    return Err("a \\u escape without braces".to_owned());
                }
                let close = c[i..]
                    .iter()
                    .position(|x| *x == '}')
                    .ok_or("an unterminated \\u escape")?;
                let h: String = c[i + 1..i + close].iter().collect();
                i += close + 1;
                u32::from_str_radix(&h, 16).map_err(|_| format!("a \\u escape {h:?}"))?
            }
            other => return Err(format!("an escape the scan does not know: \\{other}")),
        });
    }
}

fn text(v: &[u32]) -> Result<String, String> {
    v.iter()
        .map(|u| char::from_u32(*u).ok_or_else(|| format!("no char {u:#x}")))
        .collect()
}

fn bytes(v: &[u32]) -> Result<Vec<u8>, String> {
    v.iter()
        .map(|u| u8::try_from(*u).map_err(|_| format!("a byte string unit {u:#x}")))
        .collect()
}

fn lex(line: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let word = |x: &char| x.is_alphanumeric() || *x == '_';
    while let Some(&ch) = c.get(i) {
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '"' {
            let (v, n) = quoted(&c, i + 1, '"')?;
            out.push(Tok::Text(text(&v)?));
            i = n;
        } else if ch == '\'' {
            if c.get(i + 1) == Some(&'\\') || c.get(i + 2) == Some(&'\'') {
                let (v, n) = quoted(&c, i + 1, '\'')?;
                if v.len() != 1 {
                    return Err(format!("a char constant of {} chars", v.len()));
                }
                out.push(Tok::Text(text(&v)?));
                i = n;
            } else {
                let mut j = i + 1;
                while c.get(j).is_some_and(word) {
                    j += 1;
                }
                if j == i + 1 {
                    return Err("a quote that is no char and no lifetime".to_owned());
                }
                out.push(Tok::Life);
                i = j;
            }
        } else if ch.is_alphabetic() || ch == '_' {
            let mut j = i;
            while c.get(j).is_some_and(word) {
                j += 1;
            }
            let w: String = c[i..j].iter().collect();
            match (w.as_str(), c.get(j)) {
                ("b", Some('"')) => {
                    let (v, n) = quoted(&c, j + 1, '"')?;
                    out.push(Tok::Bytes(bytes(&v)?));
                    i = n;
                }
                ("b", Some('\'')) => {
                    let (v, n) = quoted(&c, j + 1, '\'')?;
                    out.push(Tok::Bytes(bytes(&v)?));
                    i = n;
                }
                ("c", Some('"')) => {
                    let (v, n) = quoted(&c, j + 1, '"')?;
                    out.push(Tok::Text(text(&v)?));
                    i = n;
                }
                _ => {
                    out.push(Tok::Ident(w));
                    i = j;
                }
            }
        } else if ch.is_ascii_digit() {
            let mut j = i;
            while c.get(j).is_some_and(|x| {
                word(x) || (*x == '.' && c.get(j + 1).is_some_and(char::is_ascii_digit))
            }) {
                j += 1;
            }
            out.push(Tok::Num(c[i..j].iter().collect()));
            i = j;
        } else if ch == ':' && c.get(i + 1) == Some(&':') {
            out.push(Tok::Colons);
            i += 2;
        } else if ch == '-' && c.get(i + 1) == Some(&'>') {
            out.push(Tok::Arrow);
            i += 2;
        } else {
            out.push(match ch {
                '<' => Tok::Lt,
                '>' => Tok::Gt,
                other => Tok::P(other),
            });
            i += 1;
        }
    }
    Ok(out)
}

/// A path of a MIR line: its segments (generic arguments left out, each read as paths of their own), the index of its
/// first token and of the token after it, and whether it is the module prefix of an impl (`m::<impl T>::f`), whose
/// self type is a path of its own.
#[derive(Debug)]
struct Run {
    at: usize,
    end: usize,
    segs: Vec<String>,
    imp: bool,
}

fn ident(t: Option<&Tok>) -> Option<&str> {
    match t {
        Some(Tok::Ident(s)) => Some(s),
        _ => None,
    }
}

/// Whether `t` has an identifier that `is` holds of. The readers below ask this first: a line without the words they look
/// for has nothing for them, and most lines are such.
fn names_any(t: &[Tok], is: impl Fn(&str) -> bool) -> bool {
    t.iter().any(|tok| ident(Some(tok)).is_some_and(&is))
}

fn runs(t: &[Tok]) -> Vec<Run> {
    let mut out = Vec::new();
    for i in 0..t.len() {
        let Some(head) = ident(t.get(i)) else {
            continue;
        };
        if i > 0 && t[i - 1] == Tok::Colons {
            continue;
        }
        let mut segs = vec![head.to_owned()];
        let (mut j, mut imp) = (i + 1, false);
        while t.get(j) == Some(&Tok::Colons) {
            match t.get(j + 1) {
                Some(Tok::Ident(s)) => {
                    segs.push(s.clone());
                    j += 2;
                }
                Some(Tok::Lt) => {
                    if ident(t.get(j + 2)) == Some("impl") {
                        imp = true;
                        break;
                    }
                    let (mut depth, mut k) = (0usize, j + 1);
                    while let Some(x) = t.get(k) {
                        match x {
                            Tok::Lt => depth += 1,
                            Tok::Gt => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                    j = k + 1;
                }
                _ => break,
            }
        }
        out.push(Run {
            at: i,
            end: j,
            segs,
            imp,
        });
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// Reading MIR: what a ratatui path selects

/// What a ratatui path is, by the table.
#[derive(Debug, PartialEq)]
enum Item {
    Nothing,
    Bordered,
    Variant(String),
    BorderTypeOther,
    Named(String),
}

fn lookup(segs: &[String]) -> Result<Item, String> {
    let shown = segs.join("::");
    let entry = RATATUI
        .iter()
        .flat_map(|(paths, draws, _)| paths.iter().map(move |p| (*p, *draws)))
        .filter(|(p, _)| p.len() <= segs.len() && p.iter().zip(segs).all(|(a, b)| a == b))
        .max_by_key(|(p, _)| p.len())
        .ok_or_else(|| {
            format!(
                "{shown} is not in the table of what ratatui draws by itself (RATATUI); read its source and add it"
            )
        })?;
    let next = segs.get(entry.0.len()).map(String::as_str);
    if segs.last().is_some_and(|s| s == "merge_borders") {
        return Err(format!(
            "{shown}: merged borders draw joints no border set holds"
        ));
    }
    Ok(match entry.1 {
        Draws::Nothing if segs.last().is_some_and(|s| s == "bordered") => Item::Bordered,
        Draws::Nothing => Item::Nothing,
        Draws::DefaultBorder => Item::Bordered,
        Draws::BorderType => match next {
            Some(v) if border_type(v).is_some() => Item::Variant(v.to_owned()),
            Some(v) if v.starts_with(|c: char| c.is_ascii_uppercase()) => {
                return Err(format!("{shown}: an unknown BorderType::{v}"));
            }
            _ => Item::BorderTypeOther,
        },
        Draws::NamedSets => match next {
            Some(n) if named_set(n).is_some() => Item::Named(n.to_owned()),
            Some("Set") => Item::Nothing,
            Some(n) => return Err(format!("{shown}: an unknown border::{n}")),
            None => return Err(format!("{shown}: the border module itself")),
        },
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Reading MIR: files, bodies and allocations

/// A complete fmt::Arguments template of the pinned compiler (core/src/fmt/mod.rs:642-711).
/// Nothing is collected until every tag, field, UTF-8 piece and the final terminator have parsed.
fn format_template(mut bytes: &[u8]) -> Option<Vec<String>> {
    fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (field, rest) = bytes.split_at_checked(n)?;
        *bytes = rest;
        Some(field)
    }
    let mut text = Vec::new();
    let mut piece = String::new();
    loop {
        let tag = take(&mut bytes, 1)?[0];
        match tag {
            0 => {
                if !bytes.is_empty() {
                    return None;
                }
                text.push(piece);
                return Some(text);
            }
            1..=0x80 => {
                let len = if tag == 0x80 {
                    let field = take(&mut bytes, 2)?;
                    let len = usize::from(u16::from_le_bytes([field[0], field[1]]));
                    if len <= 0x7f {
                        return None;
                    }
                    len
                } else {
                    usize::from(tag)
                };
                // Adjacent pieces can be split at UTF-8 boundaries inside a grapheme; keep them together.
                piece.push_str(std::str::from_utf8(take(&mut bytes, len)?).ok()?);
            }
            0xc0..=0xff => {
                text.push(std::mem::take(&mut piece));
                if tag & 1 != 0 {
                    let field: [u8; 4] = take(&mut bytes, 4)?.try_into().ok()?;
                    let fill = char::from_u32(u32::from_le_bytes(field) & 0x1f_ffff)?;
                    if !fill.is_ascii() {
                        text.push(fill.to_string());
                    }
                }
                // Bits 1..3 say which u16 fields follow. Bits 4..5 select indirect counts, not extra fields.
                for bit in [2, 4, 8] {
                    if tag & bit != 0 {
                        take(&mut bytes, 2)?;
                    }
                }
            }
            _ => return None,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
struct Inventory {
    /// Glyph -> its sources ("literal:<package>", "border:<set>").
    glyphs: BTreeMap<String, BTreeSet<String>>,
    /// Clusters of whitespace or controls only, with their sources.
    not_glyphs: BTreeMap<String, BTreeSet<String>>,
    /// Where each was first seen, for messages.
    places: BTreeMap<String, String>,
}

impl Inventory {
    fn add(&mut self, text: &str, source: &str, place: &str) {
        for g in text.graphemes(true).filter(|g| !g.is_ascii()) {
            let list = if g.chars().all(|c| c.is_whitespace() || c.is_control()) {
                &mut self.not_glyphs
            } else {
                &mut self.glyphs
            };
            list.entry(g.to_owned())
                .or_default()
                .insert(source.to_owned());
            self.places
                .entry(g.to_owned())
                .or_insert_with(|| place.to_owned());
        }
    }

    /// Templates are parsed as a whole; other bytes retain the maximal-valid-UTF-8-run fallback.
    fn add_bytes(&mut self, mut b: &[u8], source: &str, place: &str) {
        if let Some(text) = format_template(b) {
            for piece in text {
                self.add(&piece, source, place);
            }
            return;
        }
        while !b.is_empty() {
            match std::str::from_utf8(b) {
                Ok(s) => {
                    self.add(s, source, place);
                    return;
                }
                Err(e) => {
                    let (valid, rest) = b.split_at(e.valid_up_to());
                    self.add(
                        std::str::from_utf8(valid).unwrap_or_default(),
                        source,
                        place,
                    );
                    b = &rest[e.error_len().unwrap_or(rest.len())..];
                }
            }
        }
    }
}

/// What a scan found.
#[derive(Debug, Default)]
struct Scan {
    inv: Inventory,
    selected: Vec<Selection>,
    /// The computed-char sites: (package, body, what).
    computed: BTreeSet<(String, String, String)>,
    /// Prefixes actually encountered in constant operands or static allocation headers.
    external_consts: BTreeSet<String>,
    /// The completeness guard: how many of each MIR form were classified.
    guard: BTreeMap<&'static str, usize>,
    /// The ratatui paths the table refuses, each with the first place it is at: all are reported at once.
    refused: BTreeMap<String, String>,
    /// Production MIR bodies belonging to `hoh-client`'s `width` module (recursively).
    width_bodies: BTreeSet<String>,
    /// Profiles for which `hoh-client` compiler `dep-info` was checked (T07S4B1-300).
    width_dep_profiles: BTreeSet<String>,
    /// Evaluated MIR value of `width::ADOPTS_LAST_COLUMN_EXCEPTION` per profile (`dev`, `release`).
    width_adopts_values: BTreeMap<String, bool>,
    /// Per-profile MIR body graph for call-graph reachability and non-embedded Intersection checks.
    mir_bodies: BTreeMap<String, Vec<MirBody>>,
    /// Forbidden runtime/compile-time environment, path-hint, external-crate, constant, or
    /// non-embedded Intersection accesses found by the width guard (T07S4B1-102, 103, 300, 303).
    /// Printed diagnostics. A G6 hit here is `rule=G6 literal-hit len=N` and does not
    /// repeat the characters.
    width_env_hits: BTreeSet<(String, String)>,
    /// Structured G6 hits (`literal "..."`) kept off the printed diagnostics (T07S4B2-R-352).
    direct_literal_hits: BTreeSet<(String, String)>,
    /// Profiles for which `analyze_width_call_graph` started (before any early return).
    call_graph_profiles: BTreeSet<String>,
    /// Closure-child edges followed from a width-reachable body.
    closure_child_edges: u32,
    /// Inherent-method edges used only when the exact body name missed.
    local_method_edges: u32,
    /// Concrete bool turbofish arguments of `build_intersection` / `Intersection::build` per profile.
    width_build_bools: BTreeMap<String, BTreeSet<bool>>,
    /// W9. `(profile, caller crate, caller body, hoh_width callee)` from non-test bodies outside hoh-width.
    production_edges: BTreeSet<(String, String, String, String)>,
    /// How long each profile's builds and reads took.
    times: Vec<(&'static str, std::time::Duration)>,
}

impl Scan {
    /// Adds what another scan found, as if it had been read after this one: the place a glyph or a refusal was first
    /// named at stays. Taken apart by field, so a new field does not compile until it is added here.
    fn absorb(&mut self, other: Self) {
        let Self {
            inv,
            selected,
            computed,
            external_consts,
            guard,
            refused,
            width_bodies,
            width_dep_profiles,
            width_adopts_values,
            mir_bodies,
            width_env_hits,
            direct_literal_hits,
            call_graph_profiles,
            closure_child_edges,
            local_method_edges,
            width_build_bools,
            production_edges,
            times,
        } = other;
        for (mine, theirs) in [
            (&mut self.inv.glyphs, inv.glyphs),
            (&mut self.inv.not_glyphs, inv.not_glyphs),
        ] {
            for (glyph, sources) in theirs {
                mine.entry(glyph).or_default().extend(sources);
            }
        }
        for (glyph, place) in inv.places {
            self.inv.places.entry(glyph).or_insert(place);
        }
        self.selected.extend(selected);
        self.computed.extend(computed);
        self.external_consts.extend(external_consts);
        for (form, n) in guard {
            *self.guard.entry(form).or_default() += n;
        }
        for (why, place) in refused {
            self.refused.entry(why).or_insert(place);
        }
        self.width_bodies.extend(width_bodies);
        self.width_dep_profiles.extend(width_dep_profiles);
        self.width_adopts_values.extend(width_adopts_values);
        for (profile, bodies) in mir_bodies {
            self.mir_bodies.entry(profile).or_default().extend(bodies);
        }
        self.width_env_hits.extend(width_env_hits);
        self.direct_literal_hits.extend(direct_literal_hits);
        self.call_graph_profiles.extend(call_graph_profiles);
        self.closure_child_edges += closure_child_edges;
        self.local_method_edges += local_method_edges;
        for (profile, values) in width_build_bools {
            self.width_build_bools
                .entry(profile)
                .or_default()
                .extend(values);
        }
        self.production_edges.extend(production_edges);
        self.times.extend(times);
    }
}

/// Summary of one MIR body used to build the workspace call graph for the width guard.
#[derive(Debug, Clone)]
struct MirBody {
    package: String,
    krate: String,
    name: String,
    runs: Vec<Vec<String>>,
    trait_calls: Vec<(Vec<String>, String)>,
    forbidden_literals: Vec<String>,
    client_inputs: Vec<String>,
    /// The drawing and measuring items this body names (`draw_items`), for the draw-path guard.
    draws: BTreeSet<String>,
}

/// All non-test bodies of the client, including startup, helpers, closures and
/// callbacks, are in scope. Checking only calls from the canvas misses an input
/// read earlier and stored for it. Each exception is one read, in one exact body,
/// of one fixed name. None of them selects a width or a terminal path.
/// (body, API or literal, argument, reason). Debug hooks must vanish in release.
type ClientRead = (&'static str, &'static str, &'static str, &'static str);

#[rustfmt::skip]
const CLIENT_READS: &[ClientRead] = &[
    ("workspace", "current_dir", "", "resolve an implicit project"),
    ("here", "current_dir", "", "resolve an implicit project"),
    ("run", "current_dir", "", "resolve an implicit project"),
    ("block_export::run_git", "var_os", "PATH", "locate git for the export ignore check"),
    ("client::user_name", "var_os", "USER", "identify the user manager"),
    ("client::manager_that_lingers", "var_os", "XDG_RUNTIME_DIR", "locate the user manager"),
    ("client::scope_on", "split_paths", "", "find systemd-run"),
    ("client::installed_command", "var_os", "HOME", "locate the installed executable"),
    ("client::unit_for", "split_paths", "", "find systemctl"),
    ("client::unit_for", "current_exe", "", "check the installed executable"),
    ("client::start", "var_os", "PATH", "host startup tool search"),
    ("client::supervised", "var_os", "XDG_RUNTIME_DIR", "supervised host diagnostics"),
    ("client::launch_with", "current_exe", "", "start this host binary"),
    ("client::ensure", "literal", "/proc/self/mountinfo", "project filesystem checks"),
    ("doctor::examine", "var_os", "PATH", "look up tools for doctor"),
    ("doctor::live::scratch", "temp_dir", "", "doctor's scratch directory"),
    ("doctor::live::prepare", "literal", "/proc/sys/kernel/random/uuid", "doctor's turn identity"),
    ("block_export::<impl>::helper", "literal", "LC_ALL", "set a stable locale on the export subprocess"),
    ("tui::run_with", "var_os", "NO_COLOR", "disable colour only"),
];

#[rustfmt::skip]
const DEBUG_READS: &[ClientRead] = &[
    ("debug_hold::at", "var_os", "DIR_ENV", "HOH_DEBUG_HOLD_DIR test synchronization"),
    ("debug_hold::mark", "var_os", "DIR_ENV", "publish a synchronization point"),
    ("debug_hold::timed", "var_os", "HOH_DEBUG_TUI_TIMES", "record when posts, frames and pages of inputs came"),
    ("client::transport", "var_os", "HOH_DEBUG_TUI_TRANSPORT", "record transport events"),
    ("client::request_until", "var_os", "HOH_DEBUG_TUI_TRANSPORT", "record request timing"),
    ("client::debug_log_command", "var_os", "HOH_DEBUG_TUI_COMMAND_LOG", "record commands"),
    ("client::debug_sse_last_event_id", "var", "HOH_DEBUG_TUI_SSE_LAST_EVENT_ID", "seed event replay"),
    ("tui::terminal::debug_init_fail", "var_os", "HOH_DEBUG_TUI_INIT_FAIL", "exercise terminal setup failure"),
    ("tui::terminal::debug_restore_gate", "var_os", "HOH_DEBUG_TUI_RESTORE_GATE", "hold restoration"),
    ("tui::terminal::<impl>::flush", "var_os", "HOH_DEBUG_TUI_PARTIAL_OUTPUT", "simulate a partial write"),
    ("tui::debug_drop_after_seq", "var", "HOH_DEBUG_TUI_DROP_AFTER_SEQ", "interrupt streaming"),
    ("tui::debug_hold_link", "var_os", "HOH_DEBUG_TUI_LINK_GATE", "synchronize connection"),
    ("tui::debug_hold_replay", "var_os", "HOH_DEBUG_TUI_REPLAY_GATE", "synchronize replay"),
    ("tui::run", "var_os", "HOH_DEBUG_TUI_CORPUS", "enter the isolated corpus fixture"),
    ("tui::debug_width_fail", "var_os", "HOH_DEBUG_TUI_WIDTH_FAIL", "fail before terminal entry"),
    ("tui::debug_queued_control", "var_os", "HOH_DEBUG_TUI_COMMAND_LOG", "record control queue"),
    ("tui::debug_paste_buffer", "var_os", "HOH_DEBUG_TUI_KEYS", "record paste buffer size"),
    ("tui::debug_decoded_key", "var_os", "HOH_DEBUG_TUI_KEYS", "record decoded keys"),
    ("tui::debug_decoded_mouse", "var_os", "HOH_DEBUG_TUI_KEYS", "record decoded mouse input"),
    ("tui::debug_bound_command", "var_os", "HOH_DEBUG_TUI_COMMAND_LOG", "record command binding"),
    ("tui::debug_worker_panic", "var_os", "HOH_DEBUG_TUI_WORKER_PANIC", "exercise worker panic"),
    ("tui::event_loop", "var_os", "HOH_DEBUG_TUI_IO_AND_SIGNAL", "coordinate simultaneous I/O and signal"),
    ("tui::event_loop::{closure#6}", "var_os", "HOH_DEBUG_TUI_TRANSPORT", "record event loop transport"),
    ("tui::received_trace", "var_os", "HOH_DEBUG_TUI_SEQS", "record received sequence numbers"),
    ("tui::inputs_page_limit", "var", "HOH_DEBUG_TUI_INPUTS_LIMIT", "limit the test page size"),
    ("tui::debug_setmode_revision", "var", "HOH_DEBUG_TUI_SETMODE_REVISION", "exercise stale mode revision"),
    ("tui::debug_sendinput_revision", "var", "HOH_DEBUG_TUI_SENDINPUT_REVISION", "exercise stale input revision"),
    ("tui::trace_command", "var_os", "HOH_DEBUG_TUI_COMMANDS", "trace command dispatch"),
    ("tui::debug_frame_path", "var_os", "HOH_DEBUG_TUI_FRAME", "export a frame"),
    ("tui::write_debug_draft", "var_os", "HOH_DEBUG_TUI_DRAFT", "export the draft"),
    ("tui::debug_panic", "var_os", "HOH_DEBUG_TUI_PANIC", "exercise terminal panic recovery"),
];

/// Keep only approved names, never an argument supplied by the program or an
/// environment value. Reject indirect calls too, including taking a function
/// pointer to a variable reader. rustc resolves aliases before emitting MIR.
fn client_read(api: &str, line: &[Tok]) -> String {
    let key = CLIENT_READS
        .iter()
        .chain(DEBUG_READS)
        .find_map(|&(_, method, key, _)| {
            (api == method
                && (key.is_empty()
                    || line.iter().any(|tok| match tok {
                        Tok::Text(s) => s == key,
                        Tok::Ident(s) => key == "DIR_ENV" && s == key,
                        _ => false,
                    })))
            .then_some(key)
        });
    format!("{api} {}", key.unwrap_or("(unlisted)"))
}

fn client_hint(s: &str) -> bool {
    forbidden_width_hint_str(s)
        || matches!(
            s,
            "direct"
                | "ssh"
                | "tmux"
                | "ssh-tmux"
                | "ssh_tmux"
                | "TERMINFO"
                | "xterm"
                | "screen"
                | "KITTY_WINDOW_ID"
        )
        || s.starts_with("TERM_")
        || s.starts_with("TMUX_")
        || s.starts_with("xterm-")
        || s.starts_with("tmux-")
        || s.starts_with("screen-")
}

/// Include every client body, even if the caller was inlined or a function
/// pointer hides the edge. An extra read in an otherwise approved body fails.
fn client_input_problems(scan: &Scan) -> Vec<String> {
    let mut problems = Vec::new();
    for profile in ["dev", "release"] {
        let mut expected = BTreeSet::new();
        for &(body, api, key, why) in CLIENT_READS
            .iter()
            .chain(DEBUG_READS.iter().filter(|_| profile == "dev"))
        {
            assert!(!why.is_empty());
            assert!(expected.insert((body.to_owned(), format!("{api} {key}"))));
        }
        for b in scan
            .mir_bodies
            .get(profile)
            .into_iter()
            .flatten()
            .filter(|b| b.package == "hoh-client")
        {
            for read in &b.client_inputs {
                let body = stable_body(&b.name);
                if !expected.remove(&(body.clone(), read.clone())) {
                    problems.push(format!("{profile} {body}: unexpected {read}"));
                }
            }
        }
        for (body, read) in expected {
            problems.push(format!("{profile} {body}: stale {read}"));
        }
    }
    problems
}

#[test]
fn t07s4b2b_client_environment_reads_are_accounted_for() {
    let (_, scan) = product().as_ref().unwrap();
    let problems = client_input_problems(scan);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn t07s4b2b_helpers_startup_and_path_literals_are_client_inputs() {
    let scan = draw_plant(
        r#"
        pub fn start() -> bool { helper() }
        fn helper() -> bool { std::env::var_os("HOH_OTHER_WIDTH").is_some() }
        pub fn compile() -> bool { option_env!("HOH_OTHER_WIDTH").is_some() }
        "#,
        r#"
        pub fn hint() -> &'static str { "TMUX" }
        pub fn term() -> bool { use std::env::var as read; read("TERM").is_ok() }
        "#,
        "",
        "",
    )
    .unwrap();
    let problems = client_input_problems(&scan);
    for profile in DRAW_PROFILES {
        for body in ["helper", "canvas::hint", "canvas::term"] {
            let want = format!("{profile} tui::{body}: unexpected ");
            assert!(problems.iter().any(|p| p.starts_with(&want)), "{want}");
        }
        assert!(
            scan.width_env_hits
                .iter()
                .any(|(location, reason)| location.contains(profile)
                    && reason == "compile-time env-dep HOH_OTHER_WIDTH")
        );
    }
}

/// `help::version` prints the package version and optional build commit.
/// `run` in lib.rs prints the package version in the unsupported-command diagnostic.
/// No other compile-time variables are inputs to this crate.
const ALLOWED_HOH_CLIENT_ENV_DEPS: &[&str] = &["CARGO_PKG_VERSION", "HOH_BUILD_COMMIT"];

/// Pure external crates allowed to be reachable from `hoh-client::width` in MIR (fail-closed allowlist).
const ALLOWED_WIDTH_EXTERNAL_CRATES: &[&str] =
    &["serde", "serde_core", "serde_json", "unicode_segmentation"];

fn is_width_body(package: &str, _name: &str) -> bool {
    // Amendment 8 Q9: width is the hoh-width crate. A hoh-client body named `width::` is not.
    package == "hoh-width" || package == "hoh_width"
}

/// Amendment 8 Q9. A `hoh_width` body is width. A hoh-client body named `width::` is not.
#[test]
fn test_t07s4b2_g6_hoh_width_body_is_width_and_client_width_is_not() {
    let mut problems = Vec::new();
    if !is_width_body("hoh-width", "len4") {
        problems.push("package hoh-width was not classified width");
    }
    if !is_width_body("hoh_width", "len4") {
        problems.push("a hoh_width body was not classified width");
    }
    if is_width_body("hoh-client", "width::len4") {
        problems.push("a hoh-client body named width:: was classified width");
    }
    assert!(problems.is_empty(), "{}", problems.join("; "));
}

fn is_serde_derive_reexport(segs: &[String]) -> bool {
    segs.windows(2).any(|w| w[0] == "_" && w[1] == "_serde")
}

fn forbidden_width_hint_str(s: &str) -> bool {
    matches!(
        s,
        "TERM"
            | "TMUX"
            | "TMUX_PANE"
            | "STY"
            | "TERM_PROGRAM"
            | "COLORTERM"
            | "LC_ALL"
            | "LC_CTYPE"
            | "LANG"
    ) || s.starts_with("SSH_")
        || s.contains("/proc/self/environ")
        || s.contains("/proc/")
}

fn extract_trait_calls(t: &[Tok]) -> Vec<(Vec<String>, String)> {
    let mut out = Vec::new();
    if !names_any(t, |w| w == "as") {
        return out;
    }
    for k in 0..t.len() {
        let Some(end) = angle_end(t, k) else {
            continue;
        };
        if t.get(end + 1) != Some(&Tok::Colons) {
            continue;
        }
        let Some(method) = ident(t.get(end + 2)) else {
            continue;
        };
        let inner = &t[k + 1..end];
        if ident(inner.first()) == Some("impl") {
            continue;
        }
        let mut depth = 0usize;
        let split = inner.iter().position(|token| {
            match token {
                Tok::Lt => depth += 1,
                Tok::Gt => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0 && ident(Some(token)) == Some("as")
        });
        if let Some(split) = split {
            let trait_ty = &inner[split + 1..];
            if let Some(trait_path) = runs(trait_ty).into_iter().find(|r| r.at == 0) {
                out.push((trait_path.segs, method.to_owned()));
            }
        }
    }
    out
}

/// G4: concrete bool turbofish on the intersection builder. The generic parameter name is ignored.
fn tok_texts(t: &[Tok]) -> Vec<String> {
    let mut out = Vec::new();
    for token in t {
        match token {
            Tok::Ident(text) => out.push(text.clone()),
            Tok::Colons => out.push("::".to_owned()),
            Tok::Lt => out.push("<".to_owned()),
            Tok::Gt => out.push(">".to_owned()),
            Tok::Arrow => out.push("->".to_owned()),
            Tok::P(ch) => out.push(ch.to_string()),
            Tok::Text(_) | Tok::Bytes(_) | Tok::Life | Tok::Num(_) => {}
        }
    }
    out
}

/// Builders quoted from hoh-width dev MIR. Match the path before `<const `, not a prefix:
/// `embedded::build_intersection_adopting` is not `embedded::build_intersection`.
/// The impl header is monomorphized (`fn embedded::build_intersection()`), and that body
/// calls `Intersection::build::<ADOPT_LAST_COLUMN>`. The parameter name is not a literal;
/// the call is inside the builder, so it is not a second production choice.
const R700_BUILDERS: &[&str] = &[
    "embedded::build_intersection",
    "<impl at crates/hoh-width/src/lib.rs:266:1: 266:18>::build",
    "intersect_ranges",
    "intersect_sequences",
];

/// HIR paths of the four builders (`-Zunpretty=hir-tree`, exact path after `]::`).
/// `{impl#1}::build` is Intersection::build. Not the MIR body spellings in `R700_BUILDERS`.
const R700_HIR_BUILDERS: &[&str] = &[
    "embedded::build_intersection",
    "{impl#1}::build",
    "intersect_ranges",
    "intersect_sequences",
];

/// Amendment 14 G3f (R-950, R-951) and Amendment 15 R-1010. Any `GenericParam`
/// whose `kind` is `Const` fails, on any owner and any type spelling, unless
/// the owner is one of `R700_HIR_BUILDERS`, the parameter name is
/// `ADOPT_LAST_COLUMN`, and the type is `bool` (`ident: bool#` after
/// `kind: Const` and before `default:`). The hit label is `const-generic`.
/// Brace depth is counted only inside that param, so a reduced excerpt of
/// verbatim lines and the full hir-tree stream use the same reader.
#[derive(Default)]
struct HirBoolScan {
    path: Option<String>,
    gp: i32,
    /// Bit 1: `kind: Const` inside the current generic parameter.
    saw: u8,
    name: Option<String>,
    saw_bool: bool,
    await_name: bool,
    /// True from `kind: Const` until `default:`.
    in_const: bool,
    hits: Vec<String>,
}

/// Path after `]::` of an `hoh_width` owner. `None` clears the path (another crate).
/// `Some("")` is the hoh-width crate root (`DefId(.. ~ hoh_width[HASH])`).
fn hir_owner_path(line: &str) -> Option<String> {
    let (_, after) = line.split_once(" ~ hoh_width[")?;
    let (_, after_bracket) = after.split_once(']')?;
    if let Some(rest) = after_bracket.strip_prefix("::") {
        Some(
            rest.split_once(')')
                .map(|(path, _)| path.to_owned())
                .unwrap_or_else(|| rest.to_owned()),
        )
    } else {
        Some(String::new())
    }
}

fn brace_delta(raw: &str) -> i32 {
    let mut delta = 0i32;
    for ch in raw.chars() {
        match ch {
            '{' => delta += 1,
            '}' => delta -= 1,
            _ => {}
        }
    }
    delta
}

impl HirBoolScan {
    fn reset_param(&mut self) {
        self.saw = 0;
        self.gp = 0;
        self.name = None;
        self.saw_bool = false;
        self.await_name = false;
        self.in_const = false;
    }

    fn close_param(&mut self) {
        let exempt = self
            .path
            .as_deref()
            .is_some_and(|path| R700_HIR_BUILDERS.contains(&path))
            && self.name.as_deref() == Some("ADOPT_LAST_COLUMN")
            && self.saw_bool;
        if (self.saw & 1) != 0
            && let Some(path) = self.path.as_deref()
            && !path.is_empty()
            && !exempt
        {
            self.hits
                .push(format!("rule=C3+ item={path} const-generic"));
            self.hits.push(format!("rule=G4 item={path} const-generic"));
        }
        self.reset_param();
    }

    fn push(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.contains(" => OwnerNodes") {
            if self.gp > 0 {
                self.close_param();
            }
            self.path = hir_owner_path(trimmed);
            self.reset_param();
            return;
        }
        let entering = self.gp == 0 && trimmed.starts_with("GenericParam {");
        if self.gp == 0 && !entering {
            return;
        }
        if entering {
            self.name = None;
            self.saw_bool = false;
            self.await_name = false;
            self.in_const = false;
            self.saw = 0;
        }
        if trimmed.starts_with("name: Plain(") {
            self.await_name = true;
        } else if self.await_name {
            let token = trimmed.trim_end_matches(',');
            if let Some(name) = token.split('#').next()
                && !name.is_empty()
                && !name.contains(' ')
                && !name.contains(':')
                && !name.contains('(')
            {
                self.name = Some(name.to_owned());
                self.await_name = false;
            }
        }
        if trimmed.starts_with("kind: Const {") || trimmed.starts_with("kind: Const(") {
            self.saw |= 1;
            self.in_const = true;
        }
        if self.in_const && trimmed.starts_with("ident: bool#") {
            self.saw_bool = true;
        }
        if trimmed.starts_with("default:") {
            self.in_const = false;
        }
        self.gp += brace_delta(raw);
        if self.gp <= 0 {
            self.close_param();
        }
    }

    fn finish(&mut self) {
        if self.gp > 0 {
            self.close_param();
        }
    }
}

fn hir_const_bool_hits(hir: &str) -> Vec<String> {
    let mut scan = HirBoolScan::default();
    for line in hir.lines() {
        scan.push(line);
    }
    scan.finish();
    scan.hits
}

fn r700_path(name: &str) -> &str {
    match name.find("<const ") {
        Some(at) => name[..at].trim_end(),
        None => name,
    }
}

fn r700_is_builder(name: &str) -> bool {
    R700_BUILDERS.contains(&r700_path(name))
}

fn record_build_bool(t: &[Tok], profile: &str, package: &str, body: &str, scan: &mut Scan) {
    // Amendment 10 C3+ (R-607). The seam body is exempt inside `c3_adopting_hits`.
    // Amendment 11 D2: that exemption is the exact MIR body name, not a substring.
    // Amendment 13 G2c/G2d: the four builders are callees. A second const argument
    // fails even inside a builder, and no partial bool is recorded.
    let texts = tok_texts(t);
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    for hit in c3_adopting_hits(package, body, &refs) {
        scan.width_env_hits.insert((body.to_owned(), hit));
    }
    // The seam's own body instantiates both const values. W9, not this function, rejects
    // a production caller of `build_intersection_adopting`.
    if is_adopting_seam(package, body) {
        return;
    }
    for value in const_generic_calls(body, &refs).record {
        scan.width_build_bools
            .entry(profile.to_owned())
            .or_default()
            .insert(value);
    }
}

fn extract_const_bool(header: &str, lines: &[Vec<Tok>]) -> Option<bool> {
    if let Some(rhs) = header.split_once(" = const ").map(|(_, r)| r.trim()) {
        if rhs == "false;" {
            return Some(false);
        }
        if rhs == "true;" {
            return Some(true);
        }
    }
    for t in lines {
        if ident(t.first()) == Some("_0")
            && t.get(1) == Some(&Tok::P('='))
            && ident(t.get(2)) == Some("const")
        {
            match ident(t.get(3)) {
                Some("false") => return Some(false),
                Some("true") => return Some(true),
                _ => {}
            }
        }
    }
    None
}

/// Parse rustc `--emit=dep-info=<file>` for `hoh-client` and enforce:
/// 1. Every `# env-dep:<NAME>` (variable name only; values are never stored or printed) is in
///    `ALLOWED_HOH_CLIENT_ENV_DEPS`. Immune to aliasing, `concat!`, char literals, and macros.
/// 2. Every file dependency is either a `.rs` source under `hoh-client`'s `src/`,
///    `config/plugins.json`, or a committed fixture under `tests/fixtures/terminal-width/`.
fn check_hoh_client_dep_info(
    dep_path: &Path,
    ws_root: &Path,
    profile: &str,
    scan: &mut Scan,
) -> Result<(), String> {
    let text = std::fs::read_to_string(dep_path)
        .map_err(|e| format!("reading dep-info {}: {e}", dep_path.display()))?;
    scan.width_dep_profiles.insert(profile.to_owned());
    let place = format!("hoh-client ({profile}) dep-info");
    let root_norm = normal(ws_root);
    let prod_src = root_norm.join("crates/hoh-client/src");
    let scratch_src = root_norm.join("hoh-client/src");
    let plugins_cfg = root_norm.join("config/plugins.json");
    let width_fixtures = root_norm.join("tests/fixtures/terminal-width");
    let mut checked_files = BTreeSet::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# env-dep:") {
            // Strip any `=<value>` suffix immediately so env var VALUES are never retained or logged.
            let var_name = rest.split('=').next().unwrap_or(rest).trim();
            if !var_name.is_empty() && !ALLOWED_HOH_CLIENT_ENV_DEPS.contains(&var_name) {
                scan.width_env_hits
                    .insert((place.clone(), format!("compile-time env-dep {var_name}")));
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((_, rhs)) = trimmed.split_once(": ") else {
            continue;
        };
        // Split Makefile-escaped paths (`\ ` inside a path).
        let mut cur = String::new();
        let mut chars = rhs.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' && chars.peek() == Some(&' ') {
                cur.push(' ');
                chars.next();
            } else if ch.is_ascii_whitespace() {
                if !cur.is_empty() {
                    checked_files.insert(std::mem::take(&mut cur));
                }
            } else {
                cur.push(ch);
            }
        }
        if !cur.is_empty() {
            checked_files.insert(cur);
        }
    }

    for raw in checked_files {
        let p = Path::new(&raw);
        let abs = if p.is_absolute() {
            normal(p)
        } else {
            normal(&root_norm.join(p))
        };
        let is_client_rs = abs.extension().is_some_and(|e| e == "rs")
            && (abs.starts_with(&prod_src) || abs.starts_with(&scratch_src));
        // dep-info lists a name only once. A second use of a permitted key
        // must not give a drawing helper a free compile-time switch.
        if is_client_rs && let Ok(rel) = abs.strip_prefix(&prod_src) {
            let text = std::fs::read_to_string(&abs)
                .map_err(|e| format!("reading {}: {e}", abs.display()))?;
            for key in ALLOWED_HOH_CLIENT_ENV_DEPS {
                let allowed = match (rel.to_str(), *key) {
                    (Some("help.rs" | "lib.rs"), "CARGO_PKG_VERSION") => 1,
                    (Some("help.rs"), "HOH_BUILD_COMMIT") => 2, // version and its unit test
                    _ => 0,
                };
                if text.matches(key).count() > allowed {
                    scan.width_env_hits.insert((
                        place.clone(),
                        format!("extra use of {key} in {}", rel.display()),
                    ));
                }
            }
        }
        let is_allowed_data = abs == plugins_cfg || abs.starts_with(&width_fixtures);
        if !is_client_rs && !is_allowed_data {
            scan.width_env_hits.insert((
                place.clone(),
                format!("compile-time file-dep {}", abs.display()),
            ));
        }
    }
    Ok(())
}

/// Split an `<impl at ...>::method` MIR body name into `(module_prefix, method_name)` if it is
/// an impl method body.
fn split_impl_body(name: &str) -> Option<(&str, &str)> {
    let (prefix_raw, rest) = name.split_once("<impl at ")?;
    let (_, after_impl) = rest.split_once(">::")?;
    // Ignore nested closures/promoted items inside the method (handled via parent-child edges).
    if after_impl.contains("::") {
        return None;
    }
    let prefix = prefix_raw.strip_suffix("::").unwrap_or(prefix_raw);
    Some((prefix, after_impl))
}

/// Call-graph reachability and production-surface check over the MIR of one profile:
/// 1. Starting from every `hoh-client::width::*` MIR body, follow intra-crate calls, inherent
///    impl calls, trait/dyn calls, nested closures/promoted items, and cross-workspace-crate calls.
/// 2. Refuse any reachable forbidden std/OS path, forbidden path-hint literal, or unallowed
///    external dependency crate (fail-closed allowlist).
/// 3. Refuse any production body outside `hoh-client::width::*` calling `Intersection::build`,
///    `Intersection::of`, or internal `embedded::*` builders (production reaches `Intersection`
///    only through `Intersection::embedded()`, T07S4B1-103).
fn analyze_width_call_graph(profile: &str, ws: &Workspace, scan: &mut Scan) {
    // Before any early return, so a mutant that skips release still drops "release" (G5).
    scan.call_graph_profiles.insert(profile.to_owned());
    // Taken out for the time of the walk, which writes to `scan`, and put back below.
    let Some((profile_key, bodies)) = scan.mir_bodies.remove_entry(profile) else {
        return;
    };
    let member_krates: BTreeSet<String> = ws.targets.iter().map(|t| t.krate.clone()).collect();
    let mut by_exact: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut children_of: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut impl_by_mod_method: BTreeMap<(String, String, String), Vec<usize>> = BTreeMap::new();
    let mut impl_by_method: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for (idx, b) in bodies.iter().enumerate() {
        by_exact
            .entry((b.krate.clone(), b.name.clone()))
            .or_default()
            .push(idx);
        if let Some((parent, _)) = b.name.rsplit_once("::") {
            children_of
                .entry((b.krate.clone(), parent.to_owned()))
                .or_default()
                .push(idx);
        }
        if let Some((prefix, method)) = split_impl_body(&b.name) {
            impl_by_mod_method
                .entry((b.krate.clone(), prefix.to_owned(), method.to_owned()))
                .or_default()
                .push(idx);
            impl_by_method
                .entry(method.to_owned())
                .or_default()
                .push(idx);
        }
    }

    // G1/G2 allowlists and T5's non-embedded Intersection scan retired (W6). G6 literals stay.
    let mut queue = std::collections::VecDeque::new();
    let mut visited = BTreeSet::new();
    let mut via: BTreeMap<usize, String> = BTreeMap::new();

    for (idx, b) in bodies.iter().enumerate() {
        if is_width_body(&b.package, &b.name) && visited.insert(idx) {
            via.insert(idx, b.name.clone());
            queue.push_back(idx);
        }
    }

    let enqueue = |target: usize,
                   chain: &str,
                   visited: &mut BTreeSet<usize>,
                   via: &mut BTreeMap<usize, String>,
                   queue: &mut std::collections::VecDeque<usize>,
                   bodies: &[MirBody]| {
        if visited.insert(target) {
            let tb = &bodies[target];
            via.insert(target, format!("{chain} -> {}::{}", tb.krate, tb.name));
            queue.push_back(target);
        }
    };

    while let Some(idx) = queue.pop_front() {
        let b = &bodies[idx];
        let chain = via.get(&idx).cloned().unwrap_or_else(|| b.name.clone());
        let place = format!("{} ({profile}) {}", b.package, b.name);

        // Nested closures, promoted constants, and inline consts belong to this body.
        if let Some(kids) = children_of.get(&(b.krate.clone(), b.name.clone())) {
            for &kid in kids {
                if bodies[kid].name.contains("{closure") {
                    scan.closure_child_edges = scan.closure_child_edges.saturating_add(1);
                }
                enqueue(kid, &chain, &mut visited, &mut via, &mut queue, &bodies);
            }
        }

        // Forbidden literals in any reachable body.
        for lit in &b.forbidden_literals {
            scan.width_env_hits
                .insert((place.clone(), format!("reachable({chain}) {lit}")));
        }

        // Direct path references & calls.
        for segs in &b.runs {
            if segs.is_empty() || is_serde_derive_reexport(segs) {
                continue;
            }
            let head = segs[0].as_str();
            if matches!(head, "std" | "core" | "alloc")
                || ALLOWED_WIDTH_EXTERNAL_CRATES.contains(&head)
            {
                continue;
            }
            if member_krates.contains(head) && segs.len() >= 2 {
                // Cross-workspace-crate call (e.g. `hoh_core::helper::read_key`).
                let target_krate = head.to_owned();
                let target_name = segs[1..].join("::");
                if let Some(targets) = by_exact.get(&(target_krate.clone(), target_name)) {
                    for &t in targets {
                        enqueue(t, &chain, &mut visited, &mut via, &mut queue, &bodies);
                    }
                }
                if segs.len() >= 3 {
                    let mod_prefix = segs[1..segs.len() - 2].join("::");
                    let method = segs[segs.len() - 1].clone();
                    if let Some(targets) =
                        impl_by_mod_method.get(&(target_krate, mod_prefix, method))
                    {
                        for &t in targets {
                            enqueue(t, &chain, &mut visited, &mut via, &mut queue, &bodies);
                        }
                    }
                }
                continue;
            }
            if ws.crates.contains(head) && !member_krates.contains(head) {
                continue;
            }
            // Intra-crate path inside `b.krate`.
            let local_name = segs.join("::");
            if let Some(targets) = by_exact.get(&(b.krate.clone(), local_name)) {
                for &t in targets {
                    enqueue(t, &chain, &mut visited, &mut via, &mut queue, &bodies);
                }
            } else if segs.len() >= 2 {
                let mod_prefix = segs[..segs.len() - 2].join("::");
                let method = segs[segs.len() - 1].clone();
                if let Some(targets) =
                    impl_by_mod_method.get(&(b.krate.clone(), mod_prefix, method))
                {
                    scan.local_method_edges = scan.local_method_edges.saturating_add(1);
                    for &t in targets {
                        enqueue(t, &chain, &mut visited, &mut via, &mut queue, &bodies);
                    }
                }
            }
        }

        // Trait and `dyn Trait` dispatch edges (`<T as Trait>::method`).
        for (trait_segs, method) in &b.trait_calls {
            if trait_segs.is_empty() || is_serde_derive_reexport(trait_segs) {
                continue;
            }
            let head = trait_segs[0].as_str();
            if matches!(head, "std" | "core" | "alloc")
                || ALLOWED_WIDTH_EXTERNAL_CRATES.contains(&head)
            {
                continue;
            }
            if ws.crates.contains(head) && !member_krates.contains(head) {
                continue;
            }
            // Workspace trait: soundly enqueue every workspace impl of `method` plus any default method.
            if let Some(targets) = impl_by_method.get(method) {
                for &t in targets {
                    enqueue(t, &chain, &mut visited, &mut via, &mut queue, &bodies);
                }
            }
            let (def_krate, def_prefix) = if member_krates.contains(head) && trait_segs.len() >= 2 {
                (head.to_owned(), trait_segs[1..].join("::"))
            } else {
                (b.krate.clone(), trait_segs.join("::"))
            };
            if let Some(targets) = by_exact.get(&(def_krate, format!("{def_prefix}::{method}"))) {
                for &t in targets {
                    enqueue(t, &chain, &mut visited, &mut via, &mut queue, &bodies);
                }
            }
        }
    }
    scan.mir_bodies.insert(profile_key, bodies);
}

/// The first token of a body line rustc prints, other than an assignment to a place.
const STATEMENTS: &[&str] = &[
    "let",
    "debug",
    "scope",
    "StorageLive",
    "StorageDead",
    "Retag",
    "PlaceMention",
    "FakeRead",
    "AscribeUserType",
    "Coverage",
    "ConstEvalCounter",
    "nop",
    "Nop",
    "Deinit",
    "discriminant",
    "BackwardIncompatibleDropHint",
    "assume",
    "copy_nonoverlapping",
    "goto",
    "return",
    "unreachable",
    "resume",
    "abort",
    "switchInt",
    "drop",
    "assert",
    "falseEdge",
    "falseUnwind",
    "yield",
    "coroutine_drop",
    "tailcall",
    "asm",
    // The layout section of a coroutine body (an async fn's): its saved fields and the variants that hold them.
    "coroutine",
    "field",
    "variant_fields",
    "storage_conflicts",
    "Unresumed",
    "Returned",
    "Panicked",
];

/// The name of a body by its header: the path after `fn`, `const` or `static`, up to its parameters or type.
fn body_name(header: &str) -> String {
    let rest = ["fn ", "const ", "static mut ", "static "]
        .iter()
        .find_map(|p| header.strip_prefix(p))
        .unwrap_or(header);
    let mut depth = 0i32;
    let mut out = String::new();
    let chars: Vec<char> = rest.chars().collect();
    for (k, ch) in chars.iter().enumerate() {
        match ch {
            '<' => depth += 1,
            '>' if k == 0 || chars[k - 1] != '-' => depth -= 1,
            '(' if depth == 0 => break,
            ':' if depth == 0 && chars.get(k + 1) == Some(&' ') => break,
            _ => {}
        }
        out.push(*ch);
    }
    out
}

struct Reader<'s> {
    package: &'s str,
    family: &'s BTreeSet<String>,
    members: &'s BTreeSet<String>,
    crates: &'s BTreeSet<String>,
    local_heads: BTreeSet<String>,
    local_items: BTreeSet<Vec<String>>,
    profile: &'s str,
    scan: &'s mut Scan,
    /// Sources by body (`body:<name>`, an allocation by the body printed before it) instead of by package: how the
    /// cited ratatui files are read.
    by_body: bool,
    last_body: String,
    /// The allocations the file refers to (in constants and in the pointers of dumps) and those it holds a dump of.
    referred: BTreeSet<String>,
    dumped: BTreeSet<String>,
}

impl Reader<'_> {
    fn source(&self) -> String {
        if self.by_body {
            format!("body:{}", self.last_body)
        } else {
            format!("literal:{}", self.package)
        }
    }

    fn place(&self, what: &str) -> String {
        format!("{} ({}) {what}", self.package, self.profile)
    }

    fn count(&mut self, form: &'static str) {
        *self.scan.guard.entry(form).or_default() += 1;
    }

    /// Collects the text of a line's tokens and classifies each `const` in it.
    fn tokens(&mut self, t: &[Tok], body: &str, header: bool) -> Result<(), String> {
        body.clone_into(&mut self.last_body);
        for (k, tok) in t.iter().enumerate() {
            match tok {
                Tok::Ident(a) if alloc_id(a) => {
                    self.referred.insert(a.clone());
                }
                Tok::Text(s) => {
                    let (source, place) = (self.source(), self.place(body));
                    self.scan.inv.add(s, &source, &place);
                }
                Tok::Bytes(b) => {
                    let (source, place) = (self.source(), self.place(body));
                    self.scan.inv.add_bytes(b, &source, &place);
                }
                Tok::Ident(w) if w == "const" => {
                    let place = self.place(body);
                    let form = const_form(t, k, header).map_err(|why| {
                        format!("{place}: {why}: the completeness guard refuses the scan")
                    })?;
                    self.count(form);
                    if form == "path constant" {
                        // A <static(DefId(..))> operand is checked through its named allocation header.
                        let rest = &t[k + 1..];
                        if rest.first() == Some(&Tok::Lt) && ident(rest.get(1)) == Some("static") {
                            continue;
                        }
                        if rest.first() == Some(&Tok::Lt) {
                            let end =
                                angle_end(rest, 0).ok_or("an unclosed qualified constant path")?;
                            let inner = &rest[1..end];
                            let mut depth = 0usize;
                            let split = inner.iter().position(|token| {
                                match token {
                                    Tok::Lt => depth += 1,
                                    Tok::Gt => depth = depth.saturating_sub(1),
                                    _ => {}
                                }
                                depth == 0 && ident(Some(token)) == Some("as")
                            });
                            // A promoted value inside a member's trait implementation is defined in that
                            // member, even when its trait (Debug/Display, for example) is from another crate.
                            if let Some(at) = split
                                && rest[end + 1..]
                                    .iter()
                                    .any(|t| ident(Some(t)) == Some("promoted"))
                                && let Some(owner) = runs(&inner[..at]).first()
                                && (owner.segs.first().is_some_and(|h| {
                                    self.members.contains(h) || self.local_heads.contains(h)
                                }) || self.in_local_item(&owner.segs))
                            {
                                continue;
                            }
                            let owner = split.map_or(inner, |at| &inner[at + 1..]);
                            if let Some(mut path) = runs(owner).into_iter().next() {
                                // An unqualified owner such as AllVariants is a member's trait/type (or a
                                // generic parameter). External owners retain their crate prefix in MIR.
                                if path.segs.len() == 1 && !self.crates.contains(&path.segs[0]) {
                                    continue;
                                }
                                // <Self as Trait<Args>>::CONST belongs to Trait; Self and Args are types,
                                // not separate const operands. <Type>::CONST belongs to Type.
                                if rest.get(end + 1) == Some(&Tok::Colons)
                                    && let Some(item) = runs(&rest[end + 2..]).first()
                                {
                                    path.segs.extend(item.segs.clone());
                                }
                                self.external_path(&path.segs, &place);
                            }
                        } else if let Some(path) = runs(rest).first() {
                            self.external_path(&path.segs, &place);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Whether a local item is `path` or a leading part of it: one lookup per length of `path`, for a file has thousands
    /// of items (an item has at least one segment).
    fn in_local_item(&self, path: &[String]) -> bool {
        (1..=path.len()).any(|n| self.local_items.contains(&path[..n]))
    }

    /// Member-local paths are unqualified in MIR. The prepass records definitions and local type/module heads;
    /// metadata tells those apart from dependency crate names. Every other qualified constant needs a prefix.
    fn external_path(&mut self, path: &[String], place: &str) {
        let Some(head) = path.first() else {
            return;
        };
        if self.by_body
            || path.len() < 2
            || self.family.contains(head)
            || self.members.contains(head)
            || self.local_heads.contains(head)
            || self.in_local_item(path)
        {
            return;
        }
        if let Some((prefix, _)) = EXTERNAL_CONSTS
            .iter()
            .filter(|(p, _)| p.len() <= path.len() && p.iter().zip(path).all(|(a, b)| a == b))
            .max_by_key(|(p, _)| p.len())
        {
            self.scan.external_consts.insert(prefix.join("::"));
            self.count("listed external constant");
        } else {
            self.scan.refused.entry(format!("{} is not listed in EXTERNAL_CONSTS: an external constant's text cannot be assumed absent", path.join("::")))
                .or_insert_with(|| place.to_owned());
        }
    }

    /// One MIR body: its paths, border selections and computed chars.
    fn body(&mut self, header: &str, lines: &[Vec<Tok>]) -> Result<(), String> {
        let name = body_name(header);
        let place = self.place(&name);
        let check_width_no_env = !self.by_body && is_width_body(self.package, &name);
        if check_width_no_env {
            self.scan.width_bodies.insert(name.clone());
            if name == "width::ADOPTS_LAST_COLUMN_EXCEPTION"
                || name == "ADOPTS_LAST_COLUMN_EXCEPTION"
            {
                if let Some(val) = extract_const_bool(header, lines) {
                    self.scan
                        .width_adopts_values
                        .insert(self.profile.to_owned(), val);
                } else {
                    self.scan.width_env_hits.insert((
                        place.clone(),
                        "ADOPTS_LAST_COLUMN_EXCEPTION is not a plain bool constant in MIR"
                            .to_owned(),
                    ));
                }
            }
        }
        let mut body_runs: Vec<Vec<String>> = Vec::new();
        let mut body_trait_calls: Vec<(Vec<String>, String)> = Vec::new();
        let mut body_forbidden_literals: Vec<String> = Vec::new();
        let mut client_inputs = Vec::new();
        let client = !self.by_body && self.package == "hoh-client";
        let mut body_draws: BTreeSet<String> = BTreeSet::new();
        // Every ratatui path, by line and first token; the BorderType ones may be consumed by a border_type call.
        let mut mentions: Vec<(usize, usize, Option<String>)> = Vec::new();
        let mut calls: Vec<(usize, &'static str, usize)> = Vec::new();
        let mut decls: BTreeMap<String, usize> = BTreeMap::new();
        let mut assigns: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (l, t) in lines.iter().enumerate() {
            if check_width_no_env {
                record_build_bool(t, self.profile, self.package, &name, self.scan);
            }
            match (ident(t.first()), t.get(1)) {
                (Some("let"), _) => {
                    let at = if ident(t.get(1)) == Some("mut") { 2 } else { 1 };
                    if let Some(local) = ident(t.get(at)) {
                        decls.insert(local.to_owned(), l);
                    }
                }
                (Some(local), Some(Tok::P('='))) if local.starts_with('_') => {
                    assigns.entry(local.to_owned()).or_default().push(l);
                }
                _ => {}
            }
            if !self.by_body {
                body_trait_calls.extend(extract_trait_calls(t));
                body_draws.extend(draw_items(t));
            }
            if client {
                for tok in t {
                    let text = match tok {
                        Tok::Text(s) => Some(s.as_str()),
                        Tok::Bytes(b) => std::str::from_utf8(b).ok(),
                        _ => None,
                    };
                    if text.is_some_and(client_hint) {
                        client_inputs.push(client_read("literal", std::slice::from_ref(tok)));
                    }
                }
            }
            let mut saw_current_dir = false;
            for r in runs(t) {
                if client
                    && let Some(api) = r.segs.last()
                    // std::env calls, including function items passed to a
                    // helper. Command::env writes to a child. VarError and
                    // SplitPaths are types in declarations, not readers.
                    && (r.segs.iter().rev().nth(1).is_some_and(|s| s == "env")
                        && !matches!(api.as_str(), "VarError" | "SplitPaths")
                        || matches!(api.as_str(), "getenv" | "secure_getenv" | "environ"))
                {
                    // map_or_else mentions its function item both as a type
                    // parameter and an argument in the same MIR statement.
                    if api != "current_dir" || !saw_current_dir {
                        client_inputs.push(client_read(api, t));
                        saw_current_dir |= api == "current_dir";
                    }
                }
                if !self.by_body && r.segs.len() >= 2 {
                    body_runs.push(r.segs.clone());
                    // Amendment 11 D1 withdrew the unattributed-prefix rule. Real MIR call
                    // paths are module-relative (76 prefixes, c3plus-unattributed-prefixes.txt).
                    // The HIR name closure is the guard; the helper is gone.
                }
                if let Some(m) = ["border_type", "border_set"]
                    .into_iter()
                    .find(|m| r.segs.last().is_some_and(|s| s == m))
                    && t.get(r.end) == Some(&Tok::P('('))
                {
                    calls.push((l, m, r.end));
                }
                if r.imp || r.segs.len() < 2 || !self.family.contains(&r.segs[0]) {
                    continue;
                }
                self.count("ratatui path");
                let item = match lookup(&r.segs) {
                    Ok(item) => item,
                    Err(e) => {
                        self.scan.refused.entry(e).or_insert_with(|| place.clone());
                        continue;
                    }
                };
                match item {
                    Item::Nothing => {}
                    Item::Bordered => self.scan.selected.push(Selection::Type(BorderType::Plain)),
                    Item::Named(n) => self.scan.selected.push(Selection::Named(n)),
                    Item::Variant(v) => mentions.push((l, r.at, Some(v))),
                    Item::BorderTypeOther => mentions.push((l, r.at, None)),
                }
            }
            if !self.by_body {
                for tok in t {
                    match tok {
                        Tok::Text(s) if forbidden_width_hint_str(s) => {
                            // Structured hit keeps the 3972da49c text (`literal "TMUX"`).
                            // Printed diagnostics and the call-graph copy name the length only.
                            let direct = format!("literal \"{s}\"");
                            let summarized =
                                format!("rule=G6 literal-hit len={}", s.chars().count());
                            body_forbidden_literals.push(summarized.clone());
                            if check_width_no_env {
                                self.scan
                                    .direct_literal_hits
                                    .insert((place.clone(), direct));
                                self.scan.width_env_hits.insert((place.clone(), summarized));
                            }
                        }
                        Tok::Bytes(b)
                            if std::str::from_utf8(b).is_ok_and(forbidden_width_hint_str) =>
                        {
                            let text = String::from_utf8_lossy(b);
                            let direct = format!("literal \"{text}\"");
                            let summarized =
                                format!("rule=G6 literal-hit len={}", text.chars().count());
                            body_forbidden_literals.push(summarized.clone());
                            if check_width_no_env {
                                self.scan
                                    .direct_literal_hits
                                    .insert((place.clone(), direct));
                                self.scan.width_env_hits.insert((place.clone(), summarized));
                            }
                        }
                        _ => {}
                    }
                }
            }
            if let Some(what) = computed_char(t) {
                self.scan
                    .computed
                    .insert((self.package.to_owned(), name.clone(), what.to_owned()));
            }
        }
        if !self.by_body {
            self.scan
                .mir_bodies
                .entry(self.profile.to_owned())
                .or_default()
                .push(MirBody {
                    package: self.package.to_owned(),
                    krate: self.package.replace('-', "_"),
                    name,
                    runs: body_runs,
                    trait_calls: body_trait_calls,
                    forbidden_literals: body_forbidden_literals,
                    client_inputs,
                    draws: body_draws,
                });
        }
        // A variant run that is the whole right-hand side of a line `_N = [const] PATH;`.
        let variant_rhs = |l: usize| -> Option<(usize, String)> {
            let t = &lines[l];
            let start = if ident(t.get(2)) == Some("const") {
                3
            } else {
                2
            };
            let r = runs(t).into_iter().find(|r| r.at == start)?;
            if t.get(r.end) != Some(&Tok::P(';')) || r.end + 1 != t.len() {
                return None;
            }
            mentions
                .iter()
                .find(|(ml, at, v)| *ml == l && *at == start && v.is_some())
                .and_then(|(_, at, v)| Some((*at, v.clone()?)))
        };
        let mut consumed: BTreeSet<(usize, usize)> = BTreeSet::new();
        for &(l, m, open) in &calls {
            let (arg, last) = last_argument(&lines[l], open);
            if m == "border_set" {
                let named = ident(last.first()) == Some("const")
                    && runs(&last[1..]).first().is_some_and(|r| {
                        r.end + 1 == last.len() && matches!(lookup(&r.segs), Ok(Item::Named(_)))
                    });
                if !named {
                    self.scan.selected.push(Selection::EveryNamed);
                }
                continue;
            }
            let chosen = match last.as_slice() {
                [Tok::Ident(how), Tok::Ident(local)] if how == "move" || how == "copy" => {
                    match assigns.get(local).map(Vec::as_slice) {
                        Some([a]) => variant_rhs(*a).map(|(at, v)| {
                            consumed.insert((*a, at));
                            if let Some(&d) = decls.get(local) {
                                for (ml, mat, _) in &mentions {
                                    if *ml == d {
                                        consumed.insert((d, *mat));
                                    }
                                }
                            }
                            v
                        }),
                        _ => None,
                    }
                }
                [Tok::Ident(c), rest @ ..] if c == "const" => {
                    let offset = arg + 1;
                    mentions
                        .iter()
                        .find(|(ml, at, v)| *ml == l && *at == offset && v.is_some())
                        .and_then(|(_, at, v)| {
                            consumed.insert((l, *at));
                            v.clone()
                        })
                        .filter(|_| runs(rest).first().is_some_and(|r| r.end == rest.len()))
                }
                _ => None,
            };
            match chosen.as_deref().and_then(border_type) {
                Some(b) => self.scan.selected.push(Selection::Type(b)),
                None => self.scan.selected.push(Selection::EveryType),
            }
        }
        if mentions
            .iter()
            .any(|(l, at, _)| !consumed.contains(&(*l, *at)))
        {
            self.scan.selected.push(Selection::EveryType);
        }
        Ok(())
    }

    /// One allocation's bytes, `None` where a byte is uninitialised or part of a pointer.
    fn alloc(&mut self, name: &str, bytes: &[Option<u8>]) {
        let (source, place) = (self.source(), self.place(name));
        for run in bytes.split(Option::is_none) {
            let run: Vec<u8> = run.iter().flatten().copied().collect();
            self.scan.inv.add_bytes(&run, &source, &place);
        }
        self.count("allocation");
    }
}

/// The index and tokens of the last argument of the call whose `(` is at `open`.
fn last_argument(t: &[Tok], open: usize) -> (usize, Vec<Tok>) {
    let (mut depth, mut start, mut k) = (0i32, open + 1, open + 1);
    while let Some(x) = t.get(k) {
        match x {
            Tok::P('(' | '[' | '{') | Tok::Lt => depth += 1,
            Tok::P(')') if depth == 0 => break,
            Tok::P(')' | ']' | '}') | Tok::Gt => depth -= 1,
            Tok::P(',') if depth == 0 => start = k + 1,
            _ => {}
        }
        k += 1;
    }
    (
        start,
        t.get(start..k).map(<[Tok]>::to_vec).unwrap_or_default(),
    )
}

/// The form of the `const` at `k`, or why the guard cannot classify it.
fn const_form(t: &[Tok], k: usize, header: bool) -> Result<&'static str, String> {
    if k == 0 && header {
        return Ok("const item");
    }
    match (k.checked_sub(1).map(|p| &t[p]), t.get(k + 1), t.get(k + 2)) {
        (Some(Tok::P('*')), ..) => Ok("pointer type"),
        (Some(Tok::Ident(w)), ..) if w == "raw" => Ok("raw borrow"),
        (_, Some(Tok::Text(_)), _) => Ok("text constant"),
        (_, Some(Tok::Bytes(_)), _) => Ok("byte string constant"),
        (_, Some(Tok::Num(_)), _) | (_, Some(Tok::P('-' | '+')), Some(Tok::Num(_))) => {
            Ok("number constant")
        }
        // A float's infinities and NaN: `+Inf_f64`, `-Inf_f32`, `NaN_f64`.
        (_, Some(Tok::P('-' | '+')), Some(Tok::Ident(w))) if w.starts_with("Inf_") => {
            Ok("number constant")
        }
        (_, Some(Tok::Ident(w)), _) if w.starts_with("NaN_") => Ok("number constant"),
        (_, Some(Tok::Ident(w)), _) if w == "true" || w == "false" => Ok("bool constant"),
        (_, Some(Tok::P('(')), _) => Ok("tuple constant"),
        (_, Some(Tok::P('[')), _) => Ok("array constant"),
        (_, Some(Tok::Ident(w)), Some(Tok::P(':'))) if w == "ZeroSized" => {
            Ok("zero-sized constant")
        }
        (_, Some(Tok::Ident(w)), Some(Tok::P('{')))
            if (w == "Slice" || w == "Indirect") && ident(t.get(k + 3)) == Some("alloc_id") =>
        {
            Ok("allocation constant")
        }
        (_, Some(Tok::P('{')), Some(Tok::Ident(a)))
            if a.strip_prefix("alloc")
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())) =>
        {
            Ok("allocation constant")
        }
        (_, Some(Tok::P('{')), Some(Tok::Num(n))) if n.starts_with("0x") => scalar_bits(t, k),
        (_, Some(Tok::P('{')), Some(Tok::Ident(w))) if w == "transmute" => scalar_bits(t, k),
        (_, Some(Tok::Lt | Tok::Colons), _) => Ok("path constant"),
        (_, Some(Tok::Ident(_)), _) => Ok("path constant"),
        (_, next, after) => Err(format!(
            "a constant form the scan does not classify: const {next:?} {after:?}"
        )),
    }
}

/// A scalar printed as raw bits (`{0x0 as *const u8}`, `{transmute(0x01): Ordering}`): refused when its type could be
/// text. A byte is a number here, as in `[const 195_u8, const 169_u8]`: text written as integers is a stated limit.
fn scalar_bits(t: &[Tok], k: usize) -> Result<&'static str, String> {
    let close = t[k..]
        .iter()
        .position(|x| *x == Tok::P('}'))
        .map_or(t.len(), |p| k + p);
    if t[k..close]
        .iter()
        .any(|x| matches!(x, Tok::Ident(w) if w == "char" || w == "str"))
    {
        return Err("a char or str constant printed as raw bits".to_owned());
    }
    Ok("scalar bits constant")
}

/// The matching `>` of a MIR type's `<` (including nested generic arguments).
fn angle_end(t: &[Tok], open: usize) -> Option<usize> {
    if t.get(open) != Some(&Tok::Lt) {
        return None;
    }
    let mut depth = 0usize;
    for (at, token) in t.iter().enumerate().skip(open) {
        match token {
            Tok::Lt => depth += 1,
            Tok::Gt => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// What a line can make a char from, including a conversion taken as a function pointer.
fn computed_char(t: &[Tok]) -> Option<&'static str> {
    // Every form below has one of these words in it.
    if !names_any(t, |w| ["char", "str", "From", "TryFrom"].contains(&w)) {
        return None;
    }
    for k in 0..t.len() {
        if ident(t.get(k)) == Some("as")
            && ident(t.get(k + 1)) == Some("char")
            && t.get(k + 2) == Some(&Tok::P('('))
        {
            return Some("a cast to char");
        }
        let Some(end) = angle_end(t, k) else {
            continue;
        };
        if t.get(end + 1) != Some(&Tok::Colons) {
            continue;
        }
        let Some(method) = ident(t.get(end + 2)) else {
            continue;
        };
        let inner = &t[k + 1..end];
        if ident(inner.first()) == Some("impl") {
            if ident(inner.get(1)) == Some("char")
                && ["from_u32", "from_u32_unchecked", "from_digit"].contains(&method)
            {
                return Some("char::from_u32, from_u32_unchecked or from_digit");
            }
            if matches!(ident(inner.get(1)), Some("char" | "str"))
                && ["to_uppercase", "to_lowercase"].contains(&method)
            {
                return Some("char or str case mapping");
            }
        }
        // The trait-qualified form is `<Self as Trait<Args>>::method`; `as` inside a nested type is not its split.
        let mut depth = 0usize;
        let split = inner.iter().position(|token| {
            match token {
                Tok::Lt => depth += 1,
                Tok::Gt => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0 && ident(Some(token)) == Some("as")
        });
        let Some(split) = split else {
            continue;
        };
        let self_ty = &inner[..split];
        let trait_ty = &inner[split + 1..];
        let Some(trait_path) = runs(trait_ty).into_iter().find(|r| r.at == 0) else {
            continue;
        };
        if !matches!(
            trait_path.segs.first().map(String::as_str),
            Some("std" | "core")
        ) {
            continue;
        }
        let trait_name = trait_path.segs.last()?.as_str();
        let char_self = self_ty.len() == 1 && ident(self_ty.first()) == Some("char");
        let generic_self = self_ty.len() == 1
            && ident(self_ty.first())
                .is_some_and(|n| n.chars().next().is_some_and(char::is_uppercase));
        if ["From", "TryFrom"].contains(&trait_name) && ["from", "try_from"].contains(&method) {
            if char_self {
                return Some("char::from or char::try_from");
            }
            if generic_self {
                return Some("generic From or TryFrom can be instantiated with char");
            }
        }
        let args = trait_path.end;
        if ["Into", "TryInto"].contains(&trait_name)
            && ["into", "try_into"].contains(&method)
            && trait_ty.get(args) == Some(&Tok::Lt)
            && ident(trait_ty.get(args + 1)) == Some("char")
            && trait_ty.get(args + 2) == Some(&Tok::Gt)
        {
            return Some("Into<char> or TryInto<char>");
        }
        if char_self && trait_name == "Step" {
            return Some("char as Step");
        }
        if ["Iterator", "DoubleEndedIterator", "IntoIterator"].contains(&trait_name)
            && runs(self_ty).iter().any(|r| {
                r.segs
                    .last()
                    .is_some_and(|s| ["Range", "RangeInclusive", "RangeFrom"].contains(&s.as_str()))
                    && self_ty.get(r.end) == Some(&Tok::Lt)
                    && ident(self_ty.get(r.end + 1)) == Some("char")
                    && self_ty.get(r.end + 2) == Some(&Tok::Gt)
            })
        {
            return Some("a char range used as an iterator");
        }
    }
    runs(t).into_iter().find_map(|r| {
        let n = r.segs.len();
        (n >= 2
            && r.segs[n - 2] == "char"
            && ["from_u32", "from_u32_unchecked", "from_digit"].contains(&r.segs[n - 1].as_str()))
        .then_some("char::from_u32, from_u32_unchecked or from_digit")
    })
}

fn alloc_id(w: &str) -> bool {
    w.strip_prefix("alloc")
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// The bytes of one line of an allocation dump (`0x00 │ e2 94 80 __ ╾─alloc3─╼ │ ...`), `None` for an uninitialised
/// byte or a pointer's.
fn alloc_line(
    line: &str,
    out: &mut Vec<Option<u8>>,
    referred: &mut BTreeSet<String>,
) -> Result<(), String> {
    let t = line.trim_start();
    let parts: Vec<&str> = t.split('│').collect();
    let hex = if t.starts_with("0x") && parts.len() == 3 {
        parts[1]
    } else if parts.len() == 2 {
        parts[0]
    } else {
        return Err(format!(
            "an allocation line the scan does not classify: {line:?}"
        ));
    };
    for w in hex.split_whitespace() {
        if w.len() == 2 && w.chars().all(|c| c.is_ascii_hexdigit()) {
            out.push(Some(u8::from_str_radix(w, 16).map_err(|e| e.to_string())?));
        } else if w == "__" || w.contains(['╾', '─', '╼']) {
            if let Some(at) = w.find("alloc") {
                let digits: String = w[at + 5..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                if !digits.is_empty() {
                    referred.insert(format!("alloc{digits}"));
                }
            }
            out.push(None);
        } else {
            return Err(format!(
                "an allocation byte the scan does not classify: {w:?}"
            ));
        }
    }
    Ok(())
}

/// The header of an allocation dump: its name, whether bytes follow and whether they are text or byte data (alignment
/// 1: every allocation of a `&str`'s, `&[u8]`'s or `&CStr`'s bytes has it; a wider one is data of other types,
/// integers, pointers or a niche, and any text it refers to is a pointer to an allocation of its own).
fn alloc_header(line: &str) -> Option<Result<(String, bool, bool), String>> {
    let (name, rest) = line.split_once(' ')?;
    if !name
        .strip_prefix("alloc")
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let kind = rest.strip_prefix('(')?;
    Some(
        if kind.starts_with("size: ") || (kind.starts_with("static: ") && kind.contains(", size: "))
        {
            let bytes = rest.contains(", align: 1)");
            if rest.ends_with(") {") {
                Ok((name.to_owned(), true, bytes))
            } else if rest.ends_with(") {}") {
                Ok((name.to_owned(), false, bytes))
            } else {
                Err(format!(
                    "an allocation header the scan does not classify: {line:?}"
                ))
            }
        } else if kind.starts_with("fn: ")
            || kind.starts_with("vtable: ")
            || kind.starts_with("static: ")
        {
            // A function, a vtable or a static of another allocation: no bytes of its own here.
            Ok((name.to_owned(), false, false))
        } else {
            Err(format!(
                "an allocation header the scan does not classify: {line:?}"
            ))
        },
    )
}

/// CTFE MIR is the computation, not its evaluated result. Referenced statics also have evaluated allocations;
/// const items and inline consts do not. A static's promoted initializers belong to that static too.
fn computed_text_const(header: &str, lines: &[Vec<Tok>], statics: &BTreeSet<String>) -> bool {
    if header.starts_with("fn ") || header.starts_with("static ") {
        return false;
    }
    let name = body_name(header);
    if statics
        .iter()
        .any(|s| name.starts_with(&format!("{s}::promoted[")))
    {
        return false;
    }
    // The result local gives its type without the source spans that an impl's item header can contain.
    let output = lines
        .iter()
        .find_map(|t| {
            if ident(t.first()) != Some("let") {
                return None;
            }
            let at = t.iter().position(|v| ident(Some(v)) == Some("_0"))?;
            if t.get(at + 1) != Some(&Tok::P(':')) {
                return None;
            }
            let rest = &t[at + 2..];
            Some(rest.strip_suffix(&[Tok::P(';')]).unwrap_or(rest).to_vec())
        })
        .unwrap_or_default();
    // rustix 1.1.6 src/backend/{linux_raw,libc}/fs/types.rs defines ResolveFlags as transparent u64
    // bitflags (lines 281/476). Its impl-qualified union calls cannot create text either.
    if runs(&output).iter().any(|r| {
        r.at == 0
            && r.end == output.len()
            && r.segs
                .iter()
                .map(String::as_str)
                .eq(["rustix", "fs", "ResolveFlags"])
    }) {
        return false;
    }
    // A function pointer's signature may mention text, but its value is still a pointer. A numeric or bool
    // result cannot hold glyphs either (a const array length can call "④".len(), whose literal is read).
    if (matches!(
        ident(output.first()),
        Some("fn" | "for" | "unsafe" | "extern")
    ) && output.iter().any(|t| ident(Some(t)) == Some("fn")))
        || output == [Tok::P('('), Tok::P(')')]
        || (output.len() == 1
            && ident(output.first()).is_some_and(|s| {
                [
                    "bool", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64",
                    "i128", "isize", "f32", "f64",
                ]
                .contains(&s)
            }))
    {
        return false;
    }
    let byte_array = |t: &[Tok]| {
        t.windows(2)
            .any(|w| w[0] == Tok::P('[') && ident(w.get(1)) == Some("u8"))
    };
    let bytes = byte_array(&output)
        || lines
            .iter()
            .any(|t| ident(t.first()) == Some("let") && byte_array(t));
    // Unknown aggregate result types may hide text. Do not infer safety from the absence of "str" in their
    // type name: calls returning them are refused too, except constructors known to preserve their inputs
    // and constructors of purely numeric values. A call making an input is checked on its own line.
    lines.iter().skip(1).any(|t| {
        if !t.windows(2).any(|w| w == [Tok::Arrow, Tok::P('[')]) {
            return false;
        }
        if ident(t.first()) == Some("assert") {
            // Selecting an existing str/char preserves its inventoried literal; joining byte pieces may not.
            return bytes;
        }
        let Some(call) = runs(t)
            .into_iter()
            .find(|r| t.get(r.end) == Some(&Tok::P('(')))
        else {
            // Indirect/impl-qualified calls can lack a simple path; an assigned call result stays unknown.
            return t.contains(&Tok::P('='));
        };
        let path: Vec<&str> = call.segs.iter().map(String::as_str).collect();
        let stores_arguments = [
            &["std", "thread", "LocalKey", "new"][..],
            &["std", "cell", "RefCell", "new"][..],
            &["std", "cell", "Cell", "new"][..],
            &["std", "ops", "RangeInclusive", "new"][..],
            // hoh-width is no_std, so a promoted `..=` bound is `core::ops::RangeInclusive::new`
            // (same constructor; the std spelling is what a std crate prints).
            &["core", "ops", "RangeInclusive", "new"][..],
        ]
        .contains(&path.as_slice());
        let numeric = path.starts_with(&["std", "time", "Duration"])
            || path.starts_with(&["rustix", "fs", "ResolveFlags"]);
        !stores_arguments && !numeric
    })
}

/// Reads one MIR file: every line is a header, a body line, an allocation or the dump's comment, or the scan refuses.
fn read_mir(path: &Path, r: &mut Reader<'_>) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut statics = BTreeSet::new();
    r.local_heads.clear();
    r.local_items.clear();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|e| format!("{}: {e}", path.display()))?;
        if line.starts_with("static ") {
            statics.insert(body_name(&line));
        }
        let header = ["fn ", "const ", "static "]
            .iter()
            .any(|p| line.starts_with(p))
            || (!line.starts_with(' ') && line.contains(": ") && line.ends_with(" = {"));
        if header {
            let tokens = lex(&body_name(&line))?;
            if let Some(item) = runs(&tokens).first() {
                r.local_items.insert(item.segs.clone());
                if let Some(head) = item.segs.first()
                    && !r.crates.contains(head)
                {
                    r.local_heads.insert(head.clone());
                }
            }
        }
        // A local enum with only unit variants need not have its own MIR body, but its type is declared at use.
        if header || line.trim_start().starts_with("let ") {
            for ty in runs(&lex(&line)?) {
                if (ty.segs.len() >= 2 || ty.segs[0].chars().next().is_some_and(char::is_uppercase))
                    && !r.crates.contains(&ty.segs[0])
                {
                    r.local_heads.insert(ty.segs[0].clone());
                }
            }
        }
    }
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    enum State {
        Top,
        /// The header, the name in it and the lines.
        Body(String, String, Vec<Vec<Tok>>),
        Alloc(String, bool, Vec<Option<u8>>),
    }
    let mut state = State::Top;
    for (n, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("{}:{}: {e}", path.display(), n + 1))?;
        let at = |why: String| format!("{}:{}: {why}", path.display(), n + 1);
        state = match state {
            State::Top => {
                if line.is_empty() || line.starts_with("// ") {
                    State::Top
                } else if let Some(h) = alloc_header(&line) {
                    let (name, more, text) = h.map_err(at)?;
                    r.dumped.insert(name.clone());
                    if line.contains("(fn: ")
                        || line.contains("(vtable: ")
                        || line.contains("(static: ")
                    {
                        let t = lex(&line).map_err(at)?;
                        if let Some(rest) = line.split_once("(static: ").map(|(_, rest)| rest) {
                            let target = rest.split([',', ')']).next().unwrap_or(rest);
                            let paths = runs(&lex(target).map_err(at)?);
                            for path in &paths {
                                r.external_path(&path.segs, &r.place(&name));
                            }
                        }
                        r.body(&name, &[t])?;
                    }
                    if more {
                        State::Alloc(name, text, Vec::new())
                    } else {
                        r.count("allocation");
                        State::Top
                    }
                } else if ["fn ", "const ", "static "].iter().any(|p| line.starts_with(p))
                    // An anonymous or inline const (an array length, a thread_local's initialiser) has no keyword.
                    || (line.contains(": ") && (line.ends_with(" = {") || line.contains(" = const ")))
                {
                    let t = lex(&line).map_err(at)?;
                    let name = body_name(&line);
                    r.tokens(&t, &name, true)?;
                    if line.ends_with('{') {
                        State::Body(line, name, vec![t])
                    } else if line.ends_with(';') {
                        r.body(&line, &[t])?;
                        State::Top
                    } else {
                        return Err(at(format!(
                            "a MIR item header the scan does not classify: {line:?}"
                        )));
                    }
                } else {
                    return Err(at(format!(
                        "a MIR line the scan does not classify: {line:?}"
                    )));
                }
            }
            State::Body(header, name, mut lines) => {
                if line == "}" {
                    if !r.by_body && computed_text_const(&header, &lines, &statics) {
                        return Err(at(format!(
                            "{}: computed text constant: MIR contains its computation, not the evaluated text; make it a static or a literal",
                            r.place(&name)
                        )));
                    }
                    r.body(&header, &lines)?;
                    State::Top
                } else if line.is_empty() {
                    State::Body(header, name, lines)
                } else {
                    // Optimized MIR keeps a debuginfo statement of a removed one as `// DBG: <statement>`.
                    let statement = match line.trim_start().strip_prefix("// DBG: ") {
                        Some(rest) => format!("    {rest}"),
                        None => line.clone(),
                    };
                    let t = lex(&statement).map_err(at)?;
                    let first = t.first();
                    let classified = match first {
                        None => true,
                        Some(Tok::P('}' | '(' | '*')) => true,
                        Some(Tok::Ident(w)) => {
                            STATEMENTS.contains(&w.as_str())
                                || w.strip_prefix("Suspend")
                                    .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
                                || (w.starts_with('_')
                                    && w[1..].chars().all(|c| c.is_ascii_digit()))
                                || (w.starts_with("bb")
                                    && w[2..].chars().all(|c| c.is_ascii_digit()))
                        }
                        _ => false,
                    };
                    if !classified || !statement.starts_with("    ") {
                        return Err(at(format!(
                            "a MIR body line the scan does not classify: {line:?}: the completeness guard refuses the scan"
                        )));
                    }
                    r.count("body line");
                    r.tokens(&t, &name, false)?;
                    lines.push(t);
                    State::Body(header, name, lines)
                }
            }
            State::Alloc(name, text, mut bytes) => {
                if line == "}" {
                    if text {
                        r.alloc(&name, &bytes);
                    } else {
                        r.count("allocation of other data");
                    }
                    State::Top
                } else {
                    alloc_line(&line, &mut bytes, &mut r.referred).map_err(at)?;
                    State::Alloc(name, text, bytes)
                }
            }
        };
    }
    if !matches!(state, State::Top) {
        return Err(format!(
            "{}: ends inside a body or an allocation",
            path.display()
        ));
    }
    // rustc prints a const item whose value is a constant on one line, without the allocations that value refers to
    // (`const I: &CStr = const Slice { alloc_id: alloc1, .. }`, no `alloc1` dump): bytes the scan cannot read.
    let missing: Vec<&String> = r.referred.difference(&r.dumped).collect();
    if !missing.is_empty() {
        return Err(format!(
            "{}: constants refer to allocations the MIR dump does not hold ({missing:?}): their bytes cannot be read, \
             so the completeness guard refuses the scan (make such a constant a static, or inline the literal inside a function)",
            path.display()
        ));
    }
    r.referred.clear();
    r.dumped.clear();
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Reading the HIR tree: the names a member prints ratatui items under

/// Refuses a member's re-export of a ratatui item and an `extern crate` that renames or re-exports a ratatui crate:
/// rustc prints an item by its shortest visible path, so either would make other code print a ratatui item under a
/// path that does not start at a ratatui crate (`a::G`, `tt::widgets::Gauge`). Read from `-Z unpretty=hir-tree`,
/// where every `use` and `extern crate` item has its resolution (`DefId(.. ~ crate[..]::path)`) and its visibility
/// span.
fn read_hir(
    out: impl BufRead,
    family: &BTreeSet<String>,
    externs: &BTreeSet<String>,
    place: &str,
    root: &Path,
    package: &str,
) -> Result<(usize, Vec<String>), String> {
    struct Open {
        indent: usize,
        extern_crate: bool,
        crates: BTreeSet<String>,
        names: Vec<String>,
        /// Paths after `]::` of DefIds resolving into crate `hoh_width`, ignoring `{use#` HirIds.
        /// Empty is the crate root.
        width_paths: Vec<String>,
        span: String,
    }
    let mut open: Option<Open> = None;
    let mut items = 0;
    let mut allowed_width = 0usize;
    // R-800. Stream each line. Do not buffer the hir-tree. Hits are names, not errors:
    // `width_module` reads `width_env_hits`.
    let mut hir_bool = HirBoolScan::default();
    let track_hir_bool = package == "hoh-width";
    let (mut out, mut whole) = (out, String::new());
    loop {
        // One buffer for the tens of millions of lines a tree has.
        whole.clear();
        let read = out.read_line(&mut whole);
        if read.map_err(|e| format!("{place}: hir-tree: {e}"))? == 0 {
            break;
        }
        let line = whole.strip_suffix('\n').unwrap_or(&whole);
        if track_hir_bool {
            hir_bool.push(line);
        }
        // Outside an item only the first line of one matters.
        if open.is_none() && !(line.ends_with("kind: Use(") || line.ends_with("kind: ExternCrate("))
        {
            continue;
        }
        let t = line.trim_start();
        let indent = line.len() - t.len();
        if let Some(o) = &mut open {
            if indent == o.indent && t.starts_with("span: ") {
                o.span = t["span: ".len()..].to_owned();
            } else if indent == o.indent && t.starts_with("vis_span: ") {
                let visibility = &t["vis_span: ".len()..];
                let o = open.take().ok_or("hir-tree: no item")?;
                items += 1;
                let ratatui: Vec<&String> =
                    o.crates.iter().filter(|c| family.contains(*c)).collect();
                let relevant = !ratatui.is_empty()
                    || (o.extern_crate && o.names.iter().any(|n| externs.contains(n)));
                let public = relevant && visible(visibility, root)?;
                if o.extern_crate {
                    let renamed = o.names.len() == 2 && o.names[0] != o.names[1];
                    let ratatui = o.names.iter().any(|n| externs.contains(n));
                    let noncanonical = o
                        .names
                        .first()
                        .is_some_and(|n| externs.contains(n) && !family.contains(n));
                    if noncanonical || (ratatui && (renamed || public)) {
                        return Err(format!(
                            "{place}: {}: an extern crate that renames or re-exports a ratatui crate ({:?}): rustc \
                             would print its items under that name",
                            o.span, o.names
                        ));
                    }
                    if o.names.iter().any(|n| n == "_serde")
                        && o.names.first().map(String::as_str) != Some("serde")
                    {
                        return Err(format!(
                            "{place}: {}: an extern crate aliased to _serde that is not serde ({:?})",
                            o.span, o.names
                        ));
                    }
                    if o.names.iter().any(|n| n == "hoh_width") {
                        let alias = o
                            .names
                            .iter()
                            .find(|n| n.as_str() != "hoh_width")
                            .map_or("hoh_width", String::as_str);
                        return Err(format!(
                            "{place}: {}: rule=D1 item={alias}: extern crate of hoh_width ({:?})",
                            o.span, o.names
                        ));
                    }
                } else if public && !ratatui.is_empty() {
                    return Err(format!(
                        "{place}: {}: a re-export of ratatui: other code would print the item under this crate's path",
                        o.span
                    ));
                }
                // Intra-crate `pub use` inside hoh-width resolves into hoh_width and is not a foreign prefix.
                if !o.extern_crate
                    && package != "hoh-width"
                    && !o.width_paths.is_empty()
                    && visible(visibility, root)?
                {
                    let source = span_text(&o.span, root)?;
                    let trimmed = source.trim();
                    let allowed = package == "hoh-client"
                        && o.span.contains("crates/hoh-client/src/lib.rs")
                        && o.names.iter().any(|n| n == "width")
                        && (trimmed == "pub use hoh_width as width"
                            || trimmed == "pub use hoh_width as width;")
                        && o.width_paths.iter().any(String::is_empty);
                    if allowed {
                        allowed_width += 1;
                    } else {
                        let label = width_item_label(&o.names, &o.width_paths);
                        return Err(format!(
                            "{place}: {}: rule=D1 item={label}: source={trimmed:?} path={:?}",
                            o.span, o.width_paths
                        ));
                    }
                }
            } else {
                let mut rest = t;
                while let Some(p) = rest.find("DefId(") {
                    rest = &rest[p + 6..];
                    let snippet = rest.split_once(')').map_or(rest, |(head, _)| head);
                    if let Some(name) = snippet
                        .split_once(" ~ ")
                        .and_then(|(_, r)| r.split_once('['))
                        .map(|(n, _)| n)
                    {
                        o.crates.insert(name.to_owned());
                    }
                    if !snippet.contains("{use#")
                        && let Some((_, after)) = snippet.split_once(" ~ ")
                        && let Some((crate_name, tail)) = after.split_once('[')
                        && crate_name == "hoh_width"
                    {
                        let path = tail
                            .split_once("]::")
                            .map_or_else(String::new, |(_, path)| path.to_owned());
                        o.width_paths.push(path);
                    }
                }
                if let Some((n, _)) = t.split_once('#')
                    && t.ends_with(',')
                    && !n.is_empty()
                    && !n.contains(' ')
                {
                    o.names.push(n.to_owned());
                } else if o.extern_crate
                    && let Some(s) = t.strip_prefix('"').and_then(|s| s.strip_suffix("\","))
                {
                    o.names.push(s.to_owned());
                }
            }
        } else if t == "kind: Use(" || t == "kind: ExternCrate(" {
            open = Some(Open {
                indent,
                extern_crate: t == "kind: ExternCrate(",
                crates: BTreeSet::new(),
                names: Vec::new(),
                width_paths: Vec::new(),
                span: String::new(),
            });
        }
    }
    // Scratch glyph inventories also write crates/hoh-client/src/lib.rs. The product root is the one that
    // contains the width crate beside it. D1 plants live at hoh-client/src/lib.rs, not under crates/.
    if package == "hoh-client"
        && place.contains("--lib")
        && root.join("crates/hoh-client/src/lib.rs").is_file()
        && root.join("crates/hoh-width/src/lib.rs").is_file()
        && allowed_width != 1
    {
        return Err(format!(
            "{place}: rule=D1 item=pub use hoh_width as width count={allowed_width}"
        ));
    }
    if track_hir_bool {
        hir_bool.finish();
    }
    Ok((items, hir_bool.hits))
}

/// The introduced name of a refused width item, else the resolution path, so the error names the plant.
fn width_item_label(names: &[String], paths: &[String]) -> String {
    if let Some(name) = names.iter().rev().find(|n| n.as_str() != "hoh_width") {
        return name.clone();
    }
    if let Some(path) = paths.iter().find(|p| !p.is_empty()) {
        return path.clone();
    }
    "hoh_width".to_owned()
}

/// Source text of an item span. `no-location` is empty. Coordinates match `visible`.
fn span_text(span: &str, root: &Path) -> Result<String, String> {
    if span.starts_with("no-location") {
        return Ok(String::new());
    }
    let bad = || format!("hir-tree: cannot read span {span:?}");
    let body = span.rsplit_once(" (#").map_or(span, |(b, _)| b);
    let (start, end) = body.rsplit_once(": ").ok_or_else(bad)?;
    let start: Vec<&str> = start.rsplitn(3, ':').collect();
    let end: Vec<&str> = end.split(':').collect();
    if start.len() != 3 || end.len() != 2 {
        return Err(bad());
    }
    let index = |s: &str| {
        s.parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .ok_or_else(bad)
    };
    let (sl, sc, el, ec) = (
        index(start[1])?,
        index(start[0])?,
        index(end[0])?,
        index(end[1])?,
    );
    let path = root.join(start[2]);
    let source = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let lines: Vec<&str> = source.lines().collect();
    let mut text = String::new();
    for line in sl..=el {
        let chars: Vec<char> = lines.get(line).ok_or_else(bad)?.chars().collect();
        let from = if line == sl { sc } else { 0 };
        let to = if line == el { ec } else { chars.len() };
        text.extend(chars.get(from..to).ok_or_else(bad)?);
        if line != el {
            text.push('\n');
        }
    }
    Ok(text)
}

/// Only the exact unrestricted `pub` visibility exports a name to another crate. Read the compiler's span rather
/// than assuming every nonempty span is public; a span whose source is unavailable or unrecognized is refused.
fn visible(span: &str, root: &Path) -> Result<bool, String> {
    if span.starts_with("no-location") {
        return Ok(false);
    }
    let bad = || format!("hir-tree: cannot classify visibility span {span:?}");
    let body = span.rsplit_once(" (#").map_or(span, |(b, _)| b);
    let (start, end) = body.rsplit_once(": ").ok_or_else(bad)?;
    let start: Vec<&str> = start.rsplitn(3, ':').collect();
    let end: Vec<&str> = end.split(':').collect();
    if start.len() != 3 || end.len() != 2 {
        return Err(bad());
    }
    let index = |s: &str| {
        s.parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .ok_or_else(bad)
    };
    let (sl, sc, el, ec) = (
        index(start[1])?,
        index(start[0])?,
        index(end[0])?,
        index(end[1])?,
    );
    if (sl, sc) == (el, ec) {
        return Ok(false);
    }
    let path = root.join(start[2]);
    let source = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let lines: Vec<&str> = source.lines().collect();
    let mut text = String::new();
    for line in sl..=el {
        let chars: Vec<char> = lines.get(line).ok_or_else(bad)?.chars().collect();
        let from = if line == sl { sc } else { 0 };
        let to = if line == el { ec } else { chars.len() };
        text.extend(chars.get(from..to).ok_or_else(bad)?);
        if line != el {
            text.push('\n');
        }
    }
    let text = text.trim();
    if text == "pub" {
        Ok(true)
    } else if text
        .strip_prefix("pub")
        .is_some_and(|s| s.trim_start().starts_with('('))
        && text.ends_with(')')
    {
        Ok(false)
    } else {
        Err(format!(
            "{}: visibility {text:?}: {}",
            path.display(),
            bad()
        ))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The scan

/// The glyphs of the border sets the production code selects.
fn add_border_sets(inv: &mut Inventory, selected: &[Selection]) {
    let sets: BTreeMap<String, border::Set<'static>> =
        selected.iter().flat_map(Selection::sets).collect();
    for (name, set) in sets {
        let source = format!("border:{name}");
        for glyph in [
            set.top_left,
            set.top_right,
            set.bottom_left,
            set.bottom_right,
            set.vertical_left,
            set.vertical_right,
            set.horizontal_top,
            set.horizontal_bottom,
        ] {
            inv.add(glyph, &source, "ratatui");
        }
    }
}

/// Scans the workspace at `root`: the MIR of every production target in every profile, and the HIR tree of every
/// production target (ratatui re-exports, and width names in every member).
fn scan(root: &Path, opts: &Options) -> Result<(Workspace, Scan), String> {
    let mut tc = toolchain()?;
    if let Some(rustc) = &opts.rustc {
        tc.rustc.clone_from(rustc);
    }
    verify(&tc.rustc)?;
    let ws = workspace(root, &tc, opts.locked)?;
    if opts.clean {
        // `cargo clean -p` cleans one profile, dev unless told: another plant's member stayed in release.
        for profile in opts.profiles {
            let mut c = Command::new(&tc.cargo);
            c.current_dir(&ws.root)
                .args(["clean", "--offline", "--manifest-path"])
                .arg(ws.root.join("Cargo.toml"))
                .args(ws.path_packages.iter().flat_map(|p| ["-p", p]))
                .args(["--profile", profile, "--target-dir"])
                .arg(&opts.target_dir)
                .env("RUSTC", &tc.rustc);
            run(
                c,
                &format!("cargo clean of {:?} ({profile})", ws.path_packages),
            )?;
        }
    }
    let krates: BTreeSet<&str> = ws.targets.iter().map(|t| t.krate.as_str()).collect();
    let bootstrap = opts
        .bootstrap
        .clone()
        .unwrap_or_else(|| krates.iter().copied().collect::<Vec<_>>().join(","));
    let allowed: BTreeSet<&str> = bootstrap.split(',').collect();
    if let Some(k) = krates.iter().find(|k| !allowed.contains(*k)) {
        return Err(format!(
            "{k}: not among the crates RUSTC_BOOTSTRAP names ({bootstrap})"
        ));
    }
    // A directory of this scan's own: the output paths are rustc arguments, so a fresh one makes cargo ask for
    // rustc again even when nothing changed since the last scan (cargo leaves a fresh unit alone, and its MIR file is no
    // output cargo knows of).
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    // Beside the target directory, not in it: cargo cleans only a directory it made (`CACHEDIR.TAG`).
    let out = PathBuf::from(format!("{}-scans", opts.target_dir.display()))
        .join(format!("{}-{nonce}", std::process::id()));
    own_directory(&out)?;
    let result = scan_into(&ws, &tc, opts, &bootstrap, &out);
    let _ = std::fs::remove_dir_all(&out);
    result.map(|s| (ws, s))
}

/// Makes the directory of one scan: new, and open to this user only, for the wrapper writes environments in it.
fn own_directory(out: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::create_dir_all(parent(out))
        .and_then(|()| std::fs::DirBuilder::new().mode(0o700).create(out))
        .map_err(|e| format!("{}: {e}", out.display()))
}

/// A path in a non-hoh-width body that names an `hoh_width` item, generics already stripped by `runs`.
/// Amendment 10 C3+: the defining crate is the `hoh_width` segment at any position.
fn as_width_item(package: &str, segs: &[String]) -> Option<Vec<String>> {
    if let Some(index) = segs.iter().position(|seg| seg == "hoh_width") {
        return if index + 1 < segs.len() {
            Some(segs[index..].to_vec())
        } else {
            None
        };
    }
    if segs.len() >= 3 && segs[0] == "hoh_client" && segs[1] == "width" {
        let mut out = vec!["hoh_width".to_owned()];
        out.extend(segs[2..].iter().cloned());
        return Some(out);
    }
    if package == "hoh-client" && segs.len() >= 2 && segs[0] == "width" {
        let mut out = vec!["hoh_width".to_owned()];
        out.extend(segs[1..].iter().cloned());
        return Some(out);
    }
    None
}

fn production_edges_of(scan: &Scan) -> BTreeSet<(String, String, String, String)> {
    let mut edges = BTreeSet::new();
    for (profile, bodies) in &scan.mir_bodies {
        for body in bodies {
            if is_width_body(&body.package, &body.name) {
                continue;
            }
            for segs in &body.runs {
                let Some(item) = as_width_item(&body.package, segs) else {
                    continue;
                };
                edges.insert((
                    profile.clone(),
                    body.package.clone(),
                    body.name.clone(),
                    item.join("::"),
                ));
            }
            for (segs, method) in &body.trait_calls {
                let Some(mut item) = as_width_item(&body.package, segs) else {
                    continue;
                };
                item.push(method.clone());
                edges.insert((
                    profile.clone(),
                    body.package.clone(),
                    body.name.clone(),
                    item.join("::"),
                ));
            }
        }
    }
    edges
}

fn w12_std_hits(scan: &Scan) -> Vec<String> {
    let mut hits = BTreeSet::new();
    for (profile, bodies) in &scan.mir_bodies {
        for body in bodies {
            if !is_width_body(&body.package, &body.name) {
                continue;
            }
            for segs in &body.runs {
                if segs.first().map(String::as_str) != Some("std") {
                    continue;
                }
                hits.insert(format!(
                    "W12 std: profile={profile} crate={} body={} path={}",
                    body.package,
                    body.name,
                    segs.join("::")
                ));
            }
            for (segs, method) in &body.trait_calls {
                if segs.first().map(String::as_str) == Some("std") {
                    let mut path = segs.join("::");
                    path.push_str("::");
                    path.push_str(method);
                    hits.insert(format!(
                        "W12 std: profile={profile} crate={} body={} path={path}",
                        body.package, body.name
                    ));
                }
            }
        }
    }
    hits.into_iter().collect()
}

/// What a thread returned; its panic goes on in this one.
fn finished<T>(thread: std::thread::ScopedJoinHandle<'_, T>) -> T {
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// One profile of a scan. cargo is asked for one target after the other (it locks the directory); rustc then writes the MIR
/// and the HIR tree of each on threads of their own, and each is read there, into a `Scan` of its own. Those are put
/// together in the order of the targets, so neither what is found nor the place it is first named at depends on which
/// thread was faster.
fn scan_profile(
    ws: &Workspace,
    tc: &Toolchain,
    opts: &Options,
    bootstrap: &str,
    profile: &'static str,
    units: &[Files],
) -> Result<Scan, String> {
    let start = std::time::Instant::now();
    let (read, hir): (Vec<_>, Vec<_>) = std::thread::scope(|on| {
        // The last target first: cargo then builds the crates under it in one go, beside each other. Asked from the
        // front, it builds one of them at a time.
        let mut running: Vec<_> = ws
            .targets
            .iter()
            .zip(units)
            .rev()
            .map(|(t, files)| {
                let asked =
                    ask(ws, tc, opts, bootstrap, t, profile, files).map(std::sync::Arc::new);
                let same = asked.clone();
                let read = on.spawn(move || {
                    let (asked, _place) = (asked?, place());
                    build_mir(&asked, t, profile, files)?;
                    read_target(ws, t, profile, files)
                });
                let hir = opts.hir.then(|| {
                    on.spawn(move || {
                        let (asked, _place) = (same?, place());
                        scan_hir(ws, &asked, t, profile, files)
                    })
                });
                (read, hir)
            })
            .collect();
        running.reverse();
        let (read, hir): (Vec<_>, Vec<_>) = running.into_iter().unzip();
        let read: Vec<Result<Scan, String>> = read.into_iter().map(finished).collect();
        let hir: Vec<_> = hir.into_iter().flatten().map(finished).collect();
        (read, hir)
    });
    // Of several refusals the first is the scan's: the MIR of the targets in their order, then their HIR trees.
    let mut s = Scan::default();
    for part in read {
        s.absorb(part?);
    }
    analyze_width_call_graph(profile, ws, &mut s);
    if let Some(bools) = s.width_build_bools.get(profile).cloned() {
        let adopts = s.width_adopts_values.get(profile).copied();
        let place = format!("hoh-client ({profile}) build_intersection");
        if bools.len() > 1 {
            s.width_env_hits
                .insert((place, "rule=G4 runtime-choice".to_owned()));
        } else if let (Some(value), Some(expected)) = (bools.iter().next(), adopts)
            && *value != expected
        {
            s.width_env_hits
                .insert((place, format!("rule=G4 instantiation {value}")));
        }
    }
    for found in hir {
        let (place, items, hits) = found?;
        for hit in hits {
            s.width_env_hits.insert((place.clone(), hit));
        }
        *s.guard.entry("hir use or extern crate item").or_default() += items;
    }
    s.times.push((profile, start.elapsed()));
    Ok(s)
}

/// Has rustc write the MIR and the dep-info of one target in one profile.
fn build_mir(asked: &Asked, t: &Target, profile: &str, files: &Files) -> Result<(), String> {
    let args = [
        format!(
            "--emit=mir={},dep-info={}",
            files.mir.display(),
            files.dep_info.display()
        ),
        "-Ztrim-diagnostic-paths=false".to_owned(),
        "-Zinline-mir=no".to_owned(),
        "-Zno-codegen".to_owned(),
        // Only for the dep-info: see `env_as_cargo_gave`.
        "-Zchecksum-hash-algorithm=sha256".to_owned(),
    ];
    let what = format!(
        "rustc of {} {} ({profile}) for MIR",
        t.package,
        t.select.join(" ")
    );
    run(asked.rustc(&args), &what)?;
    asked.env_as_cargo_gave(files, &what)
}

/// What the MIR and the dep-info of one target in one profile hold.
fn read_target(
    ws: &Workspace,
    t: &Target,
    profile: &'static str,
    files: &Files,
) -> Result<Scan, String> {
    let mut s = Scan::default();
    if t.package == "hoh-client" {
        check_hoh_client_dep_info(&files.dep_info, &ws.root, profile, &mut s)?;
    }
    // Include potential extern spellings defensively, even though Cargo renames are refused before building.
    let prefixes = ws.family.union(&ws.externs).cloned().collect();
    let members = ws.targets.iter().map(|t| t.krate.clone()).collect();
    let mut r = Reader {
        package: &t.package,
        family: &prefixes,
        members: &members,
        crates: &ws.crates,
        local_heads: BTreeSet::new(),
        local_items: BTreeSet::new(),
        profile,
        scan: &mut s,
        by_body: false,
        last_body: String::new(),
        referred: BTreeSet::new(),
        dumped: BTreeSet::new(),
    };
    // The file is named by a number and gone after the scan, so a refusal says whose it is.
    read_mir(&files.mir, &mut r)
        .map_err(|e| format!("{} {} ({profile}): {e}", t.package, t.select.join(" ")))?;
    Ok(s)
}

/// The HIR tree of one target in one profile: its place, how many `use` and `extern crate` items it has, and the hits.
fn scan_hir(
    ws: &Workspace,
    asked: &Asked,
    t: &Target,
    profile: &str,
    files: &Files,
) -> Result<(String, usize, Vec<String>), String> {
    // The draw-path guard reads these by name too, so their names are kept as ratatui's are.
    let named = |of: &BTreeSet<String>| -> BTreeSet<String> {
        of.iter()
            .cloned()
            .chain(DRAW_PACKAGES.iter().map(|p| p.replace('-', "_")))
            .collect()
    };
    let place = format!("{} {} ({profile})", t.package, t.select.join(" "));
    // rustc stops after printing the tree.
    let mut c = asked.rustc(&["-Zunpretty=hir-tree".to_owned()]);
    let err = std::fs::File::create(&files.hir_stderr).map_err(|e| e.to_string())?;
    let mut child = c
        .stdout(Stdio::piped())
        .stderr(err)
        .spawn()
        .map_err(|e| format!("{place}: hir-tree: {e}"))?;
    let read = read_hir(
        BufReader::new(child.stdout.take().ok_or("hir-tree: no stdout")?),
        &named(&ws.family),
        &named(&ws.externs),
        &place,
        &ws.root,
        &t.package,
    );
    if read.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let (items, hits) = read?;
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!(
            "{place}: rustc -Zunpretty=hir-tree failed ({status}): {}",
            std::fs::read_to_string(&files.hir_stderr).unwrap_or_default()
        ));
    }
    Ok((place, items, hits))
}

fn scan_into(
    ws: &Workspace,
    tc: &Toolchain,
    opts: &Options,
    bootstrap: &str,
    out: &Path,
) -> Result<Scan, String> {
    let units: Vec<Vec<Files>> = opts
        .profiles
        .iter()
        .map(|profile| {
            (0..ws.targets.len())
                .map(|number| Files::of(out, profile, number))
                .collect()
        })
        .collect();
    apart(units.iter().flatten())?;
    for profile in opts.profiles {
        let dir = out.join(profile);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    // The profiles beside each other: cargo locks a target directory per profile. What they found is put together in the
    // order of `opts.profiles`, and of two refusals the first in that order is the scan's.
    let parts: Vec<Result<Scan, String>> = std::thread::scope(|on| {
        let running: Vec<_> = opts
            .profiles
            .iter()
            .zip(&units)
            .map(|(profile, units)| {
                on.spawn(|| scan_profile(ws, tc, opts, bootstrap, profile, units))
            })
            .collect();
        running.into_iter().map(finished).collect()
    });
    let mut s = Scan::default();
    for part in parts {
        s.absorb(part?);
    }
    s.production_edges = production_edges_of(&s);
    // W12(a) is judged on the repository scan in `product`. A synthetic
    // `scan_of` crate is not `no_std`, so a closure there lowers to `std::ops::Fn`.
    if s.width_adopts_values.len() >= 2 {
        let distinct: BTreeSet<bool> = s.width_adopts_values.values().copied().collect();
        if distinct.len() > 1 {
            s.width_env_hits.insert((
                "hoh-client (dev/release) width::ADOPTS_LAST_COLUMN_EXCEPTION".to_owned(),
                format!(
                    "ADOPTS_LAST_COLUMN_EXCEPTION differs across profiles: {:?}",
                    s.width_adopts_values
                ),
            ));
        }
    }
    if !s.refused.is_empty() {
        let all: Vec<String> = s
            .refused
            .iter()
            .map(|(e, at)| format!("{at}: {e}"))
            .collect();
        return Err(all.join("\n"));
    }
    // Rule 5: every computed char is listed, and every listing is found.
    let listed: BTreeSet<(&str, &str)> = opts.computed.iter().map(|(p, b, _)| (*p, *b)).collect();
    let found: BTreeSet<(&str, &str)> = s
        .computed
        .iter()
        .map(|(p, b, _)| (p.as_str(), b.as_str()))
        .collect();
    let unlisted: Vec<String> = s
        .computed
        .iter()
        .filter(|(p, b, _)| !listed.contains(&(p.as_str(), b.as_str())))
        .map(|(p, b, w)| format!("{p} {b}: {w}"))
        .collect();
    if !unlisted.is_empty() {
        return Err(format!(
            "a char made at run time is not listed in COMPUTED_CHARS (its glyphs are not in the inventory): {}",
            unlisted.join("; ")
        ));
    }
    let stale: Vec<String> = listed
        .iter()
        .filter(|l| !found.contains(*l))
        .map(|(p, b)| format!("{p} {b}"))
        .collect();
    if !stale.is_empty() {
        return Err(format!(
            "COMPUTED_CHARS lists sites the code no longer has: {}",
            stale.join("; ")
        ));
    }
    // Synthetic partial graphs enforce refusals too; a locked full scan additionally audits every listed prefix.
    if opts.locked {
        let stale: Vec<_> = EXTERNAL_CONSTS
            .iter()
            .map(|(p, _)| p.join("::"))
            .filter(|p| !s.external_consts.contains(p))
            .collect();
        if !stale.is_empty() {
            return Err(format!(
                "EXTERNAL_CONSTS lists prefixes the code no longer has: {}",
                stale.join("; ")
            ));
        }
    }
    let selected = std::mem::take(&mut s.selected);
    add_border_sets(&mut s.inv, &selected);
    s.selected = selected;
    Ok(s)
}

fn repository() -> PathBuf {
    normal(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

/// The scan of this repository, built once for the tests that read it.
fn product() -> &'static Result<(Workspace, Scan), String> {
    static PRODUCT: OnceLock<Result<(Workspace, Scan), String>> = OnceLock::new();
    PRODUCT.get_or_init(|| scan_repository(true))
}

fn scan_repository(hir: bool) -> Result<(Workspace, Scan), String> {
    let opts = Options {
        profiles: PROFILES,
        target_dir: Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-glyph-mir-product"),
        locked: true,
        bootstrap: None,
        rustc: None,
        computed: COMPUTED_CHARS,
        clean: false,
        hir,
    };
    let start = std::time::Instant::now();
    let got = scan(&repository(), &opts).and_then(|(ws, scan)| {
        let w12 = w12_std_hits(&scan);
        if w12.is_empty() {
            Ok((ws, scan))
        } else {
            Err(w12.join("\n"))
        }
    });
    eprintln!(
        "ui glyph inventory: the product scan took {:?} ({:?})",
        start.elapsed(),
        got.as_ref().map(|(_, s)| &s.times)
    );
    got
}

// ---------------------------------------------------------------------------------------------------------------
// The inventory file

fn code_points(g: &str) -> Vec<String> {
    g.chars().map(|c| format!("{:04X}", u32::from(c))).collect()
}

fn json<T: serde::Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// The list as JSON, one entry a line; built by hand so no map ordering of serde_json decides the text.
fn entries(list: &BTreeMap<String, BTreeSet<String>>) -> String {
    let lines: Vec<String> = list
        .iter()
        .map(|(g, sources)| {
            format!(
                "\n    {{\"glyph\": {}, \"code_points\": {}, \"sources\": {}}}",
                json(g),
                json(&code_points(g)),
                json(sources)
            )
        })
        .collect();
    format!(
        "[{}{}]",
        lines.join(","),
        if lines.is_empty() { "" } else { "\n  " }
    )
}

const DESCRIPTION: &str = "Every non-ASCII glyph of the string, byte-string, C-string and char constants and the \
    allocations in the MIR rustc builds for the production targets of the product crates (every workspace member: \
    hoh-core, hoh-agents, hoh-client, hoh-app), dev and release, and the ratatui border sets that MIR selects (CR-028 \
    §4 rules 4 and 6; DC-M4T07S0d); an over-approximation of what the TUI draws. Generated by the test named in \
    generated_by, never hand-picked; sources name the crate whose MIR holds the constant (included files are \
    constants of the crate that includes them) or the border set; clusters of whitespace or controls only are listed \
    apart as not_glyphs. The width slice checks each glyph against the measured tables.";

fn render(inv: &Inventory) -> String {
    format!(
        "{{\n  \"schema_version\": \"1.0\",\n  \"description\": {},\n  \"generated_by\": {},\n  \"glyphs\": {},\n  \"not_glyphs\": {}\n}}\n",
        json(DESCRIPTION),
        json(ME),
        entries(&inv.glyphs),
        entries(&inv.not_glyphs),
    )
}

/// The differences of a committed inventory file from what the code holds, one line each.
fn differences(inv: &Inventory, committed: &str) -> Vec<String> {
    let parsed: serde_json::Value = match serde_json::from_str(committed) {
        Ok(v) => v,
        Err(e) => return vec![format!("{INVENTORY} is not JSON: {e}")],
    };
    let mut out = Vec::new();
    for (key, list) in [("glyphs", &inv.glyphs), ("not_glyphs", &inv.not_glyphs)] {
        let mut file: BTreeMap<String, (serde_json::Value, serde_json::Value)> = BTreeMap::new();
        for e in parsed[key].as_array().into_iter().flatten() {
            let g = e["glyph"].as_str().unwrap_or_default().to_owned();
            if file
                .insert(g.clone(), (e["code_points"].clone(), e["sources"].clone()))
                .is_some()
            {
                out.push(format!("{key}: {g:?} is listed twice"));
            }
        }
        for (g, sources) in list {
            match file.get(g) {
                None => out.push(format!(
                    "{key}: {g:?} ({}) from {} is not in {INVENTORY}",
                    code_points(g).join(" "),
                    inv.places.get(g).map_or("?", String::as_str)
                )),
                Some((cps, srcs)) => {
                    if *cps != serde_json::json!(code_points(g))
                        || *srcs != serde_json::json!(sources)
                    {
                        out.push(format!(
                            "{key}: {g:?} is listed with other code points or sources"
                        ));
                    }
                }
            }
        }
        for g in file.keys().filter(|g| !list.contains_key(*g)) {
            out.push(format!(
                "{key}: {g:?} is in {INVENTORY} but the code no longer holds it"
            ));
        }
    }
    if out.is_empty() && committed != render(inv) {
        out.push(format!("{INVENTORY} is not in the generated form"));
    }
    out
}

#[test]
fn the_ui_glyph_inventory_is_every_non_ascii_glyph_of_the_production_code_and_its_border_sets() {
    let (ws, s) = product().as_ref().unwrap();
    for krate in PRODUCT_CRATES {
        assert!(
            ws.members.contains(&(*krate).to_owned()),
            "{krate}: {:?}",
            ws.members
        );
    }
    eprintln!(
        "ui glyph inventory: the completeness guard classified {:?}",
        s.guard
    );
    let inv = &s.inv;
    // The plain border set the dialogs draw (`tui::canvas::panel`) is in it.
    for g in ["┌", "┐", "└", "┘", "─", "│"] {
        assert!(inv.glyphs[g].contains("border:PLAIN"), "{g}");
    }
    let root = repository();
    let committed = std::fs::read_to_string(root.join(INVENTORY)).unwrap_or_default();
    let problems = differences(inv, &committed);
    if !problems.is_empty() {
        let fresh = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-glyphs.json");
        std::fs::write(&fresh, render(inv)).unwrap();
        panic!(
            "the UI glyph inventory differs from the code:\n{}\nThe generated file is {}: review it, then copy it to {INVENTORY}.",
            problems.join("\n"),
            fresh.display()
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Synthetic workspaces

/// The crates of every synthetic workspace: one `RUSTC_BOOTSTRAP` value for all of them, so they share one target
/// directory without cargo rebuilding the dependencies between them (cargo rebuilds a build script when the value
/// changes).
const SCRATCH_CRATES: &str = "k,a,b,shim,tool,hoh_core,hoh_agents,hoh_client,hoh_app,hoh_width";
const RATATUI_DEPENDENCY: &str =
    "ratatui = { version = \"0.30.2\", default-features = false, features = [\"crossterm\"] }\n";

/// `files` written into a workspace of their own under the test's tmp dir (removed when dropped), with this
/// repository's lock file so cargo resolves offline to the locked versions: unless given, a root `Cargo.toml` naming
/// as members the directories that hold a `src/` or a `Cargo.toml`, and a package `Cargo.toml` for each, named after
/// its directory and depending on ratatui when one of its files names it.
fn scratch(files: &[(&str, &str)]) -> Result<tempfile::TempDir, String> {
    let io = |e: std::io::Error| e.to_string();
    let dir = tempfile::Builder::new()
        .prefix("ui-glyph-inventory-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .map_err(io)?;
    let mut members = BTreeSet::new();
    for (path, text) in files {
        let at = dir.path().join(path);
        std::fs::create_dir_all(parent(&at)).map_err(io)?;
        std::fs::write(&at, text).map_err(io)?;
        if let Some((member, _)) = path.split_once("/src/") {
            members.insert(member.to_owned());
        }
        if let Some(member) = path.strip_suffix("/Cargo.toml") {
            members.insert(member.to_owned());
        }
    }
    std::fs::copy(
        repository().join("Cargo.lock"),
        dir.path().join("Cargo.lock"),
    )
    .map_err(io)?;
    let given = |p: &str| files.iter().any(|(f, _)| *f == p);
    if !given("Cargo.toml") {
        let manifest = format!(
            "[workspace]\nresolver = \"3\"\nmembers = {}\n",
            json(&members)
        );
        std::fs::write(dir.path().join("Cargo.toml"), manifest).map_err(io)?;
    }
    for m in &members {
        let manifest = format!("{m}/Cargo.toml");
        if !given(&manifest) {
            let name = m.rsplit('/').next().unwrap_or(m);
            let uses = files
                .iter()
                .any(|(f, t)| f.starts_with(&format!("{m}/")) && t.contains("ratatui"));
            let text = format!(
                "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\n{}",
                if uses { RATATUI_DEPENDENCY } else { "" }
            );
            std::fs::write(dir.path().join(manifest), text).map_err(io)?;
        }
    }
    Ok(dir)
}

fn scratch_options(profiles: &'static [&'static str]) -> Options {
    Options {
        profiles,
        target_dir: Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-glyph-mir-scratch"),
        locked: false,
        bootstrap: Some(SCRATCH_CRATES.to_owned()),
        rustc: None,
        computed: &[],
        clean: true,
        hir: true,
    }
}

/// The scan of a synthetic workspace, in the dev profile.
/// One synthetic scan at a time: they share a target directory, and each cleans its path packages first.
static SCRATCH: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn scan_of(files: &[(&str, &str)], opts: &Options) -> Result<Scan, String> {
    let dir = scratch(files)?;
    let _one = SCRATCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    scan(dir.path(), opts).map(|(_, s)| s)
}

fn inventory_of(files: &[(&str, &str)]) -> Result<Inventory, String> {
    scan_of(files, &scratch_options(&["dev"])).map(|s| s.inv)
}

fn glyphs_of(files: &[(&str, &str)]) -> Result<Vec<String>, String> {
    inventory_of(files).map(|inv| inv.glyphs.into_keys().collect())
}

/// The border sets an inventory holds glyphs of, by the name its sources give them.
fn border_sources(inv: &Inventory) -> BTreeSet<String> {
    inv.glyphs
        .values()
        .flatten()
        .filter_map(|s| s.strip_prefix("border:"))
        .map(str::to_owned)
        .collect()
}

fn every_border_type_name() -> BTreeSet<String> {
    every_border_type().iter().map(|b| b.to_string()).collect()
}

/// The named sets of `symbols::border` that hold a non-ASCII glyph (EMPTY is spaces only).
fn every_named_set_name() -> BTreeSet<String> {
    Selection::EveryNamed
        .sets()
        .into_iter()
        .filter(|(_, s)| {
            [
                s.top_left,
                s.top_right,
                s.bottom_left,
                s.bottom_right,
                s.vertical_left,
                s.vertical_right,
                s.horizontal_top,
                s.horizontal_bottom,
            ]
            .iter()
            .any(|g| !g.is_ascii())
        })
        .map(|(n, _)| n)
        .collect()
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

// ---------------------------------------------------------------------------------------------------------------
// The product, the table and the inventory file

#[test]
fn a_fixed_message_of_another_crate_that_the_tui_draws_is_in_the_inventory() {
    // The reviewer's case (M4T07S0-202): hoh-core's restore_project refuses a configured prompt file with a fixed
    // message, and the settings view draws it as its notice (`恢复失败：{error}`, tui/settings.rs). The configured
    // path is not a builtin one, so the call returns before it touches the file system.
    let error =
        hoh_core::prompt_files::restore_project(Path::new("."), "developer", Some("custom.md"))
            .unwrap_err();
    let message = format!("恢复失败：{error}");
    assert!(message.contains("约定路径"), "{message}");
    let (_, s) = product().as_ref().unwrap();
    let missing: Vec<&str> = message
        .graphemes(true)
        .filter(|g| !g.is_ascii() && !s.inv.glyphs.contains_key(*g))
        .collect();
    assert_eq!(missing, Vec::<&str>::new(), "{message}");
}

#[test]
fn a_glyph_new_to_the_code_or_gone_from_it_is_a_difference_from_the_inventory() {
    let before = inventory_of(&[("k/src/lib.rs", "pub const A: &str = \"↑\u{2028}\";")]).unwrap();
    let file = render(&before);
    assert_eq!(differences(&before, &file), Vec::<String>::new());
    assert_eq!(before.not_glyphs.keys().collect::<Vec<_>>(), ["\u{2028}"]);
    let added = inventory_of(&[(
        "k/src/lib.rs",
        "pub const A: &str = \"↑\u{2028}\"; pub const B: char = '↓';",
    )])
    .unwrap();
    let problems = differences(&added, &file);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("\"↓\" (2193) from k (dev) B is not in"),
        "{problems:?}"
    );
    let dropped = inventory_of(&[("k/src/lib.rs", "pub const A: &str = \"\u{2028}\";")]).unwrap();
    let problems = differences(&dropped, &file);
    assert_eq!(
        problems,
        [format!(
            "glyphs: \"↑\" is in {INVENTORY} but the code no longer holds it"
        )]
    );
}

/// The MIR of a ratatui package's lib, by body (`body:<name>` sources), and its file (the caller removes it).
fn ratatui_mir(
    package: &str,
    tc: &Toolchain,
    target: &Path,
) -> Result<(PathBuf, Inventory), String> {
    let krate = package.replace('-', "_");
    // A fresh path each time, so cargo runs rustc again (see `scan`).
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let mir = target.join(format!("{package}-{}-{nonce}.mir", std::process::id()));
    let mut c = Command::new(&tc.cargo);
    c.current_dir(repository())
        .args([
            "rustc",
            "--quiet",
            "--offline",
            "--locked",
            "-p",
            package,
            "--lib",
        ])
        .arg("--target-dir")
        .arg(target)
        .args(["--", "--cap-lints=allow"])
        .arg(format!("--emit=mir={}", mir.display()))
        .args([
            "-Ztrim-diagnostic-paths=false",
            "-Zinline-mir=no",
            "-Zno-codegen",
        ])
        .env("RUSTC", &tc.rustc)
        .env(
            "RUSTC_BOOTSTRAP",
            "ratatui,ratatui_core,ratatui_widgets,ratatui_crossterm",
        )
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER");
    run(c, &format!("cargo rustc -p {package} for MIR"))?;
    let mut s = Scan::default();
    let none = BTreeSet::new();
    let mut r = Reader {
        package: &krate,
        family: &none,
        members: &none,
        crates: &none,
        local_heads: BTreeSet::new(),
        local_items: BTreeSet::new(),
        profile: "dev",
        scan: &mut s,
        by_body: true,
        last_body: String::new(),
        referred: BTreeSet::new(),
        dumped: BTreeSet::new(),
    };
    read_mir(&mir, &mut r)?;
    Ok((mir, s.inv))
}

/// The source file a MIR body of a package is in: an impl's location says it, else the longest prefix of its module
/// path that names a file (`a::b` is `src/a/b.rs` or `src/a/b/mod.rs`, the root `src/lib.rs`).
fn body_file(dir: &Path, body: &str) -> String {
    if let Some(at) = body.split("<impl at ").nth(1)
        && let Some((file, _)) = at.split_once(':')
    {
        return Path::new(file)
            .strip_prefix(dir)
            .map_or_else(|_| file.to_owned(), |p| p.display().to_string());
    }
    let segs: Vec<&str> = body
        .split("::")
        .take_while(|s| s.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .collect();
    for n in (1..=segs.len()).rev() {
        let module = segs[..n].join("/");
        for file in [format!("src/{module}.rs"), format!("src/{module}/mod.rs")] {
            if dir.join(&file).is_file() {
                return file;
            }
        }
    }
    "src/lib.rs".to_owned()
}

#[test]
fn the_ratatui_table_cites_the_locked_sources() {
    // Each cited file is in the locked package, and the compiled code (MIR, dev) of the files of an item drawing
    // nothing holds no non-ASCII constant but those NOT_DRAWN declares. The named border sets are the compiled
    // crate's `symbols::border` constants of type `Set`; the BorderType variants are checked at compile time
    // (`every_border_type`).
    let tc = toolchain().unwrap();
    verify(&tc.rustc).unwrap();
    let meta = cargo_metadata(&repository(), &tc, true).unwrap();
    let packages: BTreeMap<String, (String, PathBuf)> = meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let name = p["name"].as_str().unwrap().to_owned();
            (
                format!("{name}-{}", p["version"].as_str().unwrap()),
                (
                    name,
                    parent(Path::new(p["manifest_path"].as_str().unwrap())),
                ),
            )
        })
        .collect();
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-glyph-mir-ratatui");
    let mut held: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut read: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut problems = Vec::new();
    for (key, draws, files) in RATATUI {
        if files.is_empty() {
            problems.push(format!("{key:?} cites no source"));
        }
        for cited in *files {
            let (package, file) = cited.split_once('/').unwrap();
            let (name, dir) = packages
                .get(package)
                .unwrap_or_else(|| panic!("{cited}: {package} is not locked"));
            assert!(dir.join(file).is_file(), "{cited}: no such file");
            if *draws != Draws::Nothing || read.contains_key(package) {
                continue;
            }
            let (mir, inv) = ratatui_mir(name, &tc, &target).unwrap();
            for (g, sources) in inv.glyphs.iter().chain(&inv.not_glyphs) {
                for body in sources.iter().filter_map(|s| s.strip_prefix("body:")) {
                    held.entry(format!("{package}/{}", body_file(dir, body)))
                        .or_default()
                        .insert(g.clone());
                }
            }
            read.insert(package.to_owned(), mir);
        }
    }
    for (key, draws, files) in RATATUI {
        for cited in files.iter().filter(|_| *draws == Draws::Nothing) {
            let measured: BTreeSet<String> = NOT_DRAWN
                .iter()
                .filter(|(file, ..)| file == cited)
                .flat_map(|(_, literals, _)| literals.iter().map(|l| (*l).to_owned()))
                .collect();
            let found = held.get(*cited).cloned().unwrap_or_default();
            if found != measured {
                problems.push(format!(
                    "{key:?} draws nothing, but the compiled {cited} holds the non-ASCII constants {found:?} (declared not drawn: {measured:?})"
                ));
            }
        }
    }
    assert_eq!(problems, Vec::<String>::new());
    // The named border sets.
    let (name, _) = &packages["ratatui-core-0.1.2"];
    let mir = match read.get("ratatui-core-0.1.2") {
        Some(m) => m.clone(),
        None => ratatui_mir(name, &tc, &target).unwrap().0,
    };
    let text = std::fs::read_to_string(&mir).unwrap();
    for file in read.values().chain([&mir]) {
        let _ = std::fs::remove_file(file);
    }
    let consts: BTreeSet<String> = text
        .lines()
        .filter_map(|l| l.strip_prefix("const symbols::border::"))
        .filter_map(|l| l.split_once(": symbols::border::Set<"))
        .map(|(n, _)| n.to_owned())
        .collect();
    assert_eq!(consts, names(&NAMED_SETS));
}

#[test]
fn the_paths_of_one_ratatui_item_name_one_item() {
    // Each entry's paths are the paths rustc prints for one item: the code below compiles only if they are.
    fn same<T>(x: T) -> T {
        x
    }
    let _: fn(ratatui::prelude::Line<'static>) -> ratatui::text::Line<'static> = same;
    let _: fn(ratatui::prelude::Span<'static>) -> ratatui::text::Span<'static> = same;
    let _: fn(ratatui::prelude::Rect) -> ratatui::layout::Rect = same;
    let _: fn(ratatui::prelude::Position) -> ratatui::layout::Position = same;
    let _: fn(ratatui::prelude::Constraint) -> ratatui::layout::Constraint = same;
    let _: fn(ratatui::prelude::Layout) -> ratatui::layout::Layout = same;
    let _: fn(ratatui::prelude::Style) -> ratatui::style::Style = same;
    let _: fn(ratatui::prelude::Modifier) -> ratatui::style::Modifier = same;
    let _: fn(ratatui::prelude::Color) -> ratatui::style::Color = same;
    let _: fn(ratatui::prelude::Buffer) -> ratatui::buffer::Buffer = same;
    let _: fn(
        ratatui::prelude::CrosstermBackend<std::io::Stdout>,
    ) -> ratatui::backend::CrosstermBackend<std::io::Stdout> = same;
    struct Z;
    impl ratatui::prelude::Widget for Z {
        fn render(self, _: ratatui::layout::Rect, _: &mut ratatui::buffer::Buffer) {}
    }
    fn widget<W: ratatui::widgets::Widget>(_: W) {}
    widget(Z);
}

// ---------------------------------------------------------------------------------------------------------------
// Literals, crates and modules as the compiler builds them

#[test]
fn literals_are_decoded_and_comments_and_documentation_are_not_literals() {
    let src = r####"
        // ① line comment
        /* ② block /* ③ nested */ still ④ */
        /// ⑤ doc comment
        pub const A: &str = "↑ \u{2193} \x41 tab\t";
        pub const B: &str = r#"→ "quoted" ←"#;
        pub const C: &[u8] = b"\xe2\x94\x80";
        pub const D: char = '│';
        pub const E: char = '\u{2026}';
        pub const F: &str = "line \
                         continued ·";
        pub const G: &str = r##"★ "# still inside"##;
        pub const H: u8 = b'\'';
        pub static I: &core::ffi::CStr = c"é";
        #[doc = "⑥ outer doc attribute"]
        pub const J: &str = "\u{301}";
        pub const K: &str = concat!("←", 'x');
    "####;
    assert_eq!(
        glyphs_of(&[("k/src/lib.rs", src)]).unwrap(),
        ["·", "é", "\u{301}", "…", "←", "↑", "→", "↓", "─", "│", "★"].map(str::to_owned)
    );
}

#[test]
fn char_constants_are_told_from_lifetimes_and_labels() {
    let src = "pub fn f<'a>(x: &'a str) -> (&'a str, [char; 3]) { 'outer: loop { break 'outer; } (x, ['✓', '\\'', 'a']) }";
    assert_eq!(glyphs_of(&[("k/src/lib.rs", src)]).unwrap(), ["✓"]);
}

#[test]
fn every_workspace_member_is_scanned_and_a_glyph_keeps_the_crate_it_comes_from() {
    let files = [
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\n    \"crates/hoh-core\",\n    \"crates/hoh-client\",\n]\n",
        ),
        (
            "crates/hoh-core/src/lib.rs",
            "pub mod prompt_files; pub const CORE: &str = \"↑\";",
        ),
        (
            "crates/hoh-core/src/prompt_files.rs",
            "pub fn restore() -> &'static str { \"约定路径\" } #[cfg(test)] mod tests;",
        ),
        (
            "crates/hoh-core/src/prompt_files/tests.rs",
            "const T: &str = \"①\";",
        ),
        (
            "crates/hoh-client/src/lib.rs",
            "pub const CLIENT: &str = \"↑\";",
        ),
        (
            "crates/hoh-client/src/main.rs",
            "mod cli; fn main() { let _ = cli::C; }",
        ),
        ("crates/hoh-client/src/cli.rs", "pub const C: &str = \"↓\";"),
        ("crates/hoh-client/tests/it.rs", "const I: &str = \"②\";"),
        ("crates/hoh-client/build.rs", "fn main() { let _ = \"③\"; }"),
        ("crates/other/src/lib.rs", "pub const O: &str = \"④\";"),
    ];
    let inv = inventory_of(&files).unwrap();
    assert_eq!(
        inv.glyphs.keys().collect::<Vec<_>>(),
        ["↑", "↓", "定", "径", "约", "路"]
    );
    let sources = |g: &str| inv.glyphs[g].iter().cloned().collect::<Vec<_>>();
    assert_eq!(sources("↑"), ["literal:hoh-client", "literal:hoh-core"]);
    assert_eq!(sources("路"), ["literal:hoh-core"]);
    assert_eq!(sources("↓"), ["literal:hoh-client"]);
    // A glob member is cargo's to expand: every crate it matches is scanned.
    let inv = inventory_of(&[
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\n",
        ),
        ("crates/a/src/lib.rs", "pub const A: &str = \"↑\";"),
        (
            "crates/b/src/main.rs",
            "fn main() { std::hint::black_box(\"↓\"); }",
        ),
    ])
    .unwrap();
    assert_eq!(inv.glyphs.keys().collect::<Vec<_>>(), ["↑", "↓"]);
    let refuse = |files: &[(&str, &str)], why: &str| {
        let e = inventory_of(files).unwrap_err();
        assert!(e.contains(why), "{e}");
    };
    // A workspace without members: cargo refuses it (with the resolve it reads, before the scan's own check).
    refuse(
        &[("Cargo.toml", "[workspace]\nresolver = \"3\"\n")],
        "the workspace has no members",
    );
    // A member with no target at all: cargo refuses it, and so does the scan.
    refuse(
        &[
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"crates/a\"]\n",
            ),
            (
                "crates/a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
            ),
            ("crates/a/lib/other.rs", "const X: u8 = 0;"),
        ],
        "cargo metadata of",
    );
    // A member with targets but none of them production.
    refuse(
        &[
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"crates/a\"]\n",
            ),
            (
                "crates/a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[[test]]\nname = \"t\"\npath = \"t.rs\"\n",
            ),
            ("crates/a/t.rs", "const X: u8 = 0;"),
        ],
        "no lib, bin or proc-macro target",
    );
    // Code that does not compile is refused, with rustc's message.
    refuse(&[("k/src/lib.rs", "pub const X: &str = \"①\"")], "failed");
}

#[test]
fn test_only_items_and_modules_are_not_compiled_and_production_modules_are() {
    let lib = r#"
        pub mod ui;
        #[cfg(test)]
        mod tests;
        #[cfg(test)]
        #[derive(Debug)]
        pub(crate) enum Key { Up = { let _ = "①"; 0 } }
        #[cfg(all(test, unix))]
        fn helper() -> &'static str { "②" }
        #[cfg(not(test))]
        pub const SHOWN: &str = "↑";
        #[cfg(any(test, debug_assertions))]
        pub const DEBUG: &str = "↓";
        pub fn pick(x: Option<u8>) -> &'static str {
            match x {
                #[cfg(not(test))]
                None => "→",
                #[cfg(test)]
                None => "③",
                #[cfg(test)]
                Some(0) => { "④" }
                Some(_) => "←",
            }
        }
        #[cfg(test)]
        mod inline { const X: &str = "⑤"; }
        pub mod input { pub mod guard; #[cfg(test)] mod tests; pub mod deep { pub mod x; } }
    "#;
    let files = [
        ("k/src/lib.rs", lib),
        ("k/src/ui.rs", "mod parts; pub const T: &str = \"·\";"),
        (
            "k/src/ui/parts.rs",
            "pub const P: &str = \"…\"; #[cfg(test)] mod tests;",
        ),
        (
            "k/src/ui/parts/tests.rs",
            "const Q: &str = \"⑥\"; mod deeper;",
        ),
        ("k/src/ui/parts/tests/deeper.rs", "const R: &str = \"⑦\";"),
        ("k/src/tests.rs", "const S: &str = \"⑧\";"),
        ("k/src/input/guard.rs", "pub const G: &str = \"α\";"),
        ("k/src/input/tests.rs", "const T: &str = \"⑨\";"),
        ("k/src/input/deep/x.rs", "pub const X: &str = \"β\";"),
    ];
    assert_eq!(
        glyphs_of(&files).unwrap(),
        ["·", "α", "β", "…", "←", "↑", "→", "↓"].map(str::to_owned)
    );
    // A file whose inner attribute makes it test-only, and the modules it declares.
    let files = [
        ("k/src/lib.rs", "mod helpers; pub const P: &str = \"↑\";"),
        (
            "k/src/helpers.rs",
            "#![cfg(test)]\nconst T: &str = \"①\"; mod more;",
        ),
        ("k/src/helpers/more.rs", "const M: &str = \"②\";"),
    ];
    assert_eq!(glyphs_of(&files).unwrap(), ["↑"]);
}

#[test]
fn both_profiles_are_read_so_code_under_debug_assertions_either_way_is_seen() {
    let files = [(
        "k/src/lib.rs",
        "#[cfg(debug_assertions)] pub const D: &str = \"↑\"; #[cfg(not(debug_assertions))] pub const R: &str = \"↓\";",
    )];
    let dev = scan_of(&files, &scratch_options(&["dev"])).unwrap();
    assert_eq!(dev.inv.glyphs.keys().collect::<Vec<_>>(), ["↑"]);
    let both = scan_of(&files, &scratch_options(PROFILES)).unwrap();
    assert_eq!(both.inv.glyphs.keys().collect::<Vec<_>>(), ["↑", "↓"]);
}

#[test]
fn border_sets_come_from_ratatui_by_the_item_the_code_uses() {
    let plain = glyphs_of(&[("k/src/lib.rs", "use ratatui::widgets::{Block, Borders}; pub fn b() -> Block<'static> { Block::new().borders(Borders::ALL) }")]).unwrap();
    assert_eq!(plain, ["─", "│", "┌", "┐", "└", "┘"]);
    let rounded = glyphs_of(&[("k/src/lib.rs", "use ratatui::widgets::{Block, BorderType}; pub fn b() -> Block<'static> { Block::new().border_type(BorderType::Rounded) }")]).unwrap();
    assert_eq!(rounded, ["─", "│", "╭", "╮", "╯", "╰"]);
    let double = glyphs_of(&[(
        "k/src/lib.rs",
        "use ratatui::symbols::border; pub fn s() -> border::Set<'static> { border::DOUBLE }",
    )])
    .unwrap();
    assert_eq!(double, ["═", "║", "╔", "╗", "╚", "╝"]);
    assert_eq!(
        glyphs_of(&[(
            "k/src/lib.rs",
            "use ratatui::widgets::Block; pub fn b() -> Block<'static> { Block::new() }"
        )])
        .unwrap(),
        Vec::<String>::new()
    );
    let sets = |src: &str| border_sources(&inventory_of(&[("k/src/lib.rs", src)]).unwrap());
    assert_eq!(
        sets(
            "use ratatui::widgets::Block; pub fn b() -> Block<'static> { Block::default().borders(ratatui::border!(TOP, LEFT)) }"
        ),
        names(&["Plain"])
    );
    assert_eq!(
        sets("use ratatui::widgets::BorderType::{self, Thick}; pub fn b() -> BorderType { Thick }"),
        every_border_type_name()
    );
    let refuse = |src: &str, why: &str| {
        let e = glyphs_of(&[("k/src/lib.rs", src)]).unwrap_err();
        assert!(e.contains(why), "{e}");
    };
    refuse(
        "pub fn f() -> impl Sized { ratatui::widgets::Tabs::new(Vec::<&str>::new()) }",
        "ratatui::widgets::Tabs",
    );
    refuse(
        "pub fn f() -> &'static str { ratatui::symbols::border::QUADRANT_BLOCK }",
        "an unknown border::QUADRANT_BLOCK",
    );
    refuse(
        "pub fn f(b: ratatui::widgets::Block<'static>) -> ratatui::widgets::Block<'static> { b.merge_borders(ratatui::symbols::merge::MergeStrategy::Exact) }",
        "merged borders",
    );
}

// ---------------------------------------------------------------------------------------------------------------
// The closures of DC-M4T07S0d: the pinned toolchain, the completeness guard, computed chars, printed names

#[test]
fn a_rustc_other_than_the_pinned_one_refuses_the_scan() {
    let vv = "rustc 1.99.1 (58cf8f9c3 2026-10-13)\nbinary: rustc\nrelease: 1.99.1\n";
    assert_eq!(check_toolchain(vv, "1.99.1", None), Ok(()));
    let env = r#"{"probes": {"rustc": {"text": "rustc 1.99.1 (58cf8f9c3 2026-10-13)"}}}"#;
    assert_eq!(check_toolchain(vv, "1.99.1", Some(env)), Ok(()));
    let other = "rustc 1.98.0 (aaaaaaaaa 2026-08-01)\nbinary: rustc\nrelease: 1.98.0\n";
    let e = check_toolchain(other, "1.99.1", None).unwrap_err();
    assert!(
        e.contains("rustc 1.98.0 is not the pinned toolchain 1.99.1"),
        "{e}"
    );
    let stale = r#"{"probes": {"rustc": {"text": "rustc 1.99.0 (bbbbbbbbb 2026-09-01)"}}}"#;
    let e = check_toolchain(vv, "1.99.1", Some(stale)).unwrap_err();
    assert!(e.contains("the environment description recorded"), "{e}");
    assert_eq!(pinned_channel(&repository()), Ok("1.99.1".to_owned()));
    // The scan asks the rustc it builds with, before it builds anything.
    let dir = tempfile::Builder::new()
        .prefix("ui-glyph-fake-rustc-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let fake = dir.path().join("rustc");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\nprintf '{}'\n", other.replace('\n', "\\n")),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&fake).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&fake, perms).unwrap();
    let mut opts = scratch_options(&["dev"]);
    opts.rustc = Some(fake);
    let e = scan_of(&[("k/src/lib.rs", "pub const A: &str = \"↑\";")], &opts).unwrap_err();
    assert!(e.contains("is not the pinned toolchain"), "{e}");
}

/// A MIR file of the given lines, read as the scan reads one.
fn read_text(mir: &str) -> Result<Scan, String> {
    let dir = tempfile::Builder::new()
        .prefix("ui-glyph-mir-text-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .map_err(|e| e.to_string())?;
    let file = dir.path().join("x.mir");
    std::fs::write(&file, mir).map_err(|e| e.to_string())?;
    let family = names(&["ratatui"]);
    let mut s = Scan::default();
    let mut r = Reader {
        package: "k",
        family: &family,
        members: &BTreeSet::new(),
        crates: &names_of_standard_crates(),
        local_heads: BTreeSet::new(),
        local_items: BTreeSet::new(),
        profile: "dev",
        scan: &mut s,
        by_body: false,
        last_body: String::new(),
        referred: BTreeSet::new(),
        dumped: BTreeSet::new(),
    };
    read_mir(&file, &mut r)?;
    Ok(s)
}

#[test]
fn a_mir_form_the_scan_does_not_classify_refuses_it() {
    let body = |line: &str| {
        format!(
            "fn f() -> () {{\n    let mut _0: ();\n\n    bb0: {{\n{line}\n        return;\n    }}\n}}\n"
        )
    };
    // What the guard classifies: the text of strings, byte strings, chars, C strings and allocations is read.
    let s = read_text(&format!(
        "// WARNING: This output format is intended for human consumers only\n{}\nalloc1 (size: 4, align: 1) {{\n    c3 a7 00 ff                                     │ ....\n}}\n\nalloc2 (size: 8, align: 8) {{\n    00 ca 9a 3b __ __ __ __                         │ ...;░░░░\n}}\n",
        body("        _1 = (const \"→\", const '↓', const b\"\\xe2\\x94\\x80\", const Slice { alloc_id: alloc1, meta: 3 }: &CStr, const {alloc2: &u64}, const -1_i32, const +Inf_f64, const ZeroSized: ());")
    ))
    .unwrap();
    assert_eq!(
        s.inv.glyphs.keys().collect::<Vec<_>>(),
        ["ç", "→", "↓", "─"]
    );
    for form in [
        "text constant",
        "byte string constant",
        "allocation constant",
        "number constant",
        "zero-sized constant",
        "allocation",
        "allocation of other data",
    ] {
        assert!(s.guard.contains_key(form), "{form}: {:?}", s.guard);
    }
    // What it does not: each refuses the scan.
    for (mir, why) in [
        (
            body("        _1 = const %unknown;"),
            "a constant form the scan does not classify",
        ),
        (
            body("        _1 = const {transmute(0x00002193): char};"),
            "printed as raw bits",
        ),
        (
            body("        Unheard(_1);"),
            "a MIR body line the scan does not classify",
        ),
        (
            body("        _1 = const \"\\q\";"),
            "an escape the scan does not know",
        ),
        (
            "something rustc never printed\n".to_owned(),
            "a MIR line the scan does not classify",
        ),
        (
            "alloc3 (mystery: 1) {\n}\n".to_owned(),
            "an allocation header the scan does not classify",
        ),
        (
            "alloc3 (size: 1, align: 1) {\n    zz │ .\n}\n".to_owned(),
            "an allocation byte the scan does not classify",
        ),
        (
            "fn f() -> () {\n    let _0: ();\n".to_owned(),
            "ends inside a body",
        ),
        (
            "const I: &CStr = const Slice { alloc_id: alloc1, meta: 3 }: &CStr;\n".to_owned(),
            "constants refer to allocations the MIR dump does not hold ([\"alloc1\"])",
        ),
    ] {
        let e = read_text(&mir).unwrap_err();
        assert!(e.contains(why), "{mir}: {e}");
    }
    // rustc prints such a const item on one line and holds no dump of its bytes.
    let e = glyphs_of(&[("k/src/lib.rs", "pub const I: &core::ffi::CStr = c\"é\";")]).unwrap_err();
    assert!(
        e.contains("constants refer to allocations the MIR dump does not hold"),
        "{e}"
    );
}

#[test]
fn a_char_made_at_run_time_is_listed_or_refuses_the_scan() {
    let files = [(
        "k/src/lib.rs",
        "pub fn a(x: u32) -> Option<char> { char::from_u32(x) }\npub fn b(x: u8) -> char { x as char }\npub fn c(x: u32) -> Option<char> { char::from_digit(x, 10) }\npub fn d(x: u8) -> char { char::from(x) }\npub fn e(x: u32) -> Option<char> { char::try_from(x).ok() }\npub fn f(x: Option<u32>) -> Option<char> { x.and_then(char::from_u32) }\n",
    )];
    let e = scan_of(&files, &scratch_options(&["dev"])).unwrap_err();
    for site in [
        "k a: char::from_u32",
        "k b: a cast to char",
        "k c: char::from_u32",
        "k d: char::from or",
        "k e: char::from or",
        "k f: char::from_u32",
    ] {
        assert!(e.contains(site), "{site}: {e}");
    }
    const LISTED: &[(&str, &str, &str)] = &[
        ("k", "a", "a"),
        ("k", "b", "b"),
        ("k", "c", "c"),
        ("k", "d", "d"),
        ("k", "e", "e"),
        ("k", "f", "f"),
    ];
    let mut opts = scratch_options(&["dev"]);
    opts.computed = LISTED;
    assert!(scan_of(&files, &opts).is_ok());
    let mut opts = scratch_options(&["dev"]);
    opts.computed = &[("k", "gone", "a site the code no longer has")];
    let e = scan_of(&[("k/src/lib.rs", "pub const A: &str = \"↑\";")], &opts).unwrap_err();
    assert!(
        e.contains("COMPUTED_CHARS lists sites the code no longer has: k gone"),
        "{e}"
    );
}

#[test]
fn a_name_that_would_print_a_ratatui_item_under_another_path_refuses_the_scan() {
    // rustc prints an item by its shortest visible path: a member's re-export (`a::G`) or an `extern crate` alias
    // (`tt::widgets::Gauge`) would print a ratatui item under a path that does not start at a ratatui crate.
    let two = |a: &'static str, b: &'static str| -> [(&'static str, &'static str); 4] {
        [
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"a\", \"b\"]\n",
            ),
            ("a/src/lib.rs", a),
            (
                "b/Cargo.toml",
                "[package]\nname = \"b\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\na = { path = \"../a\" }\n",
            ),
            ("b/src/lib.rs", b),
        ]
    };
    for (name, files, why) in [
        (
            "a renamed re-export",
            two(
                "pub use ratatui::widgets::Gauge as G;",
                "pub fn g() -> a::G<'static> { a::G::default().ratio(1.0) }",
            ),
            "a re-export of ratatui",
        ),
        (
            "a re-export under its own name",
            two(
                "pub use ratatui::symbols::DOT;",
                "pub fn g() -> &'static str { a::DOT }",
            ),
            "a re-export of ratatui",
        ),
        (
            "a glob re-export",
            two(
                "pub use ratatui::widgets::*;",
                "pub fn g() -> a::Gauge<'static> { a::Gauge::default() }",
            ),
            "a re-export of ratatui",
        ),
        (
            "a re-exported crate",
            two(
                "pub extern crate ratatui;",
                "pub fn g() -> a::ratatui::widgets::Gauge<'static> { a::ratatui::widgets::Gauge::default() }",
            ),
            "an extern crate that renames or re-exports a ratatui crate",
        ),
        (
            "a re-export made by a macro",
            two(
                "macro_rules! m { ($v:vis) => { $v use ratatui::widgets::Gauge as G; } } m!(pub);",
                "pub fn g() -> a::G<'static> { a::G::default() }",
            ),
            "a re-export of ratatui",
        ),
    ] {
        let e = inventory_of(&files).map(|i| i.glyphs.into_keys().collect::<Vec<_>>());
        assert!(e.as_ref().is_err_and(|e| e.contains(why)), "{name}: {e:?}");
    }
    let e = glyphs_of(&[(
        "k/src/lib.rs",
        "extern crate ratatui as tt; pub fn g() -> impl Sized { tt::widgets::Gauge::default() }",
    )])
    .unwrap_err();
    assert!(
        e.contains("an extern crate that renames or re-exports a ratatui crate"),
        "{e}"
    );
    // What rustc prints under the crate's own name is read as any ratatui path: an import, a private use of a
    // ratatui item, an extern crate alias of another crate.
    assert_eq!(
        glyphs_of(&[(
            "k/src/lib.rs",
            "extern crate std as other; use ratatui::widgets::Block as B; pub fn g() -> B<'static> { let _ = other::mem::size_of::<u8>(); B::bordered() }",
        )]),
        Ok(["─", "│", "┌", "┐", "└", "┘"].map(str::to_owned).to_vec())
    );
}

#[test]
fn a_dependency_that_reaches_ratatui_refuses_the_scan() {
    // A crate other than ratatui that depends on a ratatui crate draws glyphs from its own code, which product MIR
    // does not show, and could re-export ratatui's items under its own name (`shim::ratatui::Gauge`).
    let with = |shim_dependencies: &str| {
        let shim = format!(
            "[package]\nname = \"shim\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\n{shim_dependencies}"
        );
        let files = [
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"k\"]\nexclude = [\"shim\", \"ratatui-fake\"]\n",
            ),
            (
                "k/Cargo.toml",
                "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nshim = { path = \"../shim\" }\n",
            ),
            ("k/src/lib.rs", "pub fn f() -> shim::Gauge { shim::Gauge }"),
            ("shim/Cargo.toml", shim.as_str()),
            ("shim/src/lib.rs", "pub struct Gauge;"),
            (
                "ratatui-fake/Cargo.toml",
                "[package]\nname = \"ratatui-fake\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
            ),
            ("ratatui-fake/src/lib.rs", "pub struct Gauge;"),
        ];
        glyphs_of(&files)
    };
    let got = with("ratatui-fake = { path = \"../ratatui-fake\" }\n");
    assert!(
        got.as_ref()
            .is_err_and(|e| e.contains("k: depends on shim, which depends on ratatui-fake")),
        "{got:?}"
    );
    // A dependency that reaches no ratatui crate is read as any other crate.
    assert_eq!(with(""), Ok(Vec::new()));
}

// ---------------------------------------------------------------------------------------------------------------
// DC-M4T07S0d: the reproductions of S0b review rounds 1 to 4, as rustc builds them (red on 8ffbff7e). Each case is
// counted (its glyphs or border sets are what the compiled code holds) or refused, as the MIR rules say.

/// A reproduction: its name, its files and what it must give.
type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], Want);

/// What a reproduction must give.
enum Want {
    /// Exactly these glyphs.
    Glyphs(&'static [&'static str]),
    /// Exactly these border sets.
    Borders(fn() -> BTreeSet<String>),
    /// A refusal whose message holds each of these.
    Refused(&'static [&'static str]),
}

fn every_type() -> BTreeSet<String> {
    every_border_type_name()
}

fn double_and_plain() -> BTreeSet<String> {
    names(&["Double", "Plain"])
}

/// The cases whose scan does not give what they want, with what it gave.
fn unmet_cases(cases: &[Case]) -> Vec<String> {
    let mut unmet = Vec::new();
    for (name, files, want) in cases {
        let got = inventory_of(files);
        let met = match (want, &got) {
            (Want::Glyphs(g), Ok(inv)) => {
                inv.glyphs.keys().map(String::as_str).eq(g.iter().copied())
            }
            (Want::Borders(b), Ok(inv)) => border_sources(inv) == b(),
            (Want::Refused(words), Err(e)) => words.iter().all(|w| e.contains(w)),
            _ => false,
        };
        if !met {
            let shown = got.map(|inv| {
                (
                    border_sources(&inv),
                    inv.glyphs.into_keys().collect::<Vec<_>>(),
                )
            });
            unmet.push(format!("{name}: {shown:?}"));
        }
    }
    unmet
}

const GAUGE: Want = Want::Refused(&["ratatui::widgets::Gauge", "is not in the table"]);
// rustc prints `Masked` by its shortest visible path, `ratatui::prelude::Masked`.
const MASKED: Want = Want::Refused(&["ratatui::prelude::Masked", "is not in the table"]);

#[test]
fn a_macro_that_splits_and_rebuilds_its_tokens_is_read_as_rustc_expands_it() {
    // M4T07S0-601 a to e and 602 (round 4): a matcher took the tokens apart and the transcriber put them back
    // together; the inventory read the invocation, rustc compiled the expansion.
    let cases: &[Case] = &[
        (
            "601a the method name comes from the invocation",
            &[(
                "k/src/lib.rs",
                "use ratatui::widgets::{Block, BorderType, Borders};\nmacro_rules! m { ($f:ident ($v:path)) => { Block::new().borders(Borders::ALL).$f(\"Thick\".parse().unwrap()) }; }\npub fn f() -> Block<'static> { m!(border_type(BorderType::Double)) }\n",
            )],
            Want::Borders(every_type),
        ),
        (
            "601b BorderType::Double split by the matcher",
            &[(
                "k/src/lib.rs",
                "use ratatui::buffer::Buffer;\nuse ratatui::style::Style;\nuse ratatui::widgets::BorderType;\nmacro_rules! c { ($t:ident :: $v:ident) => {{ type T = $t; T::Thick.to_border_set().top_left }}; }\npub fn draw(buf: &mut Buffer) { buf.set_string(0, 0, c!(BorderType::Double), Style::default()); }\n",
            )],
            Want::Borders(every_type),
        ),
        (
            "601c an include taken apart by the matcher",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! m { ($i:ident ! ($p:literal)) => { $i!(\"b.txt\") }; }\npub const T: &str = m!(include_str!(\"a.txt\"));\n",
                ),
                ("k/src/a.txt", "plain\n"),
                ("k/src/b.txt", "\u{13000}\n"),
            ],
            Want::Glyphs(&["\u{13000}"]),
        ),
        (
            "601c' an include sent into a nested definition invoked from another directory",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! def { ($k:ident $i:ident ! ($p:literal)) => { macro_rules! inner { () => { $i!($p) }; } }; }\ndef!(macro_rules include_str!(\"x.txt\"));\nmod sub;\n",
                ),
                ("k/src/sub/mod.rs", "pub const T: &str = inner!();\n"),
                ("k/src/x.txt", "plain\n"),
                ("k/src/sub/x.txt", "\u{13000}\n"),
            ],
            Want::Glyphs(&["\u{13000}"]),
        ),
        (
            "601d a module file rebuilt from an inline module",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! rebuilt { ($k:tt $n:ident $b:tt) => { #[cfg(not(test))] $k $n; }; }\nrebuilt!(mod x {});\n#[cfg(test)]\nmod x;\n",
                ),
                ("k/src/x.rs", "pub const P: &str = \"\u{13000}\";\n"),
            ],
            Want::Glyphs(&["\u{13000}"]),
        ),
        (
            "601e a path glued across a tt repetition",
            &[(
                "k/src/lib.rs",
                "macro_rules! glued { ($($t:tt)*) => { ratatui::widgets $($t)* }; }\npub fn g() -> impl Sized { glued!(::Gauge::default().ratio(1.0)) }\n",
            )],
            GAUGE,
        ),
        (
            "601e' a path glued by a tt metavariable",
            &[(
                "k/src/lib.rs",
                "use ratatui::widgets;\nmacro_rules! glued { ($c:tt) => { widgets $c Gauge::default().ratio(1.0) }; }\npub fn g() -> impl Sized { glued!(::) }\n",
            )],
            GAUGE,
        ),
        (
            "601e control: the path written whole",
            &[(
                "k/src/lib.rs",
                "macro_rules! whole { () => { ratatui::widgets::Gauge::default().ratio(1.0) }; }\npub fn g() -> impl Sized { whole!() }\n",
            )],
            GAUGE,
        ),
        (
            "603 (low) a path after a keyword and a leading ::",
            &[(
                "k/src/lib.rs",
                "macro_rules! m { () => { pub fn g() -> usize { if true { return ::ratatui::text::Masked::new(\"x\", '*').value().len(); } 0 } }; }\nm!();\n",
            )],
            MASKED,
        ),
        (
            "603 (low) impl ::ratatui::widgets::Widget",
            &[(
                "k/src/lib.rs",
                "macro_rules! m { () => { pub fn g() -> impl ::ratatui::widgets::Widget { ::ratatui::widgets::Clear } }; }\nm!();\n",
            )],
            Want::Glyphs(&[]),
        ),
        (
            "a macro_rules! in a function body with an include",
            &[
                (
                    "k/src/lib.rs",
                    "pub fn f() -> &'static str { macro_rules! m { () => { include_str!(\"x.txt\") }; } m!() }\n",
                ),
                ("k/src/x.txt", "\u{13000}\n"),
            ],
            Want::Glyphs(&["\u{13000}"]),
        ),
        (
            "a macro never invoked is not compiled",
            &[(
                "k/src/lib.rs",
                "macro_rules! m { () => { [({{ use ratatui::widgets as w; w::Gauge::default() }})] }; }\n",
            )],
            Want::Glyphs(&[]),
        ),
        (
            "an include nested in the groups of an invocation",
            &[
                (
                    "k/src/lib.rs",
                    "pub fn t() -> Vec<&'static str> { vec![{ ({ include_str!(\"x.txt\") }) }] }\n",
                ),
                ("k/src/x.txt", "\u{13000}\n"),
            ],
            Want::Glyphs(&["\u{13000}"]),
        ),
        (
            "documentation an attribute includes is not compiled into code",
            &[
                (
                    "k/src/lib.rs",
                    "#[cfg_attr(all(), doc = include_str!(\"x.txt\"))]\npub struct S;\n",
                ),
                ("k/src/x.txt", "\u{13000}\n"),
            ],
            Want::Glyphs(&[]),
        ),
        (
            "the real tree's macro forms (say!, schema_enum!, schema_def!)",
            &[(
                "k/src/lib.rs",
                "macro_rules! say { ($($arg:tt)*) => { crate::s(&format!($($arg)*)) }; }\npub fn s(_: &str) {}\npub trait AllVariants: Sized + 'static { const ALL: &'static [Self]; }\nmacro_rules! schema_enum { ($(#[$meta:meta])* $name:ident, $rename:literal, [$($variant:ident),+ $(,)?]) => {\n$(#[$meta])* #[derive(Debug, Clone, Copy)] pub enum $name { $($variant),+ }\nimpl AllVariants for $name { const ALL: &'static [Self] = &[$(Self::$variant),+]; } }; }\nschema_enum!(\n/// Doc \u{2014}.\nKind, \"snake_case\", [A, B]);\npub trait SchemaDef { const DEF: &'static str; }\nmacro_rules! schema_def { ($($name:ident),+) => { $(impl SchemaDef for $name { const DEF: &'static str = stringify!($name); })+ }; }\nschema_def!(Kind);\npub fn g() { say!(\"\u{2026} {}\", 1); }\n",
            )],
            Want::Glyphs(&["\u{2026}"]),
        ),
    ];
    assert_eq!(unmet_cases(cases), Vec::<String>::new());
}

#[test]
fn a_tt_splice_a_qualified_border_call_and_concat_are_read_as_rustc_builds_them() {
    // The round-4 Codex probes: separators and keywords spliced in as `tt`, `<$b>::border_type`, `concat!` making a
    // grapheme of its parts, and the false refusal of code that shadows an imported name.
    let gauge = "pub fn f() -> impl ratatui::widgets::Widget";
    let group = format!(
        "use ratatui::widgets; macro_rules! m {{ (($s:tt)) => {{ widgets $s Gauge::default().ratio(1.0) }} }} {gauge} {{ m!((::)) }}"
    );
    let repeated = format!(
        "use ratatui::widgets; macro_rules! m {{ ($($s:tt)*) => {{ widgets $($s)* Gauge::default().ratio(1.0) }} }} {gauge} {{ m!(::) }}"
    );
    let other = format!("use ratatui::widgets; {gauge} {{ m!(::) }}");
    let cross = format!("use ratatui::widgets; {gauge} {{ a::gauge!(::) }}");
    let absolute = format!("{gauge} {{ ::ratatui::widgets::Gauge::default() }}");
    let cases: &[Case] = &[
        ("separator-group", &[("k/src/lib.rs", &group)], GAUGE),
        ("separator-repeated", &[("k/src/lib.rs", &repeated)], GAUGE),
        (
            "separator-cross-file",
            &[
                (
                    "k/src/lib.rs",
                    "use ratatui::widgets; macro_rules! m { ($s:tt) => { widgets $s Gauge::default().ratio(1.0) } } mod other;",
                ),
                ("k/src/other.rs", &other),
            ],
            GAUGE,
        ),
        (
            "cross-crate-separator",
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nresolver = \"3\"\nmembers = [\"a\", \"b\"]\n",
                ),
                (
                    "a/src/lib.rs",
                    "use ratatui::widgets; #[macro_export] macro_rules! gauge { ($s:tt) => { widgets $s Gauge::default().ratio(1.0) } }",
                ),
                (
                    "b/Cargo.toml",
                    "[package]\nname = \"b\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\na = { path = \"../a\" }\nratatui = { version = \"0.30.2\", default-features = false, features = [\"crossterm\"] }\n",
                ),
                ("b/src/lib.rs", &cross),
            ],
            GAUGE,
        ),
        (
            "token-tree-item-splice",
            &[(
                "k/src/lib.rs",
                "macro_rules! m { ($($x:tt)*) => { $($x)* } } m!(pub fn f() -> impl ratatui::widgets::Widget { ratatui::widgets::Gauge::default() });",
            )],
            GAUGE,
        ),
        (
            "keyword-tt-splice",
            &[(
                "k/src/lib.rs",
                "macro_rules! m { ($x:tt) => { $x ratatui::widgets as w; } } m!(use); pub fn f() { let _ = w::Gauge::default(); }",
            )],
            GAUGE,
        ),
        (
            "module-tt-splice",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! m { ($x:tt) => { $x x; } } m!(mod);",
                ),
                ("k/src/x.rs", "pub const P: &str = \"🦀\";"),
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "macro-documentation: a meta the transcriber drops",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! m { (#[$m:meta] $v:expr) => { $v } } pub const P: &str = m!(#[doc = include_str!(\"../x.txt\")] \"ascii\");",
                ),
                ("k/x.txt", "🦀"),
            ],
            Want::Glyphs(&[]),
        ),
        (
            "attribute-turbofish: a cfg_attr that is off",
            &[(
                "k/src/lib.rs",
                "#[cfg_attr(any(), doc = stringify!(ratatui::widgets::Gauge))] pub fn f() {}",
            )],
            Want::Glyphs(&[]),
        ),
        (
            "cfg-path-raw-string",
            &[
                (
                    "k/src/lib.rs",
                    "#[cfg_attr(all(), path = r##\"../x.rs\"##)] mod x;",
                ),
                ("k/x.rs", "pub const P: &str = \"🦀\";"),
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "block-inline-module",
            &[(
                "k/src/lib.rs",
                "pub fn f() { mod m { pub const P: &str = \"🦀\"; } let _ = m::P; }",
            )],
            Want::Glyphs(&["🦀"]),
        ),
        (
            // Codex's `{ #![cfg_attr(..)] .. }` is refused by rustc 1.99.1 (E0658, attributes on expressions).
            "include-expr",
            &[
                ("k/src/lib.rs", "pub const P: &str = include!(\"../x.rs\");"),
                ("k/x.rs", "{ let p = \"🦀\"; p }"),
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "include-file-relative",
            &[
                ("k/src/lib.rs", "include!(\"../inc/x.rs\");"),
                (
                    "k/inc/x.rs",
                    "pub const P: &str = include_str!(\"text.txt\");",
                ),
                ("k/inc/text.txt", "🦀"),
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "include-macro-callsite",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! m { () => { include_str!(\"text.txt\") } } mod x;",
                ),
                ("k/src/text.txt", "ascii"),
                ("k/src/x.rs", "pub const P: &str = m!();"),
                ("k/src/x/text.txt", "🦀"),
            ],
            Want::Glyphs(&[]),
        ),
        ("leading-absolute", &[("k/src/lib.rs", &absolute)], GAUGE),
        (
            "qualified-border",
            &[(
                "k/src/lib.rs",
                "type B = ratatui::widgets::Block<'static>; pub fn f() -> B { B::border_type(B::bordered(), \"Double\".parse().unwrap()) }",
            )],
            Want::Borders(every_type),
        ),
        (
            "ufcs-border",
            &[(
                "k/src/lib.rs",
                "type B = ratatui::widgets::Block<'static>; pub fn f() -> B { <B>::border_type(B::bordered(), \"Double\".parse().unwrap()) }",
            )],
            Want::Borders(every_type),
        ),
        (
            "macro-qualified-border",
            &[(
                "k/src/lib.rs",
                "macro_rules! m { ($b:ty) => { <$b>::border_type(<$b>::bordered(), \"Double\".parse().unwrap()) } } pub fn f() -> ratatui::widgets::Block<'static> { m!(ratatui::widgets::Block<'static>) }",
            )],
            Want::Borders(every_type),
        ),
        (
            "import-keyword-alias",
            &[(
                "k/src/lib.rs",
                "use ratatui::widgets as r#type; pub fn f() { let _ = r#type::Gauge::default(); }",
            )],
            GAUGE,
        ),
        (
            "shadow-import-name: no false refusal",
            &[(
                "k/src/lib.rs",
                "use ratatui::text::Line; mod x { struct Line; impl Line { pub fn new() {} } pub fn f() { Line::new(); } }",
            )],
            Want::Glyphs(&[]),
        ),
        (
            "cross-file-shadow-text: no false refusal",
            &[
                ("k/src/lib.rs", "mod ui; mod other;"),
                (
                    "k/src/ui.rs",
                    "use ratatui::text; pub fn f() { let _ = text::Line::raw(\"ascii\"); }",
                ),
                (
                    "k/src/other.rs",
                    "mod text { pub struct Local; } pub fn f() { let _ = text::Local; }",
                ),
            ],
            Want::Glyphs(&[]),
        ),
        (
            "cross-file-shadow-style: no false refusal",
            &[
                ("k/src/lib.rs", "mod ui; mod other;"),
                (
                    "k/src/ui.rs",
                    "use ratatui::style; pub fn f() { let _ = style::Style::default(); }",
                ),
                (
                    "k/src/other.rs",
                    "mod style { pub struct Local; } pub fn f() { let _ = style::Local; }",
                ),
            ],
            Want::Glyphs(&[]),
        ),
        (
            "concat-before: three constants",
            &[(
                "k/src/lib.rs",
                "pub const A: &str = \"👩\"; pub const B: &str = \"\\u{200d}\"; pub const C: &str = \"💻\";",
            )],
            Want::Glyphs(&["\u{200d}", "👩", "💻"]),
        ),
        (
            "concat-after: one grapheme",
            &[(
                "k/src/lib.rs",
                "pub fn f() -> &'static str { concat!(\"👩\", \"\\u{200d}\", \"💻\") }",
            )],
            Want::Glyphs(&["👩\u{200d}💻"]),
        ),
        (
            "concat-nested",
            &[(
                "k/src/lib.rs",
                "pub const P: &str = concat!(concat!(\"👩\", \"\\u{200d}\"), \"💻\");",
            )],
            Want::Glyphs(&["👩\u{200d}💻"]),
        ),
        (
            "root-commented-no-stale",
            &[
                (
                    "k/Cargo.toml",
                    "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[lib] # comment\npath = \"actual.rs\"\n",
                ),
                ("k/actual.rs", "pub const P: &str = \"🦀\";"),
            ],
            Want::Glyphs(&["🦀"]),
        ),
    ];
    assert_eq!(unmet_cases(cases), Vec::<String>::new());
}

#[test]
fn test_only_code_is_not_compiled_and_its_neighbours_are() {
    // The round 1 to 3 neighbour probes (M4T07S0-301, 304, the closure parameter the classification did not handle):
    // test-only code is not compiled, so none of 🦄 is in; each neighbour's own glyph is.
    let src = r#"
        pub mod arm { pub fn f(x: u8) -> &'static str { match x { #[cfg(test)] 0 => if true { "🦄" } else { "🦄" } _ => "①", } } }
        pub mod arm_loop { pub fn f(x: u8) -> &'static str { match x { #[cfg(test)] 0 => loop { break "🦄"; } _ => "②" } } }
        pub mod arm_guard { pub fn f(x: u8) -> &'static str { match x { #[cfg(test)] 0 if "🦄".is_empty() => { "🦄" } _ => "③" } } }
        pub mod field { pub struct S { #[cfg(test)] pub t: Result<(), [u8; "🦄".len()]>, pub p: [u8; "④".len()] } }
        pub mod variant { pub enum E { #[cfg(test)] T(Result<u8, [u8; "🦄".len()]>), P([u8; "⑤".len()]) } }
        pub mod literal_field { pub struct S { #[cfg(test)] pub t: &'static str, pub p: &'static str } pub fn f() -> S { S { #[cfg(test)] t: "🦄", p: "⑥" } } }
        pub mod consts { #[cfg(test)] const T: &str = if true { "🦄" } else { "🦄" }; pub const P: &str = "⑦"; }
        pub mod statements { pub fn f() -> usize { #[cfg(test)] let _ = if true { "🦄" } else { "🦄" }; #[cfg(test)] { let _ = "🦄"; } "⑧".len() } }
        pub mod thread_local { #[cfg(test)] thread_local! { static T: &str = "🦄"; } pub const P: &str = "⑨"; }
        pub mod inline_const { pub fn f() -> usize { #[cfg(test)] const { let _ = "🦄"; } "⑩".len() } }
        pub mod discriminant { pub enum E { #[cfg(test)] T = { "🦄".len() as isize }, P = { "⑪".len() as isize } } }
        pub mod params { pub fn f(#[cfg(test)] t: [u8; "🦄".len()], p: [u8; "⑫".len()]) -> u8 { p[0] } }
        pub mod generic_params { pub struct G<#[cfg(test)] const T: usize = { "🦄".len() }, const P: usize = { "⑬".len() }>; }
        pub mod closure_param { pub fn f() -> u8 { let g = |#[cfg(test)] t: [u8; "🦄".len()], p: [u8; "⑭".len()]| p[0]; g([0; 3]) } }
        pub mod impl_items { pub struct S; impl S { #[cfg(test)] pub const T: &'static str = "🦄"; pub const P: &'static str = "⑮"; } }
        pub mod trait_items { pub trait S { #[cfg(test)] const T: &'static str = "🦄"; const P: &'static str = "⑯"; } }
        pub mod macro_statement { pub fn f() { #[cfg(test)] println!("🦄"); println!("⑰"); } }
        pub mod nested_cfg_attr { #[cfg_attr(test, cfg_attr(unix, cfg(test)))] pub const P: &str = "⑱"; }
        pub mod cfg_all_any_not { #[cfg(all(test, unix))] pub const T: &str = "🦄"; #[cfg(any(test, unix))] pub const P: &str = "⑲"; #[cfg(not(test))] pub const Q: &str = "⑳"; }
        #[cfg(test)]
        mod tests;
    "#;
    let files = [
        ("k/src/lib.rs", src),
        ("k/src/tests.rs", "const T: &str = \"🦄\"; mod child;"),
        ("k/src/tests/child.rs", "const T: &str = \"🦄\";"),
    ];
    let want: Vec<String> = "①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳".chars().map(String::from).collect();
    assert_eq!(glyphs_of(&files), Ok(want));
}

#[test]
fn a_border_set_is_what_the_compiled_call_selects_whatever_the_names_on_the_way() {
    // Round 1 and 2 border and alias probes (M4T07S0-201, 302): rustc resolves every alias, `use` chain and macro; a
    // `BorderType::Variant` passed to `border_type` selects that set, anything else every set.
    let block =
        "pub fn f() -> ratatui::widgets::Block<'static> { ratatui::widgets::Block::bordered()";
    let renamed = format!("use super::BorderType as B;\n{block}.border_type(B::Double) }}");
    let rebinding = format!(
        "use ratatui::widgets::BorderType; use self::BorderType as B; mod x {{ use crate::BorderType as C; use ratatui::widgets::*; {block}.border_type(C::Double).border_type(BorderType::Double) }} }} {block}.border_type(B::Double) }}"
    );
    let own = format!(
        "macro_rules! b {{ ($v:ident) => {{ ratatui::widgets::BorderType::$v }} }} type B = ratatui::widgets::BorderType; {block}.border_type(b!(Double)).border_type(B::Double) }}"
    );
    let global = format!(
        "{block}.border_type(super::BorderType::Rounded).border_type(::ratatui::widgets::BorderType::Double) }}"
    );
    let submodule = format!(
        "mod x {{ pub use ratatui::widgets::BorderType; }} {block}.border_type(x::BorderType::Double) }}"
    );
    let cases: &[Case] = &[
        (
            "the reviewer's two-level alias",
            &[(
                "k/src/lib.rs",
                "use ratatui::widgets as review_widgets;\nuse review_widgets::{Block as ReviewBlock, BorderType as ReviewBorder};\npub fn review_201() -> ReviewBlock<'static> { ReviewBlock::bordered().border_type(ReviewBorder::Double) }",
            )],
            Want::Borders(double_and_plain),
        ),
        (
            "a chain without a rename",
            &[(
                "k/src/lib.rs",
                "use ratatui::widgets;\nuse widgets::{Block, BorderType};\npub fn b() -> Block<'static> { Block::bordered().border_type(BorderType::Double) }",
            )],
            Want::Borders(double_and_plain),
        ),
        (
            "a rename in another module",
            &[
                ("k/src/lib.rs", "mod ui;\nuse ratatui::widgets::BorderType;"),
                ("k/src/ui.rs", &renamed),
            ],
            Want::Borders(double_and_plain),
        ),
        (
            "self and crate rebinding, a glob",
            &[("k/src/lib.rs", &rebinding)],
            Want::Borders(double_and_plain),
        ),
        (
            "a macro's own variant and a type alias",
            &[("k/src/lib.rs", &own)],
            Want::Borders(double_and_plain),
        ),
        (
            "a super:: path and a global ::ratatui path",
            &[
                ("k/src/lib.rs", "mod ui;\nuse ratatui::widgets::BorderType;"),
                ("k/src/ui.rs", &global),
            ],
            Want::Borders(|| names(&["Double", "Plain", "Rounded"])),
        ),
        (
            "a parsed, chosen, defaulted or passed BorderType",
            &[(
                "k/src/lib.rs",
                "use ratatui::widgets::{Block, BorderType};\npub fn a() -> Block<'static> { Block::bordered().border_type(\"Double\".parse().unwrap()) }\npub fn b(b: Block<'static>, t: BorderType) -> Block<'static> { b.border_type(t) }\npub fn c(b: Block<'static>) -> Block<'static> { Block::border_type(b, Default::default()) }\npub fn d(x: bool) -> Block<'static> { Block::bordered().border_type(match x { true => BorderType::Double, false => BorderType::Plain }) }",
            )],
            Want::Borders(every_type),
        ),
        (
            "a macro's metavariable variant returned, not passed to border_type",
            &[(
                "k/src/lib.rs",
                "macro_rules! f { ($v:ident) => { ratatui::widgets::BorderType::$v } } pub fn g() -> ratatui::widgets::BorderType { f!(Double) }",
            )],
            Want::Borders(every_type),
        ),
        (
            "a border_set of a named set",
            &[(
                "k/src/lib.rs",
                "use ratatui::symbols::border; use ratatui::widgets::Block; pub fn f(b: Block<'static>) -> Block<'static> { b.border_set(border::DOUBLE) }",
            )],
            Want::Borders(|| names(&["DOUBLE"])),
        ),
        (
            "a border_set of a variable",
            &[(
                "k/src/lib.rs",
                "use ratatui::widgets::Block; pub fn f(b: Block<'static>, s: ratatui::symbols::border::Set<'static>) -> Block<'static> { b.border_set(s) }",
            )],
            Want::Borders(every_named_set_name),
        ),
        (
            "extern crate ratatui and crate::/self:: paths",
            &[(
                "k/src/lib.rs",
                "extern crate ratatui;\npub fn f() -> crate::ratatui::widgets::Block<'static> { self::ratatui::widgets::Block::bordered().border_type(crate::ratatui::widgets::BorderType::Thick) }",
            )],
            Want::Borders(|| names(&["Plain", "Thick"])),
        ),
        (
            "a re-import under the same name",
            &[(
                "k/src/lib.rs",
                "use ratatui::widgets::{Block, BorderType};\nmod ui { use super::Block; pub fn f() -> Block<'static> { Block::new().border_type(super::BorderType::Rounded) } }",
            )],
            Want::Borders(|| names(&["Rounded"])),
        ),
        (
            "a re-export in a submodule",
            &[("k/src/lib.rs", &submodule)],
            Want::Refused(&["a re-export of ratatui"]),
        ),
        (
            "an extern crate alias",
            &[(
                "k/src/lib.rs",
                "extern crate ratatui as r; pub fn f() -> r::widgets::BorderType { r::widgets::BorderType::Double }",
            )],
            Want::Refused(&["an extern crate that renames or re-exports a ratatui crate"]),
        ),
    ];
    assert_eq!(unmet_cases(cases), Vec::<String>::new());
}

#[test]
fn raw_identifiers_path_attributes_and_macro_imports_are_what_rustc_resolves() {
    // Round 3 (M4T07S0-401, 402, 403): each spelling the closures refused is resolved by rustc; what it compiles to
    // is counted, and a ratatui item missing from the table is refused.
    let prod = ("k/prod.rs", "pub const P: &str = \"🦀\";");
    let chosen = ("k/src/chosen.rs", "");
    let text = ("k/text.txt", "🦀");
    let cases: &[Case] = &[
        (
            "a raw border method",
            &[(
                "k/src/lib.rs",
                "use ratatui::widgets::Block; pub fn f() -> Block<'static> { Block::bordered().r#border_type(\"Double\".parse().unwrap()) }",
            )],
            Want::Borders(every_type),
        ),
        (
            "a raw ratatui path",
            &[(
                "k/src/lib.rs",
                "pub fn f() { let _ = r#ratatui::r#widgets::Gauge::default().ratio(1.0); }",
            )],
            GAUGE,
        ),
        (
            "a raw include macro",
            &[
                (
                    "k/src/lib.rs",
                    "pub const P: &str = r#include_str!(\"../text.txt\");",
                ),
                text,
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "a raw identifier in test code",
            &[(
                "k/src/lib.rs",
                "#[cfg(test)] mod tests { fn f() { let _ = r#ratatui::widgets::Gauge::default(); } }",
            )],
            Want::Glyphs(&[]),
        ),
        (
            "a raw weak keyword",
            &[("k/src/lib.rs", "pub fn f(r#union: u8) -> u8 { r#union }")],
            Want::Glyphs(&[]),
        ),
        (
            "a raw ratatui path in a module file",
            &[
                ("k/src/lib.rs", "mod ui;"),
                (
                    "k/src/ui.rs",
                    "\npub fn f() { let _ = r#ratatui::widgets::Gauge::default(); }",
                ),
            ],
            GAUGE,
        ),
        (
            "a raw include in an include!d file",
            &[
                ("k/src/lib.rs", "include!(\"part.rs\");"),
                (
                    "k/src/part.rs",
                    "pub const P: &str = r#include_str!(\"../text.txt\");",
                ),
                text,
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "raw keywords as ordinary names",
            &[
                (
                    "k/src/lib.rs",
                    "mod r#type; pub struct S { pub r#type: &'static str, pub r#match: u8 } pub fn f(s: &S) -> &'static str { let r#fn = s.r#type; if r#fn.is_empty() { \"↑\" } else { r#fn } }",
                ),
                ("k/src/type.rs", "pub const T: &str = \"↓\";"),
            ],
            Want::Glyphs(&["↑", "↓"]),
        ),
        (
            "a path a cfg_attr picks",
            &[
                (
                    "k/src/lib.rs",
                    "#[cfg_attr(not(test), path = \"../prod.rs\")] pub mod chosen;",
                ),
                prod,
                chosen,
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "a path in nested cfg_attr",
            &[
                (
                    "k/src/lib.rs",
                    "#[cfg_attr(unix, cfg_attr(not(test), path = \"../prod.rs\"))] pub mod chosen;",
                ),
                prod,
                chosen,
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "a path in a cfg_attr list",
            &[
                (
                    "k/src/lib.rs",
                    "#[cfg_attr(all(), allow(dead_code), path = \"../prod.rs\")] pub mod chosen;",
                ),
                prod,
                chosen,
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "a path in test-only code",
            &[
                (
                    "k/src/lib.rs",
                    "#[cfg(test)] mod t { #[cfg_attr(unix, path = \"../../prod.rs\")] mod chosen; }",
                ),
                prod,
            ],
            Want::Glyphs(&[]),
        ),
        (
            "a path in a macro body",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! m { () => { #[path = \"../prod.rs\"] pub mod chosen; } } m!();",
                ),
                prod,
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "a path an invocation gives a macro",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! m { ($a:meta) => { #[$a] pub mod chosen; } } m!(path = \"../prod.rs\");",
                ),
                prod,
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "a module an invocation gives a macro as an item",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! m { ($i:item) => { $i } } m!(pub mod chosen;);",
                ),
                ("k/src/chosen.rs", "pub const C: &str = \"🦀\";"),
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "an alias in a macro body",
            &[(
                "k/src/lib.rs",
                "macro_rules! f { () => {{ use ratatui::widgets as w; w::Gauge::default().ratio(1.0) }} } pub fn g() { let _ = f!(); }",
            )],
            GAUGE,
        ),
        (
            "a glob in a macro body",
            &[(
                "k/src/lib.rs",
                "macro_rules! f { () => {{ use ratatui::widgets::*; Gauge::default().ratio(1.0) }} } pub fn g() { let _ = f!(); }",
            )],
            GAUGE,
        ),
        (
            "an include alias in a macro body",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! f { () => {{ use std::include_str as inc; inc!(\"../text.txt\") }} } pub fn g() -> &'static str { f!() }",
                ),
                text,
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "an extern crate alias in a macro body",
            &[(
                "k/src/lib.rs",
                "macro_rules! f { () => {{ extern crate ratatui as r; r::widgets::Clear }} } pub fn g() -> impl Sized { f!() }",
            )],
            Want::Refused(&["an extern crate that renames or re-exports a ratatui crate"]),
        ),
        (
            "includes in macro bodies, from an invocation and by concat!",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! f { ($p:literal) => { include_str!($p) } } macro_rules! g { ($m:ident) => { $m!(\"../text.txt\") } } pub fn a() -> [&'static str; 3] { [f!(\"../text.txt\"), g!(include_str), include_str!(concat!(\"../\", \"text.txt\"))] }",
                ),
                text,
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "a variable named include_str and a documentation include",
            &[
                (
                    "k/src/lib.rs",
                    "#[doc = include_str!(\"../text.txt\")] pub fn g() -> String { let include_str = \"x\"; format!(\"{}\", include_str) }",
                ),
                text,
            ],
            Want::Glyphs(&[]),
        ),
        (
            "a ratatui symbol the table does not hold",
            &[(
                "k/src/lib.rs",
                "pub fn f() -> &'static str { ratatui::symbols::line::VERTICAL }",
            )],
            Want::Refused(&["ratatui::symbols::line::VERTICAL", "is not in the table"]),
        ),
    ];
    assert_eq!(unmet_cases(cases), Vec::<String>::new());
}

#[test]
fn a_name_a_macro_or_another_file_uses_is_the_item_rustc_resolved() {
    // Round 3: a macro invoked in another file or crate, crate/$crate/self/super paths, metavariable heads and
    // repetitions; and the import set's false refusals.
    let cases: &[Case] = &[
        (
            "Gauge through another file's import",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! gauge { () => { Gauge::default().ratio(1.0) } }\nmod ui;",
                ),
                (
                    "k/src/ui.rs",
                    "use ratatui::widgets::Gauge;\npub fn f() { let _ = gauge!(); }",
                ),
            ],
            GAUGE,
        ),
        (
            "a module import of another file",
            &[
                (
                    "k/src/lib.rs",
                    "macro_rules! masked { () => { text::Masked::new(\"x\", '*') } }\nmod ui;",
                ),
                (
                    "k/src/ui.rs",
                    "use ratatui::text;\npub fn f() { let _ = masked!(); }",
                ),
            ],
            MASKED,
        ),
        (
            "a module import of another crate",
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nresolver = \"3\"\nmembers = [\"a\", \"b\"]\n",
                ),
                (
                    "a/src/lib.rs",
                    "#[macro_export] macro_rules! masked { () => { text::Masked::new(\"x\", '*') } }",
                ),
                (
                    "b/Cargo.toml",
                    "[package]\nname = \"b\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\na = { path = \"../a\" }\nratatui = { version = \"0.30.2\", default-features = false, features = [\"crossterm\"] }\n",
                ),
                (
                    "b/src/lib.rs",
                    "use ratatui::text;\npub fn f() { let _ = a::masked!(); }",
                ),
            ],
            MASKED,
        ),
        (
            "crate:: after extern crate",
            &[(
                "k/src/lib.rs",
                "extern crate ratatui;\npub fn f() { let _ = crate::ratatui::text::Masked::new(\"x\", '*'); }",
            )],
            MASKED,
        ),
        (
            "$crate:: in an exported macro",
            &[(
                "k/src/lib.rs",
                "extern crate ratatui;\n#[macro_export] macro_rules! m { () => { $crate::ratatui::text::Masked::new(\"x\", '*') } }\npub fn f() { let _ = m!(); }",
            )],
            MASKED,
        ),
        (
            "super::",
            &[(
                "k/src/lib.rs",
                "use ratatui::text;\nmod ui { pub fn f() { let _ = super::text::Masked::new(\"x\", '*'); } }",
            )],
            MASKED,
        ),
        (
            "self::",
            &[(
                "k/src/lib.rs",
                "use ratatui::text;\npub fn f() { let _ = self::text::Masked::new(\"x\", '*'); }",
            )],
            MASKED,
        ),
        (
            "a metavariable head",
            &[(
                "k/src/lib.rs",
                "macro_rules! m { ($k:ident) => { $k::text::Masked::new(\"x\", '*') } } pub fn f() { let _ = m!(ratatui); }",
            )],
            MASKED,
        ),
        (
            "a path joined by a repetition",
            &[(
                "k/src/lib.rs",
                "macro_rules! m { ($($s:ident)*) => { $($s)::*::new(\"x\", '*') } } pub fn f() { let _ = m!(ratatui text Masked); }",
            )],
            MASKED,
        ),
        (
            "a rename of a module import",
            &[(
                "k/src/lib.rs",
                "use ratatui::text;\nmod ui { use super::text as t; pub fn f() { let _ = t::Masked::new(\"x\", '*'); } }",
            )],
            MASKED,
        ),
        (
            "a re-export of an import",
            &[(
                "k/src/lib.rs",
                "pub use ratatui::text::Line;\npub mod ui { pub use super::Line; }",
            )],
            Want::Refused(&["a re-export of ratatui"]),
        ),
        (
            "an unused import through a module name",
            &[(
                "k/src/lib.rs",
                "use ratatui::text;\nmod ui { use super::text::Masked; }",
            )],
            Want::Glyphs(&[]),
        ),
        (
            "another crate bound to the name ratatui",
            &[(
                "k/src/lib.rs",
                "use std as ratatui; pub fn f() -> usize { ratatui::mem::size_of::<u8>() }",
            )],
            Want::Glyphs(&[]),
        ),
    ];
    assert_eq!(unmet_cases(cases), Vec::<String>::new());
}

#[test]
fn the_crates_the_targets_and_the_dependencies_are_cargos() {
    // Rounds 1 and 2 (M4T07S0-202, 303): every member, the roots cargo names whatever the manifest text, and ratatui
    // under a private use alias; a crate depended on directly prints its items under its own path. Cargo renames
    // are now refused (round 5), with that refusal tested separately.
    let lib = "use ratatui as tui; pub fn f() { let _ = tui::text::Line::raw(\"\"); }";
    let canonical = "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nratatui = { version = \"0.30.2\", default-features = false, features = [\"crossterm\"] }\n";
    let widgets = "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nratatui-widgets = { version = \"0.3.2\", default-features = false }\n";
    let commented = "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib] # ordinary TOML comment\npath = \"src/actual.rs\"\n\n[[bin]] # a tool\nname = \"tool\"\npath = \"tools/tool.rs\"\n";
    let outside = "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\npath = \"../shared/lib.rs\"\n";
    let cases: &[Case] = &[
        (
            "the four product members and their modules",
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nresolver = \"3\"\nmembers = [\"crates/hoh-core\", \"crates/hoh-agents\", \"crates/hoh-client\", \"crates/hoh-app\"]\n",
                ),
                (
                    "crates/hoh-core/src/lib.rs",
                    "pub mod real; #[cfg(test)] mod tests;",
                ),
                (
                    "crates/hoh-core/src/real.rs",
                    "pub const C: &str = \"路🦀\";",
                ),
                ("crates/hoh-core/src/tests.rs", "const T: &str = \"🦄\";"),
                (
                    "crates/hoh-agents/src/lib.rs",
                    "#[cfg(test)] mod tests { mod child; } pub mod sibling { pub mod production; }",
                ),
                (
                    "crates/hoh-agents/src/sibling/production.rs",
                    "pub const A: &str = \"径🐙\";",
                ),
                ("crates/hoh-client/src/lib.rs", ""),
                ("crates/hoh-app/src/lib.rs", "pub const LIB: &str = \"🦑\";"),
                (
                    "crates/hoh-app/src/main.rs",
                    "mod app; fn main() { let _ = app::APP; }",
                ),
                ("crates/hoh-app/src/app.rs", "pub const APP: &str = \"🦞\";"),
            ],
            Want::Glyphs(&["径", "路", "🐙", "🦀", "🦑", "🦞"]),
        ),
        (
            "a manifest comment, a tool binary and the root cargo builds",
            &[
                ("k/Cargo.toml", commented),
                ("k/src/lib.rs", "pub const OLD: &str = \"🦄\";"),
                (
                    "k/src/actual.rs",
                    "mod part; pub const GLYPH: &str = \"🦀\";",
                ),
                ("k/src/part.rs", "pub const PART: &str = \"↑\";"),
                (
                    "k/tools/tool.rs",
                    "fn main() { std::hint::black_box(\"↓\"); }",
                ),
            ],
            Want::Glyphs(&["↑", "↓", "🦀"]),
        ),
        (
            "a root outside its package",
            &[
                ("k/Cargo.toml", outside),
                ("shared/lib.rs", "pub const GLYPH: &str = \"🦀\";"),
            ],
            Want::Glyphs(&["🦀"]),
        ),
        (
            "ratatui privately imported under another name",
            &[("k/Cargo.toml", canonical), ("k/src/lib.rs", lib)],
            Want::Glyphs(&[]),
        ),
        (
            "a ratatui crate depended on directly",
            &[
                ("k/Cargo.toml", widgets),
                (
                    "k/src/lib.rs",
                    "pub fn f() -> impl Sized { ratatui_widgets::tabs::Tabs::default() }",
                ),
            ],
            Want::Refused(&["ratatui_widgets", "is not in the table"]),
        ),
    ];
    assert_eq!(unmet_cases(cases), Vec::<String>::new());
}

// Round 5: the pinned compiler's format template holds fill code points in flags, not UTF-8.
#[test]
fn format_template_fills_and_pieces_are_glyphs_in_both_profiles() {
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        for (code, want) in [
            (
                "pub fn f(t: &str) -> String { format!(\"前{t:═^20}後\") }".to_owned(),
                vec!["═", "前", "後"],
            ),
            // Long pieces and every optional placeholder field (including argument indices and dynamic counts).
            (
                format!(
                    "pub fn f(t: &str, n: usize) -> String {{ format!(\"{}{{1:═^0$.2$}}後\", n, t, n) }}",
                    "界".repeat(45)
                ),
                vec!["═", "後", "界"],
            ),
            // The bytes of an evaluated static's allocation use the same decoder as a template operand.
            (
                "pub static TEMPLATE: [u8; 8] = *b\"\\xc3\\x50\\x25\\x00\\x48\\x14\\x00\\x00\";"
                    .to_owned(),
                vec!["═"],
            ),
        ] {
            let got = scan_of(&[("k/src/lib.rs", &code)], &scratch_options(profile))
                .map(|s| s.inv.glyphs.into_keys().collect::<Vec<_>>());
            let expected: Vec<String> = want.into_iter().map(str::to_owned).collect();
            if got != Ok(expected.clone()) {
                failures.push(format!(
                    "{profile:?}: {code}: wanted {expected:?}, got {got:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn format_template_control_bytes_are_not_glyphs() {
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        let got = scan_of(
            &[(
                "k/src/lib.rs",
                "pub fn f(t: &str) -> String { format!(\"{t:©^20}\") }",
            )],
            &scratch_options(profile),
        )
        .map(|s| s.inv.glyphs.into_keys().collect::<Vec<_>>());
        if got != Ok(vec!["©".to_owned()]) {
            failures.push(format!(
                "{profile:?}: wanted © without false é, got {got:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn cargo_renamed_ratatui_is_refused_with_either_extern_spelling_round_five() {
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        for declaration in ["", "extern crate tui;", "extern crate tui as tui;"] {
            let source = format!(
                "{declaration} pub fn f() -> impl Sized {{ tui::widgets::Gauge::default() }}"
            );
            let got = scan_of(
                &[
                    (
                        "k/Cargo.toml",
                        "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[dependencies]\ntui = { package = \"ratatui\", version = \"0.30.2\", default-features = false }\n",
                    ),
                    ("k/src/lib.rs", &source),
                ],
                &scratch_options(profile),
            );
            if !got
                .as_ref()
                .is_err_and(|e| e.contains("dependency rename") && e.contains("tui"))
            {
                failures.push(format!("{profile:?} {declaration:?}: {got:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn conversions_ranges_and_case_mapping_need_reasons_round_five() {
    let code = r#"#![feature(step_trait)]
pub fn into(x: u8) -> char { x.into() }
pub fn try_into(x: u32) -> Result<char, std::char::CharTryFromError> { x.try_into() }
pub fn into_generic<T: Into<char>>(x: T) -> char { x.into() }
pub fn try_into_generic<T: TryInto<char>>(x: T) -> Result<char, T::Error> { x.try_into() }
pub fn into_ptr() -> fn(u8) -> char { <u8 as Into<char>>::into }
pub fn try_into_ptr() -> fn(u32) -> Result<char, std::char::CharTryFromError> { <u32 as TryInto<char>>::try_into }
pub fn from_generic<T: From<u8>>(x: u8) -> T { T::from(x) }
pub fn try_from_generic<T: TryFrom<u32>>(x: u32) -> Result<T, T::Error> { T::try_from(x) }
pub fn from_instantiated(x: u8) -> char { from_generic::<char>(x) }
pub fn try_from_instantiated(x: u32) -> Option<char> { try_from_generic::<char>(x).ok() }
pub fn from_ptr() -> fn(u8) -> char { <char as From<u8>>::from }
pub fn try_from_ptr() -> fn(u32) -> Result<char, std::char::CharTryFromError> { <char as TryFrom<u32>>::try_from }
pub fn range(i: usize) -> Option<char> { ('▁'..'█').nth(i) }
pub fn inclusive(i: usize) -> Option<char> { ('▁'..='█').nth(i) }
pub fn range_from(i: usize) -> Option<char> { ('▁'..).nth(i) }
pub fn range_back(i: usize) -> Option<char> { ('▁'..='█').nth_back(i) }
pub fn range_ptr() -> fn(&mut std::ops::Range<char>) -> Option<char> { <std::ops::Range<char> as Iterator>::next }
pub fn step(c: char, n: usize) -> Option<char> { <char as std::iter::Step>::forward_checked(c, n) }
pub fn upper_str(s: &str) -> String { s.to_uppercase() }
pub fn lower_str(s: &str) -> String { s.to_lowercase() }
pub fn upper_char(c: char) -> std::char::ToUppercase { c.to_uppercase() }
pub fn lower_char(c: char) -> std::char::ToLowercase { c.to_lowercase() }
"#;
    // Generic conversion bodies are registered too: their T can be instantiated with char.
    const LISTED: &[(&str, &str, &str)] = &[
        ("k", "into", "synthetic u8 to char"),
        ("k", "try_into", "synthetic u32 to char"),
        ("k", "into_generic", "synthetic generic Into<char>"),
        ("k", "try_into_generic", "synthetic generic TryInto<char>"),
        ("k", "into_ptr", "synthetic Into<char> pointer"),
        ("k", "try_into_ptr", "synthetic TryInto<char> pointer"),
        (
            "k",
            "from_generic",
            "synthetic From<T> instantiated with char",
        ),
        (
            "k",
            "try_from_generic",
            "synthetic TryFrom<T> instantiated with char",
        ),
        ("k", "from_ptr", "synthetic From pointer"),
        ("k", "try_from_ptr", "synthetic TryFrom pointer"),
        ("k", "range", "synthetic char range"),
        ("k", "inclusive", "synthetic inclusive char range"),
        ("k", "range_from", "synthetic unbounded char range"),
        ("k", "range_back", "synthetic backwards char range"),
        ("k", "range_ptr", "synthetic char range pointer"),
        ("k", "step", "synthetic char Step"),
        ("k", "upper_str", "synthetic str uppercase"),
        ("k", "lower_str", "synthetic str lowercase"),
        ("k", "upper_char", "synthetic char uppercase"),
        ("k", "lower_char", "synthetic char lowercase"),
    ];
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        let files = [("k/src/lib.rs", code)];
        let got = scan_of(&files, &scratch_options(profile));
        for (_, site, _) in LISTED {
            if !got
                .as_ref()
                .is_err_and(|e| e.contains(&format!("k {site}:")))
            {
                failures.push(format!("{profile:?}: unlisted {site}: {got:?}"));
            }
        }
        let mut opts = scratch_options(profile);
        opts.computed = LISTED;
        let got = scan_of(&files, &opts);
        if got.is_err() {
            failures.push(format!("{profile:?}: listed sites: {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn computed_text_constants_require_a_static_or_literal_round_five() {
    let pieces = "const fn joined() -> [u8; 4] { [b\"\\xf0\\x93\"[0], b\"\\xf0\\x93\"[1], b\"\\x80\\x82\"[0], b\"\\x80\\x82\"[1]] }\n";
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        for code in [
            format!("{pieces} pub const TEXT: [u8; 4] = joined(); pub fn f() -> [u8; 4] {{ TEXT }}"),
            format!("{pieces} pub fn f() -> [u8; 4] {{ const {{ joined() }} }}"),
            format!("{pieces} const BYTES: [u8; 4] = joined(); pub const TEXT: &str = unsafe {{ std::str::from_utf8_unchecked(&BYTES) }}; pub fn f() -> &'static str {{ TEXT }}"),
            "pub const TEXT: &str = match std::str::from_utf8(b\"\\xc3\\xa9\") { Ok(s) => s, Err(_) => \"\" }; pub fn f() -> &'static str { TEXT }".to_owned(),
            "pub const TEXT: [u8; 4] = [b\"\\xf0\\x93\"[0], b\"\\xf0\\x93\"[1], b\"\\x80\\x82\"[0], b\"\\x80\\x82\"[1]]; pub fn f() -> [u8; 4] { TEXT }".to_owned(),
        ] {
            let got = scan_of(&[("k/src/lib.rs", &code)], &scratch_options(profile));
            if !got.as_ref().is_err_and(|e| e.contains("computed text constant") && e.contains("static or a literal")) {
                failures.push(format!("{profile:?}: {code}: {got:?}"));
            }
        }
        let code = format!(
            "{pieces} pub static TEXT: &str = unsafe {{ std::str::from_utf8_unchecked(&joined()) }}; pub fn f() -> &'static str {{ TEXT }}"
        );
        let got = scan_of(&[("k/src/lib.rs", &code)], &scratch_options(profile))
            .map(|s| s.inv.glyphs.into_keys().collect::<Vec<_>>());
        if got != Ok(vec!["𓀂".to_owned()]) {
            failures.push(format!("{profile:?}: evaluated static: {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn restricted_ratatui_reexports_remain_private_round_five() {
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        for vis in ["pub(crate)", "pub(super)", "pub(in crate::w)", "pub"] {
            let code = format!(
                "mod w {{ mod nested {{ {vis} use ratatui::widgets::Paragraph; pub fn f() -> Paragraph<'static> {{ Paragraph::new(\"界\") }} }} pub fn f() -> ratatui::widgets::Paragraph<'static> {{ nested::f() }} }} pub fn f() -> ratatui::widgets::Paragraph<'static> {{ w::f() }}"
            );
            let got = scan_of(&[("k/src/lib.rs", &code)], &scratch_options(profile))
                .map(|s| s.inv.glyphs.into_keys().collect::<Vec<_>>());
            let correct = if vis == "pub" {
                got.as_ref()
                    .is_err_and(|e| e.contains("a re-export of ratatui"))
            } else {
                got == Ok(vec!["界".to_owned()])
            };
            if !correct {
                failures.push(format!("{profile:?} {vis}: {got:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn cstr_const_diagnostic_offers_working_replacements_round_five() {
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        let got = scan_of(
            &[(
                "k/src/lib.rs",
                "pub const C: &core::ffi::CStr = c\"ascii\"; pub fn f() -> &'static core::ffi::CStr { C }",
            )],
            &scratch_options(profile),
        );
        if !got.as_ref().is_err_and(|e| {
            e.contains("make such a constant a static, or inline the literal inside a function")
        }) {
            failures.push(format!("{profile:?}: {got:?}"));
        }
        for code in [
            "pub static C: &core::ffi::CStr = c\"é\"; pub fn f() -> &'static core::ffi::CStr { C }",
            "pub fn f() -> &'static core::ffi::CStr { c\"é\" }",
        ] {
            let got = scan_of(&[("k/src/lib.rs", code)], &scratch_options(profile))
                .map(|s| s.inv.glyphs.into_keys().collect::<Vec<_>>());
            if got != Ok(vec!["é".to_owned()]) {
                failures.push(format!("{profile:?}: {code}: {got:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn external_constants_and_static_headers_require_a_prefix_round_five() {
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        for (dep, source, item) in [
            (
                "pub const ARROW: &str = \"⇒\";",
                "pub fn f() -> &'static str { shim::ARROW }",
                "shim::ARROW",
            ),
            (
                "pub const ARROW: &str = \"⇒\";",
                "pub fn f() -> &'static str { const { shim::ARROW } }",
                "shim::ARROW",
            ),
            (
                "pub const SPIN: [char; 2] = ['◐', '◓'];",
                "pub fn f(i: usize) -> char { shim::SPIN[i % 2] }",
                "shim::SPIN",
            ),
            (
                "pub const LIST: &[&str] = &[\"⣾\", \"⣽\"];",
                "pub fn f(i: usize) -> &'static str { shim::LIST[i % 2] }",
                "shim::LIST",
            ),
            (
                "pub static SPIN: &[char] = &['◐', '◓'];",
                "pub fn f(i: usize) -> char { shim::SPIN[i % 2] }",
                "shim::SPIN",
            ),
            (
                "pub static LABEL: &str = \"⇒\";",
                "pub fn f() -> &'static str { shim::LABEL }",
                "shim::LABEL",
            ),
        ] {
            let got = scan_of(
                &[
                    (
                        "Cargo.toml",
                        "[workspace]\nresolver = \"3\"\nmembers = [\"k\"]\nexclude = [\"shim\"]\n",
                    ),
                    (
                        "k/Cargo.toml",
                        "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[dependencies]\nshim = { path = \"../shim\" }\n",
                    ),
                    ("k/src/lib.rs", source),
                    (
                        "shim/Cargo.toml",
                        "[package]\nname = \"shim\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
                    ),
                    ("shim/src/lib.rs", dep),
                ],
                &scratch_options(profile),
            );
            if !got
                .as_ref()
                .is_err_and(|e| e.contains("EXTERNAL_CONSTS") && e.contains(item))
            {
                failures.push(format!("{profile:?} {source}: {got:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn ratatui_static_headers_use_the_path_table_round_five() {
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        let got = scan_of(
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nresolver = \"3\"\nmembers = [\"k\"]\nexclude = [\"ratatui-glyphs\"]\n",
                ),
                (
                    "k/Cargo.toml",
                    "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[dependencies]\nratatui-glyphs = { path = \"../ratatui-glyphs\" }\n",
                ),
                (
                    "k/src/lib.rs",
                    "pub fn f(i: usize) -> char { ratatui_glyphs::SPIN[i % 2] }",
                ),
                (
                    "ratatui-glyphs/Cargo.toml",
                    "[package]\nname = \"ratatui-glyphs\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
                ),
                (
                    "ratatui-glyphs/src/lib.rs",
                    "pub static SPIN: &[char] = &['◐', '◓'];",
                ),
            ],
            &scratch_options(profile),
        );
        if !got
            .as_ref()
            .is_err_and(|e| e.contains("ratatui_glyphs::SPIN"))
        {
            failures.push(format!("{profile:?}: {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn external_prefixes_missing_from_a_locked_scan_are_stale_round_five() {
    let dir = scratch(&[("k/src/lib.rs", "pub const TEXT: &str = \"界\";")]).unwrap();
    let _one = SCRATCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Resolve this synthetic graph before requesting a locked scan, so lockfile drift cannot be the refusal.
    cargo_metadata(dir.path(), &toolchain().unwrap(), false).unwrap();
    let mut opts = scratch_options(PROFILES);
    opts.locked = true;
    let got = scan(dir.path(), &opts);
    assert!(
        got.as_ref()
            .is_err_and(|e| e.contains("EXTERNAL_CONSTS lists prefixes the code no longer has")),
        "{got:?}"
    );
}

#[test]
fn opaque_text_constants_require_evaluated_storage_round_five() {
    let helper = "pub struct Text([u8; 4]); const fn joined() -> Text { Text([b\"\\xf0\\x93\"[0], b\"\\xf0\\x93\"[1], b\"\\x80\\x82\"[0], b\"\\x80\\x82\"[1]]) }";
    let mut failures = Vec::new();
    for profile in [&["dev"][..], &["release"][..]] {
        for body in [
            "pub const TEXT: Text = joined(); pub fn f() -> [u8; 4] { TEXT.0 }",
            "pub fn f() -> [u8; 4] { const { joined() }.0 }",
            "pub const TEXT: Text = Text([b\"\\xf0\\x93\"[0], b\"\\xf0\\x93\"[1], b\"\\x80\\x82\"[0], b\"\\x80\\x82\"[1]]); pub fn f() -> [u8; 4] { TEXT.0 }",
        ] {
            let code = format!("{helper} {body}");
            let got = scan_of(&[("k/src/lib.rs", &code)], &scratch_options(profile));
            if !got.as_ref().is_err_and(|e| {
                e.contains("computed text constant") && e.contains("static or a literal")
            }) {
                failures.push(format!("{profile:?} {body}: {got:?}"));
            }
        }
        let code = format!(
            "{helper} pub static TEXT: Text = joined(); pub fn f() -> &'static [u8; 4] {{ &TEXT.0 }}"
        );
        let got = scan_of(&[("k/src/lib.rs", &code)], &scratch_options(profile))
            .map(|s| s.inv.glyphs.into_keys().collect::<Vec<_>>());
        if got != Ok(vec!["𓀂".to_owned()]) {
            failures.push(format!("{profile:?}: evaluated opaque static: {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn width_module_mir_has_no_env_or_path_hint_access() {
    // 1. Real product MIR (dev + release). W12 rejects `std::` in hoh-width; `hoh-client::width`
    // is not the width crate. This test still rejects env, fs, process and path-hint literals.
    let (_, s) = product().as_ref().unwrap();
    assert!(
        !s.width_bodies.is_empty(),
        "expected production MIR bodies under hoh-client::width::"
    );
    assert!(
        s.width_dep_profiles.contains("dev") && s.width_dep_profiles.contains("release"),
        "expected hoh-client dep-info checked in both dev and release, got {:?}",
        s.width_dep_profiles
    );
    assert!(
        s.call_graph_profiles.contains("dev") && s.call_graph_profiles.contains("release"),
        "call graph must start in both profiles before any early return, got {:?}",
        s.call_graph_profiles
    );
    assert_eq!(
        s.width_adopts_values.get("dev"),
        Some(&true),
        "expected ADOPTS_LAST_COLUMN_EXCEPTION == true in dev MIR: {:?}",
        s.width_adopts_values
    );
    assert_eq!(
        s.width_adopts_values.get("release"),
        Some(&true),
        "expected ADOPTS_LAST_COLUMN_EXCEPTION == true in release MIR: {:?}",
        s.width_adopts_values
    );
    assert!(
        s.width_env_hits.is_empty(),
        "production hoh-client::width::* MIR/dep-info/call-graph must not access env/fs/process, unallowed crates, non-fixture includes, or non-embedded Intersection:\n{:?}",
        s.width_env_hits
    );
}

fn hit_text(scan: &Scan) -> String {
    scan.width_env_hits
        .iter()
        .map(|(place, why)| format!("{place}: {why}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// G5 (ii): the call graph records both profiles before any early return.
#[test]
fn test_t07s4b2_g5_call_graph_runs_in_dev_and_release() {
    let (_, s) = product().as_ref().unwrap();
    assert!(
        s.call_graph_profiles.contains("dev") && s.call_graph_profiles.contains("release"),
        "{:?}",
        s.call_graph_profiles
    );
}

/// G5 (iv): a width closure is a child edge.
#[test]
fn test_t07s4b2_g5_closure_child_edges_are_followed() {
    let scan = scan_of(
        &[(
            "crates/hoh-width/src/lib.rs",
            "#![no_std]\npub fn f() -> u8 { let c = || 1u8; c() }\n",
        )],
        &scratch_options(&["dev"]),
    )
    .unwrap();
    assert!(
        scan.closure_child_edges > 0,
        "closure_child_edges={}",
        scan.closure_child_edges
    );
    assert!(
        scan.width_env_hits.is_empty(),
        "a local closure is inside width: {}",
        hit_text(&scan)
    );
}

/// G5 (v): an inherent method whose MIR body name is `<impl at ...>::m` is still an edge.
#[test]
fn test_t07s4b2_g5_local_method_edges_are_followed() {
    let scan = scan_of(
        &[(
            "crates/hoh-width/src/lib.rs",
            "#![no_std]\n\
             pub struct S;\n\
             impl S { pub fn m(&self) -> u8 { 1 } }\n\
             pub fn f() -> u8 { S.m() }\n",
        )],
        &scratch_options(&["dev"]),
    )
    .unwrap();
    assert!(
        scan.local_method_edges > 0,
        "local_method_edges={}",
        scan.local_method_edges
    );
}

/// G6: printed diagnostics name the rule and the length for every sample, and no
/// printed diagnostic contains the synthetic literal. Structured hits keep the text.
#[test]
fn test_t07s4b2_g6_literal_hit_names_length_only() {
    let scan = scan_of(
        &[(
            "crates/hoh-width/src/lib.rs",
            "pub fn len4() -> &'static str { \"TMUX\" }\n\
             pub fn len9() -> &'static str { \"TMUX_PANE\" }\n\
             pub fn len18() -> &'static str { \"/proc/self/environ\" }\n",
        )],
        &scratch_options(&["dev"]),
    )
    .unwrap();
    let printed = hit_text(&scan);
    let structured: BTreeSet<&str> = scan
        .direct_literal_hits
        .iter()
        .map(|(_, why)| why.as_str())
        .collect();
    // cbfa2f08d's per-sample call-graph record (`reachable(… len=N`), kept beside
    // the whole-print non-echo check (T07S4B2-R-451, R-352).
    let call_graph: BTreeSet<&str> = scan
        .width_env_hits
        .iter()
        .map(|(_, why)| why.as_str())
        .collect();
    let samples = [
        ("TMUX", 4usize),
        ("TMUX_PANE", 9),
        ("/proc/self/environ", 18),
    ];
    for (literal, len) in samples {
        assert!(
            !printed.contains(literal),
            "printed diagnostic echoed a sample of len={len}"
        );
        assert!(
            printed.contains("rule=G6") && printed.contains(&format!("len={len}")),
            "printed diagnostic missed len={len}"
        );
        assert!(
            structured.contains(format!("literal \"{literal}\"").as_str()),
            "structured hit missed len={len}"
        );
        let len_token = format!("len={len}");
        assert!(
            call_graph.iter().any(|w| {
                w.starts_with("reachable(")
                    && w.contains("rule=G6")
                    && w.ends_with(&len_token)
                    && !w.contains(literal)
            }),
            "call-graph record missed len={len}"
        );
    }
}

const W9_LOCK_HEADER: &str = "\
# Amendment 9
# command: HOH_W9_LOCK_PRINT=1 <ui_glyph_inventory-test> --exact test_t07s4b2_w9_print_production_edge_lock --nocapture
";

fn forbidden_width_callee(callee: &str) -> bool {
    let segs: Vec<&str> = callee.split("::").filter(|seg| !seg.is_empty()).collect();
    let last = segs.last().copied().unwrap_or("");
    if matches!(
        last,
        "build_intersection_adopting" | "build_intersection" | "load_embedded_tables"
    ) {
        return true;
    }
    segs.len() >= 2
        && matches!(
            (segs[segs.len() - 2], last),
            ("Intersection", "build") | ("Intersection", "of")
        )
}

/// The debug-only corpus client consumes synthetic observations (AC-015-01).
/// Its MIR edges are locked separately. Require the exact union of these and
/// W9's unchanged production lock. No other caller, profile or builder is exempt.
/// draw_hits also rejects *any* corpus body in release, even with no width edge.
fn edge_lock_text(scan: &Scan) -> Result<String, String> {
    let fixture = [
        ("load", "Intersection"),
        ("load", "Intersection::check_fallback"),
        ("load", "Intersection::of"),
        ("load", "PathTable"),
        ("load", "TableError"),
        ("load", "observed"),
        ("load::{closure#0}", "TableError"),
        ("load::{closure#1}", "TableError"),
        ("load::{closure#2}", "Intersection"),
        ("selected", "Intersection"),
    ]
    .map(|(body, item)| {
        (
            "dev".to_owned(),
            "hoh-client".to_owned(),
            format!("tui::corpus::fixture::{body}"),
            format!("hoh_width::{item}"),
        )
    });
    let fixture = BTreeSet::from(fixture);
    if let Some(edge) = fixture.difference(&scan.production_edges).next() {
        return Err(format!("missing debug corpus edge {edge:?}"));
    }
    let mut rows = Vec::new();
    for (profile, caller_crate, caller, callee) in scan.production_edges.difference(&fixture) {
        if forbidden_width_callee(callee) {
            return Err(format!(
                "W9 edges: forbidden profile={profile} caller={caller} callee={callee}"
            ));
        }
        rows.push(serde_json::json!({
            "profile": profile,
            "caller_crate": caller_crate,
            "caller": caller,
            "callee": callee,
        }));
    }
    let json = serde_json::to_string_pretty(&rows).map_err(|err| format!("W9 edges: {err}"))?;
    Ok(format!("{W9_LOCK_HEADER}{json}\n"))
}

fn lock_text_forbidden_segment(text: &str) -> Option<&'static str> {
    let mut token = String::new();
    let mut prev = String::new();
    let mut found = None;
    for ch in text.chars().chain(std::iter::once('\n')) {
        if ch == '_' || ch.is_ascii_alphanumeric() {
            token.push(ch);
            continue;
        }
        if token.is_empty() {
            continue;
        }
        if matches!(
            token.as_str(),
            "build_intersection_adopting" | "build_intersection" | "load_embedded_tables"
        ) {
            found = Some(match token.as_str() {
                "build_intersection_adopting" => "build_intersection_adopting",
                "build_intersection" => "build_intersection",
                _ => "load_embedded_tables",
            });
        }
        if prev == "Intersection" && matches!(token.as_str(), "build" | "of") {
            found = Some(if token == "build" {
                "Intersection::build"
            } else {
                "Intersection::of"
            });
        }
        prev = std::mem::take(&mut token);
        if found.is_some() {
            return found;
        }
    }
    found
}

fn between_sentinels(text: &str, begin: &str, end: &str, rule: &str) -> Result<String, String> {
    let Some(start) = text.find(begin) else {
        return Err(format!("{rule}: missing {begin}"));
    };
    let rest = &text[start + begin.len()..];
    let Some(stop) = rest.find(end) else {
        return Err(format!("{rule}: missing {end}"));
    };
    let mut body = rest[..stop].trim_matches('\n').to_owned();
    body.push('\n');
    Ok(body)
}

fn edge_diff(found_text: &str, locked_text: &str) -> Result<(), String> {
    let parse = |text: &str| -> Result<Vec<serde_json::Value>, String> {
        let json: String = text
            .lines()
            .filter(|line| !line.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        serde_json::from_str(&json).map_err(|err| format!("W9 edges: json: {err}"))
    };
    let found = parse(found_text)?;
    let locked = parse(locked_text)?;
    let key = |row: &serde_json::Value| {
        format!(
            "{}\t{}\t{}\t{}",
            row.get("profile")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(""),
            row.get("caller_crate")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(""),
            row.get("caller")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(""),
            row.get("callee")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        )
    };
    let got: BTreeSet<String> = found.iter().map(key).collect();
    let want: BTreeSet<String> = locked.iter().map(key).collect();
    let mut errors = Vec::new();
    for extra in got.difference(&want) {
        let parts: Vec<&str> = extra.split('\t').collect();
        errors.push(format!(
            "W9 edges: extra profile={} caller={} callee={}",
            parts.first().copied().unwrap_or(""),
            parts.get(2).copied().unwrap_or(""),
            parts.get(3).copied().unwrap_or("")
        ));
    }
    for stale in want.difference(&got) {
        let parts: Vec<&str> = stale.split('\t').collect();
        errors.push(format!(
            "W9 edges: stale profile={} caller={} callee={}",
            parts.first().copied().unwrap_or(""),
            parts.get(2).copied().unwrap_or(""),
            parts.get(3).copied().unwrap_or("")
        ));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

#[test]
fn test_t07s4b2_w9_print_production_edge_lock() -> Result<(), String> {
    if std::env::var_os("HOH_W9_LOCK_PRINT").is_none() {
        return Ok(());
    }
    // A scan of its own. The edges are the MIR's alone (`production_edges_of`), so the HIR trees, half of a scan's work,
    // are left to `product`, whose tests judge what is in them.
    let (_, scan) = scan_repository(false)?;
    let body = edge_lock_text(&scan)?;
    println!("HOH_W9_LOCK_BEGIN");
    print!("{body}");
    println!("HOH_W9_LOCK_END");
    Ok(())
}

fn checked_width_edges(scan: &Scan) -> Result<String, String> {
    let path = repository().join("tests/fixtures/terminal-width/hoh-width-production-edges.json");
    if !path.is_file() {
        return Err("W9 edges: lock missing".to_owned());
    }
    let rendered = edge_lock_text(scan)?;
    let locked = std::fs::read_to_string(&path).map_err(|err| format!("W9 edges: {err}"))?;
    if let Some(hit) = lock_text_forbidden_segment(&locked) {
        return Err(format!("W9 edges: lock forbidden {hit}"));
    }
    if !locked.starts_with(W9_LOCK_HEADER) {
        return Err("W9 edges: header".to_owned());
    }
    edge_diff(&rendered, &locked)?;
    Ok(locked)
}

#[test]
fn test_t07s4b2_w9_production_edges_match_lock() -> Result<(), String> {
    let pair = product().as_ref().map_err(|err| err.clone())?;
    let locked = checked_width_edges(&pair.1)?;
    let exe = std::env::current_exe().map_err(|err| format!("W9 edges: {err}"))?;
    let output = std::process::Command::new(exe)
        .args([
            "--exact",
            "test_t07s4b2_w9_print_production_edge_lock",
            "--nocapture",
        ])
        .env("HOH_W9_LOCK_PRINT", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|err| format!("W9 edges: regen {err}"))?;
    if !output.status.success() {
        return Err(format!("W9 edges: regen exit {}", output.status));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let regenerated =
        between_sentinels(&stdout, "HOH_W9_LOCK_BEGIN", "HOH_W9_LOCK_END", "W9 edges")?;
    if regenerated != locked {
        return Err("W9 edges: command output differs from the lock file".to_owned());
    }
    Ok(())
}

// --- Amendment 10 C3+ and Amendment 11 D1/D2. ---

/// The seam body, quoted from hoh-width dev MIR:
/// `fn embedded::build_intersection_adopting(_1: bool) -> core::result::Result<Intersection, TableError> {`
const SEAM_MIR_BODY: &str = "embedded::build_intersection_adopting";

/// Amendment 11 D2. A substring of the seam name is not the seam. The two promoted
/// constants are separate MIR bodies of that one function, not another function.
/// Amendment 13 G2e (R-804): the exemption is these two MIR body literals in this
/// function. Mutant m15 is m15b, editing this function (adding the production
/// entry). There is no `SEAM_PROMOTED_CONST` array to widen.
fn is_adopting_seam(package: &str, body: &str) -> bool {
    package == "hoh-width"
        && (body == SEAM_MIR_BODY
            || body == "embedded::build_intersection_adopting::{constant#0}"
            || body == "embedded::build_intersection_adopting::{constant#1}")
}

struct ConstGenericCalls {
    hits: Vec<String>,
    record: Vec<bool>,
}

/// Arguments of one turbofish, split on commas at depth 1. A trailing comma is an
/// empty extra argument. Running out of tokens (the 4-token `::<true` window) keeps
/// the argument that was open.
fn split_const_args<'a>(tokens: &[&'a str]) -> (Vec<Vec<&'a str>>, usize) {
    let mut args: Vec<Vec<&str>> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut depth = 1i32;
    let mut consumed = 0usize;
    for tok in tokens {
        consumed += 1;
        if *tok == "<" {
            depth += 1;
            cur.push(*tok);
        } else if *tok == ">" {
            depth -= 1;
            if depth == 0 {
                if !cur.is_empty() {
                    args.push(cur);
                } else if !args.is_empty() {
                    args.push(Vec::new());
                }
                return (args, consumed);
            }
            cur.push(*tok);
        } else if *tok == "," && depth == 1 {
            args.push(std::mem::take(&mut cur));
        } else {
            cur.push(*tok);
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    } else if !args.is_empty() {
        args.push(Vec::new());
    }
    (args, consumed)
}

/// Where production instantiates a builder with the adopted constant, and the builder it names there: rustc prints
/// the constant as the literal `true` in these two bodies.
fn is_production_instantiation(body: &str, callee: &str) -> bool {
    match callee {
        "build_intersection" => body == "embedded::build_production_intersection",
        "Intersection::build" => {
            body.starts_with("<impl at crates/hoh-width/src/lib.rs:") && body.ends_with(">::of")
        }
        _ => false,
    }
}

fn classify_const_call(out: &mut ConstGenericCalls, body: &str, callee: &str, args: &[Vec<&str>]) {
    let records_bool = callee == "build_intersection" || callee == "Intersection::build";
    if args.len() != 1 {
        out.hits.push("rule=C3+ item=extra-argument".to_owned());
        out.hits.push("rule=G4 item=extra-argument".to_owned());
        return;
    }
    let arg = args[0].as_slice();
    if arg == ["true"] {
        if is_production_instantiation(body, callee) {
            // The constant is adopted (CR-048 decision 2).
        } else if callee == "build_intersection" {
            out.hits
                .push("rule=C3+ item=build_intersection::<true>".to_owned());
            out.hits.push(format!("rule=D2 item={body}"));
        } else {
            out.hits.push(format!("rule=C3+ item={callee}::<true>"));
            out.hits.push(format!("rule=G4 item={callee}::<true>"));
        }
        if records_bool {
            out.record.push(true);
        }
        return;
    }
    if arg == ["false"] {
        // Not what production adopts: only the seam, which never reaches this function, builds that intersection.
        out.hits.push(format!("rule=C3+ item={callee}::<false>"));
        out.hits.push(format!("rule=G4 item={callee}::<false>"));
        if records_bool {
            out.record.push(false);
        }
        return;
    }
    if r700_is_builder(body) {
        return;
    }
    out.hits.push(format!("rule=C3+ item={body} non-literal"));
    out.hits.push(format!("rule=G4 item={body} non-literal"));
}

/// G2c/G2d. The four builders are callees. Literal `true` fails by name outside the
/// seam and the two production entries; literal `false` fails by name outside the
/// seam. Both are recorded only for `build_intersection` and `Intersection::build`. A further argument fails by name and records nothing.
/// One non-literal argument inside a builder body stays allowed.
fn const_generic_calls(body: &str, tokens: &[&str]) -> ConstGenericCalls {
    let mut out = ConstGenericCalls {
        hits: Vec::new(),
        record: Vec::new(),
    };
    let mut i = 0usize;
    while i < tokens.len() {
        let name = tokens[i];
        let callee = if name == "build_intersection"
            || name == "intersect_ranges"
            || name == "intersect_sequences"
        {
            Some(name)
        } else if name == "build"
            && i >= 2
            && tokens[i - 1] == "::"
            && tokens[i - 2] == "Intersection"
        {
            Some("Intersection::build")
        } else {
            None
        };
        if let Some(callee) = callee
            && tokens.get(i + 1) == Some(&"::")
            && tokens.get(i + 2) == Some(&"<")
        {
            let (args, consumed) = split_const_args(&tokens[i + 3..]);
            classify_const_call(&mut out, body, callee, &args);
            i += 3 + consumed;
            continue;
        }
        i += 1;
    }
    out
}

fn c3_adopting_hits(package: &str, body: &str, tokens: &[&str]) -> Vec<String> {
    if is_adopting_seam(package, body) {
        return Vec::new();
    }
    let mut hits = Vec::new();
    if tokens.contains(&"build_intersection_adopting") {
        hits.push("rule=C3+ item=build_intersection_adopting".to_owned());
        hits.push(format!("rule=D2 item={body}"));
    }
    hits.extend(const_generic_calls(body, tokens).hits);
    hits
}

fn mir_body(package: &str, name: &str, runs: &[&[&str]]) -> MirBody {
    MirBody {
        package: package.to_owned(),
        krate: package.replace('-', "_"),
        name: name.to_owned(),
        runs: runs
            .iter()
            .map(|segs| segs.iter().map(|seg| (*seg).to_owned()).collect())
            .collect(),
        trait_calls: Vec::new(),
        forbidden_literals: Vec::new(),
        client_inputs: Vec::new(),
        draws: BTreeSet::new(),
    }
}

#[test]
fn test_t07s4b2_c3_tests_body_is_a_production_edge() {
    let mut scan = Scan::default();
    scan.mir_bodies.insert(
        "dev".to_owned(),
        vec![mir_body(
            "hoh-client",
            "r651::tests::adopt_cells",
            &[&["hoh_width", "embedded", "build_intersection_adopting"]],
        )],
    );
    let edges = production_edges_of(&scan);
    assert!(
        edges.iter().any(|edge| {
            edge.1 == "hoh-client"
                && edge.2 == "r651::tests::adopt_cells"
                && edge.3 == "hoh_width::embedded::build_intersection_adopting"
        }),
        "plant accepted: r651::tests:: body was not a production edge ({edges:?})"
    );
}

#[test]
fn test_t07s4b2_c3_w12_tests_body_names_std() {
    let mut scan = Scan::default();
    scan.mir_bodies.insert(
        "dev".to_owned(),
        vec![mir_body(
            "hoh-width",
            "g5::tests::std_plant",
            &[&["std", "env", "var_os"]],
        )],
    );
    let hits = w12_std_hits(&scan);
    assert!(
        hits.iter()
            .any(|hit| hit == "W12 std: profile=dev crate=hoh-width body=g5::tests::std_plant path=std::env::var_os"),
        "plant accepted: std path in a ::tests:: width body passed W12 ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_c3_reexport_path_is_a_width_item() {
    let cases = [
        (
            [
                "hoh_client",
                "hoh_width",
                "embedded",
                "build_intersection_adopting",
            ],
            "hoh_width::embedded::build_intersection_adopting",
        ),
        (
            ["hoh_client", "hoh_width", "Intersection", "of"],
            "hoh_width::Intersection::of",
        ),
    ];
    for (segs, want) in cases {
        let owned = segs.map(str::to_owned);
        let got = as_width_item("hoh-app", &owned).map(|item| item.join("::"));
        assert_eq!(
            got.as_deref(),
            Some(want),
            "plant accepted: rule=C3+ item={want} got={got:?}"
        );
    }
}

/// Amendment 11 D1. Forms `as_width_item` accepts. This rustc printed only the `hoh_width` spelling:
/// `_0 = hoh_width::embedded::build_intersection_adopting(const true) -> [return: bb1, unwind continue];`
/// `_0 = hoh_client::hoh_width::embedded::build_intersection_adopting(const true) -> [return: bb1, unwind continue];`
/// `hoh_client::width::` and `width::` are accepted and were not emitted.
#[test]
fn test_t07s4b2_d1_as_width_item_forms() {
    let own = |segs: &[&str]| segs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let joined = |package: &str, segs: &[&str]| {
        as_width_item(package, &own(segs)).map(|item| item.join("::"))
    };
    assert_eq!(
        joined(
            "hoh-app",
            &["hoh_width", "embedded", "build_intersection_adopting"]
        )
        .as_deref(),
        Some("hoh_width::embedded::build_intersection_adopting")
    );
    assert_eq!(
        joined(
            "hoh-app",
            &[
                "hoh_client",
                "hoh_width",
                "embedded",
                "build_intersection_adopting"
            ]
        )
        .as_deref(),
        Some("hoh_width::embedded::build_intersection_adopting")
    );
    assert_eq!(
        joined(
            "hoh-app",
            &[
                "hoh_client",
                "width",
                "embedded",
                "build_intersection_adopting"
            ]
        )
        .as_deref(),
        Some("hoh_width::embedded::build_intersection_adopting")
    );
    assert_eq!(
        joined(
            "hoh-client",
            &["width", "embedded", "build_intersection_adopting"]
        )
        .as_deref(),
        Some("hoh_width::embedded::build_intersection_adopting")
    );
    assert_eq!(
        joined(
            "hoh-client",
            &["hw", "embedded", "build_intersection_adopting"]
        )
        .as_deref(),
        None
    );
}

#[test]
fn test_t07s4b2_c3_production_adopting_caller_fails() {
    // Real MIR body name, quoted from hoh-width dev MIR (`fn embedded::build_production_intersection`).
    let hits = c3_adopting_hits(
        "hoh-width",
        "embedded::build_production_intersection",
        &["build_intersection_adopting", "(", "true", ")"],
    );
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=C3+ item=build_intersection_adopting"),
        "plant accepted: rule=C3+ item=build_intersection_adopting did not fire ({hits:?})"
    );
    let turbofish = c3_adopting_hits(
        "hoh-width",
        "embedded::probe_literal_true",
        &["build_intersection", "::", "<", "true"],
    );
    assert!(
        turbofish
            .iter()
            .any(|hit| hit == "rule=C3+ item=build_intersection::<true>"),
        "plant accepted: rule=C3+ item=build_intersection::<true> did not fire ({turbofish:?})"
    );
}

/// The constant is adopted (M4-T07 S4b-2 2b-1): its literal is accepted in the two production entries and nowhere
/// else, and the literal of the other value is named everywhere, the entries included.
#[test]
fn t07s4b2b_only_the_production_entries_instantiate_the_adopted_constant() {
    let entry = "embedded::build_production_intersection";
    let of = "<impl at crates/hoh-width/src/lib.rs:266:1: 266:18>::of";
    let hits = |callee: &str, value: &str, body: &str| {
        r700_hits(&format!("_0 = {callee}::<{value}>() -> bb1;"), body).expect("lex")
    };
    let (embedded, built) = ("embedded::build_intersection", "Intersection::build");
    assert_eq!(hits(embedded, "true", entry), Vec::<String>::new());
    assert_eq!(hits(built, "true", of), Vec::<String>::new());
    for (callee, value, body) in [
        (embedded, "true", of),
        (built, "true", entry),
        (embedded, "true", "embedded::probe"),
        (built, "true", "embedded::probe"),
        (embedded, "false", entry),
        (built, "false", of),
        ("intersect_ranges", "false", entry),
        ("intersect_sequences", "false", of),
    ] {
        let want = format!(
            "rule=C3+ item={}::<{value}>",
            callee.trim_start_matches("embedded::")
        );
        let got = hits(callee, value, body);
        assert!(
            got.contains(&want),
            "plant accepted: {want} in {body} did not fire ({got:?})"
        );
    }
}

fn r700_hits(line: &str, body: &str) -> Result<Vec<String>, String> {
    let tokens = lex(line)?;
    let mut scan = Scan::default();
    record_build_bool(&tokens, "dev", "hoh-width", body, &mut scan);
    Ok(scan
        .width_env_hits
        .iter()
        .map(|(_, hit)| hit.clone())
        .collect())
}

#[test]
fn test_t07s4b2_r700_gen_nonliteral_const_arg_fails() {
    // Plant gen dev MIR. The line `_0 = embedded::build_intersection::<A>()` is inside
    // body `embedded::build_with`. This test attributes it to the production entry,
    // which is not a builder. Command: RUSTC_BOOTSTRAP=<members> cargo rustc --offline --locked -p hoh-width --lib --profile dev --target-dir <own> -- --cap-lints=allow --emit=mir=<f> -Ztrim-diagnostic-paths=false -Zinline-mir=no -Zno-codegen
    let hits = r700_hits(
        "        _0 = embedded::build_intersection::<A>() -> [return: bb1, unwind continue];",
        "embedded::build_production_intersection",
    )
    .expect("lex");
    assert!(
        hits.iter().any(|hit| {
            hit == "rule=C3+ item=embedded::build_production_intersection non-literal"
        }),
        "plant accepted: rule=C3+ item=embedded::build_production_intersection non-literal did not fire ({hits:?})"
    );
    assert!(
        hits.iter().any(|hit| {
            hit == "rule=G4 item=embedded::build_production_intersection non-literal"
        }),
        "plant accepted: rule=G4 item=embedded::build_production_intersection non-literal did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r700_gen2_const_expr_arg_fails() {
    // Plant gen2 dev MIR, body `embedded::build_with` (not a builder).
    // Command: RUSTC_BOOTSTRAP=<members> cargo rustc -p hoh-width --lib --profile dev --locked -- --cap-lints=allow --emit=mir=<f> -Ztrim-diagnostic-paths=false -Zinline-mir=no -Zno-codegen
    // Quoted from mir-excerpts.txt. rustc prints `<A>`, not `::<{ ADOPTS_LAST_COLUMN_EXCEPTION }>`.
    let hits = r700_hits(
        "        _0 = embedded::build_intersection::<A>() -> [return: bb1, unwind continue];",
        "embedded::build_with",
    )
    .expect("lex");
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=C3+ item=embedded::build_with non-literal"),
        "plant accepted: rule=C3+ item=embedded::build_with non-literal did not fire ({hits:?})"
    );
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=G4 item=embedded::build_with non-literal"),
        "plant accepted: rule=G4 item=embedded::build_with non-literal did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r700_intersection_build_nonliteral_fails() {
    // Plant: unplanted hoh-width dev MIR. The line is inside body
    // `embedded::build_intersection`; this test attributes it to the production
    // entry, which is not a builder. Command: RUSTC_BOOTSTRAP=<members> cargo rustc -p hoh-width --lib --profile dev --locked -- --cap-lints=allow --emit=mir=<f> -Ztrim-diagnostic-paths=false -Zinline-mir=no -Zno-codegen
    let hits = r700_hits(
        "        _0 = Intersection::build::<ADOPT_LAST_COLUMN>(move _7, copy _8) -> [return: bb7, unwind: bb9];",
        "embedded::build_production_intersection",
    )
    .expect("lex");
    assert!(
        hits.iter().any(|hit| {
            hit == "rule=C3+ item=embedded::build_production_intersection non-literal"
        }),
        "plant accepted: rule=C3+ item=embedded::build_production_intersection non-literal did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r700_literal_false_is_not_a_nonliteral_hit() {
    // Plant: unplanted hoh-width dev MIR, body embedded::build_production_intersection.
    // Command: RUSTC_BOOTSTRAP=<members> cargo rustc -p hoh-width --lib --profile dev --locked -- --cap-lints=allow --emit=mir=<f> -Ztrim-diagnostic-paths=false -Zinline-mir=no -Zno-codegen
    let hits = r700_hits(
        "        _0 = embedded::build_intersection::<false>() -> [return: bb1, unwind continue];",
        "embedded::build_production_intersection",
    )
    .expect("lex");
    assert!(
        hits.iter().all(|hit| !hit.contains("non-literal")),
        "literal false was refused ({hits:?})"
    );
}

/// Unplanted hoh-width dev hir-tree lines for embedded::build_intersection (const param ADOPT_LAST_COLUMN: bool). Plant: unplanted hoh-width. Command: RUSTC_BOOTSTRAP=hoh_width cargo rustc --quiet --offline --locked -p hoh-width --lib --profile dev -- --cap-lints=allow -Zunpretty=hir-tree --emit=mir=<unused>. Lines between kind: Fn and GenericParam are omitted; each line is verbatim.
const R800_HIR_BUILD_INTERSECTION: &str = r#"DefId(0:108 ~ hoh_width[e084]::embedded::build_intersection) => OwnerNodes {
        node: Item(
                kind: Fn {
                            GenericParam {
                                hir_id: HirId(DefId(0:108 ~ hoh_width[e084]::embedded::build_intersection).45),
                                def_id: DefId(0:109 ~ hoh_width[e084]::embedded::build_intersection::ADOPT_LAST_COLUMN),
                                name: Plain(
                                    ADOPT_LAST_COLUMN#0,
                                ),
                                span: crates/hoh-width/src/embedded.rs:65:34: 65:63 (#0),
                                pure_wrt_drop: false,
                                kind: Const {
                                    ty: Ty {
                                        hir_id: HirId(DefId(0:108 ~ hoh_width[e084]::embedded::build_intersection).43),
                                        span: crates/hoh-width/src/embedded.rs:65:59: 65:63 (#0),
                                        kind: Path(
                                            Resolved(
                                                None,
                                                Path {
                                                    span: crates/hoh-width/src/embedded.rs:65:59: 65:63 (#0),
                                                    res: PrimTy(
                                                        Bool,
                                                    ),
                                                    segments: [
                                                        PathSegment {
                                                            ident: bool#0,
                                                            hir_id: HirId(DefId(0:108 ~ hoh_width[e084]::embedded::build_intersection).44),
                                                            res: PrimTy(
                                                                Bool,
                                                            ),
                                                            args: None,
                                                            infer_args: false,
                                                            delegation_child_segment: false,
                                                        },
                                                    ],
                                                },
                                            ),
                                        ),
                                    },
                                    default: None,
                                },
                                colon_span: None,
                                source: Generics,
                            },
"#;

/// Unplanted hoh-width dev hir-tree lines for intersect_ranges. Plant: unplanted hoh-width. Command: RUSTC_BOOTSTRAP=hoh_width cargo rustc --quiet --offline --locked -p hoh-width --lib --profile dev -- --cap-lints=allow -Zunpretty=hir-tree --emit=mir=<unused>.
const R800_HIR_INTERSECT_RANGES: &str = r#"DefId(0:371 ~ hoh_width[e084]::intersect_ranges) => OwnerNodes {
        node: Item(
                kind: Fn {
                            GenericParam {
                                hir_id: HirId(DefId(0:371 ~ hoh_width[e084]::intersect_ranges).317),
                                def_id: DefId(0:372 ~ hoh_width[e084]::intersect_ranges::ADOPT_LAST_COLUMN),
                                name: Plain(
                                    ADOPT_LAST_COLUMN#0,
                                ),
                                span: crates/hoh-width/src/lib.rs:540:21: 540:50 (#0),
                                pure_wrt_drop: false,
                                kind: Const {
                                    ty: Ty {
                                        hir_id: HirId(DefId(0:371 ~ hoh_width[e084]::intersect_ranges).315),
                                        span: crates/hoh-width/src/lib.rs:540:46: 540:50 (#0),
                                        kind: Path(
                                            Resolved(
                                                None,
                                                Path {
                                                    span: crates/hoh-width/src/lib.rs:540:46: 540:50 (#0),
                                                    res: PrimTy(
                                                        Bool,
                                                    ),
                                                    segments: [
                                                        PathSegment {
                                                            ident: bool#0,
                                                            hir_id: HirId(DefId(0:371 ~ hoh_width[e084]::intersect_ranges).316),
                                                            res: PrimTy(
                                                                Bool,
                                                            ),
                                                            args: None,
                                                            infer_args: false,
                                                            delegation_child_segment: false,
                                                        },
                                                    ],
                                                },
                                            ),
                                        ),
                                    },
                                    default: None,
                                },
                                colon_span: None,
                                source: Generics,
                            },
"#;

/// Unplanted hoh-width dev hir-tree lines for intersect_sequences. Plant: unplanted hoh-width. Command: RUSTC_BOOTSTRAP=hoh_width cargo rustc --quiet --offline --locked -p hoh-width --lib --profile dev -- --cap-lints=allow -Zunpretty=hir-tree --emit=mir=<unused>.
const R800_HIR_INTERSECT_SEQUENCES: &str = r#"DefId(0:378 ~ hoh_width[e084]::intersect_sequences) => OwnerNodes {
        node: Item(
                kind: Fn {
                            GenericParam {
                                hir_id: HirId(DefId(0:378 ~ hoh_width[e084]::intersect_sequences).208),
                                def_id: DefId(0:379 ~ hoh_width[e084]::intersect_sequences::ADOPT_LAST_COLUMN),
                                name: Plain(
                                    ADOPT_LAST_COLUMN#0,
                                ),
                                span: crates/hoh-width/src/lib.rs:585:24: 585:53 (#0),
                                pure_wrt_drop: false,
                                kind: Const {
                                    ty: Ty {
                                        hir_id: HirId(DefId(0:378 ~ hoh_width[e084]::intersect_sequences).206),
                                        span: crates/hoh-width/src/lib.rs:585:49: 585:53 (#0),
                                        kind: Path(
                                            Resolved(
                                                None,
                                                Path {
                                                    span: crates/hoh-width/src/lib.rs:585:49: 585:53 (#0),
                                                    res: PrimTy(
                                                        Bool,
                                                    ),
                                                    segments: [
                                                        PathSegment {
                                                            ident: bool#0,
                                                            hir_id: HirId(DefId(0:378 ~ hoh_width[e084]::intersect_sequences).207),
                                                            res: PrimTy(
                                                                Bool,
                                                            ),
                                                            args: None,
                                                            infer_args: false,
                                                            delegation_child_segment: false,
                                                        },
                                                    ],
                                                },
                                            ),
                                        ),
                                    },
                                    default: None,
                                },
                                colon_span: None,
                                source: Generics,
                            },
"#;

/// Unplanted hoh-width dev hir-tree lines for {impl#1}::build (Intersection::build). Plant: unplanted hoh-width. Command: RUSTC_BOOTSTRAP=hoh_width cargo rustc --quiet --offline --locked -p hoh-width --lib --profile dev -- --cap-lints=allow -Zunpretty=hir-tree --emit=mir=<unused>.
const R800_HIR_IMPL_BUILD: &str = r#"DefId(0:347 ~ hoh_width[e084]::{impl#1}::build) => OwnerNodes {
    node: ParentedNode {
        parent: 4294967040,
        node: ImplItem(
                        GenericParam {
                            hir_id: HirId(DefId(0:347 ~ hoh_width[e084]::{impl#1}::build).501),
                            def_id: DefId(0:348 ~ hoh_width[e084]::{impl#1}::build::ADOPT_LAST_COLUMN),
                            name: Plain(
                                ADOPT_LAST_COLUMN#0,
                            ),
                            span: crates/hoh-width/src/lib.rs:283:14: 283:43 (#0),
                            pure_wrt_drop: false,
                            kind: Const {
                                ty: Ty {
                                    hir_id: HirId(DefId(0:347 ~ hoh_width[e084]::{impl#1}::build).499),
                                    span: crates/hoh-width/src/lib.rs:283:39: 283:43 (#0),
                                    kind: Path(
                                        Resolved(
                                            None,
                                            Path {
                                                span: crates/hoh-width/src/lib.rs:283:39: 283:43 (#0),
                                                res: PrimTy(
                                                    Bool,
                                                ),
                                                segments: [
                                                    PathSegment {
                                                        ident: bool#0,
                                                        hir_id: HirId(DefId(0:347 ~ hoh_width[e084]::{impl#1}::build).500),
                                                        res: PrimTy(
                                                            Bool,
                                                        ),
                                                        args: None,
                                                        infer_args: false,
                                                        delegation_child_segment: false,
                                                    },
                                                ],
                                            },
                                        ),
                                    ),
                                },
                                default: None,
                            },
                            colon_span: None,
                            source: Generics,
                        },
"#;

/// Tiny-plant hir-tree lines for embedded::build_production_intersection::build_with (cbgn shape: nested const bool generic). Plant: tiny hoh-width. Command: same cargo rustc -Zunpretty=hir-tree as the scan, on the tiny hoh-width plant (nested build_with and probe_flag); spans are src/lib.rs.
const R800_HIR_BUILD_WITH: &str = r#"DefId(0:7 ~ hoh_width[7e6e]::embedded::build_production_intersection::build_with) => OwnerNodes {
        node: Item(
                kind: Fn {
                            GenericParam {
                                hir_id: HirId(DefId(0:7 ~ hoh_width[7e6e]::embedded::build_production_intersection::build_with).5),
                                def_id: DefId(0:8 ~ hoh_width[7e6e]::embedded::build_production_intersection::build_with::A),
                                name: Plain(
                                    A#0,
                                ),
                                span: src/lib.rs:5:23: 5:36 (#0),
                                pure_wrt_drop: false,
                                kind: Const {
                                    ty: Ty {
                                        hir_id: HirId(DefId(0:7 ~ hoh_width[7e6e]::embedded::build_production_intersection::build_with).3),
                                        span: src/lib.rs:5:32: 5:36 (#0),
                                        kind: Path(
                                            Resolved(
                                                None,
                                                Path {
                                                    span: src/lib.rs:5:32: 5:36 (#0),
                                                    res: PrimTy(
                                                        Bool,
                                                    ),
                                                    segments: [
                                                        PathSegment {
                                                            ident: bool#0,
                                                            hir_id: HirId(DefId(0:7 ~ hoh_width[7e6e]::embedded::build_production_intersection::build_with).4),
                                                            res: PrimTy(
                                                                Bool,
                                                            ),
                                                            args: None,
                                                            infer_args: false,
                                                            delegation_child_segment: false,
                                                        },
                                                    ],
                                                },
                                            ),
                                        ),
                                    },
                                    default: None,
                                },
                                colon_span: None,
                                source: Generics,
                            },
"#;

/// Tiny-plant hir-tree lines for embedded::probe_flag, including the bool return type that is not a const generic. Plant: tiny hoh-width. Command: same cargo rustc -Zunpretty=hir-tree as the scan, on the tiny hoh-width plant (nested build_with and probe_flag); spans are src/lib.rs.
const R800_HIR_PROBE_FLAG: &str = r#"DefId(0:10 ~ hoh_width[7e6e]::embedded::probe_flag) => OwnerNodes {
    node: ParentedNode {
        parent: 4294967040,
        node: Item(
            Item {
                owner_id: DefId(0:10 ~ hoh_width[7e6e]::embedded::probe_flag),
                kind: Fn {
                                    hir_id: HirId(DefId(0:10 ~ hoh_width[7e6e]::embedded::probe_flag).8),
                                    span: src/lib.rs:8:39: 8:43 (#0),
                                    kind: Path(
                                        Resolved(
                                            None,
                                            Path {
                                                span: src/lib.rs:8:39: 8:43 (#0),
                                                res: PrimTy(
                                                    Bool,
                                                ),
                                                segments: [
                                                    PathSegment {
                                                        ident: bool#0,
                                                        hir_id: HirId(DefId(0:10 ~ hoh_width[7e6e]::embedded::probe_flag).9),
                                                        res: PrimTy(
                                                            Bool,
                                                        ),
                                                        args: None,
                                                        infer_args: false,
                                                        delegation_child_segment: false,
                                                    },
                            fn_decl_kind: FnDeclFlags(
                            GenericParam {
                                hir_id: HirId(DefId(0:10 ~ hoh_width[7e6e]::embedded::probe_flag).7),
                                def_id: DefId(0:11 ~ hoh_width[7e6e]::embedded::probe_flag::A),
                                name: Plain(
                                    A#0,
                                ),
                                span: src/lib.rs:8:19: 8:32 (#0),
                                pure_wrt_drop: false,
                                kind: Const {
                                    ty: Ty {
                                        hir_id: HirId(DefId(0:10 ~ hoh_width[7e6e]::embedded::probe_flag).5),
                                        span: src/lib.rs:8:28: 8:32 (#0),
                                        kind: Path(
                                            Resolved(
                                                None,
                                                Path {
                                                    span: src/lib.rs:8:28: 8:32 (#0),
                                                    res: PrimTy(
                                                        Bool,
                                                    ),
                                                    segments: [
                                                        PathSegment {
                                                            ident: bool#0,
                                                            hir_id: HirId(DefId(0:10 ~ hoh_width[7e6e]::embedded::probe_flag).6),
                                                            res: PrimTy(
                                                                Bool,
                                                            ),
                                                            args: None,
                                                            infer_args: false,
                                                            delegation_child_segment: false,
                                                        },
                                                    ],
                                                },
                                            ),
                                        ),
                                    },
                                    default: None,
                                },
                                colon_span: None,
                                source: Generics,
                            },
"#;

#[test]
fn test_t07s4b2_r700_mir_builders_match_literals() {
    let literals = [
        "embedded::build_intersection",
        "<impl at crates/hoh-width/src/lib.rs:266:1: 266:18>::build",
        "intersect_ranges",
        "intersect_sequences",
    ];
    let pinned: BTreeSet<&str> = R700_BUILDERS.iter().copied().collect();
    let want: BTreeSet<&str> = literals.into_iter().collect();
    assert_eq!(literals.len(), R700_BUILDERS.len());
    assert_eq!(want, pinned, "rule=C3+ item=mir-builders");
    // Real dev MIR line inside `embedded::build_intersection`. A builder body may
    // forward its const parameter. Command: RUSTC_BOOTSTRAP=<members> cargo rustc --offline --locked -p hoh-width --lib --profile dev --target-dir <own> -- --cap-lints=allow --emit=mir=<f> -Ztrim-diagnostic-paths=false -Zinline-mir=no -Zno-codegen
    let line = "        _0 = Intersection::build::<ADOPT_LAST_COLUMN>(move _7, copy _8) -> [return: bb7, unwind: bb9];";
    for body in literals {
        let hits = r700_hits(line, body).expect("lex");
        assert!(
            hits.iter().all(|hit| !hit.contains("non-literal")),
            "builder {body} refused its own const parameter ({hits:?})"
        );
    }
    let hits = r700_hits(line, "embedded::build_production_intersection").expect("lex");
    assert!(
        hits.iter().any(|hit| {
            hit == "rule=C3+ item=embedded::build_production_intersection non-literal"
        }),
        "plant accepted: rule=C3+ item=embedded::build_production_intersection non-literal did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r800_hir_builder_paths_match_literals() {
    let literals = [
        "embedded::build_intersection",
        "{impl#1}::build",
        "intersect_ranges",
        "intersect_sequences",
    ];
    let pinned: BTreeSet<&str> = R700_HIR_BUILDERS.iter().copied().collect();
    let want: BTreeSet<&str> = literals.into_iter().collect();
    assert_eq!(literals.len(), R700_HIR_BUILDERS.len());
    assert_eq!(want, pinned, "rule=C3+ item=hir-builders");
}

#[test]
fn test_t07s4b2_r800_builders_are_exempt() {
    let cases = [
        ("embedded::build_intersection", R800_HIR_BUILD_INTERSECTION),
        ("{impl#1}::build", R800_HIR_IMPL_BUILD),
        ("intersect_ranges", R800_HIR_INTERSECT_RANGES),
        ("intersect_sequences", R800_HIR_INTERSECT_SEQUENCES),
    ];
    for (path, hir) in cases {
        let hits = hir_const_bool_hits(hir);
        assert!(
            hits.is_empty(),
            "builder {path} const-bool generic was refused ({hits:?})"
        );
    }
}

/// Amendment 15 R-1010. A builder owner plus a second const parameter (`EXTRA`).
/// An exemption keyed only by the owner path accepts `EXTRA`.
#[test]
fn test_t07s4b2_r1010_extra_const_param_on_builder_fails() {
    let extra = R800_HIR_BUILD_INTERSECTION.replace("ADOPT_LAST_COLUMN", "EXTRA");
    let hir = format!("{R800_HIR_BUILD_INTERSECTION}\n{extra}");
    let hits = hir_const_bool_hits(&hir);
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=C3+ item=embedded::build_intersection const-generic"),
        "plant accepted: rule=C3+ item=embedded::build_intersection const-generic did not fire ({hits:?})"
    );
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=G4 item=embedded::build_intersection const-generic"),
        "plant accepted: rule=G4 item=embedded::build_intersection const-generic did not fire ({hits:?})"
    );
}

/// Amendment 16 R-1053. Tiny hoh-width plant:
/// `pub mod embedded { pub fn build_intersection<const ADOPT_LAST_COLUMN: u8>() {} }`
/// Command: RUSTC_BOOTSTRAP=hoh_width cargo rustc --quiet --offline --locked
/// --manifest-path <plant>/Cargo.toml -p hoh-width --lib --profile dev --target-dir <own>
/// -- --cap-lints=allow -Zunpretty=hir-tree --emit=mir=<unused>
/// Verbatim owner line and GenericParam block. Only the type disqualifies this parameter.
const R1053_HIR_NON_BOOL: &str = r#"DefId(0:4 ~ hoh_width[5816]::embedded::build_intersection) => OwnerNodes {
                            GenericParam {
                                hir_id: HirId(DefId(0:4 ~ hoh_width[5816]::embedded::build_intersection).5),
                                def_id: DefId(0:5 ~ hoh_width[5816]::embedded::build_intersection::ADOPT_LAST_COLUMN),
                                name: Plain(
                                    ADOPT_LAST_COLUMN#0,
                                ),
                                span: src/lib.rs:1:46: 1:73 (#0),
                                pure_wrt_drop: false,
                                kind: Const {
                                    ty: Ty {
                                        hir_id: HirId(DefId(0:4 ~ hoh_width[5816]::embedded::build_intersection).3),
                                        span: src/lib.rs:1:71: 1:73 (#0),
                                        kind: Path(
                                            Resolved(
                                                None,
                                                Path {
                                                    span: src/lib.rs:1:71: 1:73 (#0),
                                                    res: PrimTy(
                                                        Uint(
                                                            u8,
                                                        ),
                                                    ),
                                                    segments: [
                                                        PathSegment {
                                                            ident: u8#0,
                                                            hir_id: HirId(DefId(0:4 ~ hoh_width[5816]::embedded::build_intersection).4),
                                                            res: PrimTy(
                                                                Uint(
                                                                    u8,
                                                                ),
                                                            ),
                                                            args: None,
                                                            infer_args: false,
                                                            delegation_child_segment: false,
                                                        },
                                                    ],
                                                },
                                            ),
                                        ),
                                    },
                                    default: None,
                                },
                                colon_span: None,
                                source: Generics,
                            },
"#;

#[test]
fn test_t07s4b2_r1053_non_bool_adopt_last_column_on_builder_fails() {
    assert_eq!(
        hir_const_bool_hits(R1053_HIR_NON_BOOL),
        [
            "rule=C3+ item=embedded::build_intersection const-generic",
            "rule=G4 item=embedded::build_intersection const-generic",
        ]
    );
}

#[test]
fn test_t07s4b2_r800_cbgn_const_bool_generic_fails() {
    let hits = hir_const_bool_hits(R800_HIR_BUILD_WITH);
    assert!(
        hits.iter().any(|hit| {
            hit == "rule=C3+ item=embedded::build_production_intersection::build_with const-generic"
        }),
        "plant accepted: rule=C3+ item=embedded::build_production_intersection::build_with const-generic did not fire ({hits:?})"
    );
    assert!(
        hits.iter().any(|hit| {
            hit == "rule=G4 item=embedded::build_production_intersection::build_with const-generic"
        }),
        "plant accepted: rule=G4 item=embedded::build_production_intersection::build_with const-generic did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r800_probe_flag_const_bool_generic_fails() {
    let hits = hir_const_bool_hits(R800_HIR_PROBE_FLAG);
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=C3+ item=embedded::probe_flag const-generic"),
        "plant accepted: rule=C3+ item=embedded::probe_flag const-generic did not fire ({hits:?})"
    );
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=G4 item=embedded::probe_flag const-generic"),
        "plant accepted: rule=G4 item=embedded::probe_flag const-generic did not fire ({hits:?})"
    );
    assert!(
        hits.iter().all(|hit| {
            hit == "rule=C3+ item=embedded::probe_flag const-generic"
                || hit == "rule=G4 item=embedded::probe_flag const-generic"
        }),
        "return-type bool was recorded as its own item ({hits:?})"
    );
}

/// Amendment 14 G3f. Real `-Zunpretty=hir-tree` lines. Plant: tiny hoh-width (trait TrMethod fn tr_default<const A: bool>, trait TrConst<const A: bool>, struct S<const A: bool = false> with impl S<true>, type Flag = bool; fn f<const A: Flag>()). Command: RUSTC_BOOTSTRAP=hoh_width cargo rustc --quiet --offline --locked --manifest-path <plant>/Cargo.toml --lib --profile dev --target-dir <own> -- --cap-lints=allow -Zunpretty=hir-tree
/// trait default method TrMethod::tr_default. Each line is verbatim.
const G3F_HIR_TRAIT_DEFAULT: &str = r###"DefId(0:4 ~ hoh_width[5816]::TrMethod::tr_default) => OwnerNodes {
    node: ParentedNode {
        parent: 4294967040,
        node: TraitItem(
            TraitItem {
                ident: tr_default#0,
                owner_id: DefId(0:4 ~ hoh_width[5816]::TrMethod::tr_default),
                generics: Generics {
                    params: [
                        GenericParam {
                            hir_id: HirId(DefId(0:4 ~ hoh_width[5816]::TrMethod::tr_default).7),
                            def_id: DefId(0:5 ~ hoh_width[5816]::TrMethod::tr_default::A),
                            name: Plain(
                                A#0,
                            ),
                            span: src/lib.rs:4:19: 4:32 (#0),
                            pure_wrt_drop: false,
                            kind: Const {
                                ty: Ty {
                                    hir_id: HirId(DefId(0:4 ~ hoh_width[5816]::TrMethod::tr_default).5),
                                    span: src/lib.rs:4:28: 4:32 (#0),
                                    kind: Path(
                                        Resolved(
                                            None,
                                            Path {
                                                span: src/lib.rs:4:28: 4:32 (#0),
                                                res: PrimTy(
                                                    Bool,
                                                ),
                                                segments: [
                                                    PathSegment {
                                                        ident: bool#0,
                                                        hir_id: HirId(DefId(0:4 ~ hoh_width[5816]::TrMethod::tr_default).6),
                                                        res: PrimTy(
                                                            Bool,
                                                        ),
                                                        args: None,
                                                        infer_args: false,
                                                        delegation_child_segment: false,
                                                    },
                                                ],
                                            },
                                        ),
                                    ),
                                },
                                default: None,
                            },
                            colon_span: None,
                            source: Generics,
                        },
"###;

/// trait const parameter TrConst. Each line is verbatim.
const G3F_HIR_TRAIT_CONST: &str = r###"DefId(0:6 ~ hoh_width[5816]::TrConst) => OwnerNodes {
    node: ParentedNode {
        parent: 4294967040,
        node: Item(
            Item {
                owner_id: DefId(0:6 ~ hoh_width[5816]::TrConst),
                kind: Trait {
                    impl_restriction: ImplRestriction {
                        kind: Unrestricted,
                        span: src/lib.rs:9:1: 9:1 (#0),
                    },
                    constness: NotConst,
                    is_auto: No,
                    safety: Safe,
                    ident: TrConst#0,
                    generics: Generics {
                        params: [
                            GenericParam {
                                hir_id: HirId(DefId(0:6 ~ hoh_width[5816]::TrConst).3),
                                def_id: DefId(0:7 ~ hoh_width[5816]::TrConst::A),
                                name: Plain(
                                    A#0,
                                ),
                                span: src/lib.rs:9:15: 9:28 (#0),
                                pure_wrt_drop: false,
                                kind: Const {
                                    ty: Ty {
                                        hir_id: HirId(DefId(0:6 ~ hoh_width[5816]::TrConst).1),
                                        span: src/lib.rs:9:24: 9:28 (#0),
                                        kind: Path(
                                            Resolved(
                                                None,
                                                Path {
                                                    span: src/lib.rs:9:24: 9:28 (#0),
                                                    res: PrimTy(
                                                        Bool,
                                                    ),
                                                    segments: [
                                                        PathSegment {
                                                            ident: bool#0,
                                                            hir_id: HirId(DefId(0:6 ~ hoh_width[5816]::TrConst).2),
                                                            res: PrimTy(
                                                                Bool,
                                                            ),
                                                            args: None,
                                                            infer_args: false,
                                                            delegation_child_segment: false,
                                                        },
                                                    ],
                                                },
                                            ),
                                        ),
                                    },
                                    default: None,
                                },
                                colon_span: None,
                                source: Generics,
                            },
"###;

/// struct S<const A: bool = false>. Each line is verbatim.
const G3F_HIR_STRUCT_DEFAULT: &str = r###"DefId(0:9 ~ hoh_width[5816]::S) => OwnerNodes {
    node: ParentedNode {
        parent: 4294967040,
        node: Item(
            Item {
                owner_id: DefId(0:9 ~ hoh_width[5816]::S),
                kind: Struct(
                    S#0,
                    Generics {
                        params: [
                            GenericParam {
                                hir_id: HirId(DefId(0:9 ~ hoh_width[5816]::S).6),
                                def_id: DefId(0:11 ~ hoh_width[5816]::S::A),
                                name: Plain(
                                    A#0,
                                ),
                                span: src/lib.rs:15:14: 15:35 (#0),
                                pure_wrt_drop: false,
                                kind: Const {
                                    ty: Ty {
                                        hir_id: HirId(DefId(0:9 ~ hoh_width[5816]::S).1),
                                        span: src/lib.rs:15:23: 15:27 (#0),
                                        kind: Path(
                                            Resolved(
                                                None,
                                                Path {
                                                    span: src/lib.rs:15:23: 15:27 (#0),
                                                    res: PrimTy(
                                                        Bool,
                                                    ),
                                                    segments: [
                                                        PathSegment {
                                                            ident: bool#0,
                                                            hir_id: HirId(DefId(0:9 ~ hoh_width[5816]::S).2),
                                                            res: PrimTy(
                                                                Bool,
                                                            ),
                                                            args: None,
                                                            infer_args: false,
                                                            delegation_child_segment: false,
                                                        },
                                                    ],
                                                },
                                            ),
                                        ),
                                    },
                                    default: Some(
                                        ConstArg {
                                            hir_id: HirId(DefId(0:9 ~ hoh_width[5816]::S).5),
                                            kind: Anon(
                                                AnonConst {
                                                    hir_id: HirId(DefId(0:9 ~ hoh_width[5816]::S).3),
                                                    def_id: DefId(0:12 ~ hoh_width[5816]::S::{constant#0}),
                                                    body: BodyId {
                                                        hir_id: HirId(DefId(0:9 ~ hoh_width[5816]::S).4),
                                                    },
                                                    span: src/lib.rs:15:30: 15:35 (#0),
                                                },
                                            ),
                                            span: src/lib.rs:15:30: 15:35 (#0),
                                        },
                                    ),
                                },
                                colon_span: None,
                                source: Generics,
                            },
"###;

/// fn f<const A: Flag>(). Each line is verbatim.
const G3F_HIR_FLAG_FN: &str = r###"DefId(0:17 ~ hoh_width[5816]::f) => OwnerNodes {
    node: ParentedNode {
        parent: 4294967040,
        node: Item(
            Item {
                owner_id: DefId(0:17 ~ hoh_width[5816]::f),
                kind: Fn {
                    sig: FnSig {
                        header: FnHeader {
                            safety: Normal(
                                Safe,
                            ),
                            constness: NotConst,
                            asyncness: NotAsync,
                            abi: Rust,
                        },
                        decl: FnDecl {
                            inputs: [],
                            output: Return(
                                Ty {
                                    hir_id: HirId(DefId(0:17 ~ hoh_width[5816]::f).8),
                                    span: src/lib.rs:25:30: 25:34 (#0),
                                    kind: Path(
                                        Resolved(
                                            None,
                                            Path {
                                                span: src/lib.rs:25:30: 25:34 (#0),
                                                res: PrimTy(
                                                    Bool,
                                                ),
                                                segments: [
                                                    PathSegment {
                                                        ident: bool#0,
                                                        hir_id: HirId(DefId(0:17 ~ hoh_width[5816]::f).9),
                                                        res: PrimTy(
                                                            Bool,
                                                        ),
                                                        args: None,
                                                        infer_args: false,
                                                        delegation_child_segment: false,
                                                    },
                                                ],
                                            },
                                        ),
                                    ),
                                },
                            ),
                            fn_decl_kind: FnDeclFlags(
                                "ImplicitSelfKind(None)",
                                "NoLifetimeElision",
                            ),
                        },
                        span: src/lib.rs:25:1: 25:34 (#0),
                    },
                    ident: f#0,
                    generics: Generics {
                        params: [
                            GenericParam {
                                hir_id: HirId(DefId(0:17 ~ hoh_width[5816]::f).7),
                                def_id: DefId(0:18 ~ hoh_width[5816]::f::A),
                                name: Plain(
                                    A#0,
                                ),
                                span: src/lib.rs:25:10: 25:23 (#0),
                                pure_wrt_drop: false,
                                kind: Const {
                                    ty: Ty {
                                        hir_id: HirId(DefId(0:17 ~ hoh_width[5816]::f).5),
                                        span: src/lib.rs:25:19: 25:23 (#0),
                                        kind: Path(
                                            Resolved(
                                                None,
                                                Path {
                                                    span: src/lib.rs:25:19: 25:23 (#0),
                                                    res: Def(
                                                        TyAlias,
                                                        DefId(0:16 ~ hoh_width[5816]::Flag),
                                                    ),
                                                    segments: [
                                                        PathSegment {
                                                            ident: Flag#0,
                                                            hir_id: HirId(DefId(0:17 ~ hoh_width[5816]::f).6),
                                                            res: Def(
                                                                TyAlias,
                                                                DefId(0:16 ~ hoh_width[5816]::Flag),
                                                            ),
                                                            args: None,
                                                            infer_args: false,
                                                            delegation_child_segment: false,
                                                        },
                                                    ],
                                                },
                                            ),
                                        ),
                                    },
                                    default: None,
                                },
                                colon_span: None,
                                source: Generics,
                            },
"###;

/// Concrete `impl S<true>`. Same hir-tree command as `G3F_HIR_STRUCT_DEFAULT`.
/// `params: []`. The `Const(` here is a const argument, not `kind: Const`.
const G3F_HIR_IMPL_S: &str = r###"DefId(0:13 ~ hoh_width[5816]::{impl#0}) => OwnerNodes {
    node: ParentedNode {
        parent: 4294967040,
        node: Item(
            Item {
                owner_id: DefId(0:13 ~ hoh_width[5816]::{impl#0}),
                kind: Impl(
                    Impl {
                        generics: Generics {
                            params: [],
                            predicates: [],
                            has_where_clause_predicates: false,
                            where_clause_span: src/lib.rs:17:13: 17:13 (#0),
                            span: src/lib.rs:17:5: 17:5 (#0),
                        },
                        of_trait: None,
                        self_ty: Ty {
                            hir_id: HirId(DefId(0:13 ~ hoh_width[5816]::{impl#0}).1),
                            span: src/lib.rs:17:6: 17:13 (#0),
                            kind: Path(
                                Resolved(
                                    None,
                                    Path {
                                        span: src/lib.rs:17:6: 17:13 (#0),
                                        res: Def(
                                            Struct,
                                            DefId(0:9 ~ hoh_width[5816]::S),
                                        ),
                                        segments: [
                                            PathSegment {
                                                ident: S#0,
                                                hir_id: HirId(DefId(0:13 ~ hoh_width[5816]::{impl#0}).5),
                                                res: Def(
                                                    Struct,
                                                    DefId(0:9 ~ hoh_width[5816]::S),
                                                ),
                                                args: Some(
                                                    GenericArgs {
                                                        args: [
                                                            Const(
                                                                ConstArg {
                                                                    hir_id: HirId(DefId(0:13 ~ hoh_width[5816]::{impl#0}).4),
                                                                    kind: Anon(
                                                                        AnonConst {
                                                                            hir_id: HirId(DefId(0:13 ~ hoh_width[5816]::{impl#0}).2),
                                                                            def_id: DefId(0:14 ~ hoh_width[5816]::{impl#0}::{constant#0}),
                                                                            body: BodyId {
                                                                                hir_id: HirId(DefId(0:13 ~ hoh_width[5816]::{impl#0}).3),
                                                                            },
                                                                            span: src/lib.rs:17:8: 17:12 (#0),
                                                                        },
                                                                    ),
                                                                    span: src/lib.rs:17:8: 17:12 (#0),
                                                                },
                                                            ),
                                                        ],
                                                        constraints: [],
                                                        parenthesized: No,
                                                        span_ext: src/lib.rs:17:7: 17:13 (#0),
                                                    },
                                                ),
                                                infer_args: false,
                                                delegation_child_segment: false,
                                            },
                                        ],
                                    },
                                ),
                            ),
                        },
                        items: [
                            ImplItemId {
                                owner_id: DefId(0:15 ~ hoh_width[5816]::{impl#0}::go),
                            },
                        ],
                        constness: NotConst,
                    },
                ),
                span: src/lib.rs:17:1: 21:2 (#0),
                vis_span: src/lib.rs:17:1: 17:1 (#0),
                eii: false,
            },
        ),
    },
    parents: [
        (0, 4294967040),
        (1, 0),
        (2, 4),
        (3, 2),
        (4, 1),
        (5, 1),
    ],
    bodies: {
        3: Body {
            params: [],
            value: Expr {
                hir_id: HirId(DefId(0:13 ~ hoh_width[5816]::{impl#0}).3),
                kind: Lit(
                    Spanned {
                        node: Bool(
                            true,
                        ),
                        span: src/lib.rs:17:8: 17:12 (#0),
                    },
                ),
                span: src/lib.rs:17:8: 17:12 (#0),
            },
        },
    },
    opt_hash: Some(
        Fingerprint(
            12685194761011925739,
            17162769455114535802,
        ),
    ),
}
"###;

fn assert_closed_const_generic(hir: &str, item: &str) {
    let hits = hir_const_bool_hits(hir);
    let c3 = format!("rule=C3+ item={item} const-generic");
    let g4 = format!("rule=G4 item={item} const-generic");
    assert!(
        hits.iter().any(|hit| hit == &c3),
        "plant accepted: {c3} did not fire ({hits:?})"
    );
    assert!(
        hits.iter().any(|hit| hit == &g4),
        "plant accepted: {g4} did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_g3f_trait_default_method_const_param_fails() {
    assert_closed_const_generic(G3F_HIR_TRAIT_DEFAULT, "TrMethod::tr_default");
}

#[test]
fn test_t07s4b2_g3f_trait_const_param_fails() {
    assert_closed_const_generic(G3F_HIR_TRAIT_CONST, "TrConst");
}

#[test]
fn test_t07s4b2_g3f_struct_default_with_concrete_impl_fails() {
    // The const parameter is on `S`. The concrete `impl S<true>` is in the same
    // hir-tree and must not itself be named.
    let hir = format!("{G3F_HIR_STRUCT_DEFAULT}\n{G3F_HIR_IMPL_S}");
    assert_closed_const_generic(&hir, "S");
    let hits = hir_const_bool_hits(&hir);
    assert!(
        hits.iter().all(|hit| !hit.contains("{impl#")),
        "concrete impl S<true> was judged as a const generic ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_g3f_flag_alias_const_param_fails() {
    assert_closed_const_generic(G3F_HIR_FLAG_FN, "f");
}

#[test]
fn test_t07s4b2_r801_twoarg_second_const_arg_fails() {
    // Plant twoarg dev MIR, body embedded::build_production_intersection.
    // Command: RUSTC_BOOTSTRAP=<members> cargo rustc --offline --locked -p hoh-width --lib --profile dev --target-dir <own> -- --cap-lints=allow --emit=mir=<f> -Ztrim-diagnostic-paths=false -Zinline-mir=no -Zno-codegen
    // `::<false, true>` is the monomorphized
    // `build_intersection::<ADOPTS_LAST_COLUMN_EXCEPTION, true>`.
    let hits = r700_hits(
        "        _0 = embedded::build_intersection::<false, true>() -> [return: bb1, unwind continue];",
        "embedded::build_production_intersection",
    )
    .expect("lex");
    assert!(
        hits.iter().any(|hit| hit == "rule=C3+ item=extra-argument"),
        "plant accepted: rule=C3+ item=extra-argument did not fire ({hits:?})"
    );
    assert!(
        hits.iter().any(|hit| hit == "rule=G4 item=extra-argument"),
        "plant accepted: rule=G4 item=extra-argument did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r801_twoargb_second_const_arg_fails() {
    // Plant twoargb dev MIR. The call is inside builder body embedded::build_intersection.
    // Command: RUSTC_BOOTSTRAP=<members> cargo rustc --offline --locked -p hoh-width --lib --profile dev --target-dir <own> -- --cap-lints=allow --emit=mir=<f> -Ztrim-diagnostic-paths=false -Zinline-mir=no -Zno-codegen
    let hits = r700_hits(
        "        _0 = Intersection::build::<ADOPT_LAST_COLUMN, true>(move _7, copy _8) -> [return: bb7, unwind: bb9];",
        "embedded::build_intersection",
    )
    .expect("lex");
    assert!(
        hits.iter().any(|hit| hit == "rule=C3+ item=extra-argument"),
        "plant accepted: rule=C3+ item=extra-argument did not fire ({hits:?})"
    );
    assert!(
        hits.iter().any(|hit| hit == "rule=G4 item=extra-argument"),
        "plant accepted: rule=G4 item=extra-argument did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r802_p20_intersect_ranges_true_fails() {
    // Plant probe p20 dev MIR, body embedded::probe_p20_ranges_literal.
    // Command: RUSTC_BOOTSTRAP=<members> cargo rustc --offline --locked -p hoh-width --lib --profile dev --target-dir <own> -- --cap-lints=allow --emit=mir=<f> -Ztrim-diagnostic-paths=false -Zinline-mir=no -Zno-codegen
    let hits = r700_hits(
        "        _18 = intersect_ranges::<true>(copy _19) -> [return: bb15, unwind: bb28];",
        "embedded::probe_p20_ranges_literal",
    )
    .expect("lex");
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=C3+ item=intersect_ranges::<true>"),
        "plant accepted: rule=C3+ item=intersect_ranges::<true> did not fire ({hits:?})"
    );
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=G4 item=intersect_ranges::<true>"),
        "plant accepted: rule=G4 item=intersect_ranges::<true> did not fire ({hits:?})"
    );
}

// --- Amendment 11 D1 and D2. Plants live only in a temporary workspace. ---

const D1_WIDTH_LIB: &str = "\
#![no_std]\n\
pub mod embedded {\n\
    pub fn build_intersection_adopting(adopt: bool) -> bool { adopt }\n\
}\n\
";

fn d1_plant_dir(deps: &str, src: &str) -> Result<tempfile::TempDir, String> {
    let dir = tempfile::Builder::new()
        .prefix("ui-glyph-d1-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .map_err(|err| err.to_string())?;
    let root = dir.path();
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"hoh-client\", \"hoh-width\"]\n",
    )
    .map_err(|err| err.to_string())?;
    let width = root.join("hoh-width");
    std::fs::create_dir_all(width.join("src")).map_err(|err| err.to_string())?;
    std::fs::write(
        width.join("Cargo.toml"),
        "[package]\nname = \"hoh-width\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
         [lib]\nname = \"hoh_width\"\npath = \"src/lib.rs\"\n",
    )
    .map_err(|err| err.to_string())?;
    std::fs::write(width.join("src/lib.rs"), D1_WIDTH_LIB).map_err(|err| err.to_string())?;
    let client = root.join("hoh-client");
    std::fs::create_dir_all(client.join("src")).map_err(|err| err.to_string())?;
    std::fs::write(
        client.join("Cargo.toml"),
        format!(
            "[package]\nname = \"hoh-client\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
             [dependencies]\n{deps}"
        ),
    )
    .map_err(|err| err.to_string())?;
    std::fs::write(client.join("src/lib.rs"), src).map_err(|err| err.to_string())?;
    Ok(dir)
}

fn d1_scan(deps: &str, src: &str) -> Result<Scan, String> {
    let dir = d1_plant_dir(deps, src)?;
    let opts = Options {
        profiles: &["dev"],
        target_dir: Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-glyph-mir-d1"),
        locked: false,
        bootstrap: Some("hoh_client,hoh_width".to_owned()),
        rustc: None,
        computed: &[],
        clean: true,
        hir: true,
    };
    // Its target directory is not the other plants', so it waits for its own kind only.
    static D1: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = D1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    scan(dir.path(), &opts).map(|(_, scan)| scan)
}

/// Amendment 15 R-1006. The whole product error. The hir span is the relative
/// path `hoh-client/src/lib.rs:...` observed in `fix4j/d1-more.txt`. It does not
/// contain the temporary directory.
fn assert_d1_plant(label: &str, deps: &str, src: &str, item: &str, expected: &str) {
    let err = match d1_scan(deps, src) {
        Ok(_) => panic!("plant accepted: rule=D1 item={item} ({label})"),
        Err(err) => err,
    };
    assert!(
        expected.contains(&format!("rule=D1 item={item}:")),
        "expected line does not name {item}"
    );
    assert_eq!(
        err, expected,
        "plant accepted: rule=D1 item={item}: ({label})"
    );
}

const D1_PLAIN_DEP: &str = "hoh-width = { path = \"../hoh-width\" }\n";

#[test]
fn test_t07s4b2_d1a_renamed_reexport_fails() {
    assert_d1_plant(
        "pub use hoh_width as aw",
        D1_PLAIN_DEP,
        "pub use hoh_width as aw;\npub fn keep() {}\n",
        "aw",
        r##"hoh-client --lib (dev): hoh-client/src/lib.rs:1:1: 1:25 (#0),: rule=D1 item=aw: source="pub use hoh_width as aw;" path=[""]"##,
    );
}

#[test]
fn test_t07s4b2_d1b_two_line_reexport_fails() {
    assert_d1_plant(
        "two-line pub use",
        D1_PLAIN_DEP,
        "pub use\n    hoh_width::embedded::build_intersection_adopting;\npub fn keep() {}\n",
        "build_intersection_adopting",
        r##"hoh-client --lib (dev): hoh-client/src/lib.rs:1:1: 2:54 (#0),: rule=D1 item=build_intersection_adopting: source="pub use\n    hoh_width::embedded::build_intersection_adopting;" path=["embedded::build_intersection_adopting", "", "embedded"]"##,
    );
}

#[test]
fn test_t07s4b2_d1c_macro_reexport_fails() {
    assert_d1_plant(
        "macro_rules reexport",
        D1_PLAIN_DEP,
        "macro_rules! reexport {\n    ($p:path) => { pub use $p; };\n}\n\
         reexport!(hoh_width::embedded::build_intersection_adopting);\npub fn keep() {}\n",
        "build_intersection_adopting",
        r##"hoh-client --lib (dev): hoh-client/src/lib.rs:2:20: 2:31 (#4),: rule=D1 item=build_intersection_adopting: source="pub use $p;" path=["embedded::build_intersection_adopting", "", "embedded"]"##,
    );
}

#[test]
fn test_t07s4b2_d1d_extern_crate_rename_fails() {
    assert_d1_plant(
        "extern crate hoh_width as hw",
        D1_PLAIN_DEP,
        "extern crate hoh_width as hw;\n\
         pub fn plant() { let _ = hw::embedded::build_intersection_adopting(true); }\n",
        "hw",
        r##"hoh-client --lib (dev): hoh-client/src/lib.rs:1:1: 1:30 (#0),: rule=D1 item=hw: extern crate of hoh_width (["hoh_width", "hw"])"##,
    );
}

#[test]
fn test_t07s4b2_d1e_cargo_rename_fails() {
    let deps = "hw = { package = \"hoh-width\", path = \"../hoh-width\" }\n";
    let src = "pub fn plant() { let _ = hw::embedded::build_intersection_adopting(true); }\n";
    let dir = d1_plant_dir(deps, src).expect("plant dir");
    let source = std::fs::read_to_string(dir.path().join("hoh-client/src/lib.rs")).expect("src");
    assert!(
        source.contains("hw::embedded::build_intersection_adopting(true)"),
        "plant caller missing"
    );
    let manifest = std::fs::read_to_string(dir.path().join("hoh-client/Cargo.toml")).expect("toml");
    assert!(
        manifest.contains("package = \"hoh-width\""),
        "rename must stay in the temporary manifest"
    );
    let tc = toolchain().expect("toolchain");
    match workspace(dir.path(), &tc, false) {
        Ok(_) => panic!("plant accepted: rule=D1 item=rename package=hoh-client alias=hw"),
        Err(err) => assert!(
            err.contains(
                "rule=D1 item=rename alias=hw: a dependency on package hoh-width must keep its Cargo name"
            ),
            "plant accepted: rule=D1 item=rename alias=hw got {err}"
        ),
    }
}

#[test]
fn test_t07s4b2_d2_adopting_fast_is_not_the_seam() {
    let body = "embedded::build_intersection_adopting_fast";
    let hits = c3_adopting_hits(
        "hoh-width",
        body,
        &["build_intersection", "::", "<", "true"],
    );
    let want = format!("rule=D2 item={body}");
    assert!(
        hits.iter().any(|hit| hit == &want),
        "plant accepted: {want} ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_d2_promoted_constants_of_the_seam_are_exempt() {
    // Literals quoted from hoh-width MIR. The exemption is `is_adopting_seam` (m15b).
    // `const embedded::build_intersection_adopting::{constant#0}: bool = const true;`
    // `const embedded::build_intersection_adopting::{constant#1}: bool = const false;`
    for body in [
        "embedded::build_intersection_adopting::{constant#0}",
        "embedded::build_intersection_adopting::{constant#1}",
    ] {
        let hits = c3_adopting_hits("hoh-width", body, &["build_intersection_adopting"]);
        assert!(
            hits.is_empty(),
            "seam promoted constant was refused: rule=D2 item={body} ({hits:?})"
        );
    }
    for body in [
        "embedded::build_production_intersection",
        "embedded::build_production_intersection::{constant#0}",
    ] {
        let hits = c3_adopting_hits("hoh-width", body, &["build_intersection_adopting"]);
        let want = format!("rule=D2 item={body}");
        assert!(
            hits.iter().any(|hit| hit == &want),
            "plant accepted: {want} ({hits:?})"
        );
    }
    for body in [
        "embedded::build_intersection_adopting_fast::{constant#0}",
        "embedded::build_intersection_adopting::{constant#2}",
    ] {
        let hits = c3_adopting_hits("hoh-width", body, &["build_intersection_adopting"]);
        let want = format!("rule=D2 item={body}");
        assert!(
            hits.iter().any(|hit| hit == &want),
            "plant accepted: {want} ({hits:?})"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The draw-path guard (CR-048 decision 2, proof 1; DC-T07S4B2-STEP2 Amendment 2, B1 and B2)
//
// Every production body of the workspace, in the dev and the release profile, may name of the crates that draw or measure
// (ratatui's, crossterm, unicode-width, unicode-truncate, wide character functions) only what `OUTSIDE_CANVAS` or, in
// `tui::canvas`, `INSIDE_CANVAS` holds. Anything else fails, so a new way to draw or measure is looked at when it is
// first used. The names are the ones rustc resolved, so an import's own name, a closure, a generic bound or a function
// pointer changes nothing; the HIR rules above refuse the re-exports and renames that would change a printed name.
//
// What it does not show, and what does:
// - That a rectangle lies in the frame. MIR has the arithmetic, not its values. No frame but the whole terminal can be
//   made (`Terminal::new` only); every canvas function that takes the frame's cells also cuts its area to
//   `Frame::area` (`draw_coverage`); `put` asserts it for every head in debug builds, and indexing a cell outside the
//   buffer panics in every build.
// - Bytes written to stdout beside ratatui, and a column count made of `chars().count()` or `len()`: no item of these
//   crates is in them. A PTY case sees their effect only on the screens it draws; W9 locks the edges of `hoh_width`.

/// The packages other than ratatui's own that draw on a terminal or measure text for one.
const DRAW_PACKAGES: &[&str] = &["crossterm", "unicode-width", "unicode-truncate"];

/// The dependencies that measure text in code of their own, which this scan does not read, and why none of it places a
/// cell. Any other refuses the scan.
const MEASURING_DEPENDENCIES: &[(&str, &str)] = &[(
    "serde-saphyr",
    "the YAML reader: annotate-snippets aligns the source excerpt of its error text; what it returns is a string, \
     which the canvas measures again when it is drawn",
)];

/// Whether a path that starts with `head` is an item of a crate that draws or measures.
fn draws_or_measures(head: &str) -> bool {
    // Asked of every identifier: the lengths first, and no copy of a package's name with its `-` made `_`.
    let named = |p: &&str| p.len() == head.len() && p.replace('-', "_") == head;
    head.starts_with("ratatui") || DRAW_PACKAGES.iter().any(named)
}

/// libc's `wc*` functions, and `wcwidth` and `wcswidth` wherever they are declared.
fn wide_char_call(segs: &[String]) -> bool {
    segs.iter().any(|s| s == "wcwidth" || s == "wcswidth")
        || (segs.first().is_some_and(|h| h == "libc")
            && segs.last().is_some_and(|s| s.starts_with("wc")))
}

/// `segs` under the one name the lists use. rustc prints a re-exported item by whichever of its paths is shorter in the
/// crate at hand, so `ratatui::prelude::Line` is `ratatui::text::Line`: `RATATUI` names the paths of one item, the
/// first of them its own. A path that table does not hold keeps its name, and no list holds it.
fn canonical(segs: &[String]) -> String {
    let own = RATATUI.iter().find_map(|(paths, _, _)| {
        let alias = paths
            .iter()
            .find(|p| p.len() <= segs.len() && p.iter().zip(segs).all(|(a, b)| a == b))?;
        Some((paths[0], alias.len()))
    });
    match own {
        Some((name, n)) => {
            let rest = segs[n..].iter().map(String::as_str);
            name.iter()
                .copied()
                .chain(rest)
                .collect::<Vec<_>>()
                .join("::")
        }
        None => segs.join("::"),
    }
}

/// The segments of the path that goes on after the `>` at `end` (`..>::width::<T>`), generic arguments left out.
fn segments_after(t: &[Tok], end: usize) -> Vec<String> {
    let (mut out, mut k) = (Vec::new(), end + 1);
    while t.get(k) == Some(&Tok::Colons) {
        if let Some(s) = ident(t.get(k + 1)) {
            out.push(s.to_owned());
            k += 2;
        } else if let Some(close) = angle_end(t, k + 1) {
            k = close + 1;
        } else {
            break;
        }
    }
    out
}

/// Where the word `word` is in `t` outside every pair of angle brackets.
fn top_level(t: &[Tok], word: &str) -> Option<usize> {
    let mut depth = 0usize;
    t.iter().position(|token| {
        match token {
            Tok::Lt => depth += 1,
            Tok::Gt => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth == 0 && ident(Some(token)) == Some(word)
    })
}

/// The items of the drawing and measuring crates a MIR line names, whether it calls them, takes them as a function
/// pointer or only has a local of their type. A path is its own name (`ratatui::text::Line::width`). A trait method is
/// `Trait::method` for a trait of these crates and `<Type as Trait>::method` for a type of theirs under another
/// crate's trait. A method of `m::<impl Type>` is `Type::method` (and `Trait::method` for `impl Trait for Type`), as
/// rustc prints an impl that is not in its type's module.
fn draw_items(t: &[Tok]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let watched = |segs: &[String]| draws_or_measures(&segs[0]) || wide_char_call(segs);
    // A path is watched for its first segment or for a wide character function's name in it.
    if !names_any(t, |w| {
        draws_or_measures(w) || ["wcwidth", "wcswidth", "libc"].contains(&w)
    }) {
        return out;
    }
    for r in runs(t) {
        let mut found = false;
        if r.imp
            && let Some(close) = angle_end(t, r.end + 1)
            && !["core", "alloc", "std"].contains(&r.segs[0].as_str())
        {
            let method = segments_after(t, close);
            let inner = &t[r.end + 3..close];
            let split = top_level(inner, "for").unwrap_or(inner.len());
            for part in [&inner[..split], &inner[split..]] {
                let first = runs(part).into_iter().find(|r| r.segs[0] != "for");
                if let Some(of) = first.filter(|r| watched(&r.segs)) {
                    out.insert(canonical(&[of.segs, method.clone()].concat()));
                    found = true;
                }
            }
            if !found && watched(&r.segs) {
                out.insert(canonical(&[r.segs.clone(), method].concat()));
            }
        } else if watched(&r.segs) {
            let name = canonical(&r.segs);
            // `Rect { x: .., }` builds one by hand; after an arrow it is a body's return type.
            if name == "ratatui::layout::Rect"
                && t.get(r.end) == Some(&Tok::P('{'))
                && (r.at == 0 || t[r.at - 1] != Tok::Arrow)
            {
                out.insert(format!("{name} {{}}"));
            }
            out.insert(name);
        }
    }
    for open in 0..t.len() {
        // `<T as Trait>::method` and `<T>::method`; the `<` after `::` is a list of generic arguments.
        if open > 0 && t[open - 1] == Tok::Colons {
            continue;
        }
        let Some(close) = angle_end(t, open) else {
            continue;
        };
        let method = segments_after(t, close);
        let inner = &t[open + 1..close];
        if method.is_empty() || ident(inner.first()) == Some("impl") {
            continue;
        }
        let split = top_level(inner, "as");
        let first = |part: &[Tok]| runs(part).into_iter().next().map(|r| r.segs);
        let owner = first(&inner[..split.unwrap_or(inner.len())]);
        let method = method.join("::");
        match split.and_then(|at| first(&inner[at + 1..])) {
            Some(of) if watched(&of) => {
                out.insert(format!("{}::{method}", canonical(&of)));
            }
            Some(of) => {
                if let Some(owner) = owner.filter(|o| watched(o)) {
                    out.insert(format!(
                        "<{} as {}>::{method}",
                        canonical(&owner),
                        of.join("::")
                    ));
                }
            }
            None => {
                if let Some(owner) = owner.filter(|o| watched(o)) {
                    out.insert(format!("{}::{method}", canonical(&owner)));
                }
            }
        }
    }
    out
}

/// Items a body may name: the items, the bodies that may (every one when empty; a body stands for its closures and
/// constants, `<impl>` for an impl block wherever it is), and why.
struct Listed {
    items: &'static [&'static str],
    bodies: &'static [&'static str],
    why: &'static str,
}

/// What the production code outside `tui::canvas` may reach of the crates that draw or measure. An item not here is
/// refused, by whatever name, trait, closure or pointer it is reached.
const OUTSIDE_CANVAS: &[Listed] = &[
    Listed {
        items: &[
            "ratatui::crossterm::event::Event",
            "ratatui::crossterm::event::Event::Key",
            "ratatui::crossterm::event::Event::Mouse",
            "ratatui::crossterm::event::Event::Paste",
            "ratatui::crossterm::event::KeyCode",
            "ratatui::crossterm::event::KeyCode::BackTab",
            "ratatui::crossterm::event::KeyCode::Backspace",
            "ratatui::crossterm::event::KeyCode::Char",
            "ratatui::crossterm::event::KeyCode::Delete",
            "ratatui::crossterm::event::KeyCode::Down",
            "ratatui::crossterm::event::KeyCode::End",
            "ratatui::crossterm::event::KeyCode::Enter",
            "ratatui::crossterm::event::KeyCode::Esc",
            "ratatui::crossterm::event::KeyCode::F",
            "ratatui::crossterm::event::KeyCode::Home",
            "ratatui::crossterm::event::KeyCode::Insert",
            "ratatui::crossterm::event::KeyCode::Left",
            "ratatui::crossterm::event::KeyCode::PageDown",
            "ratatui::crossterm::event::KeyCode::PageUp",
            "ratatui::crossterm::event::KeyCode::Right",
            "ratatui::crossterm::event::KeyCode::Tab",
            "ratatui::crossterm::event::KeyCode::Up",
            "ratatui::crossterm::event::KeyEvent",
            "ratatui::crossterm::event::KeyEvent::new",
            "ratatui::crossterm::event::KeyEvent::new_with_kind",
            "ratatui::crossterm::event::KeyEventKind",
            "ratatui::crossterm::event::KeyEventKind::Press",
            "ratatui::crossterm::event::KeyEventKind::Release",
            "ratatui::crossterm::event::KeyEventKind::Repeat",
            "ratatui::crossterm::event::KeyEventState",
            "ratatui::crossterm::event::KeyModifiers",
            "ratatui::crossterm::event::KeyModifiers::ALT",
            "ratatui::crossterm::event::KeyModifiers::CONTROL",
            "ratatui::crossterm::event::KeyModifiers::HYPER",
            "ratatui::crossterm::event::KeyModifiers::META",
            "ratatui::crossterm::event::KeyModifiers::NONE",
            "ratatui::crossterm::event::KeyModifiers::SHIFT",
            "ratatui::crossterm::event::KeyModifiers::SUPER",
            "ratatui::crossterm::event::KeyModifiers::bits",
            "ratatui::crossterm::event::KeyModifiers::contains",
            "ratatui::crossterm::event::KeyModifiers::intersects",
            "ratatui::crossterm::event::KeyModifiers::is_empty",
            "ratatui::crossterm::event::KeyModifiers::remove",
            "ratatui::crossterm::event::MouseButton",
            "ratatui::crossterm::event::MouseButton::Left",
            "ratatui::crossterm::event::MouseButton::Middle",
            "ratatui::crossterm::event::MouseButton::Right",
            "ratatui::crossterm::event::MouseEvent",
            "ratatui::crossterm::event::MouseEventKind",
            "ratatui::crossterm::event::MouseEventKind::Down",
            "ratatui::crossterm::event::MouseEventKind::Drag",
            "ratatui::crossterm::event::MouseEventKind::Moved",
            "ratatui::crossterm::event::MouseEventKind::ScrollDown",
            "ratatui::crossterm::event::MouseEventKind::ScrollLeft",
            "ratatui::crossterm::event::MouseEventKind::ScrollRight",
            "ratatui::crossterm::event::MouseEventKind::ScrollUp",
            "ratatui::crossterm::event::MouseEventKind::Up",
            "ratatui::crossterm::event::_::InternalBitFlags",
            "<ratatui::crossterm::event::KeyCode as std::cmp::PartialEq>::eq",
            "<ratatui::crossterm::event::KeyCode as std::hash::Hash>::hash",
            "<ratatui::crossterm::event::KeyEventKind as std::cmp::PartialEq>::eq",
            "<ratatui::crossterm::event::KeyEventKind as std::cmp::PartialEq>::ne",
            "<ratatui::crossterm::event::KeyModifiers as std::cmp::PartialEq>::eq",
            "<ratatui::crossterm::event::KeyModifiers as std::cmp::PartialEq>::ne",
            "<ratatui::crossterm::event::KeyModifiers as std::hash::Hash>::hash",
            "<ratatui::crossterm::event::KeyModifiers as std::ops::BitOr>::bitor",
            "<ratatui::crossterm::event::KeyModifiers as std::ops::BitOrAssign>::bitor_assign",
            "<ratatui::crossterm::event::KeyModifiers as std::ops::Sub>::sub",
        ],
        bodies: &[],
        why: "decoded keys and mouse events: input, nothing here is drawn",
    },
    Listed {
        items: &[
            "ratatui::style::Color",
            "ratatui::style::Color::Blue",
            "ratatui::style::Color::Cyan",
            "ratatui::style::Color::Green",
            "ratatui::style::Color::LightRed",
            "ratatui::style::Color::Magenta",
            "ratatui::style::Color::Red",
            "ratatui::style::Color::Yellow",
            "ratatui::style::Modifier",
            "ratatui::style::Modifier::BOLD",
            "ratatui::style::Modifier::REVERSED",
            "ratatui::style::Style",
            "ratatui::style::Style::add_modifier",
            "ratatui::style::Style::fg",
            "ratatui::style::Style::new",
            "<ratatui::style::Modifier as std::ops::BitOr>::bitor",
            "<ratatui::style::Style as std::default::Default>::default",
        ],
        bodies: &[],
        why: "colours and attributes: they change no column",
    },
    Listed {
        items: &[
            "ratatui::text::Line",
            "ratatui::text::Line::style",
            "ratatui::text::Span",
            "ratatui::text::Span::raw",
            "ratatui::text::Span::styled",
            "<ratatui::text::Line as std::clone::Clone>::clone",
            "<ratatui::text::Line as std::convert::From>::from",
            "<ratatui::text::Line as std::string::ToString>::to_string",
        ],
        bodies: &[],
        why: "styled text on its way to the canvas: built, restyled and read back as a string, never measured or drawn",
    },
    Listed {
        items: &["ratatui::Frame"],
        bodies: &[],
        why: "the frame handed on to the canvas; what may be called on it is listed below",
    },
    Listed {
        items: &["ratatui::Frame::area"],
        bodies: &["tui::app::<impl>::layout", "tui::app::<impl>::paint_tiny"],
        why: "the one source of a frame's rectangles: the terminal's size as ratatui read it",
    },
    Listed {
        items: &["ratatui::Frame::set_cursor_position"],
        bodies: &[
            "tui::app::<impl>::paint_standard",
            "tui::app::<impl>::paint_compact",
            "tui::app::<impl>::paint_tiny",
            "tui::app::<impl>::cover",
            "tui::app::<impl>::draw_lines_page",
            "tui::app::<impl>::draw_menu",
            "tui::app::<impl>::draw_options",
            "tui::app::<impl>::draw_picker",
            "tui::app::<impl>::draw_status_page",
            "tui::app::<impl>::draw_team",
        ],
        why: "places the cursor, writes no cell; that its column is counted with the canvas's measured widths is not seen \
              here: the composer cases of `tui_matrix` compare it",
    },
    Listed {
        items: &[
            "ratatui::layout::Rect",
            "ratatui::layout::Rect::bottom",
            "ratatui::layout::Rect::right",
            "ratatui::layout::Rect::contains",
            "ratatui::layout::Position",
            "<ratatui::layout::Rect as std::clone::Clone>::clone",
        ],
        bodies: &[],
        why: "edges and hit tests of rectangles that were cut from the frame's",
    },
    Listed {
        items: &["ratatui::layout::Rect {}"],
        bodies: &[
            "tui::app::<impl>::plan_frame",
            "tui::app::<impl>::paint_tiny",
            "tui::app::<impl>::draw_menu",
            "tui::app::hit_rows",
        ],
        why: "rectangles written out field by field; that each comes from the fields of the one it cuts is not seen here: \
              the canvas cuts them to the frame again, and a new place is looked at and added here",
    },
    Listed {
        items: &["<ratatui::layout::Rect as std::default::Default>::default"],
        bodies: &["tui::app::<impl>::plan_frame", "tui::app::<impl>::default"],
        why: "the empty rectangle: nothing is drawn in it",
    },
    Listed {
        items: &["<ratatui::layout::Rect as std::iter::IntoIterator>::into_iter"],
        bodies: &["tui::settings::<impl>::draw"],
        why: "walks the array of rectangles a split returned",
    },
    Listed {
        items: &[
            "ratatui::layout::Constraint",
            "ratatui::layout::Constraint::Length",
            "ratatui::layout::Constraint::Min",
            "ratatui::layout::Layout",
            "ratatui::layout::Layout::areas",
            "ratatui::layout::Layout::vertical",
        ],
        bodies: &[
            "tui::app::<impl>::plan_frame",
            "tui::settings::<impl>::draw",
        ],
        why: "splits a rectangle into parts of it",
    },
    Listed {
        items: &[
            "ratatui::layout::Layout::horizontal",
            "ratatui::layout::Layout::split",
        ],
        bodies: &["tui::app::<impl>::plan_frame"],
        why: "splits a rectangle into parts of it",
    },
    Listed {
        items: &["ratatui::Terminal"],
        bodies: &["tui::event_loop", "tui::paint", "tui::write_debug_frame"],
        why: "the one terminal by type, and the debug frame's",
    },
    Listed {
        items: &["ratatui::backend::CrosstermBackend"],
        bodies: &["tui::event_loop", "tui::paint"],
        why: "the terminal's backend by type; a call on it is an item of its own",
    },
    Listed {
        items: &["ratatui::Terminal::new"],
        bodies: &["tui::event_loop", "tui::write_debug_frame"],
        why: "a full-screen terminal: no other viewport and no resize by hand, so a frame's area is the terminal's",
    },
    Listed {
        items: &["ratatui::backend::CrosstermBackend::new"],
        bodies: &["tui::event_loop"],
        why: "the backend over the client's own output",
    },
    Listed {
        items: &["ratatui::Terminal::draw"],
        bodies: &["tui::paint", "tui::write_debug_frame"],
        why: "runs one frame: the app draws it through the canvas and ratatui sends the changed cells",
    },
    Listed {
        items: &["ratatui::CompletedFrame"],
        bodies: &["tui::paint", "tui::write_debug_frame"],
        why: "what a draw returns; it is dropped",
    },
    Listed {
        items: &[
            "ratatui::Terminal::backend",
            "ratatui::backend::TestBackend",
            "ratatui::backend::TestBackend::new",
            "ratatui::backend::TestBackend::buffer",
            "ratatui::buffer::Buffer",
        ],
        bodies: &["tui::write_debug_frame"],
        why: "debug builds only (`DEBUG_ONLY`): the same state drawn in memory and read back as rows for a test's file, \
              never sent to a terminal",
    },
    Listed {
        items: &[
            "ratatui::Terminal",
            "ratatui::Terminal::new",
            "ratatui::Terminal::draw",
            "ratatui::CompletedFrame",
            "ratatui::backend::CrosstermBackend",
            "ratatui::backend::CrosstermBackend::new",
        ],
        bodies: &["tui::corpus::draw"],
        why: "debug builds only (`NOT_IN_RELEASE`): the acceptance surface of AC-015-01 draws listed slots with the product's own terminal and \
              backend, through the canvas, and keeps the bytes to ask for the cursor between them",
    },
    Listed {
        items: &["ratatui::layout::Rect {}"],
        bodies: &["tui::corpus::slot"],
        why: "debug builds only (`NOT_IN_RELEASE`): a slot a test listed; the canvas cuts it to the frame's",
    },
    Listed {
        items: &["ratatui::buffer::Buffer"],
        bodies: &["tui::corpus::draw", "tui::corpus::claimed"],
        why: "debug builds only (`NOT_IN_RELEASE`): the frame ratatui has drawn, behind a shared reference; what writes a cell of it is an item \
              of its own and not listed here",
    },
    Listed {
        items: &[
            "ratatui::buffer::Buffer::cell",
            "ratatui::buffer::Cell",
            "ratatui::buffer::Cell::symbol",
            "ratatui::buffer::CellDiffOption",
        ],
        bodies: &["tui::corpus::claimed"],
        why: "debug builds only (`NOT_IN_RELEASE`): reads the text and the columns the canvas claimed from that frame's cells",
    },
    Listed {
        items: &["ratatui::crossterm::Command"],
        bodies: &["tui::terminal::ansi"],
        why: "the bytes of a command it is given; the commands there are, are the rows below: a `Print` would be an item",
    },
    Listed {
        items: &[
            "ratatui::crossterm::event::EnableBracketedPaste",
            "ratatui::crossterm::terminal::EnterAlternateScreen",
        ],
        bodies: &["tui::terminal::open_with"],
        why: "terminal modes on the way in: no text",
    },
    Listed {
        items: &[
            "ratatui::crossterm::cursor::Show",
            "ratatui::crossterm::event::DisableBracketedPaste",
            "ratatui::crossterm::terminal::LeaveAlternateScreen",
        ],
        bodies: &["tui::terminal::close"],
        why: "terminal modes on the way out: no text",
    },
    Listed {
        items: &["ratatui::crossterm::terminal::enable_raw_mode"],
        bodies: &["tui::terminal::enter"],
        why: "the terminal's line discipline: no text",
    },
    Listed {
        items: &["ratatui::crossterm::terminal::disable_raw_mode"],
        bodies: &["tui::terminal::restore"],
        why: "the terminal's line discipline: no text",
    },
    Listed {
        items: &["ratatui::crossterm::terminal::size"],
        bodies: &["tui::viewport_rows"],
        why: "how many rows a history page asks for; the call returns the columns too, and that they are dropped is not seen here",
    },
];

/// What `tui::canvas` itself may reach. It draws cells and clears them; it has no text call and no width call of
/// ratatui's, so a width can only come from the measured table. A row is as wide as its reason: it names the functions
/// that need the item. No widget is in it: one writes text by its own widths (Amendment 10). What no row shows, and what
/// does: that the numbers handed to `put` are the table's columns and the right place in the frame (the corpus test of
/// `canvas_tests.rs`, `put`'s assertion, and the cells and cursor of the four-path cases of `tui_matrix`).
const INSIDE_CANVAS: &[Listed] = &[
    Listed {
        items: &["ratatui::Frame"],
        bodies: &[
            "tui::canvas::lines",
            "tui::canvas::line",
            "tui::canvas::page",
            "tui::canvas::clear",
            "tui::canvas::panel",
        ],
        why: "the frame an entry point is given; what may be called on it is the next row",
    },
    Listed {
        items: &["ratatui::Frame::area", "ratatui::Frame::buffer_mut"],
        bodies: &[
            "tui::canvas::lines",
            "tui::canvas::page",
            "tui::canvas::clear",
            "tui::canvas::panel",
        ],
        why: "the frame's size, which the entry point cuts its rectangle to (`draw_coverage`), and its cells, handed to \
              the functions below; that the cut rectangle is the one used is not seen here, a cell outside panics",
    },
    Listed {
        items: &[
            "ratatui::layout::Rect",
            "ratatui::layout::Rect::bottom",
            "ratatui::layout::Rect::right",
            "ratatui::layout::Rect::intersection",
            "ratatui::layout::Rect::is_empty",
        ],
        bodies: &[],
        why: "the rectangle asked for, cut to the frame's: numbers, no cell",
    },
    Listed {
        items: &["ratatui::layout::Rect::new"],
        bodies: &["tui::canvas::panel"],
        why: "one border cell, the title's row and the inside of the panel's cut rectangle. Its numbers are not seen here",
    },
    Listed {
        items: &["ratatui::layout::Rect {}"],
        bodies: &["tui::canvas::lines"],
        why: "one row of the cut rectangle; its numbers are not seen here",
    },
    Listed {
        items: &["ratatui::buffer::Buffer"],
        bodies: &[
            "tui::canvas::lines",
            "tui::canvas::page",
            "tui::canvas::clear",
            "tui::canvas::panel",
            "tui::canvas::paint_row",
            "tui::canvas::put",
            "tui::canvas::erase",
            "tui::canvas::buffer_rows",
        ],
        why: "the buffer handed on, or read and written by the rows below. Its `area` field is a plain number to MIR: an \
              assignment to it is not seen here",
    },
    Listed {
        items: &[
            "ratatui::buffer::Cell",
            "<ratatui::buffer::Buffer as std::ops::Index>::index",
        ],
        bodies: &[
            "tui::canvas::put",
            "tui::canvas::erase",
            "tui::canvas::buffer_rows",
        ],
        why: "one cell, by its place; indexing outside the buffer panics. Whoever names a cell can move cells too: only \
              the two writers of the frame's and the reader",
    },
    Listed {
        items: &["ratatui::buffer::CellDiffOption"],
        bodies: &[
            "tui::canvas::put",
            "tui::canvas::erase",
            "tui::canvas::buffer_rows",
        ],
        why: "whether a cell is the continuation of a wide head, and how wide a head is",
    },
    Listed {
        items: &[
            "<ratatui::buffer::Buffer as std::ops::IndexMut>::index_mut",
            "<ratatui::buffer::CellDiffOption as std::cmp::PartialEq>::eq",
            "ratatui::buffer::Cell::reset",
            "ratatui::buffer::CellDiffOption::Skip",
        ],
        bodies: &["tui::canvas::put", "tui::canvas::erase"],
        why: "blanks cells and marks continuations",
    },
    Listed {
        items: &[
            "ratatui::buffer::Cell::set_symbol",
            "ratatui::buffer::Cell::set_style",
            "ratatui::buffer::Cell::set_diff_option",
            "ratatui::buffer::CellDiffOption::ForcedWidth",
        ],
        bodies: &["tui::canvas::put"],
        why: "the one place a head is written, with the span it is given; that the span is the table's is not seen here",
    },
    Listed {
        items: &["ratatui::buffer::Buffer::set_style"],
        bodies: &["tui::canvas::lines"],
        why: "the base style of a row's padding: it changes no symbol",
    },
    Listed {
        items: &[
            "ratatui::symbols::border::PLAIN",
            "ratatui::symbols::border::Set",
        ],
        bodies: &["tui::canvas::panel"],
        why: "the eight symbols of the default border: text, drawn through `paint_row` like any other",
    },
    Listed {
        items: &["ratatui::buffer::Cell::symbol"],
        bodies: &["tui::canvas::buffer_rows"],
        why: "debug builds only (`DEBUG_ONLY`): the replay's rows",
    },
    Listed {
        items: &[
            "ratatui::style::Style",
            "ratatui::style::Style::patch",
            "<ratatui::style::Style as std::cmp::PartialEq>::ne",
            "<ratatui::style::Style as std::default::Default>::default",
        ],
        bodies: &[],
        why: "styles: they change no column",
    },
    Listed {
        items: &[
            "ratatui::text::Line",
            "ratatui::text::Span",
            "<ratatui::text::Line as std::convert::From>::from",
            "<ratatui::text::Line as std::iter::IntoIterator>::into_iter",
        ],
        bodies: &[],
        why: "the text to draw, read span by span; a count of its bytes or characters names no item and is not seen here",
    },
];

/// A body's name with the source position of its impl block left out.
fn stable_body(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while let Some(at) = rest.find("<impl at ") {
        out.push_str(&rest[..at]);
        out.push_str("<impl>");
        let mut depth = 0i32;
        let end = rest[at..]
            .find(|c| {
                depth += i32::from(c == '<') - i32::from(c == '>');
                depth == 0
            })
            .map_or(rest.len(), |n| at + n + 1);
        rest = &rest[end..];
    }
    out + rest
}

fn in_canvas(package: &str, body: &str) -> bool {
    package == "hoh-client" && body.starts_with("tui::canvas::")
}

/// Whether `body` is one of `bodies` or a closure or constant of one.
fn among(bodies: &[&str], body: &str) -> bool {
    bodies.iter().any(|b| {
        body.strip_prefix(b)
            .is_some_and(|r| r.is_empty() || r.starts_with("::"))
    })
}

/// The entry of `list` that lets `body` name `item`.
fn listing(list: &'static [Listed], body: &str, item: &str) -> Option<&'static Listed> {
    list.iter().find(|entry| {
        entry.items.contains(&item) && (entry.bodies.is_empty() || among(entry.bodies, body))
    })
}

/// Bodies that do nothing in a release build: their rows' reason is that they serve tests. All one may name there is a
/// rectangle it is given.
const DEBUG_ONLY: &[&str] = &["tui::write_debug_frame", "tui::canvas::buffer_rows"];

/// A module that a release build does not have: no body of it may be there, whatever it does. The reason of its rows in the
/// draw lists and in COMPUTED_CHARS.
const NOT_IN_RELEASE: &[&str] = &["tui::corpus"];

/// Every item a production body reaches that its list does not hold. Only hoh-client draws: another member's list is
/// empty.
fn draw_hits(scan: &Scan) -> Vec<String> {
    let mut hits = BTreeSet::new();
    for (profile, bodies) in &scan.mir_bodies {
        for body in bodies {
            let name = stable_body(&body.name);
            let list = match body.package.as_str() {
                "hoh-client" if in_canvas(&body.package, &name) => INSIDE_CANVAS,
                "hoh-client" => OUTSIDE_CANVAS,
                _ => &[],
            };
            if profile == "release" && among(NOT_IN_RELEASE, &name) {
                hits.insert(format!(
                    "rule=DRAW profile={profile} crate={} body={name} debug builds only",
                    body.package
                ));
                continue;
            }
            for item in &body.draws {
                let idle = profile == "release" && among(DEBUG_ONLY, &name);
                if (idle && item != "ratatui::layout::Rect") || listing(list, &name, item).is_none()
                {
                    hits.insert(format!(
                        "rule=DRAW profile={profile} crate={} body={name} item={item}",
                        body.package
                    ));
                }
            }
        }
    }
    hits.into_iter().collect()
}

/// The bodies of hoh-client a scan of the product reads at least, per profile (dev 5030, release 4952 when this was written).
const CLIENT_BODIES_FLOOR: usize = 4000;

/// The canvas's entry points that draw, and the one place a head is written.
const CANVAS_FUNCTIONS: &[&str] = &[
    "lines",
    "line",
    "page",
    "clear",
    "panel",
    "paint_row",
    "put",
    "erase",
];

/// Painters known to draw, and what they call of the canvas.
const CANVAS_CALLERS: &[(&str, &str)] = &[
    ("tui::app::<impl>::paint_standard", "lines"),
    ("tui::app::<impl>::paint_compact", "lines"),
    ("tui::app::<impl>::paint_tiny", "line"),
    ("tui::app::<impl>::draw_lines_page", "page"),
    ("tui::app::<impl>::draw_menu", "panel"),
    ("tui::settings::<impl>::draw", "lines"),
];

/// What shows that `scan` read the client's drawing code at all, in every one of `profiles`: enough bodies, the canvas's
/// functions with the cells they touch, the known painters calling them; and that every canvas function that takes the
/// frame's cells cut its rectangle to the frame's first. Empty when all of it holds.
fn draw_coverage(scan: &Scan, profiles: &[&str], floor: usize) -> Vec<String> {
    let mut problems = Vec::new();
    for profile in profiles {
        let bodies: Vec<(String, &MirBody)> = scan
            .mir_bodies
            .get(*profile)
            .into_iter()
            .flatten()
            .filter(|b| b.package == "hoh-client")
            .map(|b| (stable_body(&b.name), b))
            .collect();
        if bodies.len() < floor {
            problems.push(format!(
                "{profile}: {} bodies of hoh-client read, at least {floor} expected",
                bodies.len()
            ));
        }
        let of = |name: &str| -> Vec<&MirBody> {
            bodies
                .iter()
                .filter(|(body, _)| among(&[name], body))
                .map(|(_, b)| *b)
                .collect()
        };
        for function in CANVAS_FUNCTIONS {
            let name = format!("tui::canvas::{function}");
            let items: BTreeSet<&str> = of(&name)
                .iter()
                .flat_map(|b| b.draws.iter().map(String::as_str))
                .collect();
            if items.is_empty() {
                problems.push(format!("{profile}: {name} was not read"));
            }
            if items.contains("ratatui::Frame::buffer_mut")
                && !(items.contains("ratatui::Frame::area")
                    && items.contains("ratatui::layout::Rect::intersection"))
            {
                problems.push(format!(
                    "{profile}: {name} takes the frame's cells and does not cut its rectangle to the frame's"
                ));
            }
        }
        for (caller, function) in CANVAS_CALLERS {
            let called = ["tui", "canvas", *function];
            if !of(caller)
                .iter()
                .flat_map(|b| &b.runs)
                .any(|r| r.iter().eq(called))
            {
                problems.push(format!(
                    "{profile}: {caller} was not seen calling canvas::{function}"
                ));
            }
        }
    }
    problems
}

/// The entries no body needs any more, in any profile: an item nobody reaches, or a body that reaches none of its
/// entry's items.
fn stale_listings(scan: &Scan) -> Vec<String> {
    let mut stale = Vec::new();
    let bodies: Vec<(String, &MirBody)> = scan
        .mir_bodies
        .values()
        .flatten()
        .filter(|b| b.package == "hoh-client")
        .map(|b| (stable_body(&b.name), b))
        .collect();
    for (canvas, list) in [(true, INSIDE_CANVAS), (false, OUTSIDE_CANVAS)] {
        let side: Vec<&(String, &MirBody)> = bodies
            .iter()
            .filter(|(name, _)| in_canvas("hoh-client", name) == canvas)
            .collect();
        for entry in list {
            assert!(!entry.why.is_empty());
            let within = |of: &[&str], items: &[&str]| {
                side.iter().any(|(name, b)| {
                    (of.is_empty() || among(of, name)) && items.iter().any(|i| b.draws.contains(*i))
                })
            };
            stale.extend(
                entry
                    .items
                    .iter()
                    .filter(|item| !within(entry.bodies, &[item]))
                    .map(|item| format!("{item} (inside the canvas: {canvas})")),
            );
            stale.extend(
                entry
                    .bodies
                    .iter()
                    .filter(|body| !within(&[body], entry.items))
                    .map(|body| format!("{body} for {:?}", entry.items)),
            );
        }
    }
    stale
}

/// A canvas with nothing but listed items, the shape of the product's. `PLANT` stands in `tui`, `INSIDE` in the canvas.
const DRAW_PLANT: &str = r#"pub mod tui {
    pub mod canvas {
        use ratatui::{Frame, buffer::{Buffer, CellDiffOption}, layout::Rect, style::Style, text::Line};
        fn put(buf: &mut Buffer, area: Rect, text: &str) {
            buf[(area.x, area.y)]
                .set_symbol(text)
                .set_style(Style::default())
                .set_diff_option(CellDiffOption::Skip);
        }
        pub fn lines(frame: &mut Frame, area: Rect, text: &Line<'_>) {
            let area = area.intersection(frame.area());
            for span in &text.spans {
                put(frame.buffer_mut(), area, &span.content);
            }
        }
        INSIDE
    }
    pub fn paint(frame: &mut ratatui::Frame, area: ratatui::layout::Rect) {
        canvas::lines(frame, area, &ratatui::text::Line::from("ok"));
    }
    PLANT
}
"#;

/// The profiles a plant is scanned in: the product's.
const DRAW_PROFILES: &[&str] = &["dev", "release"];

/// The scan of [`DRAW_PLANT`] with `plant` beside the canvas and `inside` in it, `core` a second member the client
/// depends on, and `deps` more manifest lines of both.
fn draw_plant(plant: &str, inside: &str, core: &str, deps: &str) -> Result<Scan, String> {
    let lib = DRAW_PLANT.replace("PLANT", plant).replace("INSIDE", inside);
    let manifest = |name: &str, more: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\n\
             {RATATUI_DEPENDENCY}{more}{deps}"
        )
    };
    let client = manifest("hoh-client", "hoh-core = { path = \"../hoh-core\" }\n");
    scan_of(
        &[
            ("crates/hoh-client/src/lib.rs", lib.as_str()),
            ("crates/hoh-client/Cargo.toml", client.as_str()),
            ("crates/hoh-core/src/lib.rs", core),
            (
                "crates/hoh-core/Cargo.toml",
                manifest("hoh-core", "").as_str(),
            ),
        ],
        &scratch_options(DRAW_PROFILES),
    )
}

const WIDTH_DEPENDENCY: &str = "unicode-width = \"0.2.3\"\n";

/// The plant is refused in every profile, each of `items` by its name in the body `body` of `krate`, and nothing but the
/// plant is.
fn assert_draw_plant(scan: Result<Scan, String>, krate: &str, body: &str, items: &[&str]) {
    let scan = scan.unwrap_or_else(|e| panic!("the plant did not scan: {e}"));
    let hits = draw_hits(&scan);
    let at = |profile| format!("rule=DRAW profile={profile} crate={krate} body={body} item=");
    for (profile, item) in DRAW_PROFILES
        .iter()
        .flat_map(|p| items.iter().map(move |item| (p, item)))
    {
        let want = format!("{}{item}", at(profile));
        assert!(
            hits.contains(&want),
            "plant accepted: {want}\nhits: {hits:#?}"
        );
    }
    let other: Vec<&String> = hits
        .iter()
        .filter(|h| !DRAW_PROFILES.iter().any(|p| h.starts_with(&at(p))))
        .collect();
    assert!(other.is_empty(), "refused beside the plant: {other:#?}");
}

#[test]
fn t07s4b2b_the_listed_canvas_and_its_caller_are_accepted() {
    let scan = draw_plant("", "", "", "").unwrap();
    assert_eq!(draw_hits(&scan), Vec::<String>::new());
    let seen: BTreeSet<&str> = scan.mir_bodies["dev"]
        .iter()
        .filter(|b| !b.draws.is_empty())
        .map(|b| b.name.as_str())
        .collect();
    assert!(
        seen.contains("tui::canvas::put") && seen.contains("tui::paint"),
        "the scan read no drawing items: {seen:?}"
    );
}

#[test]
fn t07s4b2b_bypass_paragraph_with_wrap() {
    let plant = "pub fn bypass(frame: &mut ratatui::Frame) {
        use ratatui::widgets::{Paragraph, Wrap};
        let area = frame.area();
        frame.render_widget(Paragraph::new(\"x\").wrap(Wrap { trim: false }), area);
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass",
        &[
            "ratatui::widgets::Paragraph::new",
            "ratatui::widgets::Paragraph::wrap",
            "ratatui::widgets::Wrap",
            "ratatui::Frame::render_widget",
        ],
    );
}

#[test]
fn t07s4b2b_bypass_buffer_text_calls() {
    let plant = "pub fn bypass(frame: &mut ratatui::Frame) {
        let line = ratatui::text::Line::from(\"x\");
        let style = ratatui::style::Style::default();
        let buf = frame.buffer_mut();
        buf.set_string(0, 0, \"x\", style);
        buf.set_stringn(0, 0, \"x\", 1, style);
        buf.set_line(0, 0, &line, 1);
        buf.set_span(0, 0, &line.spans[0], 1);
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass",
        &[
            "ratatui::buffer::Buffer::set_string",
            "ratatui::buffer::Buffer::set_stringn",
            "ratatui::buffer::Buffer::set_line",
            "ratatui::buffer::Buffer::set_span",
            "ratatui::Frame::buffer_mut",
        ],
    );
}

#[test]
fn t07s4b2b_bypass_cell_symbol_through_buffer_mut() {
    let plant = "pub fn bypass(frame: &mut ratatui::Frame) {
        frame.buffer_mut()[(0, 0)].set_symbol(\"x\");
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass",
        &[
            "ratatui::Frame::buffer_mut",
            "ratatui::buffer::Cell",
            "ratatui::buffer::Cell::set_symbol",
        ],
    );
}

#[test]
fn t07s4b2b_bypass_cell_width() {
    let plant = "pub fn bypass(text: &str) -> u16 {
        use ratatui::buffer::CellWidth;
        text.cell_width()
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass",
        &["ratatui::buffer::CellWidth::cell_width"],
    );
}

#[test]
fn t07s4b2b_bypass_unicode_width() {
    let plant = "pub fn bypass(text: &str, c: char) -> usize {
        use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
        text.width() + c.width().unwrap_or(0)
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", WIDTH_DEPENDENCY),
        "hoh-client",
        "tui::bypass",
        &[
            "unicode_width::UnicodeWidthStr::width",
            "unicode_width::UnicodeWidthChar::width",
        ],
    );
}

#[test]
fn t07s4b2b_bypass_line_and_span_width() {
    let plant = "pub fn bypass(line: &ratatui::text::Line<'_>) -> usize {
        line.width() + line.spans[0].width()
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass",
        &["ratatui::text::Line::width", "ratatui::text::Span::width"],
    );
}

#[test]
fn t07s4b2b_bypass_renamed_import() {
    let plant = "use ratatui::widgets::Paragraph as Rows;
    use unicode_width::UnicodeWidthStr as Columns;
    pub fn bypass(text: &str) -> (Rows<'_>, usize) {
        (Rows::new(text), Columns::width(text))
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", WIDTH_DEPENDENCY),
        "hoh-client",
        "tui::bypass",
        &[
            "ratatui::widgets::Paragraph::new",
            "unicode_width::UnicodeWidthStr::width",
        ],
    );
}

#[test]
fn t07s4b2b_bypass_inside_a_closure() {
    let plant = "pub fn bypass() -> impl Fn(&mut ratatui::Frame) {
        |frame| {
            frame.buffer_mut()[(0, 0)].set_char('x');
        }
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass::{closure#0}",
        &[
            "ratatui::Frame::buffer_mut",
            "ratatui::buffer::Cell::set_char",
        ],
    );
}

#[test]
fn t07s4b2b_bypass_behind_a_helper_of_another_member() {
    let plant = "pub fn bypass(frame: &mut ratatui::Frame, text: &str) {
        hoh_core::helper(frame, text);
    }";
    let core = "pub fn helper(frame: &mut ratatui::Frame, text: &str) {
        let area = frame.area();
        frame.render_widget(text, area);
    }";
    assert_draw_plant(
        draw_plant(plant, "", core, ""),
        "hoh-core",
        "helper",
        &["ratatui::Frame::render_widget"],
    );
}

#[test]
fn t07s4b2b_bypass_crossterm_print() {
    let plant = "pub fn bypass() -> std::io::Result<()> {
        use ratatui::crossterm::{QueueableCommand, style::Print};
        std::io::stdout().queue(Print(\"x\")).map(|_| ())
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass",
        &[
            "ratatui::crossterm::style::Print",
            "ratatui::crossterm::QueueableCommand::queue",
        ],
    );
}

#[test]
fn t07s4b2b_bypass_as_a_function_pointer_and_a_generic() {
    let plant = "pub fn bypass<T: ratatui::buffer::CellWidth + ?Sized>(text: &T) -> u16 {
        let width: fn(&ratatui::text::Line<'static>) -> usize = ratatui::text::Line::width;
        text.cell_width() + width(&ratatui::text::Line::from(\"x\")) as u16
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass",
        &[
            "ratatui::text::Line::width",
            "ratatui::buffer::CellWidth::cell_width",
        ],
    );
}

#[test]
fn t07s4b2b_bypass_through_the_backend_writer() {
    let plant = "pub fn bypass(
        terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    ) -> std::io::Result<()> {
        use std::io::Write;
        terminal.backend_mut().write_all(b\"x\")
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass",
        &[
            "ratatui::Terminal::backend_mut",
            "<ratatui::backend::CrosstermBackend as std::io::Write>::write_all",
        ],
    );
}

/// The canvas has a list of its own: it measures with the table and draws with cells, not with ratatui's text calls.
#[test]
fn t07s4b2b_bypass_inside_the_canvas() {
    let inside = "pub fn bypass(frame: &mut Frame, line: &Line<'_>) -> usize {
            frame.buffer_mut().set_line(0, 0, line, 1);
            line.width()
        }";
    assert_draw_plant(
        draw_plant("", inside, "", ""),
        "hoh-client",
        "tui::canvas::bypass",
        &[
            "ratatui::buffer::Buffer::set_line",
            "ratatui::text::Line::width",
        ],
    );
}

/// T07B1-R-100: a widget draws text by a rule of its own, so it may only draw into a buffer that is not the frame's. The
/// reviewer's call: the sampling function draws the block on the frame itself.
#[test]
fn t07s4b2b_bypass_a_widget_on_the_frame_in_panel() {
    let inside = "pub fn panel(frame: &mut Frame, area: Rect) {
            use ratatui::widgets::{Block, Widget};
            let area = area.intersection(frame.area());
            let block = Block::bordered();
            block.render(area, frame.buffer_mut());
        }";
    assert_draw_plant(
        draw_plant("", inside, "", ""),
        "hoh-client",
        "tui::canvas::panel",
        &[
            "ratatui::widgets::Widget::render",
            "ratatui::widgets::Block::bordered",
        ],
    );
}

/// The same behind a helper of the canvas that hands out the frame's cells.
#[test]
fn t07s4b2b_bypass_a_widget_on_cells_from_a_helper_of_the_canvas() {
    let inside = "fn cells<'a>(frame: &'a mut Frame) -> &'a mut Buffer {
            frame.buffer_mut()
        }
        pub fn panel(frame: &mut Frame, area: Rect) {
            use ratatui::widgets::{Block, Widget};
            let area = area.intersection(frame.area());
            Block::bordered().render(area, cells(frame));
        }";
    let scan = draw_plant("", inside, "", "").unwrap();
    let hits = draw_hits(&scan);
    for (body, item) in [
        ("cells", "ratatui::Frame::buffer_mut"),
        ("panel", "ratatui::widgets::Widget::render"),
    ] {
        for profile in DRAW_PROFILES {
            let want = format!(
                "rule=DRAW profile={profile} crate=hoh-client body=tui::canvas::{body} item={item}"
            );
            assert!(
                hits.contains(&want),
                "plant accepted: {want}\nhits: {hits:#?}"
            );
        }
    }
}

/// No canvas function may draw a widget, whatever it takes or returns (Amendment 10): the frame's cells reach `border` as
/// a parameter, in a struct, as a generic parameter or as an address in a number (T07B1-R-201), or `border` returns the
/// buffer it drew and `panel` makes it the frame's (T07B1-R-200).
#[test]
fn t07s4b2b_bypass_any_widget_inside_the_canvas() {
    const RENDER: &str = "ratatui::widgets::Widget::render";
    const EMPTY: &str = "ratatui::buffer::Buffer::empty";
    let drawn = "fn border(area: Rect) -> Buffer {
            let mut own = Buffer::empty(area);
            Block::bordered().render(area, &mut own);
            own
        }";
    for (items, sampler, call) in [
        (
            &[RENDER][..],
            "fn border(area: Rect, buf: &mut Buffer) { Block::bordered().render(area, buf); }",
            "border(area, frame.buffer_mut())",
        ),
        (
            &[RENDER],
            "fn border(area: Rect, frame: &mut Frame) { Block::bordered().render(area, frame.buffer_mut()); }",
            "border(area, frame)",
        ),
        (
            &[RENDER],
            "pub struct Cells<'a>(&'a mut Buffer);
        fn border(area: Rect, on: Cells<'_>) { Block::bordered().render(area, on.0); }",
            "border(area, Cells(frame.buffer_mut()))",
        ),
        (
            &[RENDER],
            "fn border<T: std::borrow::BorrowMut<Buffer>>(area: Rect, mut on: T) { Block::bordered().render(area, on.borrow_mut()); }",
            "border(area, frame.buffer_mut())",
        ),
        (
            &[RENDER],
            "fn border(area: Rect, at: usize) { Block::bordered().render(area, unsafe { &mut *(at as *mut Buffer) }); }",
            "border(area, frame.buffer_mut() as *mut Buffer as usize)",
        ),
        (
            &[RENDER, EMPTY],
            drawn,
            "std::mem::swap(frame.buffer_mut(), &mut border(area))",
        ),
        (
            &[RENDER, EMPTY],
            drawn,
            "*frame.buffer_mut() = border(area)",
        ),
    ] {
        let inside = format!(
            "use ratatui::widgets::{{Block, Widget}};
        {sampler}
        pub fn panel(frame: &mut Frame, area: Rect) {{
            let area = area.intersection(frame.area());
            {call};
        }}"
        );
        let scan = draw_plant("", &inside, "", "").unwrap();
        let hits = draw_hits(&scan);
        for (profile, item) in DRAW_PROFILES
            .iter()
            .flat_map(|p| items.iter().map(move |item| (p, item)))
        {
            let want = format!(
                "rule=DRAW profile={profile} crate=hoh-client body=tui::canvas::border item={item}"
            );
            assert!(
                hits.contains(&want),
                "plant accepted: {want}\n{call}\nhits: {hits:#?}"
            );
        }
    }
}

/// `assert_draw_plant` asks for every profile: a plant one of them does not compile fails it (T07B1-R-202).
#[test]
fn t07s4b2b_a_plant_one_profile_accepts_fails_the_assertion() {
    for (cfg, missing) in [
        ("debug_assertions", "release"),
        ("not(debug_assertions)", "dev"),
    ] {
        let plant = format!(
            "#[cfg({cfg})]
    pub fn bypass(line: &ratatui::text::Line<'_>) -> usize {{ line.width() }}"
        );
        let scan = draw_plant(&plant, "", "", "");
        let refused = std::panic::catch_unwind(|| {
            assert_draw_plant(
                scan,
                "hoh-client",
                "tui::bypass",
                &["ratatui::text::Line::width"],
            );
        })
        .expect_err("a plant only one profile refuses passed");
        let said = refused.downcast_ref::<String>().expect("a message");
        let want = format!("plant accepted: rule=DRAW profile={missing} ");
        assert!(said.starts_with(&want), "{said}");
    }
}

/// Cells are named by the functions that need them, so neither a new canvas function nor one that only hands the buffer
/// on can move or replace them without a call the list has.
#[test]
fn t07s4b2b_bypass_cells_moved_without_a_listed_call() {
    for (body, inside) in [
        (
            "shift",
            "pub fn shift(buf: &mut Buffer) { buf.content.rotate_right(1); }",
        ),
        (
            "clear",
            "pub fn clear(frame: &mut Frame, area: Rect) {
            let _ = area.intersection(frame.area());
            frame.buffer_mut().content.swap(0, 1);
        }",
        ),
    ] {
        assert_draw_plant(
            draw_plant("", inside, "", ""),
            "hoh-client",
            &format!("tui::canvas::{body}"),
            &["ratatui::buffer::Cell"],
        );
    }
}

/// The cursor's place is text measured somewhere, so a function that sets it is looked at first, like one that draws.
#[test]
fn t07s4b2b_bypass_the_cursor_placed_by_a_new_function() {
    let plant = "pub fn bypass(frame: &mut ratatui::Frame, text: &str) {
        frame.set_cursor_position((text.chars().count() as u16, 0));
    }";
    assert_draw_plant(
        draw_plant(plant, "", "", ""),
        "hoh-client",
        "tui::bypass",
        &["ratatui::Frame::set_cursor_position"],
    );
}

/// A row whose reason is "debug builds only" holds for no body of a release build.
#[test]
fn t07s4b2b_a_debug_only_body_in_release_is_refused() {
    for (body, item) in [
        ("tui::write_debug_frame", "ratatui::backend::TestBackend"),
        ("tui::canvas::buffer_rows", "ratatui::buffer::Cell::symbol"),
    ] {
        let mut scan = Scan::default();
        for profile in DRAW_PROFILES {
            let mut read = mir_body("hoh-client", body, &[]);
            read.draws.insert(item.into());
            read.draws.insert("ratatui::layout::Rect".into());
            scan.mir_bodies.insert((*profile).into(), vec![read]);
        }
        assert_eq!(
            draw_hits(&scan),
            [format!(
                "rule=DRAW profile=release crate=hoh-client body={body} item={item}"
            )]
        );
    }
}

/// A body of a module that a release build does not have is refused there whatever it does: one that is given a rectangle, one
/// that makes a char (the reason of its row in COMPUTED_CHARS), one that names nothing.
#[test]
fn t07s4b2b_a_body_of_a_debug_only_module_in_release_is_refused() {
    for (body, item) in [
        ("tui::corpus::draw", Some("ratatui::Terminal::draw")),
        (
            "tui::corpus::claimed",
            Some("ratatui::buffer::Cell::symbol"),
        ),
        ("tui::corpus::slot", Some("ratatui::layout::Rect")),
        ("tui::corpus::slot::{closure#0}", None),
        ("tui::corpus", None),
        ("tui::corpus_extra", None),
    ] {
        let mut scan = Scan::default();
        for profile in DRAW_PROFILES {
            let mut read = mir_body("hoh-client", body, &[]);
            read.draws.extend(item.map(str::to_owned));
            scan.mir_bodies.insert((*profile).into(), vec![read]);
        }
        let want =
            format!("rule=DRAW profile=release crate=hoh-client body={body} debug builds only");
        let want = if body == "tui::corpus_extra" {
            Vec::new()
        } else {
            vec![want]
        };
        assert_eq!(draw_hits(&scan), want, "{body}");
    }
}

/// A name MIR would print differently is refused before it is read: a renamed dependency, an `extern crate` alias, a
/// re-export by another member; and so is a dependency that measures or draws in code this scan does not read.
#[test]
fn t07s4b2b_a_width_crate_keeps_its_name_and_is_reached_directly() {
    let refused = |scan: Result<Scan, String>, want: &str| match scan {
        Ok(scan) => panic!("plant accepted: {want}; hits {:?}", draw_hits(&scan)),
        Err(e) => assert!(e.contains(want), "refused for another reason: {e}"),
    };
    refused(
        draw_plant(
            "pub fn bypass(text: &str) -> usize { uw::UnicodeWidthStr::width(text) }",
            "",
            "",
            "uw = { package = \"unicode-width\", version = \"0.2.3\" }\n",
        ),
        "a dependency rename of unicode-width as uw",
    );
    refused(
        draw_plant(
            "extern crate unicode_width as uw;
    pub fn bypass(text: &str) -> usize { uw::UnicodeWidthStr::width(text) }",
            "",
            "",
            WIDTH_DEPENDENCY,
        ),
        "an extern crate that renames or re-exports",
    );
    refused(
        draw_plant(
            "pub fn bypass(text: &str) -> usize { hoh_core::Columns::width(text) }",
            "",
            "pub use unicode_width::UnicodeWidthStr as Columns;",
            WIDTH_DEPENDENCY,
        ),
        "a re-export of",
    );
    refused(
        draw_plant("", "", "", "unicode-truncate = \"2.0.1\"\n"),
        "depends on unicode-truncate, which depends on unicode-width",
    );
}

/// The names rustc 1.99.1 prints that no plant above has: libc's wide character functions (its crate declares none for
/// this target, and an `extern` block may), a type of these crates in a std impl, and a rectangle written out.
#[test]
fn t07s4b2b_the_names_the_guard_reads_in_a_mir_line() {
    let items =
        |line: &str| -> Vec<String> { draw_items(&lex(line).unwrap()).into_iter().collect() };
    for (line, want) in [
        (
            "_3 = libc::wcwidth(move _4) -> [return: bb1, unwind continue];",
            vec!["libc::wcwidth"],
        ),
        (
            "_3 = libc::wcslen(move _4) -> [return: bb1, unwind continue];",
            vec!["libc::wcslen"],
        ),
        (
            "_3 = tui::shim::wcswidth(move _4, move _5) -> [return: bb1, unwind continue];",
            vec!["tui::shim::wcswidth"],
        ),
        (
            "_3 = libc::getpid() -> [return: bb1, unwind continue];",
            vec![],
        ),
        (
            "_3 = core::slice::<impl [ratatui::text::Line<'_>]>::iter(copy _2) -> [return: bb1, unwind continue];",
            vec!["ratatui::text::Line"],
        ),
        (
            "_3 = ratatui_core::terminal::render::<impl ratatui::Terminal<ratatui::backend::TestBackend>>::draw::<{closure@a.rs:1:1: 1:2}>(copy _2);",
            vec![
                "ratatui::Terminal",
                "ratatui::Terminal::draw",
                "ratatui::backend::TestBackend",
            ],
        ),
        (
            "_3 = ratatui::layout::Rect { x: move _4, y: move _5, width: move _6, height: const 1_u16 };",
            vec!["ratatui::layout::Rect", "ratatui::layout::Rect {}"],
        ),
        (
            "fn tui::cut(_1: ratatui::layout::Rect) -> ratatui::layout::Rect {",
            vec!["ratatui::layout::Rect"],
        ),
    ] {
        assert_eq!(items(line), want, "{line}");
    }
}

/// A scan that read nothing, or read a tree whose drawing code is elsewhere, has no hit and still fails.
#[test]
fn t07s4b2b_a_guard_that_reads_nothing_fails() {
    let empty = Scan::default();
    assert_eq!(draw_hits(&empty), Vec::<String>::new());
    let problems = draw_coverage(&empty, &["dev", "release"], CLIENT_BODIES_FLOOR);
    let each = 1 + CANVAS_FUNCTIONS.len() + CANVAS_CALLERS.len();
    assert_eq!(problems.len(), 2 * each, "{problems:#?}");

    let mut elsewhere = Scan::default();
    let body = |i: usize| mir_body("hoh-client", &format!("tui::other::f{i}"), &[]);
    for profile in ["dev", "release"] {
        let bodies = (0..CLIENT_BODIES_FLOOR).map(body).collect();
        elsewhere.mir_bodies.insert(profile.into(), bodies);
    }
    assert_eq!(draw_hits(&elsewhere), Vec::<String>::new());
    let problems = draw_coverage(&elsewhere, &["dev", "release"], CLIENT_BODIES_FLOOR);
    assert_eq!(problems.len(), 2 * (each - 1), "{problems:#?}");
    assert!(!stale_listings(&elsewhere).is_empty());
}

/// An entry point of the canvas that draws where it is told, without cutting to the frame, is named.
#[test]
fn t07s4b2b_a_canvas_function_that_does_not_cut_to_the_frame_is_named() {
    let inside = "pub fn clear(frame: &mut Frame, area: Rect) {
            frame.buffer_mut()[(area.x, area.y)].reset();
        }";
    let scan = draw_plant("", inside, "", "").unwrap();
    let problems = draw_coverage(&scan, &["dev"], 1);
    let uncut = |name: &str| {
        format!(
            "dev: tui::canvas::{name} takes the frame's cells and does not cut its rectangle to the frame's"
        )
    };
    assert!(problems.contains(&uncut("clear")), "{problems:#?}");
    assert!(!problems.contains(&uncut("lines")), "{problems:#?}");
}

/// CR-048 decision 2, proof 1.
#[test]
fn t07s4b2b_every_draw_path_goes_through_the_canvas() {
    let (ws, scan) = product().as_ref().unwrap();
    checked_width_edges(scan).expect("width edges in both profiles");
    let mut problems = draw_coverage(scan, &["dev", "release"], CLIENT_BODIES_FLOOR);
    problems.extend(
        stale_listings(scan)
            .into_iter()
            .map(|s| format!("stale: {s}")),
    );
    for (name, _) in MEASURING_DEPENDENCIES {
        if !ws.measuring.contains(*name) {
            problems.push(format!("stale: {name} in MEASURING_DEPENDENCIES"));
        }
    }
    for (profile, bodies) in &scan.mir_bodies {
        let n = bodies.iter().filter(|b| b.package == "hoh-client").count();
        println!("{profile}: {n} bodies of hoh-client");
    }
    assert!(problems.is_empty(), "{problems:#?}");
    let hits = draw_hits(scan);
    assert!(
        hits.is_empty(),
        "{} items reached that are not listed:\n{}",
        hits.len(),
        hits.join("\n")
    );
}

// ---------------------------------------------------------------------------------------------------------------
// INT-SPEED, review round 1: the scan's rustc sees what cargo's would, and no unit writes over another's files.

#[test]
fn intspd_r100_a_variable_no_shell_would_take_reaches_the_code() {
    // dash hands on no variable whose name is not a shell name; cargo and rustc do.
    let got = scan_of(
        &[
            (
                "a/build.rs",
                "fn main() { println!(\"cargo::rustc-env=UI-CAPTION=鵄\"); }",
            ),
            (
                "a/src/lib.rs",
                "pub fn caption() -> &'static str { option_env!(\"UI-CAPTION\").unwrap_or(\"\") }",
            ),
        ],
        &scratch_options(PROFILES),
    )
    .unwrap();
    assert!(got.inv.glyphs.contains_key("鵄"), "{:?}", got.inv.glyphs);
}

#[test]
fn intspd_r100_the_crates_under_a_target_are_built_with_it_too() {
    // rustc leaves out the branch a constant of another crate rules out, so that crate's environment decides what the
    // MIR of this one holds.
    let got = scan_of(
        &[
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nb = { path = \"../b\" }\n",
            ),
            (
                "a/src/lib.rs",
                "pub fn caption() -> &'static str { if b::CAPTION { \"鵄\" } else { \"\" } }",
            ),
            (
                "b/build.rs",
                "fn main() { println!(\"cargo::rustc-env=UI-CAPTION=1\"); }",
            ),
            (
                "b/src/lib.rs",
                "pub const CAPTION: bool = option_env!(\"UI-CAPTION\").is_some();",
            ),
        ],
        &scratch_options(PROFILES),
    )
    .unwrap();
    assert!(got.inv.glyphs.contains_key("鵄"), "{:?}", got.inv.glyphs);
}

#[test]
fn intspd_r100_code_that_reads_what_the_scan_took_out_is_refused() {
    let mut accepted = Vec::new();
    for name in ["CARGO_MAKEFLAGS", "HOH_SCAN_MARK", "HOH_SCAN_ASKED"] {
        let source = format!("pub fn f() -> bool {{ option_env!(\"{name}\").is_some() }}");
        match scan_of(&[("a/src/lib.rs", &source)], &scratch_options(&["dev"])) {
            Ok(_) => accepted.push(name),
            Err(e) => assert!(e.contains(name) && e.contains("a --lib (dev)"), "{e}"),
        }
    }
    assert_eq!(accepted, Vec::<&str>::new());
}

#[test]
fn intspd_r100_a_value_other_than_cargos_is_refused_and_not_shown() {
    use std::os::unix::fs::PermissionsExt as _;
    // A rustc that is given one value and reads another.
    let dir = tempfile::Builder::new()
        .prefix("ui-glyph-intspd-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let rustc = dir.path().join("rustc");
    let real = toolchain().unwrap().rustc;
    let script = format!(
        "#!/bin/sh\nUI_CAPTION=value-read exec '{}' \"$@\"\n",
        real.display()
    );
    std::fs::write(&rustc, script).unwrap();
    std::fs::set_permissions(&rustc, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut opts = scratch_options(&["dev"]);
    opts.rustc = Some(rustc);
    let got = scan_of(
        &[
            (
                "a/build.rs",
                "fn main() { println!(\"cargo::rustc-env=UI_CAPTION=value-given\"); }",
            ),
            (
                "a/src/lib.rs",
                "pub fn caption() -> Option<&'static str> { option_env!(\"UI_CAPTION\") }",
            ),
        ],
        &opts,
    );
    let e = got.map(|_| ()).unwrap_err();
    assert!(
        e.contains("UI_CAPTION") && e.contains("a --lib (dev)"),
        "{e}"
    );
    assert!(!e.contains("value-"), "{e}");
}

#[test]
fn intspd_r100_a_value_of_several_lines_is_cargos_too() {
    // rustc writes a line break and a backslash of a value as two characters each; an unset variable has no value.
    let got = glyphs_of(&[
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.0.0\"\nedition = \"2024\"\ndescription = \"↑=\\\\n\\n\\r↓\"\n",
        ),
        (
            "a/src/lib.rs",
            "pub fn f() -> (&'static str, bool) {\n    (env!(\"CARGO_PKG_DESCRIPTION\"), option_env!(\"HOH-NOT-SET\").is_some())\n}",
        ),
    ]);
    assert_eq!(got, Ok(vec!["↑".to_owned(), "↓".to_owned()]));
}

#[test]
fn intspd_r101_two_targets_whose_names_join_alike_are_each_read() {
    // Package `a` with the binary `b---lib`, and package `a---bin-b` with a library: joined with `-`, one name.
    let common: String = (0..2400)
        .map(|i| format!("pub fn value{i}(n: u32) -> u32 {{ n + {i} }}\n"))
        .collect();
    let bin = format!("pub const BIN: &str = \"榕\";\nfn main() {{}}\n{common}");
    let lib = format!("pub const LIB: &str = \"柏\";\n{common}");
    let mut opts = scratch_options(&["dev"]);
    opts.bootstrap = Some("b___lib,a___bin_b".to_owned());
    let files = [
        ("a/src/bin/b---lib.rs", bin.as_str()),
        ("a---bin-b/src/lib.rs", lib.as_str()),
    ];
    let source = |s: &str| BTreeSet::from([s.to_owned()]);
    let want = BTreeMap::from([
        ("柏".to_owned(), source("literal:a---bin-b")),
        ("榕".to_owned(), source("literal:a")),
    ]);
    let wrong: Vec<String> = (0..5)
        .map(|_| scan_of(&files, &opts).map(|s| s.inv.glyphs))
        .filter(|got| got.as_ref() != Ok(&want))
        .map(|got| format!("{got:?}"))
        .collect();
    assert_eq!(wrong, Vec::<String>::new());
}

#[test]
fn intspd_r101_a_refusal_names_the_target_and_not_only_its_number() {
    let e = glyphs_of(&[
        ("a/src/lib.rs", "pub fn f() {}"),
        ("b/src/lib.rs", "pub const I: &std::ffi::CStr = c\"é\";"),
    ])
    .unwrap_err();
    assert!(
        e.starts_with("b --lib (dev): ") && e.contains("constants refer to allocations"),
        "{e}"
    );
}

#[test]
fn intspd_r101_units_that_would_share_a_file_refuse_the_scan() {
    let got = scan_of(&[("a/src/lib.rs", "")], &scratch_options(&["dev", "dev"]));
    let e = got.map(|_| ()).unwrap_err();
    assert!(e.contains("two files of the scan have one path"), "{e}");
}

#[test]
fn intspd_r103_a_scan_writes_where_only_its_user_reads_and_leaves_other_scans_alone() {
    let opts = scratch_options(&["dev"]);
    let scans = PathBuf::from(format!("{}-scans", opts.target_dir.display()));
    std::fs::create_dir_all(&scans).unwrap();
    let other = tempfile::Builder::new()
        .prefix("ui-glyph-intspd-")
        .tempdir_in(&scans)
        .unwrap();
    std::fs::write(other.path().join("0.env"), "").unwrap();
    // The build script runs while the scan does, and looks at the directory the wrapper is told to write in.
    let build = r#"
        use std::os::unix::fs::PermissionsExt;
        fn main() {
            let asked = std::path::PathBuf::from(std::env::var_os("HOH_SCAN_ASKED").unwrap());
            let own = asked.ancestors().find(|p| {
                p.parent().and_then(|p| p.file_name()).is_some_and(|n| n.to_string_lossy().ends_with("-scans"))
            });
            let mode = own.expect("a directory of the scan's own").metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "the mode of the scan's own directory");
        }
    "#;
    let got = scan_of(&[("a/build.rs", build), ("a/src/lib.rs", "")], &opts);
    assert_eq!(got.map(|_| ()), Ok(()));
    assert!(other.path().join("0.env").is_file());
}

// ---------------------------------------------------------------------------------------------------------------
// INT-SPEED, review round 2: nothing stands between cargo and a rustc the scan does not take, nothing another wrapper
// had built is used, and a dep-info file counts only when it is the unit's and not cut off.

/// A wrapper that hands on a shell's environment, as the scan's first one did.
const SHELL_ASK: &str = r#"#!/bin/sh
for arg in "$@"; do
    if [ "$arg" = "$HOH_SCAN_MARK" ]; then
        umask 077
        env -0 > "$HOH_SCAN_ASKED.env" && printf '%s\0' "$@" > "$HOH_SCAN_ASKED.args" && pwd > "$HOH_SCAN_ASKED.dir"
        exit
    fi
done
exec "$@"
"#;

fn intspd_dir() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("ui-glyph-intspd-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
}

/// `text` as a program in `dir`. Another process writes it: this one, with threads that start processes, could find it
/// "busy" when it runs it.
fn program(dir: &Path, text: &str) -> Result<PathBuf, String> {
    let (from, to) = (dir.join("program.txt"), dir.join("program"));
    std::fs::write(&from, text).map_err(|e| e.to_string())?;
    let mut c = Command::new("install");
    c.args(["-m", "755"]).arg(&from).arg(&to);
    run(c, "install")?;
    Ok(to)
}

/// `command`, by way of the program `by` when there is one, with this environment and nothing else in it.
fn started(by: Option<&Path>, command: &[&[u8]], env: &[(&[u8], &[u8])]) -> Command {
    let mut all: Vec<&OsStr> = by.iter().map(|p| p.as_os_str()).collect();
    all.extend(command.iter().map(|a| OsStr::from_bytes(a)));
    let mut c = Command::new(all[0]);
    c.args(&all[1..]).env_clear().envs(
        env.iter()
            .map(|(k, v)| (OsStr::from_bytes(k), OsStr::from_bytes(v))),
    );
    c
}

#[test]
fn intspd_r150_what_another_wrapper_had_built_is_not_used() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let own = intspd_dir().unwrap();
    let dir = scratch(&[
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nb = { path = \"../b\" }\n",
        ),
        (
            "a/src/lib.rs",
            "pub fn caption() -> &'static str { if b::CAPTION { \"鵄\" } else { \"\" } }",
        ),
        (
            "b/build.rs",
            "fn main() { println!(\"cargo::rustc-env=UI-CAPTION=1\"); }",
        ),
        (
            "b/src/lib.rs",
            "pub const CAPTION: bool = option_env!(\"UI-CAPTION\").is_some();",
        ),
    ])
    .unwrap();
    let mut opts = scratch_options(PROFILES);
    opts.target_dir = own.path().join("target");
    opts.clean = false;
    let file = |path: PathBuf| {
        let meta = std::fs::metadata(&path).unwrap();
        (path, meta.ino(), meta.mtime(), meta.mtime_nsec())
    };
    // The other wrapper stood where the scan's own did before its name told them apart.
    let other = own.path().join("target-ask");
    std::fs::write(&other, SHELL_ASK).unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
    let tc = toolchain().unwrap();
    for profile in PROFILES {
        let mut c = Command::new(&tc.cargo);
        c.current_dir(dir.path())
            .args(["build", "--quiet", "--offline", "-p", "b", "--profile"])
            .args([profile, "--target-dir"])
            .arg(&opts.target_dir)
            .args(["--config", "build.rustc-wrapper=\"\"", "--config"])
            .arg(format!(
                "build.rustc-workspace-wrapper={}",
                json(&other.display().to_string())
            ))
            .env("HOH_SCAN_MARK", "not asked")
            .env("RUSTC", &tc.rustc)
            .env("RUSTC_BOOTSTRAP", SCRATCH_CRATES)
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER");
        run(c, "the other wrapper's build").unwrap();
    }
    // The library as the other wrapper had it built, and the one cargo then has for `a`, in each profile.
    let before = ["debug", "release"].map(|profile| {
        let mut all = std::fs::read_dir(opts.target_dir.join(profile).join("deps"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "rlib"));
        let one = all.next().unwrap();
        assert_eq!(all.next(), None);
        file(one)
    });
    let ws = workspace(dir.path(), &tc, false).unwrap();
    let a = ws.targets.iter().find(|t| t.package == "a").unwrap();
    let used = |scan: usize| {
        [0, 1].map(|n| {
            let files = Files::of(&own.path().join("asked"), PROFILES[n], scan);
            std::fs::create_dir_all(parent(&files.asked)).unwrap();
            let asked = ask(&ws, &tc, &opts, SCRATCH_CRATES, a, PROFILES[n], &files).unwrap();
            let mut given = asked
                .args
                .iter()
                .filter_map(|arg| arg.to_str()?.strip_prefix("b="));
            file(PathBuf::from(given.next().unwrap()))
        })
    };
    let glyphs = || {
        let (_, scan) = scan(dir.path(), &opts).unwrap();
        scan.inv.glyphs.into_keys().collect::<Vec<_>>()
    };
    let (first, once) = (glyphs(), used(1));
    let (second, twice) = (glyphs(), used(2));
    assert_eq!([first, second], [["鵄"], ["鵄"]]);
    for (before, once) in before.iter().zip(&once) {
        // By the stem: cargo gives `a` the metadata file.
        assert_ne!(before.0.file_stem(), once.0.file_stem());
        assert_eq!(&file(before.0.clone()), before);
    }
    assert_eq!(once, twice, "one wrapper builds a dependency once");
}

#[test]
fn intspd_r151_a_dep_info_that_is_not_the_units_or_is_cut_off_is_refused() {
    let real = toolchain().unwrap().rustc;
    let source = "pub fn f() -> (bool, bool) {\n    (option_env!(\"AAA\").is_some(), option_env!(\"CARGO_MAKEFLAGS\").is_some())\n}";
    // What is done to the file once rustc has written it. The code reads a variable that is refused: an edit that hides
    // it has to be refused itself.
    let refusal = |edit: &str| {
        let dir = intspd_dir().unwrap();
        let script = format!(
            "#!/bin/sh\n'{}' \"$@\" || exit\nfor a; do case $a in --emit=mir=*,dep-info=*) d=${{a##*,dep-info=}}; {edit};; esac; done\n",
            real.display()
        );
        let mut opts = scratch_options(&["dev"]);
        opts.rustc = Some(program(dir.path(), &script).unwrap());
        let got = scan_of(&[("a/src/lib.rs", source)], &opts);
        got.map(|_| ()).err().unwrap_or("accepted".to_owned())
    };
    let whole = refusal(":");
    assert!(
        whole.contains("a --lib (dev)") && whole.contains("CARGO_MAKEFLAGS"),
        "{whole}"
    );
    let wrong: Vec<String> = [
        ("empty", ": > \"$d\""),
        ("cut before the rule", "sed -i 2q \"$d\""),
        (
            "another unit's output",
            "sed -i 's,/0\\.mir: ,/1.mir: ,' \"$d\"",
        ),
        (
            "another root",
            "sed -i 's, a/src/lib\\.rs$, a/src/main.rs,' \"$d\"",
        ),
        (
            "cut before the variables",
            "sed -i '/^# env-dep:/,$d' \"$d\"",
        ),
        (
            "cut between the variables",
            "sed -i '/^# env-dep:CARGO_MAKEFLAGS/,$d' \"$d\"",
        ),
    ]
    .into_iter()
    .map(|(what, edit)| (what, refusal(edit)))
    .filter(|(_, e)| !(e.contains("a --lib (dev)") && e.contains("dep-info")))
    .map(|(what, e)| format!("{what}: {e}"))
    .collect();
    assert_eq!(wrong, Vec::<String>::new());
}

#[test]
fn intspd_r152_a_command_without_the_mark_ends_as_it_would_alone() {
    use std::io::Write as _;
    use std::os::unix::process::ExitStatusExt as _;
    let dir = intspd_dir().unwrap();
    let by = program(dir.path(), ASK).unwrap();
    let mut wrong = Vec::new();
    // The status, the signal, what it reads and prints, and the signals it ignores. `env` starts it with none ignored: the
    // wrapper does not hand on an ignored SIGXFSZ (see `ASK`), and what runs this test may ignore it.
    // `grep` looks at itself, in the shell's place: a shell blocks every signal for a moment when it starts a program.
    for script in [
        "exit 0",
        "exit 1",
        "exit 101",
        "exit 255",
        "kill -TERM $$",
        "cat; echo e >&2",
        "exec grep -E '^Sig(Blk|Ign):' /proc/self/status",
    ] {
        let ended = |by: Option<&Path>| {
            let mut command: Vec<&[u8]> = vec![b"/usr/bin/env", b"--default-signal"];
            command.extend(by.iter().map(|p| p.as_os_str().as_bytes()));
            command.extend([&b"/bin/sh"[..], b"-c", script.as_bytes()]);
            let mut child = started(
                None,
                &command,
                &[
                    (b"HOH_SCAN_MARK", b"mark"),
                    (b"HOH_SCAN_ASKED", b"/absent/0"),
                ],
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
            // One that does not read may be gone already.
            let _ = child.stdin.take().unwrap().write_all(b"in\0put");
            let out = child.wait_with_output().unwrap();
            let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
            (
                (out.status.code(), out.status.signal()),
                (text(&out.stdout), text(&out.stderr)),
            )
        };
        let (alone, wrapped) = (ended(None), ended(Some(&by)));
        if alone != wrapped {
            wrong.push(format!("{script}: {alone:?}, by the wrapper {wrapped:?}"));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[test]
fn intspd_r152_the_wrapper_adds_nothing_and_loses_nothing() {
    let dir = intspd_dir().unwrap();
    let by = program(dir.path(), ASK).unwrap();
    let long = vec![b'x'; 120_000];
    let longs: Vec<Vec<u8>> = (0..9).map(|i| format!("LONG{i}").into_bytes()).collect();
    let asked = dir.path().join("0");
    // No locale: Python then adds one to the environment it shows a program.
    let mut env: Vec<(&[u8], &[u8])> = vec![
        (b"-NAME", b"--x"),
        (b"9A B\n", b"=a\n=\\\r"),
        (b"BYTES\xff", b"\xfe\xfd"),
        (b"EMPTY", b""),
        (b"HOH_SCAN_ASKED", asked.as_os_str().as_bytes()),
        (b"HOH_SCAN_MARK", b"mark"),
        (b"PYTHONHOME", b"/absent"),
        (b"UI-CAPTION", b"1"),
    ];
    env.extend(longs.iter().map(|name| (name.as_slice(), long.as_slice())));
    env.sort_unstable();
    let ended = |list: &[&[u8]]| -> Vec<u8> {
        list.iter().flat_map(|a| [a, &b"\0"[..]].concat()).collect()
    };
    let given: Vec<u8> = env
        .iter()
        .flat_map(|(k, v)| [k, &b"="[..], v, &b"\0"[..]].concat())
        .collect();
    let same = |what: &str, got: &[u8], want: &[u8]| {
        // Not the bytes: a million of them.
        assert!(
            got == want,
            "{what}: {} bytes, not {}",
            got.len(),
            want.len()
        );
    };
    let out = started(Some(&by), &[b"/bin/cat", b"/proc/self/environ"], &env)
        .output()
        .unwrap();
    same("the environment", &out.stdout, &given);
    let odd: [&[u8]; 6] = [b"", b"a b\nc", b"\xff", b"'\"\\", b"-", b""];
    let command = [&[&b"/usr/bin/printf"[..], b"%s\\0"], &odd[..]].concat();
    let out = started(Some(&by), &command, &env).output().unwrap();
    same("the arguments", &out.stdout, &ended(&odd));
    assert!(!dir.path().join("0.env").exists());

    let command = [&[&b"/absent/rustc"[..], b"mark"], &odd[..]].concat();
    let out = started(Some(&by), &command, &env)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out.status);
    let written = |ending: &str| std::fs::read(dir.path().join(format!("0.{ending}"))).unwrap();
    same("the environment written down", &written("env"), &given);
    same(
        "the arguments written down",
        &written("args"),
        &ended(&command),
    );
    same(
        "the directory",
        &written("dir"),
        &[dir.path().as_os_str().as_bytes(), b"\n"].concat(),
    );
}

#[test]
fn intspd_r152_what_the_wrapper_cannot_read_or_write_is_no_success() {
    let dir = intspd_dir().unwrap();
    let mut wrong = Vec::new();
    let mut fails = |what: &str, c: &mut Command| {
        let out = c.output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        if out.status.success() || said.lines().count() != 1 || said.contains("value-") {
            wrong.push(format!("{what}: {:?} {said:?}", out.status));
        }
    };
    let blind = ASK.replace("environ\"", "no-environ\"");
    assert_ne!(blind, ASK);
    let blind = program(dir.path(), &blind).unwrap();
    let value: &[u8] = b"value-1";
    fails(
        "an environment that cannot be read",
        &mut started(Some(&blind), &[b"/bin/true"], &[(b"A", value)]),
    );
    let by = program(dir.path(), ASK).unwrap();
    fails(
        "a command that is not there",
        &mut started(Some(&by), &[b"/absent/rustc"], &[(b"A", value)]),
    );
    // One of the three files cannot be written.
    for ending in ["env", "args", "dir"] {
        let asked = dir.path().join(format!("value-{ending}"));
        std::fs::create_dir(format!("{}.{ending}", asked.display())).unwrap();
        let env: [(&[u8], &[u8]); 2] = [
            (b"HOH_SCAN_MARK", b"mark"),
            (b"HOH_SCAN_ASKED", asked.as_os_str().as_bytes()),
        ];
        fails(
            ending,
            &mut started(Some(&by), &[b"/bin/true", b"mark"], &env),
        );
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[test]
fn intspd_r153_without_a_mark_no_argument_is_it() {
    let dir = intspd_dir().unwrap();
    let by = program(dir.path(), ASK).unwrap();
    let cells: [&[(&[u8], &[u8])]; 3] = [
        &[],
        &[(b"HOH_SCAN_MARK", b""), (b"HOH_SCAN_ASKED", b"0")],
        &[(b"HOH_SCAN_MARK", b"mark"), (b"HOH_SCAN_ASKED", b"")],
    ];
    let mut wrong = Vec::new();
    for (number, env) in cells.into_iter().enumerate() {
        let own = dir.path().join(format!("cwd-{number}"));
        std::fs::create_dir(&own).unwrap();
        let out = started(
            Some(&by),
            &[b"/usr/bin/printf", b"%s,", b"ran", b"", b"mark"],
            env,
        )
        .current_dir(&own)
        .output()
        .unwrap();
        let there: Vec<_> = std::fs::read_dir(&own)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        if out.stdout != b"ran,,mark," || !there.is_empty() {
            wrong.push(format!("{number}: {:?} {there:?}", out.status));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[test]
fn intspd_r154_a_name_with_an_equals_sign_is_refused_as_ambiguous() {
    let source = "pub fn f() -> bool { option_env!(\"HOH-N=E-1\").is_some() }";
    let e = glyphs_of(&[("a/src/lib.rs", source)]).unwrap_err();
    assert!(
        e.contains("a --lib (dev)") && e.contains("HOH-N") && e.contains("ambiguous"),
        "{e}"
    );
    assert!(!e.contains("E-1"), "{e}");
}
