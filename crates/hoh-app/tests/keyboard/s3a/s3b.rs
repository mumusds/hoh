//! TEST-016-01 S3b PTY clauses: the palette's `/resume` entry (CTO ruling G2), the keyboard traversal of every action
//! of the registry (lead rulings Q2, Q3, Q4, Q8, A1; DC-T08S3A-EFFECT E1) and copy, conflict and restore (Q1).
//! Product client, scripted host, not live agents. NO_COLOR=1, ui.mouse=false, ui.icons=ascii, 80x32. The Split
//! record alone widens the same terminal to 160 columns, the only width where Split has an effect (three columns at
//! 160 or more, ADR-041), and narrows it back. Each test checks its whole byte stream with S3a's helper (decision 80)
//! and closes its client through `Client::close` (the stty check).
//!
//! Record format (one JSON object per action, `action.json` beside the action's own record, evidence.rs, which has the
//! terminal's screens before and after it): `id`, `via` (`key <name>` or `palette row <n>`), `state` (the precondition in which
//! the action has an effect), `observable` (its name), `before` and `after` (its value), `posts` (the client's command
//! trace added by the action), `commands` (host command rows added) and `effect` (the observable changed to the wanted
//! value). A missing record, an unchanged observable or an unexpected command fails the test.

use super::*;
use crate::keyboard::evidence::{self, assert, assert_eq, assert_ne, claim_eq, wrong_if};
use std::path::Path;

/// The registry as the palette draws it, in order: `(id, label, owner)`. The owner is the sibling test that invokes
/// the action. [`test_016_01_keyboard_traversal_no_colour_sgr_and_mouse_off`] reads every palette row and fails when
/// the drawn rows are not exactly these labels in this order, so an action added to the registry without a traversal
/// record, or a row dropped here, fails.
const REGISTRY: &[(&str, &str, Part)] = &[
    ("workspace", "工作区", Part::Views),
    ("team", "团队", Part::Views),
    ("focus", "聚焦", Part::Views),
    ("split", "分屏", Part::Views),
    ("status", "状态", Part::Views),
    ("team.summary", "团队摘要 收起/展开", Part::Views),
    ("baseline.detail", "基线详情", Part::Views),
    ("drawer.task", "Task 清单", Part::Views),
    ("drawer.issue", "Issue 清单", Part::Views),
    ("drawer.evidence", "Evidence 清单", Part::Views),
    ("focus.session", "聚焦 会话筛选", Part::Views),
    ("statusline.cycle", "状态行 切换档位", Part::Views),
    ("palette.open", "打开命令面板", Part::Views),
    ("keybindings.edit", "键位设置", Part::Views),
    ("keybindings.reset", "恢复默认键位", Part::Views),
    ("mode.cycle", "切换模式", Part::Views),
    ("history.search", "历史搜索", Part::Views),
    ("anchor.next", "下一个锚点", Part::Views),
    ("list.search", "列表搜索", Part::Views),
    ("help", "帮助", Part::Views),
    ("focus.next", "切换焦点", Part::Views),
    ("list.expand", "展开", Part::Blocks),
    ("list.fold", "折叠", Part::Blocks),
    ("list.fullscreen", "全屏", Part::Blocks),
    ("list.copy", "复制到文件", Part::Blocks),
    ("list.next", "下一处", Part::Blocks),
    ("list.prev", "上一处", Part::Blocks),
    ("list.retry", "重试", Part::Blocks),
    ("resume", "附着 Run /resume", Part::Views),
    ("connection.reconnect", "重新连接", Part::Blocks),
    ("timeline", "Timeline 时间线", Part::Timeline),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Views,
    Blocks,
    Timeline,
}

/// The traversal fixture's project UI: a comment, mouse off, ASCII icons, and the legal `list.copy = c` of TEST-016-01
/// (so `keybindings.reset` has an override to clear and the copy key is `c`).
const UI_C: &str = "# s3b keep this comment\n[ui]\nmouse = false\nicons = \"ascii\"\nmode_cycle = [\"BUILD\", \"PLAN\"]\nkeybindings = [{ action = \"list.copy\", scope = \"list\", key = \"c\" }]\n";

const DOWN: &[u8] = b"\x1b[B";
const UP: &[u8] = b"\x1b[A";
const WIDE: u16 = 160;

fn screen_at(client: &Client, cols: u16) -> R<String> {
    client.looked(S3A_ROWS, cols)
}

/// The debug record the client rewrites after each draw (`HOH_DEBUG_TUI_DRAFT`): draft, block anchor, layers, load.
pub(in crate::keyboard) fn debug_record(client: &Client) -> R<Value> {
    Ok(serde_json::from_slice(&std::fs::read(&client.draft)?)?)
}

fn registry_row(id: &str) -> R<(usize, &'static str)> {
    REGISTRY
        .iter()
        .position(|(known, _, _)| *known == id)
        .map(|row| (row, REGISTRY[row].1))
        .ok_or_else(|| format!("{id} is not in the traversal's registry table").into())
}

/// The selected palette row's label (`│> label  [keys]`), or None when no palette row is selected on `screen`.
fn selected_label(screen: &str) -> Option<String> {
    screen.lines().find_map(|line| {
        let rest = line.split_once("│> ")?.1;
        let (label, _) = rest.split_once("  [")?;
        Some(label.to_owned())
    })
}

/// Ctrl+P, then Down `row` times in the same write; the selected row must be `label`; then Enter.
fn palette_run(client: &mut Client, cols: u16, row: usize, label: &str) -> R {
    let mut keys = b"\x10".to_vec();
    for _ in 0..row {
        keys.extend_from_slice(DOWN);
    }
    client.send(&keys)?;
    let screen = screen_at(client, cols)?;
    if selected_label(&screen).as_deref() != Some(label) {
        return Err(format!("palette row {row} is not {label:?}:\n{screen}").into());
    }
    client.send(b"\r")
}

/// Every palette row's label, read by moving the selection from the first row to the last; the palette is closed.
fn palette_rows(client: &mut Client) -> R<Vec<String>> {
    client.send(b"\x10")?;
    let mut rows = Vec::new();
    for _ in 0..64 {
        let screen = screen_at(client, S3A_COLS)?;
        let label =
            selected_label(&screen).ok_or_else(|| format!("no selected palette row:\n{screen}"))?;
        if rows.last() == Some(&label) {
            client.escaped()?;
            return Ok(rows);
        }
        rows.push(label);
        client.send(DOWN)?;
    }
    Err(format!("the palette did not end after 64 rows: {rows:?}").into())
}

/// The palette's `/resume` row, found by moving the selection; then Enter. Fails when no row carries `/resume`.
fn palette_resume(client: &mut Client) -> R<usize> {
    client.send(b"\x10")?;
    let mut last = None;
    for row in 0..64 {
        let screen = screen_at(client, S3A_COLS)?;
        let label =
            selected_label(&screen).ok_or_else(|| format!("no selected palette row:\n{screen}"))?;
        if label.contains("/resume") {
            client.send(b"\r")?;
            return Ok(row);
        }
        if last.as_ref() == Some(&label) {
            client.escaped()?;
            return Err(
                format!("no palette row carries /resume (the last row is {label:?})").into(),
            );
        }
        last = Some(label);
        client.send(DOWN)?;
    }
    Err("the palette did not end after 64 rows".into())
}

const PICKER: &str = "选择 Run - Enter 附着 - Esc 返回";

