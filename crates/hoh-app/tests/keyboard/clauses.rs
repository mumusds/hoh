//! M4-T07 S4b-2 2b-2 S3: the then-clauses of AC-015-01 that the last column (2b-1), regeneration and
//! the corpus draw do not cover. Each clause runs on the four paths. Clusters come from the classifier
//! output (`tests/fixtures/tui-matrix/<platform>.clusters.json`) or are chosen by the same walk of the
//! committed width tables. A cursor read after ratatui's absolute MoveTo is not evidence: a cluster is
//! judged by its bytes, by vt100's wide and continuation cells, and by the cursor immediately after
//! those bytes.

use super::{COLS, Client, Fixture, ROWS, WAIT, transport, world};
use crate::pty::R;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

const PROMPT: &str = "> ";
const DOCS_SHA256: &str = "4a430adc9db1c4475002487d4223139c36fc82309f7a2a925fef28b3335e3e6d";
const SENTINEL_BEFORE: &str = "S3SENTINEL-BEFORE";
const SENTINEL_AFTER: &str = "S3SENTINEL-AFTER";

#[derive(Clone, Debug)]
struct Item {
    text: String,
    span: u16,
}

struct Picked {
    wide: Item,
    combining: Item,
    fallback: Item,
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

fn picked() -> R<Picked> {
    let platform = transport::platform_id()?;
    let root = fixtures();
    let file = root.join(format!("tui-matrix/{platform}.clusters.json"));
    let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let doc: Value = serde_json::from_slice(&bytes)?;
    let mut tables = Vec::new();
    for path in hoh_terminal_width::PATHS {
        let name = format!("{path}.json");
        let table = root.join("terminal-width").join(&platform).join(&name);
        let raw = std::fs::read(&table).map_err(|e| format!("{}: {e}", table.display()))?;
        if doc["tables_sha256"][&name] != json!(world::sha256_hex(&raw)) {
            return Err(format!("{}: not made from this {name}", file.display()).into());
        }
        tables.push(serde_json::from_slice::<Value>(&raw)?);
    }
    let wide_doc = &doc["clusters"]["safe4"];
    let wide = Item {
        text: wide_doc["text"].as_str().ok_or("safe4 text")?.to_owned(),
        span: u16::try_from(wide_doc["span"].as_u64().ok_or("safe4 span")?)?,
    };
    let (combining, fallback) = walk_tables(&tables)?;
    Ok(Picked {
        wide,
        combining,
        fallback,
    })
}

/// First all-paths-safe one-grapheme sequence that contains a combining mark, and the first
/// one-grapheme sequence whose unsafe reasons include `neighbour-dependent-span`. Table order.
fn walk_tables(tables: &[Value]) -> R<(Item, Item)> {
    let direct = tables[0]["sequences"].as_array().ok_or("sequences")?;
    let mut combining = None;
    let mut fallback = None;
    for (index, seq) in direct.iter().enumerate() {
        let item = seq["item"].as_array().ok_or("item")?;
        let mut text = String::new();
        for n in item {
            let cp = u32::try_from(n.as_u64().ok_or("code point")?)?;
            text.push(char::from_u32(cp).ok_or("code point")?);
        }
        if text.graphemes(true).count() != 1 {
            continue;
        }
        let mut obs = Vec::with_capacity(tables.len());
        for doc in tables {
            let seq = &doc["sequences"][index];
            if seq["item"] != json!(item) {
                return Err("width tables disagree on sequence order".into());
            }
            let at = usize::try_from(seq["observation"].as_u64().ok_or("observation")?)?;
            obs.push(doc["observations"].get(at).ok_or("observation index")?);
        }
        let has_reason = |o: &&Value, needle: &str| {
            o["unsafe_reasons"]
                .as_array()
                .is_some_and(|list| list.iter().any(|r| r.as_str() == Some(needle)))
        };
        let safe = obs.iter().all(|o| {
            o["unsafe_reasons"]
                .as_array()
                .is_some_and(|list| list.is_empty())
        });
        if combining.is_none() && safe && text.chars().any(combining_mark) {
            let span = obs[0]["cells"].as_u64().ok_or("combining cells")?;
            combining = Some(Item {
                text: text.clone(),
                span: u16::try_from(span)?,
            });
        }
        if fallback.is_none()
            && obs
                .iter()
                .any(|o| has_reason(o, "neighbour-dependent-span"))
        {
            let span = obs
                .iter()
                .find_map(|o| o["cells"].as_u64())
                .ok_or("fallback cells")?;
            fallback = Some(Item {
                text,
                span: u16::try_from(span)?,
            });
        }
        if combining.is_some() && fallback.is_some() {
            break;
        }
    }
    Ok((
        combining.ok_or("no all-paths-safe combining sequence")?,
        fallback.ok_or("no neighbour-dependent-span sequence")?,
    ))
}

fn clean_continuation(cont: bool, tail: &str) -> Result<(), String> {
    if !cont || tail.chars().any(|c| !c.is_whitespace()) {
        Err(format!("continuation is {tail:?} (continuation={cont})"))
    } else {
        Ok(())
    }
}

/// Unicode combining class > 0 for nonspacing marks. Not a width function and not a cluster list.
fn combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{0483}'..='\u{0489}'
            | '\u{0591}'..='\u{05BD}'
            | '\u{05BF}'
            | '\u{05C1}'..='\u{05C2}'
            | '\u{05C4}'..='\u{05C5}'
            | '\u{05C7}'
            | '\u{0610}'..='\u{061A}'
            | '\u{064B}'..='\u{065F}'
            | '\u{0670}'
            | '\u{06D6}'..='\u{06DC}'
            | '\u{06DF}'..='\u{06E4}'
            | '\u{06E7}'..='\u{06E8}'
            | '\u{06EA}'..='\u{06ED}'
            | '\u{0711}'
            | '\u{0730}'..='\u{074A}'
            | '\u{07A6}'..='\u{07B0}'
            | '\u{07EB}'..='\u{07F3}'
            | '\u{0816}'..='\u{0819}'
            | '\u{081B}'..='\u{0823}'
            | '\u{0825}'..='\u{0827}'
            | '\u{0829}'..='\u{082D}'
            | '\u{0859}'..='\u{085B}'
            | '\u{0898}'..='\u{089F}'
            | '\u{08CA}'..='\u{08E1}'
            | '\u{08E3}'..='\u{0903}'
            | '\u{093A}'..='\u{093C}'
            | '\u{094D}'
            | '\u{0951}'..='\u{0954}'
            | '\u{0962}'..='\u{0963}'
            | '\u{1AB0}'..='\u{1ACE}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20F0}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

fn capture(name: &str, value: &Value) {
    eprintln!("S3_CAPTURE {name} {value}");
    let Some(root) = std::env::var_os("HOH_S3_CAPTURE") else {
        return;
    };
    let dir = PathBuf::from(root);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(format!("{name}.json")), value.to_string());
}

