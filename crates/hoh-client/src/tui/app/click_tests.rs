//! M4-T07 S3c: click and double-click hit-testing (ADR-014 decision 5; CR-028 section 4 "鼠标单击选择、双击展开";
//! lead rulings Q1-Q5 on `.hoh-dev/self-tests/m4t07/s3c/plan.md`). The frame planner's hit map against the painted
//! buffer, the double-click rule, the routing table (a Timeline list row: a click is Up/Down's Select, a double click
//! Enter's detail; everything else does nothing) and, over every layer, ADR-014 decision 5's invariants with
//! DC-T06S5-RO I1-I3. No TEST id: these are the slice's self-tests (no test_012_01_* or test_015_02_* name).
use super::click::{Click, ClickPairs, DOUBLE_CLICK, PressKey, Target};
use super::*;
use crate::timeline::TimelineFold;
use crate::timeline::detail::DetailQuery;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::MouseButton;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

/// The draw clock of every frame here, so two draws of one state are the same frame.
const EPOCH: u64 = 1_800_000_000;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn with(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// The palette's row for `action`, as the user opens it: Ctrl+P, Down to the row, Enter.
fn palette_keys(action: Action) -> Vec<KeyEvent> {
    let row = ACTIONS
        .iter()
        .position(|a| *a == action)
        .unwrap_or_else(|| panic!("{action:?} is a palette row"));
    let mut keys = vec![with(KeyCode::Char('p'), KeyModifiers::CONTROL)];
    keys.extend(std::iter::repeat_n(key(KeyCode::Down), row));
    keys.push(key(KeyCode::Enter));
    keys
}

/// Draw one frame of `width` x `height`; its rows as text, the placeholder cell after a wide character skipped.
fn draw(app: &App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|f| app.draw_at(f, EPOCH)).expect("draw");
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < width {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += u16::try_from(symbol.width().max(1)).unwrap_or(1);
            }
            row
        })
        .collect()
}

fn event(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

/// One mouse event delivered at `at`: the double-click rule's clock, injected at the one input entry.
fn mouse_at(app: &mut App, event: MouseEvent, at: Instant) {
    app.dispatch(Input::Mouse(event, at));
}

fn press(app: &mut App, column: u16, row: u16, at: Instant) {
    mouse_at(
        app,
        event(MouseEventKind::Down(MouseButton::Left), column, row),
        at,
    );
}

fn release(app: &mut App, column: u16, row: u16, at: Instant) {
    mouse_at(
        app,
        event(MouseEventKind::Up(MouseButton::Left), column, row),
        at,
    );
}

/// A press and its release 30 ms later.
fn single(app: &mut App, column: u16, row: u16, at: Instant) {
    press(app, column, row, at);
    release(app, column, row, at + ms(30));
}

/// Two press/release pairs, the second press 100 ms after the first, as a terminal reports a double click.
fn double(app: &mut App, column: u16, row: u16, at: Instant) {
    single(app, column, row, at);
    single(app, column, row, at + ms(100));
}

/// The block words of the Timeline fixture: `kindKx` and `bKtJJ` both name block K.
fn word_block(word: &str) -> Option<usize> {
    if let Some(k) = word.strip_prefix("kind").and_then(|w| w.strip_suffix('x')) {
        return k.parse().ok();
    }
    let (k, j) = word.strip_prefix('b')?.split_once('t')?;
    j.parse::<u32>().ok()?;
    k.parse().ok()
}

fn row_blocks(row: &str) -> BTreeSet<usize> {
    row.split_whitespace().filter_map(word_block).collect()
}

fn block_id(k: usize) -> String {
    format!("id-{k}")
}

/// An attached Run with the Workspace draft `hi` (armed, or disarmed by an Esc) and one history entry, then the
/// Timeline entered from the palette with one read of `words.len()` Project blocks: block K (from 1) has id `id-K`,
/// seq K, kind `kindKx` and `words[K-1]` summary words `bKtJJ`. The newest block is selected
/// (id-N for N blocks).
fn timeline(dir: &std::path::Path, armed: bool, words: &[usize]) -> App {
    let mut history = History::load(dir);
    history.append("earlier entry").expect("history entry");
    let mut app = App::new("demo".to_owned(), history).with_global_root(None);
    app.attach("R", "RUNNING");
    for c in "hi".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    if !armed {
        app.key(key(KeyCode::Esc));
    }
    assert_eq!(app.submit_guard.armed(), armed, "the start's guard");
    for k in palette_keys(Action::Timeline) {
        app.key(k);
    }
    assert!(app.timeline_active(), "the palette row opens the Timeline");
    let query = app
        .take_pending_timeline_read()
        .expect("the Timeline reads on entry");
    let items: Vec<serde_json::Value> = words
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let k = i + 1;
            let summary: Vec<String> = (1..=*n).map(|j| format!("b{k}t{j:02}")).collect();
            serde_json::json!({
                "block_id": block_id(k), "seq": k, "kind": format!("kind{k}x"), "run_id": "R",
                "iteration_id": null, "role": null, "attempt_id": null, "session_id": null,
                "spec_id": null, "candidate_id": null, "role_epoch": null,
                "summary": summary.join(" "), "refs": []
            })
        })
        .collect();
    let page: hoh_core::persistence::TimelinePage = serde_json::from_value(serde_json::json!({
        "watermark": words.len(), "next_cursor": null, "items": items
    }))
    .expect("timeline page");
    let fold = TimelineFold::from_snapshot(&[page]).expect("fold");
    app.apply_timeline_read(&query, Ok(fold));
    assert!(app.take_requests().is_empty(), "the setup posts nothing");
    assert_eq!(app.stack, vec![Layer::Body], "the Timeline's own stack");
    let newest = block_id(words.len());
    assert_eq!(anchor(&app).as_deref(), Some(newest.as_str()));
    app.closed_sinks.borrow_mut().clear();
    app
}

/// The selected Timeline block.
fn anchor(app: &App) -> Option<String> {
    app.timeline_block_state()
        .anchor()
        .map(|a| a.block_id.clone())
}

/// The block whose detail is open.
fn detail(app: &App) -> Option<String> {
    app.timeline_block_state()
        .fullscreen_block()
        .map(str::to_owned)
}

/// The detail reads the worker would make now, each answered at once; how many there were.
fn gets(app: &mut App) -> usize {
    let mut n = 0;
    while let Some(query) = app.take_pending_timeline_detail() {
        assert_eq!(
            query,
            DetailQuery {
                run_id: "R".to_owned()
            }
        );
        app.apply_timeline_detail(&query, Err("offline".to_owned()));
        n += 1;
    }
    n
}

