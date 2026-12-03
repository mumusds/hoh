//! What `hoh doctor` reports, and its two forms: one JSON object on one line, or Chinese text (ADR-015 decision 8).

use hoh_agents::probe::{Hashed, Run};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// Whether HoH can drive a CLI (REQ-006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Compatible,
    /// Only `exec` works (codex without app-server).
    Degraded,
    Incompatible,
    Unknown,
}

/// What is known about a CLI's login (REQ-006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Auth {
    /// Only from `--live`.
    Verified,
    NotVerified,
    Missing,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AgentItem {
    pub installed: bool,
    pub path: Option<String>,
    /// The first line of `--version`, verbatim.
    pub version: Option<String>,
    /// The implementation's sha256 (not the launcher's).
    pub binary_sha256: Option<String>,
    pub protocol: Protocol,
    pub protocol_detail: Option<String>,
    pub auth_check: Auth,
    pub capabilities: BTreeMap<String, Option<bool>>,
    pub remedy: Option<String>,
    /// The Commander's read-only workspace profile on it; none while it is not installed or could not be probed.
    pub read_only: Option<ReadOnly>,
    /// The native public stream of each transport a turn of it can run (docs/adr/ADR-043.md decisions 1 and 5); none
    /// while it is not installed or could not be probed.
    pub public_stream: Vec<PublicStream>,
    /// The live check, with `--live`.
    pub live: Option<Value>,
}

/// The Commander's read-only workspace profile on an agent (docs/adr/ADR-032.md decisions 4 and 7): whether a
/// Commander can run on it here now, as staffing judges it, how that is enforced, what it is made of, and what the
/// profile does not cover.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReadOnly {
    /// Whether `granted` has `read_only_workspace`: its parts together (Kleene), `None` while one cannot be told (so
    /// while the manifest verifies no entry of this version, which then is not staffed at all). A degrade to exec in a
    /// host's run (codex) is that host's fact, which doctor does not see.
    pub workspace: Option<bool>,
    /// `os_sandbox`: codex's own sandbox; `tool_allowlist`: claude's and pi's tool lists in their own process.
    pub enforced_by: &'static str,
    pub parts: ReadOnlyParts,
    /// codex only: this host's check of codex's own read-only sandbox (`confined`, `unconfined`, `unavailable`,
    /// `unknown`).
    pub check: Option<&'static str>,
    /// What it means and what it does not cover (the residuals R1 to R7), in Chinese.
    pub detail: String,
}

/// Whether a turn on one transport may publish native public blocks, as the host's admission judges it for this very
/// implementation and manifest (docs/adr/ADR-043.md decision 1), and why not (decision 5).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PublicStream {
    pub transport: String,
    pub admitted: bool,
    /// The family admitted; none when not admitted.
    pub family: Option<String>,
    /// When not admitted: the family candidates, sorted (docs/adr/ADR-043.md decisions 1 and 3), never the
    /// `_unselected` sentinel; empty when there is none.
    pub candidates: Vec<String>,
    /// When not admitted: the version, transport, family candidates, implementation and suite set hashes, the core
    /// verdict and the failing, NOT_RUN or missing cases.
    pub detail: Option<String>,
}

/// The parts of [`ReadOnly::workspace`] (docs/adr/ADR-032.md decision 4, items 1 to 4).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReadOnlyParts {
    /// The probe rule, from the tested help or schema.
    pub probe: Option<bool>,
    /// The adapter's read-only launch builds on it (codex: on its App Server only).
    pub builder: Option<bool>,
    /// The compat manifest's read_only case for this very version; `None` while no entry of the manifest verifies it.
    pub suite_case: Option<hoh_agents::compat::SuiteStatus>,
    /// codex: this host's check (`check`, `reason`), the registry's function; none for the others and for codex on
    /// exec.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_check: Option<Value>,
}