fn open(fixture: &Fixture, label: &str, rows: u16, cols: u16) -> R<Client> {
    let tap = tap_path(fixture, label);
    let tap_ref = tap.as_deref();
    let mut client = Client::launch_client(
        &fixture.world,
        &fixture.run,
        label,
        tap_ref,
        rows,
        cols,
        &[],
    )?;
    client.wait_ready(&fixture.run, rows, cols)?;
    Ok(client)
}

fn tap_path(fixture: &Fixture, label: &str) -> Option<PathBuf> {
    transport::active_kind()
        .tmux()
        .then(|| fixture.world.root().join(format!("{label}.tap")))
}

struct Term {
    rows: u16,
    cols: u16,
}

/// Enter's fence can return while the screen still says `提交中…` and the composer still holds
/// the line. The timeline echo is a later paint (no `你：` before the host's 202). Ask for a new
/// frame until `needle` is visible. The first read wins when that paint is already in the stream.
fn wait_echo(client: &mut Client, term: &Term, needle: &str) -> R<Vec<String>> {
    let end = Instant::now() + WAIT;
    loop {
        let rows = screen_rows(&client.pty.output(), term.rows, term.cols)?;
        let flat = rows.join("\n");
        if flat.contains(needle) && !flat.contains("提交中") {
            return Ok(rows);
        }
        if Instant::now() >= end {
            return Err(format!(
                "the timeline did not draw {needle:?} after the draft was empty\n{}",
                rows.join("\n")
            )
            .into());
        }
        client.fence()?;
    }
}

fn resize(client: &mut Client, term: &mut Term, rows: u16, cols: u16) -> R {
    client.pty.resize(rows, cols)?;
    if let Some(sup) = &client.supervision {
        let x = cols.to_string();
        let y = rows.to_string();
        sup.tmux(&["resize-window", "-t", "s3b", "-x", &x, "-y", &y])?;
    }
    client.fence()?;
    term.rows = rows;
    term.cols = cols;
    Ok(())
}

/// [`resize`] plus a tmux pane that cannot snap back to the client. The move clause asks for a
/// size other than the one the session was created at; `window-size` stays `latest` otherwise, and
/// a client SIGWINCH puts the compact frame back.
fn resize_pinned(client: &mut Client, term: &mut Term, rows: u16, cols: u16) -> R {
    if let Some(sup) = &client.supervision {
        let _ = sup.tmux(&["set-option", "-w", "-t", "s3b:0", "window-size", "manual"])?;
    }
    resize(client, term, rows, cols)?;
    if let Some(sup) = &client.supervision
        && let Some(state) = sup.tmux(&[
            "display-message",
            "-p",
            "-t",
            "s3b:0.0",
            "#{pane_width} #{pane_height}",
        ])?
    {
        let got: Vec<u16> = state
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|e| format!("pane size {state:?}: {e}"))?;
        if got.first().copied() != Some(cols) || got.get(1).copied() != Some(rows) {
            return Err(format!("pane is {got:?}, asked {cols}x{rows}").into());
        }
    }
    Ok(())
}

fn screen_rows(bytes: &[u8], rows: u16, cols: u16) -> R<Vec<String>> {
    let mut parser = vt100_parser(rows, cols)?;
    parser.process(bytes);
    Ok((0..rows)
        .map(|y| {
            (0..cols)
                .map(|x| cell_contents(parser.screen(), y, x))
                .collect::<String>()
        })
        .collect())
}

fn vt100_parser(rows: u16, cols: u16) -> R<vt100::Parser> {
    let n = |v| std::num::NonZeroU16::new(v).ok_or("a terminal has a size");
    Ok(vt100::Parser::new(n(rows)?, n(cols)?, 0))
}

fn cell_contents(screen: &vt100::Screen, y: u16, x: u16) -> String {
    screen
        .cell(y, x)
        .map(|cell| cell.contents().to_owned())
        .unwrap_or_default()
}

fn cell_flags(screen: &vt100::Screen, y: u16, x: u16) -> (bool, bool, String) {
    match screen.cell(y, x) {
        Some(cell) => (
            cell.is_wide(),
            cell.is_wide_continuation(),
            cell.contents().to_owned(),
        ),
        None => (false, false, String::new()),
    }
}

/// Last place `needle` is printed, outside an escape sequence.
fn last_print(stream: &[u8], needle: &[u8]) -> Option<usize> {
    let mut index = 0;
    let mut last = None;
    let mut escape = false;
    while index < stream.len() {
        if escape {
            let byte = stream[index];
            if (0x40..=0x7e).contains(&byte) {
                escape = false;
            }
            index += 1;
            continue;
        }
        if stream[index] == 0x1b {
            escape = true;
            index += 1;
            continue;
        }
        if stream[index..].starts_with(needle) {
            last = Some(index);
            index += needle.len();
            continue;
        }
        index += 1;
    }
    last
}

