//! `hoh doctor` (REQ-006; ADR-015): what is installed, whether HoH can drive it, and what is known about each login,
//! without a model call unless `--live` is given. It never reads credential files or credential variables and never
//! shows a status command's output, only its conclusion. Every external command has a 20 s limit and runs in its own
//! process group; the agents and tools are probed in parallel. The exit code is 3 if a required item is not installed,
//! incompatible or has no login, else 0, which does not mean logged in.

mod assess;
mod live;
mod report;
#[cfg(test)]
mod tests;

use hoh_agents::compat::{Agent, CompatManifest};
use hoh_agents::probe::{self, ProbeEnv, RunLog};
use report::{AgentItem, Auth, HohDir, Plugin, Protocol, Report, Runtime, Summary, Tool};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// The limit of each external command (REQ-006).
const TIMEOUT: Duration = Duration::from_secs(20);

/// The project's plugin set (REQ-048..050).
const PLUGINS: &str = include_str!("../../../config/plugins.json");

/// The stated limits of an attempt's termination proof, in every mode (REQ-043 decision 3, CR-012; the owner accepted
/// them on 2026-11-08).
const TRACKING_LIMITS: &str = "终结证明只覆盖 Attempt 自己的进程：它的 cgroup（受委托时）、进程组和继承的环境标记。\
同一用户的进程把工作交给 Attempt 之外早已运行的服务（systemd --user、HoH 之外启动的 tmux server、cron、ssh localhost），\
或迁出 cgroup、脱离进程组后隐藏标记或躲开尽力的 /proc 扫描，或篡改 host 本身（改写它的数据库与文件，\
在自己持有 CAP_SYS_ADMIN 的命名空间里重新启动它并伪造 /proc 与 cgroup 的视图）时，无法归属，\
可能在 Attempt 结束、写者租约释放后继续写（REQ-043 决定 3，CR-012、CR-013）";

// doctor's own processes, the same kind of limit (docs/adr/ADR-031.md, 设计修正 2, B, which asks for it here): at every
// exit doctor kills every descendant it finds alive (it is their subreaper, so one a probe or a live turn's agent set
// apart and orphaned is found too). Not covered: work a probe or a live turn handed to a same-user service already
// running (`systemd --user`, a tmux server started before). Conversely, a user daemon a probe happened to start
// (gpg-agent, ssh's ControlPersist master, git credential-cache) is doctor's descendant and is killed with it.

/// The compat manifest of the project, if there is a readable one (ADR-015 decision 2); a warning otherwise.
fn manifest(project: &Path) -> (Option<CompatManifest>, Option<String>) {
    let path = project.join(".hoh/compat-manifest.json");
    match std::fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, None),
        Err(e) => (
            None,
            Some(format!(
                "compat manifest 无法读取（{}）：{e}",
                path.display()
            )),
        ),
        Ok(bytes) => match serde_json::from_slice::<CompatManifest>(&bytes) {
            Ok(m) => (Some(m), None),
            Err(e) => (
                None,
                Some(format!(
                    "compat manifest 无法解析（{}）：{e}",
                    path.display()
                )),
            ),
        },
    }
}

/// `<tool> --version`'s first line; `minimum` (major, minor) for node.
fn tool(name: &str, env: &ProbeEnv, minimum: Option<(u64, u64)>) -> Tool {
    let Some(path) = probe::find_on_path(name, &env.path) else {
        return Tool {
            installed: false,
            path: None,
            version: None,
            protocol: Protocol::Unknown,
            detail: Some(format!("{name} 未安装")),
        };
    };
    // Only a version known to be too old is incompatible; one that cannot be read is unknown (M1T07R-03).
    let (version, unread) = match probe::run_status(
        &path,
        &["--version"],
        env,
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    ) {
        Ok(out) if out.status.success() => (
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .map(str::to_owned),
            format!("{name} --version 没有给出版本"),
        ),
        Ok(out) => (None, format!("{name} --version 以 {} 结束", out.status)),
        Err(e) => (
            None,
            assess::unfinished(&format!("{name} --version"), &e)
                .unwrap_or_else(|| format!("{name} --version 无法运行：{e}")),
        ),
    };
    let (protocol, detail) = match (minimum, version.as_deref()) {
        (_, None) => (Protocol::Unknown, Some(unread)),
        (None, Some(_)) => (Protocol::Compatible, None),
        (Some((major, minor)), Some(v)) => {
            let mut parts = v
                .trim_start_matches('v')
                .split('.')
                .map(|p| p.parse::<u64>().ok());
            match (parts.next().flatten(), parts.next().flatten()) {
                (Some(a), Some(b)) if (a, b) >= (major, minor) => (
                    Protocol::Compatible,
                    Some(format!("需要 ≥ {major}.{minor}")),
                ),
                (Some(_), Some(_)) => (
                    Protocol::Incompatible,
                    Some(format!("需要 ≥ {major}.{minor}（pi 需要）")),
                ),
                _ => (Protocol::Unknown, Some(format!("无法从 {v:?} 读出版本"))),
            }
        }
    };
    Tool {
        installed: true,
        path: Some(path.display().to_string()),
        version,
        protocol,
        detail,
    }
}

