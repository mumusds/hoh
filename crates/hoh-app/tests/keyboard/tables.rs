//! What the S3 clauses ([`super::clauses`]) take from the committed width tables: the clusters they type, and the columns of
//! any text and the rows it breaks into, by the independent classifier (`tools/width-oracle`); and the texts of docs03.

use super::{transport, world};
use crate::pty::R;
use hoh_width_oracle::{IndependentVerdict, RawCommittedTable, verdict};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use unicode_segmentation::UnicodeSegmentation;

const DOCS_SHA256: &str = "4a430adc9db1c4475002487d4223139c36fc82309f7a2a925fef28b3335e3e6d";

#[derive(Clone, Debug)]
pub(super) struct Item {
    pub(super) text: String,
    pub(super) span: u16,
}

pub(super) struct Picked {
    pub(super) wide: Item,
    pub(super) combining: Item,
    pub(super) fallback: Item,
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

pub(super) fn picked() -> R<Picked> {
    let platform = transport::platform_id()?;
    let root = fixtures();
    let file = root.join(format!("tui-matrix/{platform}.clusters.json"));
    let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let doc: Value = serde_json::from_slice(&bytes)?;
    for path in hoh_terminal_width::PATHS {
        let name = format!("{path}.json");
        let table = root.join("terminal-width").join(&platform).join(&name);
        let raw = std::fs::read(&table).map_err(|e| format!("{}: {e}", table.display()))?;
        if doc["tables_sha256"][&name] != json!(world::sha256_hex(&raw)) {
            return Err(format!("{}: not made from this {name}", file.display()).into());
        }
    }
    let wide_doc = &doc["clusters"]["safe4"];
    let wide = Item {
        text: wide_doc["text"].as_str().ok_or("safe4 text")?.to_owned(),
        span: u16::try_from(wide_doc["span"].as_u64().ok_or("safe4 span")?)?,
    };
    let (combining, fallback) = walk_tables(tables())?;
    for item in [&wide, &combining] {
        if pieces(&item.text) != [(item.text.clone(), item.span)] {
            return Err(format!("the classifier does not say {item:?}").into());
        }
    }
    if pieces(&fallback.text)
        .iter()
        .any(|(text, _)| !text.is_ascii())
    {
        return Err(format!("the classifier draws {fallback:?} as itself").into());
    }
    Ok(Picked {
        wide,
        combining,
        fallback,
    })
}

/// The first one-grapheme sequence of the width tables that has a combining mark and no ASCII, which hoh's own words are made
/// of (S3-25), and is safe on every path, and the first that has the reason `neighbour-dependent-span` on one.
fn walk_tables(tables: &[RawCommittedTable]) -> R<(Item, Item)> {
    let (mut combining, mut fallback) = (None, None);
    for item in tables[0].sequences.keys() {
        let text: String = item.iter().copied().filter_map(char::from_u32).collect();
        if text.graphemes(true).count() != 1 {
            continue;
        }
        let seen = tables.iter().map(|table| {
            let at = table.sequences.get(item)?;
            table.observations.get(*at)
        });
        let seen: Option<Vec<_>> = seen.collect();
        let seen = seen.ok_or("the width tables disagree on the sequences")?;
        let made = || {
            let span = seen.iter().find_map(|o| o.cells);
            span.map(|span| Item {
                text: text.clone(),
                span,
            })
        };
        let safe = seen.iter().all(|o| o.unsafe_reasons.is_empty());
        let ours = text.chars().any(|c| c.is_ascii());
        if combining.is_none() && safe && !ours && text.chars().any(combining_mark) {
            combining = made();
        }
        let reason = "neighbour-dependent-span";
        if fallback.is_none() && seen.iter().any(|o| o.unsafe_reasons.contains(reason)) {
            fallback = made();
        }
    }
    Ok((
        combining.ok_or("no all-paths-safe combining sequence")?,
        fallback.ok_or("no neighbour-dependent-span sequence")?,
    ))
}

/// The scalars of `items`, all of them: the items are such that hoh's own words have none (S3-25).
pub(super) fn scalars(items: &[&Item]) -> Vec<String> {
    let chars = items.iter().flat_map(|item| item.text.chars());
    chars.map(String::from).collect()
}

/// Unicode combining class > 0 for nonspacing marks: first and last of each run. Not a width function and not a cluster list.
const MARKS: [u32; 68] = [
    0x0300, 0x036F, 0x0483, 0x0489, 0x0591, 0x05BD, 0x05BF, 0x05BF, 0x05C1, 0x05C2, 0x05C4, 0x05C5,
    0x05C7, 0x05C7, 0x0610, 0x061A, 0x064B, 0x065F, 0x0670, 0x0670, 0x06D6, 0x06DC, 0x06DF, 0x06E4,
    0x06E7, 0x06E8, 0x06EA, 0x06ED, 0x0711, 0x0711, 0x0730, 0x074A, 0x07A6, 0x07B0, 0x07EB, 0x07F3,
    0x0816, 0x0819, 0x081B, 0x0823, 0x0825, 0x0827, 0x0829, 0x082D, 0x0859, 0x085B, 0x0898, 0x089F,
    0x08CA, 0x08E1, 0x08E3, 0x0903, 0x093A, 0x093C, 0x094D, 0x094D, 0x0951, 0x0954, 0x0962, 0x0963,
    0x1AB0, 0x1ACE, 0x1DC0, 0x1DFF, 0x20D0, 0x20F0, 0xFE20, 0xFE2F,
];

fn combining_mark(c: char) -> bool {
    MARKS
        .chunks(2)
        .any(|run| (run[0]..=run[1]).contains(&u32::from(c)))
}

/// The four committed raw tables, for the independent classifier.
fn tables() -> &'static [RawCommittedTable] {
    static TABLES: OnceLock<Vec<RawCommittedTable>> = OnceLock::new();
    TABLES.get_or_init(|| {
        let tables = committed().and_then(|raw| read(&raw));
        tables.unwrap_or_else(|e| panic!("the committed width tables: {e}"))
    })
}