/// The hit map of the frame just drawn, against the rows it painted: every hit is one whole row of `main`; a row of
/// `main` has a hit exactly when it shows words of a block, and then one hit, naming that block. Returns each painted
/// block row as (row, block), top to bottom.
fn painted_rows(app: &App, rows: &[String], what: &str) -> Vec<(u16, usize)> {
    let frame = app.frame_body.borrow();
    let main = frame.main;
    for (rect, id) in &frame.hits {
        assert_eq!(
            (rect.x, rect.width, rect.height),
            (main.x, main.width, 1),
            "{what}: the hit of {id} is not one row of main {main:?}: {rect:?}"
        );
        assert!(
            rect.y >= main.y && rect.y < main.bottom(),
            "{what}: the hit of {id} is outside main {main:?}: {rect:?}"
        );
    }
    let mut painted = Vec::new();
    for (y, row) in rows.iter().enumerate() {
        let y = u16::try_from(y).expect("row");
        let shown = row_blocks(row);
        let hits: Vec<&String> = frame
            .hits
            .iter()
            .filter(|(rect, _)| rect.y == y)
            .map(|(_, id)| id)
            .collect();
        if y >= main.y && y < main.bottom() && !shown.is_empty() {
            assert_eq!(shown.len(), 1, "{what}: row {y} shows two blocks: {row}");
            let k = *shown.first().expect("one block");
            assert_eq!(
                hits,
                [&block_id(k)],
                "{what}: row {y} shows block {k}: `{row}`"
            );
            painted.push((y, k));
        } else {
            assert!(
                hits.is_empty(),
                "{what}: row {y} shows no block but has hits {hits:?}: `{row}`"
            );
        }
    }
    painted
}

/// The first painted row of block `k`.
fn row_of(painted: &[(u16, usize)], k: usize) -> u16 {
    painted
        .iter()
        .find(|(_, block)| *block == k)
        .map(|(y, _)| *y)
        .unwrap_or_else(|| panic!("block {k} is not painted: {painted:?}"))
}

/// Every cell of `rect`, left to right, top to bottom.
fn rect_cells(rect: ratatui::layout::Rect) -> Vec<(u16, u16)> {
    let mut cells = Vec::new();
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            cells.push((x, y));
        }
    }
    cells
}

/// The rects of the standard, compact and narrow frames are the rows each painted: column 0 and the last column of
/// every painted row hit its block, and no other row hits anything. A 160-column frame with 分屏 on is three
/// columns: the hit map stays on the first, and every cell of the other two is nothing (a click there selects
/// nothing).
#[test]
fn s3c_hit_map_rects_are_the_painted_rows_standard_compact_and_narrow() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = timeline(dir.path(), true, &[3, 3, 40, 3, 3, 3]);
    for (width, height, class) in [
        (120, 32, FrameClass::Standard),
        (79, 24, FrameClass::Compact),
        (40, 12, FrameClass::Compact),
    ] {
        let what = format!("{width}x{height}");
        let rows = draw(&app, width, height);
        assert_eq!(app.frame_body.borrow().class, class, "{what}");
        let painted = painted_rows(&app, &rows, &what);
        let blocks: BTreeSet<usize> = painted.iter().map(|(_, k)| *k).collect();
        assert!(
            blocks.len() >= 3 && painted.iter().filter(|(_, k)| *k == 3).count() >= 2,
            "{what}: the frame paints three blocks and two rows of the long one: {painted:?}\n{}",
            rows.join("\n")
        );
        for (y, k) in &painted {
            for x in [0, width - 1] {
                assert_eq!(
                    app.hit(x, *y),
                    Target::Block(block_id(*k)),
                    "{what}: ({x}, {y})"
                );
            }
        }
    }
    // 160 columns and 分屏: three columns. The side columns are not `main`, so none of their cells is a block, and a
    // click there does not select one (S3C-R-101; a hit map as wide as the whole body would).
    let mut split = timeline(dir.path(), true, &[3, 3, 40, 3, 3, 3]);
    for k in palette_keys(Action::Split) {
        assert_eq!(split.key(k), None);
    }
    let rows = draw(&split, 160, 32);
    let (main, extras) = {
        let frame = split.frame_body.borrow();
        assert_eq!(frame.class, FrameClass::Standard, "160x32");
        (
            frame.main,
            frame
                .extras
                .iter()
                .map(|(rect, _)| *rect)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        extras.len(),
        2,
        "160x32 with 分屏 is three columns: {extras:?}"
    );
    assert!(
        extras
            .iter()
            .all(|rect| rect.x >= main.right() && rect.width > 0),
        "side columns sit past main {main:?}: {extras:?}"
    );
    let side: Vec<(u16, u16)> = extras.iter().copied().flat_map(rect_cells).collect();
    assert!(side.len() > 64, "the side columns have cells: {extras:?}");
    for (x, y) in &side {
        assert_eq!(
            split.hit(*x, *y),
            Target::Nothing,
            "side column ({x}, {y}) main={main:?}"
        );
    }
    let selected = anchor(&split);
    let mut at = Instant::now();
    for (x, y) in &side {
        at += ms(1000);
        single(&mut split, *x, *y, at);
    }
    assert_eq!(anchor(&split), selected, "a click in a side column");
    assert_eq!(detail(&split), None, "a click in a side column");
    assert_eq!(gets(&mut split), 0, "a click in a side column");
    let _ = painted_rows(&split, &rows, "160x32 split");
}

/// A 1×1 frame (and any frame without a body row) paints no block row and has no hit; a click there does nothing.
#[test]
fn s3c_hit_map_is_empty_on_a_one_by_one_frame() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline(dir.path(), true, &[3, 3, 3]);
    let _ = draw(&app, 120, 32);
    assert_eq!(
        app.frame_body.borrow().hits.len(),
        3,
        "a frame with a body has the rows' hits"
    );
    for (width, height) in [(1, 1), (100, 1), (1, 20)] {
        let _ = draw(&app, width, height);
        assert!(
            app.frame_body.borrow().hits.is_empty(),
            "{width}x{height}: {:?}",
            app.frame_body.borrow().hits
        );
        let before = app.timeline_block_state().clone();
        double(&mut app, 0, 0, Instant::now());
        assert_eq!(app.timeline_block_state(), &before, "{width}x{height}");
        assert_eq!(gets(&mut app), 0);
    }
}

