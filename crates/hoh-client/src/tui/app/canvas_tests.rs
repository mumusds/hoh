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
        .0
        .split_once("conn.bootstrap(")
        .expect("attach reader starts before raw mode")
        .0;
    assert!(
        run.contains("canvas::load()"),
        "no width preflight before attach reader and raw mode"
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

/// The body and project label must use the same four-cell head as the page.
/// Probe the actual buffer passed to the backend, including the diff option.
#[test]
fn workspace_project_and_transcript_preserve_the_ruler() {
    let dir = tempfile::tempdir().expect("history");
    let mut app = App::new("✊🏻!".to_owned(), History::load(dir.path())).with_global_root(None);
    app.note_row("✊🏻!".into());
    for (w, h, expected) in [(120, 24, 2), (40, 8, 1)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
        term.draw(|f| app.draw_at(f, 1_800_000_000)).expect("draw");
        let buf = term.backend().buffer();
        let mut found = 0;
        for y in 0..h {
            for x in 0..w {
                if buf[(x, y)].symbol() == "✊🏻" {
                    assert_eq!(buf[(x + 4, y)].symbol(), "!", "at {x},{y}");
                    found += 1;
                }
            }
        }
        assert_eq!(found, expected);
    }
}

#[test]
fn selected_option_preserves_style_through_a_fallback() {
    let mut term = Terminal::new(TestBackend::new(32, 5)).expect("terminal");
    term.draw(|frame| App::draw_options(frame, frame.area(), "✊🏻!", &["👍🏻!"], 0, Look::default()))
        .expect("options");
    let buf = term.backend().buffer();
    for (x, c) in "> <U+1F44D U+1F3FB>!".chars().enumerate() {
        let cell = &buf[(1 + x as u16, 1)];
        assert_eq!(cell.symbol(), c.to_string());
        assert!(cell.modifier.contains(ratatui::style::Modifier::BOLD));
    }
    assert_eq!(buf[(5, 0)].symbol(), "!");
}

#[test]
fn a_dialog_cannot_split_an_underlying_head() {
    let mut term = Terminal::new(TestBackend::new(16, 5)).expect("terminal");
    term.draw(|frame| {
        canvas::line(frame, Rect::new(0, 1, 16, 1), "a✊🏻b12345✊🏻z");
        canvas::panel(frame, Rect::new(3, 0, 10, 4), "");
    })
    .expect("overlay");
    let buf = term.backend().buffer();
    assert_eq!(buf[(0, 1)].symbol(), "a");
    assert_eq!(buf[(1, 1)].symbol(), " ");
    assert_eq!(buf[(3, 1)].symbol(), "│");
    assert_eq!(buf[(12, 1)].symbol(), "│");
    assert_eq!(buf[(15, 1)].symbol(), "z");
}

#[test]
fn multiline_window_splits_only_display_bytes_and_keeps_the_source() {
    let mut editor = crate::input_model::multiline::MultilineEditor::default();
    editor.insert("前\n👍🏻!\n后").expect("draft");
    editor.left();
    editor.left();
    editor.left();
    let view = editor.view(6, 3);
    assert_eq!(view.rows, ["<U+1F4", "4D U+1", "F3FB>!"]);
    assert_eq!((view.cursor_row, view.cursor_column), (2, 5));
    assert_eq!(editor.text(), "前\n👍🏻!\n后");
}

/// A second layout for the test only. Group *source* words, then expand
/// each word with the independent oracle. A fallback's spaces are data.
fn expected_page(source: &str, width: usize) -> Vec<String> {
    use crate::tui::tests::expected_units;
    use unicode_segmentation::UnicodeSegmentation;
    let gs: Vec<_> = source.graphemes(true).collect();
    let gap = |g: &str| g.chars().all(char::is_whitespace);
    let mut rows = vec![String::new()];
    let mut x = 0;
    for part in gs.chunk_by(|a, b| gap(a) == gap(b)) {
        let space = gap(part[0]);
        let units = expected_units(&part.concat(), width);
        if !space && x > 0 && x + units.iter().map(|(_, n)| n).sum::<usize>() > width {
            rows.push(String::new());
            x = 0;
        }
        for (s, n) in units {
            if x + n > width {
                rows.push(String::new());
                x = 0;
                if space {
                    continue;
                }
            }
            rows.last_mut().expect("row").push_str(&s);
            x += n;
        }
    }
    rows
}

#[test]
fn random_corpus_pages_and_editor_match_the_cells_drawn_at_every_width() {
    use crate::tui::tests::expected_units;
    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
    use ratatui::buffer::CellDiffOption;
    let corpus: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/terminal-width/corpus.json"
    ))
    .expect("corpus");
    let sequences = corpus["sequences"].as_array().expect("sequences");
    let cluster = |i: usize| -> String {
        sequences[i]["code_points"]
            .as_array()
            .expect("points")
            .iter()
            .map(|c| {
                let n = u32::from_str_radix(c.as_str().expect("hex"), 16).expect("code point");
                char::from_u32(n).expect("scalar")
            })
            .collect()
    };
    let mut rng = TestRunner::new_with_rng(
        Config::default(),
        TestRng::from_seed(RngAlgorithm::ChaCha, &[73; 32]),
    );
    let sample = proptest::collection::vec((0..sequences.len(), 0..=7usize), 8..24);
    let dir = tempfile::tempdir().expect("history");
    let mut app = App::new("test".to_owned(), History::load(dir.path())).with_global_root(None);
    for width in 1..=200usize {
        let mut source = "A中 \t✊🏻👍🏻".to_owned();
        for (i, j) in sample.new_tree(&mut rng).expect("sample").current() {
            source.push_str(&cluster(i));
            source.push_str(["", "单", "  ", " \u{7}", "\u{1b}", "\t", "a", "hello "][j]);
        }
        source.push('!');
        let expected = expected_page(&source, width);
        let visible = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
        let wrapped = wrap_text(&source, width);
        assert_eq!(
            wrapped.iter().map(|s| visible(s)).collect::<Vec<_>>(),
            expected,
            "wrap at {width}"
        );
        app.messages.clear();
        app.note_row(source.clone());
        let mut laid = Laid::empty(0, 0, 0);
        {
            let index = app.history_index(width, 12);
            assert_eq!(index.len(), expected.len(), "viewport at {width}");
            index.render(
                &app,
                &[],
                width,
                0..index.len(),
                &mut viewport::Paint::default(),
                &mut laid,
            );
        }
        assert_eq!(
            laid.lines
                .iter()
                .map(|s| visible(&s.to_string()))
                .collect::<Vec<_>>(),
            expected,
            "history at {width}"
        );

        // Leave room for an extra row so an off-by-one cannot be clipped away.
        let h = u16::try_from(expected.len() + 1).expect("page height");
        let w = width as u16;
        let mut term = Terminal::new(TestBackend::new(w, h)).expect("page");
        term.draw(|f| canvas::page(f, f.area(), &[Line::from(source.as_str())]))
            .expect("draw page");
        let buf = term.backend().buffer();
        let mut actual = Vec::new();
        for y in 0..h {
            let mut row = String::new();
            let mut end = 0;
            for x in 0..w {
                let cell = &buf[(x, y)];
                if let CellDiffOption::ForcedWidth(n) = cell.diff_option {
                    assert_eq!(x, end, "non-contiguous row at {width}");
                    row.push_str(cell.symbol());
                    end += n.get();
                }
            }
            assert!(end <= w);
            actual.push(row);
        }
        assert_eq!(actual.pop().as_deref(), Some(""));
        assert_eq!(actual, expected, "page at {width}");

        // The application reserves two columns for the prompt. Move to
        // the source boundary before the ruler and observe the real cursor.
        app.editor.set(&source);
        app.editor.left();
        let mut column = 0;
        for (_, n) in expected_units(&source[..source.len() - 1], width)
            .into_iter()
            .rev()
        {
            if column + n >= width {
                break;
            }
            column += n;
        }
        assert_eq!(app.editor.view(width).1, column);
        let mut term = Terminal::new(TestBackend::new(w + 2, 8)).expect("editor");
        term.draw(|f| app.draw_at(f, 1_800_000_000))
            .expect("draw editor");
        let cursor = term.get_cursor_position().expect("cursor");
        assert_eq!(usize::from(cursor.x), column + 2);
        assert_eq!(
            term.backend().buffer()[(cursor.x, cursor.y)].symbol(),
            "!",
            "ruler at {width}"
        );
        assert_eq!(app.editor.text(), source);
    }
}

