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
pub(in crate::tui::app) fn queue_seek(app: &mut App, older: bool) {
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

/// The marker never widens its row. `> … ` takes the gutter of a continuation row that fills the width, so the row keeps
/// all of its text (DC-PK5A-ROWS W3); the ASCII mark is two cells wider than the gutter, and the text is cut for it.
#[test]
fn t08anc_r203_the_marker_row_of_a_full_row_is_cut_not_widened() {
    let (_dir, mut app) = load_page(page(1, 8, &[8]));
    for (icons, mark, end) in [
        (IconSet::Auto, "> … ", "e"),
        (IconSet::Ascii, "> ... ", "..."),
    ] {
        app.look.icons = icons;
        let rows = drawn(&app, 40, 8, "40x8");
        let (at, _) = block_rows(&app, &rows).remove(0);
        let line = app.frame_body.borrow().lines[at - 1].to_string();
        assert_eq!(crate::tui::tests::expected_width(&line), 40, "{line:?}");
        assert!(line.starts_with(mark) && line.ends_with(end), "{line:?}");
        let text = line.trim_start_matches(mark).trim_end_matches("...");
        assert!("abcde".repeat(9).contains(text), "{line:?}");
        assert!(text.len() >= 31, "{line:?}");
    }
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

/// T08ANC-R-301, DC-T08ANC-2 D2a (ADR-041 decision 13): whatever event came before it, one draw measures the
/// Timeline's rows once, reconciles once and lays rows out once; so does the next draw of the same state, which shows
/// the same rows: what the reconcile step chose after the measure is already on its own frame.
#[test]
fn t08anc_r301_every_frame_measures_reconciles_and_lays_out_once() {
    let mut failures = Vec::new();
    let mut cells = 0;
    for size in SIZES {
        for state in STATES {
            for step in STEPS {
                let mut bench = Bench::new(state, size);
                bench.step(step);
                let mut shown: Option<Vec<String>> = None;
                for draw_no in ["its frame", "the next draw"] {
                    cells += 1;
                    bench.app.timeline.frame_steps.set([0; 3]);
                    let rows = draw(&bench.app, bench.size.0, bench.size.1);
                    if shown.get_or_insert_with(|| rows.clone()) != &rows {
                        failures.push(format!(
                            "{}x{} {state:?}+{step:?}: the next draw differs:\n{}",
                            size.0,
                            size.1,
                            rows.join("\n")
                        ));
                    }
                    let steps = bench.app.timeline.frame_steps.get();
                    if steps != [1, 1, 1] {
                        failures.push(format!(
                            "{}x{} {state:?}+{step:?}: {draw_no} did [measure, reconcile, lay out] {steps:?} times",
                            size.0, size.1
                        ));
                    }
                }
            }
        }
    }
    assert_eq!(cells, 2 * SIZES.len() * STATES.len() * STEPS.len());
    report(&failures, cells);
}

/// The same with a pinned hint under the list, which takes a row of its own from the body.
#[test]
fn t08anc_r301_a_frame_with_a_pinned_row_lays_the_list_out_once() {
    for (width, height) in SIZES {
        let (_dir, mut app) = load_page(page(1, 90, &[]));
        app.input_hint = Some("a hint".to_owned());
        for code in [KeyCode::Home, KeyCode::End, KeyCode::PageUp] {
            press(&mut app, code);
            app.timeline.frame_steps.set([0; 3]);
            let rows = drawn(&app, width, height, &format!("{code:?}"));
            assert!(rows.iter().any(|row| row.contains("a hint")), "the hint");
            assert_eq!(
                app.timeline.frame_steps.get(),
                [1, 1, 1],
                "T08ANC-R-301: {code:?} at {width}x{height}"
            );
        }
    }
}

/// D2a measures a frame's rows before the reconcile step may move the `>`: the marker never changes how many rows an
/// event takes, at any width.
#[test]
fn t08anc_r301_the_marker_never_changes_the_height_of_a_row() {
    let samples = [
        "word",
        "",
        "a summary of several words, each of them short",
        "每个字占两格 每个字占两格",
        "abcdeabcdeabcdeabcdeabcdeabcdeabcdeabcdeabcde",
    ];
    for sample in samples {
        let (_dir, app) = load_page(page_with(1, 1, |_| sample.to_owned()));
        let source = viewport::Descriptor::Timeline(1);
        for width in 1..=60 {
            assert_eq!(
                wrap_text(&source.line(&app, true), width).len(),
                wrap_text(&source.line(&app, false), width).len(),
                "{sample:?} at width {width}"
            );
        }
    }
}

/// A host whose Timeline holds the events `1..=last`, `per_page` to a page. Its pages reach the app through the
/// product's reader ([`crate::timeline::load_timeline`]), so a fold's edges, their cursors and both directions are the
/// real ones; the tests below only press keys.
struct Desk {
    _dir: tempfile::TempDir,
    app: App,
    peer: crate::tui::t10tx_tests::Peer,
    size: (u16, u16),
    last: u64,
    per_page: u64,
    summary: String,
    what: String,
}

impl Desk {
    /// The Timeline at `level`, loaded and drawn on its newest page.
    fn open(size: (u16, u16), level: Level, summary: &str, last: u64, per_page: u64) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
        app.attach("R", "RUNNING");
        app.enter_timeline();
        let mut desk = Self {
            _dir: dir,
            app,
            peer: crate::tui::t10tx_tests::Peer::new().expect("peer"),
            size,
            last,
            per_page,
            summary: summary.to_owned(),
            what: format!("{}x{} {level:?}", size.0, size.1),
        };
        desk.settle();
        if level == Level::Iteration {
            desk.key(KeyCode::Char('i'));
            desk.settle();
        }
        assert_eq!(desk.app.timeline.query.level, level);
        desk.frame("open");
        let id = format!("id-{last}");
        assert_eq!(anchor_id(&desk.app).as_deref(), Some(id.as_str()));
        desk
    }

    /// The page `path` asks for, its events in the order it asks for.
    fn page(&self, path: &str) -> serde_json::Value {
        let value = |name: &str| {
            path.split(['?', '&'])
                .find_map(|part| part.strip_prefix(name)?.strip_prefix('='))
        };
        let number = |name: &str| value(name).and_then(|n| n.parse::<u64>().ok());
        let cursor = value("cursor").and_then(|c| c.strip_prefix("c-")?.parse::<u64>().ok());
        let older = value("order") == Some("desc");
        let (lo, hi) = if older {
            let end = cursor
                .or(number("before_seq"))
                .map_or(self.last, |seq| seq - 1);
            (end.saturating_sub(self.per_page - 1).max(1), end)
        } else {
            let start = cursor
                .or(number("after_seq"))
                .expect("an ascending read starts after an event")
                + 1;
            (start, (start + self.per_page - 1).min(self.last))
        };
        let mut items: Vec<_> = page_with(lo, hi, |_| self.summary.clone())
            .blocks()
            .cloned()
            .collect();
        let next = if older {
            items.reverse();
            (lo > 1).then(|| format!("c-{lo}"))
        } else {
            (hi < self.last).then(|| format!("c-{hi}"))
        };
        serde_json::to_value(hoh_core::persistence::TimelinePage {
            items,
            next_cursor: next,
            watermark: i64::try_from(self.last).expect("a small seq"),
        })
        .expect("page json")
    }

    /// Answer the read the app waits for; the path it asked for. `None`: it waits for none.
    fn answer(&mut self) -> Option<String> {
        let query = self.app.take_pending_timeline_read()?;
        let (host, asked) = (self.peer.conn.host(), query.clone());
        let read = std::thread::spawn(move || {
            crate::timeline::load_timeline(&host, &asked).map_err(|error| error.to_string())
        });
        let (mut socket, path) = self.peer.accept().expect("the read reaches the host");
        crate::tui::t10tx_tests::reply(&mut socket, 200, self.page(&path)).expect("reply");
        drop(socket);
        let fold = read.join().expect("reader").expect("a page");
        self.app.apply_timeline_read(&query, Ok(fold));
        Some(path)
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            if self.answer().is_none() {
                return;
            }
        }
        panic!("{}: a Timeline read never settles", self.what);
    }

    #[track_caller]
    fn frame(&self, what: &str) -> Vec<String> {
        drawn(
            &self.app,
            self.size.0,
            self.size.1,
            &format!("{}: {what}", self.what),
        )
    }

    /// One key and its frame.
    #[track_caller]
    fn key(&mut self, code: KeyCode) -> Vec<String> {
        press(&mut self.app, code);
        self.frame(&format!("{code:?}"))
    }

    /// The direction of the page seek that waits for the worker. The query keeps a seek it has read, so the read it
    /// waits for decides.
    fn seeks(&self) -> Option<bool> {
        let state = &self.app.timeline;
        state
            .query
            .seek
            .as_ref()
            .filter(|_| state.pending)
            .map(|seek| seek.older)
    }

    /// Press `code`, a frame after each press, until a page seek is queued: how many presses, and its direction.
    #[track_caller]
    fn presses_to_seek(&mut self, code: KeyCode, most: usize) -> (usize, bool) {
        for n in 1..=most {
            self.key(code);
            if let Some(older) = self.seeks() {
                return (n, older);
            }
        }
        panic!(
            "T08ANC-R-300: {}: {most} presses of {code:?} asked for no neighbour page; anchor {:?}",
            self.what,
            anchor_id(&self.app)
        );
    }

    /// The rows of the document the last frame's window showed.
    fn window(&self) -> std::ops::Range<usize> {
        let body = self.app.frame_body.borrow();
        let end = body.doc_len - body.reveal.from_end;
        end - body.reveal.room..end
    }
}

