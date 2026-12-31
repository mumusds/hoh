//! TEST-016-01 S3a PTY clauses. Product client, scripted host, not live agents.
//! NO_COLOR=1, ui.mouse=false, ui.icons=ascii, 80×32. Each test checks its whole byte stream.

use super::evidence::{self, assert, assert_eq, claim_eq, wrong_if};
use super::pty;
use super::stream;
use super::*;
use std::time::{Duration, Instant};

/// S3b's clauses (the palette's /resume entry, the traversal, copy/conflict/restore) reuse this module's fixture
/// helpers (`keyboard/s3a/s3b.rs`).
pub(crate) mod s3b;

const S3A_ROWS: u16 = 32;
const S3A_COLS: u16 = 80;

fn shown(client: &Client) -> R<String> {
    client.looked(S3A_ROWS, S3A_COLS)
}

/// open_s3a waits for A's title. Wait for its events too before taking a
/// baseline (in particular the event count compared across /resume Esc).
/// The last row carries run.last (app.rs:6694-6697), not the elapsed clock.
fn open_attached(fixture: &Fixture, label: &str) -> R<Client> {
    wait_attached(fixture, fixture.open_s3a(label)?)
}

fn wait_attached(fixture: &Fixture, mut client: Client) -> R<Client> {
    let last = fixture.world.query(&format!(
        "SELECT max(seq) FROM events WHERE run_id={}",
        quote(&fixture.run)
    ))?;
    let marker = format!(" - #{last} ");
    pty::screen_until(&client.pty, S3A_ROWS, S3A_COLS, WAIT, |screen| {
        screen
            .lines()
            .last()
            .is_some_and(|line| line.contains("事件 ") && line.contains(&marker))
    })?;
    client.fence()?;
    Ok(client)
}

fn stream_ok(client: &Client) -> R {
    let judged = stream::require(&client.pty.output());
    let said = judged.as_ref().map_err(ToString::to_string);
    let what = "every byte of the terminal's stream: no colour, no mouse mode";
    evidence::compared(what, &said, &Ok::<_, ()>(()), said.is_ok());
    judged
}

fn kind_count(fixture: &Fixture, kind: &str) -> R<usize> {
    Ok(fixture
        .command_rows()?
        .iter()
        .filter(|row| row["kind"] == kind)
        .count())
}

fn write_history(fixture: &Fixture) -> R {
    std::fs::write(
        fixture.world.project().join(".hoh/input-history.jsonl"),
        "{\"text\":\"旧稿乙\"}\n",
    )?;
    Ok(())
}

fn prefix(id: &str) -> &str {
    &id[..id.len().min(8)]
}

/// Menu Enter exits or queues a control. `send` would wait for a frame the exit never draws.
fn confirm_menu(client: &mut Client) -> R {
    client.deliver(b"\r")?;
    let end = Instant::now() + WAIT;
    loop {
        if client.child.0.try_wait()?.is_some() || !client.command_log()?.is_empty() {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err("menu produced neither exit nor control".into());
        }
        std::thread::yield_now();
    }
}

fn wait_kind(fixture: &Fixture, kind: &str, want: usize) -> R {
    let end = Instant::now() + WAIT;
    loop {
        let got = kind_count(fixture, kind)?;
        if got == want {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err(format!("{kind} count is {got}, wanted {want}").into());
        }
        std::thread::yield_now();
    }
}