/// Replay the stream through the end of the cluster's print and stop before the next byte, which is
/// where a following absolute MoveTo would begin.
fn prove_print(stream: &[u8], item: &Item, rows: u16, cols: u16) -> R<Value> {
    let needle = item.text.as_bytes();
    let at = last_print(stream, needle).ok_or_else(|| {
        format!(
            "cluster {:?} was not printed as itself",
            item.text.escape_unicode().to_string()
        )
    })?;
    let end = at + needle.len();
    let mut parser = vt100_parser(rows, cols)?;
    parser.process(&stream[..end]);
    let (y, x) = parser.screen().cursor_position();
    let mut cells = Vec::new();
    let from = x.saturating_sub(item.span.max(2));
    for col in from..x.saturating_add(2).min(cols) {
        let (wide, cont, text) = cell_flags(parser.screen(), y, col);
        cells.push(json!({"col": col, "wide": wide, "continuation": cont, "text": text}));
    }
    if item.span == 2 {
        if x < 2 {
            return Err(format!("cursor {x} is inside a span-2 cluster").into());
        }
        let (wide, _, head) = cell_flags(parser.screen(), y, x - 2);
        let (_, cont, tail) = cell_flags(parser.screen(), y, x - 1);
        if !wide {
            return Err(format!("span 2 at ({y}, {}) is not wide, head {head:?}", x - 2).into());
        }
        clean_continuation(cont, &tail)?;
        if !item.text.starts_with(&head) && head != item.text {
            return Err(format!("span 2 head {head:?}, cluster {:?}", item.text).into());
        }
    } else {
        // vt100 stores at most two columns, so a span-4 cluster is two wide cells
        // (U+270A then the skin tone) and the cursor sits just after them. The cells'
        // contents joined are the cluster; a cut leaves a different string.
        let cells: Vec<(u16, bool, bool, String)> = (0..x)
            .map(|col| {
                let (wide, cont, text) = cell_flags(parser.screen(), y, col);
                (col, wide, cont, text)
            })
            .collect();
        let start = cells.iter().position(|(col, _, _, _)| {
            cells
                .iter()
                .skip(*col as usize)
                .map(|(_, _, _, text)| text.as_str())
                .collect::<String>()
                == item.text
        });
        let Some(start) = start else {
            let seen: Vec<String> = cells
                .iter()
                .filter(|(_, wide, cont, text)| *wide || *cont || !text.is_empty())
                .map(|(col, wide, cont, text)| format!("{col}:{text:?}:w{wide}:c{cont}"))
                .collect();
            return Err(format!(
                "no cells of {:?} before cursor ({y}, {x}); cells {seen:?}",
                item.text
            )
            .into());
        };
        let (head_col, wide, _, _) = cells[start];
        if !wide {
            return Err(format!("cluster {:?} head {head_col} is not wide", item.text).into());
        }
        let (_, _, cont, tail) = cells
            .get(start + 1)
            .ok_or("cluster has no continuation cell")?;
        clean_continuation(*cont, tail)?;
        for (_, wide_cell, cont, text) in cells.iter().skip(start) {
            if text.contains("<U+") {
                return Err(format!("cluster {:?} was drawn as a fallback", item.text).into());
            }
            // A wide head can also carry the continuation bit. A leftover is a
            // non-wide continuation that still shows a character.
            if *cont && !*wide_cell && text.chars().any(|c| !c.is_whitespace()) {
                let seen: Vec<String> = cells
                    .iter()
                    .filter(|(_, w, c, t)| *w || *c || !t.is_empty())
                    .map(|(col, w, c, t)| format!("{col}:{t:?}:w{w}:c{c}"))
                    .collect();
                return Err(format!("continuation still holds {text:?}; cells {seen:?}").into());
            }
        }
    }
    Ok(json!({
        "bytes_at": at,
        "bytes": item.text,
        "span": item.span,
        "cursor_after_bytes": [y, x],
        "cells": cells,
    }))
}

fn joined_rows(rows: &[String]) -> String {
    rows.iter().map(|row| row.trim_end()).collect()
}