impl AgentItem {
    pub fn missing(remedy: String) -> AgentItem {
        AgentItem {
            installed: false,
            path: None,
            version: None,
            binary_sha256: None,
            protocol: Protocol::Unknown,
            protocol_detail: None,
            auth_check: Auth::Unknown,
            capabilities: BTreeMap::new(),
            remedy: Some(remedy),
            read_only: None,
            public_stream: Vec::new(),
            live: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tool {
    pub installed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    /// Compatible: a version new enough; incompatible: one known to be too old; unknown: none could be read.
    pub protocol: Protocol,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plugin {
    pub id: String,
    pub package: String,
    pub version: Option<String>,
    /// Listed by `pi list --no-approve`; `None` when that could not be asked.
    pub listed: Option<bool>,
    /// Not measured yet (REQ-006).
    pub runtime: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HohDir {
    pub path: String,
    pub exists: bool,
    /// It can hold the project's state.
    pub writable: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Runtime {
    pub git: Tool,
    pub node: Tool,
    pub pi_plugins: Vec<Plugin>,
    pub project_hoh: HohDir,
    /// M1 has no host (ADR-015 decision 7).
    pub host: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    /// Required items that make the exit code 3.
    pub blocking: Vec<String>,
    /// Agents whose login or protocol is not known to work.
    pub unverified: Vec<String>,
    pub warnings: Vec<String>,
    pub exit_code: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub schema_version: &'static str,
    pub mode: &'static str,
    pub agents: BTreeMap<&'static str, AgentItem>,
    pub runtime: Runtime,
    pub resources: Resources,
    pub summary: Summary,
    /// Every command doctor ran.
    pub probes: Vec<Run>,
    /// Every file doctor hashed for an agent's identity, within its limit (docs/adr/ADR-015.md note of package G2):
    /// not commands, so not among `probes` (decision 5, AC-006-03).
    pub hashes: Vec<Hashed>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Resources {
    pub resource_bundle_version: String,
    pub templates: usize,
    pub skills: usize,
}

impl Resources {
    pub fn embedded() -> Self {
        let paths = hoh_core::objects::RESOURCES.iter().map(|(path, _)| *path);
        Self {
            resource_bundle_version: hoh_core::objects::resource_bundle_version(),
            templates: paths
                .clone()
                .filter(|path| {
                    path.starts_with("resources/templates/")
                        && path.ends_with(".md")
                        && *path != "resources/templates/spec.md"
                })
                .count(),
            skills: paths
                .filter(|path| path.starts_with("resources/skills/") && path.ends_with("/SKILL.md"))
                .count(),
        }
    }
}

/// One JSON object and one LF; U+2028 and U+2029 escaped (REQ-004), by every client output's one serializer
/// (docs/adr/ADR-031.md decision 10).
pub fn json(report: &Report) -> String {
    let text =
        crate::output::json_line(report).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"));
    format!("{text}\n")
}

fn word<T: Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The same report for people.
pub fn text(report: &Report) -> String {
    let mut out = format!(
        "HoH doctor（{}）\n",
        if report.mode == "live" {
            "live：做了最小原生调用"
        } else {
            "默认：不调用模型；退出码 0 只表示没有阻断项，不表示已认证"
        }
    );
    out.push_str(&format!(
        "模板包版本：{}（{} 份文档模板，{} 个 Skill）\n",
        report.resources.resource_bundle_version,
        report.resources.templates,
        report.resources.skills
    ));
    for (name, item) in &report.agents {
        if item.installed {
            out.push_str(&format!(
                "{name:<7} {}  protocol={}  auth={}\n",
                item.version.as_deref().unwrap_or("版本未知"),
                word(item.protocol),
                word(item.auth_check)
            ));
        } else {
            out.push_str(&format!("{name:<7} 未安装\n"));
        }
        if let Some(path) = &item.path {
            out.push_str(&format!("        path={path}\n"));
        }
        if let Some(sha) = &item.binary_sha256 {
            out.push_str(&format!("        binary_sha256={sha}\n"));
        }
        if !item.capabilities.is_empty() {
            let caps: Vec<String> = item
                .capabilities
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{k}={}",
                        v.map_or("unknown", |b| if b { "true" } else { "false" })
                    )
                })
                .collect();
            out.push_str(&format!("        capabilities: {}\n", caps.join(" ")));
        }
        if let Some(read_only) = &item.read_only {
            out.push_str(&format!(
                "        read_only：workspace={} enforced_by={}{}\n        {}\n",
                read_only
                    .workspace
                    .map_or("unknown", |b| if b { "true" } else { "false" }),
                read_only.enforced_by,
                read_only
                    .check
                    .map(|c| format!(" check={c}"))
                    .unwrap_or_default(),
                read_only.detail
            ));
        }
        for stream in &item.public_stream {
            match &stream.detail {
                None => out.push_str(&format!(
                    "        public_stream {}：admitted family={}\n",
                    stream.transport,
                    stream.family.as_deref().unwrap_or("?")
                )),
                Some(detail) => out.push_str(&format!(
                    "        public_stream {}：unsupported\n        {detail}\n",
                    stream.transport
                )),
            }
        }
        if let Some(live) = &item.live {
            out.push_str(&format!(
                "        live：attempt {} {}，原生会话 {}{}\n",
                live["attempt_id"].as_str().unwrap_or("?"),
                live["state"].as_str().unwrap_or("未开始"),
                live["native_session_id"].as_str().unwrap_or("无"),
                live["error"]
                    .as_str()
                    .map(|e| format!("，错误：{e}"))
                    .unwrap_or_default()
            ));
        }
        if let Some(detail) = &item.protocol_detail {
            out.push_str(&format!("        {detail}\n"));
        }
        if let Some(remedy) = &item.remedy {
            out.push_str(&format!("        处理：{remedy}\n"));
        }
    }
    let r = &report.runtime;
    for (name, tool) in [("git", &r.git), ("node", &r.node)] {
        out.push_str(&format!(
            "{name:<7} {}{}\n",
            match (tool.installed, tool.version.as_deref()) {
                (false, _) => "未安装",
                (true, Some(v)) => v,
                (true, None) => "版本未知",
            },
            tool.detail
                .as_deref()
                .map(|d| format!("（{d}）"))
                .unwrap_or_default()
        ));
    }
    for p in &r.pi_plugins {
        let listed = match p.listed {
            Some(true) => "已安装",
            Some(false) => "pi 未列出",
            None => "无法查询",
        };
        out.push_str(&format!(
            "Pi 插件 {}（{}）：{listed}，运行兼容性 {}\n",
            p.id, p.package, p.runtime
        ));
    }
    out.push_str(&format!(
        ".hoh    {}：{}{}\n",
        r.project_hoh.path,
        if r.project_hoh.writable {
            "可写"
        } else {
            "不可写"
        },
        r.project_hoh
            .detail
            .as_deref()
            .map(|d| format!("（{d}）"))
            .unwrap_or_default()
    ));
    // The project's host and how its attempts' processes are tracked, with the proof's limits (ADR-021 decision 8d,
    // CR-012).
    let host = &r.host;
    out.push_str(&format!(
        "host    {}，进程跟踪 {}{}\n",
        if host["state"] == "running" {
            "运行中"
        } else {
            "未运行"
        },
        host["process_tracking"].as_str().unwrap_or("unknown"),
        host["process_tracking_detail"]
            .as_str()
            .map(|d| format!("（{d}）"))
            .unwrap_or_default()
    ));
    if let Some(limits) = host["process_tracking_limits"].as_str() {
        out.push_str(&format!("        {limits}\n"));
    }
    let s = &report.summary;
    if s.blocking.is_empty() {
        out.push_str("结论：没有阻断项");
    } else {
        out.push_str(&format!(
            "结论：{} 个阻断项：{}",
            s.blocking.len(),
            s.blocking.join("；")
        ));
    }
    if !s.unverified.is_empty() {
        out.push_str(&format!("；未验证：{}", s.unverified.join("、")));
    }
    out.push('\n');
    for w in &s.warnings {
        out.push_str(&format!("注意：{w}\n"));
    }
    out
}