/// A scrolled body: the hit map is the window's rows only, and a block the window cuts has hits for its visible rows
/// alone; a click on such a row selects that block.
#[test]
fn s3c_hit_map_follows_the_scrolled_window_and_a_partly_visible_block() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline(dir.path(), true, &[15; 30]);
    let (width, height) = (100, 16);
    let mut partly = None;
    let mut windows = BTreeSet::new();
    for step in 0..8 {
        let rows = draw(&app, width, height);
        let what = format!("page-up {step}");
        let painted = painted_rows(&app, &rows, &what);
        assert!(
            !painted.is_empty(),
            "{what}: no block row\n{}",
            rows.join("\n")
        );
        windows.insert(painted.clone());
        // A block's 16 words (its kind and 15 summary words) all on screen, or only some.
        for k in painted.iter().map(|(_, k)| *k).collect::<BTreeSet<_>>() {
            let words: usize = painted
                .iter()
                .filter(|(_, b)| *b == k)
                .map(|(y, _)| {
                    rows[usize::from(*y)]
                        .split_whitespace()
                        .filter(|w| word_block(w) == Some(k))
                        .count()
                })
                .sum();
            if words < 16 && partly.is_none() {
                let y = row_of(&painted, k);
                partly = Some((step, k, y));
                let at = Instant::now();
                single(&mut app, 7, y, at);
                assert_eq!(
                    anchor(&app),
                    Some(block_id(k)),
                    "{what}: a click on the cut block {k}"
                );
                assert_eq!(gets(&mut app), 0);
            }
        }
        assert_eq!(app.key(key(KeyCode::PageUp)), None);
    }
    assert!(windows.len() >= 3, "PageUp moved the window: {windows:?}");
    assert!(partly.is_some(), "no window cut a block");
}

/// Over the Timeline list, a palette, the detach menu or the status page that covers the body takes every click
/// inside the cover: the hit is that layer, nothing is selected, the layer stays open; once it is closed the same
/// cell selects its row again.
#[test]
fn s3c_click_under_a_covering_layer_goes_to_the_layer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline(dir.path(), true, &[3, 3, 3, 3, 3, 3]);
    let rows = draw(&app, 120, 32);
    let painted = painted_rows(&app, &rows, "list");
    let y = row_of(&painted, 4);
    let mut at = Instant::now();
    for (layer, open) in [
        (
            Layer::Palette,
            vec![with(KeyCode::Char('p'), KeyModifiers::CONTROL)],
        ),
        (
            Layer::Detach,
            vec![with(KeyCode::Char('c'), KeyModifiers::CONTROL)],
        ),
        (Layer::Status, Vec::new()),
    ] {
        if open.is_empty() {
            app.apply_action(Action::Status);
        }
        for k in open {
            assert_eq!(app.key(k), None);
        }
        assert_eq!(app.stack.last(), Some(&layer), "{layer:?}: opened");
        let _ = draw(&app, 120, 32);
        assert_eq!(app.frame_body.borrow().covered_by, Some(layer), "{layer:?}");
        for x in [0, 60, 119] {
            assert_eq!(app.hit(x, y), Target::Layer(layer), "{layer:?} ({x}, {y})");
            at += ms(1000);
            single(&mut app, x, y, at);
            at += ms(1000);
            double(&mut app, x, y, at);
        }
        assert_eq!(anchor(&app).as_deref(), Some("id-6"), "{layer:?}");
        assert_eq!(app.stack.last(), Some(&layer), "{layer:?} stays open");
        assert_eq!(gets(&mut app), 0, "{layer:?}");
        assert!(app.take_requests().is_empty(), "{layer:?}");
        assert_eq!(app.key(key(KeyCode::Esc)), None);
        assert_eq!(app.stack, vec![Layer::Body], "{layer:?}: Esc closed it");
        let _ = draw(&app, 120, 32);
        assert_eq!(app.frame_body.borrow().covered_by, None, "{layer:?}");
    }
    at += ms(1000);
    single(&mut app, 60, y, at);
    assert_eq!(anchor(&app).as_deref(), Some("id-4"), "the uncovered row");
    // A layer opened by a key of the same read, after the last frame: the click still goes to it, not to the row the
    // last frame painted under it.
    let y = row_of(&painted, 5);
    assert_eq!(
        app.key(with(KeyCode::Char('p'), KeyModifiers::CONTROL)),
        None
    );
    assert_eq!(
        app.hit(60, y),
        Target::Block(block_id(5)),
        "the stale frame"
    );
    at += ms(1000);
    double(&mut app, 60, y, at);
    assert_eq!(anchor(&app).as_deref(), Some("id-4"), "the stale frame");
    assert_eq!(app.stack.last(), Some(&Layer::Palette));
    assert_eq!(gets(&mut app), 0);
    // The cover is wider than `main`: a compact frame's top bar (y = 0) and a split frame's side columns. A covering
    // layer owns both (S3C-R-101). The geometry is the frame's, not `hit`'s.
    let mut covered = timeline(dir.path(), true, &[3, 3, 3, 3, 3, 3]);
    for k in palette_keys(Action::Split) {
        assert_eq!(covered.key(k), None);
    }
    assert_eq!(
        covered.key(with(KeyCode::Char('p'), KeyModifiers::CONTROL)),
        None
    );
    assert_eq!(covered.stack.last(), Some(&Layer::Palette));
    let _ = draw(&covered, 79, 24);
    {
        let frame = covered.frame_body.borrow();
        assert_eq!(frame.class, FrameClass::Compact, "79x24");
        assert_eq!(frame.covered_by, Some(Layer::Palette));
        let top = ratatui::layout::Position { x: 0, y: 0 };
        assert!(frame.cover.contains(top), "the top bar is inside the cover");
        assert!(
            !frame.main.contains(top),
            "the top bar is outside main {:?}",
            frame.main
        );
    }
    for x in 0..79 {
        assert_eq!(
            covered.hit(x, 0),
            Target::Layer(Layer::Palette),
            "compact top bar ({x}, 0)"
        );
    }
    at += ms(1000);
    single(&mut covered, 0, 0, at);
    assert_eq!(anchor(&covered).as_deref(), Some("id-6"), "compact top bar");
    assert_eq!(covered.stack.last(), Some(&Layer::Palette));
    assert_eq!(gets(&mut covered), 0, "compact top bar");
    let _ = draw(&covered, 160, 32);
    let side = {
        let frame = covered.frame_body.borrow();
        assert_eq!(frame.class, FrameClass::Standard, "160x32");
        assert_eq!(frame.covered_by, Some(Layer::Palette));
        let extras: Vec<_> = frame.extras.iter().map(|(rect, _)| *rect).collect();
        assert_eq!(extras.len(), 2, "split side columns: {extras:?}");
        let mut cells = Vec::new();
        for rect in extras {
            assert!(
                frame.cover.contains(ratatui::layout::Position {
                    x: rect.x,
                    y: rect.y
                }),
                "a side column is inside the cover: {rect:?}"
            );
            assert!(
                !frame.main.contains(ratatui::layout::Position {
                    x: rect.x,
                    y: rect.y
                }),
                "a side column is outside main {:?}: {rect:?}",
                frame.main
            );
            cells.extend(rect_cells(rect));
        }
        cells
    };
    assert!(!side.is_empty(), "the side columns have cells");
    for (x, y) in &side {
        assert_eq!(
            covered.hit(*x, *y),
            Target::Layer(Layer::Palette),
            "split side column ({x}, {y})"
        );
    }
    at += ms(1000);
    single(&mut covered, side[0].0, side[0].1, at);
    assert_eq!(
        anchor(&covered).as_deref(),
        Some("id-6"),
        "split side column"
    );
    assert_eq!(covered.stack.last(), Some(&Layer::Palette));
    assert_eq!(gets(&mut covered), 0, "split side column");
}