/// The three plugins and whether `pi list --no-approve` lists them (ADR-015 decision 6).
fn plugins(pi: Option<&str>, env: &ProbeEnv) -> Vec<Plugin> {
    let listed = pi.and_then(|launcher| {
        probe::run_status(
            Path::new(launcher),
            &["list", "--no-approve"],
            env,
            hoh_agents::process::InheritedHoh::AgentKeepOnly(hoh_agents::process::AGENT_HOH_KEEP),
        )
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        })
    });
    let config: Value = serde_json::from_str(PLUGINS).unwrap_or(Value::Null);
    config["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let package = p["package"].as_str().unwrap_or_default().to_owned();
            Plugin {
                id: p["id"].as_str().unwrap_or_default().to_owned(),
                listed: listed
                    .as_ref()
                    .map(|text| !package.is_empty() && text.contains(&package)),
                package,
                version: p["version"].as_str().map(str::to_owned),
                runtime: "unknown",
            }
        })
        .collect()
}

/// The project's `.hoh/`: a directory that can be written, or nothing yet in a project that can be (M1T07R-06). A
/// file, or a link that leads nowhere or to a file, in its place cannot hold the project's state.
fn hoh_dir(project: &Path) -> HohDir {
    let path = project.join(".hoh");
    let writable = |dir: &Path| rustix::fs::access(dir, rustix::fs::Access::WRITE_OK).is_ok();
    let (exists, ok, detail) = match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, writable(project), None),
        Err(e) => (true, false, Some(format!("无法查看：{e}"))),
        Ok(_) => match std::fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => (true, writable(&path), None),
            Ok(_) => (
                true,
                false,
                Some("这里是文件，不是目录；移走它后 HoH 才能保存状态".to_owned()),
            ),
            Err(_) => (
                true,
                false,
                Some("这里是指向不存在位置的符号链接；移走它后 HoH 才能保存状态".to_owned()),
            ),
        },
    };
    HohDir {
        path: path.display().to_string(),
        exists,
        writable: ok,
        detail,
    }
}

/// The summary and exit code (REQ-006): 3 if a required item is not installed, is incompatible or has no login.
fn summary(
    agents: &BTreeMap<&'static str, AgentItem>,
    runtime: &Runtime,
    mut warnings: Vec<String>,
) -> Summary {
    let mut blocking = Vec::new();
    let mut unverified = Vec::new();
    for (name, item) in agents {
        if !item.installed {
            blocking.push(format!("{name} 未安装"));
        }
        if item.protocol == Protocol::Incompatible {
            blocking.push(format!("{name} protocol=incompatible"));
        }
        if item.auth_check == Auth::Missing {
            blocking.push(format!("{name} 未登录"));
        }
        if item.installed
            && (matches!(item.auth_check, Auth::Unknown | Auth::NotVerified)
                || item.protocol == Protocol::Unknown)
        {
            unverified.push((*name).to_owned());
        }
    }
    for (name, t) in [("git", &runtime.git), ("node", &runtime.node)] {
        if !t.installed {
            blocking.push(format!("{name} 未安装"));
        } else if t.protocol == Protocol::Incompatible {
            blocking.push(format!(
                "{name} protocol=incompatible（{}）",
                t.detail.as_deref().unwrap_or("版本不符")
            ));
        } else if t.protocol == Protocol::Unknown {
            warnings.push(format!(
                "{name} 的版本未能确认：{}",
                t.detail.as_deref().unwrap_or("原因未知")
            ));
        }
    }
    if !runtime.project_hoh.writable {
        warnings.push(format!(
            "{} 不可写：HoH 无法保存本项目的状态{}",
            runtime.project_hoh.path,
            runtime
                .project_hoh
                .detail
                .as_deref()
                .map(|d| format!("（{d}）"))
                .unwrap_or_default()
        ));
    }
    if runtime.pi_plugins.iter().any(|p| p.listed == Some(false)) {
        warnings.push(
            "有 Pi 插件未被 pi list --no-approve 列出（项目本地安装不在其中）；插件可降级，不影响退出码".to_owned(),
        );
    }
    let exit_code = if blocking.is_empty() { 0 } else { 3 };
    Summary {
        blocking,
        unverified,
        warnings,
        exit_code,
    }
}