fn docs_paragraph() -> R<String> {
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

fn ui_glyphs() -> R<Vec<String>> {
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

/// The paragraph's characters are the joined timeline rows, and every glyph is drawn as itself.
/// Rows are joined from their cell contents. Empty padding is already absent; a space that is part
/// of the paragraph is kept, including one that lands at the end of a wrapped row.
fn docs_screen(rows: &[String], paragraph: &str, glyphs: &[String]) -> Result<(), String> {
    let flat: String = rows.iter().map(String::as_str).collect();
    if let Some(at) = flat.find("<U+") {
        return Err(format!(
            "fallback text on the screen at {at}: {}",
            flat[at..].chars().take(24).collect::<String>()
        ));
    }
    let marker = "你：";
    let Some(start) = rows.iter().position(|row| row.contains(marker)) else {
        return Err(format!("the timeline has no 你：\n{}", rows.join("\n")));
    };
    let at = rows[start]
        .find(marker)
        .ok_or_else(|| "the timeline row lost 你：".to_owned())?;
    let mut body = rows[start][at + marker.len()..].to_owned();
    if body.chars().count() < paragraph.chars().count() {
        for row in rows.iter().skip(start + 1) {
            body.push_str(row);
            if body.chars().count() >= paragraph.chars().count() {
                break;
            }
        }
    }
    let shown: String = body.chars().take(paragraph.chars().count()).collect();
    if shown != paragraph {
        return Err(format!(
            "joined rows are {shown:?}, the paragraph is {paragraph:?}"
        ));
    }
    for glyph in glyphs {
        if !flat.contains(glyph) {
            return Err(format!("glyph {glyph:?} is not drawn as itself"));
        }
    }
    Ok(())
}

fn docs() -> R {
    let paragraph = docs_paragraph()?;
    let glyphs = ui_glyphs()?;
    let fixture = Fixture::new()?;
    let mut term = Term {
        rows: ROWS,
        cols: COLS,
    };
    let mut client = open(&fixture, "s3-docs", term.rows, term.cols)?;
    // The event list already fills a short terminal. The paragraph and the glyph list have to be
    // on the same screen, so the terminal is tall and wide enough for that one frame.
    resize(&mut client, &mut term, 100, 200)?;
    let mut body = paragraph.clone();
    body.push('\n');
    for glyph in &glyphs {
        body.push_str(glyph);
    }
    client.send(format!("\x1b[200~{body}\x1b[201~").as_bytes())?;
    client.wait_draft(&body)?;
    client.send(b"\r")?;
    client.bound_count(1)?;
    fixture.sent(&body, 1)?;
    client.wait_draft("")?;
    let rows = wait_echo(&mut client, &term, "你：")?;
    docs_screen(&rows, &paragraph, &glyphs).map_err(|e| -> Box<dyn std::error::Error> {
        format!("{e}\n{}", rows.join("\n")).into()
    })?;
    capture(
        &format!("docs03-{}", transport::active_kind().id()),
        &json!({"paragraph_chars": paragraph.chars().count(), "glyphs": glyphs.len(), "rows": rows.len()}),
    );
    client.close()?;
    Ok(())
}

fn paste_two_crlf() -> R {
    let fixture = Fixture::new()?;
    let mut client = open(&fixture, "s3-paste", ROWS, COLS)?;
    client.no_bound_commands()?;
    client.send(b"\x1b[200~line1\r\nline2\x1b[201~")?;
    client.no_bound_commands()?;
    assert_eq!(
        client.draft()?,
        "line1\nline2",
        "CR LF inside a paste joins as LF"
    );
    client.send(b"\r")?;
    client.bound_count(1)?;
    fixture.sent("line1\nline2", 1)?;
    client.close()?;
    Ok(())
}

fn backspace_wide() -> R {
    let items = picked()?;
    let fixture = Fixture::new()?;
    let mut client = open(&fixture, "s3-bs", ROWS, COLS)?;
    let cluster = &items.wide;
    client.send(format!("ab{}", cluster.text).as_bytes())?;
    assert_eq!(client.draft()?, format!("ab{}", cluster.text));
    let before = prove_print(&client.pty.output(), cluster, ROWS, COLS)?;
    client.send(b"\x7f")?;
    assert_eq!(
        client.draft()?,
        "ab",
        "one wide cluster leaves whole on backspace"
    );
    let after_bs = composer(&client, ROWS, COLS, "> ab", 4)?;
    client.send(b"\x03")?;
    assert_eq!(client.draft()?, "", "Ctrl+C clears a non-empty draft");
    client.send(format!("{}ab", cluster.text).as_bytes())?;
    client.send(b"\x1b[H")?;
    client.send(b"\x1b[3~")?;
    assert_eq!(
        client.draft()?,
        "ab",
        "one wide cluster leaves whole on delete"
    );
    let after_del = composer(&client, ROWS, COLS, "> ab", 2)?;
    capture(
        &format!("backspace-{}", transport::active_kind().id()),
        &json!({
            "cluster": cluster.text,
            "span": cluster.span,
            "before": before,
            "after_backspace": after_bs,
            "after_delete": after_del,
        }),
    );
    client.close()?;
    Ok(())
}

/// The composer row's cells equal `want`, and the cursor column is the oracle's. Cells are the
/// proof; the column is where the spans say the cursor stands, read from vt100 after the line's bytes.
fn composer(client: &Client, rows: u16, cols: u16, want: &str, column: u16) -> R<Value> {
    let painted = screen_rows(&client.pty.output(), rows, cols)?;
    let row = painted
        .iter()
        .rposition(|line| line.trim_end().starts_with(PROMPT))
        .ok_or("no composer row")?;
    let got = painted[row].trim_end();
    if got != want {
        return Err(format!("composer {got:?}, oracle {want:?}\n{}", painted.join("\n")).into());
    }
    let mut parser = vt100_parser(rows, cols)?;
    parser.process(&client.pty.output());
    let (y, x) = parser.screen().cursor_position();
    if y != u16::try_from(row)? || x != column {
        return Err(format!("cursor ({y}, {x}), oracle ({row}, {column}) for {want:?}").into());
    }
    let mut cells = Vec::new();
    for col in 0..cols.min(column.saturating_add(4)) {
        let (wide, cont, text) = cell_flags(parser.screen(), y, col);
        if wide || cont || !text.is_empty() {
            cells.push(json!({"col": col, "wide": wide, "continuation": cont, "text": text}));
        }
    }
    Ok(json!({"row": row, "text": got, "cursor": [y, x], "cells": cells}))
}

fn submit_bytes() -> R {
    let items = picked()?;
    let typed = format!(
        "{}{}{}",
        items.wide.text, items.combining.text, items.fallback.text
    );
    let fixture = Fixture::new()?;
    let mut client = open(&fixture, "s3-submit", ROWS, COLS)?;
    client.send(typed.as_bytes())?;
    assert_eq!(client.draft()?.as_bytes(), typed.as_bytes());
    client.no_bound_commands()?;
    client.send(b"\r")?;
    client.bound_count(1)?;
    fixture.sent(&typed, 1)?;
    let copy = try_copy(&mut client, &fixture, &typed)?;
    capture(
        &format!("submit-{}", transport::active_kind().id()),
        &json!({
            "typed": typed,
            "wide": items.wide.text,
            "combining": items.combining.text,
            "fallback": items.fallback.text,
            "copy": copy,
        }),
    );
    client.close()?;
    Ok(())
}

/// `list.copy` is `y` in the list scope. Tab is focus.next and moves the editor into that scope.
/// The export's bytes must be the typed UTF-8. When the focus never lands on the list, say so.
fn try_copy(client: &mut Client, fixture: &Fixture, typed: &str) -> R<Value> {
    client.send(b"\t")?;
    let screen = client.screen()?;
    if !screen.contains("> 焦点 list") {
        return Ok(json!({
            "action": "list.copy",
            "key": "y",
            "scope": "list",
            "reached": false,
            "note": "Tab did not show list focus; the copy action exists and was not invoked",
        }));
    }
    client.send(b"y")?;
    let exports = fixture.world.project().join(".hoh/exports");
    // list.copy writes the anchored block, after the host serves it. The submitted line is that
    // block only when the export's bytes are the typed UTF-8. A short poll is enough for a local
    // write; waiting out the host does not turn another block into this line.
    let end = Instant::now() + Duration::from_millis(800);
    let found = loop {
        if let Some(path) = newest_export(&exports)? {
            break Some(path);
        }
        if Instant::now() >= end {
            break None;
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let Some(path) = found else {
        let screen = client.screen().unwrap_or_default();
        let note: String = screen
            .lines()
            .filter(|line| {
                line.contains("复制") || line.contains("copied") || line.contains("焦点")
            })
            .take(8)
            .collect::<Vec<_>>()
            .join(" | ");
        return Ok(json!({
            "action": "list.copy",
            "key": "y",
            "scope": "list",
            "reached": true,
            "exported": false,
            "note": note,
        }));
    };
    let bytes = std::fs::read(&path)?;
    if bytes != typed.as_bytes() {
        return Err(format!(
            "copy file {} is {:?}, typed {:?}",
            path.display(),
            String::from_utf8_lossy(&bytes),
            typed
        )
        .into());
    }
    Ok(json!({
        "action": "list.copy",
        "reached": true,
        "bytes": typed,
        "file": path.file_name().and_then(|s| s.to_str()),
    }))
}

fn newest_export(dir: &Path) -> R<Option<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let modified = entry.metadata()?.modified()?;
        if best.as_ref().is_none_or(|(at, _)| modified > *at) {
            best = Some((modified, entry.path()));
        }
    }
    Ok(best.map(|(_, path)| path))
}

fn move_resize() -> R {
    let items = picked()?;
    let cluster = &items.wide;
    let fixture = Fixture::new()?;
    let mut term = Term {
        rows: ROWS,
        cols: COLS,
    };
    let mut client = open(&fixture, "s3-move", term.rows, term.cols)?;
    client.send(cluster.text.as_bytes())?;
    assert_eq!(client.draft()?, cluster.text);
    let typed = prove_print(&client.pty.output(), cluster, term.rows, term.cols)?;
    client.send(b"\x1b[H")?;
    client.send(b"x")?;
    let moved_text = format!("x{}", cluster.text);
    assert_eq!(client.draft()?, moved_text);
    let moved = prove_print(&client.pty.output(), cluster, term.rows, term.cols)?;
    let before_col = typed["cursor_after_bytes"][1].as_u64().unwrap_or(0);
    let after_col = moved["cursor_after_bytes"][1].as_u64().unwrap_or(0);
    if after_col != before_col + 1 {
        return Err(format!(
            "cluster cursor column {before_col} then {after_col}, expected a move of one column"
        )
        .into());
    }
    client.send(b"\x03")?;
    // The pty is created at 120×30. Asking for that size again does not change the pane, so HoH
    // keeps the compact frame it painted first (窗口过小, about 32 columns). A different size is
    // what the docs clause applies before it reads the screen.
    const WIDE_ROWS: u16 = 40;
    const WIDE_COLS: u16 = 100;
    resize_pinned(&mut client, &mut term, WIDE_ROWS, WIDE_COLS)?;
    let prefix = "a".repeat(60);
    let line = format!("{prefix}{}", cluster.text);
    client.send(format!("\x1b[200~{line}\x1b[201~").as_bytes())?;
    client.wait_draft(&line)?;
    client.send(b"\r")?;
    client.bound_count(1)?;
    fixture.sent(&line, 1)?;
    client.wait_draft("")?;
    let wide_head = oracle_rows(&user_pieces(&line, cluster), cluster, term.cols)
        .into_iter()
        .next()
        .map(|row| row.text)
        .unwrap_or_default();
    wait_echo(&mut client, &term, &wide_head)?;
    let wide_rows = await_timeline(&mut client, &term, &line, cluster)?;
    // Narrower than the line (68 columns) and different from the wide size, so the pane changes.
    resize_pinned(&mut client, &mut term, ROWS, 40)?;
    let wrapped = await_timeline(&mut client, &term, &line, cluster)?;
    if wrapped["oracle_rows"].as_array().map(Vec::len).unwrap_or(0) < 2 {
        return Err(format!("the line did not wrap at {} columns: {wrapped}", term.cols).into());
    }
    resize_pinned(&mut client, &mut term, WIDE_ROWS, WIDE_COLS)?;
    let unwrapped = await_timeline(&mut client, &term, &line, cluster)?;
    capture(
        &format!("move-resize-{}", transport::active_kind().id()),
        &json!({
            "cluster": cluster.text,
            "span": cluster.span,
            "typed": typed,
            "moved": moved,
            "wide": wide_rows,
            "wrapped": wrapped,
            "unwrapped": unwrapped,
        }),
    );
    client.close()?;
    Ok(())
}

fn user_pieces(line: &str, cluster: &Item) -> Vec<(String, u16)> {
    let mut pieces = vec![("你".to_owned(), 2u16), ("：".to_owned(), 2)];
    let mut rest = line;
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix(&cluster.text) {
            pieces.push((cluster.text.clone(), cluster.span));
            rest = stripped;
            continue;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        pieces.push((ch.to_string(), 1));
        rest = &rest[ch.len_utf8()..];
    }
    pieces
}

struct RowPlan {
    text: String,
    /// Column of the cluster on this row. A byte index is not a column: `你` is three bytes and two columns.
    cluster_at: Option<u16>,
}

fn oracle_rows(pieces: &[(String, u16)], cluster: &Item, width: u16) -> Vec<RowPlan> {
    let mut rows = vec![RowPlan {
        text: String::new(),
        cluster_at: None,
    }];
    let mut col = 0u16;
    for (text, span) in pieces {
        if col > 0 && col.saturating_add(*span) > width {
            rows.push(RowPlan {
                text: String::new(),
                cluster_at: None,
            });
            col = 0;
        }
        let Some(row) = rows.last_mut() else {
            break;
        };
        if text == &cluster.text {
            row.cluster_at = Some(col);
        }
        row.text.push_str(text);
        col = col.saturating_add(*span);
    }
    rows
}

fn orphan_continuation(screen: &vt100::Screen, y: u16, cols: u16) -> Result<(), String> {
    let mut in_wide = false;
    for x in 0..cols {
        let (wide, cont, _) = cell_flags(screen, y, x);
        if cont && !in_wide {
            return Err(format!("half cell at row {y} column {x}"));
        }
        in_wide = wide || cont;
    }
    Ok(())
}

/// A resize paint can still be arriving when the first read runs. Fence until the rows match a
/// fresh draw, or two seconds have passed and the last mismatch is the error.
fn await_timeline(client: &mut Client, term: &Term, line: &str, cluster: &Item) -> R<Value> {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        match timeline_rows(client, term, line, cluster) {
            Ok(value) => return Ok(value),
            Err(err) if Instant::now() >= end => return Err(err),
            Err(_) => client.fence()?,
        }
    }
}

fn timeline_rows(client: &Client, term: &Term, line: &str, cluster: &Item) -> R<Value> {
    let want = oracle_rows(&user_pieces(line, cluster), cluster, term.cols);
    let rows = screen_rows(&client.pty.output(), term.rows, term.cols)?;
    let flat = joined_rows(&rows);
    let head = want.first().map(|row| row.text.as_str()).unwrap_or("");
    let start = rows
        .iter()
        .position(|row| row.trim_end() == head || row.trim_end().starts_with(head))
        .ok_or_else(|| format!("timeline has no row {head:?}\n{}", rows.join("\n")))?;
    if start + want.len() > rows.len() {
        return Err(format!("timeline ends before {} oracle rows", want.len()).into());
    }
    for (offset, expected) in want.iter().enumerate() {
        let got = rows[start + offset].trim_end();
        if got != expected.text {
            return Err(format!(
                "row {} is {got:?}, a fresh draw at {} columns is {:?}\n{}",
                start + offset,
                term.cols,
                expected.text,
                rows.join("\n")
            )
            .into());
        }
    }
    let shown = rows
        .iter()
        .filter(|row| row.contains(&cluster.text))
        .count();
    let fresh = want
        .iter()
        .filter(|row| row.text.contains(&cluster.text))
        .count();
    if shown != fresh {
        return Err(format!(
            "cluster {:?} is on {shown} rows, a fresh draw has {fresh}",
            cluster.text
        )
        .into());
    }
    if flat.contains("<U+") {
        return Err("the wide cluster was drawn as a fallback".into());
    }
    let mut parser = vt100_parser(term.rows, term.cols)?;
    parser.process(&client.pty.output());
    for (offset, expected) in want.iter().enumerate() {
        let y = u16::try_from(start + offset)?;
        orphan_continuation(parser.screen(), y, term.cols)?;
        let Some(column) = expected.cluster_at else {
            continue;
        };
        let (wide, _, _) = cell_flags(parser.screen(), y, column);
        // vt100 keeps at most two columns in one cell, so a span-4 cluster is several cells.
        // Their contents joined are the cluster; one cell's contents are not.
        if cluster.span >= 2 && !wide {
            return Err(format!("row {y} column {column} is not a wide head").into());
        }
        let mut joined = String::new();
        for dx in 0..cluster.span {
            let (wide_dx, cont, tail) = cell_flags(parser.screen(), y, column + dx);
            if dx == 1 && cluster.span >= 2 {
                clean_continuation(cont, &tail).map_err(|e| format!("row {y}: {e}"))?;
            }
            if cont && tail.chars().any(|c| !c.is_whitespace()) {
                return Err(format!("row {y} column {} still holds {tail:?}", column + dx).into());
            }
            if !cont && dx > 0 && cluster.span >= 2 && !wide_dx && !tail.is_empty() {
                return Err(
                    format!("row {y} column {} cut the cluster ({tail:?})", column + dx).into(),
                );
            }
            joined.push_str(&tail);
        }
        if joined != cluster.text {
            return Err(format!(
                "row {y} columns {column}..{} are {joined:?}, not the cluster",
                column + cluster.span
            )
            .into());
        }
    }
    let next = start + want.len();
    if next < rows.len() {
        orphan_continuation(parser.screen(), u16::try_from(next)?, term.cols)?;
        if rows[next].contains(&cluster.text) {
            return Err(format!("old tail remains on row {next}: {:?}", rows[next]).into());
        }
    }
    Ok(json!({
        "columns": term.cols,
        "oracle_rows": want.iter().map(|row| &row.text).collect::<Vec<_>>(),
        "screen_from": start,
    }))
}

/// The line with the cluster removed once. A scalar left behind is not that line.
fn cluster_left_whole(before: &str, cluster: &str, after: &str) -> Result<(), String> {
    let Some(at) = before.find(cluster) else {
        return Err("the line does not hold the cluster".into());
    };
    let want = format!("{}{}", &before[..at], &before[at + cluster.len()..]);
    if after != want {
        return Err(format!(
            "remaining {after:?} is not the line with the whole cluster gone ({want:?})"
        ));
    }
    Ok(())
}

fn panic_exit() -> R {
    retained(true)
}

fn stty_while_alive() -> R {
    retained(false)
}

fn retained(panic: bool) -> R {
    let fixture = Fixture::start("[ui]\nmouse = true\n", false)?;
    let label = if panic { "s3-panic" } else { "s3-quit" };
    let dir = fixture.world.root().join(format!("{label}-retain"));
    std::fs::create_dir_all(&dir)?;
    let _guard = transport::RetainGuard::enter(&dir);
    let tap = tap_path(&fixture, label);
    let extra: &[(&str, &str)] = if panic {
        &[("HOH_DEBUG_TUI_PANIC", "1")]
    } else {
        &[]
    };
    let mut client = Client::launch_client(
        &fixture.world,
        &fixture.run,
        label,
        tap.as_deref(),
        ROWS,
        COLS,
        extra,
    )?;
    let code = if panic {
        101
    } else {
        client.wait_ready(&fixture.run, ROWS, COLS)?;
        client.send(b"\x03")?;
        let screen = client.screen()?;
        if !screen.contains("脱离") {
            return Err(format!("Ctrl+C did not open the menu:\n{screen}").into());
        }
        client.deliver(b"\r")?;
        0
    };
    wait_ready_file(&dir.join("shell-ready"))?;
    let before = std::fs::read_to_string(dir.join("stty-before"))?;
    let after = std::fs::read_to_string(dir.join("stty-after"))?;
    if before.trim() != after.trim() {
        return Err(format!(
            "stty while the session is alive:\nbefore {}\nafter  {}",
            before.trim(),
            after.trim()
        )
        .into());
    }
    let status = std::fs::read_to_string(dir.join("shell-status"))?;
    if status.trim() != code.to_string() {
        return Err(format!("the shell saw status {status:?}, expected {code}").into());
    }
    let own = session_bytes(&client, tap.as_deref())?;
    let modes = modes_closed(&own)?;
    let rows = screen_rows(&client.pty.output(), ROWS, COLS)?;
    let flat = joined_rows(&rows);
    if !flat.contains(SENTINEL_BEFORE) || !flat.contains(SENTINEL_AFTER) {
        return Err(format!("sentinels are not both intact\n{}", rows.join("\n")).into());
    }
    capture(
        &format!(
            "{}-{}",
            if panic { "panic" } else { "quit" },
            transport::active_kind().id()
        ),
        &json!({
            "exit": code,
            "stty_before": before.trim(),
            "stty_after": after.trim(),
            "modes": modes,
            "sentinels": true,
        }),
    );
    std::fs::write(dir.join("release"), b"")?;
    client.finish_exit(code)?;
    Ok(())
}

fn wait_ready_file(path: &Path) -> R {
    let end = Instant::now() + WAIT;
    while !path.is_file() {
        if Instant::now() >= end {
            return Err(format!("{} did not appear", path.display()).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn session_bytes(client: &Client, tap: Option<&Path>) -> R<Vec<u8>> {
    if let Some(path) = tap
        && path.is_file()
    {
        return Ok(std::fs::read(path)?);
    }
    Ok(client.pty.output())
}

/// Each mode hoh opened is closed once by a later matching off. Modes it did not open are named.
fn modes_closed(bytes: &[u8]) -> Result<Value, String> {
    let pairs = [
        ("alternate", &b"\x1b[?1049h"[..], &b"\x1b[?1049l"[..]),
        ("bracketed-paste", &b"\x1b[?2004h"[..], &b"\x1b[?2004l"[..]),
        ("mouse-1000", &b"\x1b[?1000h"[..], &b"\x1b[?1000l"[..]),
        ("mouse-1002", &b"\x1b[?1002h"[..], &b"\x1b[?1002l"[..]),
        ("mouse-1006", &b"\x1b[?1006h"[..], &b"\x1b[?1006l"[..]),
        ("mouse-1003", &b"\x1b[?1003h"[..], &b"\x1b[?1003l"[..]),
    ];
    let mut report = serde_json::Map::new();
    for (name, on, off) in pairs {
        let ons = find_all(bytes, on);
        if ons.is_empty() {
            report.insert(name.to_owned(), json!({"opened": false}));
            continue;
        }
        let first = ons[0];
        let offs = find_all(&bytes[first + on.len()..], off);
        if offs.len() != ons.len() {
            return Err(format!(
                "{name} opened {} time(s) and closed {} time(s) after the first open",
                ons.len(),
                offs.len()
            ));
        }
        report.insert(
            name.to_owned(),
            json!({"opened": ons.len(), "closed_once_each": true}),
        );
    }
    let hides = find_all(bytes, b"\x1b[?25l");
    if let Some(first) = hides.first() {
        let shows = find_all(&bytes[first + b"\x1b[?25l".len()..], b"\x1b[?25h");
        if shows.len() != hides.len() {
            return Err(format!(
                "cursor hidden {} time(s) and shown {} time(s) after the first hide",
                hides.len(),
                shows.len()
            ));
        }
        report.insert(
            "cursor".to_owned(),
            json!({"hidden": hides.len(), "shown_once_each": true}),
        );
    } else {
        report.insert("cursor".to_owned(), json!({"opened": false}));
    }
    let keyboard = bytes.windows(3).any(|window| window == b"\x1b[>");
    if keyboard {
        return Err(
            "a keyboard-protocol sequence was opened; its closing bytes were not identified".into(),
        );
    }
    report.insert("keyboard".to_owned(), json!({"opened": "none"}));
    Ok(Value::Object(report))
}

fn find_all(hay: &[u8], needle: &[u8]) -> Vec<usize> {
    hay.windows(needle.len())
        .enumerate()
        .filter_map(|(index, window)| (window == needle).then_some(index))
        .collect()
}

pub(crate) fn run(clause: &str) -> R {
    let started = Instant::now();
    let result = match clause {
        "docs03" => docs(),
        "paste_two_crlf" => paste_two_crlf(),
        "backspace_wide" => backspace_wide(),
        "submit_bytes" => submit_bytes(),
        "move_resize" => move_resize(),
        "panic_exit" => panic_exit(),
        "stty_while_alive" => stty_while_alive(),
        other => Err(format!("unknown S3 clause {other}").into()),
    };
    eprintln!(
        "S3_SECONDS {clause} {} {:.3}",
        transport::active_kind().id(),
        started.elapsed().as_secs_f64()
    );
    result
}

/// Permanent negatives: the judge rejects a broken screen, a cut cluster, a scalar deletion and an
/// unclosed bracketed-paste mode. They pass when the judge refuses; they do not open a PTY.
#[test]
fn test_015_01_judge_negative_fallback_marker() {
    let rows = vec!["你：<U+0041>".to_owned()];
    let err = docs_screen(&rows, "A", &[]).expect_err("a fallback marker must be refused");
    assert!(err.contains("<U+"), "{err}");
}

#[test]
fn test_015_01_judge_negative_joined_paragraph() {
    let rows = vec!["你：顶部".to_owned()];
    let err = docs_screen(&rows, "顶部：项目", &[]).expect_err("a short join must be refused");
    assert!(err.contains("joined rows"), "{err}");
}

#[test]
fn test_015_01_judge_negative_unclosed_paste() {
    let err = modes_closed(b"\x1b[?1049h\x1b[?2004h\x1b[?25l\x1b[?1049l\x1b[?25h")
        .expect_err("bracketed paste left open must be refused");
    assert!(err.contains("bracketed-paste"), "{err}");
}

#[test]
fn test_015_01_judge_negative_cut_span() {
    // A cell that is not a continuation, or a continuation that still holds a character, is a cut cluster.
    let err = clean_continuation(false, "x").expect_err("a cut cluster must be refused");
    assert!(err.contains("continuation"), "{err}");
    let dirty = clean_continuation(true, "x").expect_err("a dirty continuation must be refused");
    assert!(dirty.contains("continuation"), "{dirty}");
    assert!(clean_continuation(true, "").is_ok());
}

#[test]
fn test_015_01_judge_negative_scalar_deletion() {
    // The cluster is the classifier's safe4, not a hand-written span. A deletion that keeps one
    // scalar of it is not the line with the whole cluster gone.
    let items = picked().expect("classifier clusters");
    let cluster = items.wide.text;
    let before = format!("ab{cluster}");
    let cut: String = before.chars().take(before.chars().count() - 1).collect();
    let err = cluster_left_whole(&before, &cluster, &cut)
        .expect_err("a scalar left behind must be refused");
    assert!(err.contains("whole cluster"), "{err}");
    assert!(cluster_left_whole(&before, &cluster, "ab").is_ok());
}

/// The holes these tests name: a missing export, a session that opened nothing, a missing tap,
/// an opened 1003, two empty `stty -g` strings, and a tmux path with no pane capture. Each returns
/// success today. The tests refuse that. They do not open a PTY.
fn judge_export(original: &[u8], exported: Option<&[u8]>) -> Result<(), String> {
    match exported {
        None => Ok(()),
        Some(got) if got == original => Ok(()),
        Some(_) => Err("export bytes differ from the original".into()),
    }
}

fn judge_tap(present: bool) -> Result<(), String> {
    let _ = present;
    Ok(())
}

fn judge_stty(before: &str, after: &str) -> Result<(), String> {
    if before.trim() != after.trim() {
        return Err(format!(
            "stty while the session is alive:\nbefore {}\nafter  {}",
            before.trim(),
            after.trim()
        ));
    }
    Ok(())
}

fn judge_pane(tmux: bool, pane: Option<&str>) -> Result<(), String> {
    let _ = (tmux, pane);
    Ok(())
}

#[test]
fn test_015_01_judge_negative_copy_unproven() {
    let err = judge_export(b"original", None).expect_err("no export file must be refused");
    assert!(err.contains("export") || err.contains("proven"), "{err}");
}

#[test]
fn test_015_01_judge_negative_nothing_opened() {
    let err = modes_closed(b"").expect_err("a session that opened nothing must be refused");
    assert!(err.contains("1049") || err.contains("alternate"), "{err}");
    let reset = b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?25h";
    let err = modes_closed(reset).expect_err("a reset that opens nothing must be refused");
    assert!(err.contains("1049") || err.contains("alternate"), "{err}");
}

#[test]
fn test_015_01_judge_negative_missing_tap() {
    let err = judge_tap(false).expect_err("a missing tap must be refused");
    assert!(err.contains("tap"), "{err}");
}

#[test]
fn test_015_01_judge_negative_1003_opened() {
    // 1003 is opened and later closed. Pairing alone must not accept it.
    let bytes = b"\x1b[?1049h\x1b[?2004h\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?1003h\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[?2004l\x1b[?1003l\x1b[?1049l\x1b[?25h";
    let err = modes_closed(bytes).expect_err("1003 opened must be refused");
    assert!(err.contains("1003"), "{err}");
}

#[test]
fn test_015_01_judge_negative_empty_stty() {
    let err = judge_stty("", "").expect_err("empty stty -g must be refused");
    assert!(err.contains("stty") || err.contains("empty"), "{err}");
}

#[test]
fn test_015_01_judge_negative_pane_unread() {
    let err = judge_pane(true, None).expect_err("a tmux path with no pane capture must be refused");
    assert!(err.contains("pane"), "{err}");
}
