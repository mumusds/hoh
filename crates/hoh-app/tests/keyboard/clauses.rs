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
/// Second line of the served block. The typed composer line has no LF and is not this block.
const COPY_TAIL: &str = "S3COPY2";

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
    let mut client = Client::launch_client(
        &fixture.world,
        &fixture.run,
        label,
        Some(&tap),
        rows,
        cols,
        &[],
    )?;
    client.wait_ready(&fixture.run, rows, cols)?;
    Ok(client)
}

/// Every path has a tap file. tmux fills it with `pipe-pane` before hoh starts. Direct and ssh
/// leave it for the test to fill from the pty after the shell is ready.
fn tap_path(fixture: &Fixture, label: &str) -> PathBuf {
    fixture.world.root().join(format!("{label}.tap"))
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
    let want_tmux = transport::active_kind().tmux();
    if want_tmux {
        let sup = client
            .supervision
            .as_ref()
            .ok_or("a tmux path has no supervision")?;
        if sup
            .tmux(&["set-option", "-w", "-t", "s3b:0", "window-size", "manual"])?
            .is_none()
        {
            return Err("a tmux path did not set the pane window-size".into());
        }
    } else if let Some(sup) = &client.supervision {
        let _ = sup.tmux(&["set-option", "-w", "-t", "s3b:0", "window-size", "manual"])?;
    }
    resize(client, term, rows, cols)?;
    if want_tmux {
        let sup = client
            .supervision
            .as_ref()
            .ok_or("a tmux path has no supervision")?;
        let state = sup
            .tmux(&[
                "display-message",
                "-p",
                "-t",
                "s3b:0.0",
                "#{pane_width} #{pane_height}",
            ])?
            .ok_or("a tmux path reported no pane size")?;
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
    // Once, after the outer screen matches: the pane's own rows, not another sample inside the wait.
    compare_pane(&client, term.rows, term.cols, |pane| {
        docs_screen(pane, &paragraph, &glyphs)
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
    // The typed line is not a copyable block. A `speaker=user` public.message whose input_id is
    // the local exchange is that exchange's row (crates/hoh-client/src/tui/tests.rs:1872). Copy
    // needs an anchored block (crates/hoh-client/src/tui/app/blocks.rs:4248). This scripted team
    // records no public.message (crates/hoh-app/tests/keyboard/mod.rs:112). The host serves an
    // assistant message instead; the typed half below is unchanged.
    let original = format!("{typed}\n{COPY_TAIL}");
    let fixture = Fixture::new()?;
    let block = serve_assistant_block(&fixture, &original)?;
    let mut client = open(&fixture, "s3-submit", ROWS, COLS)?;
    client.send(typed.as_bytes())?;
    assert_eq!(client.draft()?.as_bytes(), typed.as_bytes());
    client.no_bound_commands()?;
    client.send(b"\r")?;
    client.bound_count(1)?;
    fixture.sent(&typed, 1)?;
    let copy = prove_copy(&mut client, &fixture, &items, &original, &block)?;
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

/// An assistant `public.message` the host stores before the TUI attaches, so the backfill draws it.
fn serve_assistant_block(fixture: &Fixture, text: &str) -> R<String> {
    let attempt = fixture.attempt.first().ok_or("no developer attempt")?;
    let attempt_id = attempt["attempt_id"].as_str().ok_or("attempt_id")?;
    let epoch_text = fixture.world.query(&format!(
        "SELECT role_epoch FROM attempts WHERE attempt_id={}",
        super::quote(attempt_id)
    ))?;
    let epoch: i64 = epoch_text
        .parse()
        .map_err(|_| format!("role_epoch {epoch_text:?}"))?;
    if epoch <= 0 {
        return Err(format!("role_epoch {epoch} is not a live attempt").into());
    }
    let part = hoh_core::public_output::PublicPart {
        native_stream: "claude".into(),
        native_item_id: "s3-copy".into(),
        part: 0,
        received_offset: 0,
        block_key: "s3-copy".into(),
        stream: "text".into(),
        first_offset: 0,
        kind: hoh_core::public_output::PublicKind::Message,
        speaker: Some("assistant".into()),
        name: None,
        text: text.to_owned(),
        activity: None,
        model: None,
        usage: None,
        redacted: false,
        complete: true,
        frame_kind: None,
        count: None,
        withheld_bytes: None,
        input_id: None,
    };
    let host = fixture.host.as_ref().ok_or("host")?;
    let seq = fixture
        .runtime
        .block_on(host.store().record_public(attempt_id, epoch, part))
        .map_err(|e| format!("record_public: {e}"))?;
    if seq.is_none() {
        return Err("record_public wrote no event".into());
    }
    Ok(hoh_core::public_output::PublicPart::block_id(
        attempt_id, "claude", "s3-copy",
    ))
}

fn debug_json(client: &Client) -> R<Value> {
    Ok(serde_json::from_slice(&std::fs::read(&client.draft)?)?)
}

fn debug_block(client: &Client) -> R<String> {
    match debug_json(client)?.get("block").and_then(Value::as_str) {
        Some(id) => Ok(id.to_owned()),
        None => Ok(String::new()),
    }
}

fn screen_text(client: &Client, rows: u16, cols: u16) -> String {
    match screen_rows(&client.pty.output(), rows, cols) {
        Ok(lines) => lines.join("\n"),
        Err(error) => format!("the screen could not be read: {error}"),
    }
}

/// Focus the served block, require its drawn form on the screen, press `y`, and read the export.
fn prove_copy(
    client: &mut Client,
    fixture: &Fixture,
    items: &Picked,
    original: &str,
    block_id: &str,
) -> R<Value> {
    client.send(b"\t")?;
    let end = Instant::now() + WAIT;
    loop {
        let flat = screen_text(client, ROWS, COLS);
        if flat.contains("> 焦点 list") {
            break;
        }
        if Instant::now() >= end {
            return Err(format!("Tab did not focus the list\n{flat}").into());
        }
        client.fence()?;
    }
    let mut focused = false;
    for direction in [b"\x1b[B".as_slice(), b"\x1b[A".as_slice()] {
        for _ in 0..120 {
            let now = debug_block(client)?;
            if now == block_id {
                focused = true;
                break;
            }
            client.send(direction)?;
            let next = debug_block(client)?;
            if next == now && !now.is_empty() {
                break;
            }
        }
        if focused {
            break;
        }
    }
    if !focused {
        return Err(format!(
            "the served block {block_id} is not the list focus\n{}",
            screen_text(client, ROWS, COLS)
        )
        .into());
    }
    let layers = debug_json(client)?["block_layers"].to_string();
    if !layers.contains("expand") {
        client.send(b"\r")?;
    }
    let form = hoh_client::width::fallback(&items.fallback.text);
    let drawn_end = Instant::now() + WAIT;
    loop {
        let rows = screen_rows(&client.pty.output(), ROWS, COLS)?;
        let flat = joined_rows(&rows);
        let raw_left = flat.replace(&form, "");
        if flat.contains(&form)
            && flat.contains(&items.wide.text)
            && flat.contains(&items.combining.text)
            && flat.contains(COPY_TAIL)
            && !raw_left.contains(&items.fallback.text)
        {
            break;
        }
        if Instant::now() >= drawn_end {
            return Err(format!(
                "the served block is not drawn (fallback form {form:?}, tail {COPY_TAIL})\n{}",
                rows.join("\n")
            )
            .into());
        }
        client.fence()?;
    }
    client.send(b"y")?;
    let sha = world::sha256_hex(original.as_bytes());
    // The product publishes by rename onto this name (CR-028 D7). A temporary `.export-*.tmp`
    // is not the proof: reading it mid-write would compare a short file and fail a good copy.
    let path = fixture
        .world
        .project()
        .join(".hoh/exports")
        .join(format!("{sha}.txt"));
    let file_end = Instant::now() + WAIT;
    let bytes = loop {
        let flat = screen_text(client, ROWS, COLS);
        if path.is_file() {
            let got = std::fs::read(&path)?;
            judge_export(original.as_bytes(), Some(&got)).map_err(|e| {
                format!(
                    "{e}\noriginal {}\nexport   {}\n{flat}",
                    hex_bytes(original.as_bytes()),
                    hex_bytes(&got)
                )
            })?;
            if flat.contains("copied to file") && flat.contains(&sha) {
                break got;
            }
        }
        if Instant::now() >= file_end {
            let why = match judge_export(original.as_bytes(), None) {
                Err(error) => error,
                Ok(()) => "the copy was not proven".to_owned(),
            };
            return Err(format!("{why}\n{flat}").into());
        }
        client.fence()?;
    };
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("export file name")?;
    Ok(json!({
        "action": "list.copy",
        "key": "y",
        "block": block_id,
        "bytes": original.len(),
        "sha256": sha,
        "file": name,
        "original_hex": hex_bytes(original.as_bytes()),
        "export_hex": hex_bytes(&bytes),
    }))
}

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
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
    let before_col = cursor_column(&typed, "the typed cluster")?;
    let after_col = cursor_column(&moved, "the moved cluster")?;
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
        .filter(|text| !text.is_empty())
        .ok_or("the wide oracle row is empty")?;
    wait_echo(&mut client, &term, &wide_head)?;
    let wide_rows = await_timeline(&mut client, &term, &line, cluster)?;
    // Narrower than the line (68 columns) and different from the wide size, so the pane changes.
    resize_pinned(&mut client, &mut term, ROWS, 40)?;
    let wrapped = await_timeline(&mut client, &term, &line, cluster)?;
    let wrapped_len = wrapped["oracle_rows"]
        .as_array()
        .ok_or("wrapped oracle_rows is missing")?
        .len();
    if wrapped_len < 2 {
        return Err(format!("the line did not wrap at {} columns: {wrapped}", term.cols).into());
    }
    // Once, after the outer rows match. Not the 100-column state and not inside the wait.
    pane_timeline(&client, &term, &line, cluster)?;
    resize_pinned(&mut client, &mut term, WIDE_ROWS, WIDE_COLS)?;
    let unwrapped = await_timeline(&mut client, &term, &line, cluster)?;
    pane_timeline(&client, &term, &line, cluster)?;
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
    let head = match want.first() {
        Some(row) if !row.text.is_empty() => row.text.as_str(),
        _ => return Err("the oracle has no head row".into()),
    };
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

/// The application's session on the active path under a shell that outlives it.
struct Retained {
    client: Client,
    _guard: transport::RetainGuard,
    dir: PathBuf,
    tap: PathBuf,
    /// Last: the host outlives the client.
    fixture: Fixture,
}

impl Retained {
    fn open(panic: bool) -> R<Self> {
        let fixture = Fixture::start("[ui]\nmouse = true\n", false)?;
        let label = if panic { "s3-panic" } else { "s3-quit" };
        let dir = fixture.world.root().join(format!("{label}-retain"));
        std::fs::create_dir_all(&dir)?;
        let guard = transport::RetainGuard::enter(&dir);
        let tap = tap_path(&fixture, label);
        let extra: &[(&str, &str)] = if panic {
            &[("HOH_DEBUG_TUI_PANIC", "1")]
        } else {
            &[]
        };
        let client = Client::launch_client(
            &fixture.world,
            &fixture.run,
            label,
            Some(&tap),
            ROWS,
            COLS,
            extra,
        )?;
        Ok(Self {
            client,
            _guard: guard,
            dir,
            tap,
            fixture,
        })
    }

    /// hoh ends as asked for; the shell above it has said so.
    fn ended(&mut self, panic: bool) -> R {
        if !panic {
            self.client.wait_ready(&self.fixture.run, ROWS, COLS)?;
            held("running")?;
            self.client.send(b"\x03")?;
            let screen = self.client.screen()?;
            if !screen.contains("脱离") {
                return Err(format!("Ctrl+C did not open the menu:\n{screen}").into());
            }
            self.client.leave(b"\r")?;
        }
        wait_ready_file(&self.dir.join("shell-ready"))?;
        held("waiting")
    }
}

/// For the tests that end this process from outside (`tui_matrix.rs`): at the moment they name the clause says that it is
/// there and stays there. They end it; nobody else sets the variable.
fn held(moment: &str) -> R {
    if std::env::var_os("HOH_T07S3_HOLD").is_none_or(|at| at != moment) {
        return Ok(());
    }
    std::fs::write(std::env::temp_dir().join("held"), moment)?;
    std::thread::sleep(Duration::from_secs(60));
    Err(format!("held at {moment:?} and nobody ended this test").into())
}

fn retained(panic: bool) -> R {
    let mut session = Retained::open(panic)?;
    session.ended(panic)?;
    let Retained {
        client, dir, tap, ..
    } = &mut session;
    let code = if panic { 101 } else { 0 };
    let before = std::fs::read_to_string(dir.join("stty-before"))?;
    let after = std::fs::read_to_string(dir.join("stty-after"))?;
    judge_stty(&before, &after)?;
    let status = std::fs::read_to_string(dir.join("shell-status"))?;
    if status.trim() != code.to_string() {
        return Err(format!("the shell saw status {status:?}, expected {code}").into());
    }
    // DIRECT_PY (transport.rs) execs hoh onto this pty, and launch_direct ignores paths.tap.
    // On direct and ssh those bytes are the session; write them once. A tmux path already
    // has the pipe-pane file and must not be overwritten with the outer client's bytes.
    if !transport::active_kind().tmux() {
        std::fs::write(&tap, client.pty.output())?;
    }
    let own = session_bytes(tap)?;
    let modes = modes_closed(&own)?;
    let rows = screen_rows(&client.pty.output(), ROWS, COLS)?;
    let flat = joined_rows(&rows);
    judge_sentinels(&flat).map_err(|e| format!("{e}\n{}", rows.join("\n")))?;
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

/// The tap file only. A missing file is an error at once. A present file is read once it contains
/// the alternate-screen leave (`terminal.rs` `close`, `?1049l`), or the wait ends with the size.
fn missing_tap_error() -> Box<dyn std::error::Error> {
    match judge_tap(false) {
        Err(error) => error.into(),
        Ok(()) => "a missing tap was accepted".into(),
    }
}

fn session_bytes(path: &Path) -> R<Vec<u8>> {
    if !path.is_file() {
        return Err(missing_tap_error());
    }
    let end = Instant::now() + WAIT;
    loop {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(missing_tap_error());
            }
            Err(error) => return Err(error.into()),
        };
        if !bytes.is_empty() && !find_all(&bytes, b"\x1b[?1049l").is_empty() {
            return Ok(bytes);
        }
        if Instant::now() >= end {
            return Err(format!(
                "the pane tap never closed the alternate screen ({} bytes, {})",
                bytes.len(),
                path.display()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Modes this configuration opens (`terminal.rs` `open_with`, mouse on): 1049, then 2004, then
/// 1000, 1002, 1006. Each is opened at least once and closed the same number of times after that
/// open. 1003 is never opened. Nothing of those modes follows the last close. Bracketed paste is
/// judged before the mouse modes so an unclosed 2004 is still that error.
fn modes_closed(bytes: &[u8]) -> Result<Value, String> {
    let opens_1003 = find_all(bytes, b"\x1b[?1003h");
    if !opens_1003.is_empty() {
        return Err(format!(
            "1003 opened {} time(s); this configuration never opens it",
            opens_1003.len()
        ));
    }
    let required = [
        ("alternate", "1049"),
        ("bracketed-paste", "2004"),
        ("mouse-1000", "1000"),
        ("mouse-1002", "1002"),
        ("mouse-1006", "1006"),
    ];
    let mut report = serde_json::Map::new();
    let mut first_open = Vec::new();
    let mut last_close_end = 0usize;
    for (name, mode) in required {
        let on = format!("\x1b[?{mode}h").into_bytes();
        let off = format!("\x1b[?{mode}l").into_bytes();
        let ons = find_all(bytes, &on);
        if ons.is_empty() {
            return Err(format!("{name} ({mode}) was not opened"));
        }
        let first = ons[0];
        first_open.push(first);
        let offs = find_all(&bytes[first + on.len()..], &off);
        if offs.len() != ons.len() {
            return Err(format!(
                "{name} opened {} time(s) and closed {} time(s) after the first open",
                ons.len(),
                offs.len()
            ));
        }
        let Some(last) = offs.last().copied() else {
            return Err(format!("{name} opened and its close was not found"));
        };
        let end = first + on.len() + last + off.len();
        last_close_end = last_close_end.max(end);
        report.insert(
            name.to_owned(),
            json!({"opened": ons.len(), "closed_once_each": true}),
        );
    }
    for pair in first_open.windows(2) {
        if pair[0] >= pair[1] {
            return Err(format!(
                "modes opened out of order (1049, 2004, 1000, 1002, 1006): {first_open:?}"
            ));
        }
    }
    let tail = &bytes[last_close_end..];
    for mode in ["1049", "2004", "1000", "1002", "1006", "1003"] {
        let on = format!("\x1b[?{mode}h").into_bytes();
        let off = format!("\x1b[?{mode}l").into_bytes();
        if !find_all(tail, &on).is_empty() || !find_all(tail, &off).is_empty() {
            return Err(format!(
                "session mode {mode} continues after the last close"
            ));
        }
    }
    let hides = find_all(bytes, b"\x1b[?25l");
    if !hides.is_empty() {
        let first = hides[0];
        let shows = find_all(&bytes[first + b"\x1b[?25l".len()..], b"\x1b[?25h");
        if shows.len() != hides.len() {
            return Err(format!(
                "cursor hidden {} time(s) and shown {} time(s) after the first hide",
                hides.len(),
                shows.len()
            ));
        }
    }
    report.insert("cursor_hides".to_owned(), json!(hides.len()));
    if bytes.windows(3).any(|window| window == b"\x1b[>") {
        return Err(
            "a keyboard-protocol sequence was opened; its closing bytes were not identified".into(),
        );
    }
    report.insert("keyboard".to_owned(), json!({"opened": "none"}));
    Ok(Value::Object(report))
}

fn cursor_column(value: &Value, what: &str) -> R<u64> {
    value["cursor_after_bytes"]
        .get(1)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{what} has no cursor column").into())
}

fn compare_pane(
    client: &Client,
    rows: u16,
    cols: u16,
    check: impl FnOnce(&[String]) -> Result<(), String>,
) -> R {
    let captured = super::tmux::capture_pane(client)
        .map_err(|error| format!("{error}\nouter:\n{}", screen_text(client, rows, cols)))?;
    let preview = captured
        .as_ref()
        .and_then(|lines| lines.first().map(String::as_str));
    judge_pane(transport::active_kind().tmux(), preview)?;
    let Some(lines) = captured else {
        return Ok(());
    };
    check(&lines).map_err(|error| -> Box<dyn std::error::Error> {
        format!(
            "{error}\nouter:\n{}\npane:\n{}",
            screen_text(client, rows, cols),
            lines.join("\n")
        )
        .into()
    })
}

fn pane_timeline(client: &Client, term: &Term, line: &str, cluster: &Item) -> R {
    compare_pane(client, term.rows, term.cols, |rows| {
        oracle_text(rows, line, cluster, term.cols)
    })
}

fn oracle_text(rows: &[String], line: &str, cluster: &Item, cols: u16) -> Result<(), String> {
    let want = oracle_rows(&user_pieces(line, cluster), cluster, cols);
    let head = match want.first() {
        Some(row) if !row.text.is_empty() => row.text.as_str(),
        _ => return Err("the oracle has no head row".into()),
    };
    let start = rows
        .iter()
        .position(|row| row.trim_end() == head || row.trim_end().starts_with(head))
        .ok_or_else(|| format!("pane has no row {head:?}\n{}", rows.join("\n")))?;
    if start + want.len() > rows.len() {
        return Err(format!("pane ends before {} oracle rows", want.len()));
    }
    for (offset, expected) in want.iter().enumerate() {
        let got = rows[start + offset].trim_end();
        if got != expected.text {
            return Err(format!(
                "pane row {} is {got:?}, a fresh draw at {cols} columns is {:?}",
                start + offset,
                expected.text
            ));
        }
    }
    let flat = joined_rows(rows);
    if flat.contains("<U+") {
        return Err("the wide cluster was drawn as a fallback on the pane".into());
    }
    if !flat.contains(&cluster.text) {
        return Err("the pane cut the cluster".into());
    }
    Ok(())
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

/// A copy is proven only by the export's bytes. No file, or any other bytes, is a failure.
fn judge_export(original: &[u8], exported: Option<&[u8]>) -> Result<(), String> {
    let Some(got) = exported else {
        return Err("no export file; the copy is not proven".into());
    };
    if got != original {
        return Err(format!(
            "export is {} bytes, the original is {} bytes",
            got.len(),
            original.len()
        ));
    }
    Ok(())
}

fn judge_tap(present: bool) -> Result<(), String> {
    if present {
        Ok(())
    } else {
        Err("the pane tap is missing".into())
    }
}

fn judge_stty(before: &str, after: &str) -> Result<(), String> {
    let before = before.trim();
    let after = after.trim();
    if before.is_empty() || after.is_empty() {
        return Err(format!(
            "stty -g is empty:\nbefore {before:?}\nafter  {after:?}"
        ));
    }
    if before != after {
        return Err(format!(
            "stty while the session is alive:\nbefore {before}\nafter  {after}"
        ));
    }
    Ok(())
}

fn judge_pane(tmux: bool, pane: Option<&str>) -> Result<(), String> {
    if tmux && pane.is_none() {
        return Err("a tmux path has no pane capture".into());
    }
    Ok(())
}

fn judge_sentinels(text: &str) -> Result<(), String> {
    let before: Vec<usize> = text
        .match_indices(SENTINEL_BEFORE)
        .map(|(at, _)| at)
        .collect();
    let after: Vec<usize> = text
        .match_indices(SENTINEL_AFTER)
        .map(|(at, _)| at)
        .collect();
    if before.len() != 1 || after.len() != 1 || before[0] >= after[0] {
        return Err(format!(
            "sentinels before {} at {before:?}, after {} at {after:?}; want one each, before then after",
            before.len(),
            after.len()
        ));
    }
    Ok(())
}

#[test]
fn test_015_01_judge_negative_copy_unproven() {
    let err = judge_export(b"original", None).expect_err("no export file must be refused");
    assert!(err.contains("export") || err.contains("proven"), "{err}");
    let drawn = judge_export(b"A", Some(b"<U+0041>")).expect_err("drawn text must be refused");
    assert!(drawn.contains("bytes"), "{drawn}");
    assert!(judge_export(b"A", Some(b"A")).is_ok());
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
    let missing = session_bytes(Path::new("t07s3f1-no-tap-file")).expect_err("a missing tap file");
    assert!(missing.to_string().contains("tap"), "{missing}");
    assert!(judge_tap(true).is_ok());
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
    let blank = judge_stty("  ", "  ").expect_err("blank stty -g must be refused");
    assert!(blank.contains("empty"), "{blank}");
    assert!(judge_stty("500", "500").is_ok());
}

#[test]
fn test_015_01_judge_negative_pane_unread() {
    let err = judge_pane(true, None).expect_err("a tmux path with no pane capture must be refused");
    assert!(err.contains("pane"), "{err}");
    assert!(judge_pane(false, None).is_ok());
    assert!(judge_pane(true, Some("row")).is_ok());
}

#[test]
fn test_015_01_judge_negative_sentinel_count() {
    let none = judge_sentinels("").expect_err("missing sentinels must be refused");
    assert!(none.contains("sentinels"), "{none}");
    let twice = format!("{SENTINEL_BEFORE}\n{SENTINEL_BEFORE}\n{SENTINEL_AFTER}");
    let err = judge_sentinels(&twice).expect_err("a repeated sentinel must be refused");
    assert!(err.contains("sentinels"), "{err}");
    let reversed = format!("{SENTINEL_AFTER}\n{SENTINEL_BEFORE}");
    let order = judge_sentinels(&reversed).expect_err("sentinel order must be refused");
    assert!(order.contains("sentinels"), "{order}");
    assert!(judge_sentinels(&format!("{SENTINEL_BEFORE}\n{SENTINEL_AFTER}")).is_ok());
}

/// S3-11: hoh has left the screen before the shell above it has said its last word, and both arrive here later than the
/// shell's `shell-ready`. What is judged ends with that word.
#[test]
fn t07s4b2c_the_session_ends_with_the_shell_s_last_word() -> R {
    let dir = tempfile::tempdir()?;
    let tap = dir.path().join("late.tap");
    let left = format!("{SENTINEL_BEFORE}\r\n\x1b[?1049h\x1b[?1049l");
    std::fs::write(&tap, &left)?;
    let rest = format!("\x1b[?2004h{SENTINEL_AFTER}\r\n");
    let late = {
        let (tap, rest) = (tap.clone(), rest.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            std::fs::write(&tap, format!("{left}{rest}"))
        })
    };
    let got = session_bytes(&tap)?;
    late.join().map_err(|_| "the late writer")??;
    let said = String::from_utf8_lossy(&got);
    assert!(said.ends_with(&rest), "judged before the end: {said:?}");
    Ok(())
}

/// S3-1: a clause that fails while the shell waits for `release` ends that shell itself. Without it the client's drop
/// waits two seconds for a shell nobody releases, then KILLs the wrapper.
pub(crate) fn failing_clause_ends_its_shell() -> R {
    let mut session = Retained::open(false)?;
    session.ended(false)?;
    let began = Instant::now();
    drop(session);
    let took = began.elapsed();
    eprintln!("S3_FAILING_CLAUSE {:.3}", took.as_secs_f64());
    if took >= Duration::from_secs(2) {
        return Err(format!("a clause that failed took {took:?} to end its session").into());
    }
    Ok(())
}