#[test]
fn default_workspace_paragraph_draws_without_ascii_substitution() {
    let paragraph = include_str!("../../../../../docs/03-ux.md")
        .split_once("## 默认 Workspace\n")
        .expect("default workspace")
        .1
        .trim_start()
        .split_once("\n\n")
        .expect("paragraph")
        .0;
    let p = page(240, "", &[paragraph]);
    let shown = body(&p, 240, 1);
    assert!(!shown[0].contains("<U+"));
    assert_eq!(shown, [paragraph]);
}

#[test]
fn every_ui_glyph_draws_as_itself_except_the_documented_bom() {
    use crate::tui::tests::{expected_span, observed_span};
    let inventory: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/terminal-width/ui-glyphs.json"
    ))
    .expect("UI glyph inventory");
    let mut excluded = Vec::new();
    let mut lines = Vec::new();
    for item in inventory["glyphs"].as_array().expect("glyphs") {
        let g = item["glyph"].as_str().expect("glyph");
        // Same single exception as width_oracle.rs: the input BOM in hoh-core.
        if g == "\u{feff}" {
            assert_eq!(item["sources"], serde_json::json!(["literal:hoh-core"]));
            excluded.push(g);
        } else {
            lines.push(Line::from(g));
        }
    }
    assert_eq!(excluded, ["\u{feff}"]);
    assert!(!lines.is_empty());
    let mut term = Terminal::new(TestBackend::new(
        16,
        u16::try_from(lines.len()).expect("rows"),
    ))
    .expect("terminal");
    term.draw(|frame| canvas::lines(frame, frame.area(), &lines, Default::default()))
        .expect("glyphs");
    let buffer = term.backend().buffer();
    for (y, line) in lines.iter().enumerate() {
        let g = line.to_string();
        let head = &buffer[(0, y as u16)];
        assert_eq!(head.symbol(), g, "glyph {y}");
        assert_eq!(Some(observed_span(head)), expected_span(&g), "{g:?}");
    }
}

