//! TEST-012-01, debug product PTY. The public setup is the seven-role chain.
//! This side of the test also observes private debug counters. No release timing.
use crate::{R, pty, sha256_hex};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const KINDS: [&str; 8] = [
    "message", "task", "tool", "diff", "test", "evidence", "decision", "handoff",
];
const ROWS: u16 = 120;
const COLS: u16 = 240;
const WAIT: Duration = Duration::from_secs(12);

// Like m4measure_tui::example: cargo test does not build examples. Ask
// cargo for the artifact from this workspace, including in clean builds.
pub(crate) fn example() -> R<PathBuf> {
    let out = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "build",
            "--workspace",
            "--locked",
            "--offline",
            "--example",
            "m4_measure",
            "--message-format=json",
        ])
        .args((!cfg!(debug_assertions)).then_some("--release"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .stdin(Stdio::null())
        .output()?;
    assert!(out.status.success(), "cargo build m4_measure failed");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|row| row["reason"] == "compiler-artifact" && row["target"]["name"] == "m4_measure")
        .find_map(|row| row["executable"].as_str().map(PathBuf::from))
        .ok_or_else(|| "missing m4_measure".into())
}

pub(crate) fn product() -> R {
    let root = tempfile::Builder::new().prefix("s5b3-pty-").tempdir()?;
    let mut child = Command::new("python3")
        .args(["-B", "tests/m4t05_s5b/debug_chain.py"])
        .arg(root.path())
        .arg(env!("CARGO_BIN_EXE_hoh"))
        .arg(std::env::current_exe()?)
        .arg(example()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut replies = BufReader::new(child.stdout.take().ok_or("fixture output")?).lines();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R<Vec<String>> {
        let info: Value = serde_json::from_str(&replies.next().ok_or("fixture setup failed")??)?;
        matrix(root.path(), &info)
    }));
    if let Some(mut pipe) = child.stdin.take() {
        let _ = pipe.write_all(if matches!(outcome, Ok(Ok(_))) {
            b"closed\n"
        } else {
            b"aborted\n"
        });
    }
    let status = child.wait()?;
    let delta = replies.next().transpose()?;
    if let Some(value) = &delta {
        println!("R154 {value}")
    }
    let failures = outcome.unwrap_or_else(|p| std::panic::resume_unwind(p))?;
    assert!(status.success(), "fixture failed {status}");
    let delta: Value = serde_json::from_str(&delta.ok_or("no event delta")?)?;
    assert_eq!(delta["blocks"], KINDS.len());
    let fixture: Value = serde_json::from_slice(&std::fs::read(
        "../../tests/bundle/fixtures/t05-event-delta.json",
    )?)?;
    for key in ["order", "kinds", "blocks", "appended"] {
        assert_eq!(delta[key], fixture[key], "event delta {key}");
    }
    let appended = (1..=KINDS.len())
        .map(|n| format!("t05 appended block {n}"))
        .collect::<Vec<_>>();
    assert_eq!(delta["appended"], json!(appended));
    assert!(failures.is_empty(), "{failures:?}");
    Ok(())
}

struct Ui {
    pty: pty::Pty,
    child: pty::Hoh,
    draft: PathBuf,
    attach_events: usize,
    parser: vt100::Parser,
    offset: usize,
    errors: Vec<String>,
}

impl FramePty for Ui {
    fn read(&mut self) -> R<(Value, Vec<String>)> {
        let output = self.pty.output();
        // Never inspect an unfinished redraw. Ratatui terminates list frames
        // with Hide, and editor frames with Show followed by its cursor CUP.
        let bytes = &output[self.offset..];
        if let Some(end) = frame_end(bytes) {
            self.parser.process(&bytes[..end]);
            self.offset += end;
        }
        let rows = self
            .parser
            .screen()
            .rows(0, COLS)
            .map(|s| s.trim_end().to_owned())
            .collect();
        let state = if self.draft.exists() {
            serde_json::from_slice(&std::fs::read(&self.draft)?)?
        } else {
            Value::Null
        };
        Ok((state, rows))
    }

    fn exited(&mut self) -> R<bool> {
        Ok(self.child.0.try_wait()?.is_some())
    }

    fn errors(&mut self) -> &mut Vec<String> {
        &mut self.errors
    }
}

// Share the actual wait and layer checks with scripted draft/screen reads.
trait FramePty {
    fn read(&mut self) -> R<(Value, Vec<String>)>;
    fn exited(&mut self) -> R<bool>;
    fn errors(&mut self) -> &mut Vec<String>;

    fn until(
        &mut self,
        what: &str,
        wanted: impl Fn(&Value, &[String]) -> bool,
    ) -> R<(Value, Vec<String>)> {
        self.until_with_diagnostics(what, wanted, |_, _| String::new())
    }