/// G2 (CTO refinement under CR-003 D1; AC-016-01 "/resume未选前A与草稿不变"): the palette's `/resume` row opens the same
/// run selector as the slash command without touching the editor. 甲 stays byte-identical while the selector is open,
/// after Esc and after reopening, and after B is chosen; nothing is posted before the choice; choosing B only attaches
/// B's snapshot and stream: B stays INCOMPLETE and no ResumeRun, PauseRun, CancelRun, Task or Attempt is added.
pub(crate) fn test_016_01_palette_resume_keeps_the_draft_and_a_choice_only_attaches() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "palette_resume_keeps_the_draft_and_a_choice_only_attaches",
        "product",
    );
    let fixture = Fixture::s3a()?;
    let mut problems = Vec::new();
    let commands_before = fixture.command_rows()?;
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
    let (a8, b8) = (prefix(&fixture.run), prefix(&fixture.run_b));
    let (mut client, trace) = open_resume(&fixture, "s3b-palette-resume")?;
    client.send("甲".as_bytes())?;
    client.escaped()?;
    let draft = "甲".as_bytes();
    let draft_is = |client: &Client, when: &str, problems: &mut Vec<String>| -> R {
        let now = client.draft()?;
        claim_eq!(
            problems,
            now.as_bytes(),
            draft,
            format!("the draft {when} is {now:?}, expected 甲")
        );
        Ok(())
    };
    draft_is(&client, "before the palette", &mut problems)?;
    let nothing_sent = |client: &Client, when: &str, problems: &mut Vec<String>| -> R {
        let posts = client.posts()?;
        wrong_if!(
            problems,
            !posts.is_empty(),
            format!("POST {when}: {posts:?}")
        );
        let log = client.command_log()?;
        wrong_if!(
            problems,
            !log.is_empty(),
            format!("bound command {when}: {log}")
        );
        let rows = fixture.command_rows()?;
        claim_eq!(
            problems,
            rows,
            commands_before,
            format!("host commands {when}: {rows:?}")
        );
        let a_now = fixture.world.query(&a_sql)?;
        claim_eq!(
            problems,
            a_now,
            a_row,
            format!("A's run row {when}: {a_row:?} -> {a_now:?}")
        );
        Ok(())
    };
    let row = palette_resume(&mut client)?;
    let opened = shown(&client)?;
    wrong_if!(
        problems,
        !opened.contains(PICKER),
        format!("the palette row {row} did not open the selector:\n{opened}")
    );
    wrong_if!(
        problems,
        !opened.contains(b8),
        format!("B {b8} is not listed:\n{opened}")
    );
    wrong_if!(
        problems,
        !opened.contains(&format!("run {a8}")),
        format!("not still attached to A ({a8}):\n{opened}")
    );
    draft_is(&client, "while the selector is open", &mut problems)?;
    nothing_sent(&client, "before a choice", &mut problems)?;
    client.escaped()?;
    let closed = shown(&client)?;
    wrong_if!(
        problems,
        closed.contains(PICKER),
        format!("Esc did not close the selector:\n{closed}")
    );
    wrong_if!(
        problems,
        !closed.contains(&format!("run {a8}")) || closed.contains("run.result"),
        format!("after Esc the view is not A's:\n{closed}")
    );
    draft_is(&client, "after Esc", &mut problems)?;
    nothing_sent(&client, "after Esc", &mut problems)?;
    let again = palette_resume(&mut client)?;
    claim_eq!(
        problems,
        again,
        row,
        format!("the /resume row moved: {row} then {again}")
    );
    wrong_if!(
        problems,
        !shown(&client)?.contains(PICKER),
        format!("reopening did not open the selector:\n{}", shown(&client)?)
    );
    draft_is(&client, "after reopening", &mut problems)?;
    let mut picked = false;
    for _ in 0..8 {
        if shown(&client)?.contains(&format!("> {b8}")) {
            picked = true;
            break;
        }
        client.send(DOWN)?;
    }
    wrong_if!(
        problems,
        !picked,
        format!("could not select B {b8}:\n{}", shown(&client)?)
    );
    draft_is(&client, "before choosing B", &mut problems)?;
    nothing_sent(&client, "before choosing B", &mut problems)?;
    choose_b(&fixture, &mut client, &trace)?;
    let attached = pty::screen_until(&client.pty, S3A_ROWS, S3A_COLS, WAIT, |screen| {
        screen.contains(&format!("run {b8}"))
            && screen.contains("run.result")
            && !screen.contains(PICKER)
            && !screen.contains("S1 keyboard fixture")
    })
    .unwrap_or_else(|error| error.to_string());
    wrong_if!(
        problems,
        !attached.contains(&format!("run {b8}")) || !attached.contains("run.result"),
        format!("choosing B did not attach B's snapshot:\n{attached}")
    );
    wrong_if!(
        problems,
        attached.contains(&format!("run {a8}")) || attached.contains("S1 keyboard fixture"),
        format!("A is still on screen after choosing B:\n{attached}")
    );
    draft_is(&client, "after choosing B", &mut problems)?;
    let b_state = fixture.world.query(&b_state_sql)?;
    claim_eq!(
        problems,
        b_state,
        "INCOMPLETE",
        format!("B's state is {b_state}, expected INCOMPLETE")
    );
    let posts = client.posts()?;
    wrong_if!(
        problems,
        !posts.is_empty(),
        format!("POST after choosing B: {posts:?}")
    );
    let rows = fixture.command_rows()?;
    claim_eq!(
        problems,
        rows,
        commands_before,
        format!(
            "host commands after choosing B (ResumeRun, PauseRun, CancelRun or any other): {rows:?}"
        )
    );
    for (what, sql, before) in [
        ("tasks", "SELECT count(*) FROM tasks", &tasks_before),
        (
            "attempts",
            "SELECT count(*) FROM attempts",
            &attempts_before,
        ),
    ] {
        let now = fixture.world.query(sql)?;
        claim_eq!(problems, &now, before, format!("{what} {before} -> {now}"));
    }
    // The stream follows B (DC-T08S3A-EFFECT E3): an A-only event produced now does not reach the view.
    let queued_sql = format!(
        "SELECT count(*) FROM events WHERE run_id={} AND kind='input.queued'",
        quote(&fixture.run)
    );
    match fixture.world.query(&queued_sql).and_then(|before| {
        let before: usize = before.parse()?;
        post_reply(&fixture, &fixture.run, "S3BONLYA", "S3BONLYA")?;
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
                screen.contains("input.queued") || !screen.contains(&format!("run {b8}")),
                format!("the view did not stay on B after A's event:\n{screen}")
            );
        }
        Err(error) => problems.push(format!("A-only probe: {error}")),
    }
    b_event(&fixture, &client, &trace)?;
    draft_is(&client, "at the end", &mut problems)?;
    client.close()?;
    if let Err(error) = stream_ok(&client) {
        problems.push(error.to_string());
    }
    if !problems.is_empty() {
        return Err(problems.join("\n").into());
    }
    Ok(case.done()?)
}

/// The list focus moved Down, then Up, one key at a time until the selected block's id (the debug record's `block`)
/// starts with `prefix`; its id. The editor is not touched.
pub(in crate::keyboard) fn select_block(client: &mut Client, prefix: &str) -> R<String> {
    for direction in [DOWN, UP] {
        for _ in 0..120 {
            let now = debug_record(client)?["block"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            if now.starts_with(prefix) {
                return Ok(now);
            }
            client.send(direction)?;
            let next = debug_record(client)?["block"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            if next == now && !now.is_empty() {
                break;
            }
        }
    }
    Err(format!("no block starting with {prefix:?} reached by Down/Up").into())
}

/// How an action is invoked.
#[derive(Debug, Clone, Copy)]
enum Via {
    /// Its key, as the terminal sends it, and the key's name.
    Key(&'static [u8], &'static str),
    /// Its palette row, found by its id in [`REGISTRY`].
    Palette,
}

/// One traversal: its fixture, client, terminal width, records and problems.
struct Walk<'a> {
    fixture: &'a Fixture,
    client: Client,
    label: &'static str,
    cols: u16,
    records: Vec<Value>,
    problems: Vec<String>,
}

/// One action's record while it is open.
struct Entry {
    case: evidence::Recording,
    before: String,
    from: usize,
    /// The problems of the walk before it.
    had: usize,
}

impl<'a> Walk<'a> {
    fn open(fixture: &'a Fixture, label: &'static str) -> R<Self> {
        let mut client = open_attached(fixture, label)?;
        client.send("甲".as_bytes())?;
        client.escaped()?;
        Ok(Self {
            fixture,
            client,
            label,
            cols: S3A_COLS,
            records: Vec::new(),
            problems: Vec::new(),
        })
    }

    fn screen(&self) -> R<String> {
        screen_at(&self.client, self.cols)
    }

    /// An action's own record opens: the screen before it and where its bytes begin.
    fn entry(&self, name: &str) -> R<Entry> {
        let view = self.label.trim_start_matches("s3b-trav-");
        let case = evidence::case("TEST-016-01", view, name, "product");
        Ok(Entry {
            case,
            before: self.screen()?,
            from: self.client.pty.output().len(),
            had: self.problems.len(),
        })
    }

    /// The action's record is written, unless a problem came up since it opened: then it failed. `action.json` says
    /// what it did, with the screens before and after it, also when they are the same, and the commands it sent, also
    /// when there are none.
    fn close_entry(&mut self, entry: Entry, record: Value) -> R {
        let rows = |screen: &str| json!(screen.lines().collect::<Vec<_>>());
        let mut whole = record.clone();
        whole["screen_before"] = rows(&entry.before);
        whole["screen_after"] = rows(&self.screen()?);
        evidence::file("action.json", whole.to_string());
        evidence::file("action.pty.bin", &self.client.pty.output()[entry.from..]);
        self.records.push(record);
        if self.problems.len() == entry.had {
            entry.case.done()?;
        }
        Ok(())
    }

    /// A setup key (not a record).
    fn key(&mut self, bytes: &[u8]) -> R {
        self.client.send(bytes)
    }

    /// Setup: Down, then Up, one key at a time until the selected block's id starts with `prefix` (not a record).
    fn select(&mut self, prefix: &str) -> R<String> {
        select_block(&mut self.client, prefix)
    }

    /// A setup palette row (not a record).
    fn row(&mut self, id: &str) -> R {
        let (row, label) = registry_row(id)?;
        palette_run(&mut self.client, self.cols, row, label)
    }

    /// Invoke `id` by `via` from the state the caller prepared, then wait (at most WAIT) until `look` gives a value
    /// `want` accepts. The record says what changed; the action has an effect only when the value changed and is
    /// wanted. `commands` is the exact list of command kinds the action may add (host rows and the client's trace).
    #[allow(clippy::too_many_arguments)]
    fn act(
        &mut self,
        id: &'static str,
        via: Via,
        state: &str,
        observable: &str,
        look: &dyn Fn(&Client) -> R<String>,
        want: &dyn Fn(&str) -> bool,
        commands: &[&str],
    ) -> R {
        let entry = self.entry(id)?;
        evidence::input(format!("state: {state}"));
        let before = look(&self.client)?;
        let read_start = match id {
            "timeline" => Some(TimelineLoad::read(&self.client)?.settled),
            "list.retry" | "list.copy" => Some(settled(&self.client)?),
            _ => None,
        };
        let posts_before = self.client.posts()?.len();
        let rows_before = self.fixture.command_rows()?.len();
        let invoked = match via {
            Via::Key(bytes, name) => self.client.send(bytes).map(|()| format!("key {name}")),
            Via::Palette => registry_row(id).and_then(|(row, label)| {
                palette_run(&mut self.client, self.cols, row, label)
                    .map(|()| format!("palette row {row}"))
            }),
        };
        // An action that cannot be invoked has no record; `finish` names it again.
        let how = match invoked {
            Ok(how) => how,
            Err(error) => {
                self.problems.push(format!("{id} not invoked: {error}"));
                self.client.escaped()?;
                return Ok(());
            }
        };
        let end = Instant::now() + WAIT;
        if let Some(start) = read_start {
            if id == "timeline" {
                timeline_frame(&mut self.client, id, start + 1)?;
            } else {
                wait_block_job(&mut self.client, id, start)?;
            }
        }
        let mut after = look(&self.client)?;
        while !want(&after) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
            after = look(&self.client)?;
        }
        evidence::action(format!("invoked by {how}"));
        let shot = self.screen()?;
        let posts: Vec<String> = self.client.posts()?[posts_before..].to_vec();
        let added: Vec<String> = self.fixture.command_rows()?[rows_before..]
            .iter()
            .map(|row| row["kind"].as_str().unwrap_or("?").to_owned())
            .collect();
        let effect = before != after && want(&after);
        let record = json!({
            "id": id, "via": how, "state": state, "observable": observable,
            "before": before, "after": after, "posts": posts, "commands": added, "effect": effect,
        });
        evidence::compared(observable, &after, &evidence::Not(&before), before != after);
        wrong_if!(
            self.problems,
            !effect,
            format!(
                "{id} ({how}) in [{state}]: {observable} {before:?} -> {after:?}, no wanted effect:\n{shot}"
            )
        );
        claim_eq!(
            self.problems,
            posts,
            commands,
            format!("{id} ({how}): posts {posts:?}, want exactly {commands:?}")
        );
        claim_eq!(
            self.problems,
            added,
            commands,
            format!("{id} ({how}): host commands {added:?}, want exactly {commands:?}")
        );
        let draft = self.client.draft()?;
        claim_eq!(
            self.problems,
            draft,
            "甲",
            format!("{id} ({how}) left the draft {draft:?}, expected 甲")
        );
        self.close_entry(entry, record)
    }

    /// Every id of `part` has exactly one record with an effect; the records are kept; the client closes through
    /// `Client::close`; the whole byte stream passes decision 80's rule. The problems are the test's failure.
    fn finish(mut self, part: Part) -> R {
        for (id, _, owner) in REGISTRY {
            if *owner != part {
                continue;
            }
            let effects = self
                .records
                .iter()
                .filter(|r| r["id"] == *id && r["effect"] == true)
                .count();
            claim_eq!(
                self.problems,
                effects,
                1,
                format!("{id}: {effects} effect records, expected exactly 1")
            );
        }
        for record in &self.records {
            eprintln!("S3b record {}: {record}", self.label);
        }
        claim_eq!(
            self.problems,
            self.cols,
            S3A_COLS,
            format!("the terminal is left at {} columns", self.cols)
        );
        self.client.close()?;
        if let Err(error) = stream_ok(&self.client) {
            self.problems.push(error.to_string());
        }
        if self.problems.is_empty() {
            Ok(())
        } else {
            Err(self.problems.join("\n").into())
        }
    }
}