/// T07B1-R-200: `panel` draws the border itself, so it is held to ratatui's bordered block here: every cell's symbol and
/// the inner rectangle, down to the areas too small for one.
#[test]
fn t07s4b2b_the_panel_draws_the_default_border_of_ratatui() {
    use ratatui::widgets::{Block, Widget};
    let mut areas: Vec<Rect> = (0..5)
        .flat_map(|w| (0..5).map(move |h| Rect::new(2, 1, w, h)))
        .collect();
    areas.extend([Rect::new(0, 0, 12, 7), Rect::new(11, 6, 1, 1)]);
    for area in areas {
        let mut term = Terminal::new(TestBackend::new(12, 7)).expect("terminal");
        let mut inner = Rect::default();
        term.draw(|f| inner = canvas::panel(f, area, ""))
            .expect("draw");
        let block = Block::bordered();
        assert_eq!(inner, block.inner(area), "{area:?}");
        let mut want = ratatui::buffer::Buffer::empty(Rect::new(0, 0, 12, 7));
        block.render(area, &mut want);
        let symbols = |b: &ratatui::buffer::Buffer| -> Vec<String> {
            b.content.iter().map(|c| c.symbol().to_owned()).collect()
        };
        assert_eq!(symbols(term.backend().buffer()), symbols(&want), "{area:?}");
    }
}

/// CR-048 decision 2, proof 1: an area larger than the frame, or beside it, is cut to it by every entry point.
#[test]
fn t07s4b2b_every_canvas_entry_point_cuts_its_area_to_the_frame() {
    let mut term = Terminal::new(TestBackend::new(7, 3)).expect("terminal");
    let text = [Line::from("中中中中中"), Line::from("one 中中 two")];
    for area in [
        Rect::new(0, 0, 40, 9),
        Rect::new(5, 1, 40, 9),
        Rect::new(6, 2, 1, 1),
        Rect::new(9, 0, 4, 4),
        Rect::new(0, 7, 4, 4),
    ] {
        term.draw(|f| {
            canvas::lines(f, area, &text, Default::default());
            canvas::line(f, area, "中中中中中");
            canvas::page(f, area, &text);
            let inner = canvas::panel(f, area, "中中中中中");
            canvas::page(f, inner, &text);
            canvas::clear(f, area);
        })
        .expect("draw");
    }
}
