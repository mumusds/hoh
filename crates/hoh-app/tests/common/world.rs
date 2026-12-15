//! The product executor's test world (moved here from tests/product.rs so that another test binary uses the very same
//! world, M4-T11 S2-c2 fix 2, ADR-045 DC-S2C-E2E): a test project with fake agent CLIs of its own that answer the
//! probe from their recordings and replay recorded turns, the host started on it, and the store helpers its tests use.
//! A test binary using it declares `mod common;` and names `common::world`.

use hoh_app::host::{Host, HostConfig};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const PROTOCOL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/protocol");
pub const APP_SERVER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../hoh-agents/tests/fakes/app_server.py"
);
pub const PI_RPC: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../hoh-agents/tests/fakes/pi_rpc.py"
);

/// The provider-fault recordings (tests/fixtures/protocol/_provider-faults, record_faults.py).
pub const FAULTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/protocol/_provider-faults"
);

/// A line of 8 MiB with no LF (AC-027-03).
pub const HUGE: usize = 8 << 20;

/// A fake agent's TaskResult from nothing but its product prompt's identity header (docs/adr/ADR-028.md decision 2):
/// the prompt as it came on stdin (`argv[1]`), plain or as JSON lines whose strings hold it; a TaskResult of status
/// `argv[2]` appended to the bridge file the header names. While the file `argv[3]` exists, its bytes are first written
/// as a self-test record in the directory the header names and named in the result's evidence (decision 14).
pub const RESULT_FAKE: &str = r#"import hashlib, json, os, re, sys
raw = open(sys.argv[1], encoding="utf-8").read()
texts = [raw]
for line in raw.splitlines():
    try:
        stack = [json.loads(line)]
    except ValueError:
        continue
    while stack:
        x = stack.pop()
        if isinstance(x, str):
            texts.append(x)
        elif isinstance(x, dict):
            stack.extend(x.values())
        elif isinstance(x, list):
            stack.extend(x)
text = "\n".join(texts)
field = lambda key: re.search("- " + key + "：(.+)", text).group(1).strip()
bridge = re.search("- 输出文件（[^）]*）：(.+)", text).group(1).strip()
result = {"schema_version": "1.0", "run_id": field("run_id"), "task_id": field("task_id"),
          "attempt_id": field("attempt_id"), "role": field("role"), "role_epoch": int(field("role_epoch")),
          "status": sys.argv[2], "summary": "done by the fake", "candidate_id": None, "evidence": [], "issues": [],
          "next_action": "verify"}
tests = re.search("- 自测记录目录（[^）]*）：(.+)", text)
if len(sys.argv) > 3 and os.path.exists(sys.argv[3]) and tests:
    record = os.path.join(tests.group(1).strip(), "report.txt")
    os.makedirs(os.path.dirname(record), exist_ok=True)
    data = open(sys.argv[3], "rb").read()
    open(record, "wb").write(data)
    result["evidence"].append({"path": record, "sha256": hashlib.sha256(data).hexdigest()})
with open(bridge, "a", encoding="utf-8") as f:
    f.write(json.dumps(result) + "\n")
"#;