fn has(needle: &'static str) -> impl Fn(&Client) -> R<String> {
    move |client| Ok(format!("{}", shown(client)?.contains(needle)))
}

fn is_true(value: &str) -> bool {
    value == "true"
}

fn is_false(value: &str) -> bool {
    value == "false"
}

/// The top bar's mode field (`模式 BUILD`, `模式 BUILD - 待 PLAN` while the change waits for the writer task).
fn mode_word(client: &Client) -> R<String> {
    let screen = shown(client)?;
    let top = screen.lines().next().unwrap_or("");
    Ok(top
        .split_once("模式 ")
        .and_then(|(_, rest)| rest.split(" |").next())
        .unwrap_or("")
        .trim()
        .to_owned())
}

/// The Workspace's own anchor line (`锚 <identity>/<offset>`), or empty.
fn anchor_line(client: &Client) -> R<String> {
    Ok(shown(client)?
        .lines()
        .find(|line| line.trim_start().starts_with("锚 "))
        .map(|line| line.trim().to_owned())
        .unwrap_or_default())
}

/// The traversal of the views, role sessions, drawers, modes and settings (every [`Part::Views`] action), each from a
/// state in which it has an effect, each with a record (lead rulings Q2, Q8, A1). It first reads every palette row:
/// the drawn rows must be [`REGISTRY`]'s labels in order. No submission here (Q8: the Ctrl+R test submits once).
pub(crate) fn test_016_01_keyboard_traversal_no_colour_sgr_and_mouse_off() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "keyboard_traversal_no_colour_sgr_and_mouse_off",
        "product",
    );
    let fixture = Fixture::start(UI_C, true)?;
    let config = fixture.world.project().join(hoh_core::config::FILE);
    let mut walk = Walk::open(&fixture, "s3b-trav-views")?;
    let drawn = palette_rows(&mut walk.client)?;
    let table: Vec<&str> = REGISTRY.iter().map(|(_, label, _)| *label).collect();
    claim_eq!(
        walk.problems,
        drawn,
        table,
        format!(
            "the palette rows are not the traversal's table:\n drawn {drawn:?}\n table {table:?}"
        )
    );
    // palette.open: its key, from the editor with no layer.
    walk.act(
        "palette.open",
        Via::Key(b"\x10", "Ctrl+P"),
        "editor, no layer",
        "palette title shown",
        &has("命令面板 - Up/Down 选择"),
        &is_true,
        &[],
    )?;
    walk.client.escaped()?;
    walk.act(
        "team",
        Via::Palette,
        "Workspace",
        "Team overlay title shown",
        &has("Enter 聚焦 - Esc 工作区"),
        &is_true,
        &[],
    )?;
    walk.act(
        "workspace",
        Via::Palette,
        "Team view",
        "Team overlay title shown",
        &has("Enter 聚焦 - Esc 工作区"),
        &is_false,
        &[],
    )?;
    walk.row("team")?;
    walk.act(
        "focus",
        Via::Palette,
        "Team view",
        "Focus picker over the Team overlay",
        &|client| {
            let screen = shown(client)?;
            Ok(format!(
                "picker={} team={}",
                screen.contains("选择聚焦"),
                screen.contains("Enter 聚焦 - Esc 工作区")
            ))
        },
        &|value| value == "picker=true team=false",
        &[],
    )?;
    // The developer's role session: choose it in the Focus picker.
    for _ in 0..8 {
        if walk.screen()?.contains("> developer") {
            break;
        }
        walk.key(DOWN)?;
    }
    walk.key(b"\r")?;
    walk.act(
        "focus.session",
        Via::Palette,
        "Focus view on the developer's session, unfiltered",
        "Focus title names 会话筛选",
        &|client| {
            let screen = shown(client)?;
            Ok(format!(
                "developer={} filtered={}",
                screen.contains("聚焦 developer"),
                screen.contains("会话筛选")
            ))
        },
        &|value| value == "developer=true filtered=true",
        &[],
    )?;
    walk.row("workspace")?;
    // Split has an effect only at 160 columns or more: widen the same terminal for this record.
    walk.client.pty.resize(S3A_ROWS, WIDE)?;
    walk.cols = WIDE;
    walk.client.fence()?;
    let top_layout = |client: &Client| -> R<String> {
        let screen = screen_at(client, WIDE)?;
        let top = screen.lines().next().unwrap_or("").to_owned();
        Ok(top
            .split_once("布局 ")
            .map(|(_, rest)| rest.split_whitespace().next().unwrap_or("").to_owned())
            .unwrap_or_default())
    };
    walk.act(
        "split",
        Via::Palette,
        "Workspace, unsplit, 160 columns",
        "top bar layout word",
        &top_layout,
        &|value| value == "三列",
        &[],
    )?;
    walk.row("workspace")?;
    walk.client.pty.resize(S3A_ROWS, S3A_COLS)?;
    walk.cols = S3A_COLS;
    walk.client.fence()?;
    walk.act(
        "status",
        Via::Palette,
        "Workspace, status page closed",
        "status page shown",
        &has("spec revision"),
        &is_true,
        &[],
    )?;
    walk.client.escaped()?;
    walk.act(
        "team.summary",
        Via::Palette,
        "Workspace, team summary expanded (32 rows)",
        "team summary collapsed",
        &has("已收起"),
        &is_true,
        &[],
    )?;
    walk.act(
        "baseline.detail",
        Via::Palette,
        "Workspace, no baseline page",
        "baseline page title",
        &has("基线详情 - Up/Down 滚动"),
        &is_true,
        &[],
    )?;
    walk.client.escaped()?;
    for (id, title) in [
        ("drawer.task", "Task 清单 - Up/Down 滚动"),
        ("drawer.issue", "Issue 清单 - Up/Down 滚动"),
        ("drawer.evidence", "Evidence 清单 - Up/Down 滚动"),
    ] {
        walk.act(
            id,
            Via::Palette,
            "Workspace, no drawer (A attached: one read-only GET)",
            "drawer title",
            &move |client| Ok(format!("{}", shown(client)?.contains(title))),
            &is_true,
            &[],
        )?;
        walk.client.escaped()?;
    }
    let before_statusline = std::fs::read_to_string(&config)?;
    walk.act(
        "statusline.cycle",
        Via::Palette,
        "status line standard",
        "status line switched notice",
        &has("状态行已切换：custom"),
        &is_true,
        &[],
    )?;
    let after_statusline = std::fs::read_to_string(&config)?;
    wrong_if!(
        walk.problems,
        after_statusline == before_statusline
            || !after_statusline.contains("# s3b keep this comment"),
        format!(
            "statusline.cycle did not save the ui-only setting with the comment kept:\n{after_statusline}"
        )
    );
    walk.act(
        "keybindings.edit",
        Via::Palette,
        "no key dialog",
        "key dialog shown",
        &has("键位设置"),
        &is_true,
        &[],
    )?;
    walk.client.escaped()?;
    walk.act(
        "mode.cycle",
        Via::Key(b"\x1b[Z", "Shift+Tab"),
        "A attached in BUILD, ui.mode_cycle [BUILD, PLAN]",
        "top bar mode",
        &mode_word,
        &|value| value == "BUILD - 待 PLAN" || value == "PLAN",
        &["SetMode"],
    )?;
    walk.act(
        "history.search",
        Via::Key(b"\x12", "Ctrl+R"),
        "editor with 甲, no search",
        "history search bar",
        &has("反向搜索："),
        &is_true,
        &[],
    )?;
    walk.client.escaped()?;
    walk.act(
        "anchor.next",
        Via::Key(b"\x0e", "Ctrl+N"),
        "editor, anchor not pinned",
        "Workspace anchor line",
        &anchor_line,
        &|value| value.ends_with("/1"),
        &[],
    )?;
    walk.act(
        "focus.next",
        Via::Key(b"\t", "Tab"),
        "editor focus",
        "focus marker",
        &has("> 焦点 list"),
        &is_true,
        &[],
    )?;
    walk.act(
        "list.search",
        Via::Key(b"/", "/"),
        "list focus, no block selected",
        "list search shown",
        &has("列表搜索"),
        &is_true,
        &[],
    )?;
    walk.client.escaped()?;
    walk.act(
        "help",
        Via::Key(b"?", "?"),
        "list focus, no /help exchange",
        "/help exchange",
        &has("你：/help"),
        &is_true,
        &[],
    )?;
    walk.act(
        "resume",
        Via::Palette,
        "A attached, B INCOMPLETE, no selector",
        "run selector shown",
        &has(PICKER),
        &is_true,
        &[],
    )?;
    walk.client.escaped()?;
    walk.act(
        "keybindings.reset",
        Via::Palette,
        "list.copy bound to c in the project file",
        "list.copy override in the project file",
        &|_| {
            Ok(format!(
                "{}",
                std::fs::read_to_string(&config)?.contains("list.copy")
            ))
        },
        &is_false,
        &[],
    )?;
    let reset = std::fs::read_to_string(&config)?;
    wrong_if!(
        walk.problems,
        !reset.contains("# s3b keep this comment") || !reset.contains("mode_cycle"),
        format!("keybindings.reset changed more than the key overrides:\n{reset}")
    );
    walk.finish(Part::Views)?;
    Ok(case.done()?)
}

