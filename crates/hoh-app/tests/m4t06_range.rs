//! AC-013-01: compare whole PTY windows to independent, ascending HTTP reads.
//! F13's producer seams and the draw completion record are debug-only.
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
#![cfg(debug_assertions)]

mod f13;
mod pty;
mod world;

use hoh_app::host::Host;
use pty::{Hoh, Pty, R};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(12);
type Bounds = [Option<i64>; 3];
const ALL: Bounds = [None; 3];

fn shared<T>(result: f13::R<T>) -> R<T> {
    result.map_err(|e| e as Box<dyn std::error::Error>)
}

struct Scene {
    child: Hoh,
    terminal: Pty,
    size: (u16, u16),
    draft: PathBuf,
    evidence: PathBuf,
    bounds: Bounds,
    fixture: f13::F13,
    spec_hash: String,
    host: Option<Host>,
    runtime: tokio::runtime::Runtime,
    project: f13::Project,
}

impl Drop for Scene {
    fn drop(&mut self) {
        if let Some(host) = self.host.take() {
            let stopped = self.runtime.block_on(host.shutdown());
            if !std::thread::panicking() {
                assert!(stopped);
            }
        }
    }
}

impl Scene {
    fn open(name: &str, rows: u16, cols: u16, disconnect: bool) -> R<Self> {
        let project = shared(f13::Project::new())?;
        let index = shared(project.commit(
            &f13::requirement("901", &[("result 1", "unit")]),
            &json!({"unit": f13::check_passing("TEST-901-01")}),
            "pub fn f13() {}\n",
        ))?;
        let root = project.root();
        std::fs::write(root.join(".gitignore"), ".hoh/\nhome/\n")?;
        shared(project.commit_tree("isolated PTY home"))?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let host = shared(runtime.block_on(f13::start_host(&root)))?;
        let mut fixture =
            shared(runtime.block_on(f13::F13::through_eight(&host, &project, &index)))?;
        shared(runtime.block_on(fixture.through_twelve(&host)))?;
        let evidence = std::env::var_os("HOH_EVIDENCE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
                    .join(format!("range-{}", std::process::id()))
            })
            .join("range")
            .join(name);
        std::fs::create_dir_all(&evidence)?;
        std::fs::write(
            evidence.join("mapping.json"),
            serde_json::to_vec(&json!({
                "L":fixture.after, "seqs":fixture.seqs, "r1":fixture.r1, "r2":fixture.r2
            }))?,
        )?;
        let terminal = Pty::new(rows, cols)?;
        let draft = root.join(".hoh/range-draw.json");
        let gate = root.join(".hoh/range-link");
        let drop_at = (host.store().reader()?.max_seq()? + 1).to_string();
        let mut env = vec![("HOH_DEBUG_TUI_DRAFT", draft.to_str().ok_or("draft path")?)];
        if disconnect {
            std::fs::write(&gate, "hold")?;
            env.push(("HOH_DEBUG_TUI_DROP_AFTER_SEQ", &drop_at));
            env.push(("HOH_DEBUG_TUI_LINK_GATE", gate.to_str().ok_or("gate path")?));
        }
        let child = pty::spawn_in(
            &terminal,
            &root,
            &root.join("home"),
            &["attach", &fixture.r1],
            &env,
        )?;
        let mut scene = Self {
            child,
            terminal,
            size: (rows, cols),
            draft,
            evidence,
            bounds: ALL,
            fixture,
            spec_hash: index.sha256(),
            host: Some(host),
            runtime,
            project,
        };
        scene.wait(|s| s.contains("模式 BUILD") && scene.draft.is_file())?;
        // Timeline is the last palette row. Down saturates there.
        scene
            .terminal
            .send(format!("\x10{}", "\x1b[B".repeat(40)).as_bytes())?;
        scene.wait(|s| s.contains("> Timeline 时间线"))?;
        scene.key(b"\r")?;
        Ok(scene)
    }

    fn host(&self) -> R<&Host> {
        self.host.as_ref().ok_or_else(|| "host stopped".into())
    }

    fn wait(&self, wanted: impl Fn(&str) -> bool) -> R<String> {
        pty::screen_until(&self.terminal, self.size.0, self.size.1, WAIT, wanted)
    }

    fn load(&self) -> R<(u64, bool)> {
        let draw: Value = serde_json::from_slice(&std::fs::read(&self.draft)?)?;
        let load = &draw["timeline"];
        Ok((
            load["settled"].as_u64().ok_or("settled")?,
            load["pending"].as_bool().ok_or("pending")?,
        ))
    }

    fn settled_after(&self, count: u64) -> R<String> {
        self.wait(|s| {
            !s.contains("stale") && self.load().is_ok_and(|(n, busy)| !busy && n > count)
        })?;
        self.terminal.drained(WAIT)?;
        pty::snapshot(&self.terminal.output(), self.size.0, self.size.1)
    }

    fn key(&mut self, keys: &[u8]) -> R<String> {
        let (count, _) = self.load()?;
        self.terminal.send(keys)?;
        self.settled_after(count)
    }

    fn set(&mut self, fields: Bounds) -> R<String> {
        self.terminal.send(b"g")?;
        self.wait(|s| s.contains("大于 seq") && s.contains("截至水位"))?;
        let mut text = String::new();
        for (i, value) in fields.into_iter().enumerate() {
            if i > 0 {
                text.push('\t');
            }
            if let Some(old) = self.bounds[i] {
                text.push_str(&"\x7f".repeat(old.to_string().len()));
            }
            if let Some(value) = value {
                text.push_str(&value.to_string());
            }
        }
        text.push('\r');
        let screen = self.key(text.as_bytes())?;
        self.bounds = fields;
        Ok(screen)
    }

    fn clear(&mut self) -> R<String> {
        let screen = self.key(b"G")?;
        self.bounds = ALL;
        Ok(screen)
    }

    // Save each unmodified HTTP response, including every cursor page. The
    // oracle never reads the client's paths, never filters the reported rows.
    fn oracle(&self, name: &str, selection: &str) -> R<Vec<i64>> {
        let mut base = format!("/v1/timeline?level={selection}&limit=100");
        for (key, value) in ["after_seq", "before_seq", "watermark"]
            .into_iter()
            .zip(self.bounds)
        {
            if let Some(value) = value {
                base.push_str(&format!("&{key}={value}"));
            }
        }
        let mut path = base.clone();
        let mut seqs = Vec::new();
        let end = std::time::Instant::now() + WAIT;
        for index in 0.. {
            assert!(std::time::Instant::now() < end, "cursor chain did not end");
            let reply = shared(self.runtime.block_on(f13::get(self.host()?, &path)))?;
            std::fs::write(self.evidence.join(format!("{name}-{index}.path")), &path)?;
            std::fs::write(
                self.evidence.join(format!("{name}-{index}.json")),
                &reply.body,
            )?;
            assert_eq!(reply.status, 200, "{path}");
            let page = shared(reply.json())?;
            if let Some(h) = self.bounds[2] {
                assert_eq!(page["watermark"], h);
            }
            seqs.extend(f13::seqs_of(page["items"].as_array().ok_or("items")?));
            if page["next_cursor"].is_null() {
                break;
            }
            path = format!(
                "{base}&cursor={}",
                f13::url_encode(page["next_cursor"].as_str().ok_or("cursor")?)
            );
        }
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));
        Ok(seqs)
    }

    fn rows(&self, name: &str, screen: &str) -> R<Vec<i64>> {
        std::fs::write(self.evidence.join(format!("{name}.cells")), screen)?;
        assert!(
            !screen.contains("stale") && !screen.contains("Timeline:"),
            "{name}: {screen}"
        );
        if self.bounds == ALL {
            assert!(!screen.contains("范围 >"), "{screen}");
        } else {
            let [a, b, h] = self
                .bounds
                .map(|n| n.map_or_else(|| "-".into(), |v| v.to_string()));
            assert!(
                screen.contains(&format!("范围 >{a} <{b} H={h}  G 清除")),
                "{name}: {screen}"
            );
        }
        screen
            .lines()
            .filter_map(|line| {
                line.strip_prefix("> #")
                    .or_else(|| line.strip_prefix("  #"))
            })
            .map(|row| Ok(row.split_whitespace().next().ok_or("seq")?.parse()?))
            .collect()
    }

    fn check(&self, name: &str, level: &str, screen: &str) -> R<Vec<i64>> {
        let expected = self.oracle(name, level)?;
        let got = self.rows(name, screen)?;
        assert_eq!(got, expected, "{name}: {screen}");
        if expected.is_empty() {
            assert!(screen.contains("范围内无匹配"), "{screen}");
        }
        eprintln!(
            "{name}: PTY {} = host {} {got:?}",
            got.len(),
            expected.len()
        );
        Ok(got)
    }

    fn append(&self, n: usize) -> R<i64> {
        // A known Project kind commits one seq. F13's unknown event also
        // generates a separate index diagnostic beyond its watermark.
        shared(self.runtime.block_on(f13::commit_event(
            self.host()?,
            &format!("range/{n}"),
            None,
            hoh_core::kinds::ProducedEventKind::SpecChanged,
            hoh_core::persistence::spec_changed_payload(
                &format!("cmd-range-{n}"),
                None,
                &self.fixture.spec_id,
                1,
                &self.spec_hash,
                None,
            ),
        )))
    }

    fn close(mut self) -> R {
        self.terminal.send(b"\x03")?;
        self.wait(|s| s.contains("脱离"))?;
        self.terminal.send(b"\r")?;
        assert_eq!(pty::exit_within(&mut self.child, WAIT)?.code(), Some(0));
        Ok(())
    }
}