/// T08ANC-R-300 (Codex, round 3), with real keys: Home, then PageUp until the older page is asked for, its arrival, and
/// PageDown back to the page it came from.
#[track_caller]
fn home_then_page_up_reaches_the_older_page(size: (u16, u16), level: Level, summary: &str) {
    let mut desk = Desk::open(size, level, summary, 100, 40);
    desk.key(KeyCode::Home);
    assert_eq!(anchor_id(&desk.app).as_deref(), Some("id-61"), "Home");
    let (presses, older) = desk.presses_to_seek(KeyCode::PageUp, 8);
    assert!(older, "{}: PageUp seeks older events", desk.what);
    assert!(presses <= 2, "{}: {presses} presses of PageUp", desk.what);
    let path = desk.answer().expect("the older page is read");
    assert!(
        path.contains("order=desc") && path.contains("cursor=c-61"),
        "{}: the page before #61 with its cursor: {path}",
        desk.what
    );
    // D3: the older page's newest event, before any frame.
    assert_eq!(
        anchor_id(&desk.app).as_deref(),
        Some("id-60"),
        "{}: the anchor when the older page arrived",
        desk.what
    );
    let rows = desk.frame("the older page");
    assert_marker_on(&rows, 60, "the older page's newest event");
    assert_eq!(desk.frame("the next draw"), rows);
    assert!(
        events(&rows).iter().all(|seq| (21..=60).contains(seq)),
        "{rows:?}"
    );
    let (presses, older) = desk.presses_to_seek(KeyCode::PageDown, 1);
    assert!(presses == 1 && !older, "PageDown at the older page's tail");
    let path = desk.answer().expect("the newer page is read");
    assert!(
        path.contains("order=asc") && path.contains("after_seq=60"),
        "{}: the page after #60: {path}",
        desk.what
    );
    assert_eq!(anchor_id(&desk.app).as_deref(), Some("id-61"));
    let rows = desk.frame("the newer page again");
    assert_marker_on(&rows, 61, "the newer page's oldest event");
}