/// A click on a list row is the Select that Up/Down/Home/End make: the same block state (selection, offset,
/// expansion, no detail) and the same frame as the keys give; clicking the selected row changes nothing.
#[test]
fn s3c_single_click_selects_the_row_and_keeps_its_fold() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut clicks = timeline(dir.path(), true, &[3, 3, 40, 3, 3, 3]);
    let mut keys = timeline(dir.path(), true, &[3, 3, 40, 3, 3, 3]);
    let mut at = Instant::now();
    // A load selects the newest block. Home starts the later Down counts at block 1.
    assert_eq!(clicks.key(key(KeyCode::Home)), None);
    assert_eq!(keys.key(key(KeyCode::Home)), None);
    for (k, codes) in [
        (3, vec![KeyCode::Down, KeyCode::Down]),
        (6, vec![KeyCode::End]),
        (1, vec![KeyCode::Home]),
        (1, Vec::new()),
        (2, vec![KeyCode::Down]),
    ] {
        let rows = draw(&clicks, 120, 32);
        let painted = painted_rows(&clicks, &rows, "list");
        let y = row_of(&painted, k);
        at += ms(1000);
        single(&mut clicks, 9, y, at);
        for code in codes {
            assert_eq!(keys.key(key(code)), None);
        }
        assert_eq!(anchor(&clicks), Some(block_id(k)));
        assert_eq!(
            clicks.timeline_block_state(),
            keys.timeline_block_state(),
            "block {k}: the click's state is the keys'"
        );
        assert_eq!(detail(&clicks), None, "block {k}: no detail");
        assert_eq!(draw(&clicks, 120, 32), draw(&keys, 120, 32), "block {k}");
        assert_eq!(gets(&mut clicks), 0, "block {k}: no read");
        assert_eq!(clicks.stack, vec![Layer::Body]);
        assert!(clicks.take_requests().is_empty());
        assert!(clicks.closed_sinks.borrow().is_empty());
        assert_eq!(clicks.editor.text(), "hi");
    }
}

/// A double click on a list row opens that block's detail exactly once, with one read; presses after it (the stale
/// frame of the same read, or the detail's own frame) neither read again nor close or change the detail; back in the
/// list a second double click opens it once more. The pair rule never makes a triple click a second double click.
#[test]
fn s3c_double_click_acts_exactly_once_and_never_toggles_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline(dir.path(), true, &[3, 3, 3, 3, 3, 3]);
    let rows = draw(&app, 120, 32);
    let painted = painted_rows(&app, &rows, "list");
    let y = row_of(&painted, 3);
    let t0 = Instant::now();
    double(&mut app, 5, y, t0);
    assert_eq!(
        detail(&app).as_deref(),
        Some("id-3"),
        "the double click opens"
    );
    assert_eq!(anchor(&app).as_deref(), Some("id-3"));
    assert_eq!(gets(&mut app), 1, "one read for one double click");
    let opened = app.timeline_block_state().clone();
    // A third and a fourth press on the frame the double click was made on (one read of the terminal).
    single(&mut app, 5, y, t0 + ms(200));
    single(&mut app, 5, y, t0 + ms(300));
    assert_eq!(app.timeline_block_state(), &opened, "stale presses");
    assert_eq!(gets(&mut app), 0, "stale presses read nothing");
    // The detail's own frame has no block row.
    let shown = draw(&app, 120, 32);
    assert!(
        shown.iter().any(|row| row.contains("详情 #3 ")),
        "{}",
        shown.join("\n")
    );
    assert!(app.frame_body.borrow().hits.is_empty());
    double(&mut app, 5, y, t0 + ms(2000));
    assert_eq!(app.timeline_block_state(), &opened, "presses in the detail");
    assert_eq!(gets(&mut app), 0, "presses in the detail read nothing");
    assert!(app.take_requests().is_empty());
    // Esc (the keyboard) returns; a second double click opens it once more.
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(detail(&app), None);
    assert_eq!(app.stack, vec![Layer::Body]);
    let _ = draw(&app, 120, 32);
    double(&mut app, 5, y, t0 + ms(5000));
    assert_eq!(detail(&app).as_deref(), Some("id-3"));
    assert_eq!(gets(&mut app), 1);
    // The pair rule itself: single, double, then a new pair.
    let mut pairs = ClickPairs::default();
    let block = || PressKey::Block("id-3".to_owned());
    let got: Vec<Click> = [0, 100, 200, 300, 350]
        .into_iter()
        .map(|t| pairs.press(block(), t0 + ms(t)))
        .collect();
    assert_eq!(
        got,
        [
            Click::Single,
            Click::Double,
            Click::Single,
            Click::Double,
            Click::Single
        ]
    );
}