    fn until_with_diagnostics(
        &mut self,
        what: &str,
        wanted: impl Fn(&Value, &[String]) -> bool,
        diagnose: impl Fn(&Value, &[String]) -> String,
    ) -> R<(Value, Vec<String>)> {
        let deadline = Instant::now() + WAIT;
        loop {
            let (s, rows) = self.read()?;
            if wanted(&s, &rows) {
                return Ok((s, rows));
            }
            if Instant::now() >= deadline || self.exited()? {
                let detail = diagnose(&s, &rows);
                let relevant = rows
                    .iter()
                    .filter(|r| {
                        r.contains("展开 ")
                            || r.contains("搜索 ")
                            || r.contains("锚 ")
                            || r.contains("焦点 ")
                    })
                    .count();
                return Err(format!("missing {what}{detail}, relevant rows {relevant}, layers {}, load {}, selected {}, list {}, editor {}, event range {:?}..{:?}",s["block_layers"],s["block_load"],s["block"]!="",has(&rows,"焦点 list"),has(&rows,"s5b3draft"),rows.iter().find_map(|r|event(r)),rows.iter().rev().find_map(|r|event(r))).into());
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    fn expect_layers(&mut self, what: &str, s: &Value, expected: &[&str]) {
        if s["block_layers"] != json!(expected) {
            let wrong = format!("{what} expected {expected:?} saw {}", s["block_layers"]);
            println!("{wrong}");
            self.errors().push(wrong);
        }
    }
}

fn matrix(root: &Path, info: &Value) -> R<Vec<String>> {
    let path = Path::new(info["project"].as_str().ok_or("project")?);
    let pty = pty::Pty::new(ROWS, COLS)?;
    let baseline = pty.stty()?;
    let draft = root.join("draft");
    let log = root.join("transport");
    let child = pty::spawn_in(
        &pty,
        path,
        &root.join("home"),
        &["attach", info["run"].as_str().ok_or("run")?],
        &[
            ("HOH_DEBUG_TUI_DRAFT", draft.to_str().ok_or("draft")?),
            ("HOH_DEBUG_TUI_TRANSPORT", log.to_str().ok_or("transport")?),
        ],
    )?;
    let parser = vt100::Parser::new(ROWS.try_into()?, COLS.try_into()?, 0);
    let mut ui = Ui {
        pty,
        child,
        draft,
        attach_events: usize::try_from(
            info["attach_events"].as_u64().ok_or("attach event count")?,
        )?,
        parser,
        offset: 0,
        errors: vec![],
    };
    ui.until("attached", |s, rows| {
        s.is_object() && watermark(rows) == info["first"].as_u64()
    })?;
    ui.pty.send(b"s5b3draft\x1b[D")?;
    let (_, edited) = ui.until("cursor", |s, r| {
        s["draft"] == "s5b3draft" && s["cursor"] == 8 && has(r, "s5b3draft")
    })?;
    let original = &edited[index(&edited, "s5b3draft")?];
    let cup = ui.parser.screen().cursor_position();
    ui.pty.send(&[14; 200])?;
    let (s, _) = ui.until("anchor", |s, _| {
        s["legacy_anchor"]
            .as_str()
            .is_some_and(|a| a.ends_with("/200"))
    })?;
    let anchor = field(&s, "legacy_anchor")?;
    ui.pty.send(b"\t")?;
    let (_, rows) = ui.until("list", |_, rows| {
        rows.iter().any(|l| l.contains("焦点 list"))
    })?;
    assert!(rows.iter().any(|r| r.contains(&format!("锚 {anchor}"))));
    let mut watermark_before = info["first"].as_u64().ok_or("watermark")?;
    for (i, kind) in KINDS.into_iter().enumerate() {
        let file = root.join("expected").join(format!("{kind}.txt"));
        let record: Value = serde_json::from_slice(&std::fs::read(file.with_extension("json"))?)?;
        let raw = std::fs::read_to_string(file)?;
        assert_eq!(sha256_hex(raw.as_bytes()), record["sha256"]);
        let id = field(&record, "block_id")?;
        assert_eq!(
            anchor,
            format!(
                "event:{}:{}:0/200",
                field(&record, "project_id")?,
                info["first"]
            )
        );
        assert_eq!(record["exec_id"], info["exec_id"]);
        assert_eq!(record["run_id"], info["run"]);
        assert_eq!(record["kind"], kind);
        let hits = raw
            .match_indices(field(&record, "X")?)
            .map(|(pos, _)| pos)
            .collect::<Vec<_>>();
        assert_eq!(json!(hits), json!([record["x1"], record["x2"]]));
        let label = match kind {
            "task" => format!("任务 {}", field(&record, "task_id")?),
            "test" => format!("测试 {}", field(&record, "evidence_id")?),
            "message" => format!("#{} public.message", record["seq"]),
            "tool" => format!("#{} public.tool_completed", record["seq"]),
            "decision" => format!("#{} decision.applied", record["seq"]),
            "evidence" => format!("#{} evidence.recorded", record["seq"]),
            "handoff" => format!("#{} handoff.prepared", record["seq"]),
            "diff" => format!("#{} candidate.frozen", record["seq"]),
            _ => unreachable!(),
        };
        println!("target {kind} {}", record["seq"]);
        let rows = ui.reveal(&label, true)?;
        let neighbor = neighbor_row(&rows, &label)?;
        let other = rows[neighbor].trim().to_owned();
        ui.pty.send(&click(neighbor))?;
        let different = |s: &Value| {
            s["block"]
                .as_str()
                .is_some_and(|b| !b.is_empty() && b != id)
        };
        let marked = |rows: &[String]| {
            rows.iter().any(|r| {
                r.trim_start()
                    .strip_prefix("> ")
                    .is_some_and(|v| v.trim_start().starts_with(&other))
            })
        };
        let (_, rows) = ui.until_with_diagnostics(
            "neighbor",
            |s, screen| different(s) && has(screen, &label) && marked(screen),
            |s, screen| {
                for (when, frame) in [("before", rows.as_slice()), ("after", screen)] {
                    for (y, row) in frame.iter().enumerate() {
                        println!("{when} {:3} {row}", y + 1);
                    }
                }
                let markers = screen
                    .iter()
                    .filter(|r| r.trim_start().starts_with("> "))
                    .collect::<Vec<_>>();
                format!(
                    ", y={} selected={} target={id} different={} label={label:?} visible={} expected={other:?} marked={} markers={markers:?}",
                    neighbor + 1, s["block"], different(s), has(screen, &label), marked(screen)
                )
            },
        )?;
        ui.pty.send(&click(index(&rows, &label)?))?;
        let (s, rows) = ui.until("M1", |s, rows| {
            s["block"] == id
                && rows
                    .iter()
                    .any(|r| r.contains(&label) && r.trim_start().starts_with('>'))
        })?;
        kept(&s, anchor, id, &[]);
        assert!(!has(&rows, "展开 ") && !has(&rows, "全屏 "));
        assert!(!rows.iter().any(|r| {
            r.trim_start()
                .strip_prefix("> ")
                .is_some_and(|v| v.trim_start().starts_with(&other))
        }));
        // A new pair must be independent of M1, whose observed frame is already later than its press.
        std::thread::sleep(Duration::from_millis(410));
        let (s, rows) = ui.read()?;
        kept(&s, anchor, id, &[]);
        let xy = click(index(&rows, &label)?);
        ui.pty.send(&xy.repeat(2))?;
        let header = format!("展开 {kind} {id}");
        let (s, _) = ui.until("M2", |s, rows| {
            layer_loaded(s, &["expand"]) && rows.iter().any(|r| r.contains(&header))
        })?;
        kept(&s, anchor, id, &["expand"]);
        let block = Block {
            kind,
            id,
            anchor,
            header: &header,
            raw: &raw,
            meta: &record,
        };
        let first = block.head()?;
        let initial = block.check(&mut ui, "M2", &["expand"], |rows| {
            at(rows, &first).is_some()
        })?;
        let y = at(&initial, &first).ok_or("first body row")? + 1;
        ui.pty.send(format!("\x1b[<65;5;{y}M").as_bytes())?;
        let down = block.advanced(&mut ui, "M3 down", &first)?;
        ui.pty
            .send(format!("\x1b[<64;5;{}M", down + 1).as_bytes())?;
        block.check(&mut ui, "M3 up", &["expand"], |rows| {
            at(rows, &first).is_some()
        })?;
        ui.pty.send(b" ")?;
        let (s, _) = ui.until("M3 fold", |s, rows| {
            s["block_layers"] == json!([]) && !has(rows, &header)
        })?;
        kept(&s, anchor, id, &[]);
        let (leave, back) = if matches!(kind, "task" | "tool") {
            (b"\x1b[B", b"\x1b[A")
        } else {
            (b"\x1b[A", b"\x1b[B")
        };
        ui.pty.send(leave)?;
        ui.until("arrow leaves", |s, _| s["block"] != id)?;
        ui.pty.send(back)?;
        ui.until("arrow returns", |s, _| s["block"] == id)?;
        ui.reveal_after_arrow(&label)?;
        ui.pty.send(b"\r")?;
        block.check(&mut ui, "K1", &["expand"], |rows| {
            at(rows, &first).is_some()
        })?;
        block.pages(&mut ui, &first)?;
        block.search(&mut ui)?;
        let export = path
            .join(".hoh/exports")
            .join(format!("{}.txt", field(&record, "sha256")?));
        assert!(
            matches!(export.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        );
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        let sent = now.tv_sec * 1_000_000_000 + now.tv_nsec;
        if !info["before_copy"]
            .as_i64()
            .is_some_and(|t| t > 0 && t < sent)
        {
            ui.errors
                .push(format!("{kind}: missing or late before_copy"));
        }
        ui.pty.send(b"y")?;
        let result = format!("copied to file {}", export.display());
        let hash = format!("sha256 {}", field(&record, "sha256")?);
        let bytes = format!("bytes {}", raw.len());
        let hit = format!("搜索 {} · 字节 {} ·", field(&record, "X")?, record["x1"]);
        let receipt =
            |r: &[String]| has(r, &result) && has(r, &hash) && has(r, &bytes) && has(r, &hit);
        let copied = block.check(&mut ui, "K6", &["expand", "search"], receipt)?;
        let visible = |rows: &[String]| -> R<Vec<String>> {
            let a = index(rows, &header)?;
            let b = index(rows, &hit)?;
            Ok(rows.get(a..=b).ok_or("body window")?.to_vec())
        };
        let window = visible(&copied)?;
        assert!(export.symlink_metadata()?.is_file());
        assert!(
            std::fs::read(export)? == raw.as_bytes(),
            "{kind} export body"
        );
        let n = i + 1;
        let appender = Path::new(field(info, "agent")?);
        std::fs::File::create_new(appender.join(format!("append-{n}")))?;
        let appended = format!("t05 appended block {n}");
        let (_, arrival) = ui.until("K7 higher seq", |_, rows| {
            watermark(rows).is_some_and(|s| s > watermark_before)
        })?;
        watermark_before = watermark(&arrival).ok_or("watermark after append")?;
        let bottom = ui.reveal(&appended, false)?;
        assert!(has(&bottom, &format!("锚 {anchor}")));
        assert_eq!(bottom.iter().filter(|r| r.contains(&appended)).count(), 1);
        ui.reveal(&header, true)?;
        let returned = block.check(&mut ui, "K7 return", &["expand", "search"], receipt)?;
        assert_eq!(
            visible(&returned)?,
            window,
            "{kind} append moved the window"
        );
        ui.pty.send(b"\x1b")?;
        let query = format!("搜索 {} · 字节", field(&record, "X")?);
        let (s, r) = ui.until("Esc Search", |s, r| {
            !has(r, &query) && s["block_layers"] != json!(["expand", "search"])
        })?;
        editor(&s, anchor, id);
        ui.expect_layers("Esc Search", &s, &["expand"]);
        if has(&r, &header) {
            ui.pty.send(b"\x1b")?;
        } else {
            ui.errors
                .push(format!("{kind}: Esc Search folded the block"));
        }
        let (s, _) = ui.until("Esc Expand", |s, r| {
            s["block_layers"] == json!([]) && !has(r, &header) && has(r, "焦点 list")
        })?;
        kept(&s, anchor, id, &[]);
        ui.reveal(&appended, false)?;
        ui.pty.send(b"\x1b")?;
        let (s, _) = ui.until("Esc List", |_, r| {
            !has(r, "焦点 list") && r.contains(original)
        })?;
        kept(&s, anchor, id, &[]);
        assert_eq!(ui.parser.screen().cursor_position(), cup);
        if n < KINDS.len() {
            ui.pty.send(b"\t")?;
            ui.until("list", |_, r| has(r, "焦点 list"))?;
        }
        println!("{kind} M1-M3 K1-K7 ended, {} errors", ui.errors.len());
    }
    let output = ui.pty.output();
    assert!(!output.windows(5).any(|w| w == b"\x1b]52;"));
    assert!(!output.windows(2).any(|w| w == b"\x1bP"));
    ui.pty.send(b"\x03")?;
    ui.until("clear draft", |s, _| s["draft"] == "")?;
    ui.pty.send(b"\x03")?;
    ui.until("detach", |_, r| has(r, "脱离"))?;
    ui.pty.send(b"\r")?;
    assert!(pty::exit_within(&mut ui.child, WAIT)?.success());
    ui.drain()?;
    assert_eq!(ui.pty.stty()?, baseline);
    Ok(ui.errors)
}
fn watermark(rows: &[String]) -> Option<u64> {
    rows.iter()
        .find(|r| r.contains("事件") && r.contains('#'))?
        .split_once('#')?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}
fn has(rows: &[String], s: &str) -> bool {
    rows.iter().any(|r| r.contains(s))
}
fn at(rows: &[String], expected: &[String]) -> Option<usize> {
    rows.windows(expected.len()).position(|w| w == expected)
}
fn body(line: &str) -> String {
    format!("  {line}").trim_end().to_owned()
}

// The PTY can already show the draw while the debug file still describes
// its predecessor. A cached body stays loaded even when folded (FLAKE-101).
fn layer_loaded(state: &Value, layers: &[&str]) -> bool {
    state["block_load"] == "loaded" && state["block_layers"] == json!(layers)
}

fn page_advanced(state: &Value, rows: &[String], first: &[String]) -> bool {
    at(rows, first).is_none() && state["block_offset"].as_u64().is_some_and(|n| n > 0)
}

struct Block<'a> {
    kind: &'a str,
    id: &'a str,
    anchor: &'a str,
    header: &'a str,
    raw: &'a str,
    meta: &'a Value,
}

impl Block<'_> {
    fn head(&self) -> R<Vec<String>> {
        let lines = self.raw.lines().take(2).map(body).collect::<Vec<_>>();
        assert_eq!(lines.len(), 2);
        Ok(lines)
    }
    fn check(
        &self,
        ui: &mut impl FramePty,
        what: &str,
        layers: &[&str],
        predicate: impl Fn(&[String]) -> bool,
    ) -> R<Vec<String>> {
        self.check_frame(ui, what, layers, |_, rows| predicate(rows))
            .map(|(_, rows)| rows)
    }

    fn check_frame(
        &self,
        ui: &mut impl FramePty,
        what: &str,
        layers: &[&str],
        predicate: impl Fn(&Value, &[String]) -> bool,
    ) -> R<(Value, Vec<String>)> {
        let full = layers.last() == Some(&"fullscreen");
        let caption = if full {
            format!("全屏 {} {}", self.kind, self.id)
        } else {
            self.header.to_owned()
        };
        let (s, rows) = ui.until_with_diagnostics(
            what,
            |s, r| layer_loaded(s, layers) && has(r, &caption) && predicate(s, r),
            |s, r| {
                format!(
                    ", loaded={} layers_match={} caption={} predicate={} id={} offset={} head_y={:?} marked_y={:?} loaded_events={:?}",
                    s["block_load"] == "loaded",
                    s["block_layers"] == json!(layers),
                    has(r, &caption),
                    predicate(s, r),
                    s["block"] == self.id,
                    s["block_offset"],
                    self.head().ok().and_then(|first| at(r, &first)),
                    r.iter().position(|row| row.trim_start().starts_with("> ")),
                    loaded_events(r).ok()
                )
            },
        )?;
        ui.expect_layers(what, &s, layers);
        editor(&s, self.anchor, self.id);
        assert_eq!(rows.iter().filter(|r| r.contains(&caption)).count(), 1);
        assert!(
            !["读取失败", "等待读取", "读取中 ", "解析中", "（正文为空）"]
                .iter()
                .any(|w| has(&rows, w))
        );
        Ok((s, rows))
    }

    fn advanced(&self, ui: &mut impl FramePty, what: &str, first: &[String]) -> R<usize> {
        let (s, rows) =
            self.check_frame(ui, what, &["expand"], |s, r| page_advanced(s, r, first))?;
        let offset = usize::try_from(s["block_offset"].as_u64().ok_or("page offset")?)?;
        assert!(
            offset > 0,
            "{what} no page movement, offset={offset} first={:?} caption={:?} loaded_events={:?}",
            at(&rows, first),
            index(&rows, self.header).ok(),
            loaded_events(&rows).ok()
        );
        let next = self
            .raw
            .char_indices()
            .nth(offset)
            .ok_or("page beyond end")?
            .0;
        let shown = self.raw[next..]
            .lines()
            .take(2)
            .map(body)
            .collect::<Vec<_>>();
        assert_eq!(shown.len(), 2);
        at(&rows, &shown).ok_or_else(|| "no advanced row at selected offset".into())
    }
    fn pages(&self, ui: &mut Ui, first: &[String]) -> R {
        ui.pty.send(b"\x1b[6~")?;
        self.advanced(ui, "K2 pgdn", first)?;
        ui.pty.send(b"\x1b[5~")?;
        self.check(ui, "K2 pgup", &["expand"], |r| at(r, first).is_some())?;
        let mut tail = self.raw.lines().rev().take(2).map(body).collect::<Vec<_>>();
        tail.reverse();
        ui.pty.send(b"\x1b[F")?;
        let end = self.check(ui, "K2 end", &["expand"], |r| {
            at(r, &tail).is_some() && at(r, first).is_none()
        })?;
        if self.kind == "tool" {
            assert!(has(&end, "窗口 字节 20709376..20971520"))
        }
        let home = |r: &[String]| {
            at(r, first).is_some() && (self.kind != "tool" || has(r, "窗口 字节 0..262144"))
        };
        ui.pty.send(b"\x1b[H")?;
        self.check(ui, "K2 home", &["expand"], home)?;
        // Q8: no active search, and the actual last page contains the second hit.
        ui.pty.send(b"f")?;
        self.check(ui, "K2 full", &["expand", "fullscreen"], home)?;
        ui.pty.send(b"\x1b[F")?;
        let x2 = usize::try_from(self.meta["x2"].as_u64().ok_or("x2")?)?;
        let marker = field(self.meta, "X")?;
        let last = self.check(ui, "Q8 full end", &["expand", "fullscreen"], |r| {
            at(r, &tail).is_some()
        })?;
        let suffix = self.raw[..x2]
            .rsplit_once('\n')
            .map_or(0, |(text, _)| text.len() + 1);
        println!(
            "Q8 {} {} rows with x2 to end visible {}",
            self.kind,
            self.raw[suffix..].lines().count(),
            has(&last, marker)
        );
        let physical = self.raw[suffix..].lines().map(body).collect::<Vec<_>>();
        assert!(
            has(&last, marker) && at(&last, &physical).is_some(),
            "Q8 x2 and actual tail"
        );
        ui.pty.send(b"\x1b[H")?;
        self.check(ui, "Q8 full home", &["expand", "fullscreen"], home)?;
        ui.pty.send(b"\x1b")?;
        self.check(ui, "Q8 return", &["expand"], home)?;
        Ok(())
    }
    fn search(&self, ui: &mut Ui) -> R {
        let x = field(self.meta, "X")?;
        ui.pty.send(b"/")?;
        ui.until("K3 search prompt", |_, r| has(r, "块内搜索"))?;
        for b in x.bytes() {
            ui.pty.send(&[b])?
        }
        ui.until("K3 query", |_, r| {
            r.iter().any(|l| l.contains("块内搜索") && l.contains(x))
        })?;
        let first = self.meta["x1"].as_u64().ok_or("x1")?;
        let second = self.meta["x2"].as_u64().ok_or("x2")?;
        assert!(first + x.len() as u64 <= second);
        for (key, offset, step) in [
            (b"\r", first, "K3"),
            (b"n", second, "K4 n"),
            (b"N", first, "K4 N"),
        ] {
            ui.pty.send(key)?;
            let status = format!("搜索 {x} · 字节 {offset} ·");
            let context = self.raw[usize::try_from(offset)?..]
                .lines()
                .take(2)
                .map(body)
                .collect::<Vec<_>>();
            self.check(ui, step, &["expand", "search"], |r| {
                has(r, &status) && at(r, &context).is_some()
            })?;
        }
        let hit = |r: &[String]| {
            has(r, &format!("搜索 {x} · 字节 {first} ·"))
                && r.iter().any(|l| l.starts_with(&body(x)))
        };
        ui.pty.send(b"f")?;
        self.check(ui, "K5 full", &["expand", "search", "fullscreen"], hit)?;
        ui.pty.send(b"\x1b")?;
        self.check(ui, "K5 back", &["expand", "search"], hit)?;
        Ok(())
    }
}

fn frame_end(bytes: &[u8]) -> Option<usize> {
    let mut last = None;
    for (i, seq) in bytes.windows(6).enumerate() {
        if seq == b"\x1b[?25l" {
            last = Some(i + 6)
        }
        if seq == b"\x1b[?25h"
            && let Some(cup) = bytes[i + 6..].strip_prefix(b"\x1b[")
            && let Some(n) = cup.iter().position(|&b| !b.is_ascii_digit() && b != b';')
            && cup[n] == b'H'
        {
            last = Some(i + 9 + n)
        }
    }
    last
}
fn field<'a>(record: &'a Value, k: &str) -> R<&'a str> {
    record[k]
        .as_str()
        .ok_or_else(|| format!("missing {k}").into())
}
fn kept(s: &Value, anchor: &str, id: &str, layers: &[&str]) {
    assert_eq!(s["block_layers"], json!(layers));
    editor(s, anchor, id);
}
fn editor(s: &Value, anchor: &str, id: &str) {
    assert_eq!(s["draft"], "s5b3draft");
    assert_eq!(s["cursor"], 8);
    assert_eq!(s["legacy_anchor"], anchor);
    assert_eq!(s["block"], id);
}
fn click(row: usize) -> Vec<u8> {
    let y = row + 1;
    format!("\x1b[<0;8;{y}M\x1b[<0;8;{y}m").into_bytes()
}
fn event(row: &str) -> Option<usize> {
    let (_, e) = row.split_once('#')?;
    let mut words = e.split_whitespace();
    let n = words.next()?.parse().ok()?;
    words.next()?.contains('.').then_some(n)
}
fn index(rows: &[String], label: &str) -> R<usize> {
    let mut matches = rows.iter().enumerate().filter(|(_, r)| r.contains(label));
    let (i, _) = matches.next().ok_or("row missing")?;
    assert!(matches.next().is_none(), "ambiguous row");
    Ok(i)
}