/// 100 bytes without a space: an event takes four rows at 40 columns.
fn wrapped() -> String {
    "abcde".repeat(20)
}

#[test]
fn t08anc_r300_home_then_page_up_reaches_the_older_page_at_40x8_iteration() {
    home_then_page_up_reaches_the_older_page((40, 8), Level::Iteration, &wrapped());
}

#[test]
fn t08anc_r300_home_then_page_up_reaches_the_older_page_at_40x5_project() {
    home_then_page_up_reaches_the_older_page((40, 5), Level::Project, "word");
}

/// The two controls of round 3: at these sizes the topmost window shows the oldest event.
#[test]
fn t08anc_r300_control_80x32_iteration_and_40x8_project_reach_the_older_page() {
    home_then_page_up_reaches_the_older_page((80, 32), Level::Iteration, &wrapped());
    home_then_page_up_reaches_the_older_page((40, 8), Level::Project, &wrapped());
}

/// From the tail of the newest page to the first event of the history with PageUp alone, at every small size: each event
/// is on some frame, the neighbour page is asked for at each top, and no press past a page's own rows is lost.
#[test]
fn t08anc_r300_page_up_alone_reads_the_whole_history_at_every_small_size() {
    let mut failures = Vec::new();
    for level in [Level::Project, Level::Iteration] {
        for summary in ["word".to_owned(), wrapped()] {
            for size in [(40, 4), (40, 5), (40, 6), (40, 8), (60, 11), (80, 12)] {
                let mut desk = Desk::open(size, level, &summary, 24, 8);
                let cell = format!("{} {}-byte summaries", desk.what, summary.len());
                let mut seen: std::collections::BTreeSet<u64> =
                    events(&desk.frame("the tail")).into_iter().collect();
                for lo in [17, 9, 1] {
                    let (doc, room) = {
                        let body = desk.app.frame_body.borrow();
                        (body.doc_len, body.reveal.room)
                    };
                    let mut presses = 0;
                    while desk.seeks().is_none() && presses <= doc.div_ceil(room) {
                        presses += 1;
                        seen.extend(events(&desk.key(KeyCode::PageUp)));
                    }
                    let asked = desk.answer();
                    if lo == 1 {
                        assert_eq!(asked, None, "{cell}: nothing before #1");
                    } else if asked.is_none_or(|path| !path.contains(&format!("cursor=c-{lo}"))) {
                        failures.push(format!(
                            "{cell}: {presses} presses in {doc} rows, {room} at a time, read nothing before #{lo}"
                        ));
                        break;
                    } else {
                        seen.extend(events(&desk.frame("the older page")));
                    }
                }
                let missing: Vec<u64> = (1..=24).filter(|seq| !seen.contains(seq)).collect();
                if !missing.is_empty() {
                    failures.push(format!("{cell}: never on a frame: {missing:?}"));
                }
            }
        }
    }
    report(&failures, 2 * 2 * 6);
}