/// A folded retry can clear its failure before resolution completes, and
/// an export can exist before the UI receives the copy receipt. Neither
/// intermediate frame may become the next action's baseline.
fn wait_block_job(client: &mut Client, id: &str, start: u64) -> R {
    let end = Instant::now() + WAIT;
    loop {
        let record = debug_record(client)?;
        let finished = record["block_settled"].as_u64().is_some_and(|n| n > start);
        let ready = match id {
            "list.retry" => matches!(record["block_load"].as_str(), Some("idle" | "loaded")),
            "list.copy" => shown(client)?.contains("copied to file"),
            _ => return Err(format!("unexpected block job {id}").into()),
        };
        if finished && ready {
            return client.fence();
        }
        if Instant::now() >= end {
            return Err(format!("{id}: block job did not settle after {start}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `path` with no permission bits until this value is dropped, which gives it its own mode back, also when the code in
/// between panics or returns early (T08S3B-R-101). A drop cannot fail the test: the caller reads the mode back.
struct NoAccess<'a> {
    path: &'a Path,
    mode: u32,
}

impl<'a> NoAccess<'a> {
    fn to(path: &'a Path) -> R<Self> {
        let closed = Self {
            path,
            mode: mode_of(path)?,
        };
        set_mode(path, 0o000)?;
        Ok(closed)
    }
}

impl Drop for NoAccess<'_> {
    fn drop(&mut self) {
        let _ = set_mode(self.path, self.mode);
    }
}

fn mode_of(path: &Path) -> std::io::Result<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    Ok(std::fs::metadata(path)?.permissions().mode() & 0o7777)
}

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// T08S3B-R-101: the mode comes back when the block that holds the guard panics.
#[test]
fn t08s3b_r101_a_closed_path_gets_its_mode_back_after_a_panic() -> R {
    let file = tempfile::NamedTempFile::new()?;
    set_mode(file.path(), 0o640)?;
    let mut inside = None;
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _closed = NoAccess::to(file.path()).expect("the file is closed");
        inside = mode_of(file.path()).ok();
        std::panic::panic_any("forced inside the block");
    }));
    let payload = panicked.expect_err("the block panics");
    assert_eq!(
        payload.downcast_ref::<&str>(),
        Some(&"forced inside the block")
    );
    assert_eq!(inside, Some(0o000), "the path was not closed in the block");
    assert_eq!(mode_of(file.path())?, 0o640, "the mode did not come back");
    Ok(())
}

