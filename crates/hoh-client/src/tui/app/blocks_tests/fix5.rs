//! M4-T05 S5a fix round 5: S5ARB-R-100 (exports usage icon set across `reload_ui()`) and
//! S5ARB-R-101 (`IconSet::Ascii` assertions killing M4 and all eight secondary chrome hunks of M8).
//! Pure TestBackend / fake-fetch unit tests; self-tests, not live acceptance.
use super::*;
use crate::tui::icons::IconSet;
use crate::tui::style::Look;

type UsageJob = std::path::PathBuf;

fn take_usage_job(app: &mut App) -> Option<UsageJob> {
    app.take_usage_request()
}

fn finish_usage_job(app: &mut App, root: UsageJob, at: u64) {
    let usage = count_exports_usage(&root);
    app.exports_usage_done(usage, at);
}

fn project_with_temp_export(icons: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("t05s5af5-")
        .tempdir()
        .expect("tempdir");
    let hoh = dir.path().join(".hoh");
    let exports = hoh.join("exports");
    std::fs::create_dir_all(&exports).expect("exports");
    std::fs::write(exports.join("out.txt"), b"hello").expect("export");
    std::fs::write(exports.join(".export-1-1.tmp"), b"tmp").expect("temp export");
    std::fs::write(
        hoh.join("config.toml"),
        format!("config_version = \"1.0\"\n[ui]\nicons = \"{icons}\"\n"),
    )
    .expect("config");
    dir
}

#[test]
fn s5a_fix5_r100_in_flight_exports_usage_uses_reloaded_icon_set() {
    // S5ARB-R-100 (probe P3 Case A): an exports-usage job dispatched under IconSet::Auto that completes
    // after reload_ui() switches ui.icons to "ascii" must render with ASCII '-', never literal '·'.
    let dir = project_with_temp_export("auto");
    let mut app = App::open(dir.path()).with_global_root(None);
    app.set_color(false);
    assert_eq!(app.look.icons, IconSet::Auto);

    app.apply_action(Action::Status);
    let job = take_usage_job(&mut app).expect("usage request dispatched");
    assert!(
        take_usage_job(&mut app).is_none(),
        "single-in-flight rule: no second usage job while one is in flight"
    );

    std::fs::write(
        dir.path().join(".hoh/config.toml"),
        "config_version = \"1.0\"\n[ui]\nicons = \"ascii\"\n",
    )
    .expect("config ascii");
    app.reload_ui().expect("reload_ui");
    assert_eq!(app.look.icons, IconSet::Ascii);

    finish_usage_job(&mut app, job, EPOCH - 5);
    let rows = draw(&app, 120, 50);
    let usage_rows: Vec<&String> = rows
        .iter()
        .filter(|row| row.contains("导出 .hoh/exports"))
        .collect();
    assert!(
        usage_rows.iter().any(|row| row
            .contains("导出 .hoh/exports 1 个文件 5 字节 - 临时文件 1 个 3 字节（5 秒前）")),
        "expected ASCII '-' separator and age after reload_ui(): {usage_rows:?}"
    );
    assert!(
        usage_rows.iter().all(|row| !row.contains('·')),
        "in-flight usage result must not draw literal '·' under IconSet::Ascii: {usage_rows:?}"
    );
}

#[test]
fn s5a_fix5_r100_cached_exports_usage_uses_reloaded_icon_set_on_reopen() {
    // S5ARB-R-100 (probe P3 Case B): a cached exports-usage count from IconSet::Auto drawn when reopening
    // Status after reload_ui() switches ui.icons to "ascii" (before any refresh completes) must use '-'.
    let dir = project_with_temp_export("auto");
    let mut app = App::open(dir.path()).with_global_root(None);
    app.set_color(false);
    assert_eq!(app.look.icons, IconSet::Auto);

    app.apply_action(Action::Status);
    app.settle_exports_usage(EPOCH - 7);
    app.key(key(KeyCode::Esc));

    std::fs::write(
        dir.path().join(".hoh/config.toml"),
        "config_version = \"1.0\"\n[ui]\nicons = \"ascii\"\n",
    )
    .expect("config ascii");
    app.reload_ui().expect("reload_ui");
    assert_eq!(app.look.icons, IconSet::Ascii);

    app.apply_action(Action::Status);
    let rows = draw(&app, 120, 50);
    let usage_rows: Vec<&String> = rows
        .iter()
        .filter(|row| row.contains("导出 .hoh/exports"))
        .collect();
    assert!(
        usage_rows.iter().any(|row| row
            .contains("导出 .hoh/exports 1 个文件 5 字节 - 临时文件 1 个 3 字节（7 秒前）")),
        "reopened Status must format cached usage with active IconSet::Ascii: {usage_rows:?}"
    );
    assert!(
        usage_rows.iter().all(|row| !row.contains('·')),
        "cached usage must not draw literal '·' under IconSet::Ascii: {usage_rows:?}"
    );
}