/// Compare every POST, including refusals, and the entire host delta in commit order. `posts` is what the senders this
/// test expects trace; the command log has a line for each answered command, whichever sender it came from.
/// Keep observing through the late-duplicate window (DC-T08S3A-EFFECT E4).
fn controls(
    fixture: &Fixture,
    client: &Client,
    before: &[Value],
    expected: &[&str],
    limit: Duration,
) -> R {
    let end = Instant::now() + limit;
    loop {
        assert_eq!(client.posts()?, expected, "all command POSTs");
        if Instant::now() >= end {
            break;
        }
        std::thread::yield_now();
    }
    let answered = || -> R<Vec<String>> {
        let log = client.command_log()?;
        let whole = log.rfind('\n').map_or("", |end| &log[..end]);
        let lines = whole
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<Value>, _>>()?;
        let kinds = lines.iter().filter_map(|line| line["kind"].as_str());
        Ok(kinds.map(str::to_owned).collect())
    };
    // An answer is logged after its row is committed.
    let end = Instant::now() + WAIT;
    while answered()?.len() < expected.len() && Instant::now() < end {
        std::thread::yield_now();
    }
    assert_eq!(answered()?, expected, "all answered commands");
    let rows = fixture.command_rows()?;
    let added = rows
        .strip_prefix(before)
        .ok_or("existing commands changed")?;
    let kinds = added
        .iter()
        .map(|row| row["kind"].as_str().unwrap_or(""))
        .collect::<Vec<_>>();
    assert_eq!(kinds, expected, "all new commands: {added:?}");
    Ok(())
}

/// Harness POST, not a TUI key. One REPLY on `run_id`. A 409 retries with the body's revision.
fn post_reply(fixture: &Fixture, run_id: &str, command_id: &str, text: &str) -> R {
    let revision_sql = format!("SELECT revision FROM runs WHERE run_id={}", quote(run_id));
    let mut revision: i64 = fixture.world.query(&revision_sql)?.parse()?;
    for _ in 0..3 {
        let (status, body) = fixture.ask(
            "POST",
            "/v1/commands",
            Some(&serde_json::json!({
                "schema_version": "1.0",
                "command_id": command_id,
                "idempotency_key": command_id,
                "expected_revision": revision,
                "kind": "SendInput",
                "run_id": run_id,
                "payload": {
                    "text": text,
                    "target_role": null,
                    "input_kind": "REPLY"
                }
            })),
        )?;
        if status == 202 {
            return Ok(());
        }
        if status == 409 {
            revision = body["current_revision"]
                .as_i64()
                .ok_or_else(|| format!("SendInput 409 without current_revision: {body}"))?;
            continue;
        }
        return Err(format!("SendInput {status}: {body}").into());
    }
    Err("SendInput still conflicting".into())
}

/// Both /resume entry points use the same read-only request/sequence observer.
fn open_resume(fixture: &Fixture, label: &str) -> R<(Client, PathBuf)> {
    let trace = fixture.world.root().join(format!("{label}.transport"));
    let client = Client::open_in(
        &fixture.world,
        &fixture.run,
        label,
        None,
        S3A_ROWS,
        S3A_COLS,
        &[
            ("NO_COLOR", "1"),
            (
                "HOH_DEBUG_TUI_TRANSPORT",
                trace.to_str().ok_or("trace path")?,
            ),
        ],
    )?;
    Ok((wait_attached(fixture, client)?, trace))
}

