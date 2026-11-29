//! The UI glyph inventory (CR-028 §4 rules 4 and 6): every non-ASCII glyph the product's production code can put on
//! the screen, enumerated by this scanner rather than a hand-picked list, must equal the committed
//! `tests/fixtures/terminal-width/ui-glyphs.json`. A glyph added to the code and not to the file fails, and so does one
//! the file keeps after the code dropped it. The width slice checks each entry against the measured tables.
//!
//! Cargo decides the targets, a Rust parser reads the code (DC-M4T07S0b), and the scan closes the namespace it
//! resolves before it resolves anything (DC-M4T07S0c); every gap refuses the scan instead of skipping code:
//! - Targets: `cargo metadata --no-deps --offline --locked`, run with the `CARGO` the test runs under, names every
//!   workspace member (the product crates hoh-core, hoh-agents, hoh-client and hoh-app: a fixed message of hoh-core
//!   reaches the TUI as a notice) and the roots of its lib, bin and proc-macro targets. Tests, benches, examples and
//!   the build script are not UI sources. A failing command, an unexpected shape or target kind, a root outside its
//!   package, a normal or build dependency on a `ratatui*` crate other than `ratatui` itself, on ratatui under another
//!   name, or on a crate that is no member and depends on a `ratatui*` crate at any depth, refuse the scan.
//! - The closed namespace: over every token of every file read as Rust (test code, macro bodies and attributes
//!   included), a raw identifier that is not a strict or reserved keyword of edition 2024 (`KEYWORDS`) refuses the
//!   scan, and so does an attribute named `path` at any attribute position, an element of a `cfg_attr` list at any
//!   depth included (read as syn `Meta`). In macro tokens (macro bodies and invocations, the arguments of a non-doc
//!   attribute, syntax syn keeps verbatim) `use` and `extern`, a module file, an include other than `name!("file")`,
//!   an include in a `macro_rules!` body (rustc reads its file from where the macro is invoked), a path whose head is
//!   a metavariable and a path a repetition joins refuse it. The scan parses no macro's arguments as expressions:
//!   every macro is read as tokens, and only the include family's argument is parsed, as one string literal.
//! - Modules: every file is parsed with syn, and `mod name;` is followed to `name.rs` or `name/mod.rs` in the module's
//!   directory (a crate root's or a `mod.rs`'s own directory, else the file's stem; inline modules add theirs). A file
//!   that does not parse, a module file declared inside a block, a macro body or an `include!`d file, a module with
//!   neither or both files, and a `.rs` file under a root's directory that no declaration reaches (as production or
//!   as test-only) refuse the scan.
//! - Test-only: a node one of whose own attributes is `#[cfg(test)]`, or a `cfg(all(..))` holding `test`, is skipped
//!   whole and not descended into; every other predicate (`any(test, ..)`, `not(test)`, features, targets) is
//!   production. Every syn node type that carries attributes is classified (items, impl, trait and foreign items,
//!   fields, variants, match arms, statements and locals, expressions, struct-expression and struct-pattern fields,
//!   fn parameters, generic parameters, macro statements) except patterns: a closure parameter's attributes are on its
//!   pattern. Guard: a classified node never lets its own test `cfg` reach the attribute visitor, so one that reaches
//!   it is on a node the classification does not handle, and refuses the scan. The module files a test-only module or
//!   file declares are test-only.
//! - Collected from production code: the decoded string, raw string, byte string, C string and char literals; every
//!   literal token of macro tokens (a `#[cfg(test)]` inside a macro body is not classified, so its literals count);
//!   the text of the files a literal `include_str!` or `include_bytes!` names; the Rust of a literal `include!`, parsed
//!   in place. Doc comments and `#[doc]` are not drawn. An include of anything but one string literal (`concat!`,
//!   `env!`), a byte literal or included file that is not UTF-8 and a literal syn cannot read refuse the scan. A glyph
//!   is an extended grapheme cluster holding a non-ASCII code point; a cluster of whitespace or controls only (U+2028
//!   in a JSON escape, say) is listed apart as `not_glyphs`, compared the same way.
//! - What ratatui draws by itself: a path into `ratatui` is looked up in `RATATUI`, the table of the items the product
//!   may use with what each draws by default, read from the locked ratatui 0.30.2 sources and cited by file; an item
//!   missing from it refuses the scan. A path leads into ratatui when, after its leading `crate`, `self`, `super`,
//!   `$crate` or `::`, it starts at `ratatui`, or at a name a production `use ratatui::..` of any file of the
//!   workspace binds (the one import set: a macro may be invoked in another file or crate than its own). So that the
//!   resolution is complete, the scan refuses, naming the file and line: a ratatui item renamed with `as` (or `extern
//!   crate ratatui as ..`), a re-export of ratatui, a glob import from ratatui or of a selecting name, an alias chain
//!   (a `use` through a name a ratatui import binds, a ratatui module reached by a path that neither starts at
//!   `ratatui` nor goes through an import of the same file), a `use` of a name of the import set under another name,
//!   through it or as a re-export, a rename of a selecting name (`BorderType`, `Borders`, `border`, `symbols`,
//!   `widgets`) and a binding of the name `ratatui` to anything else.
//! - Border sets, each read from the ratatui crate the client is built with: `Borders`, `bordered` and `border!` select
//!   the default `BorderType`; a `BorderType::Variant` path selects that variant's set wherever the name came from;
//!   any other `BorderType` (a type, an alias, a parsed or deserialised value, `BorderType::$v`) may be any of the 12,
//!   so it selects every one, and so does a `border_type` call or method whose last argument is not a
//!   `BorderType::Variant` path, or a `border_type` that is not called; `border::NAME` selects that named set, and a
//!   `border_set` whose last argument is not a named `symbols::border` set selects every named set. An unknown variant
//!   or set name (`border::$v` included) and `merge_borders` refuse the scan.
//!
//! Completeness (DC-M4T07S0c rule 5): every place the scan compares a name, by line of this file, and how each
//! spelling of it is resolved or refused. A raw identifier is refused everywhere (`closed`, 514), and a raw
//! keyword is an identifier that is never its keyword, to rustc or to a comparison below; it is not repeated. "Macro
//! tokens" are every token stream `Scanner::tokens` (951) reads; "an include! file" is a file a literal
//! `include!` brings in, read in place by the same visitor under its own path, so every rule below holds in it.
//! 1. Module files: the `mod` name (`visit_item_mod` 1235, `ModCollector::module` 1405,
//!    `module_file` 1945) and the attribute `path` (`path_meta` 581, `path_attribute`
//!    557; also `visit_item_mod` 1241, `ModCollector::module` 1415,
//!    `visit_attribute` 1351).
//!    - plain `mod x;`: `x.rs` or `x/mod.rs` in the module's directory, neither or both refused; `mod r#type;` is
//!      `type.rs`; an inline `mod x { .. }` adds its directory.
//!    - `path` as an outer or inner attribute, on test code, inside `cfg_attr` at any depth or `unsafe(..)`, in macro
//!      tokens: refused; an attribute that is no `Meta` but is named `path` or `cfg_attr`: refused.
//!    - macro tokens: `mod` without a name and a braced body (`mod $n;`, `#[$a] mod x;`, an invocation's
//!      `mod x;` for an `$i:item`) refused (`macro_closure` 711); an inline one is read as tokens.
//!    - a block, an include! file: a module file declared there refused; any other `.rs` under a root's directory
//!      is an orphan, refused (`member_inventory` 2089).
//!    - a use, alias, glob, re-export, block-scoped use, `self`/`super`/`crate`/`$crate`, a leading `::`: no
//!      spelling of a module file.
//! 2. Test-only code: `cfg`, `test` and `all` (`is_test_cfg` 478, `implies_test` 492).
//!    - only `#[cfg(test)]` and `#[cfg(all(.., test, ..))]` on the node itself skip it (and the module files of a
//!      test-only module or file); any other spelling (`cfg_attr(.., cfg(test))`, a path-qualified `cfg`, `any`,
//!      `not`, a `#[cfg(test)]` in macro tokens or in a verbatim node) is production: more is counted, nothing
//!      skipped. A test `cfg` on a node kind the classification does not handle refuses (`visit_attribute`
//!      1343).
//!    - use, alias, glob, re-export, `self`/`super`/`crate`/`::`: no spelling of `cfg`.
//! 3. Documentation: `doc` (`visit_attribute` 1348): `#[doc = ..]` and doc comments are not drawn; any other
//!    spelling (inside `cfg_attr`, path-qualified) is read as an attribute's arguments and counted.
//! 4. Includes: `include`, `include_str` and `include_bytes`, by the last segment of a macro's path (`include_kind`
//!    652; `visit_macro` 1377, `tokens` 978).
//!    - plain or qualified (`std::`, `::core::`, `self::`) `include_str!("f")` in code, in an invocation's tokens
//!      or in a non-doc attribute's arguments: followed (`include` 911); its argument must be one string
//!      literal.
//!    - a `use` of one, renamed or not (`use std::include_str as inc;`): refused (`settle` 1533);
//!      a glob or re-export cannot rename it, so it is still found by its name. A block-scoped use: the same.
//!    - in a `macro_rules!` body (rustc reads the file from where the macro is invoked): refused (`tokens`
//!      984); any other occurrence of the three names in macro tokens (`$m!` given one, a variable named
//!      so): refused (`macro_closure` 731); a `use` in macro tokens: refused.
//!    - `cfg_attr(.., doc = include_str!(..))`: an attribute's arguments, followed and counted.
//! 5. Crates: a member's dependencies by package name (`workspace` 1799,
//!    `ratatui_through_another_crate` 1878) and the bindings of the name `ratatui` (`settle`
//!    1554).
//!    - `ratatui` as a normal or build dependency under its own name: read through the table; under another name,
//!      a `ratatui*` crate depended on directly, or a crate that is no member and reaches a `ratatui*` crate at any
//!      depth (it could re-export ratatui): refused. A member's re-export of ratatui is refused where it is written.
//!    - `extern crate ratatui;` and `use ratatui;` bind ratatui itself; `extern crate ratatui as r`, `use x as
//!      ratatui`, `use x::ratatui`, `extern crate x as ratatui`: refused. So `std`, `core` and `alloc`, exempt
//!      from the alias-chain rule, are never ratatui, and `$crate::ratatui::..` reads as `ratatui::..`.
//! 6. Paths into ratatui: syntax paths, `use` leaves and macro token paths alike (`settle` 1481, `canonical`
//!    1458, `imports` 1469, `lookup` 1635, `token_path` 672).
//!    - a plain path from `ratatui`: looked up in `RATATUI`; an item missing refuses.
//!    - a leading `::`, `crate::`, `self::`, `super::` or `$crate::`: the path is read from the name after them, so
//!      `crate::ratatui::..` (after `extern crate ratatui;`) reads as `ratatui::..` and `super::Line` as `Line`.
//!    - a `use ratatui::..` leaf, file-level or block-scoped (`{self}` binds the module, `as _` nothing): looked
//!      up, and its name enters the one import set; a
//!      path whose first name is in the set, in any file of any member and in macro tokens, is looked up with each
//!      ratatui path the name stands for (1517); so is one through an import of its own file (1505).
//!    - an alias (`as`, `extern crate .. as`), a glob or a re-export (`pub`, `pub(..)`) of ratatui: refused
//!      (1536); a `use` of a name of the set through it (`use super::text::X`), as a glob, under another
//!      name or as a re-export: refused (1563); under the same name (`use super::Line;`) it adds nothing.
//!    - a ratatui module (`widgets`, `symbols`, `border`, `prelude`) reached by a path that neither starts at
//!      `ratatui` nor goes through an import of its own file (`super::widgets::..`): refused (1485).
//!    - macro tokens: `a::b::c` is read as a syntax path; a metavariable after the head is kept as a segment
//!      (`ratatui::widgets::$w` is no item: refused); a metavariable head (`$k::..`, 734) or a
//!      repetition joined by `::` (`joined_repetition` 742) refuses; `use` and `extern` refuse.
//!    - `cfg_attr` and every other attribute: its arguments are macro tokens. Attribute names are not looked up:
//!      ratatui 0.30.2 exports no attribute macro, and ratatui-macros is a dependency the crate rule refuses.
//! 7. Border selectors: `Borders`, `bordered` and `merge_borders` (`ident` 844); `border_type` and
//!    `border_set` (`border_arg` 865, `path` 900, `visit_expr_call` 1198,
//!    `visit_expr_method_call` 1217, `tokens` 1003); `BorderType` and its variants
//!    (`direct_variant` 646, `settle` 1610, `lookup` 1656); the named
//!    sets after `border` (`settle` 1624, `lookup` 1663).
//!    - matched by the name wherever it is written, a syntax identifier or a macro token, whatever path leads to
//!      it: a plain path, a `use`, a glob of a local module, a block-scoped use, `super::`/`crate::`/`self::`, an
//!      include! file and macro tokens all keep the name.
//!    - an alias of a selecting name (`BorderType`, `Borders`, `border`, `symbols`, `widgets`) or a glob of one:
//!      refused; a re-export of one: refused as a re-export of ratatui.
//!    - a `border_type` whose argument is not a `BorderType::Variant` path, a `BorderType` of any other origin
//!      and `BorderType::$v`: every BorderType set; a `border_set` whose argument is not a named set: every named
//!      set; `border::$v` is no named set: refused; `merge_borders`: refused.
//!
//! Limits: a glyph made at run time (`char::from_u32`, code point arithmetic, `env!` values, a `border::Set` built from
//! run-time strings) or by a macro from non-literal tokens is not a literal and is not seen. The scan over-approximates
//! what the TUI draws (CLI, log, prompt and protocol text is in it too): the width slice shows every entry safe or
//! justifies leaving one out in review.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

use proc_macro2::{Delimiter, Spacing, Span, TokenStream, TokenTree};
use ratatui::symbols::border;
use ratatui::widgets::BorderType;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, Expr, Lit, Meta, UseTree};
use unicode_segmentation::UnicodeSegmentation;

/// The product crates (CR-028 §4 rule 6's production UI constants may come from any of them); the scan walks every
/// workspace member, and these must be among them.
const PRODUCT_CRATES: &[&str] = &[
    "crates/hoh-core",
    "crates/hoh-agents",
    "crates/hoh-client",
    "crates/hoh-app",
];
const INVENTORY: &str = "tests/fixtures/terminal-width/ui-glyphs.json";
const ME: &str = "crates/hoh-client/tests/ui_glyph_inventory.rs";
/// The ratatui modules glyph sets live in: a path reaching one must start at `ratatui` (directly or through one
/// `use ratatui::..` of the same file), never through another module's import, a glob or a re-export.
const RATATUI_MODULES: &[&str] = &["widgets", "symbols", "border", "prelude"];
/// The names that select border sets or lead to them: none of them may be renamed with `as` or glob-imported.
const SELECTORS: &[&str] = &[
    "ratatui",
    "widgets",
    "symbols",
    "border",
    "prelude",
    "BorderType",
    "Borders",
];
/// The strict and reserved keywords of edition 2024 (The Rust Reference, chapter "Keywords": strict keywords, and
/// reserved keywords with `gen` reserved from edition 2024). A raw identifier of one is an identifier and never that
/// keyword, so no comparison of the scan can mistake it; any other raw identifier refuses the scan. Checked against
/// rustc 1.99.1 (`--edition 2024`): each is refused as a plain identifier and accepted raw (`crate`, `self`, `Self`
/// and `super` cannot be raw), while `union`, `raw`, `safe`, `macro_rules`, `auto` and `default` are identifiers.
const KEYWORDS: [&str; 52] = [
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return",
    "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where",
    "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final", "macro",
    "override", "priv", "typeof", "unsized", "virtual", "yield", "try", "gen",
];

// ---------------------------------------------------------------------------------------------------------------
// What ratatui draws by itself

/// What a ratatui item draws without the code handing it the text.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Draws {
    /// No glyph of its own: it lays out, styles or writes the cells and text the code gives it.
    Nothing,
    /// The default `BorderType`'s set, for a bordered block.
    DefaultBorder,
    /// A `BorderType`: what the border-set rules select (the variant a `use` names after it is that variant's set).
    BorderType,
    /// The module of the named border sets: the set named after it.
    NamedSets,
}