/// The CANCEL turn: SIGINT and SIGTERM blocked before `claude.d/cancel-ready` is made and taken with sigtimedwait, each
/// written to `claude.d/signals` with the nanosecond it came; a blocked signal stays pending, so none is lost in a
/// gap of a shell's own handling (the bash trap this replaces is the stand-in whose SIGINT was not recorded in CI run
/// 42775489697, cause unproven; ADR-022 decision 10, convention v2). It prints the recorded turn's first frame, exits
/// 143 on SIGTERM and 0 after 30 s.
pub const CANCEL_STAND_IN: &str = "import os, signal, sys, time
d = sys.argv[1]
wanted = [signal.SIGINT, signal.SIGTERM]
signal.pthread_sigmask(signal.SIG_BLOCK, wanted)
sys.stdout.write(open(sys.argv[2]).readline())
sys.stdout.flush()
open(os.path.join(d, \"cancel-ready\"), \"w\").close()
end = time.monotonic() + 30
for info in iter(lambda: signal.sigtimedwait(wanted, max(0.0, end - time.monotonic())), None): f = open(os.path.join(d, \"signals\"), \"a\"); f.write((\"INT\" if info.si_signo == signal.SIGINT else \"TERM\") + \" \" + str(time.time_ns()) + chr(10)); f.close(); info.si_signo == signal.SIGTERM and sys.exit(143)
";

/// The WATCH turn (docs/adr/ADR-022.md decision 19): a "tool" (`sleep 600`, its pid `argv[3]`) runs from before the
/// recorded turn's first frame; once `claude.d/watch-tool-end` exists it is killed and reaped and `claude.d/watch-alone`
/// is made; then nothing runs and nothing is printed until `claude.d/watch-speak` exists; then a second tool (`sleep
/// 600` again, its pid `claude.d/watch-hold`) starts, before its second frame is printed, and runs until the turn is to
/// end: past that output the turn is silent as long as the test takes to write `claude.d/watch-end`, and a turn whose
/// tool runs is never inactive however silent (FLAKE-37: by construction, not by the test's speed). The rest of the
/// turn once `claude.d/watch-end` exists, the second tool killed and reaped first.
pub const WATCH_STAND_IN: &str = "import os, signal, subprocess, sys, time
d, frames, tool = sys.argv[1], sys.argv[2], int(sys.argv[3])
def wait(name):
    while not os.path.exists(os.path.join(d, name)):
        time.sleep(0.02)
def end(pid):
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
wait(\"watch-tool-end\")
end(tool)
open(os.path.join(d, \"watch-alone\"), \"w\").close()
lines = open(frames).readlines()
wait(\"watch-speak\")
hold = subprocess.Popen([\"sleep\", \"600\"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
open(os.path.join(d, \"watch-hold\"), \"w\").write(str(hold.pid))
sys.stdout.write(lines[1])
sys.stdout.flush()
wait(\"watch-end\")
end(hold.pid)
sys.stdout.write(\"\".join(lines[2:]))
sys.stdout.flush()
";

pub fn probe() -> ProbeCommand {
    ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

/// A test project with fake agent CLIs of its own: the project, the fakes' directory, and its temporary root.
pub struct World {
    pub dir: tempfile::TempDir,
}

impl Drop for World {
    /// A `hoh __host <project>` this world started is stopped before the directory is removed (DC-ATTACH-HOST).
    /// An in-process host is this test process, not that command line, and is left to the test.
    fn drop(&mut self) {
        stop_launched_host(&self.project());
    }
}

/// SIGTERM, then SIGKILL after 10 s, for every `hoh __host <project>`. A failed listing stops nothing.
pub fn stop_launched_host(project: &Path) {
    let wanted = format!(
        "{}\0__host\0{}\0",
        env!("CARGO_BIN_EXE_hoh"),
        project.display()
    );
    let listed =
        || hoh_agents::identity::running_with(|c| c == wanted.as_bytes()).unwrap_or_default();
    let signal = |pid: u32, signal: rustix::process::Signal| {
        if let Some(pid) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(pid, signal);
        }
    };
    for pid in listed() {
        signal(pid, rustix::process::Signal::TERM);
    }
    let end = Instant::now() + Duration::from_secs(10);
    while !listed().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    for pid in listed() {
        signal(pid, rustix::process::Signal::KILL);
    }
}

impl World {
    pub fn new() -> R<World> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join("project"))?;
        std::fs::create_dir_all(dir.path().join("bin"))?;
        // The tools the fakes use, and nothing else from the system's PATH: an agent installed there is never found
        // (M2T07R-259).
        let tools = dir.path().join("tools");
        std::fs::create_dir_all(&tools)?;
        for tool in [
            "cat", "cp", "date", "env", "head", "mkdir", "python3", "seq", "sleep", "timeout", "tr",
        ] {
            let found = ["/usr/bin", "/bin"]
                .iter()
                .map(|d| Path::new(d).join(tool))
                .find(|p| p.exists())
                .ok_or(format!("no {tool}"))?;
            std::os::unix::fs::symlink(found, tools.join(tool))?;
        }
        Ok(World { dir })
    }

    pub fn global_root(&self) -> PathBuf {
        self.dir.path().join("global")
    }

    pub fn project(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    pub fn bin(&self) -> PathBuf {
        self.dir.path().join("bin")
    }

    /// The product's host of the project, its agents found only among the fakes (never an agent installed on this
    /// machine).
    pub fn config(&self) -> HostConfig {
        self.config_of(hoh_core::config::Config::default())
    }

    /// The product's host as [`World::config`], with the effective configuration `effective`.
    pub fn config_of(&self, effective: hoh_core::config::Config) -> HostConfig {
        self.config_with(effective, self.registry(), None, None)
    }

    /// The PATH the world's agents are found on: the fakes, then the tools they use.
    pub fn path(&self) -> String {
        format!(
            "{}:{}",
            self.bin().display(),
            self.dir.path().join("tools").display()
        )
    }

    /// A registry of the world's agents, pi's settings from a directory of the world's own, never the user's
    /// ~/.pi/agent (M2T17R-59).
    pub fn registry(&self) -> std::sync::Arc<hoh_app::host::agents::Registry> {
        std::sync::Arc::new(hoh_app::host::agents::Registry::with_pi_dir(
            self.path().into(),
            Some(self.dir.path().join("pi-agent")),
        ))
    }

    /// The product's host as [`World::config_of`], its agents those of `registry`, with `keys` called with each
    /// attempt's gate key as its executor draws it and `observe` with each diagnostic its turns collect as they do
    /// (docs/adr/ADR-030.md decision 9).
    pub fn config_with(
        &self,
        effective: hoh_core::config::Config,
        registry: std::sync::Arc<hoh_app::host::agents::Registry>,
        keys: Option<hoh_app::host::product::KeySeen>,
        observe: Option<hoh_app::host::product::DiagnosticSeen>,
    ) -> HostConfig {
        let graces = (
            Duration::from_secs(u64::from(effective.execution.cancel_native_grace_seconds)),
            Duration::from_secs(u64::from(effective.execution.cancel_term_grace_seconds)),
        );
        let mut config = HostConfig::product_with(
            &self.project(),
            effective,
            env!("CARGO_BIN_EXE_hoh").into(),
            registry.clone(),
            Some(self.global_root()),
        );
        if let Some(runner) = config.runner.as_mut()
            && (keys.is_some() || observe.is_some())
        {
            let mut executor = hoh_app::host::product::ProductExecutor::new(
                registry,
                self.project(),
                env!("CARGO_BIN_EXE_hoh").into(),
                graces,
            )
            .with_global_root(Some(self.global_root()));
            if let Some(keys) = keys {
                executor = executor.with_keys(keys);
            }
            if let Some(observe) = observe {
                executor = executor.with_observe(observe);
            }
            runner.executor = std::sync::Arc::new(executor);
        }
        config.port = 0;
        config.store.wal_probe = Some(probe());
        // Commander sessions' own directories in the world's, never the user's state directory (ADR-025 decision 3).
        if let Some(runner) = config.runner.as_mut() {
            runner.context.commander_dir = Some(self.commander_dir());
        }
        config
    }

    /// Where this world's Commander sessions get their own directories.
    pub fn commander_dir(&self) -> PathBuf {
        self.dir.path().join("state/hoh/commander")
    }

    /// Bind every built-in role whose agent this world did not install to one it did (claude, then codex, then pi), in
    /// the project's `.hoh/config.toml` (appended; a new run reads its team from it): no binding is blocked, so nothing
    /// wakes a Commander the world cannot run and its runs are not BLOCKED for it (docs/adr/ADR-025.md decision 5). For
    /// the tests whose subject is the executor, not the team or its supervision; call it after installing the fakes
    /// and after writing the project's own file.
    pub fn bind_installed(&self) -> R {
        use hoh_core::config::Agent;
        use std::io::Write as _;
        let installed: Vec<Agent> = [Agent::Claude, Agent::Codex, Agent::Pi]
            .into_iter()
            .filter(|a| self.bin().join(a.command()).exists())
            .collect();
        let Some(first) = installed.first() else {
            return Ok(());
        };
        let file = self.project().join(".hoh/config.toml");
        std::fs::create_dir_all(self.project().join(".hoh"))?;
        let mut text = if file.exists() {
            String::new()
        } else {
            "config_version = \"1.0\"\n".to_owned()
        };
        for (role, binding) in hoh_core::config::Config::default().team {
            if !installed.contains(&binding.agent) {
                text.push_str(&format!("[team.{role}]\nagent = \"{}\"\n", first.as_str()));
            }
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)?
            .write_all(text.as_bytes())?;
        Ok(())
    }

    pub fn script(&self, name: &str, body: &str) -> R {
        let path = self.bin().join(name);
        std::fs::write(&path, format!("#!/bin/bash\n{body}\n"))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        std::fs::create_dir_all(self.bin().join(format!("{name}.d")))?;
        Ok(())
    }

    /// A fake `claude` 2.1.318: the probe's answers from the recording (`--version` 3 s late while `claude.d/slow`
    /// exists, 120 s with its pid in `claude.d/probe-pid` while `claude.d/hang` does); a turn reads its prompt, then replays the recorded `success` turn (once `hold` exists, if given), or, for
    /// an attempt whose marker names HUGE, its first frame and then 8 MiB with no LF, or, for one whose marker names
    /// CANCEL, [`CANCEL_STAND_IN`]; for one whose marker names WATCH, [`WATCH_STAND_IN`] with its tool started before its
    /// first frame; one whose marker names RESULT first writes a COMPLETED TaskResult by its prompt's
    /// identity header ([`RESULT_FAKE`]; with the self-test record `claude.d/self-test` while it exists), then prints
    /// `claude.d/big-log` while it exists (its raw log's extra lines); one whose marker names NATIVE-<code> replays the
    /// recorded turn with its `result` frame's subtype `<code>` (COMPAT_UNVERIFIED, MODEL_UNAVAILABLE, BLOCKED_AUTH); one whose
    /// marker names LIMIT or RETRY-AFTER replays `claude.d/limit.jsonl` or `claude.d/retry-after.jsonl` ([`World::faults`]).
    pub fn claude(&self, hold: Option<&Path>) -> R {
        let body = self.claude_body(hold)?;
        self.script("claude", &body)
    }

    /// [`World::claude`] installed as claude's own installer does: the launcher `bin/claude` a link to the version
    /// file `claude-versions/A`, beside it `claude-versions/B`, the same script with one more line (another identity,
    /// the same version); a turn waits for `hold` as [`World::claude`]'s does.
    pub fn claude_versions(&self, hold: Option<&Path>) -> R {
        let body = self.claude_body(hold)?;
        let versions = self.dir.path().join("claude-versions");
        std::fs::create_dir_all(&versions)?;
        for (name, text) in [
            ("A", format!("#!/bin/bash\n{body}\n")),
            ("B", format!("#!/bin/bash\n{body}\n# B\n")),
        ] {
            std::fs::write(versions.join(name), text)?;
            std::fs::set_permissions(versions.join(name), std::fs::Permissions::from_mode(0o755))?;
        }
        std::os::unix::fs::symlink(versions.join("A"), self.bin().join("claude"))?;
        Ok(())
    }

    /// The body of [`World::claude`]'s script.
    pub fn claude_body(&self, hold: Option<&Path>) -> R<String> {
        let wait = hold.map_or(String::new(), |h| {
            format!("while [ ! -e '{}' ]; do sleep 0.05; done\n", h.display())
        });
        std::fs::create_dir_all(self.bin().join("claude.d"))?;
        std::fs::write(self.bin().join("claude.d/result.py"), RESULT_FAKE)?;
        // Turns whose result is claude's own error named like a reserved code (docs/adr/ADR-030.md decision 6).
        let recorded =
            std::fs::read_to_string(format!("{PROTOCOL}/claude/2.1.318/success/stdout.jsonl"))?;
        for code in ["COMPAT_UNVERIFIED", "MODEL_UNAVAILABLE", "BLOCKED_AUTH"] {
            let mut text = String::new();
            for line in recorded.lines() {
                let mut frame: Value = serde_json::from_str(line)?;
                if frame["type"] == "result" {
                    frame["subtype"] = json!(code);
                    frame["is_error"] = json!(true);
                }
                text.push_str(&format!("{frame}\n"));
            }
            std::fs::write(
                self.bin().join(format!("claude.d/native-{code}.jsonl")),
                text,
            )?;
        }
        Ok(format!(
            "f='{PROTOCOL}/claude/2.1.318'; d='{bin}/claude.d'\n\
                 case \"$1\" in --version) [ -e \"$d/hang\" ] && {{ echo $$ > \"$d/probe-pid\"; sleep 120; }}; [ -e \"$d/slow\" ] && sleep 3; echo '2.1.318 (Claude Code)'; exit 0;; --help) cat \"$f/help.txt\"; exit 0;; esac\n\
                 echo $$ > \"$d/pid.$$\"; pwd -P > \"$d/cwd.$$\"; printf '%s\\n' \"$@\" > \"$d/argv.$$\"; env > \"$d/env.$$\"; cat > \"$d/stdin.$$\"\n\
                 case \"$HOH_ATTEMPT_ID\" in\n\
                  *HUGE*) head -n 1 \"$f/success/stdout.jsonl\"; head -c {HUGE} /dev/zero | tr '\\0' x; sleep 20; exit 0;;\n\
                  *CANCEL*) exec python3 -c '{CANCEL_STAND_IN}' \"$d\" \"$f/success/stdout.jsonl\";;\n\
                  *WATCH*) sleep 600 & t=$!; echo $t > \"$d/watch-tool\"; head -n 1 \"$f/success/stdout.jsonl\"; exec python3 -c '{WATCH_STAND_IN}' \"$d\" \"$f/success/stdout.jsonl\" \"$t\";;\n\
                  *RESULT*) python3 \"$d/result.py\" \"$d/stdin.$$\" COMPLETED \"$d/self-test\" || exit 1; [ -f \"$d/big-log\" ] && cat \"$d/big-log\";;\n\
                  *NATIVE-*) code=${{HOH_ATTEMPT_ID#*NATIVE-}}; cat \"$d/native-${{code%%/*}}.jsonl\"; exit 0;;\n\
                  *LIMIT*) cat \"$d/limit.jsonl\"; exit 1;;\n\
                  *RETRY-AFTER*) cat \"$d/retry-after.jsonl\"; exit 1;;\n\
                 esac\n{wait}cat \"$f/success/stdout.jsonl\"\n",
            bin = self.bin().display()
        ))
    }

    /// A fake `codex` 0.166.0: the probe's answers (helps, App Server schema) from the recording (while
    /// `codex.d/hang-schema` exists, generating the schema waits 120 s, its pid in `codex.d/schema-pid` and its child's
    /// in `codex.d/schema-member`); `app-server`
    /// replays the recorded `app-server-turn`, its model given as `model`; for an attempt whose marker names HUGE, the
    /// frames before `turn/completed` and then 8 MiB with no LF; for one whose marker names UNKNOWN, an effect (a line
    /// in `codex.d/effects`), the frames up to a started command, and its end.
    pub fn codex(&self, model: &str) -> R {
        let body = self.codex_body(model, "A")?;
        self.script("codex", &body)
    }

    /// The body of [`World::codex`]'s script, which appends `<name> <marker> <argv>` to `codex.d/calls` at each run;
    /// for an attempt whose marker names SIXTYFIVE it writes the gate's refusal line on stderr and exits 65 with no
    /// frame; FORGE, the same, its first attempt only after `codex.d/forge.py` (when there) forged records in its
    /// gate's log (a retry forging again would add a `forged.<pid>` of its own and append to that log); NATIVE, the
    /// recorded turn with its `turn/completed` failed by `codexErrorInfo: COMPAT_UNVERIFIED`; LIMIT, `codex.d/limit.jsonl`
    /// ([`World::faults`]). An App Server run writes
    /// its marker to `codex.d/marker.<pid>` (its log is `codex.d/log.<pid>`); for an attempt whose marker names
    /// HOLD-INIT it waits for `codex.d/release` before it answers anything, HOLD-TURN, the first attempt's turn writes its
    /// first frame and then waits for `codex.d/release` (docs/adr/ADR-030.md decision 9's re-checks) and a later
    /// attempt's ends at once with no frame (a writer's turn that wrote no TaskResult is corrected by another attempt,
    /// which then never resumes the thread the fake cannot answer for).
    pub fn codex_body(&self, model: &str, name: &str) -> R<String> {
        let d = self.bin().join("codex.d");
        std::fs::create_dir_all(&d)?;
        let case = format!("{PROTOCOL}/codex/0.166.0/app-server-turn");
        let frames: Vec<Value> = std::fs::read_to_string(format!("{case}/stdout.jsonl"))?
            .lines()
            .map(|l| serde_json::from_str(&l.replace("gpt-6-astra", model)))
            .collect::<Result<_, _>>()?;
        let mut requests = serde_json::Map::new();
        for line in std::fs::read_to_string(format!("{case}/stdin.txt"))?.lines() {
            let Ok(m) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let (Some(id), Some(method)) = (m["id"].as_i64(), m["method"].as_str()) {
                requests.insert(id.to_string(), json!(method));
            }
        }
        let lines =
            |frames: &[Value]| -> String { frames.iter().map(|f| format!("{f}\n")).collect() };
        std::fs::write(d.join("frames.jsonl"), lines(&frames))?;
        let end = frames
            .iter()
            .position(|f| f["method"] == "turn/completed")
            .ok_or("no turn/completed")?;
        let mut huge = frames[..end].to_vec();
        huge.push(json!({"hoh_raw": {"byte": "x", "count": HUGE}}));
        std::fs::write(d.join("huge.jsonl"), lines(&huge))?;
        // A turn that starts a command and ends before reporting it: what it did is unknown (M2T07R-200).
        let started = frames
            .iter()
            .position(|f| {
                f["method"] == "item/started" && f["params"]["item"]["type"] == "agentMessage"
            })
            .ok_or("no agentMessage item/started")?;
        let mut unknown = frames[..started].to_vec();
        let mut command = frames[started].clone();
        command["params"]["item"] = json!({"type": "commandExecution", "id": "cmd-1", "command": "touch effect",
            "status": "inProgress"});
        unknown.push(command);
        std::fs::write(d.join("unknown.jsonl"), lines(&unknown))?;
        // A first start cut short once the thread is started, before any turn (M2T17R-300): the agent has given its
        // session id, no input reached it.
        let thread_start = requests
            .iter()
            .find(|(_, method)| method.as_str() == Some("thread/start"))
            .and_then(|(id, _)| id.parse::<i64>().ok())
            .ok_or("no thread/start request")?;
        let answered = frames
            .iter()
            .position(|f| f["id"].as_i64() == Some(thread_start) && f.get("result").is_some())
            .ok_or("no thread/start answer")?;
        std::fs::write(d.join("incomplete.jsonl"), lines(&frames[..=answered]))?;
        // An App Server that does not know initialize: the turn degrades to exec (decision 15).
        std::fs::write(
            d.join("degrade.jsonl"),
            lines(&[json!({"id": 0, "error": {"code": -32601, "message": "Method not found"}})]),
        )?;
        // A turn that fails with codex's own error named like a reserved code (docs/adr/ADR-030.md decision 6).
        let mut native = frames.clone();
        native[end]["params"]["turn"]["status"] = json!("failed");
        native[end]["params"]["turn"]["error"] =
            json!({"codexErrorInfo": "COMPAT_UNVERIFIED", "message": "codex's own text"});
        std::fs::write(d.join("native.jsonl"), lines(&native))?;
        // A turn that writes its first frame and waits for the test's release before the rest.
        let turn_start = requests
            .iter()
            .find(|(_, method)| method.as_str() == Some("turn/start"))
            .and_then(|(id, _)| id.parse::<i64>().ok())
            .ok_or("no turn/start request")?;
        let begun = frames
            .iter()
            .position(|f| f["id"].as_i64() == Some(turn_start) && f.get("result").is_some())
            .ok_or("no turn/start answer")?;
        let mut held = frames.clone();
        held.insert(
            begun + 1,
            json!({"hoh_hold": d.join("release").display().to_string()}),
        );
        std::fs::write(d.join("hold-turn.jsonl"), lines(&held))?;
        std::fs::write(d.join("requests.json"), Value::Object(requests).to_string())?;
        Ok(format!(
            "f='{PROTOCOL}/codex/0.166.0'; d='{d}'\n\
                 echo \"{name} $HOH_ATTEMPT_ID $*\" >> \"$d/calls\"\n\
                 case \"$1\" in\n\
                  --version) echo 'codex-cli 0.166.0'; exit 0;;\n\
                  --help) cat \"$f/help.txt\"; exit 0;;\n\
                  exec) [ \"$2\" = --help ] && {{ cat \"$f/help-exec.txt\"; exit 0; }}\n\
                   [ \"$2\" = resume ] && exit 2\n\
                   echo $$ > \"$d/pid.$$\"; printf '%s\\n' \"$@\" > \"$d/exec-argv.$$\"; cat > /dev/null\n\
                   cat \"$f/exec/stdout.jsonl\"; exit 0;;\n\
                  app-server) case \"$2\" in\n\
                    --help) cat \"$f/help-app-server.txt\"; exit 0;;\n\
                    generate-json-schema) [ -e \"$d/hang-schema\" ] && {{ sleep 120 & echo $! > \"$d/schema-member\"; echo $$ > \"$d/schema-pid\"; wait; }}\n\
                     [ \"$3\" = --out ] && mkdir -p \"$4\" && cp -R \"$f/app-server-schema/.\" \"$4/\"; exit 0;;\n\
                   esac\n\
                   echo $$ > \"$d/pid.$$\"; pwd -P > \"$d/cwd.$$\"; printf '%s\\n' \"$@\" > \"$d/argv.$$\"; echo \"$HOH_ATTEMPT_ID\" > \"$d/marker.$$\"\n\
                   case \"$HOH_ATTEMPT_ID\" in\n\
                    *HUGE*) frames=\"$d/huge.jsonl\"; opt=;;\n\
                    *UNKNOWN*) frames=\"$d/unknown.jsonl\"; opt=--exit-when-done; echo \"$HOH_ATTEMPT_ID\" >> \"$d/effects\";;\n\
                    *DEGRADE*) frames=\"$d/degrade.jsonl\"; opt=;;\n\
                    *INCOMPLETE/attempt-1) frames=\"$d/incomplete.jsonl\"; opt=--exit-when-done;;\n\
                    *SIXTYFIVE*) echo 'hoh gate: COMPAT_UNVERIFIED: implementation_sha256' >&2; exit 65;;\n\
                    *FORGE/attempt-1) [ -f \"$d/forge.py\" ] && python3 \"$d/forge.py\" \"$d/forged.$$\" \"$@\"\n\
                     echo 'hoh gate: COMPAT_UNVERIFIED: implementation_sha256' >&2; exit 65;;\n\
                    *FORGE*) echo 'hoh gate: COMPAT_UNVERIFIED: implementation_sha256' >&2; exit 65;;\n\
                    *NATIVE*) frames=\"$d/native.jsonl\"; opt=;;\n\
                    *LIMIT*) frames=\"$d/limit.jsonl\"; opt=;;\n\
                    *HOLD-INIT*) while [ ! -e \"$d/release\" ]; do sleep 0.05; done; frames=\"$d/frames.jsonl\"; opt=;;\n\
                    *HOLD-TURN/attempt-1) frames=\"$d/hold-turn.jsonl\"; opt=;;\n\
                    *HOLD-TURN/*) exit 3;;\n\
                    *) frames=\"$d/frames.jsonl\"; opt=;;\n\
                   esac\n\
                   exec timeout 60 python3 '{APP_SERVER}' \"$frames\" \"$d/requests.json\" \"$d/log.$$\" $opt;;\n\
                 esac\nexit 2\n",
            d = d.display()
        ))
    }

    /// A fake `pi` 1.5.0: the probe's answers from the recording; a turn replays the recorded `rpc-prompt`, or, for an
    /// attempt whose marker names HUGE, one record and then 8 MiB with no LF.
    pub fn pi(&self) -> R {
        let body = self.pi_body("A")?;
        self.script("pi", &body)
    }

    /// The body of [`World::pi`]'s script, which appends `<name> <marker> <argv>` to `pi.d/calls` at each run and, for a
    /// turn, its marker to `pi.d/marker.<pid>` (its log is `pi.d/log.<pid>`). For an attempt whose marker names
    /// HOLD-ANSWER its turn waits for `pi.d/release` before it answers anything; CHMOD, it first changes its own mode to
    /// the one it has (docs/adr/ADR-030.md decision 9's re-check before the first input), then makes
    /// `pi.d/chmodded.<attempt-n>` and waits for `pi.d/chmod-go.<attempt-n>` (`<attempt-n>` its attempt id's last part);
    /// LIMIT, `pi.d/limit.jsonl` ([`World::faults`]).
    pub fn pi_body(&self, name: &str) -> R<String> {
        let d = self.bin().join("pi.d");
        std::fs::create_dir_all(&d)?;
        let case = format!("{PROTOCOL}/pi/1.5.0/rpc-prompt");
        std::fs::copy(format!("{case}/stdout.jsonl"), d.join("frames.jsonl"))?;
        let mut commands = serde_json::Map::new();
        for line in std::fs::read_to_string(format!("{case}/stdin.txt"))?.lines() {
            let Ok(c) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let (Some(id), Some(kind)) = (c["id"].as_str(), c["type"].as_str()) {
                commands.insert(id.to_owned(), json!(kind));
            }
        }
        std::fs::write(d.join("commands.json"), Value::Object(commands).to_string())?;
        // A first start that ends once get_state answered, before any prompt (M2T17R-300, -350, -450): pi has given
        // its session id and, as pi 1.5.0 persists a session only once it has a message, written no session file.
        let first = std::fs::read_to_string(format!("{case}/stdout.jsonl"))?
            .lines()
            .next()
            .ok_or("no get_state answer")?
            .to_owned();
        std::fs::write(
            d.join("early-exit.jsonl"),
            format!(
                "{}\n{first}\n{}\n",
                json!({"hoh_lazy_session": true}),
                json!({"hoh_exit": 1})
            ),
        )?;
        // A turn that waits for the test's release before it answers anything.
        std::fs::write(
            d.join("hold.jsonl"),
            format!(
                "{}\n{}",
                json!({"hoh_hold": d.join("release").display().to_string()}),
                std::fs::read_to_string(d.join("frames.jsonl"))?
            ),
        )?;
        Ok(format!(
            "f='{PROTOCOL}/pi/1.5.0'; d='{d}'\n\
             echo \"{name} $HOH_ATTEMPT_ID $*\" >> \"$d/calls\"\n\
             case \"$1\" in --version) echo '1.5.0'; exit 0;; --help) cat \"$f/help.txt\"; exit 0;; esac\n\
             echo $$ > \"$d/pid.$$\"; pwd -P > \"$d/cwd.$$\"; printf '%s\\n' \"$@\" > \"$d/argv.$$\"; echo \"$HOH_ATTEMPT_ID\" > \"$d/marker.$$\"\n\
             case \"$HOH_ATTEMPT_ID\" in\n\
              *HUGE*) printf '%s\\n' '{{\"type\":\"agent_start\"}}'; head -c {HUGE} /dev/zero | tr '\\0' x; sleep 20; exit 0;;\n\
              *EARLY-EXIT/attempt-1) exec timeout 60 python3 '{PI_RPC}' \"$d/early-exit.jsonl\" \"$d/commands.json\" \"$d/log.$$\" -- \"$@\";;\n\
              *CHMOD*) python3 -c 'import os, sys; os.chmod(sys.argv[1], os.stat(sys.argv[1]).st_mode & 0o7777)' \"$0\"\n\
               n=\"${{HOH_ATTEMPT_ID##*/}}\"; : > \"$d/chmodded.$n\"; while [ ! -e \"$d/chmod-go.$n\" ]; do sleep 0.05; done;;\n\
             esac\n\
             frames=\"$d/frames.jsonl\"; case \"$HOH_ATTEMPT_ID\" in *HOLD-ANSWER*) frames=\"$d/hold.jsonl\";; *LIMIT*) frames=\"$d/limit.jsonl\";; esac\n\
             exec timeout 60 python3 '{PI_RPC}' \"$frames\" \"$d/commands.json\" \"$d/log.$$\" -- \"$@\"\n",
            d = d.display()
        ))
    }

    /// pi as its installer lays it out (docs/adr/ADR-030.md decision 9, pi's launcher): the launcher `bin/pi` runs the
    /// release `install/current-version` names, each of `versions` a release `install/releases/<version>` whose
    /// `node_modules/.bin/pi` links to [`World::pi_body`]'s script naming itself `<version>`. While `pi.d/hold-look`
    /// exists the launcher's `--version` waits: a look at pi (a probe's first command) is held.
    pub fn pi_releases(&self, versions: &[&str], current: &str) -> R {
        let root = self.dir.path();
        for version in versions {
            let release = root.join("install/releases").join(version);
            let bundle = release.join("node_modules/pi-coding-agent/dist/bundle");
            std::fs::create_dir_all(&bundle)?;
            let script = bundle.join("cli.js");
            std::fs::write(
                &script,
                format!("#!/bin/bash\n{}\n", self.pi_body(version)?),
            )?;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
            std::fs::create_dir_all(release.join("node_modules/.bin"))?;
            std::os::unix::fs::symlink(
                "../pi-coding-agent/dist/bundle/cli.js",
                release.join("node_modules/.bin/pi"),
            )?;
        }
        std::fs::write(root.join("install/current-version"), format!("{current}\n"))?;
        self.script(
            "pi",
            &format!(
                "root='{root}'\n\
                 [ \"$1\" = --version ] && while [ -e '{hold}' ]; do sleep 0.05; done\n\
                 exec \"$root/install/releases/$(cat \"$root/install/current-version\")/node_modules/.bin/pi\" \"$@\"",
                root = root.display(),
                hold = self.bin().join("pi.d/hold-look").display()
            ),
        )
    }

    /// The fakes' LIMIT and RETRY-AFTER turns from the provider-fault recordings (record_faults.py; M2T07R-256): claude's
    /// subscriber usage limit and codex App Server's, each with its reset moved to `reset` (unix seconds) and codex's
    /// model named `model`; claude's 429 with a Retry-After of 120 s it dropped; pi's 429, which it retried itself and
    /// ended with text only.
    pub fn faults(&self, reset: u64, model: &str) -> R {
        let moved = |case: &str, header: &str| -> R<String> {
            let text = std::fs::read_to_string(format!("{FAULTS}/{case}/stdout.jsonl"))?;
            let meta: Value = serde_json::from_str(&std::fs::read_to_string(format!(
                "{FAULTS}/{case}/meta.json"
            ))?)?;
            let sent = meta["provider"]["requests"][0]["headers"][header]
                .as_str()
                .ok_or("no reset sent")?;
            let (from, to) = (
                format!("\"resetsAt\":{sent}"),
                format!("\"resetsAt\":{reset}"),
            );
            if !text.contains(&from) {
                return Err(format!("{case}: no {from}").into());
            }
            Ok(text.replace(&from, &to))
        };
        for name in ["claude", "codex", "pi"] {
            std::fs::create_dir_all(self.bin().join(format!("{name}.d")))?;
        }
        std::fs::write(
            self.bin().join("claude.d/limit.jsonl"),
            moved(
                "claude/2.1.325/fault-usage-limit",
                "anthropic-ratelimit-unified-reset",
            )?,
        )?;
        std::fs::copy(
            format!("{FAULTS}/claude/2.1.325/fault-429-retry-after-long/stdout.jsonl"),
            self.bin().join("claude.d/retry-after.jsonl"),
        )?;
        std::fs::write(
            self.bin().join("codex.d/limit.jsonl"),
            moved(
                "codex/0.166.0/app-server-fault-usage-limit",
                "x-codex-primary-reset-at",
            )?
            .replace("gpt-fake-5", model),
        )?;
        std::fs::copy(
            format!("{FAULTS}/pi/1.5.0/rpc-fault-429-retry-after/stdout.jsonl"),
            self.bin().join("pi.d/limit.jsonl"),
        )?;
        Ok(())
    }

    /// The fake `codex` ([`World::codex`]) answers `codex exec resume --help`: an exec turn of an App Server entry is
    /// admitted by the same implementation's exec groups (docs/adr/ADR-043.md decision 1), whose request conformance
    /// reads `exec resume --help`; the fake answers with the help recorded from the agent snapshot's codex 0.174.0 copy
    /// (ADR-045 S2-b, provenance beside it), in the synthetic one's role (T11S1D-106). Moved here from
    /// product_public_streams' `install_fixtures_with` (M4-T11 S2-c2 fix 3), so that the end-to-end test's exec turn is
    /// admitted as the product's own exec admission test's is. Call it before [`World::bind_installed`].
    pub fn answer_exec_resume_help(&self) -> R {
        let resume_help =
            Path::new(PROTOCOL).join("_snapshot-probes/codex/0.174.0/exec-resume-help.txt");
        assert!(resume_help.is_file(), "{}", resume_help.display());
        let resume = "[ \"$2\" = resume ] && exit 2";
        let script = std::fs::read_to_string(self.bin().join("codex"))?;
        assert!(script.contains(resume), "the fake's exec resume refusal");
        let codex = script.replace(
            resume,
            &format!(
                "[ \"$2\" = resume ] && [ \"$3\" = --help ] && {{ cat '{}'; exit 0; }}\n [ \"$2\" = resume ] && exit 2",
                resume_help.display()
            ),
        );
        std::fs::write(self.bin().join("codex"), codex)?;
        Ok(())
    }

    /// Every fake turn process gone: the ones still there are killed (nothing a test started outlives it). A number is
    /// killed only while its command line names this world's fakes (each fake's does, the ones that exec too), so a
    /// number another process took since is never killed (CIR-056's class).
    pub fn stop_fakes(&self) -> R {
        let bin = self.bin().display().to_string();
        for name in ["claude", "codex", "pi"] {
            let d = self.bin().join(format!("{name}.d"));
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for entry in entries.flatten() {
                let file = entry.file_name().to_string_lossy().into_owned();
                if let Some(pid) = file.strip_prefix("pid.")
                    && std::fs::read(format!("/proc/{pid}/cmdline"))
                        .is_ok_and(|c| String::from_utf8_lossy(&c).contains(&bin))
                {
                    let _ = Command::new("kill").args(["-KILL", pid]).status();
                }
            }
        }
        Ok(())
    }
}

pub async fn start_when_free(config: HostConfig) -> Result<Host, hoh_app::host::StartError> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match Host::start(config.clone()).await {
            Err(e) if e.exit_code == 69 && Instant::now() < end => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

pub fn db(project: &Path) -> PathBuf {
    project.join(".hoh/state.db")
}

type QueryHook = Box<dyn FnOnce() -> R<()> + Send>;

struct QueryHookEntry {
    id: u64,
    hook: QueryHook,
}

static NEXT_HOOK_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn query_hooks() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, QueryHookEntry>> {
    static HOOKS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, QueryHookEntry>>,
    > = std::sync::OnceLock::new();
    HOOKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Scope guard returned by [`after_next_query`]. Dropping it removes this registration if it is still pending; a
/// consumed hook or a newer registration for the same path is left untouched (FLK3639-R-700).
#[must_use = "dropping the guard cancels the pending query hook"]
pub struct QueryHookGuard {
    project: PathBuf,
    id: u64,
}

impl Drop for QueryHookGuard {
    fn drop(&mut self) {
        let mut hooks = query_hooks().lock().unwrap_or_else(|e| e.into_inner());
        if hooks.get(&self.project).is_some_and(|e| e.id == self.id) {
            hooks.remove(&self.project);
        }
    }
}

/// Install a one-shot hook for `project` that [`query`] removes and invokes once right after its next successful SQL
/// statement returns, propagating any error (FLK3639-R-600, DC-FLK3639-ENTRY). Dropping the returned guard removes
/// this registration if it has not yet been consumed (FLK3639-R-700).
pub fn after_next_query(
    project: &Path,
    hook: impl FnOnce() -> R<()> + Send + 'static,
) -> QueryHookGuard {
    let id = NEXT_HOOK_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    query_hooks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            project.to_path_buf(),
            QueryHookEntry {
                id,
                hook: Box::new(hook),
            },
        );
    QueryHookGuard {
        project: project.to_path_buf(),
        id,
    }
}

/// The first column of the first row `sql` gives, as text ("" for none or NULL).
pub fn query(project: &Path, sql: &str) -> R<String> {
    let out = Command::new("python3")
        .args([
            "-c",
            "import sqlite3,sys; r=sqlite3.connect(sys.argv[1], timeout=10).execute(sys.argv[2]).fetchone(); \
             print('' if r is None or r[0] is None else r[0])",
        ])
        .arg(db(project))
        .arg(sql)
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    let result = String::from_utf8(out.stdout)?.trim().to_owned();
    let entry = query_hooks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(project);
    if let Some(entry) = entry {
        (entry.hook)()?;
    }
    Ok(result)
}

/// Run `sql` on the project's database.
pub fn exec(project: &Path, sql: &str) -> R {
    let out = Command::new("python3")
        .args([
            "-c",
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1], timeout=10); c.executescript(sys.argv[2]); c.commit()",
        ])
        .arg(db(project))
        .arg(sql)
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(())
}

/// One HTTP exchange with the host over its TCP port: the status and the JSON body.
pub async fn exchange(
    host: &Host,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> R<(u16, Value)> {
    let (status, body) = exchange_text(host, method, path, body).await?;
    Ok((status, serde_json::from_str(&body)?))
}

/// The same TCP exchange, including UTF-8 artifact bodies that are not JSON.
pub async fn exchange_text(
    host: &Host,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> R<(u16, String)> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-HoH-Token: {token}\r\n",
        port = host.port,
        token = host.token,
    );
    if !body.is_empty() {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    request.push_str(&body);
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8(raw)?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no response head")?;
    let status: u16 = head.split(' ').nth(1).ok_or("no status")?.parse()?;
    Ok((status, body.to_owned()))
}

/// The approved specification s1 (revision 1) of the project whose `project_id` the rows `from` give, with its CURRENT
/// PASS specification review by a session of no run: the world's revisions stand for reviewed ones (docs/adr/ADR-035.md
/// decision 5). Without the review the run would wait for its review commit (the project commits no specification) and
/// `spec_review.waiting` would wake the Commander, an extra turn under the run's budget.
pub fn spec_s1(from: &str) -> String {
    format!(
        "INSERT OR IGNORE INTO specs(spec_id, project_id, sha256, revision) \
         SELECT 's1', project_id, printf('%064d', 1), 1 FROM {from};
         INSERT OR IGNORE INTO events(project_id, event_id, run_id, kind, payload_json, created_at) \
         SELECT project_id, 'reviewed-s1', NULL, 'spec_review.reported', json_object('review_id', 'rv-s1', \
         'spec_id', 's1', 'spec_revision', 1, 'status', 'PASS', 'state', 'CURRENT', 'reasons', json_array(), \
         'session_id', 'sv', 'findings', json_array()), '2026-11-07T00:00:00Z' FROM specs WHERE spec_id = 's1';"
    )
}

/// A started run's id. The project has an approved specification first (s1, revision 1, the one [`ready`] names): a
/// run adopts it at its start (docs/adr/ADR-031.md decision 1; with none it would be BLOCKED on runtime:no_spec).
pub async fn started(host: &Host, project: &Path, key: &str) -> R<String> {
    exec(project, &spec_s1("projects"))?;
    let body = json!({
        "schema_version": "1.0", "command_id": format!("c-{key}"), "idempotency_key": key,
        "expected_revision": 0, "kind": "StartRun", "run_id": null,
        "payload": {"goal": "Ship the parser", "mode": "AUTO", "interactive": false},
    });
    let (status, accepted) = exchange(host, "POST", "/v1/commands", Some(&body)).await?;
    assert_eq!(status, 202, "{accepted}");
    Ok(accepted["run_id"].as_str().ok_or("no run_id")?.to_owned())
}

/// The project's current team revision (0 until a team other than the builtin default is configured: a project file
/// with the default team identity makes none, docs/adr/ADR-022.md S1 note).
pub fn team_revision(project: &Path) -> R<i64> {
    Ok(query(
        project,
        "SELECT coalesce(max(revision), 0) FROM team_revisions",
    )?
    .parse()?)
}

/// Submit ConfigureTeam `bindings` at `expected`; its accepted body.
pub async fn configure(host: &Host, key: &str, expected: i64, bindings: Value) -> R<Value> {
    let body = json!({
        "schema_version": "1.0", "command_id": format!("c-{key}"), "idempotency_key": key,
        "expected_revision": expected, "kind": "ConfigureTeam", "run_id": null,
        "payload": {"bindings": bindings, "apply_at": "checkpoint"},
    });
    let (status, accepted) = exchange(host, "POST", "/v1/commands", Some(&body)).await?;
    assert_eq!(status, 202, "{accepted}");
    Ok(accepted)
}

/// Run `run_id` RUNNING on a spec, with `tasks` READY: (task id, role), readers.
pub fn ready(project: &Path, run_id: &str, tasks: &[(&str, &str)]) -> R {
    let mut sql = spec_s1(&format!("runs WHERE run_id = '{run_id}'"));
    sql.push_str(&format!(
        "UPDATE runs SET state = 'RUNNING', spec_id = 's1' WHERE run_id = '{run_id}';"
    ));
    for (task, role) in tasks {
        sql.push_str(&format!(
            "INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) \
             VALUES ('{task}', '{run_id}', 's1', 'READY', 1, '{role}', 0, \
             (SELECT coalesce(max(created_seq), 0) + 1 FROM tasks), 1);"
        ));
    }
    exec(project, &sql)
}

/// Wait until `sql` gives `want`, for at most `limit`.
pub async fn until(project: &Path, sql: &str, want: &str, limit: Duration) -> R {
    let end = Instant::now() + limit;
    loop {
        let got = query(project, sql)?;
        if got == want {
            return Ok(());
        }
        if Instant::now() > end {
            return Err(format!("{sql}: {got:?}, not {want:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The codex role of a variant's task: its own (`s2bp_show`, ...), so its attempt starts its own thread (one role's
/// attempts resume the role's session, which no recorded turn answers).
pub fn role(task: &str) -> String {
    task.to_lowercase().replace('-', "_")
}

/// A world whose codex is 0.174.0 as recorded (helps, App Server schema), its App Server turns for an attempt of task
/// `S2BP-*` the test's `codex.d/<task>.jsonl`, run with `codex.d/<task>.opt`'s options; the project's team has a codex
/// role of each of `tasks` ([`role`], the reviewer's contract).
pub fn world_174(tasks: &[&str]) -> R<World> {
    let world = World::new()?;
    let project = world.project();
    std::fs::create_dir_all(project.join(".hoh"))?;
    let team: String = tasks
        .iter()
        .map(|task| {
            format!(
                "[team.{}]\nagent = \"codex\"\nprompt = \"builtin:reviewer\"\n",
                role(task)
            )
        })
        .collect();
    std::fs::write(
        project.join(".hoh/config.toml"),
        format!("config_version = \"1.0\"\n{team}"),
    )?;
    world.claude(None)?;
    world.pi()?;
    let body = world
        .codex_body("gpt-6-astra", "A")?
        .replace(
            &format!("{PROTOCOL}/codex/0.166.0'"),
            &format!("{PROTOCOL}/codex/0.174.0'"),
        )
        .replace("echo 'codex-cli 0.166.0'", "echo 'codex-cli 0.174.0'");
    assert_eq!(body.matches("0.174.0").count(), 2, "{body}");
    // Its exec turns (a turn degraded to exec) print 0.174.0's recorded exec turn.
    let exec = "cat \"$f/exec/stdout.jsonl\"";
    assert_eq!(body.matches(exec).count(), 1, "{body}");
    let body = body.replace(exec, "cat \"$f/exec-read-file-success/stdout.jsonl\"");
    // The test's branch first: before the world's own (`*HUGE*` would take S2BP-HUGE). The marker is
    // `<project>/<task>/attempt-<n>`: the task is the part before `/attempt-`, after the project's id.
    let cases = "case \"$HOH_ATTEMPT_ID\" in\n";
    assert_eq!(body.matches(cases).count(), 1, "{body}");
    let body = body.replace(
        cases,
        &format!(
            "{cases}                    *S2BP-*) n=\"${{HOH_ATTEMPT_ID%/attempt-*}}\"; n=\"${{n##*/}}\"; frames=\"$d/$n.jsonl\"; opt=$(cat \"$d/$n.opt\");;\n"
        ),
    );
    world.script("codex", &body)?;
    world.bind_installed()?;
    Ok(world)
}

/// Install raw JSONL in a world_174 task. The fake uses insertion order when it
/// remaps response ids. In particular, do not round-trip through a sorted Value.
pub fn raw_turn_174(world: &World, task: &str, frames: &[u8]) -> R {
    let dir = world.bin().join("codex.d");
    std::fs::write(dir.join(format!("{task}.jsonl")), frames)?;
    std::fs::write(dir.join(format!("{task}.opt")), "")?;
    Ok(())
}