fn neighbor_row(rows: &[String], label: &str) -> R<usize> {
    let target = index(rows, label)?;
    Ok(rows
        .iter()
        .enumerate()
        .filter(|(_, r)| selectable(r) && !r.contains(label) && !r.trim_start().starts_with('>'))
        .min_by_key(|(j, _)| j.abs_diff(target))
        .ok_or("no neighbor")?
        .0)
}

fn loaded_events(rows: &[String]) -> R<usize> {
    let count = rows
        .iter()
        .rev()
        .find_map(|r| r.split_once("已载入事件 ")?.1.split_whitespace().next())
        .ok_or("missing loaded event count")?;
    Ok(count.parse()?)
}

// Keep the scroll/paint ordering reproducible with scripted PTY rows.
trait ListPty {
    fn attach_events(&self) -> usize;
    fn wheel(&mut self, bytes: &[u8]) -> R;
    fn drain(&mut self) -> R;
    fn read_rows(&mut self) -> R<Vec<String>>;

    fn next_rows(&mut self) -> R<Vec<String>> {
        self.read_rows()
    }

    fn reveal_after_arrow(&mut self, label: &str) -> R {
        // The draft is published after draw, but the PTY reader can still
        // be delivering that frame. Drain the already written bytes before
        // deciding whether the returning selection needs a wheel (FLAKE-101).
        self.drain()?;
        self.reveal(label, false)?;
        Ok(())
    }