/// The block actions (every [`Part::Blocks`] action) on Run A's task block, each from a state in which it has an
/// effect (lead rulings Q2, A1): a failed resolution for `list.retry` (the host's socket is closed to the client
/// while the block opens), a folded block for `list.expand`, an expanded one for `list.fold`, a block search at its
/// first match for `list.next`, and a selected block whose state a renewed connection starts again for
/// `connection.reconnect` (DC-T05S5A-FIX1 rule 2).
pub(crate) fn test_016_01_keyboard_traversal_blocks_no_colour_sgr_and_mouse_off() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "keyboard_traversal_blocks_no_colour_sgr_and_mouse_off",
        "product",
    );
    let fixture = Fixture::start(UI_C, true)?;
    let exports = fixture.world.project().join(".hoh/exports");
    let socket = fixture.world.project().join(".hoh/host.sock");
    let mut walk = Walk::open(&fixture, "s3b-trav-blocks")?;
    walk.key(b"\t")?;
    walk.select("entity:task:")?;
    walk.screen()?;
    let load = |client: &Client| -> R<String> {
        let record = debug_record(client)?;
        Ok(format!(
            "load={} failed_marker={}",
            record["block_load"].as_str().unwrap_or(""),
            shown(client)?.contains("读取失败")
        ))
    };
    // The resolution fails: the client cannot connect while it opens the block.
    let mode = mode_of(&socket)?;
    let closed = NoAccess::to(&socket)?;
    let opened = walk.key(b"\r").and_then(|()| {
        let end = Instant::now() + WAIT;
        while debug_record(&walk.client)?["block_load"] != "failed" {
            if Instant::now() > end {
                return Err("the block's resolution did not fail".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    });
    drop(closed);
    let restored = mode_of(&socket)?;
    if restored != mode {
        return Err(format!("host.sock is left at mode {restored:o}, it had {mode:o}").into());
    }
    opened?;
    walk.key(b" ")?;
    walk.screen()?;
    walk.act(
        "list.retry",
        Via::Palette,
        "the selected task block folded after its resolution failed",
        "load word and 读取失败 marker",
        &load,
        &|value| !value.starts_with("load=failed ") && value.ends_with(" failed_marker=false"),
        &[],
    )?;
    let layers =
        |client: &Client| -> R<String> { Ok(debug_record(client)?["block_layers"].to_string()) };
    walk.act(
        "list.expand",
        Via::Palette,
        "the selected task block folded",
        "block layers",
        &layers,
        &|value| value == "[\"expand\"]",
        &[],
    )?;
    walk.act(
        "list.fold",
        Via::Key(b" ", "Space"),
        "the selected task block expanded",
        "block layers",
        &layers,
        &|value| value == "[]",
        &[],
    )?;
    walk.act(
        "list.fullscreen",
        Via::Key(b"f", "f"),
        "the selected task block folded, not fullscreen",
        "block layers",
        &layers,
        &|value| value.contains("fullscreen"),
        &[],
    )?;
    walk.client.escaped()?;
    let copies = {
        let exports = exports.clone();
        move |client: &Client| -> R<String> {
            let files = match std::fs::read_dir(&exports) {
                Ok(dir) => dir
                    .filter_map(Result::ok)
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".txt"))
                    .count(),
                Err(_) => 0,
            };
            Ok(format!(
                "files={files} settled={}",
                debug_record(client)?["block_settled"]
            ))
        }
    };
    let copied_from = copies(&walk.client)?;
    walk.act(
        "list.copy",
        Via::Key(b"c", "c (ui.keybindings list.copy list c)"),
        "the selected task block, no export yet",
        "export files and settled jobs",
        &copies,
        &|value| value.starts_with("files=1 ") && value != copied_from,
        &[],
    )?;
    // A block search for A's run id, which the expanded task row names at least twice: list.next moves forward from
    // the first match, list.prev back. The search row is drawn in the expansion only.
    walk.key(b"\r")?;
    let expanded = Instant::now() + WAIT;
    while debug_record(&walk.client)?["block_layers"] != json!(["expand"])
        || debug_record(&walk.client)?["block_load"] != "loaded"
    {
        if Instant::now() > expanded {
            return Err("Enter did not expand the task block for its search".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let query = prefix(&fixture.run).to_owned();
    walk.key(b"/")?;
    walk.key(query.as_bytes())?;
    walk.key(b"\r")?;
    let at = |client: &Client| -> R<String> {
        let screen = shown(client)?;
        Ok(screen
            .lines()
            .find_map(|line| {
                let rest = line.split_once("字节 ")?.1;
                rest.split_whitespace().next().map(str::to_owned)
            })
            .unwrap_or_default())
    };
    let first = at(&walk.client)?;
    walk.screen()?;
    walk.act(
        "list.next",
        Via::Key(b"n", "n"),
        "block search at its first match",
        "current match byte offset",
        &at,
        &|value| value.parse::<u64>().ok() > first.parse::<u64>().ok() && !first.is_empty(),
        &[],
    )?;
    let second = at(&walk.client)?;
    walk.act(
        "list.prev",
        Via::Key(b"N", "N"),
        "block search at its second match",
        "current match byte offset",
        &at,
        &|value| value.parse::<u64>().ok() < second.parse::<u64>().ok() && !value.is_empty(),
        &[],
    )?;
    walk.act(
        "connection.reconnect",
        Via::Palette,
        "connection up, a block selected with a search",
        "the block action layers (a renewed connection starts the block state again; its search is gone for good, while \
         the anchor is empty only until the new window brings the block back: FLAKE-115)",
        &|client| Ok(debug_record(client)?["block_layers"].to_string()),
        &|value| !value.contains("search"),
        &[],
    )?;
    walk.finish(Part::Blocks)?;
    Ok(case.done()?)
}

/// At 80x32 the Timeline has no Workspace band. The top bar is row 1, the
/// body rows 2..=28, the fixture's two factual rows 29..=30 (including
/// elapsed), then the editor and hints (app.rs:6463-6471,7087-7090,
/// statusline.rs:38-40). Keep even wrapped body rows, never a status row.
fn timeline_observable(screen: &str) -> String {
    screen
        .lines()
        .skip(1)
        .take(27)
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
struct TimelineLoad {
    pending: bool,
    settled: u64,
}

impl TimelineLoad {
    fn ready(self, minimum: u64) -> bool {
        !self.pending && self.settled >= minimum
    }

    fn read(client: &Client) -> R<Self> {
        Ok(serde_json::from_value(
            debug_record(client)?["timeline"].take(),
        )?)
    }
}

/// The debug record follows the draw. A discovery read may queue the
/// filtered read in the very same frame, even as the counter advances.
fn wait_timeline(
    key: &str,
    minimum: u64,
    mut sample: impl FnMut() -> R<(TimelineLoad, String, TimelineLoad)>,
) -> R<(u64, String)> {
    let end = Instant::now() + WAIT;
    loop {
        let (load, screen, next) = sample()?;
        if load.ready(minimum) && load == next {
            return Ok((load.settled, screen));
        }
        if Instant::now() >= end {
            return Err(format!(
                "Timeline {key}: timed out waiting for no pending reads and settled >= {minimum}, got {load:?} -> {next:?}"
            ).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn timeline_frame(client: &mut Client, key: &str, minimum: u64) -> R<(u64, String)> {
    let (count, screen) = wait_timeline(key, minimum, || {
        let load = TimelineLoad::read(client)?;
        // SIGWINCH interrupts the input wait before the loop dispatches
        // queued reads (tui.rs:1911,1963-1995). Fence only an idle frame.
        if load.ready(minimum) {
            client.fence()?;
        }
        Ok((load, shown(client)?, TimelineLoad::read(client)?))
    })?;
    // Paging can move the prefix within the body (app.rs:946-964).
    let body = timeline_observable(&screen);
    if body.lines().any(|line| {
        line == "读取中" || line.starts_with("Timeline:") || line.starts_with("Timeline 详情:")
    }) || !body.lines().any(|line| line.starts_with("Timeline "))
        || timeline_page(&body).is_err()
    {
        return Err(format!("Timeline {key}: no loaded Timeline body:\n{body}").into());
    }
    Ok((count, screen))
}

#[test]
fn test_016_01_timeline_pending_or_old_frame_cannot_settle_a_key() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "timeline-rule",
        "timeline_pending_or_old_frame_cannot_settle_a_key",
        "fixture",
    );
    let old = TimelineLoad {
        pending: false,
        settled: 3,
    };
    let discovering = TimelineLoad {
        pending: true,
        settled: 4,
    };
    let done = TimelineLoad {
        pending: false,
        settled: 5,
    };
    let mut frames = [
        (old, "Timeline Project - #59", old),
        (discovering, "Timeline Iteration - #59", discovering),
        (discovering, "Timeline Iteration - #59", done),
        (
            done,
            "Timeline Iteration - #59\nIteration A/iteration/1",
            done,
        ),
    ]
    .into_iter();
    evidence::input(format!("the frames in order: {:?}", frames.as_slice()));
    let (count, frame) = wait_timeline("i", 4, || {
        let (load, screen, next) = frames.next().ok_or("missed the completed read")?;
        Ok((load, screen.to_owned(), next))
    })?;
    assert_eq!(count, 5, "the wait accepted an old or pending frame");
    assert!(frame.contains("Iteration A/iteration/1"));
    Ok(case.done()?)
}

#[test]
fn test_016_01_timeline_clock_tick_is_not_a_key_effect() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "timeline-rule",
        "timeline_clock_tick_is_not_a_key_effect",
        "fixture",
    );
    let mut frame = [""; S3A_ROWS as usize];
    frame[0] = "布局 单区 | HoH";
    frame[1] = "Timeline Project - #59";
    frame[2] = "p Project - i Iteration - a Agent";
    frame[3] = "锚 event:project:1:0/0";
    frame[27] = "  #59 decision.applied decision.applied";
    frame[28] = " BUILD | implement | 0/1 accepted";
    frame[29] = " blocked=0 open=0 reopened=0 | H66 | elapsed 3s";
    frame[30] = "> 甲";
    frame[31] = " BUILD | 事件 40 - #66";
    evidence::input(format!(
        "a frame of the Timeline, only row 30 of it told apart: {frame:?}"
    ));
    let before = timeline_observable(&frame.join("\n"));
    frame[29] = " blocked=0 open=0 reopened=0 | H66 | elapsed 4s";
    assert_eq!(
        before,
        timeline_observable(&frame.join("\n")),
        "a clock tick alone counted as a Timeline key effect"
    );
    frame[3] = "锚 event:project:59:0/0";
    assert_ne!(before, timeline_observable(&frame.join("\n")));
    Ok(case.done()?)
}

/// Input, name, required visible effect. The fixture has one iteration,
/// a short detail and no new events for Retry. No event of either Run names an
/// Attempt, so both Agent pages are empty and Enter has no block to open there.
/// All other keys must act.
const TIMELINE_KEYS: &[(&[u8], &str, bool)] = &[
    (b"\x1b[F", "End", true),
    (UP, "Up", true),
    (DOWN, "Down", true),
    (b"l", "l", true),
    (b"h", "h", true),
    (b"\r", "Enter", true),
    (b"\x1b[6~", "PageDown (detail)", false),
    (b"\x1b[5~", "PageUp (detail)", false),
    (b"\x1b", "Esc (detail)", true),
    (b"\x1b[H", "Home", true),
    (b"i", "i", true),
    (b"]", "]", false),
    (b"[", "[", false),
    (b"a", "a", true),
    (b"\r", "Enter (empty)", false),
    (b"r", "r", true),
    (b"p", "p", true),
    (b"R", "R", false),
    (b"\x1b[5~", "PageUp", true),
    (b"\x1b[6~", "PageDown", true),
];

/// Anchor ids are `event:<project>:<seq>:0` followed by `/<grapheme offset>`.
/// A load selects the newest event inside the window. Home can move the anchor
/// to #1 above that tail; End brings it back.
fn timeline_anchor(body: &str) -> R<(&str, u64, u64)> {
    let (id, offset) = body
        .lines()
        .find_map(|line| line.strip_prefix("锚 event:"))
        .and_then(|line| line.rsplit_once('/'))
        .ok_or("missing Timeline event anchor")?;
    let (_, seq) = id
        .strip_suffix(":0")
        .and_then(|id| id.rsplit_once(':'))
        .ok_or("invalid Timeline event id")?;
    Ok((id, seq.parse()?, offset.parse()?))
}

/// The anchor of a page that lists events; `None` for a loaded page with none: it says so and has no
/// anchor line and no event row (T08ANC-R-105). A page that shows neither or both is an error.
fn timeline_page(body: &str) -> R<Option<(&str, u64, u64)>> {
    if !body.lines().any(|line| line == "无匹配") {
        return timeline_anchor(body).map(Some);
    }
    if body.lines().any(|line| line.starts_with("锚 ")) || !visible_events(body).is_empty() {
        return Err("an empty Timeline page shows an anchor or an event".into());
    }
    Ok(None)
}

/// Whether the page before and after a key is one of the fixture's two empty Agent pages.
fn empty_pages(name: &str) -> (bool, bool) {
    match name {
        "a" => (false, true),
        "Enter (empty)" | "r" => (true, true),
        "p" => (true, false),
        _ => (false, false),
    }
}

/// Wrapped continuation rows do not start with the list's marker and event number.
fn visible_events(body: &str) -> Vec<u64> {
    body.lines()
        .filter_map(|line| {
            let number = line
                .strip_prefix("  #")
                .or_else(|| line.strip_prefix("> #"))?;
            number.split_whitespace().next()?.parse().ok()
        })
        .collect()
}

const LIST_HINT: &str = "p Project - i Iteration";
const DETAIL_HINT: &str = "详情 - Esc 返回列表";

/// Only the six keys with no new content in this fixture may return Ok(false).
/// A refresh/reselection must still have completed its read (timeline_frame).
fn timeline_effect(
    name: &str,
    changes: bool,
    before: &str,
    after: &str,
    run_a: &str,
    run_b: &str,
) -> R<bool> {
    let (old, new) = (timeline_page(before)?, timeline_page(after)?);
    if (old.is_none(), new.is_none()) != empty_pages(name) {
        return Err(format!(
            "timeline key {name}: an empty page where events are due, or events on an empty page"
        )
        .into());
    }
    if !changes {
        if before != after {
            return Err(
                format!("timeline key {name}: the settled body changed unexpectedly").into(),
            );
        }
        return Ok(false);
    }
    if before == after {
        return Err(format!("timeline key {name}: the screen did not change").into());
    }
    // Only a, r and p start or end on an empty page; they do not compare anchors.
    let (old_id, old_seq, old_offset) = old.unwrap_or_default();
    let (id, seq, offset) = new.unwrap_or_default();
    let old = visible_events(before);
    let new = visible_events(after);
    // Home leaves event #1 on screen, and that row is above the header in the
    // document, so the header is no longer body line 0. The level is still the
    // header line.
    let header = |body: &str, level: &str| {
        let prefix = format!("Timeline {level} - #");
        body.lines().any(|line| line.starts_with(&prefix))
    };
    let run = |body: &str, id: &str| {
        body.lines()
            .any(|line| line.strip_prefix("Run ") == Some(id))
    };
    let marker = format!("> #{seq} ");
    let selected = after.lines().any(|line| line.starts_with(&marker));
    let wanted = match name {
        // The header gives the last applied event. The fresh project's first is #1.
        "End" => {
            old_seq != seq
                && selected
                && new.last() == Some(&seq)
                && after.lines().next() == Some(format!("Timeline Project - #{seq}").as_str())
        }
        "Home" => old_seq != 1 && seq == 1 && offset == 0,
        // Project events can have gaps. Compare neighbours in the actual list.
        "Up" => selected && old.windows(2).any(|pair| pair == [seq, old_seq]),
        "Down" => selected && old.windows(2).any(|pair| pair == [old_seq, seq]),
        "l" => old_id == id && old_offset.checked_add(1) == Some(offset),
        "h" => old_id == id && offset.checked_add(1) == Some(old_offset),
        "Enter" => {
            before.contains(LIST_HINT)
                && after.contains(DETAIL_HINT)
                && old_id == id
                && after.contains(&format!("详情 #{seq} "))
        }
        "Esc (detail)" => {
            before.contains(DETAIL_HINT)
                && after.contains(LIST_HINT)
                && old_id == id
                && old_offset == offset
                && selected
        }
        "i" => {
            header(before, "Project")
                && header(after, "Iteration")
                && run(after, run_a)
                && after.contains(&format!("Iteration {run_a}/iteration/1"))
        }
        "a" => header(before, "Iteration") && header(after, "Agent") && run(after, run_a),
        "r" => {
            header(before, "Agent")
                && header(after, "Agent")
                && run(before, run_a)
                && run(after, run_b)
        }
        "p" => header(before, "Agent") && header(after, "Project") && !new.is_empty(),
        "PageUp" => {
            !old.is_empty()
                && !new.is_empty()
                && new.first() < old.first()
                && new.last() < old.last()
        }
        "PageDown" => {
            !old.is_empty()
                && !new.is_empty()
                && new.first() > old.first()
                && new.last() > old.last()
        }
        _ => return Err(format!("no predicate for timeline key {name}").into()),
    };
    if !wanted {
        return Err(format!("timeline key {name}: missing the wanted effect").into());
    }
    Ok(true)
}

#[test]
fn test_016_01_timeline_no_effect_keys_reject_a_changed_body() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "timeline-rule",
        "timeline_no_effect_keys_reject_a_changed_body",
        "fixture",
    );
    for key in ["]", "[", "PageDown (detail)", "PageUp (detail)", "R"] {
        let before = "Timeline Project - #59\n锚 event:project:1:0/0";
        let after = "Timeline Project - #59\n锚 event:project:2:0/0";
        evidence::input(format!("{key}: {before:?}, then {after:?}"));
        assert!(
            matches!(
                timeline_effect(key, false, before, before, "A", "B"),
                Ok(false)
            ),
            "{key}"
        );
        assert!(
            timeline_effect(key, false, before, after, "A", "B").is_err(),
            "{key} accepted a changed body"
        );
    }
    Ok(case.done()?)
}

/// An empty page passes only for the keys that reach one, and only without an anchor or an event (PK5A-R-101).
#[test]
fn test_016_01_timeline_empty_page_is_only_for_the_agent_keys() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "timeline-rule",
        "timeline_empty_page_is_only_for_the_agent_keys",
        "fixture",
    );
    let listed = "Timeline Project - #59\n锚 event:project:59:0/0\n> #59 note";
    let empty = "Timeline Agent - #0\nRun A\nAgent 无\n无匹配";
    evidence::input(format!("a page {listed:?}, an empty one {empty:?}"));
    assert!(timeline_page(listed).is_ok_and(|page| page.is_some()));
    assert!(timeline_page(empty).is_ok_and(|page| page.is_none()));
    for bad in [
        "Timeline Agent - #0\nRun A\nAgent 无",
        "Timeline Agent - #0\n锚 event:project:59:0/0\n无匹配",
        "Timeline Agent - #0\n无匹配\n  #59 note",
    ] {
        assert!(timeline_page(bad).is_err(), "{bad}");
    }
    for key in ["]", "[", "R"] {
        assert!(
            timeline_effect(key, false, empty, empty, "A", "B").is_err(),
            "{key}"
        );
    }
    for key in ["i", "PageUp", "End"] {
        assert!(
            timeline_effect(key, true, listed, empty, "A", "B").is_err(),
            "{key}"
        );
    }
    let still = |body| timeline_effect("Enter (empty)", false, body, body, "A", "B");
    assert!(matches!(still(empty), Ok(false)));
    assert!(still(listed).is_err());
    Ok(case.done()?)
}