fn choose_b(fixture: &Fixture, client: &mut Client, trace: &std::path::Path) -> R {
    let snapshot = format!("GET /v1/runs/{}", fixture.run_b);
    let stream = format!("GET /v1/events?run_id={}&after=", fixture.run_b);
    let before = std::fs::read_to_string(trace)?;
    assert!(
        !before
            .lines()
            .any(|line| line.starts_with(&snapshot) || line.starts_with(&stream)),
        "B read before selection: {before}"
    );
    assert_eq!(fixture.command_rows()?, fixture.commands);
    client.no_bound_commands()?;
    // getRun's H is project-wide, not B's last seq. No writes while the new snapshot loads.
    let watermark = fixture.world.query("SELECT max(seq) FROM events")?;
    client.send(b"\r")?;
    let end = Instant::now() + WAIT;
    loop {
        let seen = std::fs::read_to_string(trace)?;
        let after = seen
            .strip_prefix(&before)
            .ok_or("transport trace replaced")?;
        // The last line may be half written.
        let after = after.rfind('\n').map_or("", |end| &after[..end]);
        let opened = after.split_once(&stream);
        assert!(
            opened.is_some() || Instant::now() < end,
            "no stream for B: {seen}"
        );
        if let Some((reads, rest)) = opened {
            assert!(
                reads.lines().any(|line| line == snapshot),
                "B snapshot missing: {seen}"
            );
            assert_eq!(
                rest.lines().next(),
                Some(watermark.as_str()),
                "first B cursor: {seen}"
            );
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(
        fixture.world.query("SELECT max(seq) FROM events")?,
        watermark
    );
    Ok(())
}

/// Only after the negative A probe: the harness, never the client, queues a REPLY on
/// stopped B. INCOMPLETE accepts input without resuming. Its new seq must arrive on SSE
/// and be visible in B's view, beyond everything the initial window could contain.
fn b_event(fixture: &Fixture, client: &Client, trace: &std::path::Path) -> R {
    let run = &fixture.run_b;
    let start: i64 = fixture
        .world
        .query("SELECT max(seq) FROM events")?
        .parse()?;
    post_reply(fixture, run, "S3ONLYB", "S3ONLYB")?;
    let seq = fixture.world.query(&format!(
        "SELECT seq FROM events WHERE run_id={} AND kind='input.queued' AND seq>{start}",
        quote(run)
    ))?;
    let marker = format!("#{seq} input.queued");
    let title = format!("run {}", prefix(run));
    pty::screen_until(&client.pty, S3A_ROWS, S3A_COLS, WAIT, |screen| {
        screen.contains(&title) && screen.contains(&marker)
    })?;
    let seen = std::fs::read_to_string(trace)?;
    assert!(
        seen.lines().any(|line| line == format!("sse {seq}")),
        "B event missing on stream: {seen}"
    );
    assert_eq!(
        fixture.world.query(&format!(
            "SELECT state FROM runs WHERE run_id={}",
            quote(run)
        ))?,
        "INCOMPLETE"
    );
    client.no_bound_commands()
}

pub(crate) fn test_016_01_ctrl_r_recalls_without_send_then_explicit_enter_submits() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "ctrl_r_recalls_without_send_then_explicit_enter_submits",
        "product",
    );
    let fixture = Fixture::s3a()?;
    write_history(&fixture)?;
    let send_before = kind_count(&fixture, "SendInput")?;
    let mut client = fixture.open_s3a("s3a-ctrl-r")?;
    client.send("甲".as_bytes())?;
    client.escaped()?;
    assert_eq!(client.draft()?, "甲");
    client.send(b"\x12")?;
    assert_eq!(client.draft()?, "甲", "an empty query does not preview");
    client.send("乙".as_bytes())?;
    assert_eq!(
        client.draft()?,
        "旧稿乙",
        "the query previews 旧稿乙 and does not send"
    );
    client.no_bound_commands()?;
    fixture.untouched()?;
    assert_eq!(kind_count(&fixture, "SendInput")?, send_before);
    client.send(b"\r")?;
    client.no_bound_commands()?;
    fixture.untouched()?;
    assert_eq!(client.draft()?, "旧稿乙");
    assert_eq!(kind_count(&fixture, "SendInput")?, send_before);
    client.send(b"\r")?;
    client.bound_count(1)?;
    fixture.sent("旧稿乙", 1)?;
    assert_eq!(kind_count(&fixture, "SendInput")?, send_before + 1);
    client.close()?;
    stream_ok(&client)?;
    Ok(case.done()?)
}

pub(crate) fn test_016_01_ctrl_r_escape_restores_the_draft_and_sends_nothing() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "ctrl_r_escape_restores_the_draft_and_sends_nothing",
        "product",
    );
    let fixture = Fixture::s3a()?;
    write_history(&fixture)?;
    let send_before = kind_count(&fixture, "SendInput")?;
    let mut client = fixture.open_s3a("s3a-ctrl-r-esc")?;
    client.send("甲".as_bytes())?;
    client.escaped()?;
    client.send(b"\x12")?;
    assert_eq!(client.draft()?, "甲", "an empty query does not preview");
    client.send("乙".as_bytes())?;
    assert_eq!(
        client.draft()?,
        "旧稿乙",
        "Esc is reached only after the preview"
    );
    client.escaped()?;
    assert_eq!(client.draft()?, "甲", "Esc restores the draft");
    client.no_bound_commands()?;
    fixture.untouched()?;
    assert_eq!(kind_count(&fixture, "SendInput")?, send_before);
    client.close()?;
    stream_ok(&client)?;
    Ok(case.done()?)
}