/// The project's host (ADR-015 decision 7): running or not, how its attempts' processes are tracked and whether systemd
/// supervises it, with the proof's limits; and the warnings that go with it.
fn host_check(project: &Path, env: &ProbeEnv) -> (Value, Vec<String>) {
    let mut warnings = Vec::new();
    // How the project's host tracks its attempts' processes (docs/adr/ADR-021.md decision 8d, CR-011): a running
    // host's own record; with none running, what the check before a start finds, not verified (M2T06R-402).
    let running = crate::client::running(project).and_then(|_| {
        std::fs::read_to_string(project.join(".hoh/host.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    });
    let running_record = running.is_some();
    let tracking = match running {
        Some(record) => {
            let mode = record["process_tracking"]
                .as_str()
                .unwrap_or("unknown")
                .to_owned();
            let why = record["process_tracking_reason"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if mode != "cgroup" {
                warnings.push(format!(
                    "进程跟踪降级：运行中的 host {why}；它按 /proc 尽力跟踪 Attempt 的组外进程（tracking: proc，对蓄意躲避的进程不成立，CR-011）"
                ));
            }
            // Whether systemd restarts it after a crash (docs/adr/ADR-023.md decision 7): its own record.
            let supervision = match record["supervisor"].as_str() {
                Some(unit) => format!("由 systemd 用户 unit {unit} 托管，崩溃后由 systemd 重启"),
                None => {
                    let why = record["supervision_reason"]
                        .as_str()
                        .unwrap_or("not started by its systemd unit");
                    warnings.push(format!(
                        "运行中的 host 不由其 systemd unit 托管（{why}）：它崩溃后不会自动重启，下次 hoh 调用时才再拉起"
                    ));
                    why.to_owned()
                }
            };
            json!({"state": "running",
                "detail": format!("运行中的 host（pid {}）", record["pid"].as_u64().unwrap_or_default()),
                "process_tracking": mode, "process_tracking_detail": why,
                "supervisor": record["supervisor"], "supervision_detail": supervision})
        }
        None => match crate::client::delegated_scope(env) {
            Ok(_) => json!({"process_tracking": "unverified",
                "process_tracking_detail": "没有运行中的 host；用户级 systemd 管理器可达、用户已开启 linger、有 systemd-run，下次启动的 host 预计在受委托的 cgroup 中运行（未经验证）"}),
            Err(why) => {
                warnings.push(format!(
                    "进程跟踪将降级：{why}；下次启动的 host 将按 /proc 尽力跟踪 Attempt 的组外进程（tracking: proc，对蓄意躲避的进程不成立，CR-011）"
                ));
                json!({"process_tracking": "proc", "process_tracking_detail": why})
            }
        },
    };
    // With no host running, whether the next one would be started as its unit (decision 6's checks, not verified).
    let tracking = match (tracking, running_record) {
        (mut tracking, false) => {
            let supervision = match crate::client::unit_for(project, env) {
                Ok(unit) => json!({"supervisor": unit.name,
                    "supervision_detail": "没有运行中的 host；已安装的 hoh 将以其 systemd 用户 unit 拉起 host，崩溃后由 systemd 重启（未经验证）"}),
                Err(why) => {
                    warnings.push(format!(
                        "下次拉起的 host 将不由其 systemd unit 托管（{why}）：它崩溃后不会自动重启，下次 hoh 调用时才再拉起"
                    ));
                    json!({"supervisor": null, "supervision_detail": why})
                }
            };
            if let (Some(tracking), Some(supervision)) =
                (tracking.as_object_mut(), supervision.as_object())
            {
                tracking.extend(supervision.clone());
            }
            tracking
        }
        (tracking, true) => tracking,
    };
    let mut host = json!({"state": "not_running", "detail": "没有运行中的 host",
        "process_tracking_limits": TRACKING_LIMITS});
    if let (Some(host), Some(tracking)) = (host.as_object_mut(), tracking.as_object()) {
        host.extend(tracking.clone());
    }
    (host, warnings)
}

/// Everything, with the live checks if `live`.
fn examine(project: &Path, live: bool) -> Report {
    let log: RunLog = RunLog::default();
    let env = ProbeEnv {
        path: std::env::var_os("PATH").unwrap_or_default(),
        fixture_root: None,
        timeout: TIMEOUT,
        log: Some(log.clone()),
        // One limit for all commands, also those run one after another (M1T07R-02).
        deadline: Some(Instant::now() + TIMEOUT),
        // Every command it starts (its probes, the live turns' agents, the scratch store's WAL probe) goes through the
        // client's start gate: a signal's stop kills and reaps them (docs/adr/ADR-031.md, 设计修正 2, A).
        cancel: None,
        spawner: crate::signals::spawner(),
    };
    let (manifest, warning) = manifest(project);
    let mut warnings: Vec<String> = warning.into_iter().collect();
    let (mut agents, git, node, pi_plugins, (host, host_warnings)) = std::thread::scope(|scope| {
        // The check before a host's start from the start, beside the agents: what an agent takes (a large binary's
        // hash) cannot use up its time, and it takes at most its own bounds (package G2, docs/adr/ADR-015.md note).
        let host = scope.spawn(|| host_check(project, &env));
        let probe_agent = |agent: Agent| {
            let env = &env;
            let manifest = manifest.as_ref();
            scope.spawn(move || assess::agent(agent, env, manifest))
        };
        let codex = probe_agent(Agent::Codex);
        let claude = probe_agent(Agent::Claude);
        let pi = probe_agent(Agent::Pi);
        // Alongside pi's probe, not after it (M1T07R-02).
        let pi_plugins = scope.spawn(|| {
            let launcher = probe::find_on_path("pi", &env.path);
            plugins(launcher.as_deref().and_then(Path::to_str), &env)
        });
        let git = scope.spawn(|| tool("git", &env, None));
        let node = scope.spawn(|| tool("node", &env, Some((22, 19))));
        let lost = |what: &str| AgentItem::missing(format!("{what} 的探测线程异常结束"));
        let pi = pi.join().unwrap_or_else(|_| lost("pi"));
        let plugins = pi_plugins.join().unwrap_or_default();
        let gone = |name: &str| Tool {
            installed: false,
            path: None,
            version: None,
            protocol: Protocol::Unknown,
            detail: Some(format!("{name} 的探测线程异常结束")),
        };
        (
            BTreeMap::from([
                ("codex", codex.join().unwrap_or_else(|_| lost("codex"))),
                ("claude", claude.join().unwrap_or_else(|_| lost("claude"))),
                ("pi", pi),
            ]),
            git.join().unwrap_or_else(|_| gone("git")),
            node.join().unwrap_or_else(|_| gone("node")),
            plugins,
            host.join().unwrap_or_else(|_| {
                (
                    json!({"state": "unknown", "detail": "host 的检查线程异常结束",
                        "process_tracking_limits": TRACKING_LIMITS}),
                    Vec::new(),
                )
            }),
        )
    });
    if live {
        // The live turns' preparation gets a limit of its own: the default probes may have used up theirs
        // (M1T07R-07). Each turn itself is bounded by its adapter's deadline.
        let live_env = ProbeEnv {
            deadline: Some(Instant::now() + TIMEOUT),
            ..env.clone()
        };
        match live::check(&mut agents, &live_env) {
            Ok(dir) => warnings.push(format!(
                "live 检查的原始日志与临时 store 保留在 {}",
                dir.display()
            )),
            Err(why) => warnings.push(format!("live 检查没有完成：{why}")),
        }
    }
    warnings.extend(host_warnings);
    let runtime = Runtime {
        git,
        node,
        pi_plugins,
        project_hoh: hoh_dir(project),
        host,
    };
    let summary = summary(&agents, &runtime, warnings);
    let records = log
        .lock()
        .map(|records| records.clone())
        .unwrap_or_default();
    Report {
        schema_version: "1.1",
        mode: if live { "live" } else { "default" },
        agents,
        runtime,
        resources: report::Resources::embedded(),
        summary,
        probes: records.runs,
        hashes: records.hashes,
    }
}

/// Run doctor for `project`; the exit code. Its signal state is registered first and its examination waited for
/// through it: a signal stops and reaps every command and live turn it started and ends it with 143, 130 or 129
/// (docs/adr/ADR-031.md, the client-signal correction's addendum, rule 5). Its exit says only whether the report was
/// written (设计修正 2, D): all of it, none of it (the examination ended by the signal), or not all of it (stdout
/// failed); never rule 2's sentence, never that it stopped anything.
pub fn run(project: &Path, live: bool, json_output: bool) -> u8 {
    let state = match crate::signals::register() {
        Ok(state) => state,
        Err(code) => return code,
    };
    // doctor's stop also kills every process its probes and live turns set apart (docs/adr/ADR-031.md, 设计修正 2, B).
    // Refused, the stop still finds every descendant whose parents live; one orphaned meanwhile goes to init.
    let _ = state.adopt_descendants();
    let dir = project.to_path_buf();
    let report = match state.wait(move || examine(&dir, live)) {
        Ok(report) => report,
        Err(code) => return state.exit(code, "doctor 没有输出报告"),
    };
    let text = if json_output {
        report::json(&report)
    } else {
        report::text(&report)
    };
    let written = {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(text.as_bytes())
            .and_then(|()| stdout.flush())
    };
    // Where a test holds doctor once its report is written (debug builds only).
    crate::debug_hold::at("doctor-written");
    state.exit(
        report.summary.exit_code,
        if written.is_ok() {
            "报告已经写出"
        } else {
            "报告没有完整写出"
        },
    )
}