/// The four tables' files.
fn committed() -> R<Vec<Vec<u8>>> {
    let dir = fixtures()
        .join("terminal-width")
        .join(transport::platform_id()?);
    let paths = hoh_terminal_width::PATHS.iter();
    let read = |path| Ok(std::fs::read(dir.join(format!("{path}.json")))?);
    paths.map(read).collect()
}

/// The tables in `raw`, which have the same sequences in the same order: a [`RawCommittedTable`] has a map of them, and there
/// the order is gone (S3-28).
fn read(raw: &[Vec<u8>]) -> R<Vec<RawCommittedTable>> {
    #[derive(serde::Deserialize)]
    struct Ordered {
        sequences: Vec<Entry>,
    }
    #[derive(serde::Deserialize, PartialEq)]
    struct Entry {
        item: Vec<u32>,
    }
    let ordered = |raw: &Vec<u8>| serde_json::from_slice::<Ordered>(raw);
    let mut all = raw.iter().map(ordered);
    let first = all.next().ok_or("no width table")??.sequences;
    for other in all {
        if other?.sequences != first {
            return Err("the width tables disagree on the sequences or their order".into());
        }
    }
    let table = |raw: &Vec<u8>| RawCommittedTable::from_json_bytes(raw);
    Ok(raw.iter().map(table).collect())
}

/// `text` as it must be drawn, each piece with its columns, by the independent classifier (`tools/width-oracle`): a grapheme
/// whole, or its fallback (CR-028 section 4 rule 4) a character at a time. A line break has no column.
pub(super) fn pieces(text: &str) -> Pieces {
    thread_local! {
        static DRAWN: RefCell<BTreeMap<String, Pieces>> = RefCell::default();
    }
    let drawn = |g: &str| {
        let points: Vec<u32> = g.chars().map(u32::from).collect();
        match verdict(&points, tables()) {
            _ if g == "\n" => vec![(g.to_owned(), 0)],
            IndependentVerdict::Rule3Safe(n) | IndependentVerdict::Decision2Eligible(n) => {
                vec![(g.to_owned(), n)]
            }
            IndependentVerdict::Fallback => {
                let hex: Vec<String> = points.iter().map(|p| format!("U+{p:04X}")).collect();
                let drawn = format!("<{}>", hex.join(" "));
                drawn.chars().map(|c| (c.to_string(), 1)).collect()
            }
        }
    };
    let known = |g: &str| {
        DRAWN.with_borrow_mut(|known| {
            let pieces = known.entry(g.to_owned()).or_insert_with(|| drawn(g));
            pieces.clone()
        })
    };
    text.graphemes(true).flat_map(known).collect()
}

/// Texts one behind the other, each with its columns.
pub(super) type Pieces = Vec<(String, u16)>;

pub(super) fn text_of(pieces: &Pieces) -> String {
    let text = pieces.iter().map(|(text, _)| text.as_str());
    text.collect::<String>().trim_end_matches(' ').to_owned()
}