    fn reveal(&mut self, label: &str, older: bool) -> R<Vec<String>> {
        let rows = self.read_rows()?;
        self.reveal_from(rows, label, older)
    }

    fn reveal_from(&mut self, mut rows: Vec<String>, label: &str, older: bool) -> R<Vec<String>> {
        let deadline = Instant::now() + WAIT;
        for _ in 0..20 {
            if Instant::now() >= deadline {
                return Err("list scroll deadline".into());
            }
            if rows.iter().any(|r| r.contains(label)) {
                return Ok(rows);
            }
            let before = rows.iter().filter_map(|r| event(r)).collect::<Vec<_>>();
            let y = rows
                .iter()
                .position(|r| event(r).is_some() && !r.trim_start().starts_with('>'))
                .ok_or("scroll target")?
                + 1;
            let key = if older { 64 } else { 65 };
            // The initial upward wheels in this fixture each fetch an older
            // page. Consume its paint before sending another wheel or using a
            // row coordinate. The first paint is local, and the later reply
            // can change the visible range with no further input (FLAKE-101).
            let loaded = loaded_events(&rows)?;
            let paging = older && loaded < self.attach_events();
            self.wheel(format!("\x1b[<{key};8;{y}M").as_bytes())?;
            let end = Instant::now() + Duration::from_secs(3);
            loop {
                rows = self.next_rows()?;
                let advanced = if paging {
                    loaded_events(&rows)? > loaded
                } else {
                    rows.iter()
                        .filter_map(|s| event(s))
                        .ne(before.iter().copied())
                };
                if advanced {
                    break;
                }
                if Instant::now() > end {
                    return Err(format!(
                        "no scroll progress, loaded {loaded} -> {}, attach {}, paging {paging}",
                        loaded_events(&rows)?,
                        self.attach_events()
                    )
                    .into());
                }
            }
        }
        Err("unreachable block".into())
    }
}

