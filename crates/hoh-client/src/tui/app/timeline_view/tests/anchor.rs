//! DC-T08ANC-2: the Timeline's anchor, its `>` row and the list window agree on every frame
//! (REQ-016, AC-016-04; T08ANC-R-200..203). Every event below is followed by a draw.
use super::*;

/// Blocks `lo..=hi`, ids `id-{seq}`. The ones in `tall` carry a 500-byte summary without a space
/// (production caps a summary at 512 bytes), so a 40x8 window can lie inside one of them.
fn page(lo: u64, hi: u64, tall: &[u64]) -> TimelineFold {
    page_with(lo, hi, |seq| {
        if tall.contains(&seq) {
            "abcde".repeat(100)
        } else {
            "word".to_owned()
        }
    })
}

fn page_with(lo: u64, hi: u64, summary: impl Fn(u64) -> String) -> TimelineFold {
    let items: Vec<serde_json::Value> = (lo..=hi)
        .map(|seq| {
            serde_json::json!({
                "block_id": format!("id-{seq}"),
                "seq": seq,
                "kind": "note",
                "run_id": "R",
                "iteration_id": "it-1",
                "role": null,
                "attempt_id": "at-1",
                "session_id": null,
                "spec_id": null,
                "candidate_id": null,
                "role_epoch": null,
                "summary": summary(seq),
                "refs": []
            })
        })
        .collect();
    let page: hoh_core::persistence::TimelinePage = serde_json::from_value(serde_json::json!({
        "watermark": hi,
        "next_cursor": null,
        "items": items
    }))
    .expect("timeline page");
    TimelineFold::from_snapshot(&[page]).expect("fold")
}

fn load_page(fold: TimelineFold) -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
    app.attach("R", "RUNNING");
    app.enter_timeline();
    deliver(&mut app, fold);
    (dir, app)
}

/// Queue the read PageUp (`older`) or PageDown makes at the edge of a page that has a neighbour.
/// Only `load_timeline` gives a fold its edges, so the test stores the same seek.
fn queue_seek(app: &mut App, older: bool) {
    let shown = hoh_core::persistence::TimelinePage {
        items: app.timeline.fold.blocks().cloned().collect(),
        next_cursor: Some("c-next".to_owned()),
        watermark: app.timeline.fold.watermark(),
    };
    let first = crate::focus::Edges::from_page(&shown, None)
        .get(true)
        .expect("an older seek");
    let seek = if older {
        first
    } else {
        crate::focus::Edges::from_page(&shown, Some(&first))
            .get(false)
            .expect("a newer seek")
    };
    assert_eq!(seek.older, older, "the queued direction");
    app.timeline.query.seek = Some(seek);
    app.timeline.pending = true;
}

fn detail_id(app: &App) -> Option<String> {
    app.timeline_block_state()
        .fullscreen_block()
        .map(str::to_owned)
}

/// Where Esc would lead from the open detail: the block and the grapheme offset of its return point.
fn return_point(app: &App) -> Option<(String, usize)> {
    let mut state = app.timeline_block_state().clone();
    state.apply(BlockAction::Return);
    if state.fullscreen_block().is_some() {
        return None;
    }
    state
        .anchor()
        .map(|anchor| (anchor.block_id.clone(), anchor.grapheme_offset))
}

/// The block rows of the last frame: the painted text and the block each row shows.
fn block_rows(app: &App, rows: &[String]) -> Vec<(usize, String)> {
    app.frame_body
        .borrow()
        .hits
        .iter()
        .map(|(rect, id)| (usize::from(rect.y), id.clone()))
        .filter(|(y, _)| *y < rows.len())
        .collect()
}

/// Draw one frame and hold it to the rule: the anchor is a block of the fold, exactly one list row
/// starts with `>`, that row shows the anchor, and it is the anchor's first row, or the window's
/// first block row when no block starts inside the window (D4). A detail shows its own block and no
/// list; a frame without body room shows no list row.
fn frame(app: &App, width: u16, height: u16) -> Result<Vec<String>, String> {
    let rows = draw(app, width, height);
    let anchor = anchor_id(app).ok_or_else(|| "no anchor".to_owned())?;
    let fail = |why: &str| {
        Err(format!(
            "{why}: anchor {anchor}, visible {:?}\n{}",
            events(&rows),
            rows.join("\n")
        ))
    };
    if let Some(detail) = detail_id(app) {
        return if detail == anchor {
            Ok(rows)
        } else {
            fail("the open detail is not the anchor's")
        };
    }
    let fold = &app.timeline.fold;
    if !fold.blocks().any(|block| block.block_id == anchor) {
        return fail("the anchor is not a block of the fold");
    }
    let (main, room) = {
        let body = app.frame_body.borrow();
        (body.main, body.reveal.room)
    };
    if room == 0 {
        return Ok(rows);
    }
    let shown = block_rows(app, &rows);
    let marked: Vec<usize> = (usize::from(main.y)..usize::from(main.bottom()))
        .filter(|y| rows.get(*y).is_some_and(|row| row.starts_with('>')))
        .collect();
    let [at] = marked[..] else {
        return fail(&format!("{} list rows start with '>'", marked.len()));
    };
    if !shown.iter().any(|(y, id)| *y == at && *id == anchor) {
        return fail("the '>' row does not show the anchor");
    }
    let firsts: Vec<(usize, &str)> = shown
        .iter()
        .filter(|(y, _)| event_seq(&rows[*y]).is_some())
        .map(|(y, id)| (*y, id.as_str()))
        .collect();
    let wanted = if firsts.is_empty() {
        shown.first().map(|(y, _)| *y)
    } else {
        firsts.iter().find(|(_, id)| *id == anchor).map(|(y, _)| *y)
    };
    if wanted == Some(at) {
        Ok(rows)
    } else {
        fail("'>' is not on the anchor's marker row")
    }
}

