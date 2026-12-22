//! AC-015-01, developer regressions. Observe the actual output of the page renderer,
//! including the terminal diff across frames, independently of its buffer.
use super::*;
use ratatui::backend::{CrosstermBackend, TestBackend};
use ratatui::{Terminal, TerminalOptions, Viewport};

fn page(width: u16, title: &str, frames: &[&str]) -> vt100::Parser {
    let area = Rect::new(0, 0, width + 2, 12);
    let mut bytes = Vec::new();
    {
        let mut terminal = Terminal::with_options(
            CrosstermBackend::new(&mut bytes),
            TerminalOptions {
                viewport: Viewport::Fixed(area),
            },
        )
        .expect("fixed terminal");
        for text in frames {
            terminal
                .draw(|frame| {
                    App::draw_lines_page(
                        frame,
                        area,
                        title,
                        vec![Line::from((*text).to_owned())],
                        0,
                    );
                })
                .expect("page");
        }
    }
    let mut parser = vt100::Parser::new(
        area.height.try_into().expect("height"),
        area.width.try_into().expect("width"),
        0,
    );
    parser.process(&bytes);
    parser
}

// ubuntu-26.04-x86_64 measurements: ✊🏻 observation 55 (direct/ssh), 62
// (tmux/ssh-tmux) spans four. 👍🏻 observation 81 on both tmux paths
// fails concatenation. CR-028 §4 rule 4 defines the ASCII spelling.
#[test]
fn four_column_head_places_the_ruler_at_the_measured_edge() {
    let p = page(10, "", &["a✊🏻!"]);
    assert_eq!(p.screen().cell(1, 6).expect("ruler").contents(), "!");
    assert_eq!(p.screen().cell(1, 4).expect("modifier").contents(), "🏻");
}

fn body(p: &vt100::Parser, width: u16, lines: usize) -> Vec<String> {
    p.screen().rows(1, width).skip(1).take(lines).collect()
}

#[test]
fn fallback_can_cross_a_row_in_its_middle() {
    let p = page(6, "", &["👍🏻!"]);
    assert_eq!(body(&p, 6, 3), ["<U+1F4", "4D U+1", "F3FB>!"]);
}

#[test]
fn wider_than_the_area_uses_ascii_instead_of_losing_the_cluster() {
    let p = page(3, "", &["✊🏻!"]);
    assert_eq!(body(&p, 3, 6), ["<U+", "270", "A U", "+1F", "3FB", ">!"]);
}

#[test]
fn replacing_a_long_head_clears_the_old_tail() {
    let p = page(10, "", &["✊🏻", "x"]);
    // vt100 keeps explicit erase spaces. Check all three former continuations.
    assert_eq!(body(&p, 10, 1), ["x   "]);
    for x in 2..=4 {
        assert_eq!(p.screen().cell(1, x).expect("erased cell").contents(), " ");
    }
}

#[test]
fn wide_title_fits_between_intact_corners() {
    let p = page(5, "✊🏻!", &[""]);
    assert_eq!(p.screen().rows(0, 7).next().expect("border"), "┌✊🏻!┐");
}

#[test]
fn editor_moves_in_original_graphemes_and_budgets_the_fallback() {
    let mut editor = Editor::default();
    editor.set("✊🏻👍🏻");
    assert_eq!(editor.view(40).1, 4 + 17);
    editor.left();
    assert_eq!(editor.view(40).1, 4);
    editor.right();
    assert_eq!(editor.text(), "✊🏻👍🏻");
    editor.backspace();
    assert_eq!(editor.text(), "✊🏻");
    editor.left();
    editor.delete();
    assert!(editor.is_empty());
}

#[test]
fn measured_rows_and_clips_preserve_original_boundaries() {
    assert_eq!(wrap_text("👍🏻!", 6), ["<U+1F4", "4D U+1", "F3FB>!"]);
    let facts = ["👍🏻!".to_owned()];
    assert_eq!(status_page::rows(&facts, 6), ["<U+1F4", "4D U+1", "F3FB>!"]);
    assert_eq!(cut("a✊🏻!", 5, IconSet::Auto), "a…");
    assert_eq!(cut("a👍🏻!", 5, IconSet::Auto), "a…");
}

// P7. Identical fixture and complete warm draw path on both revisions. No
// assertion on elapsed time in CI. This diagnostic is not the AC-015-05 PTY check.
#[test]
fn long_chinese_timeline_draw_cost() {
    let dir = tempfile::tempdir().expect("history");
    let mut app = App::new("demo".to_owned(), History::load(dir.path())).with_global_root(None);
    app.attach("R", "RUNNING");
    app.enter_timeline();
    let query = app.take_pending_timeline_read().expect("read");
    let items: Vec<_> = (1..=24)
        .map(|k| {
            serde_json::json!({
                "block_id": format!("id-{k}"), "seq": k, "kind": "run.created", "run_id": "R",
                "iteration_id": null, "role": null, "attempt_id": null, "session_id": null,
                "spec_id": null, "candidate_id": null, "role_epoch": null,
                "summary": "项目进度和工程活动摘要，重要决策有依据和影响。".repeat(16), "refs": []
            })
        })
        .collect();
    let page = serde_json::from_value(serde_json::json!({
        "watermark": items.len(), "next_cursor": null, "items": items
    }))
    .expect("timeline page");
    let fold = crate::timeline::TimelineFold::from_snapshot(&[page]).expect("fold");
    app.apply_timeline_read(&query, Ok(fold));
    for (w, h) in [(80, 24), (180, 40)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
        term.draw(|f| app.draw_at(f, 1_800_000_000)).expect("warm");
        assert!(
            term.backend()
                .buffer()
                .content
                .iter()
                .filter(|c| c.symbol() == "项")
                .count()
                > 2
        );
        let n = if cfg!(debug_assertions) { 1 } else { 1000 };
        let start = std::time::Instant::now();
        for _ in 0..n {
            term.draw(|f| app.draw_at(f, 1_800_000_000)).expect("draw");
        }
        println!(
            "P7 {w}x{h} {n} frames {:.3} us/frame",
            start.elapsed().as_secs_f64() * 1e6 / f64::from(n)
        );
    }
}

#[test]
fn terminal_entry_requires_width_preflight() {
    let run = include_str!("../../tui.rs")
        .split_once("fn run_with(")
        .expect("TUI entry")
        .1
        .split_once("terminal::enter(mouse)")
        .expect("raw mode entry")
        .0;
    assert!(
        run.contains("canvas::load()"),
        "no width preflight before raw mode"
    );
}

#[test]
fn viewport_counts_and_resumes_inside_a_fallback() {
    let dir = tempfile::tempdir().expect("history");
    let mut app = App::new("test".to_owned(), History::load(dir.path())).with_global_root(None);
    app.note_row("👍🏻!".repeat(50));
    let index = app.history_index(6, 12);
    assert_eq!(index.len(), 150);
    let mut laid = Laid::empty(0, 0, 0);
    let mut paint = viewport::Paint::default();
    index.render(&app, &[], 6, 64..67, &mut paint, &mut laid);
    assert_eq!(
        laid.lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["4D U+1", "F3FB>!", "<U+1F4"]
    );
}

#[test]
fn compact_editor_shows_the_fallback_tail_before_the_cursor() {
    let mut editor = Editor::default();
    editor.set("👍🏻");
    let (shown, column) = editor.view(6);
    assert_eq!(column, 5);
    assert_eq!(shown, "F3FB>");
    assert_eq!(editor.text(), "👍🏻");
}