pub(crate) fn test_016_01_resume_without_a_choice_posts_nothing_and_a_choice_only_attaches() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "resume_without_a_choice_posts_nothing_and_a_choice_only_attaches",
        "product",
    );
    let fixture = Fixture::s3a()?;
    let mut problems = Vec::new();
    let resume_before = kind_count(&fixture, "ResumeRun")?;
    let pause_before = kind_count(&fixture, "PauseRun")?;
    let cancel_before = kind_count(&fixture, "CancelRun")?;
    let tasks_before = fixture.world.query("SELECT count(*) FROM tasks")?;
    let attempts_before = fixture.world.query("SELECT count(*) FROM attempts")?;
    let a_sql = format!(
        "SELECT state || ' ' || revision FROM runs WHERE run_id={}",
        quote(&fixture.run)
    );
    let a_row = fixture.world.query(&a_sql)?;
    let b_state_sql = format!(
        "SELECT state FROM runs WHERE run_id={}",
        quote(&fixture.run_b)
    );
    let (mut client, trace) = open_resume(&fixture, "s3a-resume")?;
    client.send("甲".as_bytes())?;
    client.escaped()?;
    claim_eq!(
        problems,
        client.draft()?,
        "甲",
        format!("draft before /resume is {:?}", client.draft()?)
    );
    let attached_status = shown(&client)?
        .lines()
        .last()
        .filter(|line| line.contains("事件"))
        .unwrap_or("")
        .trim()
        .to_owned();
    // The editor is the command line, so typing /resume consumes 甲.
    // AC-016-01's draft-甲 clause (甲 byte-identical while the picker is open,
    // after Esc and after reopening) needs a palette entry that opens this same
    // selector without editing the editor. That entry and its test are S3b.
    // This slash path: after Enter the command line is consumed (editor empty)
    // and the editor stays byte-identical through open, Esc and reopen until B
    // is chosen.
    client.send("\u{7f}/resume\r".as_bytes())?;
    let opened = shown(&client)?;
    wrong_if!(
        problems,
        !opened.contains("选择 Run"),
        format!("picker did not open:\n{opened}")
    );
    let b8 = prefix(&fixture.run_b);
    wrong_if!(
        problems,
        !opened.contains(b8),
        format!("B {b8} is not listed:\n{opened}")
    );
    let a8 = prefix(&fixture.run);
    wrong_if!(
        problems,
        !opened.contains(&format!("run {a8}")),
        format!("not still attached to A ({a8}):\n{opened}")
    );
    let draft = client.draft()?;
    wrong_if!(
        problems,
        !draft.is_empty(),
        format!("editor after Enter is {draft:?}, expected empty")
    );
    let posts = client.posts()?;
    wrong_if!(
        problems,
        !posts.is_empty(),
        format!("POST before a choice: {posts:?}")
    );
    for (kind, before) in [
        ("ResumeRun", resume_before),
        ("PauseRun", pause_before),
        ("CancelRun", cancel_before),
    ] {
        let now = kind_count(&fixture, kind)?;
        claim_eq!(
            problems,
            now,
            before,
            format!("{kind} before a choice: {before} -> {now}")
        );
    }
    let a_now = fixture.world.query(&a_sql)?;
    claim_eq!(
        problems,
        a_now,
        a_row,
        format!("A's run row changed: {a_row:?} -> {a_now:?}")
    );
    client.escaped()?;
    let closed = shown(&client)?;
    wrong_if!(
        problems,
        closed.contains("选择 Run"),
        format!("Esc did not close the picker:\n{closed}")
    );
    wrong_if!(
        problems,
        attached_status.is_empty() || !closed.contains(attached_status.as_str()),
        format!("after Esc the status is not A's {attached_status:?}:\n{closed}")
    );
    wrong_if!(
        problems,
        closed.contains("run.result"),
        format!("A's view already shows the B-only event run.result:\n{closed}")
    );
    let draft_after = client.draft()?;
    wrong_if!(
        problems,
        !draft_after.is_empty(),
        format!("editor after Esc is {draft_after:?}, expected empty")
    );
    client.send("/resume\r".as_bytes())?;
    let reopened = client.draft()?;
    wrong_if!(
        problems,
        !reopened.is_empty(),
        format!("editor after reopen is {reopened:?}, expected empty")
    );
    let mut picked = false;
    for _ in 0..8 {
        let screen = shown(&client)?;
        if screen.contains(&format!("> {b8}")) {
            picked = true;
            break;
        }
        client.send(b"\x1b[B")?;
    }
    wrong_if!(
        problems,
        !picked,
        format!("could not select B {b8}:\n{}", shown(&client)?)
    );
    let before_choice = client.draft()?;
    wrong_if!(
        problems,
        !before_choice.is_empty(),
        format!("editor before choosing B is {before_choice:?}, expected empty")
    );
    choose_b(&fixture, &mut client, &trace)?;
    let attached = pty::screen_until(&client.pty, S3A_ROWS, S3A_COLS, WAIT, |screen| {
        screen.contains(&format!("run {b8}"))
            && screen.contains("run.result")
            && !screen.contains("选择 Run")
            && !screen.contains("S1 keyboard fixture")
    })
    .unwrap_or_else(|error| error.to_string());
    wrong_if!(
        problems,
        !attached.contains(&format!("run {b8}")),
        format!("choosing B did not attach:\n{attached}")
    );
    wrong_if!(
        problems,
        !attached.contains("run.result"),
        format!("choosing B did not show B's run.result:\n{attached}")
    );
    wrong_if!(
        problems,
        attached.contains(&format!("run {a8}")),
        format!("still showing A's run id:\n{attached}")
    );
    wrong_if!(
        problems,
        attached.contains("S1 keyboard fixture") || attached.contains("不另作假设"),
        format!("A's snapshot is still on screen:\n{attached}")
    );
    let b_state = fixture.world.query(&b_state_sql)?;
    claim_eq!(
        problems,
        b_state,
        "INCOMPLETE",
        format!("B's state is {b_state}, expected INCOMPLETE")
    );
    for (kind, before) in [
        ("ResumeRun", resume_before),
        ("PauseRun", pause_before),
        ("CancelRun", cancel_before),
    ] {
        let now = kind_count(&fixture, kind)?;
        claim_eq!(
            problems,
            now,
            before,
            format!("{kind} after choosing B: {before} -> {now}")
        );
    }
    let tasks_now = fixture.world.query("SELECT count(*) FROM tasks")?;
    let attempts_now = fixture.world.query("SELECT count(*) FROM attempts")?;
    claim_eq!(
        problems,
        tasks_now,
        tasks_before,
        format!("tasks {tasks_before} -> {tasks_now}")
    );
    claim_eq!(
        problems,
        attempts_now,
        attempts_before,
        format!("attempts {attempts_before} -> {attempts_now}")
    );
    // Harness POST to running A, after the switch. The TUI does not send it.
    // B's history has no input.queued; a link that stayed on A would paint it.
    let queued_sql = format!(
        "SELECT count(*) FROM events WHERE run_id={} AND kind='input.queued'",
        quote(&fixture.run)
    );
    match fixture.world.query(&queued_sql).and_then(|before| {
        let before: usize = before.parse()?;
        post_reply(&fixture, &fixture.run, "S3AONLYA", "S3AONLYA")?;
        fixture
            .world
            .wait(&queued_sql, &(before + 1).to_string(), WAIT)?;
        client.fence()?;
        client.fence()?;
        shown(&client)
    }) {
        Ok(screen) => {
            wrong_if!(
                problems,
                screen.contains("input.queued"),
                format!("A-only input.queued appeared after the switch to B:\n{screen}")
            );
            wrong_if!(
                problems,
                !screen.contains("run.result"),
                format!("B-only run.result left the view:\n{screen}")
            );
            wrong_if!(
                problems,
                !screen.contains(&format!("run {b8}")),
                format!("the view left run {b8} after A's event:\n{screen}")
            );
        }
        Err(error) => problems.push(format!("A-only probe: {error}")),
    }
    for (kind, before) in [
        ("ResumeRun", resume_before),
        ("PauseRun", pause_before),
        ("CancelRun", cancel_before),
    ] {
        match kind_count(&fixture, kind) {
            Ok(now) => claim_eq!(
                problems,
                now,
                before,
                format!("{kind} after the A-only probe: {before} -> {now}")
            ),
            Err(error) => problems.push(format!("{kind} after the A-only probe: {error}")),
        }
    }
    b_event(&fixture, &client, &trace)?;
    client.close()?;
    if let Err(error) = stream_ok(&client) {
        problems.push(error.to_string());
    }
    if !problems.is_empty() {
        return Err(problems.join("\n").into());
    }
    Ok(case.done()?)
}

