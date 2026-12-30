//! AC-013-01. The socket peer records the client's actual GETs. Its deliberately
//! out-of-range row detects a second, terminal-side implementation of membership.
use super::*;
use crate::tui::t10tx_tests::{Peer, R, reply};

fn edit(app: &mut App, fields: [&str; 3]) {
    press(app, KeyCode::Char('g'));
    for (i, text) in fields.into_iter().enumerate() {
        if i > 0 {
            press(app, KeyCode::Tab);
        }
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }
    press(app, KeyCode::Enter);
}

fn read(peer: &Peer, query: &TimelineQuery, n: u64, h: u64) -> R<(String, TimelineFold)> {
    let host = peer.conn.host();
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || crate::timeline::load_timeline(&host, query));
        let (mut socket, path) = peer.accept()?;
        let page = fold_span(n, n, "word");
        let items: Vec<_> = page.blocks().collect();
        reply(
            &mut socket,
            200,
            serde_json::json!({
                "items": items, "next_cursor": format!("c/{n}"), "watermark": h
            }),
        )?;
        Ok((path, worker.join().expect("reader")?))
    })
}

fn parameters(path: &str, expected: &str) {
    let mut params = path
        .strip_prefix("/v1/timeline?")
        .expect("GET path")
        .split('&')
        .collect::<Vec<_>>();
    let mut want = expected.split('&').collect::<Vec<_>>();
    params.sort_unstable();
    want.sort_unstable();
    assert_eq!(params, want, "{path}");
}

#[test]
fn test_013_01_range_paths_with_cursor_and_reverse_seek() -> R {
    let peer = Peer::new()?;
    for mask in 0..8 {
        let (_dir, mut app) = load(10);
        let after = if mask & 1 == 0 { "" } else { "2" };
        let before = if mask & 2 == 0 { "" } else { "9" };
        let water = if mask & 4 == 0 { "" } else { "10" };
        edit(&mut app, [after, before, water]);
        let mut q = app.take_pending_timeline_read().expect("Enter applies");
        let a = if after.is_empty() { "" } else { "&after_seq=2" };
        let b = if before.is_empty() {
            ""
        } else {
            "&before_seq=9"
        };
        let w = if water.is_empty() {
            ""
        } else {
            "&watermark=10"
        };
        let base = "level=project&limit=100";
        let h = if water.is_empty() { 17 } else { 10 };
        parameters(
            &q.path(Some(17), Some("c/8")),
            &format!("{base}{a}{b}&watermark={h}&cursor=c%2F8"),
        );
        let (path, newest) = read(&peer, &q, 8, h)?;
        parameters(&path, &format!("{base}{a}{b}{w}&order=desc"));
        q.seek = Some(newest.seek(true).expect("older"));
        let (path, older) = read(&peer, &q, 4, h)?;
        parameters(
            &path,
            &format!("{base}{a}{b}&watermark={h}&order=desc&cursor=c%2F8"),
        );
        q.seek = Some(older.seek(false).expect("reverse"));
        let (path, newer) = read(&peer, &q, 5, h)?;
        parameters(
            &path,
            &format!("{base}&after_seq=4{b}&watermark={h}&order=asc"),
        );
        q.seek = Some(newer.seek(true).expect("back"));
        let (path, _) = read(&peer, &q, 3, h)?;
        parameters(
            &path,
            &format!("{base}{a}&before_seq=5&watermark={h}&order=desc"),
        );
    }
    Ok(())
}

#[test]
fn test_013_01_range_old_answer_and_terminal_membership() -> R {
    let (_dir, mut app) = load(5);
    edit(&mut app, ["1", "5", "5"]);
    let old = app.take_pending_timeline_read().expect("first range");
    edit(&mut app, ["2", "4", "5"]);
    app.apply_timeline_read(&old, Ok(fold(1)));
    assert_eq!(
        events(&draw(&app, 120, 32)),
        [1, 2, 3, 4, 5],
        "old answer must be dropped"
    );
    let q = app.take_pending_timeline_read().expect("replacement");
    assert_ne!(q, old);
    parameters(
        &q.path(None, None),
        "level=project&limit=100&after_seq=2&before_seq=4&watermark=5",
    );
    let (_, result) = read(&Peer::new()?, &q, 1, 5)?;
    app.apply_timeline_read(&q, Ok(result));
    assert_eq!(
        events(&draw(&app, 120, 32)),
        [1],
        "display the host's entire answer"
    );
    Ok(())
}