#[test]
fn test_013_01_range_f13_membership_and_adjacent_bounds() -> R {
    let mut s = Scene::open("f13", 32, 120, false)?;
    let l = s.fixture.after;
    let h = l + 12;
    assert_eq!(s.fixture.seqs, (l + 1..=h).collect::<Vec<_>>());
    let screen = s.set([Some(l), None, Some(h)])?;
    let mut level = "project".to_owned();
    let check = |s: &Scene, name: &str, level: &str, screen: &str, table: &[usize]| -> R {
        assert_eq!(
            s.check(name, level, screen)?,
            f13::pick(&s.fixture.seqs, table)
        );
        Ok(())
    };
    check(&s, "P", &level, &screen, &[1, 5, 7, 8, 9, 10, 12])?;
    for (key, name, r2, agent, table) in [
        (b'i', "I1", false, false, &[2, 5, 6, 7, 8, 9][..]),
        (b'r', "I2", true, false, &[12][..]),
        (b'a', "A2", true, true, &[11][..]),
        (b'r', "A1", false, true, &[3, 4][..]),
    ] {
        let run = if r2 { &s.fixture.r2 } else { &s.fixture.r1 };
        let id = if agent {
            name.to_owned()
        } else {
            hoh_core::ids::child_id(run, "iteration/1")
        };
        let kind = if agent { "agent" } else { "iteration" };
        let param = if agent { "attempt_id" } else { "iteration_id" };
        level = format!(
            "{kind}&run_id={}&{param}={}",
            f13::url_encode(run),
            f13::url_encode(&id)
        );
        let screen = s.key(&[key])?;
        assert!(screen.contains(&id), "{screen}");
        check(&s, name, &level, &screen, table)?;
    }
    let screen = s.key(b"p")?;
    check(&s, "P-again", "project", &screen, &[1, 5, 7, 8, 9, 10, 12])?;
    // L+8 is present at Project. Its two neighbours L+7 and L+9 are too.
    for (field, verb) in ["after", "before", "watermark"].into_iter().enumerate() {
        for n in 7..=9 {
            let mut bounds = [Some(l), None, Some(h)];
            bounds[field] = Some(l + n);
            let screen = s.set(bounds)?;
            let got = s.check(&format!("{verb}-{n}"), "project", &screen)?;
            assert_eq!(
                got.contains(&(l + 8)),
                match field {
                    0 => n < 8,
                    1 => n > 8,
                    _ => n >= 8,
                }
            );
        }
    }
    let screen = s.set([Some(h), None, Some(h)])?;
    s.check("empty", "project", &screen)?;
    s.close()
}