/// 399 and 400 ms make a double click, 401 ms two single clicks; the second press on another block, or after a drag,
/// another button, a key or a paste, is a single click; a release or a move between the presses keeps the pair; a
/// cell of drift inside the same block still pairs.
#[test]
fn s3c_double_click_interval_and_target_bounds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let words = [3, 3, 40, 3, 3, 3];
    let open = || {
        let app = timeline(dir.path(), true, &words);
        let rows = draw(&app, 120, 32);
        let painted = painted_rows(&app, &rows, "list");
        (app, painted)
    };
    let t0 = Instant::now();
    for (gap, opens) in [(399, true), (400, true), (401, false)] {
        let (mut app, painted) = open();
        let y = row_of(&painted, 4);
        press(&mut app, 3, y, t0);
        release(&mut app, 3, y, t0 + ms(20));
        press(&mut app, 3, y, t0 + ms(gap));
        assert_eq!(anchor(&app).as_deref(), Some("id-4"), "{gap} ms");
        assert_eq!(detail(&app).is_some(), opens, "{gap} ms");
        assert_eq!(gets(&mut app), usize::from(opens), "{gap} ms");
    }
    // Another block: the second press selects it and opens nothing.
    let (mut app, painted) = open();
    press(&mut app, 3, row_of(&painted, 4), t0);
    press(&mut app, 3, row_of(&painted, 5), t0 + ms(100));
    assert_eq!(
        (anchor(&app).as_deref(), detail(&app)),
        (Some("id-5"), None)
    );
    assert_eq!(gets(&mut app), 0);
    // A drag or another button between the presses ends the pair.
    for between in [
        MouseEventKind::Drag(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Right),
        MouseEventKind::Down(MouseButton::Middle),
    ] {
        let (mut app, painted) = open();
        let y = row_of(&painted, 4);
        press(&mut app, 3, y, t0);
        mouse_at(&mut app, event(between, 3, y), t0 + ms(50));
        press(&mut app, 3, y, t0 + ms(100));
        assert_eq!(anchor(&app).as_deref(), Some("id-4"), "{between:?}");
        assert_eq!(detail(&app), None, "{between:?}");
        assert_eq!(gets(&mut app), 0, "{between:?}");
    }
    // A release or a move between them keeps it.
    let (mut app, painted) = open();
    let y = row_of(&painted, 4);
    press(&mut app, 3, y, t0);
    for kind in [
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Moved,
        MouseEventKind::Up(MouseButton::Right),
    ] {
        mouse_at(&mut app, event(kind, 3, y), t0 + ms(50));
    }
    press(&mut app, 3, y, t0 + ms(100));
    assert_eq!(detail(&app).as_deref(), Some("id-4"));
    assert_eq!(gets(&mut app), 1);
    // A key or a paste between the two presses ends the pair (S3C-R-100): the second press is a single click. It
    // selects the row, opens no detail and reads nothing. Down moves the selection first; Enter opens the detail
    // and Esc closes it; Ctrl+P opens the palette and Esc closes it.
    for (label, between) in [
        ("down", vec![key(KeyCode::Down)]),
        ("enter-esc", vec![key(KeyCode::Enter), key(KeyCode::Esc)]),
        (
            "palette-esc",
            vec![
                with(KeyCode::Char('p'), KeyModifiers::CONTROL),
                key(KeyCode::Esc),
            ],
        ),
    ] {
        let (mut app, painted) = open();
        let y = row_of(&painted, 4);
        press(&mut app, 3, y, t0);
        for k in between {
            assert_eq!(app.key(k), None, "{label}");
        }
        if label == "enter-esc" {
            assert_eq!(gets(&mut app), 1, "{label}: Enter reads once");
            assert_eq!(detail(&app), None, "{label}: Esc closed it");
        }
        press(&mut app, 3, y, t0 + ms(200));
        assert_eq!(
            anchor(&app).as_deref(),
            Some("id-4"),
            "{label}: the second press selects"
        );
        assert_eq!(
            detail(&app),
            None,
            "{label}: the second press is a single click"
        );
        assert_eq!(gets(&mut app), 0, "{label}: a single click reads nothing");
    }
    let (mut app, painted) = open();
    let y = row_of(&painted, 4);
    press(&mut app, 3, y, t0);
    app.paste("pasted");
    press(&mut app, 3, y, t0 + ms(200));
    assert_eq!(
        anchor(&app).as_deref(),
        Some("id-4"),
        "paste: the second press selects"
    );
    assert_eq!(
        detail(&app),
        None,
        "paste: the second press is a single click"
    );
    assert_eq!(gets(&mut app), 0, "paste: a single click reads nothing");
    assert_eq!(
        app.editor.text(),
        "hi",
        "a paste on the Timeline changes no draft"
    );
    // Two rows of one block, a column apart: the same target.
    let (mut app, painted) = open();
    let rows: Vec<u16> = painted
        .iter()
        .filter(|(_, k)| *k == 3)
        .map(|(y, _)| *y)
        .collect();
    assert!(rows.len() >= 2, "{painted:?}");
    press(&mut app, 3, rows[0], t0);
    press(&mut app, 4, rows[1], t0 + ms(100));
    assert_eq!(detail(&app).as_deref(), Some("id-3"));
    assert_eq!(gets(&mut app), 1);
    // The pair rule itself.
    let pair = |first: PressKey, second: PressKey, gap: u64| {
        let mut pairs = ClickPairs::default();
        (pairs.press(first, t0), pairs.press(second, t0 + ms(gap)))
    };
    let block = |id: &str| PressKey::Block(id.to_owned());
    assert_eq!(DOUBLE_CLICK, ms(400));
    assert_eq!(pair(block("a"), block("a"), 399).1, Click::Double);
    assert_eq!(pair(block("a"), block("a"), 400).1, Click::Double);
    assert_eq!(pair(block("a"), block("a"), 401).1, Click::Single);
    assert_eq!(pair(block("a"), block("b"), 100).1, Click::Single);
    assert_eq!(
        pair(PressKey::Cell(1, 1), PressKey::Cell(2, 1), 100).1,
        Click::Single
    );
    assert_eq!(
        pair(PressKey::Cell(1, 1), PressKey::Cell(1, 1), 100).1,
        Click::Double
    );
    let mut pairs = ClickPairs::default();
    assert_eq!(pairs.press(block("a"), t0), Click::Single);
    pairs.reset();
    assert_eq!(pairs.press(block("a"), t0 + ms(100)), Click::Single);
}