#[track_caller]
fn drawn(app: &App, width: u16, height: u16, what: &str) -> Vec<String> {
    frame(app, width, height).unwrap_or_else(|why| panic!("{what} at {width}x{height}: {why}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// A load: AUTO, following the tail.
    AutoTail,
    /// Home, then three graphemes to the right.
    UserPinned,
    /// PageUp from the tail.
    AfterPage,
    /// Enter from the AUTO tail.
    DetailOpen,
    /// Loaded, no frame drawn yet.
    NeverDrawn,
    /// Loaded, drawn, then shrunk to one cell.
    OneCell,
    /// PageUp from a short newest block into the 500-byte one before it.
    InsideTall,
    /// The newest block itself is the 500-byte one.
    TallNewest,
}

const STATES: [State; 8] = [
    State::AutoTail,
    State::UserPinned,
    State::AfterPage,
    State::DetailOpen,
    State::NeverDrawn,
    State::OneCell,
    State::InsideTall,
    State::TallNewest,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The Timeline chosen again: the same page read once more.
    Load,
    /// Five live events.
    Live,
    Refresh,
    /// R, answered by a page that no longer holds any block of the current one.
    RefreshDropped,
    PageUp,
    PageDown,
    Older,
    /// An older page whose newest block is the 500-byte one.
    OlderTall,
    Newer,
    Shrink,
    Grow,
    /// One cell, then the former size.
    Minimize,
    Home,
    End,
    Up,
    Down,
    Click,
    Enter,
    /// In the list: back to the Workspace and into the Timeline again.
    Esc,
    Filter,
}

const STEPS: [Step; 20] = [
    Step::Load,
    Step::Live,
    Step::Refresh,
    Step::RefreshDropped,
    Step::PageUp,
    Step::PageDown,
    Step::Older,
    Step::OlderTall,
    Step::Newer,
    Step::Shrink,
    Step::Grow,
    Step::Minimize,
    Step::Home,
    Step::End,
    Step::Up,
    Step::Down,
    Step::Click,
    Step::Enter,
    Step::Esc,
    Step::Filter,
];

/// The Timeline under test and what the rules say about it.
struct Bench {
    _dir: tempfile::TempDir,
    app: App,
    size: (u16, u16),
    /// The newest page, which a read without a seek returns.
    newest: (u64, u64),
    /// The page on screen.
    shown: (u64, u64),
    tall: Vec<u64>,
    /// The anchor is the user's (S3BF1-Q2 (a)).
    user: bool,
}

impl Bench {
    fn new(state: State, size: (u16, u16)) -> Self {
        let tall = match state {
            State::InsideTall => vec![99],
            State::TallNewest => vec![100],
            _ => Vec::new(),
        };
        let (dir, app) = load_page(page(61, 100, &tall));
        let mut bench = Self {
            _dir: dir,
            app,
            size,
            newest: (61, 100),
            shown: (61, 100),
            tall,
            user: false,
        };
        let (width, height) = size;
        if state != State::NeverDrawn {
            draw(&bench.app, width, height);
        }
        match state {
            State::AutoTail | State::NeverDrawn | State::TallNewest => {}
            State::UserPinned => {
                press(&mut bench.app, KeyCode::Home);
                for _ in 0..3 {
                    press(&mut bench.app, KeyCode::Char('l'));
                }
                bench.user = true;
                draw(&bench.app, width, height);
            }
            State::AfterPage | State::InsideTall => {
                press(&mut bench.app, KeyCode::PageUp);
                draw(&bench.app, width, height);
                bench.user = true;
            }
            State::DetailOpen => {
                press(&mut bench.app, KeyCode::Enter);
                bench.user = true;
                draw(&bench.app, width, height);
            }
            State::OneCell => {
                draw(&bench.app, 1, 1);
            }
        }
        bench
    }

    fn anchor(&self) -> String {
        anchor_id(&self.app).unwrap_or_default()
    }

    /// Answer every waiting read with the current page.
    fn read(&mut self) {
        for _ in 0..3 {
            let Some(query) = self.app.take_pending_timeline_read() else {
                return;
            };
            let (lo, hi) = self.shown;
            self.app
                .apply_timeline_read(&query, Ok(page(lo, hi, &self.tall)));
        }
        panic!("a Timeline read never settles");
    }

    /// The anchor a read without a seek leaves: a USER one still loaded, else the newest (AUTO).
    fn after_read(&mut self, before: &str) -> String {
        let (lo, hi) = self.shown;
        if detail_id(&self.app).is_some() {
            return before.to_owned();
        }
        let kept = self.user && (lo..=hi).any(|seq| format!("id-{seq}") == before);
        if kept {
            before.to_owned()
        } else {
            self.user = false;
            format!("id-{hi}")
        }
    }

    /// Apply `step`; the anchor the rules name after it. `None`: the frame decides (a page).
    fn step(&mut self, step: Step) -> Option<String> {
        let before = self.anchor();
        let detail = detail_id(&self.app).is_some();
        let seeking = self.app.timeline.query.seek.is_some();
        let same = Some(before.clone());
        match step {
            Step::Load => {
                self.app.enter_timeline();
                self.read();
                Some(self.after_read(&before))
            }
            Step::Live => {
                self.app.timeline_changed();
                if seeking {
                    assert!(self.app.take_pending_timeline_read().is_none());
                    return same;
                }
                self.newest.1 += 5;
                self.shown = self.newest;
                self.read();
                Some(self.after_read(&before))
            }
            Step::Refresh | Step::RefreshDropped => {
                press(&mut self.app, KeyCode::Char('R'));
                if detail {
                    // Not a key of the detail; a reload of the list behind it is.
                    self.app.timeline.pending = !seeking;
                }
                if detail && seeking {
                    return same;
                }
                if step == Step::RefreshDropped {
                    self.newest = (self.newest.0 + 80, self.newest.1 + 80);
                }
                self.shown = self.newest;
                self.read();
                Some(self.after_read(&before))
            }
            Step::PageUp | Step::PageDown => {
                press(
                    &mut self.app,
                    if step == Step::PageUp {
                        KeyCode::PageUp
                    } else {
                        KeyCode::PageDown
                    },
                );
                (detail || self.app.frame_body.borrow().reveal.room == 0).then_some(before)
            }
            Step::Older | Step::OlderTall | Step::Newer => {
                let older = step != Step::Newer;
                queue_seek(&mut self.app, older);
                let (lo, hi) = self.shown;
                self.shown = if older {
                    (lo.saturating_sub(40).max(1), lo.saturating_sub(1).max(1))
                } else {
                    (hi + 1, hi + 40)
                };
                if step == Step::OlderTall {
                    self.tall = vec![self.shown.1];
                }
                self.read();
                if detail {
                    return same;
                }
                self.user = true;
                Some(format!(
                    "id-{}",
                    if older { self.shown.1 } else { self.shown.0 }
                ))
            }
            Step::Shrink => {
                self.size = if self.size.0 > 40 { (40, 8) } else { (30, 6) };
                same
            }
            Step::Grow => {
                self.size = if self.size.0 < 80 {
                    (80, 32)
                } else {
                    (120, 40)
                };
                same
            }
            Step::Minimize => {
                draw(&self.app, 1, 1);
                same
            }
            Step::Home | Step::End | Step::Up | Step::Down => {
                let (code, to) = match step {
                    Step::Home => (KeyCode::Home, self.shown.0),
                    Step::End => (KeyCode::End, self.shown.1),
                    Step::Up => (KeyCode::Up, self.neighbour(&before, false)),
                    _ => (KeyCode::Down, self.neighbour(&before, true)),
                };
                press(&mut self.app, code);
                if detail {
                    return same;
                }
                self.user = true;
                Some(format!("id-{to}"))
            }
            Step::Click => {
                let row = {
                    let body = self.app.frame_body.borrow();
                    body.hits.get(body.hits.len() / 2).map(|(_, id)| id.clone())
                };
                let Some(id) = row else {
                    return same;
                };
                self.app.timeline_click(&id, false);
                self.user = true;
                Some(id)
            }
            Step::Enter => {
                press(&mut self.app, KeyCode::Enter);
                self.user = true;
                assert_eq!(
                    detail_id(&self.app),
                    same,
                    "Enter opens the anchor's detail"
                );
                same
            }
            Step::Esc => {
                press(&mut self.app, KeyCode::Esc);
                if detail {
                    let (lo, hi) = self.shown;
                    if (lo..=hi).any(|seq| format!("id-{seq}") == before) {
                        return same;
                    }
                    self.user = false;
                    return Some(format!("id-{hi}"));
                }
                assert!(!self.app.timeline_active(), "Esc leaves the Timeline");
                self.app.enter_timeline();
                self.read();
                if !seeking {
                    return Some(self.after_read(&before));
                }
                same
            }
            Step::Filter => {
                let project = self.app.timeline.query.level == Level::Project;
                press(
                    &mut self.app,
                    KeyCode::Char(if project { 'i' } else { 'p' }),
                );
                if detail {
                    return same;
                }
                self.user = false;
                self.shown = self.newest;
                self.read();
                Some(format!("id-{}", self.shown.1))
            }
        }
    }

    fn neighbour(&self, id: &str, down: bool) -> u64 {
        let (lo, hi) = self.shown;
        let seq: u64 = id
            .strip_prefix("id-")
            .and_then(|seq| seq.parse().ok())
            .expect("an id of the bench");
        match (down, seq) {
            (true, seq) if seq == hi => lo,
            (true, seq) => seq + 1,
            (false, seq) if seq == lo => hi,
            (false, seq) => seq - 1,
        }
    }

    /// One frame at `size`, and `want` (or, after a page, the block the window itself names).
    fn check(&mut self, size: (u16, u16), want: Option<&str>, before: &str) -> Result<(), String> {
        let rows = frame(&self.app, size.0, size.1)?;
        let anchor = self.anchor();
        let want = match want {
            Some(want) => want.to_owned(),
            None => {
                let shown = block_rows(&self.app, &rows);
                let starts: Vec<&str> = shown
                    .iter()
                    .filter(|(y, _)| event_seq(&rows[*y]).is_some())
                    .map(|(_, id)| id.as_str())
                    .collect();
                let stays = starts.contains(&before)
                    || (starts.is_empty() && shown.iter().any(|(_, id)| id == before));
                if !stays {
                    self.user = true;
                }
                let newest = starts.last().copied();
                let inside = shown.first().map(|(_, id)| id.as_str());
                if stays {
                    before.to_owned()
                } else {
                    newest.or(inside).unwrap_or(before).to_owned()
                }
            }
        };
        if anchor == want {
            Ok(())
        } else {
            Err(format!(
                "the anchor is {anchor}, want {want}\n{}",
                rows.join("\n")
            ))
        }
    }

    /// `step`, its frame, then what may come after it: another size and back, and live events.
    fn run(&mut self, step: Step) -> Result<(), String> {
        let open = detail_id(&self.app).map(|id| (id, return_point(&self.app)));
        let before = self.anchor();
        let want = self.step(step);
        if let Some(want) = want.as_deref()
            && self.anchor() != want
        {
            return Err(format!(
                "{step:?}: {} before any frame, want {want}",
                self.anchor()
            ));
        }
        self.held(step, &open)?;
        self.check(self.size, want.as_deref(), &before)
            .map_err(|why| format!("{step:?}: {why}"))?;
        self.held(step, &open)
    }

    /// An open detail and its return point outlive every event but Esc (D5).
    fn held(
        &self,
        step: Step,
        open: &Option<(String, Option<(String, usize)>)>,
    ) -> Result<(), String> {
        let Some((id, back)) = open else {
            return Ok(());
        };
        if step == Step::Esc {
            return if detail_id(&self.app).is_none() {
                Ok(())
            } else {
                Err("Esc left the detail open".to_owned())
            };
        }
        if detail_id(&self.app).as_ref() != Some(id) {
            return Err(format!("{step:?} closed the detail of {id}"));
        }
        if &return_point(&self.app) != back {
            return Err(format!(
                "{step:?} moved the return point {back:?} -> {:?}",
                return_point(&self.app)
            ));
        }
        Ok(())
    }

    /// Later frames of the same state: the other size, back, and five live events.
    fn aftermath(&mut self) -> Result<(), String> {
        let (here, anchor) = (self.size, self.anchor());
        let other = if here == (40, 8) { (80, 32) } else { (40, 8) };
        for size in [other, (1, 1), here] {
            self.check(size, Some(&anchor), &anchor)
                .map_err(|why| format!("then {}x{}: {why}", size.0, size.1))?;
        }
        self.run(Step::Live)
            .map_err(|why| format!("then live events: {why}"))
    }
}

const SIZES: [(u16, u16); 2] = [(40, 8), (80, 32)];

fn report(failures: &[String], cells: usize) {
    let shown: Vec<&str> = failures.iter().take(12).map(String::as_str).collect();
    assert!(
        failures.is_empty(),
        "{} of {cells} cells break DC-T08ANC-2; the first {}:\n{}\n\nall: {}",
        failures.len(),
        shown.len(),
        shown.join("\n---\n"),
        failures
            .iter()
            .filter_map(|failure| failure.split_once(": ").map(|(cell, _)| cell))
            .collect::<Vec<_>>()
            .join(" | ")
    );
}

/// D6: every event from every state, at 40x8 and 80x32, a frame after every event.
#[test]
fn t08anc_dc2_matrix_every_event_from_every_state_keeps_one_marker_on_the_anchor() {
    let mut failures = Vec::new();
    let mut cells = 0;
    for size in SIZES {
        for state in STATES {
            for step in STEPS {
                cells += 1;
                let mut bench = Bench::new(state, size);
                if let Err(why) = bench.run(step).and_then(|()| bench.aftermath()) {
                    failures.push(format!("{}x{} {state:?}+{step:?}: {why}", size.0, size.1));
                }
            }
        }
    }
    assert_eq!(cells, SIZES.len() * STATES.len() * STEPS.len());
    report(&failures, cells);
}

/// D6, two events deep from 40x8, the size where a window can lie inside one block (`Grow` takes it to
/// 80x32): what one event leaves behind holds for the next one, whatever it is.
#[test]
fn t08anc_dc2_matrix_every_pair_of_events_keeps_one_marker_on_the_anchor() {
    let mut failures = Vec::new();
    let mut cells = 0;
    for state in STATES {
        for first in STEPS {
            for second in STEPS {
                cells += 1;
                let mut bench = Bench::new(state, (40, 8));
                if let Err(why) = bench.run(first).and_then(|()| bench.run(second)) {
                    failures.push(format!("40x8 {state:?}+{first:?}+{second:?}: {why}"));
                }
            }
        }
    }
    assert_eq!(cells, STATES.len() * STEPS.len() * STEPS.len());
    report(&failures, cells);
}

/// T08ANC-R-200 (Codex q17): the AUTO selection's detail, opened with Enter, outlives a live
/// reload; Esc returns to that block at its grapheme offset, as the user's selection.
#[test]
fn t08anc_r200_a_live_reload_keeps_the_detail_opened_from_the_auto_selection() {
    let (_dir, mut app) = load_page(page(1, 40, &[]));
    drawn(&app, 80, 32, "open");
    for _ in 0..2 {
        press(&mut app, KeyCode::Char('l'));
    }
    press(&mut app, KeyCode::Enter);
    drawn(&app, 80, 32, "Enter");
    assert_eq!(detail_id(&app).as_deref(), Some("id-40"));
    let back = return_point(&app);
    assert_eq!(back, Some(("id-40".to_owned(), 2)));
    for hi in [41, 60] {
        app.timeline_changed();
        deliver(&mut app, page(1, hi, &[]));
        assert_eq!(
            detail_id(&app).as_deref(),
            Some("id-40"),
            "T08ANC-R-200: a live reload to #{hi} closed the detail before Esc"
        );
        assert_eq!(return_point(&app), back, "the return point moved");
        let rows = drawn(&app, 80, 32, "live reload under the detail");
        assert!(
            rows.iter().any(|row| row.contains("详情 #40 ")),
            "the detail of #40 is not on screen\n{}",
            rows.join("\n")
        );
    }
    press(&mut app, KeyCode::Esc);
    let rows = drawn(&app, 80, 32, "Esc");
    assert_marker_on(&rows, 40, "Esc returns to #40");
    let offset = app
        .timeline_block_state()
        .anchor()
        .map(|anchor| anchor.grapheme_offset);
    assert_eq!(offset, Some(2), "the grapheme offset came back");
    // Opening it made the selection the user's (D5).
    app.timeline_changed();
    deliver(&mut app, page(1, 80, &[]));
    let rows = drawn(&app, 80, 32, "live after Esc");
    assert_marker_on(&rows, 40, "the read block stays selected");
}

/// D5: the double click opens a detail as Enter does, and the block it shows may leave the fold;
/// Esc then follows the newest block (S3BF1-Q2 (d)).
#[test]
fn t08anc_r200_esc_from_a_detail_whose_block_left_the_fold_follows_the_newest() {
    let (_dir, mut app) = load_page(page(1, 40, &[]));
    drawn(&app, 80, 32, "open");
    app.timeline_click("id-38", true);
    drawn(&app, 80, 32, "double click");
    assert_eq!(detail_id(&app).as_deref(), Some("id-38"));
    app.timeline_changed();
    deliver(&mut app, page(81, 120, &[]));
    drawn(&app, 80, 32, "the block left the fold");
    assert_eq!(detail_id(&app).as_deref(), Some("id-38"));
    press(&mut app, KeyCode::Esc);
    assert_eq!(anchor_id(&app).as_deref(), Some("id-120"));
    let rows = drawn(&app, 80, 32, "Esc");
    assert_marker_on(&rows, 120, "the newest is selected");
    app.timeline_changed();
    deliver(&mut app, page(81, 140, &[]));
    let rows = drawn(&app, 80, 32, "live after Esc");
    assert_marker_on(&rows, 140, "and followed");
}

/// Another Run is a new view (S3BF1-Q2's clarification): attaching it closes the former Run's
/// detail at once, and its newest event is followed. The same Run again is a reload (D5).
#[test]
fn t08anc_r200_another_run_closes_the_detail_and_the_same_run_keeps_it() {
    let (_dir, mut app) = load_page(page(1, 40, &[]));
    press(&mut app, KeyCode::Enter);
    drawn(&app, 80, 32, "Enter");
    app.timeline_attach("R");
    deliver(&mut app, page(1, 50, &[]));
    drawn(&app, 80, 32, "the same Run again");
    assert_eq!(detail_id(&app).as_deref(), Some("id-40"));
    app.timeline_attach("R2");
    deliver(&mut app, page(101, 140, &[]));
    assert_eq!(detail_id(&app), None, "another Run closes the detail");
    let rows = drawn(&app, 80, 32, "another Run");
    assert_marker_on(&rows, 140, "its newest event");
}

/// T08ANC-R-201 (Codex p15, its sizes in its order): wrapped rows, then Home, pages and steps,
/// with three resizes after every one of them.
#[test]
fn t08anc_r201_wrapped_rows_keep_one_marker_through_pages_and_resizes() {
    let text = "a summary long enough to wrap over several lines at every width used below 0123456789abcdef";
    let (_dir, mut app) = load_page(page_with(1, 40, |_| text.to_owned()));
    let keys = std::iter::once(None)
        .chain([Some(KeyCode::Home)])
        .chain([Some(KeyCode::PageUp); 4])
        .chain([Some(KeyCode::PageDown); 4])
        .chain([Some(KeyCode::Up); 12])
        .chain([Some(KeyCode::Down); 12]);
    for (n, key) in keys.enumerate() {
        if let Some(code) = key {
            press(&mut app, code);
        }
        let mut anchor = None;
        for (width, height) in [(100, 16), (79, 18), (120, 24), (40, 8)] {
            let what = format!("T08ANC-R-201: key {n} {key:?}");
            drawn(&app, width, height, &what);
            let now = anchor_id(&app);
            assert_eq!(
                *anchor.get_or_insert_with(|| now.clone()),
                now,
                "{what}: the resize to {width}x{height} moved the selection"
            );
        }
    }
}

/// T08ANC-R-201 (Codex q18): PageUp at 80x32 selects the page's newest event; a 40x8 window shows
/// that same event, and so does the wide one again.
#[test]
fn t08anc_r201_a_page_then_a_resize_keeps_the_selected_row() {
    let (_dir, mut app) = load_page(page_with(1, 90, |_| "abcde".repeat(11)));
    drawn(&app, 80, 32, "load");
    press(&mut app, KeyCode::PageUp);
    let paged = drawn(&app, 80, 32, "PageUp");
    let selected = *events(&paged).last().expect("a page of events");
    assert!(selected < 90, "PageUp left the tail");
    assert_marker_on(&paged, selected, "PageUp");
    for (width, height) in [(40, 8), (120, 40), (80, 32)] {
        let rows = drawn(&app, width, height, "T08ANC-R-201: resize after PageUp");
        assert_marker_on(&rows, selected, &format!("resize to {width}x{height}"));
    }
}

/// T08ANC-R-202 (Codex p06): PageUp before the first frame seeks the older page, which arrives
/// before any frame too. The anchor is a block of that page at once.
#[test]
fn t08anc_r202_an_older_page_before_the_first_frame_anchors_in_that_page() {
    let (_dir, mut app) = load_page(page(61, 100, &[]));
    press(&mut app, KeyCode::PageUp);
    queue_seek(&mut app, true);
    deliver(&mut app, page(21, 60, &[]));
    assert_eq!(
        anchor_id(&app).as_deref(),
        Some("id-60"),
        "T08ANC-R-202: the anchor after the older page arrived"
    );
    let rows = drawn(&app, 100, 16, "T08ANC-R-202: the first frame");
    assert_marker_on(&rows, 60, "the older page's newest event");
}

/// T08ANC-R-202 (Codex q25): the page arrives while the terminal is one cell. No frame without
/// body room decides anything; the first one with room shows the page's event.
#[test]
fn t08anc_r202_a_page_that_arrives_at_one_cell_is_settled_by_the_next_real_frame() {
    for (older, want) in [(true, 60), (false, 101)] {
        let (_dir, mut app) = load_page(page(61, 100, &[]));
        drawn(&app, 80, 32, "open");
        press(&mut app, if older { KeyCode::Home } else { KeyCode::End });
        drawn(&app, 80, 32, "at the edge");
        press(
            &mut app,
            if older {
                KeyCode::PageUp
            } else {
                KeyCode::PageDown
            },
        );
        queue_seek(&mut app, older);
        drawn(&app, 1, 1, "one cell");
        let next = if older {
            page(21, 60, &[])
        } else {
            page(101, 140, &[])
        };
        deliver(&mut app, next);
        let id = format!("id-{want}");
        assert_eq!(
            anchor_id(&app).as_deref(),
            Some(id.as_str()),
            "T08ANC-R-202: the anchor names a block of the page that left (older: {older})"
        );
        drawn(&app, 1, 1, "still one cell");
        let rows = drawn(&app, 80, 32, "T08ANC-R-202: restored");
        assert_marker_on(&rows, want, "the block nearest the boundary");
        let rows = drawn(&app, 40, 8, "T08ANC-R-202: then 40x8");
        assert_marker_on(&rows, want, "and it stays");
    }
}

/// The `>` row of a window that lies inside one block: the window's first block row, with the
/// block's own text after the marker.
#[track_caller]
fn assert_inside_marker(app: &App, rows: &[String], id: &str, what: &str) {
    let shown = block_rows(app, rows);
    assert!(
        events(rows).is_empty(),
        "{what}: a block starts in the window"
    );
    assert!(
        shown.iter().all(|(_, owner)| owner == id),
        "{what}: {shown:?}"
    );
    let (first, _) = shown.first().expect("block rows");
    assert!(
        rows[*first].starts_with("> ") && rows[*first].contains("abcde"),
        "{what}: the first body row is {:?}\n{}",
        rows[*first],
        rows.join("\n")
    );
    assert_eq!(anchor_id(app).as_deref(), Some(id), "{what}");
}

/// T08ANC-R-203 (Codex q19): PageUp from the short newest event into the 500-byte one before it.
#[test]
fn t08anc_r203_a_window_inside_one_tall_event_marks_its_first_row() {
    let (_dir, mut app) = load_page(page(1, 8, &[7]));
    let rows = drawn(&app, 40, 8, "the short tail");
    assert_marker_on(&rows, 8, "the short tail");
    press(&mut app, KeyCode::PageUp);
    let rows = drawn(&app, 40, 8, "T08ANC-R-203: PageUp");
    assert_inside_marker(&app, &rows, "id-7", "T08ANC-R-203: PageUp");
    press(&mut app, KeyCode::PageDown);
    let rows = drawn(&app, 40, 8, "PageDown");
    assert_marker_on(&rows, 8, "PageDown returns to the tail");
    // Every row of the tall event can still be paged to, one marker on each window.
    let mut windows = 0;
    while !events(&rows_after(&mut app, KeyCode::PageUp)).contains(&1) {
        windows += 1;
        assert!(windows < 20, "PageUp never reaches the first event");
    }
    assert!(windows >= 2, "the tall event spans {windows} windows");
}

#[track_caller]
fn rows_after(app: &mut App, code: KeyCode) -> Vec<String> {
    press(app, code);
    drawn(app, 40, 8, &format!("{code:?}"))
}

/// T08ANC-R-203 (Codex q20): the followed newest event is itself taller than the window.
#[test]
fn t08anc_r203_a_followed_newest_event_taller_than_the_window_is_marked() {
    let (_dir, mut app) = load_page(page(1, 8, &[8]));
    let rows = drawn(&app, 80, 32, "open");
    assert_marker_on(&rows, 8, "it fits 80x32");
    let rows = drawn(&app, 40, 8, "T08ANC-R-203: 40x8");
    assert_inside_marker(&app, &rows, "id-8", "T08ANC-R-203: 40x8");
    // Still the follow view: a live event takes the tail.
    app.timeline_changed();
    deliver(&mut app, page(1, 9, &[8]));
    let rows = drawn(&app, 40, 8, "live");
    assert_marker_on(&rows, 9, "the live event is followed");
}

/// T08ANC-R-203 (Codex q24): the older page's newest event is taller than the window.
#[test]
fn t08anc_r203_an_older_page_with_a_tall_newest_event_is_marked() {
    let (_dir, mut app) = load_page(page(9, 28, &[]));
    drawn(&app, 40, 8, "load");
    press(&mut app, KeyCode::Home);
    drawn(&app, 40, 8, "Home");
    press(&mut app, KeyCode::PageUp);
    queue_seek(&mut app, true);
    deliver(&mut app, page(1, 8, &[8]));
    assert_eq!(
        anchor_id(&app).as_deref(),
        Some("id-8"),
        "T08ANC-R-203: the selection points outside the loaded fold"
    );
    let rows = drawn(&app, 40, 8, "T08ANC-R-203: the older page");
    assert_inside_marker(&app, &rows, "id-8", "T08ANC-R-203: the older page");
}

/// The marker never widens its row: a continuation row that filled the width is cut for it.
#[test]
fn t08anc_r203_the_marker_row_of_a_full_row_is_cut_not_widened() {
    let (_dir, app) = load_page(page(1, 8, &[8]));
    let rows = drawn(&app, 40, 8, "40x8");
    let (at, _) = block_rows(&app, &rows).remove(0);
    let line = app.frame_body.borrow().lines[at - 1].to_string();
    assert_eq!(UnicodeWidthStr::width(line.as_str()), 40, "{line:?}");
    assert!(line.starts_with("> ") && line.ends_with('…'), "{line:?}");
}

/// A list window shorter than the rows above the list: PageUp to the top would show no event at
/// all, so the oldest one, the nearest, is selected and brought in.
#[test]
fn t08anc_dc2_a_page_to_rows_above_every_event_selects_the_oldest() {
    let (_dir, mut app) = load_page(page(1, 12, &[]));
    for (width, height) in [(40, 5), (40, 4)] {
        press(&mut app, KeyCode::End);
        drawn(&app, width, height, "End");
        for n in 0..16 {
            press(&mut app, KeyCode::PageUp);
            drawn(&app, width, height, &format!("PageUp {n}"));
        }
        assert_eq!(anchor_id(&app).as_deref(), Some("id-1"), "{width}x{height}");
        press(&mut app, KeyCode::PageDown);
        drawn(&app, width, height, "PageDown");
        assert_ne!(
            anchor_id(&app).as_deref(),
            Some("id-1"),
            "{width}x{height}: PageDown leaves the top"
        );
    }
}

/// D2 `Follow`: a scroll offset another view left behind does not move the followed tail.
#[test]
fn t08anc_dc2_the_follow_view_is_the_tail_whatever_offset_another_view_left() {
    let (_dir, mut app) = load_page(page(1, 40, &[]));
    drawn(&app, 80, 32, "open");
    press(&mut app, KeyCode::Esc);
    assert!(!app.timeline_active());
    app.body_scroll = 9;
    app.scroll_doc = 43;
    app.enter_timeline();
    // The frame between the entry and the read's answer.
    let rows = drawn(&app, 80, 32, "entered again");
    assert_marker_on(&rows, 40, "the tail");
}

/// Keys of one read of the terminal are applied before the next frame, and the worker's answer may be
/// too: the pages add up, and that answer does not take them back.
#[test]
fn t08anc_dc2_pages_before_a_frame_add_up_and_outlive_a_reload() {
    let (_dir, mut app) = load_page(page(1, 90, &[]));
    let (_other, mut single) = load_page(page(1, 90, &[]));
    drawn(&app, 80, 32, "open");
    drawn(&single, 80, 32, "open");
    for _ in 0..2 {
        press(&mut app, KeyCode::PageUp);
        press(&mut single, KeyCode::PageUp);
        drawn(&single, 80, 32, "PageUp");
    }
    app.timeline_changed();
    deliver(&mut app, page(1, 91, &[]));
    let rows = drawn(&app, 80, 32, "two pages and a live event, one frame");
    let want = drawn(&single, 80, 32, "two pages, two frames");
    assert_eq!(events(&rows), events(&want), "the second page is not lost");
    assert_eq!(anchor_id(&app), anchor_id(&single));
}

/// S3BF1-Q2 (c) at one cell: the older page arrived and R was pressed before any frame had room;
/// the page's selection is the user's and still loaded, so it stays.
#[test]
fn t08anc_dc2_a_refresh_at_one_cell_keeps_the_selection_an_older_page_made() {
    let (_dir, mut app) = load_page(page(61, 100, &[]));
    drawn(&app, 80, 32, "open");
    queue_seek(&mut app, true);
    deliver(&mut app, page(21, 60, &[]));
    drawn(&app, 1, 1, "one cell");
    press(&mut app, KeyCode::Char('R'));
    deliver(&mut app, page(21, 90, &[]));
    drawn(&app, 1, 1, "R at one cell");
    let rows = drawn(&app, 80, 32, "restored");
    assert_marker_on(&rows, 60, "R keeps the page's selection");
}

/// A selection the window moves to comes in whole when it fits: End from the top shows the tail the
/// load showed, the wrapped newest event with all its rows, and Up past the top does the same.
#[test]
fn t08anc_dc2_a_selection_brought_into_the_window_shows_all_its_rows() {
    for (width, height, rows_each) in [(40, 8, 4), (80, 32, 3)] {
        let (_dir, mut app) = load_page(page_with(1, 60, |_| "abcde".repeat(20)));
        let tail = drawn(&app, width, height, "load");
        press(&mut app, KeyCode::Home);
        drawn(&app, width, height, "Home");
        press(&mut app, KeyCode::End);
        let end = drawn(&app, width, height, "End");
        assert_eq!(end, tail, "{width}x{height}: End is the tail again");
        for n in 0..40 {
            press(&mut app, KeyCode::Up);
            let rows = drawn(&app, width, height, &format!("Up {n}"));
            let anchor = anchor_id(&app);
            let shown = block_rows(&app, &rows)
                .iter()
                .filter(|(_, id)| Some(id) == anchor.as_ref())
                .count();
            assert_eq!(
                shown,
                rows_each,
                "{width}x{height} Up {n}: {anchor:?} shows {shown} of its rows\n{}",
                rows.join("\n")
            );
        }
    }
}

/// A click, Up or Down on a row the window shows moves the selection, never the window, also after
/// the reconcile moved that window (D2: `Pin` moves it only when the marker row is outside). A detail
/// returns to that window too, and none of it scrolls the Workspace, which shares `body_scroll`.
#[test]
fn t08anc_dc2_a_selection_inside_a_moved_window_does_not_move_it() {
    let (_dir, mut app) = load_page(page(1, 90, &[]));
    drawn(&app, 80, 32, "open");
    press(&mut app, KeyCode::Home);
    for _ in 0..39 {
        press(&mut app, KeyCode::Down);
    }
    let before = events(&drawn(&app, 80, 32, "#40"));
    assert!(
        before.first() > Some(&1) && before.last() < Some(&90),
        "a window in the middle: {before:?}"
    );
    let target = before[before.len() / 2];
    app.timeline_click(&format!("id-{target}"), false);
    let rows = drawn(&app, 80, 32, "click");
    assert_marker_on(&rows, target, "click");
    assert_eq!(events(&rows), before, "the click moved the window");
    for (code, want) in [(KeyCode::Up, target - 1), (KeyCode::Down, target)] {
        press(&mut app, code);
        let rows = drawn(&app, 80, 32, "step");
        assert_marker_on(&rows, want, &format!("{code:?}"));
        assert_eq!(events(&rows), before, "{code:?} moved the window");
    }
    press(&mut app, KeyCode::Enter);
    drawn(&app, 80, 32, "Enter");
    press(&mut app, KeyCode::Esc);
    let rows = drawn(&app, 80, 32, "Esc");
    assert_marker_on(&rows, target, "Esc");
    assert_eq!(events(&rows), before, "the detail moved the window");
    // Esc and the next key in one read of the terminal: the last frame was the detail's, not a list.
    press(&mut app, KeyCode::Enter);
    drawn(&app, 80, 32, "Enter");
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Up);
    let rows = drawn(&app, 80, 32, "Esc and Up");
    assert_marker_on(&rows, target - 1, "Esc and Up");
    assert_eq!(events(&rows), before, "Esc and Up moved the window");
    assert_eq!(app.body_scroll, 0, "the Workspace would open scrolled up");
}