#[test]
fn test_013_01_range_pages_both_ways_and_whole_list() -> R {
    // One full 100-item page fits in the viewport, including the header.
    let mut s = Scene::open("pages", 132, 180, false)?;
    let h = s.host()?.store().reader()?.max_seq()?;
    let mut last = h;
    for i in 1..=125 {
        last = s.append(i)?;
    }
    assert_eq!(last, h + 125);
    s.wait(|screen| screen.contains(&format!("> #{last} ")))?;
    let screen = s.set([Some(h + 2), Some(last), Some(last)])?;
    let all = s.oracle("bounded", "project")?;
    assert_eq!(all, (h + 3..last).collect::<Vec<_>>());
    let newest = s.rows("newest", &screen)?;
    assert_eq!(newest, &all[all.len() - 100..]);
    let screen = s.key(b"\x1b[5~")?;
    let oldest = s.rows("older", &screen)?;
    let screen = s.key(b"\x1b[6~")?;
    let again = s.rows("newer", &screen)?;
    assert_eq!([oldest.as_slice(), newest.as_slice()].concat(), all);
    assert_eq!([oldest.as_slice(), again.as_slice()].concat(), all);
    eprintln!(
        "both directions: {} + {} = {} host rows",
        oldest.len(),
        again.len(),
        all.len()
    );
    let screen = s.clear()?;
    let whole = s.oracle("whole", "project")?;
    assert_eq!(whole.last(), Some(&last));
    assert!(whole.len() > all.len() && whole.len() < 200);
    let tail = s.rows("whole-tail", &screen)?;
    let screen = s.key(b"\x1b[5~")?;
    let head = s.rows("whole-head", &screen)?;
    assert_eq!([head.as_slice(), tail.as_slice()].concat(), whole);
    eprintln!(
        "cleared: {} + {} = {} host rows",
        head.len(),
        tail.len(),
        whole.len()
    );
    s.close()
}