/// Clicks and double clicks on the Timeline's header rows, the empty rows under its list, the top bar, the editor
/// row and the status row change nothing; neither does any click on the Workspace body, whose rows carry no block
/// identity until T05 S5a.
#[test]
fn s3c_click_outside_any_block_does_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = timeline(dir.path(), true, &[3, 3, 3]);
    let rows = draw(&app, 120, 32);
    let painted = painted_rows(&app, &rows, "list");
    let block_rows: BTreeSet<u16> = painted.iter().map(|(y, _)| *y).collect();
    let before = app.timeline_block_state().clone();
    let mut at = Instant::now();
    let mut tried = 0;
    for y in 0..32u16 {
        if block_rows.contains(&y) {
            continue;
        }
        for x in [0, 1, 60, 119] {
            assert_eq!(app.hit(x, y), Target::Nothing, "({x}, {y})");
            at += ms(1000);
            single(&mut app, x, y, at);
            at += ms(1000);
            double(&mut app, x, y, at);
            tried += 1;
            assert_eq!(app.timeline_block_state(), &before, "({x}, {y})");
            assert_eq!(draw(&app, 120, 32), rows, "({x}, {y})");
        }
    }
    assert!(tried > 80, "{tried}");
    assert_eq!(gets(&mut app), 0);
    assert!(app.take_requests().is_empty());
    // The Workspace body.
    let mut work = App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
    work.attach("R", "RUNNING");
    for i in 0..60 {
        work.say(format!("message-{i:03}"));
    }
    let rows = draw(&work, 80, 24);
    assert!(work.frame_body.borrow().hits.is_empty());
    for y in 0..24u16 {
        for x in [0, 40, 79] {
            at += ms(1000);
            single(&mut work, x, y, at);
            at += ms(1000);
            double(&mut work, x, y, at);
            assert_eq!(draw(&work, 80, 24), rows, "({x}, {y})");
        }
    }
    assert!(work.take_requests().is_empty());
}

/// What a click must leave as it was (ADR-014 decision 5, DC-T06S5-RO I1-I3).
#[derive(Debug, Clone, PartialEq)]
struct Kept {
    view: View,
    stack: Vec<Layer>,
    choice: Option<(String, String)>,
    draft: String,
    revision: u64,
    armed: bool,
    reject_note: Option<String>,
}

fn kept(app: &App) -> Kept {
    Kept {
        view: app.view,
        stack: app.stack.clone(),
        choice: app.question_choice.clone(),
        draft: app.editor.text().to_owned(),
        revision: app.editor.revision(),
        armed: app.submit_guard.armed(),
        reject_note: app.reject_note.clone(),
    }
}

fn typed(app: &mut App, text: &str) {
    for c in text.chars() {
        assert_eq!(app.key(key(KeyCode::Char(c))), None);
    }
}

/// An attached Run with a body taller than the frame and the draft `甲`, armed or disarmed by an Esc.
fn workspace(dir: &std::path::Path, state: &str, armed: bool) -> App {
    let mut app = App::new("demo".to_owned(), History::load(dir)).with_global_root(None);
    app.attach("R", state);
    app.projection(&serde_json::json!({
        "state": state,
        "projection": {"mode": "BUILD", "team": [
            {"role": "commander", "agent": "codex", "role_epoch": 3, "session_id": "s-commander"},
            {"role": "developer", "agent": "claude", "role_epoch": 2, "session_id": "s-developer"}
        ]}
    }));
    for i in 0..60 {
        app.say(format!("message-{i:03}"));
    }
    // T05 S5a: three content blocks under the notices, so the Workspace's own block rows are in every sweep.
    for (seq, kind, payload) in [
        (
            1,
            "public.message",
            serde_json::json!({"block_id": "blk-m", "speaker": "assistant", "role": "developer",
                "stream": "text", "first_offset": 0, "text": "正文 X"}),
        ),
        (
            2,
            "decision.applied",
            serde_json::json!({"decision_id": "D1"}),
        ),
        (
            3,
            "task.moved",
            serde_json::json!({"task_id": "T1", "to": "RUNNING"}),
        ),
    ] {
        app.event(
            &serde_json::json!({"seq": seq, "project_id": "p1", "run_id": "R", "kind": kind,
            "payload": payload}),
        );
    }
    typed(&mut app, "甲");
    if !armed {
        assert_eq!(app.key(key(KeyCode::Esc)), None);
    }
    app
}

fn question(app: &mut App, reason: &str) {
    app.projection(&serde_json::json!({"state":"BLOCKED","projection":{"mode":"PLAN","questions":[{
        "question_id":"Q","reason":reason,"text":"批准草稿",
        "choices":[{"choice_id":"approve","label":"批准"},{"choice_id":"reject","label":"退回修改"}]}]}}));
}

type Opener = Box<dyn Fn(&std::path::Path, bool) -> App>;