pub(crate) fn test_016_01_each_explicit_control_is_one_command() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "each_explicit_control_is_one_command",
        "product",
    );
    let fixture = Fixture::s3a()?;
    let before = fixture.command_rows()?;
    let pause_before = kind_count(&fixture, "PauseRun")?;
    let cancel_before = kind_count(&fixture, "CancelRun")?;
    let both = ["PauseRun", "CancelRun"];
    let window = Duration::from_secs(2);

    let mut client = fixture.open_s3a("s3a-controls")?;
    client.send("甲".as_bytes())?;
    client.escaped()?;
    client.send(b"\x03")?;
    assert_eq!(
        client.draft()?,
        "",
        "the first Ctrl+C only clears the draft"
    );
    assert!(
        !shown(&client)?.contains("取消任务"),
        "a non-empty Ctrl+C does not open the menu: {}",
        shown(&client)?
    );
    client.no_bound_commands()?;
    assert_eq!(fixture.command_rows()?, before);
    client.send(b"\x03")?;
    let menu = shown(&client)?;
    for label in ["脱离", "暂停", "取消任务"] {
        assert!(menu.contains(label), "{menu}");
    }
    client.send(b"\x1b[B")?;
    assert!(shown(&client)?.contains("> 暂停"), "{}", shown(&client)?);
    confirm_menu(&mut client)?;
    wait_kind(&fixture, "PauseRun", pause_before + 1)?;
    client.fence()?;
    controls(&fixture, &client, &before, &["PauseRun"], window)?;
    client.send(b"\x03")?;
    client.send(b"\x1b[B")?;
    client.send(b"\x1b[B")?;
    assert!(
        shown(&client)?.contains("> 取消任务"),
        "{}",
        shown(&client)?
    );
    confirm_menu(&mut client)?;
    wait_kind(&fixture, "CancelRun", cancel_before + 1)?;
    client.fence()?;
    client.fence()?;
    controls(&fixture, &client, &before, &both, window)?;
    client.close()?;
    stream_ok(&client)?;
    controls(&fixture, &client, &before, &both, Duration::ZERO)?;

    let before_detach = fixture.command_rows()?;
    let mut detach = fixture.open_s3a("s3a-detach")?;
    detach.send("甲".as_bytes())?;
    detach.escaped()?;
    detach.send(b"\x03")?;
    detach.send(b"\x03")?;
    assert!(shown(&detach)?.contains("> 脱离"), "{}", shown(&detach)?);
    confirm_menu(&mut detach)?;
    detach.no_bound_commands()?;
    detach.finish_exit(0)?;
    controls(&fixture, &detach, &before_detach, &[], window)?;
    stream_ok(&detach)?;
    Ok(case.done()?)
}