#[test]
fn s5a_fix5_r101_m4_focus_owned_prefix_truncates_with_ascii_ellipsis() {
    // S5ARB-R-101: kills mutant M4 (app.rs:628 OwnedPrefix calling cut(text, width, IconSet::Auto)).
    let dir = tempfile::Builder::new()
        .prefix("t05s5af5-")
        .tempdir()
        .expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    app.set_look(Look {
        color: false,
        icons: IconSet::Ascii,
    });
    app.projection(&json!({
        "state": "RUNNING", "revision": 2, "watermark": 60,
        "projection": {"mode": "AUTO", "active_roles": ["developer"], "team": [
            {"role": "developer", "agent": "claude", "role_epoch": 1, "session_id": "S1"}
        ]}
    }));
    event(
        &mut app,
        20,
        "attempt.created",
        json!({"attempt_id": "A1", "task_id": "T1", "state": "PREPARED", "session_id": "S1"}),
    );
    app.apply_action(Action::Team);
    app.key(key(KeyCode::Enter));
    let query = app.take_pending_focus_read().expect("focus read");
    let page: hoh_core::persistence::TimelinePage = serde_json::from_value(json!({
        "watermark": 60,
        "items": [{
            "block_id": "blk-focus-long",
            "seq": 55,
            "run_id": "R",
            "iteration_id": null,
            "attempt_id": "A1",
            "role": "developer",
            "role_epoch": 1,
            "session_id": "S1",
            "spec_id": null,
            "candidate_id": null,
            "kind": "public.tool_completed",
            "summary": "LONG-FOCUS-SUMMARY-0123456789012345678901234567890123456789",
            "refs": [{"type": "artifact", "id": "a_probe", "sha256": "1".repeat(64)}]
        }],
        "next_cursor": null
    }))
    .expect("page");
    let view = crate::focus::fold_focus_pages(&[page], query.attempt_id.as_deref()).expect("view");
    app.apply_focus_view(&query, Ok(view));

    let rows = draw(&app, 40, 8);
    let matching: Vec<&String> = rows
        .iter()
        .filter(|row| row.contains("LONG-FOCUS-"))
        .collect();
    assert!(
        matching.iter().any(|row| row.contains("...")),
        "narrow Focus OwnedPrefix truncation must use ASCII '...' under IconSet::Ascii: {rows:?}"
    );
    assert!(
        matching.iter().all(|row| !row.contains('…')),
        "narrow Focus OwnedPrefix truncation must not draw '…' under IconSet::Ascii: {matching:?}"
    );
}

#[test]
fn s5a_fix5_r101_m8_block_search_title_uses_ascii_dot() {
    // S5ARB-R-101: kills M8 hunk 1 (app.rs:6892 Layer::BlockSearch title literal '·').
    let dir = tempfile::Builder::new()
        .prefix("t05s5af5-")
        .tempdir()
        .expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    app.set_look(Look {
        color: false,
        icons: IconSet::Ascii,
    });
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "m1", "speaker": "assistant", "text": "alpha beta", "first_offset": 0, "complete": true}),
    );
    select_by_keys(&mut app, "m1");
    app.key(key(KeyCode::Char('/')));
    app.key(key(KeyCode::Char('b')));

    let rows = draw(&app, 120, 50);
    let title_rows: Vec<&String> = rows.iter().filter(|row| row.contains("块内搜索")).collect();
    assert!(
        title_rows
            .iter()
            .any(|row| row.contains("块内搜索 - b - Enter 搜索 - Esc 返回")),
        "BlockSearch title must use ASCII '-' under IconSet::Ascii: {title_rows:?}"
    );
    assert!(
        title_rows.iter().all(|row| !row.contains('·')),
        "BlockSearch title must not draw literal '·' under IconSet::Ascii: {title_rows:?}"
    );
}