/// The ratatui items the product may use, by their path under `ratatui` (a path going on into one, as
/// `Block::bordered` or `Constraint::Length`, is that item), with what each draws by default and the files of the
/// locked ratatui 0.30.2 sources that show it. An item missing here refuses the scan: read its source and add it.
/// `the_ratatui_table_cites_the_locked_sources` checks that each file is in the locked package and that the files of
/// an item drawing nothing hold no non-ASCII production literal.
const RATATUI: &[(&[&str], Draws, &[&str])] = &[
    (
        &["Frame"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/terminal/frame.rs"],
    ),
    (
        &["Terminal"],
        Draws::Nothing,
        &[
            "ratatui-core-0.1.2/src/terminal.rs",
            "ratatui-core-0.1.2/src/terminal/render.rs",
            "ratatui-core-0.1.2/src/terminal/buffers.rs",
            "ratatui-core-0.1.2/src/terminal/cursor.rs",
        ],
    ),
    (
        &["backend", "CrosstermBackend"],
        Draws::Nothing,
        &["ratatui-crossterm-0.1.2/src/lib.rs"],
    ),
    (
        &["buffer", "Buffer"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/buffer/buffer.rs"],
    ),
    (
        &["buffer", "CellWidth"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/buffer/cell_width.rs"],
    ),
    // The crossterm crate ratatui re-exports: it writes what it is given.
    (
        &["crossterm"],
        Draws::Nothing,
        &["ratatui-crossterm-0.1.2/src/lib.rs"],
    ),
    (
        &["layout", "Constraint"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/layout/constraint.rs"],
    ),
    (
        &["layout", "Layout"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/layout/layout.rs"],
    ),
    (
        &["layout", "Rect"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/layout/rect.rs"],
    ),
    (
        &["style", "Modifier"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/style.rs"],
    ),
    (
        &["style", "Style"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/style.rs"],
    ),
    (
        &["text", "Line"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/text/line.rs"],
    ),
    (
        &["text", "Span"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/text/span.rs"],
    ),
    // A block draws its border set when bordered: the border-set rules select it. Its other drawing options need
    // items this table does not hold: `merge_borders` (refused by name) and a `Shadow` other than the default overlay,
    // which only restyles cells (ratatui-widgets-0.3.2/src/block/shadow.rs).
    (
        &["widgets", "Block"],
        Draws::Nothing,
        &["ratatui-widgets-0.3.2/src/block.rs"],
    ),
    (
        &["widgets", "BorderType"],
        Draws::BorderType,
        &["ratatui-widgets-0.3.2/src/borders.rs"],
    ),
    (
        &["widgets", "Borders"],
        Draws::DefaultBorder,
        &["ratatui-widgets-0.3.2/src/borders.rs"],
    ),
    (
        &["widgets", "Clear"],
        Draws::Nothing,
        &["ratatui-widgets-0.3.2/src/clear.rs"],
    ),
    (
        &["widgets", "Paragraph"],
        Draws::Nothing,
        &[
            "ratatui-widgets-0.3.2/src/paragraph.rs",
            "ratatui-widgets-0.3.2/src/reflow.rs",
        ],
    ),
    (
        &["widgets", "Wrap"],
        Draws::Nothing,
        &["ratatui-widgets-0.3.2/src/paragraph.rs"],
    ),
    (
        &["widgets", "Widget"],
        Draws::Nothing,
        &["ratatui-core-0.1.2/src/widgets/widget.rs"],
    ),
    (
        &["symbols", "border"],
        Draws::NamedSets,
        &["ratatui-core-0.1.2/src/symbols/border.rs"],
    ),
    // The `border!` macro: it builds `Borders`.
    (
        &["border"],
        Draws::DefaultBorder,
        &["ratatui-widgets-0.3.2/src/borders.rs"],
    ),
];

/// The non-ASCII literals a cited file of an item drawing nothing holds without drawing them, and why.
const NOT_DRAWN: &[(&str, &[&str], &str)] = &[(
    "ratatui-core-0.1.2/src/buffer/cell_width.rs",
    &["\u{FF9E}", "\u{FF9F}"],
    "the halfwidth sound marks cell_width compares a measured string's chars with; it writes no cell",
)];

/// The named sets of `symbols::border` (its `pub const NAME: Set`s; its single symbols are refused);
/// `the_ratatui_table_cites_the_locked_sources` checks the list against the locked source.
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

/// Every `BorderType`. The match has no wildcard: a variant a newer ratatui adds fails to compile here.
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

// ---------------------------------------------------------------------------------------------------------------
// Test-only code

/// Whether one of the attributes is a test-only `cfg`, or why one cannot be read.
fn test_only(attrs: &[Attribute]) -> Result<bool, (Span, String)> {
    for a in attrs {
        if is_test_cfg(a).map_err(|why| (a.pound_token.spans[0], why))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the attribute is a `cfg` whose predicate holds only under `test`.
fn is_test_cfg(attr: &Attribute) -> Result<bool, String> {
    if !attr.path().is_ident("cfg") {
        return Ok(false);
    }
    let Meta::List(list) = &attr.meta else {
        return Err("an unreadable #[cfg]".to_owned());
    };
    let predicate = list
        .parse_args::<Meta>()
        .map_err(|e| format!("an unreadable #[cfg]: {e}"))?;
    implies_test(&predicate)
}

/// `test`, or `all(..)` holding a predicate that implies it; any other predicate is production.
fn implies_test(predicate: &Meta) -> Result<bool, String> {
    match predicate {
        Meta::Path(p) => Ok(p.is_ident("test")),
        Meta::List(list) if list.path.is_ident("all") => {
            let args = list
                .parse_args_with(Punctuated::<Meta, syn::Token![,]>::parse_terminated)
                .map_err(|e| format!("an unreadable #[cfg]: {e}"))?;
            let each = args
                .iter()
                .map(implies_test)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(each.contains(&true))
        }
        Meta::List(_) | Meta::NameValue(_) => Ok(false),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// One file

/// DC-M4T07S0c rules 1 and 2 over the tokens of a whole file, test code and macro bodies included: a raw identifier
/// that is not a keyword refuses the scan, so no name the scan compares is raw, and so does a `path` attribute.
fn closed(text: &str, name: &str) -> Result<(), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let tokens = TokenStream::from_str(text)
        .map_err(|e| format!("{name}:{}: does not parse: {e}", e.span().start().line))?;
    closed_tokens(tokens, name)
}

fn closed_tokens(stream: TokenStream, name: &str) -> Result<(), String> {
    let t: Vec<TokenTree> = stream.into_iter().collect();
    for (i, tree) in t.iter().enumerate() {
        match tree {
            TokenTree::Ident(id) => {
                let text = id.to_string();
                if let Some(word) = text.strip_prefix("r#")
                    && !KEYWORDS.contains(&word)
                {
                    return Err(format!(
                        "{name}:{}: the raw identifier {text} is refused: the scan compares names as written",
                        id.span().start().line
                    ));
                }
            }
            TokenTree::Group(g) => {
                // An attribute, outer or inner: a bracket group after `#` or `#!` (a doc comment is one too).
                let attribute = g.delimiter() == Delimiter::Bracket
                    && ((i >= 1 && punct(&t, i - 1, '#'))
                        || (i >= 2 && punct(&t, i - 1, '!') && punct(&t, i - 2, '#')));
                if attribute {
                    path_attribute(&g.stream())
                        .map_err(|why| format!("{name}:{}: {why}", g.span_open().start().line))?;
                }
                closed_tokens(g.stream(), name)?;
            }
            TokenTree::Punct(_) | TokenTree::Literal(_) => {}
        }
    }
    Ok(())
}

/// DC-M4T07S0c rule 2: an attribute read as syn `Meta` whose name is `path`, as an attribute or as an element of a
/// `cfg_attr` (or `unsafe(..)`) list at any depth, refuses the scan. Tokens that are no `Meta` occur in macro bodies
/// only (`#[$m]`, `#[doc = $d]`: syn reads every other attribute as one), where a module file is refused
/// (`macro_closure`); such an attribute named `path` or `cfg_attr` is refused all the same.
fn path_attribute(stream: &TokenStream) -> Result<(), String> {
    if let Ok(meta) = syn::parse2::<Meta>(stream.clone()) {
        return path_meta(&meta);
    }
    let named = |input: syn::parse::ParseStream| {
        let path = syn::Path::parse_mod_style(input)?;
        input.parse::<TokenStream>()?;
        Ok(path)
    };
    match syn::parse::Parser::parse2(named, stream.clone()) {
        Ok(path) if matches!(last_name(&path).as_str(), "path" | "cfg_attr") => {
            Err(format!("an attribute the scan cannot read: #[{stream}]"))
        }
        _ => Ok(()),
    }
}

fn last_name(path: &syn::Path) -> String {
    path.segments
        .last()
        .map(|s| s.ident.to_string())
        .unwrap_or_default()
}

fn path_meta(meta: &Meta) -> Result<(), String> {
    let name = last_name(meta.path());
    match name.as_str() {
        "path" => Err("#[path] is refused".to_owned()),
        "cfg_attr" | "unsafe" => {
            let Meta::List(list) = meta else {
                return Err(format!("an unreadable #[{name}]"));
            };
            let elements = list
                .parse_args_with(Punctuated::<Meta, syn::Token![,]>::parse_terminated)
                .map_err(|e| format!("an unreadable #[{name}]: {e}"))?;
            // A cfg_attr's first element is its predicate, not an attribute.
            for m in elements.iter().skip(usize::from(name == "cfg_attr")) {
                path_meta(m)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// A `mod name;` declaration: the inline modules around it, whether it is test-only, and where it is.
struct ModDecl {
    inline: Vec<String>,
    name: String,
    test_only: bool,
    place: String,
}

/// A `use` leaf or an `extern crate`: the path it names, the name it binds, whether that is a rename (`as`, not
/// `as _`), a re-export (`pub`, `pub(..)`) or a glob, and where it is.
struct UseLeaf {
    path: Vec<String>,
    bound: String,
    renamed: bool,
    public: bool,
    glob: bool,
    place: String,
}

/// What the production code of one file holds.
#[derive(Default)]
struct Found {
    /// Non-ASCII literal text and where it is.
    literals: Vec<(String, String)>,
    /// `include_str!`/`include_bytes!`, the file and where.
    includes: Vec<(&'static str, PathBuf, String)>,
    /// The Rust files an `include!` brought in.
    reached: Vec<PathBuf>,
    modules: Vec<ModDecl>,
    uses: Vec<UseLeaf>,
    /// Every path outside `use` items, of the syntax tree and of macro tokens, as written.
    paths: Vec<(Vec<String>, String)>,
    /// The last argument of each `border_set` when it is a path (none: another expression, or not called).
    border_set_args: Vec<Option<Vec<String>>>,
    /// What `Borders`, `bordered` and `border_type` select.
    selected: Vec<Selection>,
}

/// A path's segments as written, without a leading `::`.
fn segments(path: &syn::Path) -> Vec<String> {
    path.segments.iter().map(|s| s.ident.to_string()).collect()
}

/// Whether the last two segments are `BorderType::Variant` of a variant ratatui has.
fn direct_variant(path: &[String]) -> bool {
    path.len() >= 2
        && path[path.len() - 2] == "BorderType"
        && BorderType::from_str(&path[path.len() - 1]).is_ok()
}

fn include_kind(name: &str) -> Option<&'static str> {
    match name {
        "include" => Some("include"),
        "include_str" => Some("include_str"),
        "include_bytes" => Some("include_bytes"),
        _ => None,
    }
}

fn punct(t: &[TokenTree], i: usize, c: char) -> bool {
    matches!(t.get(i), Some(TokenTree::Punct(p)) if p.as_char() == c)
}

/// Whether `t[i..]` starts with `::`.
fn colons(t: &[TokenTree], i: usize) -> bool {
    matches!(t.get(i), Some(TokenTree::Punct(p)) if p.as_char() == ':' && p.spacing() == Spacing::Joint)
        && punct(t, i + 1, ':')
}

/// The path of macro tokens starting at the identifier `t[i]` (a `$name` segment kept as written), and its end.
fn token_path(t: &[TokenTree], i: usize) -> (Vec<String>, usize) {
    let mut segs = vec![t[i].to_string()];
    let mut k = i + 1;
    while colons(t, k) {
        match (t.get(k + 2), t.get(k + 3)) {
            (Some(TokenTree::Ident(id)), _) => {
                segs.push(id.to_string());
                k += 3;
            }
            (Some(TokenTree::Punct(p)), Some(TokenTree::Ident(id))) if p.as_char() == '$' => {
                segs.push(format!("${id}"));
                k += 4;
            }
            _ => break,
        }
    }
    (segs, k)
}

/// The last argument of a parenthesised macro-token group, when it is a plain path.
fn last_token_arg(group: &proc_macro2::Group) -> Option<Vec<String>> {
    let tokens: Vec<TokenTree> = group.stream().into_iter().collect();
    let args: Vec<&[TokenTree]> = tokens
        .split(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == ','))
        .filter(|a| !a.is_empty())
        .collect();
    let last = *args.last()?;
    let start = if colons(last, 0) { 2 } else { 0 };
    if !matches!(last.get(start), Some(TokenTree::Ident(_))) {
        return None;
    }
    let (path, end) = token_path(last, start);
    (end == last.len()).then_some(path)
}

/// DC-M4T07S0c rule 3 at the identifier `t[i]` of macro tokens: the names the scan resolves only where syn parses
/// them refuse it here. An import or a crate (`use`, `extern`): the alias, glob and include refusals read parsed
/// ones only. A module file (`mod` not followed by a name and a braced body): it is not followed. An include other
/// than `name!(one literal)`, handled before this. A path whose head is a metavariable (`$v::..`): it may name anything.
fn macro_closure(t: &[TokenTree], i: usize, name: &str, metavariable: bool) -> Result<(), String> {
    match name {
        "use" | "extern" => Err(format!(
            "`{name}` in a macro body or attribute: the scan resolves only the imports and crates syn parses"
        )),
        "mod" => {
            let at = i + 1 + usize::from(punct(t, i + 1, '$'));
            match (t.get(at), t.get(at + 1)) {
                (Some(TokenTree::Ident(_)), Some(TokenTree::Group(g)))
                    if g.delimiter() == Delimiter::Brace =>
                {
                    Ok(())
                }
                _ => Err(
                    "a module file declared in a macro body: the scan does not follow it"
                        .to_owned(),
                ),
            }
        }
        _ if include_kind(name).is_some() => Err(format!(
            "`{name}`: the include family only as `{name}!(\"file\")` in a macro body or attribute"
        )),
        _ if metavariable && colons(t, i + 1) => Err(format!(
            "a path whose head is a macro metavariable (${name}): the scan cannot tell what it names"
        )),
        _ => Ok(()),
    }
}

/// Whether the group `t[i]` is a macro repetition `$( .. )` that a `::` joins to a path: before it, at its start or
/// end, or after it (as its separator or after its operator).
fn joined_repetition(t: &[TokenTree], i: usize) -> bool {
    let Some(TokenTree::Group(g)) = t.get(i) else {
        return false;
    };
    if i == 0 || !punct(t, i - 1, '$') || g.delimiter() != Delimiter::Parenthesis {
        return false;
    }
    let inner: Vec<TokenTree> = g.stream().into_iter().collect();
    (i >= 3 && colons(t, i - 3))
        || colons(&inner, 0)
        || (inner.len() >= 2 && colons(&inner, inner.len() - 2))
        || colons(t, i + 1)
        || colons(t, i + 2)
}

/// The visitor of one file's production code.
struct Scanner<'w> {
    /// The directory paths are told relative to (the workspace root).
    root: &'w Path,
    /// The file being read; an `include!` switches it for the file it names.
    file: PathBuf,
    including: Vec<PathBuf>,
    inline: Vec<String>,
    blocks: usize,
    /// How many `macro_rules!` bodies the tokens being read are in.
    definitions: usize,
    /// Whether ratatui paths and border sets are read and the namespace closed (DC-M4T07S0c); the table check reads
    /// ratatui's own literals only.
    ratatui: bool,
    found: Found,
    error: Option<String>,
}

impl<'w> Scanner<'w> {
    fn new(root: &'w Path, file: PathBuf, ratatui: bool) -> Self {
        Scanner {
            root,
            file,
            including: Vec::new(),
            inline: Vec::new(),
            blocks: 0,
            definitions: 0,
            ratatui,
            found: Found::default(),
            error: None,
        }
    }

    fn place(&self, span: Span) -> String {
        format!("{}:{}", rel(self.root, &self.file), span.start().line)
    }

    fn fail(&mut self, span: Span, why: impl std::fmt::Display) {
        if self.error.is_none() {
            self.error = Some(format!("{}: {why}", self.place(span)));
        }
    }

    /// Whether a node with these attributes is skipped: it is test-only, or the scan already failed.
    fn skip(&mut self, attrs: &[Attribute]) -> bool {
        if self.error.is_some() {
            return true;
        }
        match test_only(attrs) {
            Ok(test) => test,
            Err((span, why)) => {
                self.fail(span, why);
                true
            }
        }
    }

    fn text(&mut self, text: String, span: Span) {
        if !text.is_ascii() {
            let place = self.place(span);
            self.found.literals.push((text, place));
        }
    }

    fn literal(&mut self, lit: &Lit) {
        let span = lit.span();
        match lit {
            Lit::Str(s) => self.text(s.value(), span),
            Lit::ByteStr(b) => match String::from_utf8(b.value()) {
                Ok(text) => self.text(text, span),
                Err(_) => self.fail(span, "a byte literal that is not UTF-8"),
            },
            Lit::CStr(c) => match c.value().into_string() {
                Ok(text) => self.text(text, span),
                Err(_) => self.fail(span, "a C string literal that is not UTF-8"),
            },
            Lit::Byte(b) => {
                if !b.value().is_ascii() {
                    self.fail(span, "a byte literal that is not UTF-8");
                }
            }
            Lit::Char(c) => self.text(c.value().to_string(), span),
            Lit::Int(_) | Lit::Float(_) | Lit::Bool(_) => {}
            _ => self.fail(span, "a literal the scan cannot read"),
        }
    }

    fn ident(&mut self, name: &str, span: Span) {
        if !self.ratatui {
            return;
        }
        match name {
            "Borders" | "bordered" => {
                self.found
                    .selected
                    .push(Selection::Type(BorderType::default()));
            }
            "merge_borders" => {
                self.fail(
                    span,
                    "merged borders draw junction glyphs; extend the inventory",
                );
            }
            _ => {}
        }
    }

    /// A `border_type` or `border_set` with its last argument as a path, if it is one (none: not called).
    fn border_arg(&mut self, name: &str, arg: Option<Vec<String>>) {
        if !self.ratatui {
            return;
        }
        if name == "border_type" {
            if !arg.as_deref().is_some_and(direct_variant) {
                self.found.selected.push(Selection::EveryType);
            }
        } else {
            self.found.border_set_args.push(arg);
        }
    }

    fn border_call(&mut self, name: &str, last: Option<&Expr>) {
        let arg = match last {
            Some(Expr::Path(p)) if p.qself.is_none() && p.attrs.is_empty() => {
                Some(segments(&p.path))
            }
            _ => None,
        };
        self.border_arg(name, arg);
    }

    fn path(&mut self, p: &syn::Path, called: bool) {
        if self.error.is_some() {
            return;
        }
        let segs = segments(p);
        let span = p
            .segments
            .first()
            .map_or_else(Span::call_site, |s| s.ident.span());
        if self.ratatui {
            if !called
                && let Some(last) = segs.last()
                && (last == "border_type" || last == "border_set")
            {
                let last = last.clone();
                self.border_arg(&last, None);
            }
            let place = self.place(span);
            self.found.paths.push((segs, place));
        }
        visit::visit_path(self, p);
    }

    fn include(&mut self, kind: &'static str, tokens: &TokenStream, span: Span) {
        let Ok(lit) = syn::parse2::<syn::LitStr>(tokens.clone()) else {
            return self.fail(span, format!("{kind}! of something other than one literal"));
        };
        let target = normal(&parent(&self.file).join(lit.value()));
        if !target.starts_with(self.root) {
            return self.fail(span, format!("{kind}! of a file outside the workspace"));
        }
        if kind != "include" {
            let place = self.place(span);
            self.found.includes.push((kind, target, place));
            return;
        }
        if target == self.file || self.including.contains(&target) {
            return self.fail(span, "include! of a file that includes it");
        }
        let Ok(text) = std::fs::read_to_string(&target) else {
            return self.fail(span, "include! of a missing or non-UTF-8 file");
        };
        if let Err(e) = closed(&text, &rel(self.root, &target)) {
            self.error = Some(e);
            return;
        }
        self.found.reached.push(target.clone());
        let outer = std::mem::replace(&mut self.file, target);
        self.including.push(outer.clone());
        match syn::parse_file(&text) {
            Ok(file) => self.visit_file(&file),
            Err(items) => match syn::parse_str::<Expr>(&text) {
                Ok(expr) => self.visit_expr(&expr),
                Err(_) => self.fail(items.span(), format!("does not parse: {items}")),
            },
        }
        self.including.pop();
        self.file = outer;
    }

    /// Macro tokens (a macro body or invocation, a non-doc attribute's arguments, syntax syn keeps verbatim): their
    /// literals, paths, identifiers and includes, unclassified. In the product the namespace is closed first
    /// (DC-M4T07S0c rule 3, `macro_closure`, `joined_repetition`), and the paths are resolved by `settle`.
    fn tokens(&mut self, stream: &TokenStream) {
        let t: Vec<TokenTree> = stream.clone().into_iter().collect();
        let mut defining = false;
        let mut i = 0;
        while i < t.len() && self.error.is_none() {
            match &t[i] {
                TokenTree::Group(g) => {
                    if self.ratatui && joined_repetition(&t, i) {
                        return self.fail(
                            g.span_open(),
                            "a path joined by a macro repetition: the scan cannot tell what it names",
                        );
                    }
                    self.tokens(&g.stream());
                }
                TokenTree::Literal(l) => self.literal(&Lit::new(l.clone())),
                TokenTree::Punct(_) => {}
                TokenTree::Ident(id) => {
                    let name = id.to_string();
                    let span = id.span();
                    // `$name` is a metavariable; `$crate` is the crate defining the macro, a path head.
                    let metavariable = i >= 1 && punct(&t, i - 1, '$') && name != "crate";
                    // A `macro_rules!` in macro tokens: what follows is a definition.
                    if name == "macro_rules" && punct(&t, i + 1, '!') && !defining {
                        defining = true;
                        self.definitions += 1;
                    }
                    if let Some(kind) = include_kind(&name)
                        && !metavariable
                        && punct(&t, i + 1, '!')
                        && let Some(TokenTree::Group(g)) = t.get(i + 2)
                    {
                        if self.ratatui && self.definitions > 0 {
                            return self.fail(span, format!("{kind}! in a macro_rules! body: rustc reads the file from where the macro is invoked"));
                        }
                        self.include(kind, &g.stream(), span);
                        i += 3;
                        continue;
                    }
                    if self.ratatui
                        && let Err(why) = macro_closure(&t, i, &name, metavariable)
                    {
                        return self.fail(span, why);
                    }
                    self.ident(&name, span);
                    // A path starts at an identifier no `name::` or `>::` leads to; a metavariable is no name.
                    let continued = i >= 3
                        && colons(&t, i - 2)
                        && (matches!(t[i - 3], TokenTree::Ident(_)) || punct(&t, i - 3, '>'));
                    if self.ratatui && !continued && !metavariable {
                        let (path, end) = token_path(&t, i);
                        if let Some(last) = path.last()
                            && (last == "border_type" || last == "border_set")
                        {
                            let arg = match t.get(end) {
                                Some(TokenTree::Group(g))
                                    if g.delimiter() == Delimiter::Parenthesis =>
                                {
                                    last_token_arg(g)
                                }
                                _ => None,
                            };
                            let last = last.clone();
                            self.border_arg(&last, arg);
                        }
                        let place = self.place(span);
                        self.found.paths.push((path, place));
                    }
                }
            }
            i += 1;
        }
        if defining {
            self.definitions -= 1;
        }
    }

    fn use_tree(&mut self, tree: &UseTree, mut prefix: Vec<String>, public: bool) {
        match tree {
            UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.use_tree(&p.tree, prefix, public);
            }
            UseTree::Name(n) => self.use_leaf(prefix, &n.ident, None, public),
            UseTree::Rename(r) => self.use_leaf(prefix, &r.ident, Some(&r.rename), public),
            UseTree::Glob(g) => {
                prefix.push("*".to_owned());
                let place = self.place(g.star_token.spans[0]);
                self.found.uses.push(UseLeaf {
                    path: prefix,
                    bound: "*".to_owned(),
                    renamed: false,
                    public,
                    glob: true,
                    place,
                });
            }
            UseTree::Group(g) => {
                for item in &g.items {
                    self.use_tree(item, prefix.clone(), public);
                }
            }
        }
    }

    fn use_leaf(
        &mut self,
        mut path: Vec<String>,
        ident: &proc_macro2::Ident,
        rename: Option<&proc_macro2::Ident>,
        public: bool,
    ) {
        let name = ident.to_string();
        // `self` binds the module the tree is in, under its own name.
        let mut bound = if name == "self" {
            path.last().cloned().unwrap_or_default()
        } else {
            name.clone()
        };
        if name != "self" {
            path.push(name);
        }
        if let Some(r) = rename {
            bound = r.to_string();
        }
        let place = self.place(ident.span());
        self.found.uses.push(UseLeaf {
            path,
            bound,
            renamed: rename.is_some_and(|r| r != "_"),
            public,
            glob: false,
            place,
        });
    }
}

/// The node types that carry attributes and are classified by them: a test-only one is skipped whole.
macro_rules! classified {
    ($($visit:ident: $node:ty),* $(,)?) => {
        $(
            fn $visit(&mut self, node: &'ast $node) {
                if !self.skip(&node.attrs) {
                    visit::$visit(self, node);
                }
            }
        )*
    };
}

impl<'ast> Visit<'ast> for Scanner<'_> {
    classified! {
        visit_arm: syn::Arm,
        visit_bare_fn_arg: syn::BareFnArg,
        visit_bare_variadic: syn::BareVariadic,
        visit_const_param: syn::ConstParam,
        visit_expr_array: syn::ExprArray,
        visit_expr_assign: syn::ExprAssign,
        visit_expr_async: syn::ExprAsync,
        visit_expr_await: syn::ExprAwait,
        visit_expr_binary: syn::ExprBinary,
        visit_expr_block: syn::ExprBlock,
        visit_expr_break: syn::ExprBreak,
        visit_expr_cast: syn::ExprCast,
        visit_expr_closure: syn::ExprClosure,
        visit_expr_const: syn::ExprConst,
        visit_expr_continue: syn::ExprContinue,
        visit_expr_field: syn::ExprField,
        visit_expr_for_loop: syn::ExprForLoop,
        visit_expr_group: syn::ExprGroup,
        visit_expr_if: syn::ExprIf,
        visit_expr_index: syn::ExprIndex,
        visit_expr_infer: syn::ExprInfer,
        visit_expr_let: syn::ExprLet,
        visit_expr_lit: syn::ExprLit,
        visit_expr_loop: syn::ExprLoop,
        visit_expr_macro: syn::ExprMacro,
        visit_expr_match: syn::ExprMatch,
        visit_expr_paren: syn::ExprParen,
        visit_expr_path: syn::ExprPath,
        visit_expr_range: syn::ExprRange,
        visit_expr_raw_addr: syn::ExprRawAddr,
        visit_expr_reference: syn::ExprReference,
        visit_expr_repeat: syn::ExprRepeat,
        visit_expr_return: syn::ExprReturn,
        visit_expr_struct: syn::ExprStruct,
        visit_expr_try: syn::ExprTry,
        visit_expr_try_block: syn::ExprTryBlock,
        visit_expr_tuple: syn::ExprTuple,
        visit_expr_unary: syn::ExprUnary,
        visit_expr_unsafe: syn::ExprUnsafe,
        visit_expr_while: syn::ExprWhile,
        visit_expr_yield: syn::ExprYield,
        visit_field: syn::Field,
        visit_field_pat: syn::FieldPat,
        visit_field_value: syn::FieldValue,
        visit_foreign_item_fn: syn::ForeignItemFn,
        visit_foreign_item_macro: syn::ForeignItemMacro,
        visit_foreign_item_static: syn::ForeignItemStatic,
        visit_foreign_item_type: syn::ForeignItemType,
        visit_impl_item_const: syn::ImplItemConst,
        visit_impl_item_fn: syn::ImplItemFn,
        visit_impl_item_macro: syn::ImplItemMacro,
        visit_impl_item_type: syn::ImplItemType,
        visit_item_const: syn::ItemConst,
        visit_item_enum: syn::ItemEnum,
        visit_item_fn: syn::ItemFn,
        visit_item_foreign_mod: syn::ItemForeignMod,
        visit_item_impl: syn::ItemImpl,
        visit_item_static: syn::ItemStatic,
        visit_item_struct: syn::ItemStruct,
        visit_item_trait: syn::ItemTrait,
        visit_item_trait_alias: syn::ItemTraitAlias,
        visit_item_type: syn::ItemType,
        visit_item_union: syn::ItemUnion,
        visit_lifetime_param: syn::LifetimeParam,
        visit_local: syn::Local,
        visit_receiver: syn::Receiver,
        visit_stmt_macro: syn::StmtMacro,
        visit_trait_item_const: syn::TraitItemConst,
        visit_trait_item_fn: syn::TraitItemFn,
        visit_trait_item_macro: syn::TraitItemMacro,
        visit_trait_item_type: syn::TraitItemType,
        visit_type_param: syn::TypeParam,
        visit_variadic: syn::Variadic,
        visit_variant: syn::Variant,
    }

    /// A fn parameter's attributes are on its `PatType`; a closure parameter's pattern is not classified.
    fn visit_fn_arg(&mut self, node: &'ast syn::FnArg) {
        match node {
            syn::FnArg::Receiver(r) => self.visit_receiver(r),
            syn::FnArg::Typed(t) => {
                if !self.skip(&t.attrs) {
                    visit::visit_pat_type(self, t);
                }
            }
        }
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if self.skip(&node.attrs) {
            return;
        }
        if let Expr::Path(func) = &*node.func
            && func.qself.is_none()
            && let Some(last) = func.path.segments.last()
            && (last.ident == "border_type" || last.ident == "border_set")
        {
            for a in node.attrs.iter().chain(&func.attrs) {
                self.visit_attribute(a);
            }
            self.border_call(&last.ident.to_string(), node.args.last());
            self.path(&func.path, true);
            for arg in &node.args {
                self.visit_expr(arg);
            }
            return;
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if self.skip(&node.attrs) {
            return;
        }
        if node.method == "border_type" || node.method == "border_set" {
            self.border_call(&node.method.to_string(), node.args.last());
        }
        visit::visit_expr_method_call(self, node);
    }

    /// `macro_rules! name { .. }` (a name) is a definition: rustc resolves an include in its body from the file the
    /// macro is invoked in, which the scan does not know.
    fn visit_item_macro(&mut self, node: &'ast syn::ItemMacro) {
        if self.skip(&node.attrs) {
            return;
        }
        let definition = usize::from(node.ident.is_some());
        self.definitions += definition;
        visit::visit_item_macro(self, node);
        self.definitions -= definition;
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if self.error.is_some() {
            return;
        }
        let span = node.ident.span();
        if node.attrs.iter().any(|a| a.path().is_ident("path")) {
            return self.fail(span, "#[path] is refused");
        }
        let name = node.ident.to_string().trim_start_matches("r#").to_owned();
        match test_only(&node.attrs) {
            Err((s, why)) => return self.fail(s, why),
            Ok(true) => {
                let mut c = ModCollector {
                    root: self.root,
                    file: self.file.clone(),
                    inline: self.inline.clone(),
                    blocks: self.blocks,
                    mods: Vec::new(),
                    error: None,
                };
                c.module(node);
                match c.error {
                    Some(e) => self.error = Some(e),
                    None => self.found.modules.extend(c.mods),
                }
                return;
            }
            Ok(false) => {}
        }
        for a in &node.attrs {
            self.visit_attribute(a);
        }
        match &node.content {
            None if self.blocks > 0 => self.fail(span, "a module file declared inside a block"),
            None if !self.including.is_empty() => {
                self.fail(span, "a module file declared in an include!d file");
            }
            None => {
                let place = self.place(span);
                self.found.modules.push(ModDecl {
                    inline: self.inline.clone(),
                    name,
                    test_only: false,
                    place,
                });
            }
            Some((_, items)) => {
                self.inline.push(name);
                for item in items {
                    self.visit_item(item);
                }
                self.inline.pop();
            }
        }
    }

    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        if self.skip(&node.attrs) {
            return;
        }
        for a in &node.attrs {
            self.visit_attribute(a);
        }
        if self.ratatui {
            let public = !matches!(node.vis, syn::Visibility::Inherited);
            self.use_tree(&node.tree, Vec::new(), public);
        }
    }

    fn visit_item_extern_crate(&mut self, node: &'ast syn::ItemExternCrate) {
        if self.skip(&node.attrs) {
            return;
        }
        for a in &node.attrs {
            self.visit_attribute(a);
        }
        if self.ratatui {
            let name = node.ident.to_string();
            let rename = node.rename.as_ref().map(|(_, r)| r);
            let place = self.place(node.ident.span());
            self.found.uses.push(UseLeaf {
                path: vec![name.clone()],
                bound: rename.map_or(name, ToString::to_string),
                renamed: rename.is_some_and(|r| r != "_"),
                public: !matches!(node.vis, syn::Visibility::Inherited),
                glob: false,
                place,
            });
        }
    }

    fn visit_block(&mut self, node: &'ast syn::Block) {
        self.blocks += 1;
        visit::visit_block(self, node);
        self.blocks -= 1;
    }

    /// The completeness guard, and a non-doc attribute's arguments: an expression, or tokens closed like a macro's.
    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        if self.error.is_some() {
            return;
        }
        let span = attr.pound_token.spans[0];
        match is_test_cfg(attr) {
            Err(why) => return self.fail(span, why),
            Ok(true) => {
                return self.fail(
                    span,
                    "a #[cfg(test)] the scan does not classify: it is on a node of a kind the classification does not handle",
                );
            }
            Ok(false) => {}
        }
        if attr.path().is_ident("doc") {
            return;
        }
        if attr.path().is_ident("path") {
            return self.fail(span, "#[path] is refused");
        }
        match &attr.meta {
            Meta::Path(_) => {}
            Meta::List(list) => self.tokens(&list.tokens),
            Meta::NameValue(nv) => self.visit_expr(&nv.value),
        }
    }

    fn visit_lit(&mut self, node: &'ast Lit) {
        self.literal(node);
    }

    fn visit_lit_str(&mut self, node: &'ast syn::LitStr) {
        self.text(node.value(), node.span());
    }

    fn visit_ident(&mut self, node: &'ast proc_macro2::Ident) {
        self.ident(&node.to_string(), node.span());
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        self.path(node, false);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        if self.error.is_some() {
            return;
        }
        if let Some(last) = node.path.segments.last()
            && let Some(kind) = include_kind(&last.ident.to_string())
        {
            return self.include(kind, &node.tokens, last.ident.span());
        }
        visit::visit_macro(self, node);
    }

    fn visit_token_stream(&mut self, node: &'ast TokenStream) {
        self.tokens(node);
    }
}

/// The module files declared inside test-only code: every out-of-line `mod`, all test-only.
struct ModCollector<'w> {
    root: &'w Path,
    file: PathBuf,
    inline: Vec<String>,
    blocks: usize,
    mods: Vec<ModDecl>,
    error: Option<String>,
}

impl ModCollector<'_> {
    fn module(&mut self, node: &syn::ItemMod) {
        if self.error.is_some() {
            return;
        }
        let place = format!(
            "{}:{}",
            rel(self.root, &self.file),
            node.ident.span().start().line
        );
        if node.attrs.iter().any(|a| a.path().is_ident("path")) {
            self.error = Some(format!("{place}: #[path] is refused"));
            return;
        }
        let name = node.ident.to_string().trim_start_matches("r#").to_owned();
        match &node.content {
            None if self.blocks > 0 => {
                self.error = Some(format!("{place}: a module file declared inside a block"));
            }
            None => self.mods.push(ModDecl {
                inline: self.inline.clone(),
                name,
                test_only: true,
                place,
            }),
            Some((_, items)) => {
                self.inline.push(name);
                for item in items {
                    self.visit_item(item);
                }
                self.inline.pop();
            }
        }
    }
}

impl<'ast> Visit<'ast> for ModCollector<'_> {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        self.module(node);
    }

    fn visit_block(&mut self, node: &'ast syn::Block) {
        self.blocks += 1;
        visit::visit_block(self, node);
        self.blocks -= 1;
    }
}

/// The names production `use ratatui::..` leaves bind, over every file of every member, each with the ratatui paths
/// it stands for (DC-M4T07S0c rule 4).
type Imports = BTreeMap<String, BTreeSet<Vec<String>>>;

/// Where a path's names start: after its leading `crate`, `self` and `super` segments (`$crate` reads as `crate`; a
/// leading `::` is no segment).
fn canonical(path: &[String]) -> &[String] {
    let k = path
        .iter()
        .take_while(|s| matches!(s.as_str(), "crate" | "self" | "super"))
        .count();
    &path[k..]
}

/// The one import set: a renamed, glob or re-exported ratatui import refuses the scan in `settle`, so the names that
/// lead into ratatui are those its own leaves bind, wherever a path naming one is written, a macro body included. A
/// name of the set that is really another item only adds what the workspace already imports.
fn imports(found: &[Found]) -> Imports {
    let mut out = Imports::new();
    for u in found.iter().flat_map(|f| &f.uses) {
        let c = canonical(&u.path);
        if c.first().is_some_and(|s| s == "ratatui") && !u.glob {
            out.entry(u.bound.clone()).or_default().insert(c.to_vec());
        }
    }
    out
}

/// The border sets one file's production code selects, or the refusal of what the resolution cannot follow.
fn settle(found: &Found, imports: &Imports) -> Result<Vec<Selection>, String> {
    let rooted = |p: &[String]| p.first().is_some_and(|s| s == "ratatui");
    // A path through one of the ratatui modules that does not start at `ratatui`: another module's import, a glob or
    // a re-export brought the module in, which the one-level resolution below does not follow.
    let chain = |p: &[String]| {
        !rooted(canonical(p))
            && !matches!(
                p.first().map(String::as_str),
                Some("std" | "core" | "alloc")
            )
            && p.iter().any(|s| RATATUI_MODULES.contains(&s.as_str()))
    };
    // The names this file's own `use ratatui::..` leaves bind, each with the paths it stands for.
    let mut from_ratatui: BTreeMap<&str, Vec<&[String]>> = BTreeMap::new();
    for u in found
        .uses
        .iter()
        .filter(|u| rooted(canonical(&u.path)) && !u.glob)
    {
        from_ratatui
            .entry(u.bound.as_str())
            .or_default()
            .push(canonical(&u.path));
    }
    let expand = |p: &[String]| -> Vec<Vec<String>> {
        if rooted(p) {
            return vec![p.to_vec()];
        }
        from_ratatui
            .get(p[0].as_str())
            .into_iter()
            .flatten()
            .map(|full| full.iter().chain(p.iter().skip(1)).cloned().collect())
            .collect()
    };
    // The same through the one import set of the workspace, from where the path's names start.
    let through = |p: &[String]| -> Vec<Vec<String>> {
        let c = canonical(p);
        if rooted(c) {
            return vec![c.to_vec()];
        }
        c.first()
            .and_then(|head| imports.get(head))
            .into_iter()
            .flatten()
            .map(|full| full.iter().chain(&c[1..]).cloned().collect())
            .collect()
    };
    let mut out = found.selected.clone();
    for u in &found.uses {
        let place = &u.place;
        if u.path.last().is_some_and(|l| include_kind(l).is_some()) {
            return Err(format!("{place}: an imported include macro"));
        }
        let c = canonical(&u.path);
        if rooted(c) {
            if u.renamed {
                return Err(format!(
                    "{place}: a ratatui item renamed with `as`; import it under its own name"
                ));
            }
            if u.public {
                return Err(format!(
                    "{place}: a re-export of ratatui; import ratatui items where they are used"
                ));
            }
            if u.glob {
                return Err(format!("{place}: a glob or prelude import from ratatui"));
            }
            lookup(&c[1..], place, true, &mut out)?;
        } else {
            if u.bound == "ratatui" {
                return Err(format!(
                    "{place}: binds the name ratatui to something other than the ratatui crate"
                ));
            }
            if from_ratatui.contains_key(u.path[0].as_str()) {
                return Err(format!(
                    "{place}: an alias chain of a ratatui import; write the path from ratatui::"
                ));
            }
            // A `use` of a name a ratatui import of the workspace binds (`use super::Line;`): only under that name.
            if c.first().is_some_and(|head| imports.contains_key(head)) {
                if c.len() > 1 || u.glob {
                    return Err(format!(
                        "{place}: an alias chain of a ratatui import; write the path from ratatui::"
                    ));
                }
                if u.renamed {
                    return Err(format!(
                        "{place}: a ratatui item renamed with `as`; import it under its own name"
                    ));
                }
                if u.public {
                    return Err(format!(
                        "{place}: a re-export of ratatui; import ratatui items where they are used"
                    ));
                }
                for f in through(c) {
                    lookup(&f[1..], place, true, &mut out)?;
                }
            }
            let selector = u.path.iter().any(|p| SELECTORS.contains(&p.as_str()));
            if u.renamed && selector {
                return Err(format!(
                    "{place}: a ratatui name renamed with `as` hides the border set it selects"
                ));
            }
            if u.glob && selector {
                return Err(format!("{place}: a glob or prelude import from ratatui"));
            }
            if chain(&u.path) {
                return Err(format!(
                    "{place}: a ratatui module reached through an alias chain; write the path from ratatui::"
                ));
            }
        }
    }
    for (path, place) in &found.paths {
        let full = expand(path);
        if full.is_empty() && chain(path) {
            return Err(format!(
                "{place}: a ratatui module reached through an alias chain; write the path from ratatui::"
            ));
        }
        for f in full.iter().chain(&through(path)) {
            lookup(&f[1..], place, false, &mut out)?;
        }
        // A BorderType by its name, wherever the name came from (a glob of a local module, `super::`).
        for k in (0..path.len()).filter(|&k| path[k] == "BorderType") {
            match path.get(k + 1).map(|v| (v, BorderType::from_str(v))) {
                Some((_, Ok(b))) => out.push(Selection::Type(b)),
                Some((v, Err(_))) if v.starts_with(|c: char| c.is_ascii_uppercase()) => {
                    return Err(format!("{place}: unknown BorderType::{v}"));
                }
                _ => out.push(Selection::EveryType),
            }
        }
    }
    for arg in &found.border_set_args {
        let named = arg.as_ref().is_some_and(|a| {
            expand(a).iter().chain(&through(a)).any(|f| {
                matches!(f.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),
                    ["ratatui", "symbols", "border", name] if named_set(name).is_some())
            })
        });
        if !named {
            out.push(Selection::EveryNamed);
        }
    }
    Ok(out)
}

/// What the ratatui item at `rest` (its path under `ratatui`) draws, from `RATATUI`.
fn lookup(
    rest: &[String],
    place: &str,
    in_use: bool,
    out: &mut Vec<Selection>,
) -> Result<(), String> {
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    let Some((key, draws, _)) = RATATUI.iter().find(|(key, ..)| rest.starts_with(key)) else {
        // A module on the way to an item of the table.
        if RATATUI.iter().any(|(key, ..)| key.starts_with(&rest)) {
            return Ok(());
        }
        return Err(format!(
            "{place}: ratatui::{} is not in the table of what ratatui draws by itself (RATATUI); read its source and add it",
            rest.join("::")
        ));
    };
    let next = rest.get(key.len()).copied();
    match draws {
        Draws::Nothing => {}
        Draws::DefaultBorder => out.push(Selection::Type(BorderType::default())),
        Draws::BorderType => {
            if in_use && let Some(v) = next {
                let b = BorderType::from_str(v)
                    .map_err(|_| format!("{place}: unknown BorderType::{v}"))?;
                out.push(Selection::Type(b));
            }
        }
        Draws::NamedSets => match next {
            None | Some("Set" | "self") => {}
            Some(name) => {
                named_set(name).ok_or_else(|| format!("{place}: unknown border::{name}"))?;
                out.push(Selection::Named(name.to_owned()));
            }
        },
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// The workspace

/// `path` with `.` and `..` resolved lexically.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn parent(path: &Path) -> PathBuf {
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// `path` relative to the workspace root, for messages and sources.
fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// A workspace member as `cargo metadata` gives it: its package name, its directory, the roots of its production
/// targets (lib, bin, proc-macro) and of its others (tests, benches, examples, the build script).
struct Member {
    name: String,
    dir: PathBuf,
    roots: Vec<PathBuf>,
    others: Vec<PathBuf>,
}

struct Workspace {
    root: PathBuf,
    members: Vec<Member>,
}

/// `cargo metadata` of the workspace at `root`, run with the cargo the test runs under.
fn cargo_metadata(root: &Path, no_deps: bool) -> Result<serde_json::Value, String> {
    let cargo =
        std::env::var_os("CARGO").ok_or("CARGO is not set: the inventory runs under cargo test")?;
    let mut command = Command::new(cargo);
    command
        .args(["metadata", "--format-version", "1", "--offline", "--locked"])
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"));
    if no_deps {
        command.arg("--no-deps");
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

/// The members of the workspace at `root` and their targets, as cargo has them.
fn workspace(root: &Path) -> Result<Workspace, String> {
    let meta = cargo_metadata(root, true)?;
    let shape = |what: &str| format!("cargo metadata: an unexpected shape ({what})");
    let ws_root = normal(Path::new(
        meta["workspace_root"]
            .as_str()
            .ok_or_else(|| shape("workspace_root"))?,
    ));
    let packages = meta["packages"]
        .as_array()
        .ok_or_else(|| shape("packages"))?;
    let ids = meta["workspace_members"]
        .as_array()
        .ok_or_else(|| shape("workspace_members"))?;
    if ids.is_empty() {
        return Err("cargo metadata: no workspace members".to_owned());
    }
    let mut members = Vec::new();
    // The normal and build dependencies of the members, by package name.
    let mut used: BTreeSet<String> = BTreeSet::new();
    for id in ids {
        let id = id.as_str().ok_or_else(|| shape("a member id"))?;
        let p = packages
            .iter()
            .find(|p| p["id"].as_str() == Some(id))
            .ok_or_else(|| shape("a member without its package"))?;
        let name = p["name"]
            .as_str()
            .ok_or_else(|| shape("a package name"))?
            .to_owned();
        let manifest = normal(Path::new(
            p["manifest_path"]
                .as_str()
                .ok_or_else(|| shape("a manifest path"))?,
        ));
        let dir = parent(&manifest);
        // The table is looked up from paths starting at `ratatui`: ratatui under another name, or one of its crates
        // (or a crate of ratatui widgets) depended on directly, would draw what no lookup sees.
        for d in p["dependencies"]
            .as_array()
            .ok_or_else(|| shape("dependencies"))?
        {
            let dep = d["name"]
                .as_str()
                .ok_or_else(|| shape("a dependency name"))?;
            if d["kind"].as_str() == Some("dev") {
                continue;
            }
            used.insert(dep.to_owned());
            if !dep.starts_with("ratatui") {
                continue;
            }
            if dep != "ratatui" {
                return Err(format!(
                    "{name}: depends on {dep}: the inventory reads ratatui through the ratatui crate only"
                ));
            }
            if let Some(alias) = d["rename"].as_str() {
                return Err(format!(
                    "{name}: depends on ratatui as {alias}: depend on it under its own name"
                ));
            }
        }
        let (mut roots, mut others) = (Vec::new(), Vec::new());
        for t in p["targets"].as_array().ok_or_else(|| shape("targets"))? {
            let src = normal(Path::new(
                t["src_path"]
                    .as_str()
                    .ok_or_else(|| shape("a target path"))?,
            ));
            let kinds = t["kind"]
                .as_array()
                .filter(|k| !k.is_empty())
                .ok_or_else(|| shape("a target kind"))?;
            let mut production = None;
            for k in kinds {
                let this = match k.as_str().ok_or_else(|| shape("a target kind"))? {
                    "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" | "bin" => {
                        true
                    }
                    "test" | "bench" | "example" | "custom-build" => false,
                    other => {
                        return Err(format!(
                            "cargo metadata: {name}: a target kind the inventory does not know: {other}"
                        ));
                    }
                };
                if production
                    .replace(this)
                    .is_some_and(|before| before != this)
                {
                    return Err(shape("a target of production and other kinds"));
                }
            }
            if production == Some(true) {
                if !src.starts_with(&dir) {
                    return Err(format!(
                        "{name}: the target root {} is outside its package {}",
                        src.display(),
                        dir.display()
                    ));
                }
                roots.push(src);
            } else {
                others.push(src);
            }
        }
        if roots.is_empty() {
            return Err(format!("{name}: no lib, bin or proc-macro target"));
        }
        members.push(Member {
            name,
            dir,
            roots,
            others,
        });
    }
    let names: BTreeSet<&str> = members.iter().map(|m| m.name.as_str()).collect();
    if used
        .iter()
        .any(|d| !names.contains(d.as_str()) && !d.starts_with("ratatui"))
    {
        ratatui_through_another_crate(root, &names)?;
    }
    Ok(Workspace {
        root: ws_root,
        members,
    })
}

/// A member's normal or build dependency that is neither a member nor ratatui itself but depends, at any depth, on a
/// `ratatui*` crate could hand ratatui's items to the member under its own name (`dep::Gauge`), which no lookup
/// reads: it refuses the scan. A member's own re-export of ratatui is refused where it is written (`settle`).
fn ratatui_through_another_crate(root: &Path, members: &BTreeSet<&str>) -> Result<(), String> {
    let meta = cargo_metadata(root, false)?;
    let shape = |what: &str| format!("cargo metadata: an unexpected shape ({what})");
    let mut names: BTreeMap<&str, &str> = BTreeMap::new();
    for p in meta["packages"]
        .as_array()
        .ok_or_else(|| shape("packages"))?
    {
        let id = p["id"].as_str().ok_or_else(|| shape("a package id"))?;
        let name = p["name"].as_str().ok_or_else(|| shape("a package name"))?;
        names.insert(id, name);
    }
    let mut deps: BTreeMap<&str, Vec<(&str, bool)>> = BTreeMap::new();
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
            let built = kinds.iter().any(|k| k["kind"].as_str() != Some("dev"));
            of.push((pkg, built));
        }
        deps.insert(id, of);
    }
    let name = |id: &str| {
        names
            .get(id)
            .copied()
            .ok_or_else(|| shape("a node without its package"))
    };
    for id in meta["workspace_members"]
        .as_array()
        .ok_or_else(|| shape("workspace_members"))?
    {
        let id = id.as_str().ok_or_else(|| shape("a member id"))?;
        let member = name(id)?;
        for &(pkg, built) in deps.get(id).into_iter().flatten() {
            let dep = name(pkg)?;
            if !built || members.contains(dep) || dep.starts_with("ratatui") {
                continue;
            }
            let mut seen = BTreeSet::from([pkg]);
            let mut todo = vec![pkg];
            while let Some(p) = todo.pop() {
                for &(next, _) in deps.get(p).into_iter().flatten() {
                    let reached = name(next)?;
                    if reached.starts_with("ratatui") {
                        return Err(format!(
                            "{member}: depends on {dep}, which depends on {reached}: the inventory reads ratatui through the ratatui crate only"
                        ));
                    }
                    if seen.insert(next) {
                        todo.push(next);
                    }
                }
            }
        }
    }
    Ok(())
}

/// The file a `mod name;` names, and the directory of its own modules.
fn module_file(dir: &Path, d: &ModDecl) -> Result<(PathBuf, PathBuf), String> {
    let base = d.inline.iter().fold(dir.to_path_buf(), |b, n| b.join(n));
    let flat = base.join(format!("{}.rs", d.name));
    let nested = base.join(&d.name).join("mod.rs");
    match (flat.is_file(), nested.is_file()) {
        (true, false) => Ok((flat, base.join(&d.name))),
        (false, true) => Ok((nested, base.join(&d.name))),
        _ => Err(format!(
            "{}: mod {}: not exactly one of {}.rs and {}/mod.rs",
            d.place, d.name, d.name, d.name
        )),
    }
}

/// Every `.rs` file under `dir`, not entering the directories in `skipped` or following links.
fn rust_files(dir: &Path, skipped: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() && !skipped.contains(&path) => todo.push(path),
                Ok(kind) if kind.is_file() && path.extension().is_some_and(|e| e == "rs") => {
                    out.push(path);
                }
                _ => {}
            }
        }
    }
    out
}

#[derive(Debug, Default, PartialEq)]
struct Inventory {
    /// Glyph -> its sources ("literal:<crate>", "include_str:<path>", "border:<set>").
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
}

/// Adds the production literals of one member, walking the module tree of each of its roots, and keeps what each
/// production file names for `settle`.
fn member_inventory(
    ws: &Workspace,
    m: &Member,
    inv: &mut Inventory,
    files: &mut Vec<Found>,
) -> Result<(), String> {
    let literal = format!("literal:{}", m.name);
    let mut reached: BTreeSet<PathBuf> = BTreeSet::new();
    for root in &m.roots {
        let mut seen = BTreeSet::new();
        let mut todo = VecDeque::from([(root.clone(), parent(root), false)]);
        while let Some((file, dir, test_only_unit)) = todo.pop_front() {
            let name = rel(&ws.root, &file);
            if !seen.insert(file.clone()) {
                return Err(format!("{name}: declared twice"));
            }
            reached.insert(file.clone());
            let text = std::fs::read_to_string(&file).map_err(|e| format!("{name}: {e}"))?;
            let ast = syn::parse_file(&text)
                .map_err(|e| format!("{name}:{}: does not parse: {e}", e.span().start().line))?;
            closed(&text, &name)?;
            let whole_file = test_only(&ast.attrs)
                .map_err(|(span, why)| format!("{name}:{}: {why}", span.start().line))?;
            let modules = if test_only_unit || whole_file {
                let mut c = ModCollector {
                    root: &ws.root,
                    file: file.clone(),
                    inline: Vec::new(),
                    blocks: 0,
                    mods: Vec::new(),
                    error: None,
                };
                c.visit_file(&ast);
                if let Some(e) = c.error {
                    return Err(e);
                }
                c.mods
            } else {
                let mut s = Scanner::new(&ws.root, file.clone(), true);
                s.visit_file(&ast);
                if let Some(e) = s.error {
                    return Err(e);
                }
                let mut found = s.found;
                for (text, place) in &found.literals {
                    inv.add(text, &literal, place);
                }
                for (kind, target, place) in &found.includes {
                    let body = std::fs::read_to_string(target)
                        .map_err(|_| format!("{place}: {kind}! of a missing or non-UTF-8 file"))?;
                    inv.add(&body, &format!("{kind}:{}", rel(&ws.root, target)), place);
                    reached.insert(target.clone());
                }
                reached.extend(found.reached.iter().cloned());
                let modules = std::mem::take(&mut found.modules);
                files.push(found);
                modules
            };
            for d in &modules {
                let (f, sub) = module_file(&dir, d)?;
                todo.push_back((f, sub, test_only_unit || whole_file || d.test_only));
            }
        }
    }
    // The source trees: the directory of each production root. A directory inside one that holds another target's
    // root (tests/ beside a root at the package's top) is that target's.
    let trees: BTreeSet<PathBuf> = m.roots.iter().map(|r| parent(r)).collect();
    let skipped: Vec<PathBuf> = m
        .others
        .iter()
        .map(|o| parent(o))
        .filter(|d| trees.iter().any(|t| d != t && d.starts_with(t)))
        .collect();
    let orphans: BTreeSet<String> = trees
        .iter()
        .flat_map(|t| rust_files(t, &skipped))
        .filter(|f| !reached.contains(f) && !m.others.contains(f))
        .map(|f| rel(&ws.root, &f))
        .collect();
    if !orphans.is_empty() {
        return Err(format!(
            "source files outside the module tree: {}",
            orphans.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}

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

/// The inventory of every member of the workspace at `root`: the product crates. What a file names is settled once
/// every file is read, through the import set of the whole workspace.
fn workspace_inventory(root: &Path) -> Result<Inventory, String> {
    let ws = workspace(root)?;
    let mut inv = Inventory::default();
    let mut files = Vec::new();
    for m in &ws.members {
        member_inventory(&ws, m, &mut inv, &mut files)?;
    }
    let imports = imports(&files);
    let mut selected = Vec::new();
    for found in &files {
        selected.extend(settle(found, &imports)?);
    }
    add_border_sets(&mut inv, &selected);
    Ok(inv)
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

const DESCRIPTION: &str = "Every non-ASCII glyph of the production string and char literals of the product crates \
    (every workspace member: hoh-core, hoh-agents, hoh-client, hoh-app), the files they include_str! or include_bytes!, and \
    the ratatui border sets the code selects (CR-028 §4 rules 4 and 6); an over-approximation of what the TUI draws. \
    Generated by the test named in generated_by, never hand-picked; sources name the crate of a literal, the included \
    file or the border set; clusters of whitespace or controls only are listed apart as not_glyphs. The width slice \
    checks each glyph against the measured tables.";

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

fn repository() -> PathBuf {
    normal(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

#[test]
fn the_ui_glyph_inventory_is_every_non_ascii_glyph_of_the_production_code_and_its_border_sets() {
    let root = repository();
    let ws = workspace(&root).unwrap();
    let members: Vec<String> = ws.members.iter().map(|m| rel(&ws.root, &m.dir)).collect();
    for krate in PRODUCT_CRATES {
        assert!(
            members.contains(&(*krate).to_owned()),
            "{krate}: {members:?}"
        );
    }
    let inv = workspace_inventory(&root).unwrap();
    // The plain border set the dialogs draw (`Borders::ALL`) is in it.
    for g in ["┌", "┐", "└", "┘", "─", "│"] {
        assert!(inv.glyphs[g].contains("border:Plain"), "{g}");
    }
    let committed = std::fs::read_to_string(root.join(INVENTORY)).unwrap_or_default();
    let problems = differences(&inv, &committed);
    if !problems.is_empty() {
        let fresh = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-glyphs.json");
        std::fs::write(&fresh, render(&inv)).unwrap();
        panic!(
            "the UI glyph inventory differs from the code:\n{}\nThe generated file is {}: review it, then copy it to {INVENTORY}.",
            problems.join("\n"),
            fresh.display()
        );
    }
}

/// `files` written into a workspace of their own under the test's tmp dir (removed when dropped): unless given, a root
/// `Cargo.toml` naming as members the directories that hold a `src/` or a `Cargo.toml`, and a package `Cargo.toml`
/// for each, named after its directory.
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
            let text =
                format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
            std::fs::write(dir.path().join(manifest), text).map_err(io)?;
        }
    }
    Ok(dir)
}

fn workspace_of(files: &[(&str, &str)]) -> Result<Inventory, String> {
    let dir = scratch(files)?;
    workspace_inventory(dir.path())
}

fn inventory_of(files: &[(&str, &str)]) -> Result<Inventory, String> {
    workspace_of(files)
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
    let inv = workspace_inventory(&repository()).unwrap();
    let missing: Vec<&str> = message
        .graphemes(true)
        .filter(|g| !g.is_ascii() && !inv.glyphs.contains_key(*g))
        .collect();
    assert_eq!(missing, Vec::<&str>::new(), "{message}");
}

#[test]
fn every_workspace_member_is_scanned_and_a_glyph_keeps_the_crate_it_comes_from() {
    let files = [
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\n    \"crates/core\",\n    \"crates/client\",\n]\n",
        ),
        (
            "crates/core/src/lib.rs",
            "pub mod prompt_files; pub const CORE: &str = \"↑\";",
        ),
        (
            "crates/core/src/prompt_files.rs",
            "pub fn restore() -> &'static str { \"约定路径\" } #[cfg(test)] mod tests;",
        ),
        (
            "crates/core/src/prompt_files/tests.rs",
            "const T: &str = \"①\";",
        ),
        (
            "crates/client/src/lib.rs",
            "pub const CLIENT: &str = \"↑\";",
        ),
        ("crates/client/src/main.rs", "mod cli; fn main() {}"),
        ("crates/client/src/cli.rs", "const C: &str = \"↓\";"),
        ("crates/client/tests/it.rs", "const I: &str = \"②\";"),
        ("crates/client/build.rs", "fn main() { let _ = \"③\"; }"),
        ("crates/other/src/lib.rs", "const O: &str = \"④\";"),
    ];
    let inv = workspace_of(&files).unwrap();
    assert_eq!(
        inv.glyphs.keys().collect::<Vec<_>>(),
        ["↑", "↓", "定", "径", "约", "路"]
    );
    let sources = |g: &str| inv.glyphs[g].iter().cloned().collect::<Vec<_>>();
    assert_eq!(sources("↑"), ["literal:client", "literal:core"]);
    assert_eq!(sources("路"), ["literal:core"]);
    assert_eq!(sources("↓"), ["literal:client"]);
    // A glob member is cargo's to expand: every crate it matches is scanned.
    let inv = workspace_of(&[
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\n",
        ),
        ("crates/a/src/lib.rs", "const A: &str = \"↑\";"),
        ("crates/b/src/main.rs", "fn main() { let _ = \"↓\"; }"),
    ])
    .unwrap();
    assert_eq!(inv.glyphs.keys().collect::<Vec<_>>(), ["↑", "↓"]);
    let refuse = |files: &[(&str, &str)], why: &str| {
        let e = workspace_of(files).unwrap_err();
        assert!(e.contains(why), "{e}");
    };
    refuse(
        &[("Cargo.toml", "[workspace]\nresolver = \"3\"\n")],
        "no workspace members",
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
}

#[test]
fn literals_are_decoded_and_comments_are_not_literals() {
    let src = r####"
        // ① line comment
        /* ② block /* ③ nested */ still ④ */
        /// ⑤ doc comment
        const A: &str = "↑ \u{2193} \x41 tab\t";
        const B: &str = r#"→ "quoted" ←"#;
        const C: &[u8] = b"\xe2\x94\x80";
        const D: char = '│';
        const E: char = '\u{2026}';
        const F: &str = "line \
                         continued ·";
        const G: &str = r##"★ "# still inside"##;
        const H: u8 = b'\'';
        const I: &core::ffi::CStr = c"é";
    "####;
    assert_eq!(
        glyphs_of(&[("k/src/lib.rs", src)]).unwrap(),
        ["·", "é", "…", "←", "↑", "→", "↓", "─", "│", "★"].map(str::to_owned)
    );
}

#[test]
fn char_literals_are_told_from_lifetimes_and_labels() {
    let src = "fn f<'a>(x: &'a str) -> &'a str { 'outer: loop { break 'outer; } let _ = ['✓', '\\'', 'a']; x }";
    assert_eq!(glyphs_of(&[("k/src/lib.rs", src)]).unwrap(), ["✓"]);
}

#[test]
fn test_only_items_and_modules_are_excluded_and_production_modules_are_scanned() {
    let lib = r#"
        mod ui;
        #[cfg(test)]
        mod tests;
        #[cfg(test)]
        #[derive(Debug)]
        pub(crate) enum Key { Up = { let _ = "①"; 0 } }
        #[cfg(all(test, unix))]
        fn helper() -> &'static str { "②" }
        #[cfg(not(test))]
        const SHOWN: &str = "↑";
        #[cfg(any(test, debug_assertions))]
        const DEBUG: &str = "↓";
        fn pick(x: Option<u8>) -> &'static str {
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
    ];
    assert_eq!(
        glyphs_of(&files).unwrap(),
        ["·", "…", "←", "↑", "→", "↓"].map(str::to_owned)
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
fn a_test_only_item_is_skipped_whole_whatever_its_kind() {
    // const, static and let however many blocks the initializer holds; fn, impl, struct, enum and the like with
    // their bodies; statements, tail expressions, fields, variants and arms. The production code between and after
    // them is scanned.
    let lib = r#"
        #[cfg(test)]
        pub const REVIEW_201: &str = if true { "ascii" } else { "🦄" };
        #[cfg(test)]
        static CHAIN: &str = if cfg!(unix) { "①" } else if cfg!(windows) { "②" } else { "③" };
        #[cfg(test)]
        const SUM: usize = { "④".len() } + { "⑤".len() };
        #[cfg(test)]
        const fn constant() -> &'static str { "⑥" }
        const BETWEEN: &str = "→";
        #[cfg(test)]
        struct Unit;
        const NEXT: &str = "←";
        #[cfg(test)]
        struct Pair(&'static str, u8);
        #[cfg(test)]
        struct Gen<const N: usize = { 1 }> { x: [u8; { "⑦".len() }] }
        #[cfg(test)]
        impl<T: Fn() -> u8> Wrap<T> where T: Copy { fn f() -> &'static str { "⑧" } }
        #[cfg(test)]
        type Alias = [u8; { "⑨".len() }];
        fn body() -> usize {
            #[cfg(test)]
            let picked = if true { "⑩" } else { "⑪" };
            #[cfg(test)]
            let Some(x) = Some("⑫") else { return { "⑬" }.len() };
            #[cfg(test)]
            crash_here(&"⑯", { "⑰" });
            #[cfg(test)]
            { let _ = "⑱"; }
            let _ = "…";
            #[cfg(test)]
            if rel.components().any(|c| c == "⑲") { return 0; }
            #[cfg(test)]
            if a { g("⑳") } else if b { g("㉑") } else { g("㉒") }
            #[cfg(test)]
            for _ in [0].iter().map(|x| { x + "㉓".len() }) { g("㉔") }
            #[cfg(test)]
            'outer: loop { break 'outer g("㉕"); }
            #[cfg(test)]
            match 1 { _ => g("㉖") }
            #[cfg(test)]
            while let Some(_) = None::<u8> { g("㉗") }
            let _ = "★";
            let _ = Outside {
                root: "δ",
                #[cfg(test)]
                after_listing: Some("㉟"),
                #[cfg(test)]
                after_finding,
            };
            #[cfg(test)]
            thread_local! { static TL: &str = "㉘"; }
            let _ = "✓";
            #[cfg(test)]
            std::thread_local!(static TP: &str = "㉙");
            #[cfg(test)]
            const { assert!("㉚".len() > 0) }
            let _ = "α";
            match x {
                #[cfg(test)]
                "" => if true { "⑭" } else { "⑮" },
                _ => "·".len(),
            }
        }
        const AFTER: &str = "↑";
        struct Outside {
            root: &'static str,
            #[cfg(test)]
            after_listing: [u8; { "㉝".len() }],
            #[cfg(test)]
            after_finding: Option<Box<dyn FnMut() -> u8 + Send>>
        }
        struct S { #[cfg(test)] x: u8, y: [u8; { "γ".len() }] }
        fn follow(union: &[u8], at: &str) -> usize { union.len() + at.len() }
        union U<T: Copy> { #[cfg(test)] a: [T; { "㉞".len() }], b: u8 }
        enum Events {
            Supervised(u8),
            #[cfg(test)]
            Fake { what: [u8; { "㉛".len() }] },
            #[cfg(test)]
            #[allow(dead_code)]
            Last = { let _ = "㉜"; 3 }
        }
        const END: &str = "β";
        fn tail() -> &'static str { let _ = "ε"; #[cfg(test)] "㊱" }
    "#;
    assert_eq!(
        glyphs_of(&[("k/src/lib.rs", lib)]).unwrap(),
        ["·", "α", "β", "γ", "δ", "ε", "…", "←", "↑", "→", "★", "✓"].map(str::to_owned)
    );
    let refuse = |src: &str, why: &str| {
        let e = glyphs_of(&[("k/src/lib.rs", src)]).unwrap_err();
        assert!(e.contains(why), "{e}");
    };
    // Code that does not parse is refused with its file and line.
    refuse(
        "#[cfg(test)] const X: &str = \"①\"",
        "k/src/lib.rs:1: does not parse",
    );
    refuse(
        "fn f() { #[cfg(test)] let x = if true { 1 } else { 2 } }",
        "k/src/lib.rs:1: does not parse",
    );
}

#[test]
fn modules_declared_inside_an_inline_module_are_found_in_its_directory() {
    let lib =
        "pub mod input { pub mod guard; #[cfg(test)] mod tests; pub mod deep { pub mod x; } }";
    let files = [
        ("k/src/lib.rs", lib),
        ("k/src/input/guard.rs", "const G: &str = \"↑\";"),
        ("k/src/input/tests.rs", "const T: &str = \"①\";"),
        ("k/src/input/deep/x.rs", "const X: &str = \"↓\";"),
    ];
    assert_eq!(glyphs_of(&files).unwrap(), ["↑", "↓"]);
    // A module file declared inside a test-only inline module is test-only, not an orphan (hoh-core's
    // `#[cfg(test)] mod migration { use super::*; mod tests; }`).
    let files = [
        (
            "k/src/lib.rs",
            "mod store; #[cfg(test)] mod migration { use super::*; mod tests; pub mod deep { mod more; } }",
        ),
        ("k/src/store.rs", "const S: &str = \"↑\";"),
        ("k/src/migration/tests.rs", "const T: &str = \"①\";"),
        ("k/src/migration/deep/more.rs", "const M: &str = \"②\";"),
    ];
    assert_eq!(glyphs_of(&files).unwrap(), ["↑"]);
    // A crate root of any name keeps its modules beside it, and so does a mod.rs.
    let files = [
        (
            "k/Cargo.toml",
            "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\npath = \"src/root.rs\"\n",
        ),
        ("k/src/root.rs", "mod part;"),
        ("k/src/part/mod.rs", "mod leaf;"),
        ("k/src/part/leaf.rs", "const L: &str = \"↑\";"),
    ];
    assert_eq!(glyphs_of(&files).unwrap(), ["↑"]);
}

#[test]
fn what_the_scanner_cannot_classify_fails_instead_of_being_skipped() {
    let refuse = |files: &[(&str, &str)], why: &str| {
        let e = glyphs_of(files).unwrap_err();
        assert!(e.contains(why), "{e}");
    };
    refuse(
        &[("k/src/lib.rs", "#[path = \"x.rs\"] mod y;")],
        "#[path] is refused",
    );
    refuse(
        &[("k/src/lib.rs", "#[cfg(test)] #[path = \"x.rs\"] mod y;")],
        "#[path] is refused",
    );
    refuse(
        &[("k/src/lib.rs", "const X: &str = include!(\"missing.rs\");")],
        "include! of a missing or non-UTF-8 file",
    );
    refuse(
        &[(
            "k/src/lib.rs",
            "const X: &str = include_str!(concat!(\"a\", \"b\"));",
        )],
        "other than one literal",
    );
    refuse(
        &[(
            "k/src/lib.rs",
            "const X: &str = include_str!(env!(\"OUT_DIR\"));",
        )],
        "other than one literal",
    );
    refuse(
        &[("k/src/lib.rs", "use std::include_str as inc;")],
        "an imported include macro",
    );
    refuse(
        &[("k/src/lib.rs", "fn f() { mod b; }")],
        "a module file declared inside a block",
    );
    refuse(
        &[("k/src/lib.rs", "mod b;")],
        "mod b: not exactly one of b.rs and b/mod.rs",
    );
    refuse(
        &[
            ("k/src/lib.rs", "mod b;"),
            ("k/src/b.rs", ""),
            ("k/src/b/mod.rs", ""),
        ],
        "mod b: not exactly one of b.rs and b/mod.rs",
    );
    refuse(
        &[("k/src/lib.rs", "const X: &[u8] = b\"\\xff\";")],
        "not UTF-8",
    );
    refuse(
        &[
            ("k/src/lib.rs", "const X: u8 = 0;"),
            ("k/src/stray.rs", "const Y: &str = \"↑\";"),
        ],
        "outside the module tree",
    );
    refuse(
        &[("k/src/lib.rs", "#[cfg(test ing)] const X: u8 = 0;")],
        "an unreadable #[cfg]",
    );
    refuse(
        &[("k/src/lib.rs", "use ratatui::widgets::Tabs;")],
        "ratatui::widgets::Tabs is not in the table",
    );
    refuse(
        &[("k/src/lib.rs", "use ratatui::widgets::*;")],
        "glob or prelude",
    );
    refuse(
        &[("k/src/lib.rs", "use ratatui::symbols::scrollbar;")],
        "ratatui::symbols::scrollbar is not in the table",
    );
    refuse(
        &[(
            "k/src/lib.rs",
            "fn f() { let _ = ratatui::prelude::Block::new(); }",
        )],
        "ratatui::prelude::Block::new is not in the table",
    );
    refuse(
        &[(
            "k/src/lib.rs",
            "use ratatui::widgets::BorderType; const B: BorderType = BorderType::Wavy;",
        )],
        "unknown BorderType::Wavy",
    );
    refuse(
        &[(
            "k/src/lib.rs",
            "use ratatui::symbols::border; const B: border::Set = border::WAVY;",
        )],
        "unknown border::WAVY",
    );
    // symbols::border also holds single symbols (`QUADRANT_BLOCK`): they are no set the inventory enumerates.
    refuse(
        &[(
            "k/src/lib.rs",
            "use ratatui::symbols::border; const B: &str = border::QUADRANT_BLOCK;",
        )],
        "unknown border::QUADRANT_BLOCK",
    );
    refuse(
        &[(
            "k/src/lib.rs",
            "fn f(b: ratatui::widgets::Block<'static>) -> ratatui::widgets::Block<'static> { b.merge_borders(m()) }",
        )],
        "merged borders",
    );
}

#[test]
fn border_sets_come_from_ratatui_by_the_name_the_code_uses() {
    let plain = glyphs_of(&[("k/src/lib.rs", "use ratatui::widgets::{Block, Borders}; fn b() -> Block<'static> { Block::new().borders(Borders::ALL) }")]).unwrap();
    assert_eq!(plain, ["─", "│", "┌", "┐", "└", "┘"]);
    let rounded = glyphs_of(&[("k/src/lib.rs", "use ratatui::widgets::{Block, BorderType}; fn b() -> Block<'static> { Block::new().border_type(BorderType::Rounded) }")]).unwrap();
    assert_eq!(rounded, ["─", "│", "╭", "╮", "╯", "╰"]);
    let double = glyphs_of(&[(
        "k/src/lib.rs",
        "use ratatui::symbols::border; fn s() -> border::Set<'static> { border::DOUBLE }",
    )])
    .unwrap();
    assert_eq!(double, ["═", "║", "╔", "╗", "╚", "╝"]);
    assert_eq!(
        glyphs_of(&[(
            "k/src/lib.rs",
            "use ratatui::widgets::Block; fn b() -> Block<'static> { Block::new() }"
        )])
        .unwrap(),
        Vec::<String>::new()
    );
    let sets = |src: &str| border_sources(&inventory_of(&[("k/src/lib.rs", src)]).unwrap());
    assert_eq!(
        sets(
            "use ratatui::widgets::Block; fn b() -> Block<'static> { let _ = ratatui::border!(TOP, LEFT); Block::default() }"
        ),
        names(&["Plain"])
    );
    assert_eq!(
        sets("use ratatui::widgets::BorderType::{self, Thick}; fn b() -> BorderType { Thick }"),
        every_border_type_name()
    );
    assert_eq!(
        sets("use ratatui::widgets::BorderType::Thick; fn b() -> u8 { let _ = Thick; 0 }"),
        names(&["Thick"])
    );
}

#[test]
fn a_border_set_is_named_by_a_direct_ratatui_path_or_the_scan_refuses_the_alias() {
    let refuse = |files: &[(&str, &str)], why: &str, at: &str| {
        let e = glyphs_of(files).unwrap_err();
        assert!(e.contains(why) && e.contains(at), "{e}");
    };
    // The reviewer's two-level alias (M4T07S0-201): it compiled and hid the double border set.
    let reviewer = "use ratatui::widgets as review_widgets;\nuse review_widgets::{Block as ReviewBlock, BorderType as ReviewBorder};\npub fn review_201() -> ReviewBlock<'static> { ReviewBlock::bordered().border_type(ReviewBorder::Double) }";
    refuse(
        &[("k/src/lib.rs", reviewer)],
        "renamed with `as`",
        "k/src/lib.rs:1",
    );
    // The same chain without a rename, and a rename further down it.
    refuse(
        &[(
            "k/src/lib.rs",
            "use ratatui::widgets;\nuse widgets::{Block, BorderType};\nfn b() -> Block<'static> { Block::bordered().border_type(BorderType::Double) }",
        )],
        "an alias chain",
        "k/src/lib.rs:2",
    );
    refuse(
        &[
            ("k/src/lib.rs", "mod ui;\nuse ratatui::widgets::BorderType;"),
            (
                "k/src/ui.rs",
                "use super::BorderType as B;\nfn b() -> u8 { let _ = B::Double; 0 }",
            ),
        ],
        "renamed with `as`",
        "k/src/ui.rs:1",
    );
    // A re-export lets other modules and crates reach ratatui under paths of their own.
    refuse(
        &[("k/src/lib.rs", "pub use ratatui::widgets::BorderType;")],
        "a re-export of ratatui",
        "k/src/lib.rs:1",
    );
    refuse(
        &[(
            "k/src/lib.rs",
            "\npub(crate) use ratatui::{widgets::Block};",
        )],
        "a re-export of ratatui",
        "k/src/lib.rs:2",
    );
    // A ratatui module reached through another module's import.
    refuse(
        &[
            ("k/src/lib.rs", "mod ui;\nuse ratatui::widgets;"),
            (
                "k/src/ui.rs",
                "fn t() { let _ = super::widgets::Tabs::new(Vec::<&str>::new()); }",
            ),
        ],
        "an alias chain",
        "k/src/ui.rs:1",
    );
    refuse(
        &[("k/src/lib.rs", "extern crate ratatui as rt;")],
        "renamed with `as`",
        "k/src/lib.rs:1",
    );
    // A BorderType the code does not name by its variant (an alias, a macro's `$v`, a parsed value) may be any:
    // every BorderType set is in the inventory.
    let every = |src: &str| {
        let inv = inventory_of(&[("k/src/lib.rs", src)]).unwrap();
        assert_eq!(border_sources(&inv), every_border_type_name(), "{src}");
    };
    every("type B = ratatui::widgets::BorderType;\nfn b() { let _ = B::Double; }");
    every("macro_rules! b { ($v:ident) => { ratatui::widgets::BorderType::$v } }");
    every(
        "use ratatui::widgets::BorderType;\nfn b(s: &str) -> BorderType { s.parse().unwrap_or_default() }",
    );
    // Through a glob of a local module, a `super::` path or a global `::ratatui` path the set is still named by
    // the variant, and found.
    let thick = glyphs_of(&[
        (
            "k/src/lib.rs",
            "mod ui;\nuse ratatui::widgets::{Block, BorderType};",
        ),
        (
            "k/src/ui.rs",
            "use super::*;\nfn b() -> Block<'static> { Block::bordered().border_type(BorderType::Thick) }",
        ),
    ])
    .unwrap();
    assert_eq!(
        thick,
        ["─", "━", "│", "┃", "┌", "┏", "┐", "┓", "└", "┗", "┘", "┛"]
    );
    let rounded = glyphs_of(&[
        ("k/src/lib.rs", "mod ui;\nuse ratatui::widgets::BorderType;"),
        (
            "k/src/ui.rs",
            "fn b() { let _ = (super::BorderType::Rounded, ::ratatui::widgets::BorderType::Double); }",
        ),
    ])
    .unwrap();
    assert_eq!(
        rounded,
        ["─", "│", "═", "║", "╔", "╗", "╚", "╝", "╭", "╮", "╯", "╰"]
    );
}

#[test]
fn a_glyph_new_to_the_code_or_gone_from_it_is_a_difference_from_the_inventory() {
    let before = inventory_of(&[("k/src/lib.rs", "const A: &str = \"↑\u{2028}\";")]).unwrap();
    let file = render(&before);
    assert_eq!(differences(&before, &file), Vec::<String>::new());
    assert_eq!(before.not_glyphs.keys().collect::<Vec<_>>(), ["\u{2028}"]);
    let added = inventory_of(&[(
        "k/src/lib.rs",
        "const A: &str = \"↑\u{2028}\"; const B: char = '↓';",
    )])
    .unwrap();
    let problems = differences(&added, &file);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("\"↓\" (2193) from k/src/lib.rs:1 is not in"),
        "{problems:?}"
    );
    let dropped = inventory_of(&[("k/src/lib.rs", "const A: &str = \"\u{2028}\";")]).unwrap();
    let problems = differences(&dropped, &file);
    assert_eq!(
        problems,
        [format!(
            "glyphs: \"↑\" is in {INVENTORY} but the code no longer holds it"
        )]
    );
}

#[test]
fn the_ratatui_table_cites_the_locked_sources() {
    // Each cited file is in the locked package, and the files of an item drawing nothing hold no non-ASCII
    // production literal. The named border sets and the BorderType variants are those of the locked sources.
    let meta = cargo_metadata(&repository(), false).unwrap();
    let packages: BTreeMap<String, PathBuf> = meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                format!(
                    "{}-{}",
                    p["name"].as_str().unwrap(),
                    p["version"].as_str().unwrap()
                ),
                parent(Path::new(p["manifest_path"].as_str().unwrap())),
            )
        })
        .collect();
    let read = |cited: &str| -> (PathBuf, PathBuf, syn::File) {
        let (package, file) = cited.split_once('/').unwrap();
        let dir = packages
            .get(package)
            .unwrap_or_else(|| panic!("{cited}: {package} is not locked"))
            .clone();
        let path = dir.join(file);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{cited}: {e}"));
        let ast = syn::parse_file(&text).unwrap_or_else(|e| panic!("{cited}: {e}"));
        (dir, path, ast)
    };
    let mut problems = Vec::new();
    for (key, draws, files) in RATATUI {
        if files.is_empty() {
            problems.push(format!("{key:?} cites no source"));
        }
        for cited in *files {
            let (dir, path, ast) = read(cited);
            if *draws == Draws::Nothing {
                let mut s = Scanner::new(&dir, path, false);
                s.visit_file(&ast);
                if let Some(e) = s.error {
                    problems.push(format!("{cited}: {e}"));
                }
                let held: Vec<&str> = s.found.literals.iter().map(|(t, _)| t.as_str()).collect();
                let measured = NOT_DRAWN
                    .iter()
                    .find(|(file, ..)| file == cited)
                    .map_or(&[][..], |(_, literals, _)| *literals);
                if held != measured {
                    problems.push(format!(
                        "{key:?} draws nothing, but {cited} holds the non-ASCII literals {held:?} (declared not drawn: {measured:?})"
                    ));
                }
            }
        }
    }
    assert_eq!(problems, Vec::<String>::new());
    let (_, _, border_rs) = read("ratatui-core-0.1.2/src/symbols/border.rs");
    let consts: Vec<String> = border_rs
        .items
        .iter()
        .filter_map(|i| match i {
            syn::Item::Const(c)
                if matches!(c.vis, syn::Visibility::Public(_))
                    && matches!(&*c.ty, syn::Type::Path(t) if t.path.is_ident("Set")) =>
            {
                Some(c.ident.to_string())
            }
            _ => None,
        })
        .collect();
    assert_eq!(consts, NAMED_SETS);
    let (_, _, borders_rs) = read("ratatui-widgets-0.3.2/src/borders.rs");
    let variants: BTreeSet<String> = borders_rs
        .items
        .iter()
        .filter_map(|i| match i {
            syn::Item::Enum(e) if e.ident == "BorderType" => {
                Some(e.variants.iter().map(|v| v.ident.to_string()))
            }
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(variants, every_border_type_name());
}

// ---------------------------------------------------------------------------------------------------------------
// DC-M4T07S0b regressions: the reproductions of the S0b reviews (rounds 1 and 2), red on 2fc156fa.

#[test]
fn a_production_arm_after_a_comma_less_test_only_arm_is_scanned() {
    // M4T07S0-301: a block-like arm needs no comma; the production arm after it was skipped with it.
    for src in [
        r#"pub fn f(x: u8) -> &'static str { match x { #[cfg(test)] 0 => if true { "🦄" } else { "🦄" } _ => "🦀", } }"#,
        r#"pub fn f(x: u8) -> &'static str { match x { #[cfg(test)] 0 => match x { _ => "🦄" } _ => "🦀" } }"#,
        r#"pub fn f(x: u8) -> &'static str { match x { #[cfg(test)] 0 => loop { break "🦄"; } _ => "🦀" } }"#,
        r#"pub fn f(x: u8) -> &'static str { match x { #[cfg(test)] 0 => unsafe { "🦄" } 1 => { "🦀" } _ => "🦀" } }"#,
        r#"pub fn f(x: u8) -> &'static str { match x { #[cfg(test)] 0 if "🦄".is_empty() => { "🦄" } _ => "🦀" } }"#,
    ] {
        assert_eq!(
            glyphs_of(&[("k/src/lib.rs", src)]),
            Ok(names(&["🦀"]).into_iter().collect()),
            "{src}"
        );
    }
}

#[test]
fn a_test_only_field_with_a_generic_comma_is_skipped_whole() {
    // M4T07S0-304: the comma of a generic argument list ended the test-only field early.
    for src in [
        r#"pub struct S { #[cfg(test)] pub t: Result<(), [u8; "🦄".len()]>, pub p: [u8; "🦀".len()] }"#,
        r#"pub struct S { #[cfg(test)] t: std::collections::BTreeMap<u8, [u8; "🦄".len()]>, p: [u8; "🦀".len()] }"#,
        r#"pub enum E { #[cfg(test)] T(Result<u8, [u8; "🦄".len()]>), P([u8; "🦀".len()]) }"#,
        r#"pub fn f() { let _ = S::<u8, u16> { #[cfg(test)] t: g::<u8, [u8; "🦄".len()]>(), p: "🦀" }; }"#,
    ] {
        assert_eq!(
            glyphs_of(&[("k/src/lib.rs", src)]),
            Ok(vec!["🦀".to_owned()]),
            "{src}"
        );
    }
}

#[test]
fn a_border_type_chosen_by_inference_or_a_variable_counts_as_every_border_set() {
    // M4T07S0-302: the reviewer's call rendered a double border and the scan only listed the plain set.
    let every = every_border_type_name();
    for src in [
        r#"use ratatui::widgets::Block; pub fn f() -> Block<'static> { Block::bordered().border_type("Double".parse().unwrap()) }"#,
        "use ratatui::widgets::Block; pub fn f(b: Block<'static>, t: u8) -> Block<'static> { b.border_type(pick(t)) }",
        "use ratatui::widgets::Block; pub fn f(b: Block<'static>) -> Block<'static> { Block::border_type(b, Default::default()) }",
        "macro_rules! framed { ($t:expr) => { ratatui::widgets::Block::bordered().border_type($t) } }",
    ] {
        let inv = inventory_of(&[("k/src/lib.rs", src)]).unwrap();
        assert_eq!(border_sources(&inv), every, "{src}");
    }
    // A direct variant selects that set (and the bordered block's default plain one).
    let inv = inventory_of(&[(
        "k/src/lib.rs",
        "use ratatui::widgets::{Block, BorderType}; pub fn f() -> Block<'static> { Block::bordered().border_type(BorderType::Double) }",
    )])
    .unwrap();
    assert_eq!(border_sources(&inv), names(&["Double", "Plain"]));
    // A border_set of anything but a named set may be any of them; a named one selects that one.
    let inv = inventory_of(&[(
        "k/src/lib.rs",
        "use ratatui::widgets::Block; pub fn f(b: Block<'static>, s: ratatui::symbols::border::Set<'static>) -> Block<'static> { b.border_set(s) }",
    )])
    .unwrap();
    assert_eq!(border_sources(&inv), every_named_set_name());
    let inv = inventory_of(&[(
        "k/src/lib.rs",
        "use ratatui::symbols::border; use ratatui::widgets::Block; pub fn f(b: Block<'static>) -> Block<'static> { b.border_set(border::DOUBLE) }",
    )])
    .unwrap();
    assert_eq!(border_sources(&inv), names(&["DOUBLE"]));
}

#[test]
fn cargo_decides_the_target_roots_whatever_the_manifest_text() {
    // M4T07S0-303: a comment after `[lib]` hid the path cargo builds; the stale src/lib.rs was scanned instead.
    let manifest = "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib] # ordinary TOML comment\npath = \"actual.rs\"\n";
    let got = glyphs_of(&[
        ("k/Cargo.toml", manifest),
        ("k/src/lib.rs", "pub const OLD: &str = \"ascii\";"),
        ("k/actual.rs", "pub const GLYPH: &str = \"🦀\";"),
    ]);
    assert!(
        got.as_ref().is_err_and(|e| e.contains("k/src/lib.rs")) || got == Ok(vec!["🦀".to_owned()]),
        "{got:?}"
    );
    // Without the stale file the root cargo names is the one scanned, with the modules beside it.
    let manifest = "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib] # ordinary TOML comment\npath = \"src/actual.rs\"\n\n[[bin]] # a tool\nname = \"tool\"\npath = \"tools/tool.rs\"\n";
    assert_eq!(
        glyphs_of(&[
            ("k/Cargo.toml", manifest),
            (
                "k/src/actual.rs",
                "mod part; pub const GLYPH: &str = \"🦀\";"
            ),
            ("k/src/part.rs", "pub const PART: &str = \"↑\";"),
            ("k/tools/tool.rs", "fn main() { let _ = \"↓\"; }"),
        ]),
        Ok(["↑", "↓", "🦀"].map(str::to_owned).to_vec())
    );
    // A root outside its package is refused.
    let manifest = "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\npath = \"../shared/lib.rs\"\n";
    let e = glyphs_of(&[
        ("k/Cargo.toml", manifest),
        ("shared/lib.rs", "pub const GLYPH: &str = \"🦀\";"),
    ])
    .unwrap_err();
    assert!(e.contains("outside its package"), "{e}");
}

#[test]
fn the_round_2_alias_forms_are_refused_or_resolved() {
    // The reviewer's round-2 alias probes: each is refused, or resolved to the sets it selects.
    for (name, src) in [
        (
            "round1",
            "use ratatui::widgets as review_widgets; use review_widgets::{Block as ReviewBlock, BorderType as ReviewBorder}; pub fn review_201() -> ReviewBlock<'static> { ReviewBlock::bordered().border_type(ReviewBorder::Double) }",
        ),
        (
            "nested",
            "use ratatui::{widgets::{BorderType as B}}; fn f() { let _ = B::Double; }",
        ),
        (
            "module_alias",
            "use ratatui::widgets as w; fn f() { let _ = w::BorderType::Double; }",
        ),
        (
            "self_rebinding",
            "use ratatui::widgets::BorderType; use self::BorderType as B; fn f() { let _ = B::Double; }",
        ),
        (
            "crate_rebinding",
            "use ratatui::widgets::BorderType; mod x { use crate::BorderType as B; fn f() { let _ = B::Double; } }",
        ),
        (
            "pub_submodule",
            "mod x { pub use ratatui::widgets::BorderType; } fn f() { let _ = x::BorderType::Double; }",
        ),
        (
            "extern_alias",
            "extern crate ratatui as r; fn f() { let _ = r::widgets::BorderType::Double; }",
        ),
        (
            "glob",
            "use ratatui::widgets::*; fn f() { let _ = BorderType::Double; }",
        ),
    ] {
        assert!(glyphs_of(&[("k/src/lib.rs", src)]).is_err(), "{name}");
    }
    let sets = |src: &str| border_sources(&inventory_of(&[("k/src/lib.rs", src)]).unwrap());
    assert_eq!(
        sets(
            "macro_rules! b { () => { ratatui::widgets::BorderType::Double } } fn f() { let _ = b!(); }"
        ),
        names(&["Double"])
    );
    let every = every_border_type_name();
    assert_eq!(
        sets(
            "macro_rules! b { ($v:ident) => { ratatui::widgets::BorderType::$v } } fn f() { let _ = b!(Double); }"
        ),
        every
    );
    assert_eq!(
        sets("type B = ratatui::widgets::BorderType; fn f() { let _ = B::Double; }"),
        every
    );
    let e = glyphs_of(&[(
        "k/src/lib.rs",
        "fn f() { let _ = ratatui::widgets::BorderType::NewUnknownVariant; }",
    )])
    .unwrap_err();
    assert!(e.contains("unknown BorderType::NewUnknownVariant"), "{e}");
}

#[test]
fn the_round_2_workspace_and_module_siblings_are_scanned() {
    let files = [
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/hoh-core\", \"crates/hoh-agents\", \"crates/hoh-client\", \"crates/hoh-app\"]\n",
        ),
        (
            "crates/hoh-core/src/lib.rs",
            "mod real; #[cfg(test)] mod tests;",
        ),
        (
            "crates/hoh-core/src/real.rs",
            r#"pub const C: &str = "路🦀";"#,
        ),
        (
            "crates/hoh-core/src/tests.rs",
            r#"const T: &str = "🦄"; mod child;"#,
        ),
        (
            "crates/hoh-core/src/tests/child.rs",
            r#"const T: &str = "🦄";"#,
        ),
        (
            "crates/hoh-agents/src/lib.rs",
            "#[cfg(test)] mod tests { mod child; } mod sibling { mod production; }",
        ),
        (
            "crates/hoh-agents/src/tests/child.rs",
            r#"const T: &str = "🦄";"#,
        ),
        (
            "crates/hoh-agents/src/sibling/production.rs",
            r#"pub const A: &str = "径🐙";"#,
        ),
        ("crates/hoh-client/src/lib.rs", ""),
        (
            "crates/hoh-app/src/lib.rs",
            r#"pub const LIB: &str = "🦑";"#,
        ),
        ("crates/hoh-app/src/main.rs", "mod app; fn main() {}"),
        (
            "crates/hoh-app/src/app.rs",
            r#"pub const APP: &str = "🦞";"#,
        ),
    ];
    let inv = workspace_of(&files).unwrap();
    assert_eq!(
        inv.glyphs.keys().cloned().collect::<BTreeSet<_>>(),
        names(&["径", "路", "🐙", "🦀", "🦑", "🦞"])
    );
}

#[test]
fn the_neighbours_of_a_test_only_node_stay_production_code() {
    // The reviewer's round-2 neighbour probes: the production glyph is in, the test-only one out.
    for (name, src) in [
        (
            "const_if",
            r#"#[cfg(test)] const T: &str = if true { "🦄" } else { "🦄" }; const P: &str = "🦀";"#,
        ),
        (
            "statements",
            r#"fn f() { #[cfg(test)] let _ = if true { "🦄" } else { "🦄" }; let _ = "🦀"; #[cfg(test)] call("🦄"); let _ = "🦀"; }"#,
        ),
        (
            "if_else",
            r#"fn f() { #[cfg(test)] if true { call("🦄") } else { call("🦄") } let _ = "🦀"; }"#,
        ),
        (
            "match_statement",
            r#"fn f() { #[cfg(test)] match 0 { _ => call("🦄") } let _ = "🦀"; }"#,
        ),
        (
            "loops",
            r#"fn f() { #[cfg(test)] for x in [] { call("🦄"); } #[cfg(test)] while true { call("🦄"); } #[cfg(test)] loop { call("🦄"); break; } let _ = "🦀"; }"#,
        ),
        (
            "thread_local",
            r#"#[cfg(test)] thread_local! { static T: &str = "🦄"; } const P: &str = "🦀";"#,
        ),
        (
            "inline_const",
            r#"fn f() { #[cfg(test)] const { let _ = "🦄"; } let _ = "🦀"; }"#,
        ),
        (
            "variants",
            r#"enum E { #[cfg(test)] T = { "🦄".len() }, P = { "🦀".len() } }"#,
        ),
        (
            "fields",
            r#"struct S { #[cfg(test)] t: [u8; "🦄".len()], p: [u8; "🦀".len()] }"#,
        ),
        (
            "literal_fields",
            r#"fn f() { let _ = S { #[cfg(test)] t: "🦄", p: "🦀" }; }"#,
        ),
        (
            "match_arm_comma",
            r#"fn f(x: u8) -> &'static str { match x { #[cfg(test)] 0 => if true { "🦄" } else { "🦄" }, _ => "🦀", } }"#,
        ),
        (
            "params",
            r#"fn f(#[cfg(test)] t: [u8; "🦄".len()], p: [u8; "🦀".len()]) {}"#,
        ),
        (
            "generic_params",
            r#"struct G<#[cfg(test)] const T: usize = { "🦄".len() }, const P: usize = { "🦀".len() }>;"#,
        ),
    ] {
        assert_eq!(
            glyphs_of(&[("k/src/lib.rs", src)]),
            Ok(vec!["🦀".to_owned()]),
            "{name}"
        );
    }
}

#[test]
fn a_test_cfg_on_a_node_the_classification_does_not_handle_fails_the_scan() {
    // A closure parameter's attributes are on its pattern, a node the classification does not handle: the
    // completeness guard refuses the scan instead of counting the parameter as production or test code.
    let e = glyphs_of(&[(
        "k/src/lib.rs",
        r#"pub fn f() -> usize { let g = |#[cfg(test)] t: [u8; "🦄".len()], p: u8| p; g(0) }"#,
    )])
    .unwrap_err();
    assert!(
        e.contains("k/src/lib.rs:1") && e.contains("a #[cfg(test)] the scan does not classify"),
        "{e}"
    );
}

#[test]
fn literals_of_macros_attributes_and_included_rust_count_and_documentation_does_not() {
    let lib = r#"
        //! ① inner doc comment
        #![doc = "② inner doc attribute"]
        /// ③ outer doc comment
        #[doc = "④ outer doc attribute"]
        #[derive(Debug)]
        #[error("↑ {0}")]
        pub struct E(u8);
        macro_rules! m { () => { "↓" }; ($t:tt) => { #[cfg(test)] const X: &str = "→"; } }
        pub fn f() -> String { format!("{}{}", m!(), concat!("←", 'x')) }
        include!("part.rs");
    "#;
    let files = [
        ("k/src/lib.rs", lib),
        (
            "k/src/part.rs",
            "pub const PART: &str = \"★\"; #[cfg(test)] const T: &str = \"⑤\";",
        ),
    ];
    assert_eq!(
        glyphs_of(&files),
        Ok(["←", "↑", "→", "↓", "★"].map(str::to_owned).to_vec())
    );
    let e = glyphs_of(&[("k/src/lib.rs", "include!(concat!(\"pa\", \"rt.rs\"));")]).unwrap_err();
    assert!(e.contains("other than one literal"), "{e}");
}

#[test]
fn ratatui_is_reached_only_under_its_own_name() {
    // The table is looked up from paths starting at `ratatui`: a member depending on ratatui under another name, or
    // on one of its crates directly, would draw what no lookup sees.
    // Paths no ratatui lookup and no alias-chain refusal reads (no `ratatui`, `widgets`, `symbols` or `prelude` in them).
    let lib = "pub fn f() { let _ = (ratatui_widgets::tabs::Tabs::default(), tui::text::Line::raw(\"\")); }";
    for (dependency, why) in [
        (
            "tui = { package = \"ratatui\", version = \"0.30.2\" }",
            "depends on ratatui as tui",
        ),
        ("ratatui-widgets = \"0.3.2\"", "depends on ratatui-widgets"),
        ("ratatui-core = \"0.1.2\"", "depends on ratatui-core"),
    ] {
        for section in ["dependencies", "build-dependencies"] {
            let manifest = format!(
                "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[{section}]\n{dependency}\n"
            );
            let e = glyphs_of(&[("k/Cargo.toml", &manifest), ("k/src/lib.rs", lib)]).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
    }
    // A dev-dependency is only its tests', and ratatui under its own name is what the table reads.
    let manifest = "[package]\nname = \"k\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nratatui = \"0.30.2\"\n\n[dev-dependencies]\nratatui-core = \"0.1.2\"\n";
    assert_eq!(
        glyphs_of(&[("k/Cargo.toml", manifest), ("k/src/lib.rs", "")]),
        Ok(Vec::new())
    );
}

// ---------------------------------------------------------------------------------------------------------------
// DC-M4T07S0c regressions: the reproductions of S0b review round 3, red on 2d79d893.

#[test]
fn a_raw_identifier_that_is_not_a_keyword_refuses_the_scan() {
    // M4T07S0-402: each raw spelling slipped past a name comparison, and the glyph it draws was missed.
    let mut unmet = Vec::new();
    let mut refused = |name: &str, files: &[(&str, &str)], at: &str| {
        let got = glyphs_of(files);
        if !got
            .as_ref()
            .is_err_and(|e| e.contains(at) && e.contains("raw identifier"))
        {
            unmet.push(format!("{name}: {got:?}"));
        }
    };
    for (name, src) in [
        (
            "border method",
            r#"use ratatui::widgets::Block; pub fn f() -> Block<'static> { Block::bordered().r#border_type("Double".parse().unwrap()) }"#,
        ),
        (
            "ratatui path",
            "pub fn f() { let _ = r#ratatui::r#widgets::Gauge::default().ratio(1.0); }",
        ),
        (
            "include macro",
            r#"pub const P: &str = r#include_str!("../text.txt");"#,
        ),
        (
            "macro body",
            "macro_rules! m { () => { r#ratatui::widgets::Gauge::default() } }",
        ),
        (
            "test code",
            "#[cfg(test)] mod tests { fn f() { let _ = r#ratatui::widgets::Gauge::default(); } }",
        ),
        ("weak keyword", "pub fn f(r#union: u8) -> u8 { r#union }"),
    ] {
        refused(
            name,
            &[("k/src/lib.rs", src), ("k/text.txt", "🦀")],
            "k/src/lib.rs:1",
        );
    }
    // In a module file and in an include!d file as well.
    refused(
        "module file",
        &[
            ("k/src/lib.rs", "mod ui;"),
            (
                "k/src/ui.rs",
                "\npub fn f() { let _ = r#ratatui::widgets::Gauge::default(); }",
            ),
        ],
        "k/src/ui.rs:2",
    );
    refused(
        "include!d file",
        &[
            ("k/src/lib.rs", "include!(\"part.rs\");"),
            (
                "k/src/part.rs",
                "pub const P: &str = r#include_str!(\"../text.txt\");",
            ),
            ("k/text.txt", "🦀"),
        ],
        "k/src/part.rs:1",
    );
    assert_eq!(unmet, Vec::<String>::new());
}

#[test]
fn a_raw_keyword_identifier_is_an_ordinary_name() {
    // A raw keyword is an identifier no comparison of the scan reads as its keyword, as rustc does not either.
    let src = r#"pub struct S { pub r#type: &'static str, pub r#match: u8 } pub fn f(s: &S) -> &'static str { let r#fn = s.r#type; if r#fn.is_empty() { "↑" } else { r#fn } }"#;
    assert_eq!(
        glyphs_of(&[("k/src/lib.rs", src)]),
        Ok(vec!["↑".to_owned()])
    );
    assert_eq!(
        glyphs_of(&[
            ("k/src/lib.rs", "mod r#type;"),
            ("k/src/type.rs", "pub const T: &str = \"↓\";"),
        ]),
        Ok(vec!["↓".to_owned()])
    );
}

#[test]
fn the_raw_keywords_are_those_syn_refuses_as_identifiers_and_gen() {
    // syn 2.0.119 refuses the keywords of The Rust Reference 1.65.0 as identifiers (src/ident.rs); edition 2024
    // reserved `gen` since. A typo in KEYWORDS would let a raw identifier through.
    let refused: Vec<&str> = KEYWORDS
        .iter()
        .copied()
        .filter(|k| syn::parse_str::<syn::Ident>(k).is_err())
        .collect();
    let all_but_gen: Vec<&str> = KEYWORDS.iter().copied().filter(|k| *k != "gen").collect();
    assert_eq!(refused, all_but_gen);
    for word in ["union", "raw", "safe", "macro_rules", "auto", "default"] {
        assert!(!KEYWORDS.contains(&word), "{word}");
        assert!(syn::parse_str::<syn::Ident>(word).is_ok(), "{word}");
    }
}

#[test]
fn a_path_attribute_is_refused_wherever_it_stands() {
    // M4T07S0-401: the path a cfg_attr picks made the scan read src/chosen.rs, and the production glyph of the file
    // rustc builds (outside src/, so no orphan) was missed.
    let mut unmet = Vec::new();
    let mut refused = |lib: &str, extra: &[(&str, &str)], why: &str| {
        let mut files = vec![
            ("k/src/lib.rs", lib),
            ("k/prod.rs", "pub const P: &str = \"🦀\";"),
        ];
        files.extend_from_slice(extra);
        let got = glyphs_of(&files);
        if !got
            .as_ref()
            .is_err_and(|e| e.contains("k/src/lib.rs:1") && e.contains(why))
        {
            unmet.push(format!("{lib}: {got:?}"));
        }
    };
    let chosen = [("k/src/chosen.rs", "")];
    for lib in [
        r#"#[cfg_attr(not(test), path = "../prod.rs")] pub mod chosen;"#,
        r#"#[cfg_attr(unix, cfg_attr(not(test), path = "../prod.rs"))] pub mod chosen;"#,
        r#"#[cfg_attr(all(), allow(dead_code), path = "../prod.rs")] pub mod chosen;"#,
        r#"#[cfg_attr(any(), path = "../prod.rs")] #[cfg_attr(not(any()), path = "../prod.rs")] pub mod chosen;"#,
    ] {
        refused(lib, &chosen, "#[path] is refused");
    }
    // Inner attributes, test-only code and macro bodies are attribute positions too.
    refused(
        r#"pub mod chosen { #![cfg_attr(unix, path = "..")] }"#,
        &[],
        "#[path] is refused",
    );
    refused(
        r#"#[cfg(test)] mod t { #[cfg_attr(unix, path = "../../prod.rs")] mod chosen; }"#,
        &[("k/src/t/chosen.rs", "")],
        "#[path] is refused",
    );
    refused(
        r#"macro_rules! m { () => { #[path = "../prod.rs"] pub mod chosen; } } m!();"#,
        &[],
        "#[path] is refused",
    );
    refused(
        r#"macro_rules! m { () => { #[cfg_attr(unix, path = "../prod.rs")] pub mod chosen; } } m!();"#,
        &[],
        "#[path] is refused",
    );
    // A module file declared in a macro body is not followed, whatever the invocation gives it.
    refused(
        r#"macro_rules! m { ($a:meta) => { #[$a] pub mod chosen; } } m!(path = "../prod.rs");"#,
        &[],
        "a module file declared in a macro body",
    );
    refused(
        r#"macro_rules! m { ($i:item) => { $i } } m!(pub mod chosen;);"#,
        &[],
        "a module file declared in a macro body",
    );
    assert_eq!(unmet, Vec::<String>::new());
    // An inline module in a macro body is scanned with it.
    assert_eq!(
        glyphs_of(&[(
            "k/src/lib.rs",
            r#"macro_rules! m { ($n:ident) => { pub mod $n { pub const P: &str = "↑"; } } } m!(x);"#
        )]),
        Ok(vec!["↑".to_owned()])
    );
}

#[test]
fn imports_and_includes_inside_a_macro_body_or_attribute_are_refused() {
    // M4T07S0-403: a macro's own imports were not seen by the alias, glob and include refusals.
    let mut unmet = Vec::new();
    let mut check = |src: &str, want: Result<&[&str], &str>| {
        let got = glyphs_of(&[("k/src/lib.rs", src), ("k/text.txt", "🦀")]);
        let met = match want {
            Ok(glyphs) => got.as_ref().is_ok_and(|g| g == glyphs),
            Err(why) => got
                .as_ref()
                .is_err_and(|e| e.contains("k/src/lib.rs:1") && e.contains(why)),
        };
        if !met {
            unmet.push(format!("{src}: {got:?}"));
        }
    };
    for src in [
        "macro_rules! f { () => {{ use ratatui::widgets as w; w::Gauge::default().ratio(1.0) }} } pub fn g() { let _ = f!(); }",
        "macro_rules! f { () => {{ use ratatui::widgets::*; Gauge::default().ratio(1.0) }} } pub fn g() { let _ = f!(); }",
        r#"macro_rules! f { () => {{ use std::include_str as inc; inc!("../text.txt") }} } pub fn g() -> &'static str { f!() }"#,
        "pub fn g() { let _ = vec![{ use ratatui::widgets as w; w::Gauge::default() }]; }",
    ] {
        check(src, Err("`use` in a macro body or attribute"));
    }
    check(
        "macro_rules! f { () => {{ extern crate ratatui as r; r::widgets::Gauge::default() }} }",
        Err("`extern` in a macro body or attribute"),
    );
    // The include family only as `name!("file")`: in an invocation's tokens it is followed as outside macros; in a
    // `macro_rules!` body rustc reads the file from where the macro is invoked, which the scan does not know.
    check(
        r#"pub fn g() -> Vec<&'static str> { vec![include_str!("../text.txt")] }"#,
        Ok(&["🦀"]),
    );
    for src in [
        r#"macro_rules! f { () => { include_str!("../text.txt") } } pub fn g() -> &'static str { f!() }"#,
        r#"macro_rules! f { () => { vec![include_bytes!("../text.txt")] } }"#,
        r#"macro_rules! f { ($p:literal) => { include_str!($p) } } pub fn g() -> &'static str { f!("../text.txt") }"#,
        r#"pub fn g() { m!(macro_rules! f { () => { include_str!("../text.txt") } }); }"#,
    ] {
        check(src, Err("in a macro_rules! body"));
    }
    check(
        r#"pub fn g() -> Vec<&'static str> { vec![include_str!(concat!("../", "text.txt"))] }"#,
        Err("other than one literal"),
    );
    for src in [
        r#"macro_rules! f { ($m:ident) => { $m!("../text.txt") } } pub fn g() -> &'static str { f!(include_str) }"#,
        r#"pub fn g() -> String { let include_str = "x"; format!("{}", include_str) }"#,
        r#"#[error("{}", include_bytes)] pub struct E;"#,
    ] {
        check(src, Err("the include family only as"));
    }
    // An attribute's tokens get the same closure: an include in it is followed, a ratatui path looked up.
    check(
        r#"#[derive(Debug)] #[error("{}", include_str!("../text.txt"))] pub struct E;"#,
        Ok(&["🦀"]),
    );
    check(
        r#"#[error("{}", ratatui::symbols::line::VERTICAL)] pub struct E;"#,
        Err("ratatui::symbols::line::VERTICAL is not in the table"),
    );
    assert_eq!(unmet, Vec::<String>::new());
}

#[test]
fn a_macro_resolves_names_through_the_ratatui_imports_of_the_whole_workspace() {
    // A macro may be invoked in another file or crate than the one it is defined in: a name in its body resolves
    // through every file's `use ratatui::..`, and what it names is looked up.
    let mut unmet = Vec::new();
    let mut refused = |name: &str, files: &[(&str, &str)], why: &str| {
        let got = glyphs_of(files);
        if !got.as_ref().is_err_and(|e| e.contains(why)) {
            unmet.push(format!("{name}: {got:?}"));
        }
    };
    refused(
        "Gauge in another file",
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
        "ratatui::widgets::Gauge",
    );
    refused(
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
        "ratatui::text::Masked::new is not in the table",
    );
    refused(
        "a module import of another crate",
        &[
            (
                "crates/a/src/lib.rs",
                "#[macro_export] macro_rules! masked { () => { text::Masked::new(\"x\", '*') } }",
            ),
            (
                "crates/b/src/lib.rs",
                "use ratatui::text;\npub fn f() { let _ = a::masked!(); }",
            ),
        ],
        "ratatui::text::Masked::new is not in the table",
    );
    // `$crate`, `crate`, `self` and `super` start where the path's names do.
    for (name, src) in [
        (
            "crate",
            "extern crate ratatui;\npub fn f() { let _ = crate::ratatui::text::Masked::new(\"x\", '*'); }",
        ),
        (
            "$crate",
            "extern crate ratatui;\n#[macro_export] macro_rules! m { () => { $crate::ratatui::text::Masked::new(\"x\", '*') } }",
        ),
        (
            "super",
            "use ratatui::style;\nmod ui { pub fn f() { let _ = super::style::Color::Red; } }",
        ),
        (
            "self",
            "use ratatui::text;\npub fn f() { let _ = self::text::Masked::new(\"x\", '*'); }",
        ),
    ] {
        refused(name, &[("k/src/lib.rs", src)], "is not in the table");
    }
    // A name a macro cannot resolve: a metavariable path head, a path joined by a repetition.
    refused(
        "metavariable head",
        &[(
            "k/src/lib.rs",
            "macro_rules! m { ($k:ident) => { $k::text::Masked::new(\"x\", '*') } } pub fn f() { let _ = m!(ratatui); }",
        )],
        "a path whose head is a macro metavariable",
    );
    refused(
        "repetition",
        &[(
            "k/src/lib.rs",
            "macro_rules! m { ($($s:ident)*) => { $($s)::*::new(\"x\", '*') } } pub fn f() { let _ = m!(ratatui text Masked); }",
        )],
        "a path joined by a macro repetition",
    );
    // A ratatui name imported again elsewhere keeps its name, or the scan refuses.
    for (name, src, why) in [
        (
            "rename",
            "use ratatui::text;\nmod ui { use super::text as t; pub fn f() { let _ = t::Masked::new(\"x\", '*'); } }",
            "renamed with `as`",
        ),
        (
            "re-export",
            "use ratatui::text::Line;\npub mod ui { pub use super::Line; }",
            "a re-export of ratatui",
        ),
        (
            "through a module name",
            "use ratatui::text;\nmod ui { use super::text::Masked; }",
            "an alias chain",
        ),
        (
            "another crate as ratatui",
            "use std as ratatui;",
            "binds the name ratatui",
        ),
    ] {
        refused(name, &[("k/src/lib.rs", src)], why);
    }
    assert_eq!(unmet, Vec::<String>::new());
    // A re-import under the same name names what it did.
    assert_eq!(
        border_sources(
            &inventory_of(&[(
                "k/src/lib.rs",
                "use ratatui::widgets::{Block, BorderType};\nmod ui { use super::Block; pub fn f() -> Block<'static> { Block::new().border_type(super::BorderType::Rounded) } }",
            )])
            .unwrap()
        ),
        names(&["Rounded"])
    );
}

#[test]
fn the_round_3_neighbour_guard_and_border_probes_hold() {
    // The reviewer's round-3 probes the scan already handled: kept as regressions.
    for (name, src) in [
        (
            "closure-neighbor",
            r#"pub fn f() { #[cfg(test)] let g = || { "🦄" }; let _ = || { "🦀" }; }"#,
        ),
        (
            "impl-items",
            r#"struct S; impl S { #[cfg(test)] const T: &'static str = "🦄"; const P: &'static str = "🦀"; }"#,
        ),
        (
            "generic-field",
            r#"struct S { #[cfg(test)] t: Result<(u8,u8), [u8; "🦄".len()]>, p: Result<(u8,u8), [u8; "🦀".len()]> }"#,
        ),
        (
            "macro-statement",
            r#"fn f() { #[cfg(test)] println!("🦄"); println!("🦀"); }"#,
        ),
        (
            "nested-cfg-attr",
            r#"#[cfg_attr(test, cfg_attr(unix, cfg(test)))] const P: &str = "🦀";"#,
        ),
        (
            "cfg-all-any-not",
            r#"#[cfg(all(test, unix))] const T: &str = "🦄"; #[cfg(any(test,unix))] const P: &str = "🦀"; #[cfg(not(test))] const Q: &str = "🦀";"#,
        ),
        (
            "arm-closure",
            r#"fn f(x: u8) { let g = match x { #[cfg(test)] 0 => || { "🦄" }, _ => || { "🦀" } }; }"#,
        ),
        (
            "field-value",
            r#"fn f() { let _ = S { #[cfg(test)] t: Some(("🦄",0)), p: Some(("🦀",0)) }; }"#,
        ),
        (
            "trait-items",
            r#"trait S { #[cfg(test)] const T: &'static str = "🦄"; const P: &'static str = "🦀"; }"#,
        ),
        (
            "generic-param",
            r#"struct S<#[cfg(test)] const T: usize = { "🦄".len() }, const P: usize = { "🦀".len() }>;"#,
        ),
    ] {
        assert_eq!(
            glyphs_of(&[("k/src/lib.rs", src)]),
            Ok(vec!["🦀".to_owned()]),
            "{name}"
        );
    }
    let got = glyphs_of(&[(
        "k/src/lib.rs",
        r#"fn f() { let _ = |#[cfg(all(test,unix))] p: [u8; "🦄".len()]| 0; }"#,
    )]);
    assert!(
        got.as_ref().is_err_and(|e| e.contains("does not classify")),
        "{got:?}"
    );
    for (name, src) in [
        (
            "variable",
            "use ratatui::widgets::{Block,BorderType}; fn f(v: BorderType) { let _=Block::bordered().border_type(v); }",
        ),
        (
            "parse",
            r#"use ratatui::widgets::Block; fn f() { let _=Block::bordered().border_type("Double".parse().unwrap()); }"#,
        ),
        (
            "match",
            "use ratatui::widgets::{Block,BorderType}; fn f(x: bool) { let _=Block::bordered().border_type(match x { true => BorderType::Double, false=>BorderType::Plain }); }",
        ),
        (
            "macro-v",
            "macro_rules! f { ($v:ident) => { ratatui::widgets::BorderType::$v } }",
        ),
    ] {
        let inv = inventory_of(&[("k/src/lib.rs", src)]).unwrap();
        assert_eq!(border_sources(&inv), every_border_type_name(), "{name}");
    }
}

#[test]
fn a_path_from_ratatui_after_crate_or_self_is_read_from_ratatui() {
    // `extern crate ratatui;` binds ratatui in the crate root: `crate::ratatui::..` is a ratatui path, looked up and
    // resolved, not an alias chain.
    let inv = inventory_of(&[(
        "k/src/lib.rs",
        "extern crate ratatui;\npub fn f() -> crate::ratatui::widgets::Block<'static> { self::ratatui::widgets::Block::bordered().border_type(crate::ratatui::widgets::BorderType::Thick) }",
    )]);
    assert_eq!(
        inv.map(|inv| border_sources(&inv)),
        Ok(names(&["Plain", "Thick"]))
    );
}

#[test]
fn a_dependency_that_reaches_ratatui_refuses_the_scan() {
    // A crate other than ratatui that depends on a ratatui crate could hand ratatui's items to the member under its
    // own name (`shim::ratatui::Gauge`), which no lookup reads.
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
            (
                "k/src/lib.rs",
                "pub fn f() { let _ = shim::ratatui::Gauge; }",
            ),
            ("shim/Cargo.toml", shim.as_str()),
            ("shim/src/lib.rs", "pub mod ratatui { pub struct Gauge; }"),
            (
                "ratatui-fake/Cargo.toml",
                "[package]\nname = \"ratatui-fake\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
            ),
            ("ratatui-fake/src/lib.rs", "pub struct Gauge;"),
        ];
        let dir = scratch(&files)?;
        let cargo = std::env::var_os("CARGO").ok_or("CARGO is not set")?;
        let lock = Command::new(cargo)
            .args(["generate-lockfile", "--offline", "--manifest-path"])
            .arg(dir.path().join("Cargo.toml"))
            .output()
            .map_err(|e| e.to_string())?;
        if !lock.status.success() {
            return Err(String::from_utf8_lossy(&lock.stderr).into_owned());
        }
        workspace_inventory(dir.path()).map(|inv| inv.glyphs.into_keys().collect::<Vec<_>>())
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