/// Every layer as its keyboard path opens it, in the Workspace and over the Timeline.
fn openers() -> Vec<(String, Opener)> {
    let mut list: Vec<(String, Opener)> = vec![
        (
            "editor".into(),
            Box::new(|dir, armed| workspace(dir, "RUNNING", armed)),
        ),
        (
            "list focus".into(),
            Box::new(|dir, armed| {
                let mut app = workspace(dir, "RUNNING", armed);
                assert_eq!(app.key(key(KeyCode::Tab)), None);
                app
            }),
        ),
        (
            "block search".into(),
            Box::new(|dir, armed| {
                let mut app = workspace(dir, "RUNNING", armed);
                assert_eq!(app.key(key(KeyCode::Tab)), None);
                assert_eq!(app.key(key(KeyCode::Down)), None);
                assert_eq!(app.key(key(KeyCode::Char('/'))), None);
                assert_eq!(
                    app.stack.last(),
                    Some(&Layer::BlockSearch),
                    "/ on a selected block"
                );
                app
            }),
        ),
        (
            "slash".into(),
            Box::new(|dir, armed| {
                let mut app = workspace(dir, "RUNNING", armed);
                assert_eq!(
                    app.key(with(KeyCode::Char('c'), KeyModifiers::CONTROL)),
                    None
                );
                typed(&mut app, "/");
                app
            }),
        ),
        (
            "history search".into(),
            Box::new(|dir, armed| {
                let mut app = workspace(dir, "RUNNING", armed);
                assert_eq!(
                    app.key(with(KeyCode::Char('r'), KeyModifiers::CONTROL)),
                    None
                );
                app
            }),
        ),
        (
            "detach menu".into(),
            Box::new(|dir, _| {
                let mut app = workspace(dir, "RUNNING", true);
                // A non-empty draft's Ctrl+C clears it; the next opens the menu.
                for _ in 0..2 {
                    assert_eq!(
                        app.key(with(KeyCode::Char('c'), KeyModifiers::CONTROL)),
                        None
                    );
                }
                app
            }),
        ),
        (
            "question".into(),
            Box::new(|dir, armed| {
                let mut app = workspace(dir, "BLOCKED", armed);
                question(&mut app, "plan");
                assert_eq!(app.key(key(KeyCode::Tab)), None);
                assert_eq!(app.key(key(KeyCode::Down)), None);
                app
            }),
        ),
        (
            "reject note".into(),
            Box::new(|dir, armed| {
                let mut app = workspace(dir, "BLOCKED", armed);
                question(&mut app, "spec_approval");
                for k in [KeyCode::Tab, KeyCode::Down, KeyCode::Enter] {
                    assert_eq!(app.key(key(k)), None);
                }
                typed(&mut app, "补充边界");
                app
            }),
        ),
        (
            "settings".into(),
            Box::new(|dir, _| {
                let path = dir.join(".hoh/prompts/developer.md");
                std::fs::create_dir_all(path.parent().expect("parent")).expect("prompts dir");
                std::fs::write(&path, "custom line\n").expect("override");
                let mut app = App::open(dir).with_global_root(None);
                typed(&mut app, "/settings developer");
                assert_eq!(app.key(key(KeyCode::Enter)), None);
                let _ = app.take_requests();
                app
            }),
        ),
        (
            "run picker".into(),
            Box::new(|dir, armed| {
                let mut app = workspace(dir, "RUNNING", armed);
                app.list(&[serde_json::json!({"run_id": "R2", "state": "RUNNING",
                    "created_at": "2026-12-01T00:00:00Z"})]);
                app.pick();
                app
            }),
        ),
        (
            "timeline list".into(),
            Box::new(|dir, armed| timeline(dir, armed, &[3, 3, 40, 3, 3, 3])),
        ),
        (
            "timeline detail".into(),
            Box::new(|dir, armed| {
                let mut app = timeline(dir, armed, &[3, 3, 40, 3, 3, 3]);
                assert_eq!(app.key(key(KeyCode::Enter)), None);
                let _ = gets(&mut app);
                app
            }),
        ),
        (
            "timeline detach menu".into(),
            Box::new(|dir, armed| {
                let mut app = timeline(dir, armed, &[3, 3, 40, 3, 3, 3]);
                assert_eq!(
                    app.key(with(KeyCode::Char('c'), KeyModifiers::CONTROL)),
                    None
                );
                app
            }),
        ),
    ];
    for action in ACTIONS.iter().copied() {
        if matches!(action, Action::Timeline | Action::Workspace) {
            continue;
        }
        list.push((
            format!("palette {action:?}"),
            Box::new(move |dir, armed| {
                let mut app = workspace(dir, "RUNNING", armed);
                for k in palette_keys(action) {
                    let _ = app.key(k);
                }
                let _ = app.take_requests();
                app
            }),
        ));
        list.push((
            format!("timeline palette {action:?}"),
            Box::new(move |dir, armed| {
                let mut app = timeline(dir, armed, &[3, 3, 40, 3, 3, 3]);
                for k in palette_keys(action) {
                    let _ = app.key(k);
                }
                let _ = app.take_requests();
                app
            }),
        ));
    }
    list.push((
        "palette open".into(),
        Box::new(|dir, armed| {
            let mut app = workspace(dir, "RUNNING", armed);
            assert_eq!(
                app.key(with(KeyCode::Char('p'), KeyModifiers::CONTROL)),
                None
            );
            app
        }),
    ));
    list.push((
        "timeline palette open".into(),
        Box::new(|dir, armed| {
            let mut app = timeline(dir, armed, &[3, 3, 40, 3, 3, 3]);
            assert_eq!(
                app.key(with(KeyCode::Char('p'), KeyModifiers::CONTROL)),
                None
            );
            app
        }),
    ));
    // Keybindings needs a project directory: `App::new` leaves `root` empty, and the action then only shows a notice.
    list.push((
        "keybindings".into(),
        Box::new(|dir, armed| {
            let mut app = App::open(dir).with_global_root(None);
            app.attach("R", "RUNNING");
            typed(&mut app, "甲");
            if !armed {
                assert_eq!(app.key(key(KeyCode::Esc)), None);
            }
            for k in palette_keys(Action::KeybindingsEdit) {
                assert_eq!(app.key(k), None);
            }
            assert!(
                app.stack.contains(&Layer::Keybindings),
                "App::open's project dir opens the binding editor: {:?}",
                app.stack
            );
            let _ = app.take_requests();
            app
        }),
    ));
    // Two roles on the same agent: `@claude` resolves to the target picker.
    list.push((
        "target picker".into(),
        Box::new(|dir, _armed| {
            let mut app = workspace(dir, "RUNNING", true);
            assert_eq!(
                app.key(with(KeyCode::Char('c'), KeyModifiers::CONTROL)),
                None
            );
            app.projection(&serde_json::json!({
                "state": "RUNNING",
                "projection": {"mode": "BUILD", "team": [
                    {"role": "commander", "agent": "codex", "role_epoch": 3, "session_id": "s-commander"},
                    {"role": "cto", "agent": "claude", "role_epoch": 1, "session_id": "s-cto"},
                    {"role": "developer", "agent": "claude", "role_epoch": 2, "session_id": "s-developer"}
                ]}
            }));
            app.paste("@claude draft");
            assert_eq!(app.key(key(KeyCode::Enter)), None);
            let held = app.take_held_requests();
            assert_eq!(held.len(), 1, "the @claude submit waits on a resolution");
            let id = held[0].0.clone();
            app.target(&id, "claude", "draft", "@claude draft", false);
            assert!(
                app.stack.contains(&Layer::Target),
                "two claude roles open the picker: {:?}",
                app.stack
            );
            app
        }),
    ));
    // 1×1 Ctrl+P is the diagnosis, not the palette.
    list.push((
        "diagnosis".into(),
        Box::new(|dir, armed| {
            let mut app = workspace(dir, "RUNNING", armed);
            let _ = draw(&app, 1, 1);
            assert_eq!(
                app.key(with(KeyCode::Char('p'), KeyModifiers::CONTROL)),
                None
            );
            assert_eq!(
                app.stack.last(),
                Some(&Layer::Diagnosis),
                "a 1×1 Ctrl+P opens the diagnosis: {:?}",
                app.stack
            );
            app
        }),
    ));
    list
}