/// `pieces` in rows of `width` columns, as hoh breaks them: before a word that does not fit, and in a word longer than a
/// row where the row is full. A blank that no longer fits is gone.
pub(super) fn wrapped(pieces: Pieces, width: u16) -> Vec<Pieces> {
    let blank = |(text, _): &(String, u16)| text == " " || text == "\n";
    let (mut rows, mut x) = (vec![Pieces::new()], 0);
    for (i, piece) in pieces.iter().enumerate() {
        let begins = !blank(piece) && (i == 0 || blank(&pieces[i - 1]));
        let word = pieces[i..].iter().take_while(|piece| !blank(piece));
        let due: u16 = match begins {
            true => word.map(|(_, span)| span).sum(),
            false => piece.1,
        };
        if x > 0 && x + due > width {
            rows.push(Pieces::new());
            x = 0;
            if blank(piece) {
                continue;
            }
        }
        if let (1.., Some(row)) = (piece.1, rows.last_mut()) {
            row.push(piece.clone());
            x += piece.1;
        }
    }
    rows
}

/// `text` in one row of `width` columns: whole, or the longest beginning that leaves room for the `…` behind it.
pub(super) fn cut(text: &str, width: u16) -> Pieces {
    let (all, mark) = (pieces(text), pieces("…"));
    let columns = |pieces: &[(String, u16)]| pieces.iter().map(|(_, span)| span).sum::<u16>();
    if columns(&all) <= width {
        return all;
    }
    let fits = |n: &usize| columns(&all[..*n]) + columns(&mark) <= width;
    let kept = (0..all.len()).rev().find(fits).unwrap_or(0);
    [&all[..kept], &mark].concat()
}

pub(super) fn docs_paragraph() -> R<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/03-ux.md");
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let digest = world::sha256_hex(&bytes);
    if digest != DOCS_SHA256 {
        return Err(format!("docs/03-ux.md sha256 {digest}, the literal is {DOCS_SHA256}").into());
    }
    let text = String::from_utf8(bytes)?;
    let mut lines = text.lines();
    if !lines.any(|line| line == "## 默认 Workspace") {
        return Err("docs/03-ux.md has no heading 默认 Workspace".into());
    }
    lines
        .find(|line| !line.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "no body paragraph under 默认 Workspace".into())
}

pub(super) fn ui_glyphs() -> R<Vec<String>> {
    let path = fixtures().join("terminal-width/ui-glyphs.json");
    let doc: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let list = doc["glyphs"].as_array().ok_or("glyphs")?;
    let mut glyphs = Vec::with_capacity(list.len());
    for glyph in list {
        let text = glyph["glyph"].as_str().ok_or("glyph")?.to_owned();
        if text.is_ascii() {
            return Err(format!("ui glyph {text:?} is ASCII").into());
        }
        // U+FEFF is a BOM in hoh-core literals, not a drawn UI or border glyph. The width oracle
        // excludes that one source and still requires every other glyph to be drawn as itself.
        if text == "\u{feff}" {
            let sources = glyph["sources"].as_array().ok_or("FEFF sources")?;
            if sources.len() != 1 || sources[0] != "literal:hoh-core" {
                return Err(format!("U+FEFF sources changed: {sources:?}").into());
            }
            continue;
        }
        glyphs.push(text);
    }
    if glyphs.is_empty() {
        return Err("ui-glyphs list is empty".into());
    }
    Ok(glyphs)
}

/// S3-25 (T07S3-R-303): every scalar of an item is asked for, its base too; none is ASCII, as hoh's own words are.
#[test]
fn t07s4b2c_judge_negative_a_base_nobody_asks_for() -> R {
    let items = picked()?;
    let clusters = [&items.wide, &items.combining, &items.fallback];
    for item in clusters {
        assert!(item.text.chars().all(|c| !c.is_ascii()), "{item:?}");
        let chars: Vec<String> = item.text.chars().map(String::from).collect();
        assert_eq!(scalars(&[item]), chars, "{item:?}");
    }
    Ok(())
}

/// S3-28 (T07S3-R-302): the same entries in another order are another table.
#[test]
fn t07s4b2c_judge_negative_two_sequences_exchanged() -> R {
    let mut raw = committed()?;
    read(&raw)?;
    for path in 0..raw.len() {
        let whole = raw[path].clone();
        let mut table: Value = serde_json::from_slice(&whole)?;
        let sequences = table["sequences"].as_array_mut().ok_or("sequences")?;
        sequences.swap(0, 1);
        raw[path] = serde_json::to_vec(&table)?;
        let said = read(&raw).err().ok_or("two sequences exchanged")?;
        assert!(said.to_string().contains("order"), "{said}");
        raw[path] = whole;
    }
    Ok(())
}