#[test]
fn test_013_01_range_dialog_cancels_validates_and_clears() {
    let (_dir, mut app) = load(7);
    let before = draw(&app, 80, 32);
    press(&mut app, KeyCode::Char('g'));
    for (w, h) in [(40, 10), (80, 24), (120, 32), (180, 40)] {
        let shown = draw(&app, w, h).join("\n");
        for label in ["大于 seq", "小于 seq", "截至水位"] {
            assert!(shown.contains(label), "{shown}");
        }
    }
    for kind in [
        MouseEventKind::ScrollUp,
        MouseEventKind::Down(ratatui::crossterm::event::MouseButton::Left),
    ] {
        app.mouse(MouseEvent {
            kind,
            column: 3,
            row: 6,
            modifiers: KeyModifiers::NONE,
        });
    }
    app.paste("31");
    press(&mut app, KeyCode::Backspace);
    app.paste("1x2");
    let invalid = draw(&app, 80, 32).join("\n");
    assert!(
        invalid.contains("请输入数字") && invalid.contains("大于 seq 3"),
        "{invalid}"
    );
    app.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    app.paste("9223372036854775808");
    press(&mut app, KeyCode::Enter);
    assert!(draw(&app, 80, 32).join("\n").contains("超出范围"));
    press(&mut app, KeyCode::Esc);
    assert_eq!(draw(&app, 80, 32), before);
    assert!(app.take_pending_timeline_read().is_none());
    edit(&mut app, ["3", "7", "7"]);
    deliver(&mut app, fold_span(4, 6, "word"));
    let prior = draw(&app, 80, 32);
    assert_eq!(events(&prior), [4, 5, 6]);
    press(&mut app, KeyCode::Char('g'));
    let shown = draw(&app, 80, 32).join("\n");
    for field in ["大于 seq 3", "小于 seq 7", "截至水位 7"] {
        assert!(shown.contains(field), "{shown}");
    }
    press(&mut app, KeyCode::Esc);
    assert_eq!(draw(&app, 80, 32), prior);
    press(&mut app, KeyCode::Char('g'));
    for key in [
        KeyCode::Backspace,
        KeyCode::Tab,
        KeyCode::Backspace,
        KeyCode::Tab,
        KeyCode::Backspace,
        KeyCode::Enter,
    ] {
        press(&mut app, key);
    }
    let clear = app
        .take_pending_timeline_read()
        .expect("empty fields clear");
    parameters(&clear.path(None, None), "level=project&limit=100");
    app.apply_timeline_read(&clear, Ok(fold(7)));
    assert_eq!(draw(&app, 80, 32), before);
    assert!(app.take_requests().is_empty());
    assert_eq!(app.editor.text(), "");
    // List bindings win before the fixed view table, including upper case.
    for key in ['g', 'G'] {
        app.keymap
            .apply_overrides(&[hoh_core::config::Keybinding {
                action: "list.search".into(),
                scope: "list".into(),
                key: key.to_string(),
            }])
            .expect("free List key");
        press(&mut app, KeyCode::Char(key));
        assert_eq!(app.stack.last(), Some(&Layer::ListSearch));
        press(&mut app, KeyCode::Esc);
        assert!(app.take_pending_timeline_read().is_none());
    }
}

#[test]
fn test_013_01_range_head_empty_refusal_and_anchor() {
    let (_dir, mut app) = load(50);
    press(&mut app, KeyCode::Home);
    edit(&mut app, ["0", "51", "50"]);
    deliver(&mut app, fold(50));
    for (width, height) in [(40, 10), (80, 24), (120, 32), (180, 40)] {
        let screen = draw(&app, width, height);
        assert!(
            screen
                .iter()
                .any(|l| l.contains("范围 >0 <51 H=50  G 清除")),
            "{screen:?}"
        );
        assert_eq!(markers(&screen), [50]);
    }
    press(&mut app, KeyCode::Up);
    let original = draw(&app, 80, 32);
    press(&mut app, KeyCode::Char('g'));
    press(&mut app, KeyCode::BackTab);
    press(&mut app, KeyCode::Char('1'));
    press(&mut app, KeyCode::Enter);
    let invalid = app.take_pending_timeline_read().expect("host validation");
    assert!(invalid.path(None, None).contains("&watermark=501"));
    app.apply_timeline_read(
        &invalid,
        Err("HTTP 400 QUERY_INVALID: watermark 501 exceeds committed watermark 50".into()),
    );
    let refused = draw(&app, 80, 32);
    assert!(
        refused
            .join("\n")
            .contains("watermark 501 exceeds committed watermark 50")
    );
    assert_eq!(markers(&refused), [49]);
    assert_eq!(events(&refused), events(&original));
    press(&mut app, KeyCode::Char('R'));
    let retry = app.take_pending_timeline_read().expect("reload old query");
    parameters(
        &retry.path(None, None),
        "level=project&limit=100&after_seq=0&before_seq=51&watermark=50",
    );
    app.apply_timeline_read(&retry, Ok(fold(0)));
    assert!(draw(&app, 80, 32).join("\n").contains("范围内无匹配"));
    press(&mut app, KeyCode::Char('G'));
    let whole = app.take_pending_timeline_read().expect("G clears");
    parameters(&whole.path(None, None), "level=project&limit=100");
    app.apply_timeline_read(&whole, Ok(fold(52)));
    assert_eq!(markers(&draw(&app, 80, 32)), [52]);
}