/// Sample cells of the frame just drawn: the corners of each of its rectangles and column 0 and the last column of
/// every row of `main`.
fn sample_cells(app: &App) -> BTreeSet<(u16, u16)> {
    let frame = app.frame_body.borrow();
    let mut rects = vec![
        frame.main,
        frame.cover,
        frame.top,
        frame.band,
        frame.editor,
        frame.status_bar,
        frame.status,
    ];
    rects.extend(frame.search_row);
    rects.extend(frame.extras.iter().map(|(rect, _)| *rect));
    rects.extend(frame.hits.iter().map(|(rect, _)| *rect));
    let mut cells = BTreeSet::new();
    for rect in rects.into_iter().filter(|r| r.width > 0 && r.height > 0) {
        let (right, bottom) = (rect.right() - 1, rect.bottom() - 1);
        cells.extend([
            (rect.x, rect.y),
            (right, rect.y),
            (rect.x, bottom),
            (right, bottom),
        ]);
    }
    let main = frame.main;
    for y in main.y..main.bottom() {
        if main.width > 0 {
            cells.extend([(main.x, y), (main.right() - 1, y)]);
        }
    }
    cells
}

/// ADR-014 decision 5 and DC-T06S5-RO I1-I3 over every layer opened by its keyboard path, from an armed and a
/// disarmed draft, at a standard and a compact size: a single and a double click at every sample cell leave the
/// view, the layer stack, a question's choice, the draft and its revision, the arming and the reject note as they
/// were, queue no Request and enter no editor sink. The Timeline selection changes only on a click on a block row
/// of its list, the detail opens only on a double click there, with one read; anywhere else the frame is the same
/// frame.
#[test]
fn s3c_click_sweep_keeps_every_layer_invariant() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut at = Instant::now();
    let (mut states, mut clicks, mut acted, mut blocks) = (0, 0, 0, 0);
    let mut opened: BTreeSet<String> = BTreeSet::new();
    for (name, open) in openers() {
        for armed in [true, false] {
            for (width, height) in [(100, 24), (79, 24)] {
                let case = tempfile::tempdir_in(dir.path()).expect("case dir");
                let fresh = || {
                    let mut app = open(case.path(), armed);
                    // Let the router settle what it syncs on any input (the question layer, the Timeline's Body).
                    mouse_at(&mut app, event(MouseEventKind::Moved, 0, 0), Instant::now());
                    let _ = app.take_requests();
                    app.closed_sinks.borrow_mut().clear();
                    app
                };
                let mut app = fresh();
                for layer in &app.stack {
                    opened.insert(format!("{layer:?}"));
                }
                let what = format!("{name} armed={armed} {width}x{height}");
                let before = kept(&app);
                let mut shown = draw(&app, width, height);
                states += 1;
                for (x, y) in sample_cells(&app) {
                    for twice in [false, true] {
                        // Whether the cell is a row of `main` is the frame's rectangle, not `hit`'s answer
                        // (S3C-R-101: `hit` must not be the oracle for its own geometry).
                        let inside_main = app
                            .frame_body
                            .borrow()
                            .main
                            .contains(ratatui::layout::Position { x, y });
                        let target = app.hit(x, y);
                        let list = app.timeline_active()
                            && app.stack.last() == Some(&Layer::Body)
                            && detail(&app).is_none();
                        if list && matches!(target, Target::Block(_)) {
                            assert!(
                                inside_main,
                                "{what} ({x}, {y}): a block hit is a cell of main, read off the frame"
                            );
                        }
                        let selected = anchor(&app);
                        at += ms(1000);
                        if twice {
                            double(&mut app, x, y, at);
                        } else {
                            single(&mut app, x, y, at);
                        }
                        clicks += 1;
                        let cell = format!("{what} ({x}, {y}) double={twice} {target:?}");
                        assert_eq!(kept(&app), before, "{cell}");
                        assert!(app.take_requests().is_empty(), "{cell}: a Request");
                        let sinks = std::mem::take(&mut *app.closed_sinks.borrow_mut());
                        assert!(sinks.is_empty(), "{cell}: editor sinks {sinks:?}");
                        let reads = gets(&mut app);
                        let on_row = list && inside_main && matches!(target, Target::Block(_));
                        // T05 S5a: a row of a Workspace content block, whatever non-covering layer is on top (lead
                        // ruling Q15): a click selects it and keeps it folded, a double click expands it once.
                        let block_row = !app.timeline_active()
                            && inside_main
                            && matches!(target, Target::Block(_));
                        if block_row {
                            blocks += 1;
                            let Target::Block(id) = &target else {
                                unreachable!()
                            };
                            app.poll_blocks();
                            assert_eq!(
                                app.blocks.anchor().map(|a| a.block_id.clone()).as_ref(),
                                Some(id),
                                "{cell}: the click selects its block"
                            );
                            assert_eq!(app.blocks.is_expanded(id), twice, "{cell}: folding");
                            assert_eq!(
                                app.blocks.layers().len(),
                                usize::from(twice),
                                "{cell}: one Expand"
                            );
                            assert_eq!(reads, 0, "{cell}: a Timeline read");
                            app = fresh();
                            shown = draw(&app, width, height);
                        } else if on_row {
                            acted += 1;
                            let Target::Block(id) = &target else {
                                unreachable!()
                            };
                            assert_eq!(anchor(&app).as_ref(), Some(id), "{cell}");
                            assert_eq!(detail(&app).as_ref(), twice.then_some(id), "{cell}");
                            assert_eq!(reads, usize::from(twice), "{cell}");
                            if twice {
                                // The list again for the next cell, as it was opened.
                                app = fresh();
                            }
                            shown = draw(&app, width, height);
                        } else {
                            assert_eq!(anchor(&app), selected, "{cell}: the selection");
                            assert_eq!(reads, 0, "{cell}: a read");
                            let now = draw(&app, width, height);
                            assert_eq!(now, shown, "{cell}: the frame");
                            shown = now;
                        }
                    }
                }
            }
        }
    }
    eprintln!(
        "s3c sweep: {states} states, {clicks} clicks, {acted} on Timeline list rows, {blocks} on Workspace block rows"
    );
    eprintln!("s3c sweep layers: {opened:?}");
    assert!(states > 80, "{states} states");
    assert!(clicks > 5000, "{clicks} clicks");
    assert!(acted > 20, "{acted} clicks on Timeline rows");
    assert!(blocks > 20, "{blocks} clicks on Workspace block rows");
    let every_layer = [
        "Baseline",
        "BlockSearch",
        "Body",
        "Detach",
        "Diagnosis",
        "Drawer",
        "Focus",
        "Keybindings",
        "ListSearch",
        "Palette",
        "Question",
        "RejectNote",
        "RunPicker",
        "Search",
        "Settings",
        "Slash",
        "Status",
        "Target",
        "Team",
    ];
    let missing: Vec<&str> = every_layer
        .into_iter()
        .filter(|layer| !opened.contains(*layer))
        .collect();
    assert!(
        missing.is_empty(),
        "layers not opened: {missing:?}; opened {opened:?}"
    );
}