/// The Timeline entry and its fixed keys (Q3). All comparisons are between
/// settled bodies. End makes the selection visible for its neighbours and
/// detail, Home takes it back to #1, and PageUp leaves room for PageDown.
pub(crate) fn test_016_01_keyboard_traversal_timeline_keys_no_colour_sgr_and_mouse_off() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "keyboard_traversal_timeline_keys_no_colour_sgr_and_mouse_off",
        "product",
    );
    let fixture = Fixture::s3a()?;
    let mut walk = Walk::open(&fixture, "s3b-trav-timeline")?;
    walk.act(
        "timeline",
        Via::Palette,
        "Workspace",
        "Timeline chrome",
        &has("p Project - i Iteration - a Agent"),
        &is_true,
        &[],
    )?;
    let mut minimum = 1;
    // A load selects the newest event. Home puts the anchor on #1 so End's
    // record still starts there. Not a traversal record.
    walk.key(b"\x1b[H")?;
    let _ = timeline_frame(&mut walk.client, "Home (setup)", minimum)?;
    for &(bytes, name, changes) in TIMELINE_KEYS {
        // Refresh/reselection completes a read even when the settled body stays the same.
        let entry = walk.entry(&format!("key-{name}"))?;
        let reads = matches!(name, "Enter" | "i" | "]" | "[" | "a" | "r" | "p" | "R");
        let (count, screen) = timeline_frame(&mut walk.client, name, minimum)?;
        let before = timeline_observable(&screen);
        let posts = walk.client.posts()?.len();
        let rows = fixture.command_rows()?.len();
        if bytes == b"\x1b" {
            walk.client.escaped()?;
        } else {
            walk.key(bytes)?;
        }
        minimum = count + u64::from(reads);
        let (settled, screen) = timeline_frame(&mut walk.client, name, minimum)?;
        let after = timeline_observable(&screen);
        let effect = timeline_effect(name, changes, &before, &after, &fixture.run, &fixture.run_b)
            .map_err(|error| error.to_string());
        evidence::compared(
            "the key's effect on the settled body",
            &effect,
            &Ok::<_, ()>(changes),
            effect == Ok(changes),
        );
        let effect = effect.unwrap_or_else(|error| {
            walk.problems
                .push(format!("{error}:\n{before}\n->\n{after}"));
            false
        });
        evidence::input(format!(
            "state: the Timeline's body before the key:\n{before}"
        ));
        let record = json!({
            "id": format!("timeline key {name}"), "via": format!("key {name}"),
            "state": "Timeline view", "observable": "settled Timeline body (rows 2-28)",
            "before": before, "after": after, "effect": effect,
            "settled_before": count, "settled_after": settled,
            "posts": walk.client.posts()?[posts..].to_vec(),
            "commands": fixture.command_rows()?[rows..].to_vec(),
        });
        claim_eq!(
            walk.problems,
            record["posts"],
            json!([]),
            format!("timeline key {name} posted")
        );
        claim_eq!(
            walk.problems,
            record["commands"],
            json!([]),
            format!("timeline key {name} sent a command")
        );
        wrong_if!(
            walk.problems,
            !after.contains(LIST_HINT) && !after.contains(DETAIL_HINT),
            format!("timeline key {name} left the Timeline:\n{after}")
        );
        wrong_if!(
            walk.problems,
            walk.client.posts()?.len() != posts || fixture.command_rows()?.len() != rows,
            format!("timeline key {name} sent a command")
        );
        walk.close_entry(entry, record)?;
    }
    // Q3: the fixed range keys in this same Project. Escape must leave
    // every cell alone. Exclude the newest row, then bring it back.
    let entry = walk.entry("key-g")?;
    evidence::input("range: after_seq 0, before_seq and watermark the newest seq");
    let (count, screen) = timeline_frame(&mut walk.client, "g (before)", minimum)?;
    let before = timeline_observable(&screen);
    let newest = timeline_header(&before).ok_or("Project header")?;
    let posts = walk.client.posts()?.len();
    let commands = fixture.command_rows()?.len();
    walk.key(b"g")?;
    let dialog = walk.screen()?;
    assert!(dialog.contains("大于 seq"), "g: {dialog}");
    assert!(dialog.contains("小于 seq"), "g: {dialog}");
    assert!(dialog.contains("截至水位"), "g: {dialog}");
    walk.client.escaped()?;
    let (_, cancelled) = timeline_frame(&mut walk.client, "Esc (range)", count)?;
    assert_eq!(timeline_observable(&cancelled), before);
    walk.key(b"g")?;
    walk.key(format!("0\t{newest}\t{newest}\r").as_bytes())?;
    let (count, limited) = timeline_frame(&mut walk.client, "g", count + 1)?;
    let after = timeline_observable(&limited);
    assert!(
        after.contains(&format!("范围 >0 <{newest} H={newest}  G 清除")),
        "{after}"
    );
    assert!(visible_events(&before).contains(&newest));
    assert!(!visible_events(&after).contains(&newest));
    assert!(!visible_events(&after).is_empty());
    let posted = walk.client.posts()?[posts..].to_vec();
    let sent = fixture.command_rows()?[commands..].to_vec();
    assert!(posted.is_empty(), "g posted: {posted:?}");
    assert!(sent.is_empty(), "g sent a command: {sent:?}");
    let record = json!({
        "id":"timeline key g", "via":"key g, Esc, g, fields, Enter",
        "state":"Timeline view", "observable":"range and Project rows",
        "before":before, "dialog":dialog, "after":after, "effect":true,
        "posts":posted, "commands":sent
    });
    walk.close_entry(entry, record)?;
    let entry = walk.entry("key-G")?;
    evidence::input("the range set by g");
    walk.key(b"G")?;
    let (_, restored) = timeline_frame(&mut walk.client, "G", count + 1)?;
    let whole = timeline_observable(&restored);
    assert_eq!(visible_events(&whole), visible_events(&before));
    assert!(!whole.contains("范围 >"));
    let posted = walk.client.posts()?[posts..].to_vec();
    let sent = fixture.command_rows()?[commands..].to_vec();
    assert!(posted.is_empty(), "G posted: {posted:?}");
    assert!(sent.is_empty(), "G sent a command: {sent:?}");
    let record = json!({
        "id":"timeline key G", "via":"key G", "state":"Timeline view",
        "observable":"range and Project rows", "before":after, "after":whole, "effect":true,
        "posts":posted, "commands":sent
    });
    walk.close_entry(entry, record)?;
    walk.client.send(b"\x03")?;
    let menu = walk.screen()?;
    wrong_if!(
        walk.problems,
        !menu.contains("脱离"),
        format!("timeline Ctrl+C did not open the menu:\n{menu}")
    );
    walk.client.escaped()?;
    walk.client.escaped()?;
    let left = walk.screen()?;
    wrong_if!(
        walk.problems,
        left.contains("p Project - i Iteration"),
        format!("Esc did not leave the Timeline:\n{left}")
    );
    claim_eq!(
        walk.problems,
        walk.client.draft()?,
        "甲",
        "the Timeline changed the draft".to_owned()
    );
    walk.finish(Part::Timeline)?;
    Ok(case.done()?)
}