#[test]
fn test_013_01_range_lifetime_discovery_replay_and_attach() {
    let (_dir, mut app) = load(9);
    edit(&mut app, ["1", "8", "7"]);
    let range = "&after_seq=1&before_seq=8&watermark=7";
    let reload = |app: &mut App| {
        let q = app.take_pending_timeline_read().expect("read");
        assert!(q.path(None, None).contains(range), "{q:?}");
        let mut items: Vec<_> = fold_span(2, 7, "word").blocks().cloned().collect();
        for row in &mut items {
            row.iteration_id = Some("iteration/1".into());
            row.attempt_id = Some("A1".into());
        }
        let page = hoh_core::persistence::TimelinePage {
            items,
            watermark: 7,
            next_cursor: None,
        };
        app.apply_timeline_read(&q, Ok(TimelineFold::from_snapshot(&[page]).expect("page")));
    };
    reload(&mut app);
    press(&mut app, KeyCode::Enter);
    assert!(app.timeline_detail_open());
    press(&mut app, KeyCode::Esc);
    for c in ['i', ']', '[', 'a', 'r', 'p', 'R'] {
        press(&mut app, KeyCode::Char(c));
        reload(&mut app);
        if matches!(c, 'i' | 'a' | 'r') {
            assert!(app.timeline.pending, "discovery on {c}");
            reload(&mut app);
        }
        assert!(!app.timeline.pending);
    }
    press(&mut app, KeyCode::Esc);
    assert!(!app.timeline_active());
    app.enter_timeline();
    reload(&mut app);
    app.timeline_disconnected();
    app.timeline_caught_up(90);
    reload(&mut app);
    assert!(!app.timeline.stale);
    assert!(
        app.take_pending_timeline_read().is_none(),
        "H=7 cannot catch up to 90"
    );
    app.attach("R", "RUNNING");
    reload(&mut app);
    anchor::queue_seek(&mut app, true);
    press(&mut app, KeyCode::Char('G'));
    let reset = app.take_pending_timeline_read().expect("clear from a page");
    assert!(reset.seek.is_none());
    parameters(&reset.path(None, None), "level=project&limit=100");
    app.apply_timeline_read(&reset, Ok(fold(90)));
    edit(&mut app, ["1", "8", "7"]);
    reload(&mut app);
    press(&mut app, KeyCode::Esc);
    app.attach("B", "RUNNING");
    app.enter_timeline();
    let other = app.take_pending_timeline_read().expect("new Run");
    assert_eq!(other.run_id.as_deref(), Some("B"));
    parameters(&other.path(None, None), "level=project&limit=100");
}

/// A refused range takes only itself back: the level that was chosen while it was asked for is read without it.
#[test]
fn test_013_01_range_refused_after_another_level_reads_that_level() {
    let (_dir, mut app) = load(50);
    edit(&mut app, ["0", "51", "501"]);
    let first = app.take_pending_timeline_read().expect("the range");
    press(&mut app, KeyCode::Char('i'));
    let no = || Err("HTTP 400 QUERY_INVALID: watermark 501 exceeds committed watermark 50".into());
    app.apply_timeline_read(&first, no());
    let both = app
        .take_pending_timeline_read()
        .expect("the level and the range");
    assert!(both.path(None, None).contains("watermark=501"));
    app.apply_timeline_read(&both, no());
    let level = app
        .take_pending_timeline_read()
        .expect("the level without the range");
    parameters(
        &level.path(None, None),
        "level=iteration&run_id=R&limit=100",
    );
    // The reason stays over that read, until the user goes on.
    app.apply_timeline_read(&level, Ok(fold(50)));
    let reason = "exceeds committed watermark 50";
    assert!(draw(&app, 80, 24).join("\n").contains(reason));
    press(&mut app, KeyCode::Char('p'));
    assert!(!draw(&app, 80, 24).join("\n").contains(reason));
}