#[test]
fn s5a_fix5_r101_m8_exports_usage_with_temp_files_uses_ascii_dot() {
    // S5ARB-R-101: kills M8 hunk 2 (app.rs:7622 exports_usage temp-files separator literal '·').
    let dir = project_with_temp_export("ascii");
    let mut app = App::open(dir.path()).with_global_root(None);
    app.set_color(false);
    assert_eq!(app.look.icons, IconSet::Ascii);

    app.apply_action(Action::Status);
    app.settle_exports_usage(EPOCH);
    let rows = draw(&app, 120, 50);
    let usage_rows: Vec<&String> = rows
        .iter()
        .filter(|row| row.contains("导出 .hoh/exports"))
        .collect();
    assert!(
        usage_rows.iter().any(|row| row
            .contains("导出 .hoh/exports 1 个文件 5 字节 - 临时文件 1 个 3 字节（0 秒前）")),
        "exports_usage with temp files must use ASCII '-' under IconSet::Ascii: {usage_rows:?}"
    );
    assert!(
        usage_rows.iter().all(|row| !row.contains('·')),
        "exports_usage with temp files must not draw literal '·' under IconSet::Ascii: {usage_rows:?}"
    );
}

#[test]
fn s5a_fix5_r101_m8_stale_line_uses_ascii_dot_and_marker() {
    // S5ARB-R-101: kills M8 hunk 3 (blocks.rs:141 stale_line unmarked / literal '·').
    let dir = tempfile::Builder::new()
        .prefix("t05s5af5-")
        .tempdir()
        .expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    app.set_look(Look {
        color: false,
        icons: IconSet::Ascii,
    });
    let sha = "1".repeat(64);
    fake.put(
        "a_403",
        Err(failure(
            ReaderErrorKind::Forbidden,
            "HTTP 403 AUTH_REQUIRED",
        )),
    );
    event(
        &mut app,
        1,
        "public.tool_completed",
        json!({
            "block_id": "t_403", "name": "bash", "first_offset": 0,
            "refs": [{"artifact_id": "a_403", "sha256": sha, "bytes": 100, "mime": "text/plain", "text_kind": "text"}]
        }),
    );
    select_by_keys(&mut app, "t_403");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();

    let owned: Vec<String> = app
        .body_blocks(false)
        .into_iter()
        .filter_map(|block| match block {
            BodyBlock::Owned { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        owned.iter().any(|row| {
            row == "  连接认证失效（stale） [~] - 在命令面板中选「重新连接」，之后 Enter 重试"
        }),
        "stale_line must draw [~] and ASCII '-' under IconSet::Ascii: {owned:?}"
    );
    assert!(
        owned
            .iter()
            .filter(|row| row.contains("连接认证失效"))
            .all(|row| !row.contains('·')),
        "stale_line must not draw literal '·' under IconSet::Ascii: {owned:?}"
    );
}

#[test]
fn s5a_fix5_r101_m8_collapsed_error_row_uses_ascii_dot() {
    // S5ARB-R-101: kills M8 hunk 4 (blocks.rs:2694 collapsed error row literal '·').
    // Uses 404 NotFound (no stale_line) so this test isolates hunk 4 independently of hunk 3.
    let dir = tempfile::Builder::new()
        .prefix("t05s5af5-")
        .tempdir()
        .expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    app.set_look(Look {
        color: false,
        icons: IconSet::Ascii,
    });
    let sha = "2".repeat(64);
    fake.put(
        "a_404",
        Err(failure(
            ReaderErrorKind::NotFound,
            "HTTP 404 ARTIFACT_NOT_FOUND",
        )),
    );
    event(
        &mut app,
        1,
        "public.tool_completed",
        json!({
            "block_id": "t_404", "name": "bash", "first_offset": 0,
            "refs": [{"artifact_id": "a_404", "sha256": sha, "bytes": 100, "mime": "text/plain", "text_kind": "text"}]
        }),
    );
    select_by_keys(&mut app, "t_404");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::Char(' ')));

    let owned: Vec<String> = app
        .body_blocks(false)
        .into_iter()
        .filter_map(|block| match block {
            BodyBlock::Owned { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        owned
            .iter()
            .any(|row| row == "  读取失败 404 ARTIFACT_NOT_FOUND - Enter 重试"),
        "collapsed error row must use ASCII '-' under IconSet::Ascii: {owned:?}"
    );
    assert!(
        owned
            .iter()
            .filter(|row| row.contains("读取失败"))
            .all(|row| !row.contains('·')),
        "collapsed error row must not draw literal '·' under IconSet::Ascii: {owned:?}"
    );
}

#[test]
fn s5a_fix5_r101_m8_unread_row_uses_ascii_dot() {
    // S5ARB-R-101: kills M8 hunk 6 (blocks.rs:2792 unread row literal '·').
    // Expanding m_unread at seq 1 then appending seq 2 resets body_load to Idle while keeping it expanded.
    let dir = tempfile::Builder::new()
        .prefix("t05s5af5-")
        .tempdir()
        .expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    app.set_look(Look {
        color: false,
        icons: IconSet::Ascii,
    });
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "m_unread", "speaker": "assistant", "text": "v1", "first_offset": 0, "complete": false}),
    );
    select_by_keys(&mut app, "m_unread");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    assert_eq!(app.blocks.loaded_body("m_unread"), Some("v1"));

    event(
        &mut app,
        2,
        "public.message",
        json!({"block_id": "m_unread", "speaker": "assistant", "text": "v2", "first_offset": 2, "complete": true}),
    );

    let owned: Vec<String> = app
        .body_blocks(false)
        .into_iter()
        .filter_map(|block| match block {
            BodyBlock::Owned { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        owned.iter().any(|row| row == "  未读取 - Enter 展开"),
        "unread row must use ASCII '-' under IconSet::Ascii: {owned:?}"
    );
    assert!(
        owned
            .iter()
            .filter(|row| row.contains("未读取"))
            .all(|row| !row.contains('·')),
        "unread row must not draw literal '·' under IconSet::Ascii: {owned:?}"
    );
}

#[test]
fn s5a_fix5_r101_m8_search_hit_hint_uses_ascii_dot() {
    // S5ARB-R-101: kills M8 hunk 7 (blocks.rs:2798 search hit hint literal '·').
    let dir = tempfile::Builder::new()
        .prefix("t05s5af5-")
        .tempdir()
        .expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    app.set_look(Look {
        color: false,
        icons: IconSet::Ascii,
    });
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "m_hit", "speaker": "assistant", "text": "alpha beta", "first_offset": 0, "complete": true}),
    );
    select_by_keys(&mut app, "m_hit");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::Char('/')));
    for ch in "beta".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    app.key(key(KeyCode::Enter));
    app.poll_blocks();

    let owned: Vec<String> = app
        .body_blocks(false)
        .into_iter()
        .filter_map(|block| match block {
            BodyBlock::Owned { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        owned
            .iter()
            .any(|row| row == "  搜索 beta - 字节 6 - n 下一处 - N 上一处"),
        "search hit hint must use ASCII '-' under IconSet::Ascii: {owned:?}"
    );
    assert!(
        owned
            .iter()
            .filter(|row| row.contains("搜索 beta"))
            .all(|row| !row.contains('·')),
        "search hit hint must not draw literal '·' under IconSet::Ascii: {owned:?}"
    );
}

#[test]
fn s5a_fix5_r101_m8_search_no_match_hint_uses_ascii_dot() {
    // S5ARB-R-101: kills M8 hunk 8 (blocks.rs:2803 search no-match hint literal '·').
    let dir = tempfile::Builder::new()
        .prefix("t05s5af5-")
        .tempdir()
        .expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    app.set_look(Look {
        color: false,
        icons: IconSet::Ascii,
    });
    event(
        &mut app,
        1,
        "public.message",
        json!({"block_id": "m_miss", "speaker": "assistant", "text": "alpha beta", "first_offset": 0, "complete": true}),
    );
    select_by_keys(&mut app, "m_miss");
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::Char('/')));
    for ch in "zzz".chars() {
        app.key(key(KeyCode::Char(ch)));
    }
    app.key(key(KeyCode::Enter));
    app.poll_blocks();

    let owned: Vec<String> = app
        .body_blocks(false)
        .into_iter()
        .filter_map(|block| match block {
            BodyBlock::Owned { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        owned.iter().any(|row| row == "  搜索 zzz - 无匹配"),
        "search no-match hint must use ASCII '-' under IconSet::Ascii: {owned:?}"
    );
    assert!(
        owned
            .iter()
            .filter(|row| row.contains("搜索 zzz"))
            .all(|row| !row.contains('·')),
        "search no-match hint must not draw literal '·' under IconSet::Ascii: {owned:?}"
    );
}