impl ListPty for Ui {
    fn wheel(&mut self, bytes: &[u8]) -> R {
        self.pty.send(bytes)
    }
    fn drain(&mut self) -> R {
        self.pty.drained(WAIT)
    }
    fn read_rows(&mut self) -> R<Vec<String>> {
        Ok(self.read()?.1)
    }
    fn next_rows(&mut self) -> R<Vec<String>> {
        std::thread::sleep(Duration::from_millis(15));
        self.read_rows()
    }
    fn attach_events(&self) -> usize {
        self.attach_events
    }
}

fn selectable(r: &str) -> bool {
    (event(r).is_some()
        && [
            "public.message",
            "decision.applied",
            "candidate.frozen",
            "handoff.prepared",
            "evidence.recorded",
        ]
        .iter()
        .any(|t| r.contains(t)))
        || r.trim_start().starts_with("任务 ")
        || r.trim_start().starts_with("测试 ")
}

// FLAKE-101. A wheel paints before its history reply. If either paint
// acknowledges the next wheel, a third wheel is queued before the click.
#[test]
fn test_012_01_neighbor_after_history_load() -> R {
    const LABEL: &str = "#187 public.message";
    const OTHER: &str = "#188 public.message HOH_SAMPLE_OK";
    fn frame(first: usize, last: usize, count: usize) -> Vec<String> {
        let mut rows = vec![String::new(); 4];
        for n in first..=last {
            match n {
                187 => {
                    rows.push(LABEL.into());
                    rows.extend(vec!["message continuation".into(); 28]);
                }
                188 => rows.push(OTHER.into()),
                _ => rows.push(format!("#{n} progress.observed")),
            }
        }
        rows.push(format!(" BUILD │ 已载入事件 {count} · #463"));
        rows
    }

    struct Script {
        wheels: usize,
        frames: std::vec::IntoIter<Vec<String>>,
    }
    impl ListPty for Script {
        fn attach_events(&self) -> usize {
            384
        }
        fn wheel(&mut self, _: &[u8]) -> R {
            self.wheels += 1;
            Ok(())
        }
        fn drain(&mut self) -> R {
            unreachable!("history does not wait for an arrow")
        }
        fn read_rows(&mut self) -> R<Vec<String>> {
            self.frames
                .next()
                .ok_or_else(|| "unexpected extra poll".into())
        }
    }
    let mut list = Script {
        wheels: 0,
        frames: vec![
            frame(263, 373, 200), // first wheel
            frame(263, 372, 300), // first history reply, same top row
            frame(182, 262, 300), // second wheel
            frame(182, 259, 384), // final history reply
        ]
        .into_iter(),
    };
    let rows = list.reveal_from(frame(353, 463, 200), LABEL, true)?;
    let y = neighbor_row(&rows, LABEL)?;
    // Drain queued input before the hit test, as the real terminal can.
    let painted = if list.wheels > 2 {
        frame(160, 239, 384)
    } else {
        frame(182, 259, 384)
    };
    assert_eq!(
        painted[y],
        OTHER,
        "wheel count {}, click y={} hit the wrong block",
        list.wheels,
        y + 1
    );
    assert_eq!(list.wheels, 2);
    assert_eq!(rows, painted, "click must use the settled frame");
    Ok(())
}