/// S3BF1-D-001, the audit's long project: the Timeline follow view shows the tail, and
/// exactly one `>` row is on screen, on the newest loaded event. A load that selects
/// event #1 while the window shows the tail leaves no `>` row.
pub(crate) fn s3bf1_d001_timeline_tail_shows_the_newest_event_selected() -> R {
    let fixture = Fixture::s3a()?;
    let mut client = open_attached(&fixture, "s3bf1-d001")?;
    let result = (|| -> R {
        client.send("甲".as_bytes())?;
        client.escaped()?;
        let (row, label) = registry_row("timeline")?;
        let start = TimelineLoad::read(&client)?.settled;
        palette_run(&mut client, S3A_COLS, row, label)?;
        let (_settled, screen) = timeline_frame(&mut client, "s3bf1-d001", start + 1)?;
        let body = timeline_observable(&screen);
        let shown = visible_events(&body);
        let marked: Vec<u64> = body
            .lines()
            .filter_map(|line| {
                let number = line.trim_end().strip_prefix("> #")?;
                number.split_whitespace().next()?.parse().ok()
            })
            .collect();
        let header = body.lines().find_map(|line| {
            let rest = line.trim_end().rsplit_once('#')?.1;
            rest.split_whitespace().next()?.parse::<u64>().ok()
        });
        let (_id, anchor_seq, _offset) = timeline_anchor(&body)?;
        let tail = shown.first().is_some_and(|seq| *seq > 1);
        let newest = shown.last().copied();
        if !tail
            || marked.len() != 1
            || marked.first().copied() != newest
            || marked.first().copied() != header
            || marked.first().copied() != Some(anchor_seq)
        {
            return Err(format!(
                "S3BF1-D-001: visible {shown:?}, '>' rows {marked:?}; want the tail (first event > 1) and exactly one '>' on the newest loaded event (header {header:?}, last visible {newest:?}, anchor {anchor_seq})\n{body}"
            )
            .into());
        }
        Ok(())
    })();
    let closed = client.close();
    let stream = stream_ok(&client);
    result.and(closed).and(stream)
}

/// The last applied event of the Timeline's header line, on the list and inside a detail.
fn timeline_header(body: &str) -> Option<u64> {
    body.lines().find_map(|line| {
        let rest = line.strip_prefix("Timeline Project - #")?;
        rest.split_whitespace().next()?.parse().ok()
    })
}

/// The `>` rows of the list: the event each one starts, `None` for a row that starts no event.
fn marked_rows(body: &str) -> Vec<Option<u64>> {
    body.lines()
        .filter_map(|line| line.strip_prefix('>'))
        .map(|rest| {
            let number = rest.strip_prefix(" #")?;
            number.split_whitespace().next()?.parse().ok()
        })
        .collect()
}