/// What comes between two presses of PageUp, by name.
type Happening = (&'static str, fn(&mut Desk));

/// D7: the position a page reached is not lost to the frames and events between two presses of PageUp: another draw,
/// a frame of one cell, a larger terminal, a reload, a detail and Esc.
#[test]
fn t08anc_r300_the_page_position_outlives_what_comes_between_two_pages() {
    let between: [Happening; 6] = [
        ("nothing", |_| {}),
        ("a draw", |desk| {
            desk.frame("again");
        }),
        ("one cell", |desk| {
            draw(&desk.app, 1, 1);
            desk.frame("restored");
        }),
        ("a larger terminal", |desk| {
            drawn(&desk.app, 80, 32, "larger");
            desk.frame("restored");
        }),
        ("a live reload", |desk| {
            desk.app.timeline_changed();
            assert!(desk.answer().is_some_and(|path| !path.contains("cursor=")));
            desk.frame("reloaded");
        }),
        ("a detail", |desk| {
            desk.key(KeyCode::Enter);
            assert_eq!(detail_id(&desk.app).as_deref(), Some("id-61"));
            desk.key(KeyCode::Esc);
        }),
    ];
    let mut failures = Vec::new();
    for (name, event) in between {
        let mut desk = Desk::open((40, 8), Level::Iteration, &wrapped(), 100, 40);
        desk.key(KeyCode::Home);
        desk.key(KeyCode::PageUp);
        assert_eq!(desk.seeks(), None, "still on the way");
        event(&mut desk);
        assert_eq!(anchor_id(&desk.app).as_deref(), Some("id-61"), "{name}");
        desk.key(KeyCode::PageUp);
        if desk.seeks() != Some(true) {
            failures.push(format!(
                "{name}: T08ANC-R-300: the second PageUp asked for nothing"
            ));
        }
    }
    report(&failures, between.len());
}

/// D7: a selection and the follow view join the two positions again, so the next page starts where the window on screen
/// ends: no row is skipped and none is shown twice.
#[test]
fn t08anc_r300_a_selection_or_a_follow_joins_the_two_positions_again() {
    let joins: [Happening; 3] = [
        ("Down", |desk| {
            for _ in 0..3 {
                desk.key(KeyCode::Down);
            }
        }),
        ("a click", |desk| {
            desk.key(KeyCode::PageDown);
            let id = anchor_id(&desk.app).expect("an anchor");
            desk.key(KeyCode::Home);
            desk.key(KeyCode::PageUp);
            desk.app.timeline_click(&id, false);
            desk.frame("click");
        }),
        ("a follow", |desk| {
            desk.key(KeyCode::Char('p'));
            desk.settle();
            desk.key(KeyCode::Char('i'));
            desk.settle();
            desk.frame("another view");
        }),
    ];
    for (name, join) in joins {
        let mut desk = Desk::open((40, 8), Level::Iteration, &wrapped(), 100, 40);
        desk.key(KeyCode::Home);
        let top = desk.window();
        desk.key(KeyCode::PageUp);
        assert_eq!(desk.window(), top, "{name}: the oldest event stays shown");
        join(&mut desk);
        let before = desk.window();
        desk.key(KeyCode::PageUp);
        assert_eq!(desk.seeks(), None, "{name}");
        assert_eq!(
            desk.window().end,
            before.start,
            "{name}: PageUp continues from the rows on screen"
        );
    }
}

/// D7 across a resize: the rows of another width are other rows, so the position goes with the window on screen. PageUp
/// at 80x32, then 40x8: the next PageUp shows the rows just above.
#[test]
fn t08anc_r300_a_page_after_a_resize_continues_from_the_rows_on_screen() {
    let mut desk = Desk::open((80, 32), Level::Iteration, &wrapped(), 100, 40);
    desk.key(KeyCode::PageUp);
    let anchor = anchor_id(&desk.app);
    desk.size = (40, 8);
    desk.frame("40x8");
    assert_eq!(
        anchor_id(&desk.app),
        anchor,
        "the resize keeps the selection"
    );
    for code in [KeyCode::PageUp, KeyCode::PageUp, KeyCode::PageDown] {
        let before = desk.window();
        desk.key(code);
        let now = desk.window();
        if code == KeyCode::PageUp {
            assert_eq!(now.end, before.start, "{code:?}");
        } else {
            assert_eq!(now.start, before.end, "{code:?}");
        }
    }
}

/// D2a: the block a page's frame selects is named on that frame already, by the anchor line and the `>`, at both
/// places the anchor line has.
#[test]
fn t08anc_r301_a_page_names_its_selection_on_its_own_frame() {
    for level in [Level::Project, Level::Iteration] {
        let mut desk = Desk::open((80, 32), level, "word", 40, 40);
        let rows = desk.key(KeyCode::PageUp);
        let id = anchor_id(&desk.app).expect("an anchor");
        assert_ne!(id, "id-40", "{}: the page left the tail", desk.what);
        assert!(
            anchor_line_names(&rows, &id),
            "{}: the anchor line does not name {id}\n{}",
            desk.what,
            rows.join("\n")
        );
        assert_eq!(desk.frame("the next draw"), rows, "{}", desk.what);
    }
}

/// D7, two keys in one read of the terminal: PageDown and PageUp without a frame between them lead back to the window
/// they started from, not to the position above it.
#[test]
fn t08anc_r300_a_page_down_and_up_before_a_frame_return_to_the_window() {
    let mut desk = Desk::open((40, 8), Level::Iteration, &wrapped(), 100, 40);
    desk.key(KeyCode::Home);
    let top = desk.window();
    desk.key(KeyCode::PageUp);
    press(&mut desk.app, KeyCode::PageDown);
    press(&mut desk.app, KeyCode::PageUp);
    desk.frame("PageDown and PageUp");
    assert_eq!(desk.window(), top);
    assert_eq!(desk.presses_to_seek(KeyCode::PageUp, 2), (2, true));
}

/// DC-T08ANC-2 D7 (AC-016-03): returning from detail keeps the list pinned. After a shrink inside
/// the oldest block, PageUp must read the rows immediately above the new window.
#[test]
fn t08anc_r400_page_up_after_detail_and_shrink_skips_no_rows() {
    let summary = ('A'..='L')
        .map(|c| c.to_string().repeat(40))
        .collect::<String>()
        + &"M".repeat(20);
    let mut desk = Desk::open((40, 8), Level::Iteration, &summary, 100, 40);
    desk.key(KeyCode::Home);
    desk.key(KeyCode::PageUp);
    assert_eq!(desk.seeks(), None);
    desk.key(KeyCode::Enter);
    assert_eq!(detail_id(&desk.app).as_deref(), Some("id-61"));
    desk.key(KeyCode::Esc);
    assert_eq!(detail_id(&desk.app), None);
    assert_eq!(desk.window(), 5..10);

    desk.size = (41, 5);
    desk.frame("shrink inside #61");
    let before = desk.window();
    assert_eq!(before, 8..10);
    assert_eq!(desk.seeks(), None);
    desk.key(KeyCode::PageUp);
    let first = desk.window();
    assert_eq!(desk.seeks(), None, "still inside #61");
    desk.key(KeyCode::PageUp);
    let second = desk.window();
    assert_eq!(desk.seeks(), None, "still on the page starting at #61");
    assert_eq!(
        first.end, before.start,
        "PageUp skipped a row after resize: {before:?} -> {first:?} -> {second:?}"
    );
    assert_eq!(first, 6..8);
    assert_eq!(second.end, first.start, "PageUp must keep moving");
    assert_eq!(second, 4..6);
}

#[test]
fn s5b3_timeline_home_keeps_the_title_and_anchor_in_the_wrapped_page() {
    // The tail cut falls inside #2. Moving it to the end of #2 would
    // put all three Timeline header rows beyond the Home window.
    let (_dir, mut app) = load_page(page(1, 4, &[2]));
    assert_marker_on(&draw(&app, 40, 16), 4, "follow");
    press(&mut app, KeyCode::Home);
    let rows = draw(&app, 40, 16);
    assert_marker_on(&rows, 1, "Home");
    assert_eq!(events(&rows).first(), Some(&1));
    assert!(
        rows.windows(3)
            .any(|band| band[0].starts_with("Timeline Project")
                && band[1].starts_with("p Project")
                && anchor_line_names(&band[2..], "id-1")),
        "Home lost the Timeline title, keys or anchor: {rows:?}"
    );
}

/// The `> #` reader shared with the PTY tests (`keyboard/click.rs` `list_rows`,
/// `keyboard/s3a/s3b.rs` `visible_events` and `marked_rows`): a row is a marker when it
/// starts with `> #` and the next token is the event number. Continuation rows are not markers.
fn pty_marker_seqs(rows: &[String]) -> Vec<u64> {
    markers(rows)
}

/// T08ANC-R-303: public text `> #<n>` on a continuation is drawn in the marker column, so the
/// frame has two marker rows, or the reader reports that number instead of the selected block.
#[test]
fn t08anc_r303_a_continuation_that_reads_as_a_marker_is_not_the_selection() {
    // `> #1 note ` is 10 cells. Thirty `a`s fill a 40-column line; the following `>` starts
    // the next row, so that row's public text is `> #88 …`. The editor prompt is also `>`,
    // so the check is the `> #` reader, not every row that starts with `>`.
    let summary = format!("{} > #88 not-a-marker", "a".repeat(30));
    let mut failures = Vec::new();
    let (_dir, app) = load_page(page_with(1, 1, |_| summary.clone()));
    let rows = draw(&app, 40, 16);
    let lookalike = rows.iter().find(|row| row.contains("#88"));
    let marked = pty_marker_seqs(&rows);
    if lookalike.is_none() || marked != [1] || lookalike.is_some_and(|row| row.starts_with('>')) {
        failures.push(format!(
            "selected: reader {marked:?}, look-alike {lookalike:?}\n{}",
            rows.join("\n")
        ));
    }

    // The same continuation on a block that is not selected is the only `> #` row.
    let (_dir, app) = load_page(page_with(1, 2, |seq| {
        if seq == 1 {
            summary.clone()
        } else {
            "word".to_owned()
        }
    }));
    let rows = draw(&app, 40, 24);
    let lookalike = rows.iter().find(|row| row.contains("#88"));
    let marked = pty_marker_seqs(&rows);
    if lookalike.is_none() || marked != [2] || lookalike.is_some_and(|row| row.starts_with('>')) {
        failures.push(format!(
            "unselected: reader {marked:?}, look-alike {lookalike:?}\n{}",
            rows.join("\n")
        ));
    }
    assert!(failures.is_empty(), "T08ANC-R-303:\n{failures:#?}");
}

/// T08ANC-R-303 (PK5A-L-1): the cell kept free before such a continuation is part of the wrapping, so a full row
/// moves its last grapheme to the next row instead of losing it. Checked on a word that fills the row, a row with no
/// break and a wide last grapheme, at every width around them.
#[test]
fn t08anc_r303_a_shifted_full_row_loses_no_public_text() {
    let mut failures = Vec::new();
    for tail in [
        format!("> #88 {}Z", "b".repeat(33)),
        format!(">{}Z end", "b".repeat(38)),
        format!("> #88 {}中 end", "b".repeat(32)),
    ] {
        let summary = format!("{} {tail}", "a".repeat(30));
        let (_dir, app) = load_page(page_with(1, 1, |_| summary.clone()));
        let text: String = summary.split_whitespace().collect();
        for width in 38..=42 {
            let rows = draw(&app, width, 20);
            let drawn: String = rows.iter().flat_map(|row| row.split_whitespace()).collect();
            if !drawn.contains(&text) || pty_marker_seqs(&rows) != [1] {
                failures.push(format!("{width}: {tail}\n{}", rows.join("\n")));
            }
        }
    }
    assert!(failures.is_empty(), "PK5A-L-1:\n{}", failures.join("\n\n"));
}

/// PK5A-R-100: only the first row of a block reads as an event row (`> #<n>` or `  #<n>`). A window that lies inside
/// one block marks its first row; public text there that starts with `#<n>`, or a continuation that starts with
/// blanks, must not name another event than the one Enter and a double click open.
#[test]
fn t08anc_r303_no_continuation_row_names_another_event() {
    let open = |app: &mut App, row: Option<u16>| {
        if let Some(row) = row {
            let now = std::time::Instant::now();
            for _ in 0..2 {
                app.click(
                    ratatui::crossterm::event::MouseEvent {
                        kind: ratatui::crossterm::event::MouseEventKind::Down(
                            ratatui::crossterm::event::MouseButton::Left,
                        ),
                        column: 3,
                        row,
                        modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
                    },
                    now,
                );
                draw(app, 40, 8);
            }
        } else {
            press(app, KeyCode::Enter);
        }
        let opened = detail_id(app);
        press(app, KeyCode::Esc);
        draw(app, 40, 8);
        opened
    };
    let mut failures = Vec::new();
    let mut inside = 0;
    for lead in [
        format!(">{}#41 ", "b".repeat(38)),
        format!("{}> #41 ", "b".repeat(38)),
        format!("{}   #41 ", "b".repeat(39)),
        format!("{}    #41 ", "b".repeat(40)),
    ] {
        for tail in [120, 159, 200] {
            let summary = format!("{} {lead}{}", "a".repeat(31), "c".repeat(tail));
            let (_dir, mut app) = load_page(page_with(41, 42, |seq| {
                if seq == 42 {
                    summary.clone()
                } else {
                    "earlier".to_owned()
                }
            }));
            for height in [20, 12, 11, 10, 9, 8, 7] {
                let rows = draw(&app, 40, height);
                let hits = block_rows(&app, &rows);
                let starts: Vec<u64> = markers(&rows);
                if let Err(why) = rows_by_structure(&hits, &rows, IconSet::Auto) {
                    failures.push(format!("{lead:?} {tail} 40x{height}: {why}"));
                }
                if starts.is_empty() && !hits.is_empty() {
                    inside += 1;
                    if !rows[hits[0].0].starts_with("> … ") {
                        failures.push(format!(
                            "{lead:?} {tail} 40x{height}: no continuation mark\n{}",
                            rows.join("\n")
                        ));
                    }
                }
                if anchor_id(&app).as_deref() != Some("id-42") {
                    failures.push(format!(
                        "{lead:?} {tail} 40x{height}: anchor {:?}",
                        anchor_id(&app)
                    ));
                }
            }
            let rows = draw(&app, 40, 8);
            let row = block_rows(&app, &rows)[0].0;
            for (how, at) in [("Enter", None), ("double click", u16::try_from(row).ok())] {
                let opened = open(&mut app, at);
                if opened.as_deref() != Some("id-42") {
                    failures.push(format!("{lead:?} {tail} {how}: opened {opened:?}"));
                }
            }
        }
    }
    assert!(inside > 0, "no window lay inside the long event");
    assert!(
        failures.is_empty(),
        "PK5A-R-100:\n{}",
        failures.join("\n\n")
    );
}

/// DC-PK5A-ROWS W1 to W3, judged by place, never by reading public text: where the rows of another block begin stands
/// that block's first row (its own number, right after the marker's two cells); every other row starts with the gutter's
/// four plain blanks. The window's first row may be either, or the marked row of a window that lies inside one block.
fn rows_by_structure(
    hits: &[(usize, String)],
    rows: &[String],
    icons: IconSet,
) -> Result<(), String> {
    let inside = format!("> {} ", Icon::Ellipsis.glyph(icons));
    for (n, (y, owner)) in hits.iter().enumerate() {
        let row = &rows[*y];
        let number = owner.trim_start_matches("id-");
        let first = [" ", ">"]
            .iter()
            .any(|mark| row.starts_with(&format!("{mark} #{number} ")));
        let continued = row.starts_with("    ");
        let right = match n.checked_sub(1).map(|before| &hits[before].1) {
            None => {
                let alone = hits.iter().all(|(_, other)| other == owner);
                first || continued || alone && row.starts_with(&inside)
            }
            Some(before) if before == owner => continued,
            Some(_) => first,
        };
        if !right {
            return Err(format!("row {y} is {owner}: {row:?}\n{}", rows.join("\n")));
        }
    }
    Ok(())
}

/// PK5A-R-300: one head can be wider than the text columns of a continuation row. It gives up as much of the gutter as it
/// needs and stands alone in its row, so it is drawn. A cluster the four paths do not agree on is drawn as its code points
/// (CR-048), behind the gutter like any text. The shown texts are written by hand, not read from the table.
#[test]
fn t08anc_r303_a_grapheme_wider_than_the_text_columns_is_drawn() {
    let mut failures = Vec::new();
    for width in [5_u16, 6, 7, 40, 80, 120] {
        for (cluster, shown) in [
            // Four columns on all four paths.
            ("\u{270a}\u{1f3fb}", "\u{270a}\u{1f3fb}"),
            ("\u{ff76}\u{ff9e}", "<U+FF76U+FF9E>"),
            (
                "\u{915}\u{94d}\u{937}\u{94d}\u{92e}",
                "<U+0915U+094DU+0937U+094DU+092E>",
            ),
        ] {
            // As the first text, after a word, after a word that fills a row, and after heads of two columns.
            for lead in [
                "",
                "word ",
                &"b".repeat(usize::from(width)),
                &"中".repeat(usize::from(width) / 2 - 1),
            ] {
                let summary = format!("{lead}{cluster}Z");
                let (_dir, app) = load_page(page_with(42, 42, |_| summary.clone()));
                let rows = draw(&app, width, 60);
                let hits = block_rows(&app, &rows);
                let drawn: String = hits
                    .iter()
                    .flat_map(|(y, _)| rows[*y].split_whitespace())
                    .collect();
                if !drawn.contains(&format!("{shown}Z")) {
                    failures.push(format!("{width} {summary:?}\n{}", rows.join("\n")));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "PK5A-R-300: {} failures, first:\n{}",
        failures.len(),
        failures[0]
    );
}

/// PK5A-R-200: a blank joined with a format character of no width is not whitespace, so a continuation that starts
/// with one drew `#41` in the event column of another event's row. No public text reaches that column, in either icon
/// set and at every size, and a double click opens the block of the row it hits.
#[test]
fn t08anc_r303_joined_blanks_do_not_draw_a_continuation_as_an_event_row() {
    let mut failures = Vec::new();
    let mut continued = 0;
    for icons in [IconSet::Auto, IconSet::Ascii] {
        for (width, height) in [(40_u16, 20_u16), (80, 32), (120, 32)] {
            for joined in ['\u{200d}', '\u{200c}', '\u{34f}', '\u{fe0f}'] {
                for fill in usize::from(width) - 16..=usize::from(width) - 8 {
                    let summary = format!("{}   {joined} #41 note earlier", "a".repeat(fill));
                    let (_dir, mut app) = load_page(page_with(41, 42, |seq| {
                        if seq == 42 {
                            summary.clone()
                        } else {
                            "earlier".to_owned()
                        }
                    }));
                    app.look.icons = icons;
                    let what = format!("{icons:?} {width}x{height} {joined:?} {fill}");
                    let rows = draw(&app, width, height);
                    let hits = block_rows(&app, &rows);
                    if let Err(why) = rows_by_structure(&hits, &rows, icons) {
                        failures.push(format!("{what}: {why}"));
                    }
                    for (y, owner) in &hits {
                        continued += usize::from(owner == "id-42" && !rows[*y].contains("#42"));
                        let now = std::time::Instant::now();
                        for _ in 0..2 {
                            app.click(
                                ratatui::crossterm::event::MouseEvent {
                                    kind: ratatui::crossterm::event::MouseEventKind::Down(
                                        ratatui::crossterm::event::MouseButton::Left,
                                    ),
                                    column: 3,
                                    row: u16::try_from(*y).expect("a row of the frame"),
                                    modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
                                },
                                now,
                            );
                            draw(&app, width, height);
                        }
                        if detail_id(&app).as_deref() != Some(owner) {
                            failures.push(format!("{what}: row {y} opened {:?}", detail_id(&app)));
                        }
                        press(&mut app, KeyCode::Esc);
                        draw(&app, width, height);
                    }
                }
            }
        }
    }
    assert!(continued > 0, "no continuation row was drawn");
    assert!(
        failures.is_empty(),
        "PK5A-R-200: {} failures, first:\n{}",
        failures.len(),
        failures[0]
    );
}

/// PK5A-R-201: the marker of a window inside one block is there at every width; only what follows it is cut.
#[test]
fn t08anc_r303_the_inside_mark_outlives_the_narrowest_list() {
    let mut failures = Vec::new();
    for icons in [IconSet::Auto, IconSet::Ascii] {
        for width in 2..=8 {
            let (_dir, mut app) = load_page(page_with(42, 42, |_| "c".repeat(600)));
            app.look.icons = icons;
            let rows = draw(&app, width, 8);
            let hits = block_rows(&app, &rows);
            if !hits.first().is_some_and(|(y, _)| rows[*y].starts_with('>')) {
                failures.push(format!("{icons:?} {width}: {hits:?}\n{}", rows.join("\n")));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "PK5A-R-201:\n{}",
        failures.join("\n\n")
    );
}

/// Answer one pending Timeline read through the product reader and a local peer, as [`Desk`] does.
fn exchange(
    app: &mut App,
    peer: &crate::tui::t10tx_tests::Peer,
    page: serde_json::Value,
) -> String {
    let query = app
        .take_pending_timeline_read()
        .expect("a Timeline read is pending");
    let (host, asked) = (peer.conn.host(), query.clone());
    let read = std::thread::spawn(move || {
        crate::timeline::load_timeline(&host, &asked).map_err(|error| error.to_string())
    });
    let (mut socket, path) = peer.accept().expect("the read reaches the host");
    crate::tui::t10tx_tests::reply(&mut socket, 200, page).expect("reply");
    drop(socket);
    let fold = read.join().expect("the reader").expect("a page");
    app.apply_timeline_read(&query, Ok(fold));
    path
}

fn as_page(
    items: Vec<hoh_core::persistence::BlockDescriptor>,
    next: Option<&str>,
) -> serde_json::Value {
    serde_json::to_value(hoh_core::persistence::TimelinePage {
        items,
        next_cursor: next.map(str::to_owned),
        watermark: 2,
    })
    .expect("page json")
}

/// What an empty list must show: no anchor line, and Enter opens nothing.
/// A detail row starts with `详情`. The list keys mention `Enter 详情` and stay.
fn empty_list_anchor(app: &mut App) -> Result<(), String> {
    let rows = draw(app, 80, 24);
    let anchor_line = rows.iter().any(|row| row.starts_with("锚 "));
    press(app, KeyCode::Enter);
    let opened = detail_id(app);
    let after = draw(app, 80, 24);
    let detail = after.iter().any(|row| row.starts_with("详情"));
    if !anchor_line && opened.is_none() && !detail {
        Ok(())
    } else {
        Err(format!(
            "anchor line {anchor_line}, Enter opened {opened:?}, detail row {detail}\n{}",
            rows.join("\n")
        ))
    }
}

/// T08ANC-R-105 and T06S5-R-004: a filter or an older page with no event keeps the previous
/// anchor line, and Enter opens that block even though it is not in the list.
#[test]
fn t08anc_r105_an_empty_filter_or_page_has_no_anchor_and_enter_does_nothing() {
    let mut failures = Vec::new();

    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
    app.attach("R", "RUNNING");
    app.enter_timeline();
    let peer = crate::tui::t10tx_tests::Peer::new().expect("peer");
    let loaded = page_with(1, 2, |_| "word".to_owned());
    let items: Vec<_> = loaded.blocks().cloned().collect();
    let path = exchange(&mut app, &peer, as_page(items.clone(), Some("c-1")));
    assert!(path.contains("level=project"), "{path}");
    let rows = draw(&app, 80, 24);
    assert!(
        rows.iter().any(|row| row.starts_with("锚 ")),
        "the project page has no anchor line:\n{}",
        rows.join("\n")
    );

    press(&mut app, KeyCode::Char('i'));
    let path = exchange(&mut app, &peer, as_page(items, None));
    assert!(
        path.contains("level=iteration") && !path.contains("iteration_id="),
        "discovery read: {path}"
    );
    let path = exchange(&mut app, &peer, as_page(Vec::new(), None));
    assert!(path.contains("iteration_id="), "filtered read: {path}");
    if let Err(why) = empty_list_anchor(&mut app) {
        failures.push(format!("T08ANC-R-105 empty Iteration filter: {why}"));
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
    app.attach("R", "RUNNING");
    app.enter_timeline();
    let peer = crate::tui::t10tx_tests::Peer::new().expect("peer");
    let loaded = page_with(1, 2, |_| "word".to_owned());
    let items: Vec<_> = loaded.blocks().cloned().collect();
    exchange(&mut app, &peer, as_page(items, Some("c-1")));
    draw(&app, 80, 24);
    press(&mut app, KeyCode::PageUp);
    let path = exchange(&mut app, &peer, as_page(Vec::new(), None));
    assert!(
        path.contains("order=desc") || path.contains("cursor="),
        "the older page was not read: {path}"
    );
    if let Err(why) = empty_list_anchor(&mut app) {
        failures.push(format!("T06S5-R-004 empty older page: {why}"));
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