// FLAKE-101. The terminal can finish the new page before the draft rename.
// Even a second draft read can still see the previous offset.
#[test]
fn test_012_01_page_paint_before_offset_publication() {
    let first = [body("first"), body("second")];
    let next = [body("third"), body("fourth")];
    let old = json!({"block_offset": 0, "block_load": "loaded"});
    let new = json!({"block_offset": 13, "block_load": "loaded"});
    let samples = [(&old, &first), (&old, &next), (&old, &next), (&new, &next)];
    let (state, rows) = samples
        .into_iter()
        .find(|(s, rows)| page_advanced(s, *rows, &first))
        .expect("the published page must be reachable");
    assert_eq!(
        state["block_offset"], 13,
        "page paint acknowledged with a stale offset"
    );
    assert_eq!(rows, &next);
    assert!(
        !page_advanced(&new, &first, &first),
        "draft alone cannot confirm the page"
    );
}

// FLAKE-101. The draft already names the returning task, but the PTY
// reader has yet to append the end of its frame. An extra wheel moves it
// offscreen just before Enter, even though its return paint passed reveal.
#[test]
fn test_012_01_arrow_draft_before_return_paint() -> R {
    const LABEL: &str = "任务 R-target";
    let away = vec![
        "> 任务 R-work".into(),
        "#124 progress.observed".into(),
        "#202 progress.observed".into(),
        " BUILD │ 已载入事件 385 · #464".into(),
    ];
    let returned = vec![
        format!("> {LABEL}"),
        "#124 progress.observed".into(),
        "#201 progress.observed".into(),
        " BUILD │ 已载入事件 385 · #464".into(),
    ];
    struct Pending {
        current: Vec<String>,
        pending: Vec<String>,
        wheels: usize,
    }
    impl ListPty for Pending {
        fn attach_events(&self) -> usize {
            384
        }
        fn wheel(&mut self, _: &[u8]) -> R {
            self.wheels += 1;
            // The pending return paint arrives before this wheel is handled.
            self.drain()
        }
        fn drain(&mut self) -> R {
            self.current.clone_from(&self.pending);
            Ok(())
        }
        fn read_rows(&mut self) -> R<Vec<String>> {
            Ok(self.current.clone())
        }
    }
    let mut list = Pending {
        current: away,
        pending: returned.clone(),
        wheels: 0,
    };
    list.reveal_after_arrow(LABEL)?;
    assert_eq!(list.wheels, 0, "a queued wheel hides the task before K1");
    assert_eq!(list.current, returned);
    Ok(())
}