/// DC-T08ANC-2 in a real terminal (T08ANC-R-200, R-201). Enter opens the detail of the event the load
/// selected; a live event arrives and it stays open; Esc returns to that event. PageUp then selects the
/// page's newest event, and that event keeps the one `>` at 40x8 and back at 80x32.
pub(crate) fn t08anc_r200_r201_a_detail_outlives_live_events_and_a_page_outlives_a_resize() -> R {
    const SMALL: (u16, u16) = (8, 40);
    let fixture = Fixture::s3a()?;
    let mut client = open_attached(&fixture, "t08anc-r200")?;
    let result = (|| -> R {
        let (row, label) = registry_row("timeline")?;
        let start = TimelineLoad::read(&client)?.settled;
        palette_run(&mut client, S3A_COLS, row, label)?;
        let (settled, screen) = timeline_frame(&mut client, "open", start + 1)?;
        let body = timeline_observable(&screen);
        let (_, newest, _) = timeline_anchor(&body)?;
        if marked_rows(&body) != [Some(newest)] || timeline_header(&body) != Some(newest) {
            return Err(format!("setup: the load selects its newest event:\n{body}").into());
        }
        client.send(b"\r")?;
        let (settled, screen) = timeline_frame(&mut client, "Enter", settled + 1)?;
        let title = format!("详情 #{newest} ");
        if !screen.contains(&title) || !screen.contains(DETAIL_HINT) {
            return Err(format!("setup: Enter opens the detail of #{newest}:\n{screen}").into());
        }
        // A third Run's run.created is an event of the Project level; an input's is not.
        fixture.start_run("t08anc-live", "t08anc live event")?;
        let live = pty::screen_until(&client.pty, S3A_ROWS, S3A_COLS, WAIT, |screen| {
            timeline_header(&timeline_observable(screen)).is_some_and(|seq| seq > newest)
        })?;
        if !live.contains(&title) || !live.contains(DETAIL_HINT) {
            return Err(format!(
                "T08ANC-R-200: a live event closed the detail of #{newest} before Esc:\n{live}"
            )
            .into());
        }
        client.escaped()?;
        let (_, screen) = timeline_frame(&mut client, "Esc (detail)", settled + 1)?;
        let body = timeline_observable(&screen);
        if marked_rows(&body) != [Some(newest)] || !body.contains(LIST_HINT) {
            return Err(format!("Esc did not return to #{newest}:\n{body}").into());
        }
        // `send` ends on a frame drawn after the key. A page may leave the header line, which `timeline_frame` wants.
        client.send(b"\x1b[5~")?;
        let body = timeline_observable(&shown(&client)?);
        let [Some(paged)] = marked_rows(&body)[..] else {
            return Err(format!("PageUp: not one '>' event row:\n{body}").into());
        };
        if paged >= newest {
            return Err(format!("PageUp stayed on #{paged}:\n{body}").into());
        }
        let (rows, cols) = SMALL;
        client.pty.resize(rows, cols)?;
        client.fence()?;
        let screen = pty::snapshot(&client.pty.output(), rows, cols)?;
        // The compact frame: one top row, the body, the editor row and the status row.
        let body = screen
            .lines()
            .skip(1)
            .take(usize::from(rows) - 3)
            .collect::<Vec<_>>()
            .join("\n");
        if marked_rows(&body) != [Some(paged)] {
            return Err(format!(
                "T08ANC-R-201: PageUp selected #{paged}; at {cols}x{rows} the '>' rows are {:?}:\n{screen}",
                marked_rows(&body)
            )
            .into());
        }
        client.pty.resize(S3A_ROWS, S3A_COLS)?;
        client.fence()?;
        let body = timeline_observable(&shown(&client)?);
        if marked_rows(&body) != [Some(paged)] {
            return Err(format!("the resize back left #{paged}:\n{body}").into());
        }
        Ok(())
    })();
    let closed = client.close();
    let stream = stream_ok(&client);
    result.and(closed).and(stream)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The `.hoh/exports/*.txt` files, sorted.
fn export_files(exports: &Path) -> R<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = match std::fs::read_dir(exports) {
        Ok(dir) => dir
            .map(|entry| entry.map(|e| e.path()))
            .collect::<Result<_, _>>()?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    files.retain(|path| path.extension().is_some_and(|ext| ext == "txt"));
    files.sort();
    Ok(files)
}

/// Every name directly in `dir`.
fn names_in(dir: &Path) -> R<std::collections::BTreeSet<String>> {
    std::fs::read_dir(dir)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect()
}

fn settled(client: &Client) -> R<u64> {
    debug_record(client)?["block_settled"]
        .as_u64()
        .ok_or_else(|| "the debug record has no block_settled".into())
}

/// Press `key` on the selected block and wait (at most WAIT) for its copy's result row; the settled count after. A copy
/// first clears the block's result rows and may resolve the block before it writes (one settled job each), so only
/// the result row says the copy itself finished.
fn copy_with(client: &mut Client, key: &[u8]) -> R<u64> {
    let before = settled(client)?;
    client.send(key)?;
    let end = Instant::now() + WAIT;
    loop {
        let now = settled(client)?;
        if now > before && shown(client)?.contains("copied to file") {
            client.fence()?;
            return settled(client);
        }
        if Instant::now() > end {
            return Err(format!(
                "no copy finished after {:?} (settled {before})",
                String::from_utf8_lossy(key)
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// TEST-016-01's copy, conflict and restore (lead ruling Q1, on top of T05 S5a's `list.copy`; plan section 3.4):
/// with `list.copy = c` from the project file, `c` writes the selected task block's public row text to
/// `.hoh/exports/<sha256>.txt`; binding another list action to `c` in the key dialog is refused as a whole (both
/// actions, the scope and the key named; the file byte-identical; nothing posted; Run A and B unchanged) and `c` still
/// copies; restoring the defaults removes only the override (comment, mode_cycle, team and the Prompt file kept, no
/// ConfigureTeam), after which `c` is unbound and `y` copies. Last, the host stops: the status line says so with its
/// status word and ASCII mark (AC-016-01, T08AU-M-001).
pub(crate) fn test_016_01_copy_conflict_refused_then_restore_defaults_y_copies() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "copy_conflict_refused_then_restore_defaults_y_copies",
        "product",
    );
    let mut fixture = Fixture::start(UI_C, true)?;
    let project = fixture.world.project();
    // Opened before the client, so dropped after it: see where it is locked.
    let start_lock = std::fs::File::open(&project)?;
    let config = project.join(hoh_core::config::FILE);
    let exports = project.join(".hoh/exports");
    let original = std::fs::read_to_string(&config)?;
    let override_line =
        "keybindings = [{ action = \"list.copy\", scope = \"list\", key = \"c\" }]\n";
    if !original.contains(override_line) {
        return Err(format!("the fixture file has no list.copy override:\n{original}").into());
    }
    let prompt_path = project.join(".hoh/prompts/developer.md");
    std::fs::create_dir_all(prompt_path.parent().ok_or("prompt parent")?)?;
    let prompt = "# s3b developer Prompt\nKeep this byte for byte.\n";
    std::fs::write(&prompt_path, prompt)?;
    let team_sql = "SELECT count(*) FROM commands WHERE kind='ConfigureTeam'";
    let team_count = fixture.world.query(team_sql)?;
    let revision_sql = "SELECT max(revision) FROM team_revisions";
    let revision = fixture.world.query(revision_sql)?;
    let runs_sql = format!(
        "SELECT run_id || ' ' || state || ' ' || revision FROM runs WHERE run_id IN ({}, {}) ORDER BY run_id",
        quote(&fixture.run),
        quote(&fixture.run_b)
    );
    let runs = fixture.world.rows(&runs_sql)?;
    let commands = fixture.command_rows()?;
    let mut problems = Vec::new();
    let mut client = open_attached(&fixture, "s3b-copy")?;
    client.send("甲".as_bytes())?;
    client.escaped()?;
    client.send(b"\t")?;
    let block = select_block(&mut client, "entity:task:")?;
    let task = block
        .strip_prefix("entity:task:")
        .ok_or("the task block's id")?
        .to_owned();

    // c copies: the file is the task row's public text, named by its sha256.
    copy_with(&mut client, b"c")?;
    let files = export_files(&exports)?;
    let tasks = format!("/v1/runs/{}/tasks?limit=100", fixture.run);
    let (status, page) = fixture.ask("GET", &tasks, None)?;
    let row = page["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["task_id"] == task.as_str()))
        .cloned()
        .ok_or_else(|| format!("tasks route {status}: no row {task}: {page}"))?;
    match files.as_slice() {
        [file] => {
            let bytes = std::fs::read(file)?;
            let copied: Value = serde_json::from_slice(&bytes)?;
            claim_eq!(
                problems,
                copied,
                row,
                format!("the copy is not the task row:\n{copied}\n{row}")
            );
            let name = format!("{}.txt", sha256_hex(&bytes));
            wrong_if!(
                problems,
                file.file_name().and_then(|n| n.to_str()) != Some(name.as_str()),
                format!("the copy's name is not its sha256: {}", file.display())
            );
        }
        other => problems.push(format!("c made {} export files: {other:?}", other.len())),
    }

    // A conflicting save: list.fold on c beside list.copy on c, both in the list scope.
    // The refused save leaves no file of its own in .hoh/ (T08S3B-R-100). No name is excepted: the host made its files
    // (the database's, its lock, its socket) before the client opened, and the copy above made exports/.
    let hoh_dir = project.join(".hoh");
    let names = names_in(&hoh_dir)?;
    let (row_edit, label_edit) = registry_row("keybindings.edit")?;
    palette_run(&mut client, S3A_COLS, row_edit, label_edit)?;
    client.send(b"list.fold list c")?;
    client.send(b"\r")?;
    let refused = shown(&client)?;
    for needle in ["键位设置", "list.copy", "list.fold", "conflict"] {
        wrong_if!(
            problems,
            !refused.contains(needle),
            format!("the refusal does not show {needle:?}:\n{refused}")
        );
    }
    claim_eq!(
        problems,
        std::fs::read_to_string(&config)?,
        original,
        format!(
            "the refused save changed the file:\n{}",
            std::fs::read_to_string(&config)?
        )
    );
    let names_after = names_in(&hoh_dir)?;
    claim_eq!(
        problems,
        names_after,
        names,
        format!(
            "the refused save changed the names in .hoh/: added {:?}, removed {:?}",
            names_after.difference(&names).collect::<Vec<_>>(),
            names.difference(&names_after).collect::<Vec<_>>()
        )
    );
    wrong_if!(
        problems,
        !client.posts()?.is_empty() || fixture.command_rows()? != commands,
        "the refused save sent a command".to_owned()
    );
    claim_eq!(
        problems,
        fixture.world.rows(&runs_sql)?,
        runs,
        "the refused save changed Run A or B".to_owned()
    );
    client.escaped()?;
    let after_refusal = settled(&client)?;
    match copy_with(&mut client, b"c") {
        Ok(now) => wrong_if!(
            problems,
            now <= after_refusal,
            format!("c after the refusal: settled {after_refusal} -> {now}")
        ),
        Err(error) => problems.push(format!("c no longer copies after the refusal: {error}")),
    }
    claim_eq!(
        problems,
        export_files(&exports)?,
        files,
        "the second copy of the same row is not the same file".to_owned()
    );

    // Restore the defaults: only the override goes.
    let (row_reset, label_reset) = registry_row("keybindings.reset")?;
    palette_run(&mut client, S3A_COLS, row_reset, label_reset)?;
    let restored = std::fs::read_to_string(&config)?;
    let expected = original.replacen(override_line, "", 1);
    claim_eq!(
        problems,
        restored,
        expected,
        format!("restore changed more than the override:\n{restored}\nexpected:\n{expected}")
    );
    claim_eq!(
        problems,
        std::fs::read_to_string(&prompt_path)?,
        prompt,
        "restore changed the Prompt file".to_owned()
    );
    // The elapsed time alone can tick between frames. Compare all other screen text,
    // including the list focus, and the entire draw record (anchor, offset and layers).
    let list = |client: &Client| -> R<(String, Value)> {
        let mut screen = shown(client)?;
        assert!(screen.contains("焦点 list"), "{screen}");
        if let Some((left, right)) = screen.split_once("elapsed ") {
            let clock = right.split_whitespace().next().ok_or("elapsed time")?;
            if clock.ends_with('s')
                && clock
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, 'm' | 's'))
            {
                screen.replace_range(left.len() + 8..left.len() + 8 + clock.len(), "<clock>");
            }
        }
        let record = debug_record(client)?;
        assert_eq!(record["block"], block);
        Ok((screen, record))
    };
    let original_list = list(&client)?;
    let before_c = settled(&client)?;
    client.send(b"c")?;
    client.fence()?;
    client.fence()?;
    assert_eq!(list(&client)?, original_list, "unbound c changed the list");
    let after_c = settled(&client)?;
    claim_eq!(
        problems,
        after_c,
        before_c,
        format!("c still copies after restore: settled {before_c} -> {after_c}")
    );
    match copy_with(&mut client, b"y") {
        Ok(now) => wrong_if!(
            problems,
            now <= after_c,
            format!("y after restore: settled {after_c} -> {now}")
        ),
        Err(error) => problems.push(format!("y does not copy after restore: {error}")),
    }
    claim_eq!(
        problems,
        export_files(&exports)?,
        files,
        "y's copy of the same row is not the same file".to_owned()
    );
    claim_eq!(
        problems,
        client.draft()?,
        "甲",
        format!("the draft is {:?}, expected 甲", client.draft()?)
    );
    wrong_if!(
        problems,
        !client.posts()?.is_empty() || fixture.command_rows()? != commands,
        format!(
            "a command was sent: posts {:?}, rows {:?}",
            client.posts()?,
            fixture.command_rows()?
        )
    );
    wrong_if!(
        problems,
        fixture.world.query(team_sql)? != team_count
            || fixture.world.query(revision_sql)? != revision,
        "a ui-only save made a ConfigureTeam or a team revision".to_owned()
    );
    claim_eq!(
        problems,
        fixture.world.rows(&runs_sql)?,
        runs,
        "Run A or B changed".to_owned()
    );

    // The status line of a client whose stream ended (T08AU-M-001). With the stream up it does not say stale; then the
    // host stops, and the row says `stale [~]`: the link's own word and the ASCII mark of STALE, side by side (ADR-041
    // decision 80: the status bar's own link fact, `stale [~]`). The lock a client starts a host under is this test's
    // from before the stop until the client is gone, so the client starts none.
    let marked = |row: &str| row.contains("stale") || row.contains("[~]");
    pty::screen_until(&client.pty, S3A_ROWS, S3A_COLS, WAIT, |screen| {
        screen
            .lines()
            .last()
            .is_some_and(|row| row.contains("事件 ") && !marked(row))
    })?;
    rustix::fs::flock(
        &start_lock,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )?;
    let host = fixture.host.take().ok_or("host")?;
    if !fixture.runtime.block_on(host.shutdown()) {
        return Err("the host's stop is incomplete".into());
    }
    // The first frame with either part may still be on its way: judge the one after it.
    let stale = pty::screen_until(&client.pty, S3A_ROWS, S3A_COLS, WAIT, |screen| {
        screen.lines().last().is_some_and(marked)
    })
    .and_then(|_| client.fence())
    .and_then(|()| shown(&client));
    match stale {
        Ok(screen) => {
            let row = screen.lines().last().unwrap_or_default();
            wrong_if!(
                problems,
                !row.contains("事件 ") || !row.contains("stale [~]"),
                format!(
                    "the status line does not say `stale [~]` once the host stopped: {row:?}\n{screen}"
                )
            );
        }
        Err(error) => problems.push(format!("the host stopped, no stale status line: {error}")),
    }
    client.close()?;
    if let Err(error) = stream_ok(&client) {
        problems.push(error.to_string());
    }
    if !problems.is_empty() {
        return Err(problems.join("\n").into());
    }
    Ok(case.done()?)
}