/// A refresh that was owed when the range was asked for went with its read: a refused range still owes it.
#[test]
fn test_013_01_range_refused_still_owes_the_refresh_it_took_along() {
    let (_dir, mut app) = load(50);
    app.timeline_changed();
    edit(&mut app, ["0", "51", "501"]);
    let asked = app.take_pending_timeline_read().expect("the range");
    app.apply_timeline_read(&asked, Err("HTTP 400 QUERY_INVALID: watermark".into()));
    let owed = app.take_pending_timeline_read().expect("the refresh");
    parameters(&owed.path(None, None), "level=project&limit=100");
}

/// What the host does with a window's GET, for rows 1..=14 in pages of three: one of each name, a cursor only with the
/// query it was made for, exclusive bounds, an inclusive watermark. The rows in the order that was asked for.
fn model(path: &str) -> Result<(Vec<u64>, Option<String>), String> {
    let mut given = std::collections::BTreeMap::new();
    for (name, value) in path
        .split_once('?')
        .ok_or("no query")?
        .1
        .split('&')
        .filter_map(|p| p.split_once('='))
    {
        if given.insert(name, value).is_some() {
            return Err(format!("{name} twice: {path}"));
        }
    }
    let cursor = given.remove("cursor").map(|c| c.replace("%2F", "/"));
    let bound = |name: &str, none| {
        given
            .get(name)
            .map_or(none, |n| n.parse::<u64>().expect("seq"))
    };
    let desc = given["order"] == "desc";
    let of = format!("{}-{}", bound("after_seq", 0), bound("before_seq", 99));
    let mut rows: Vec<u64> = (1..=14)
        .filter(|n| *n > bound("after_seq", 0) && *n < bound("before_seq", 99))
        .filter(|n| *n <= bound("watermark", 14))
        .collect();
    if desc {
        rows.reverse();
    }
    if let Some(cursor) = &cursor {
        let (at, made) = cursor.split_once('/').ok_or("cursor")?;
        if made != of {
            return Err(format!("the cursor of {made} with {of}: {path}"));
        }
        let at: u64 = at.parse().expect("seq");
        rows.retain(|n| if desc { *n < at } else { *n > at });
    }
    let more = rows.len() > 3;
    rows.truncate(3);
    Ok((rows.clone(), more.then(|| format!("{}/{of}", rows[2]))))
}

/// Every order of four of: a page up, a page down, R, and a page either way whose answer never comes. The host takes
/// each request, and the page is the next one of the range beside the page that is shown (T06RNG-R-100).
#[test]
fn test_013_01_range_every_order_of_pages_reloads_and_lost_answers() -> R {
    let peer = Peer::new()?;
    let ask = |query: &TimelineQuery| -> R<TimelineFold> {
        let host = peer.conn.host();
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || crate::timeline::load_timeline(&host, query));
            let (mut socket, path) = peer.accept()?;
            let (rows, next) = model(path.split_whitespace().nth(1).unwrap_or(&path))?;
            let pages: Vec<_> = rows.iter().map(|n| fold_span(*n, *n, "word")).collect();
            let items: Vec<_> = pages.iter().flat_map(|page| page.blocks()).collect();
            let answer = serde_json::json!({"items": items, "next_cursor": next, "watermark": 12});
            reply(&mut socket, 200, answer)?;
            Ok(worker.join().expect("reader")?)
        })
    };
    let shown = |fold: &TimelineFold| -> Vec<i64> { fold.blocks().map(|b| b.seq).collect() };
    for range in [[Some(2), Some(12), Some(12)], [None, Some(12), None]] {
        let first = TimelineQuery {
            range: TimelineRange {
                after_seq: range[0],
                before_seq: range[1],
                watermark: range[2],
            },
            ..TimelineQuery::default()
        };
        let low = range[0].unwrap_or(0) + 1;
        let newest = ask(&first)?;
        assert_eq!(shown(&newest), [9, 10, 11]);
        for order in 0..625 {
            let (mut query, mut fold) = (first.clone(), newest.clone());
            for step in [order % 5, order / 5 % 5, order / 25 % 5, order / 125] {
                let now = shown(&fold);
                let (older, lost) = (step == 0 || step == 3, step >= 3);
                let next: Vec<i64> = if step == 2 {
                    vec![9, 10, 11]
                } else if older {
                    (low.max(now[0] - 3)..now[0]).collect()
                } else {
                    (now[now.len() - 1] + 1..12).take(3).collect()
                };
                let seek = fold.seek(older).filter(|_| step != 2);
                if step != 2 && seek.is_none() {
                    assert!(next.is_empty(), "{order}: no way to {next:?} from {now:?}");
                    continue;
                }
                query.seek = seek;
                let answer = ask(&query).map_err(|why| format!("order {order}: {why}"))?;
                if !lost {
                    assert_eq!(shown(&answer), next, "order {order} from {now:?}");
                    fold = answer;
                }
            }
        }
    }
    Ok(())
}