// The folded task is already loaded when Enter repaints it. Only the
// following draft carries the new layer, even if the caption is visible.
#[test]
fn test_012_01_cached_expand_paint_before_layer_publication() {
    let folded = json!({"block_load": "loaded", "block_layers": []});
    let expanded = json!({"block_load": "loaded", "block_layers": ["expand"]});
    let samples = [&folded, &expanded];
    let state = samples
        .into_iter()
        .find(|s| layer_loaded(s, &["expand"]))
        .expect("the expanded draft must be reachable");
    assert_eq!(
        state["block_layers"],
        json!(["expand"]),
        "K1 accepted the folded draft"
    );
}

// S5B4-R-300. The accepted screen also contains the next page's first
// two lines. Mixing in its later offset finds a valid but wrong wheel row.
const SCRIPTED_BLOCK: Block<'static> = Block {
    kind: "task",
    id: "R-target",
    anchor: "event:p:463:0/200",
    header: "展开 task R-target",
    raw: "first\nsecond\nthird\nfourth\nfifth\nsixth",
    meta: &Value::Null,
};
const ACCEPTED_ROWS: [&str; 6] = [
    "> 任务 R-target",
    SCRIPTED_BLOCK.header,
    "  third",
    "  fourth",
    "  fifth",
    "  sixth",
];