#[test]
fn test_013_01_range_reconnect_restart_and_live_commits() -> R {
    let mut s = Scene::open("restart", 48, 80, true)?;
    let l = s.fixture.after;
    let h = l + 12;
    let screen = s.set([Some(l), None, Some(h)])?;
    let first = s.check("before", "project", &screen)?;
    let anchor = screen
        .lines()
        .find(|r| r.starts_with("锚 "))
        .ok_or("anchor")?
        .to_owned();
    // A refused watermark must leave the former selection in place and
    // show the actual host's reason even on an 80-column frame.
    let refused = s.set([Some(l), None, Some(999)])?;
    let bad = format!("/v1/timeline?level=project&after_seq={l}&watermark=999&limit=100");
    let reply = shared(s.runtime.block_on(f13::get(s.host()?, &bad)))?;
    std::fs::write(s.evidence.join("invalid.path"), bad)?;
    std::fs::write(s.evidence.join("invalid.json"), &reply.body)?;
    std::fs::write(s.evidence.join("invalid.cells"), &refused)?;
    assert_eq!(reply.status, 400);
    let doc = shared(reply.json())?;
    assert_eq!(doc["code"], "QUERY_INVALID");
    let reason = doc["message"].as_str().ok_or("refusal reason")?;
    assert!(
        !reason.is_empty() && refused.contains(reason),
        "{reason}: {refused}"
    );
    s.bounds = [Some(l), None, Some(h)];
    assert_eq!(s.check("retained", "project", &refused)?, first);
    assert!(refused.contains(&anchor));
    let next = s.host()?.store().reader()?.max_seq()? + 1;
    assert_eq!(s.append(1)?, next);
    s.wait(|screen| screen.contains("stale"))?;
    let (n, _) = s.load()?;
    std::fs::remove_file(s.project.root().join(".hoh/range-link"))?;
    let screen = s.settled_after(n)?;
    assert_eq!(s.check("reconnected", "project", &screen)?, first);
    assert!(screen.contains(&anchor));
    assert!(s.runtime.block_on(s.host.take().ok_or("host")?.shutdown()));
    s.wait(|screen| screen.contains("stale"))?;
    let (n, _) = s.load()?;
    s.host = Some(shared(
        s.runtime.block_on(f13::start_host(&s.project.root())),
    )?);
    let screen = s.settled_after(n)?;
    assert_eq!(s.check("restarted", "project", &screen)?, first);
    assert!(screen.contains(&anchor));
    let now = s.host()?.store().reader()?.max_seq()?;
    let screen = s.set([Some(l), Some(now + 2), None])?;
    s.check("open", "project", &screen)?;
    let inside = s.append(2)?;
    assert_eq!(inside, now + 1);
    let screen = s.wait(|s| s.contains(&format!("> #{inside} ")))?;
    let seen = s.check("inside", "project", &screen)?;
    assert!(seen.contains(&inside));
    let (n, _) = s.load()?;
    let outside = s.append(3)?;
    assert_eq!(outside, now + 2);
    let screen = s.settled_after(n)?;
    assert_eq!(s.check("outside", "project", &screen)?, seen);
    let screen = s.clear()?;
    let whole = s.check("cleared", "project", &screen)?;
    assert!(whole.contains(&outside) && whole.contains(&next) && whole[0] <= l);
    s.close()
}