/// A connection that is lost while a range is asked for refuses nothing: the range is asked for again, and what the
/// host then says is what is shown (T06RNG-R-101). So does a host that came back with another token (T06RNG-R-150).
#[test]
fn test_013_01_range_is_asked_for_again_after_a_lost_connection() {
    for lost in [
        "UNREACHABLE: the host did not answer: connection reset",
        "HTTP 503 DB_BUSY: database is busy",
        "HTTP 403 FORBIDDEN: the token is not the one of this host",
        "Timeline: worker unavailable",
    ] {
        let (_dir, mut app) = load(9);
        edit(&mut app, ["1", "8", "7"]);
        let asked = app.take_pending_timeline_read().expect("the range");
        app.apply_timeline_read(&asked, Err(lost.into()));
        assert!(draw(&app, 120, 32).join("\n").contains(lost));
        assert!(app.take_pending_timeline_read().is_none(), "no loop");
        app.timeline_disconnected();
        app.timeline_caught_up(9);
        let again = app.take_pending_timeline_read().expect("asked for again");
        assert_eq!(again, asked);
        app.apply_timeline_read(&again, Ok(fold_span(2, 7, "word")));
        let screen = draw(&app, 120, 32);
        assert_eq!(events(&screen), [2, 3, 4, 5, 6, 7]);
        let screen = screen.join("\n");
        assert!(screen.contains("范围 >1 <8 H=7"), "{screen}");
        assert!(!screen.contains(lost), "{screen}");
    }
}

/// The reason of a refusal goes with the reader's next step in the view, whichever it is (T06RNG-R-101).
#[test]
fn test_013_01_range_the_next_step_takes_the_refusal_away() {
    for step in ['r', '[', ']', 'p', 'i', 'a', 'R', 'e'] {
        let (_dir, mut app) = load(9);
        if step == 'p' {
            press(&mut app, KeyCode::Char('i'));
            deliver(&mut app, fold(9));
        }
        edit(&mut app, ["", "", "99"]);
        let asked = app.take_pending_timeline_read().expect("the range");
        let reason = "watermark 99 exceeds committed watermark 9";
        app.apply_timeline_read(&asked, Err(format!("HTTP 400 QUERY_INVALID: {reason}")));
        assert!(draw(&app, 120, 32).join("\n").contains(reason), "{step}");
        if step == 'e' {
            press(&mut app, KeyCode::Esc);
            app.enter_timeline();
        } else {
            press(&mut app, KeyCode::Char(step));
        }
        assert!(!draw(&app, 120, 32).join("\n").contains(reason), "{step}");
    }
}

/// A wrong entry is not sent by Enter, and with the range's line on top a click still selects the row it is on
/// (T06RNG-R-102).
#[test]
fn test_013_01_range_wrong_entry_is_not_sent_and_rows_answer_under_the_heading() {
    let (_dir, mut app) = load(9);
    press(&mut app, KeyCode::Char('g'));
    press(&mut app, KeyCode::Char('3'));
    press(&mut app, KeyCode::Char('x'));
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.stack.last(), Some(&Layer::TimelineRange));
    assert!(app.take_pending_timeline_read().is_none());
    press(&mut app, KeyCode::Esc);
    edit(&mut app, ["1", "8", "7"]);
    deliver(&mut app, fold_span(2, 7, "word"));
    let screen = draw(&app, 120, 32);
    for n in 2..=7 {
        let row = screen
            .iter()
            .position(|l| l.contains(&format!(" #{n} note")))
            .expect("row");
        let id = format!("id-{n}");
        assert_eq!(app.hit(4, row as u16), click::Target::Block(id));
    }
}