#[derive(Default)]
struct PageScript {
    reads: usize,
    errors: Vec<String>,
}

impl FramePty for PageScript {
    fn read(&mut self) -> R<(Value, Vec<String>)> {
        self.reads += 1;
        let (offset, layers, rows): (_, _, &[&str]) = if self.reads == 1 {
            (13, json!(["expand"]), &ACCEPTED_ROWS)
        } else {
            (
                26,
                json!(["expand", "search"]),
                &[SCRIPTED_BLOCK.header, "  fifth", "  sixth"],
            )
        };
        let state = json!({
            "draft": "s5b3draft", "cursor": 8, "legacy_anchor": SCRIPTED_BLOCK.anchor,
            "block": SCRIPTED_BLOCK.id, "block_load": "loaded",
            "block_layers": layers, "block_offset": offset,
        });
        Ok((state, rows.iter().map(|s| (*s).to_owned()).collect()))
    }

    fn exited(&mut self) -> R<bool> {
        // A rejected first observation must fail immediately, without sleeping.
        Ok(true)
    }

    fn errors(&mut self) -> &mut Vec<String> {
        &mut self.errors
    }
}

#[test]
fn test_012_01_check_frame_returns_accepted_pair() -> R {
    let mut ui = PageScript::default();
    let (state, rows) = SCRIPTED_BLOCK.check_frame(&mut ui, "M3 down", &["expand"], |s, r| {
        s["block_offset"] == 13 && has(r, "third")
    })?;
    assert_eq!(
        state["block_offset"], 13,
        "check_frame replaced the accepted draft"
    );
    assert_eq!(state["block_layers"], json!(["expand"]));
    assert_eq!(
        rows, ACCEPTED_ROWS,
        "check_frame replaced the accepted screen"
    );
    assert!(ui.errors.is_empty(), "{:?}", ui.errors);
    assert_eq!(ui.reads, 1);
    Ok(())
}

#[test]
fn test_012_01_advanced_uses_accepted_offset_and_rows() -> R {
    let mut ui = PageScript::default();
    let row = SCRIPTED_BLOCK.advanced(&mut ui, "K2 pgdn", &SCRIPTED_BLOCK.head()?)?;
    assert_eq!(
        row, 2,
        "advanced must locate offset 13 on the accepted screen"
    );
    assert!(ui.errors.is_empty(), "{:?}", ui.errors);
    assert_eq!(ui.reads, 1);
    Ok(())
}

#[test]
fn test_012_01_check_uses_accepted_layers_and_rows() -> R {
    let mut ui = PageScript::default();
    let rows = SCRIPTED_BLOCK.check(&mut ui, "M3 down", &["expand"], |r| has(r, "third"))?;
    assert!(
        ui.errors.is_empty(),
        "expect_layers saw a later draft: {:?}",
        ui.errors
    );
    assert_eq!(rows, ACCEPTED_ROWS, "check replaced the accepted screen");
    assert_eq!(ui.reads, 1);
    Ok(())
}
