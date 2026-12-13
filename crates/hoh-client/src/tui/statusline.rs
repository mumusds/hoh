//! Responsive factual statusline, Focus details, and Status page formatting (REQ-014, REQ-011; CR-028 §3–4).
//!
//! Pure formatting over a single complete `getRun` response `snapshot` at watermark `H`.
//! Never mixes fragments from different snapshots, never substitutes configured `team[i].model`
//! for `resolved_model`, never renders `0`/`$0`/`0%` for unknown usage/cost, and never adds
//! Run-level `blocked_reason` into the unique `BLOCKED` task count.

use super::icons::{Icon, IconSet};
use super::style::marked;
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation as _;

/// Active Focus identity pinned by the user, passed in only while `View::Focus` has a selected target.
#[derive(Debug, Clone, Copy)]
pub(super) struct FocusId<'a> {
    pub role: &'a str,
    pub agent: &'a str,
    pub epoch: i64,
    pub historical: bool,
}

/// All inputs required to render one frame's factual statusline, Status page, and 1×1 ASCII diagnosis.
#[derive(Debug, Clone, Copy)]
pub(super) struct StatusInput<'a> {
    pub mode_label: &'a str,
    pub mode_plain: &'a str,
    pub level: &'a str,
    pub fields: &'a [String],
    pub snapshot: Option<&'a Value>,
    pub run_label: Option<&'a str>,
    pub last_applied_seq: Option<i64>,
    pub focused: Option<FocusId<'a>>,
    pub now_epoch_secs: Option<u64>,
    /// `ui.icons`: the separators and the ellipsis of the rows (ADR-041 decision 80).
    pub icons: IconSet,
}

const STANDARD_FIELDS: [&str; 4] = ["git", "candidate", "elapsed", "budget"];
const FOCUS_ONLY_FIELDS: [&str; 3] = ["agent", "model", "context"];
const MAX_FACT_LINES: usize = 2;

/// Display cell width matching `app.rs::text_width`.
fn text_width(text: &str) -> usize {
    text.graphemes(true).map(super::editor::cells).sum()
}

/// `(phase, task)` from `projection.ui.task` at getRun's H, falling back to `state` / `unknown`.
pub(super) fn ui_task_and_phase(snapshot: Option<&Value>) -> (&str, &str) {
    let task_obj = snapshot.map(|snap| &snap["projection"]["ui"]["task"]);
    let task = task_obj
        .and_then(|task| task["task_id"].as_str().or_else(|| task.as_str()))
        .unwrap_or("unknown");
    let phase = task_obj
        .and_then(|task| task["phase"].as_str())
        .or_else(|| snapshot.and_then(|snap| snap["state"].as_str()))
        .unwrap_or("unknown");
    (phase, task)
}

/// Sanitize a token for the 1×1 ASCII diagnosis (one ASCII cell per character).
pub(super) fn ascii_token(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_control() {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// Map a committed `projection.activity` state/reason to its Chinese UI label.
pub(super) fn activity_state_label(
    state: Option<&str>,
    reason: Option<&str>,
    role: &str,
    agent: &str,
) -> String {
    match state {
        Some("tool_running") => "工具运行".to_owned(),
        Some("waiting_service") => "等待服务".to_owned(),
        Some("compacting") => "压缩".to_owned(),
        Some("queued") => "排队".to_owned(),
        Some("idle") => "空闲".to_owned(),
        Some("monitoring") => "事件监测中".to_owned(),
        Some("unknown") if reason == Some("process_alive") => "进程存活；活动未知".to_owned(),
        _ => format!("未知（{role}/{agent}，无活动事实）"),
    }
}

fn context_unknown_reason_zh(code: Option<&str>) -> &'static str {
    match code {
        Some("missing_used") => "缺已用量",
        Some("missing_limit") => "缺上下文上限",
        Some("identity_mismatch") => "身份不匹配",
        _ => "未提供用量",
    }
}

fn cost_unknown_reason_zh(code: Option<&str>) -> &'static str {
    match code {
        Some("no_cost_usd") => "底座未提供费用",
        _ => "未提供费用",
    }
}

fn format_usd(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 {
        format!("{usd:.4}")
    } else {
        format!("{usd:.2}")
    }
}

fn find_activity_binding<'a>(snapshot: &'a Value, role: &str, epoch: i64) -> Option<&'a Value> {
    snapshot["projection"]["activity"]["bindings"]
        .as_array()?
        .iter()
        .find(|row| row["role"].as_str() == Some(role) && row["role_epoch"].as_i64() == Some(epoch))
}

fn activity_unavailable(snapshot: &Value) -> Option<&str> {
    snapshot["projection"]["activity"]["unavailable"].as_str()
}

/// Actual resolved model of `binding`, never falling back to configured `projection.team[i].model`.
pub(super) fn resolved_model_label(
    binding: Option<&Value>,
    role: &str,
    agent: &str,
    unavailable: Option<&str>,
) -> String {
    if unavailable == Some("rebuilding") {
        return format!("未知（{role}/{agent}，重建中）");
    }
    if let Some(model) = binding
        .and_then(|b| b["resolved_model"].as_str())
        .filter(|m| !m.is_empty())
    {
        return super::fold::visible(model);
    }
    format!("未知（{role}/{agent}，未提供）")
}

/// Context percentage and tokens when both sides match identity, else explicit unknown with reason.
pub(super) fn context_label(
    binding: Option<&Value>,
    role: &str,
    agent: &str,
    unavailable: Option<&str>,
) -> String {
    if unavailable == Some("rebuilding") {
        return format!("未知（{role}/{agent}，重建中）");
    }
    if let Some(ctx) = binding
        .and_then(|b| b.get("context"))
        .filter(|c| c.is_object())
        && let (Some(used), Some(limit), Some(percent)) = (
            ctx["used"].as_u64(),
            ctx["limit"].as_u64(),
            ctx["percent"].as_u64(),
        )
    {
        return format!("{percent}% ({used}/{limit})");
    }
    let why = context_unknown_reason_zh(binding.and_then(|b| b["context_unknown_reason"].as_str()));
    format!("未知（{role}/{agent}，{why}）")
}

/// Per-binding cost from `projection.activity.cost`, never `$0` or `0` for unknown.
pub(super) fn role_cost_label(activity: &Value, role: &str, epoch: i64, agent: &str) -> String {
    if activity["unavailable"].as_str() == Some("rebuilding") {
        return format!("未知（{role}/{agent}，重建中）");
    }
    if let Some(usd) = activity["cost"]["known"]
        .as_array()
        .and_then(|rows| {
            rows.iter().find(|row| {
                row["role"].as_str() == Some(role) && row["role_epoch"].as_i64() == Some(epoch)
            })
        })
        .and_then(|row| row["cost_usd"].as_f64())
    {
        return format!("${}", format_usd(usd));
    }
    let why = activity["cost"]["missing"]
        .as_array()
        .and_then(|rows| {
            rows.iter().find(|row| {
                row["role"].as_str() == Some(role) && row["role_epoch"].as_i64() == Some(epoch)
            })
        })
        .and_then(|row| row["reason"].as_str());
    format!("未知（{role}/{agent}，{}）", cost_unknown_reason_zh(why))
}

/// Focus detail header lines for the pinned `(role, epoch, agent)`: resolved model, activity state,
/// analysis (beside `tool_running`), last activity time, context, and cost.
pub(super) fn focus_header_lines(snapshot: Option<&Value>, target: FocusId<'_>) -> Vec<String> {
    let Some(snap) = snapshot else {
        return vec![
            format!("模型 未知（{}/{}，未附着）", target.role, target.agent),
            format!("上下文 未知（{}/{}，未附着）", target.role, target.agent),
            format!("费用 未知（{}/{}，未附着）", target.role, target.agent),
        ];
    };
    let activity = &snap["projection"]["activity"];
    if !activity.is_object() {
        return Vec::new();
    }
    let unavail = activity_unavailable(snap);
    let binding = find_activity_binding(snap, target.role, target.epoch);
    if target.historical && binding.is_none() {
        return vec![
            format!("模型 未知（{}/{}，历史）", target.role, target.agent),
            format!("活动 未知（{}/{}，历史）", target.role, target.agent),
            "最近活动 未知".to_owned(),
            format!("上下文 未知（{}/{}，历史）", target.role, target.agent),
            format!("费用 未知（{}/{}，历史）", target.role, target.agent),
        ];
    }
    let mut lines = Vec::new();
    lines.push(format!(
        "模型 {}",
        resolved_model_label(binding, target.role, target.agent, unavail)
    ));
    let state_text = if unavail == Some("rebuilding") {
        format!("未知（{}/{}，重建中）", target.role, target.agent)
    } else {
        activity_state_label(
            binding.and_then(|b| b["state"].as_str()),
            binding.and_then(|b| b["reason"].as_str()),
            target.role,
            target.agent,
        )
    };
    lines.push(format!("活动 {state_text}"));
    if let Some(analysis) = binding
        .and_then(|b| b["analysis"].as_str())
        .filter(|text| !text.is_empty())
    {
        lines.push(format!("分析：{}", super::fold::visible(analysis)));
    }
    let last_at = binding
        .and_then(|b| b["last_activity_at"].as_str())
        .filter(|at| !at.is_empty() && *at != "unknown")
        .map(super::fold::visible)
        .unwrap_or_else(|| "未知".to_owned());
    lines.push(format!("最近活动 {last_at}"));
    lines.push(format!(
        "上下文 {}",
        context_label(binding, target.role, target.agent, unavail)
    ));
    lines.push(format!(
        "费用 {}",
        role_cost_label(activity, target.role, target.epoch, target.agent)
    ));
    lines
}

fn phase_task_token(snap: &Value, fallback_label: Option<&str>) -> String {
    let ui = &snap["projection"]["ui"];
    if ui["index_status"]["state"].as_str() == Some("rebuilding") {
        return "重建中".to_owned();
    }
    let task_id = ui["task"]["task_id"]
        .as_str()
        .or_else(|| ui["task"].as_str());
    let phase = ui["task"]["phase"]
        .as_str()
        .or_else(|| snap["state"].as_str())
        .or(fallback_label)
        .unwrap_or("unknown");
    // The phase is R's state when there is no current task: one of the seven is drawn through the status
    // presentation (`BLOCKED [#]/无`, ADR-041 decision 80).
    let phase = marked(&super::fold::visible(phase));
    match task_id {
        Some(tid) => format!("{phase}/{}", super::fold::visible(tid)),
        None => format!("{phase}/无"),
    }
}

fn requirements_token(snap: &Value) -> String {
    let progress = &snap["projection"]["progress"];
    if !progress.is_object() {
        return "n/m=未知".to_owned();
    }
    if progress["spec_id"].is_null() {
        return "未批准规格 0/0".to_owned();
    }
    let accepted = progress["requirements_accepted"].as_i64().unwrap_or(0);
    let total = progress["requirements_total"].as_i64().unwrap_or(0);
    let degraded = progress["requirements_degraded"].as_i64().unwrap_or(0);
    let rev = progress["spec_revision"].as_i64().unwrap_or(0);
    let added = progress["scope_added"].as_i64().unwrap_or(0);
    let removed = progress["scope_removed"].as_i64().unwrap_or(0);
    let mut out = format!("{accepted}/{total} accepted");
    if degraded > 0 {
        out.push_str(&format!(" degraded={degraded}"));
    }
    if rev > 1 || added > 0 || removed > 0 {
        out.push_str(&format!(" r{rev} +{added}/-{removed}"));
    }
    out
}

fn blocked_issues_token(snap: &Value) -> String {
    let progress = &snap["projection"]["progress"];
    let status = &snap["projection"]["status"];
    match (
        status["blocked_tasks"].as_i64(),
        progress["issues_open"].as_i64(),
        progress["issues_reopened"].as_i64(),
    ) {
        (Some(blocked), Some(open), Some(reopened)) => {
            format!("blocked={blocked} open={open} reopened={reopened}")
        }
        _ => "阻塞/issue=未知".to_owned(),
    }
}

fn git_branch_value(snap: &Value) -> String {
    if let Some(branch) = snap["projection"]["status"]["git_branch"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        return super::fold::visible(branch);
    }
    if let Some(branch) = snap["projection"]["ui"]["run_baseline"]["branch"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        return super::fold::visible(branch);
    }
    if let Some(head) = snap["projection"]["ui"]["run_baseline"]["head"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        let short: String = head.chars().take(8).collect();
        return super::fold::visible(&short);
    }
    "无".to_owned()
}

fn candidate_value(snap: &Value) -> String {
    snap["projection"]["progress"]["candidate_id"]
        .as_str()
        .or_else(|| snap["projection"]["acceptance"]["candidate_id"].as_str())
        .filter(|s| !s.is_empty())
        .map(super::fold::visible)
        .unwrap_or_else(|| "无".to_owned())
}

/// Current wall-clock instant. Under `#[cfg(test)]`, tests may install a deterministic sequence
/// via [`test_clock::install`] so clock-boundary regressions reproduce without sleeping on wall time.
pub(super) fn wall_now() -> std::time::SystemTime {
    #[cfg(test)]
    if let Some(instant) = test_clock::next() {
        return instant;
    }
    std::time::SystemTime::now()
}

/// Current wall-clock time in whole seconds since `UNIX_EPOCH`, captured once per draw cycle.
pub(super) fn now_epoch_secs() -> u64 {
    wall_now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn elapsed_value(snap: &Value, now_epoch_secs: Option<u64>) -> String {
    let Some(started_str) = snap["projection"]["status"]["started_at"].as_str() else {
        return "未知".to_owned();
    };
    let Some(started) = hoh_core::time::parse_rfc3339(started_str) else {
        return "未知".to_owned();
    };
    let now = now_epoch_secs
        .map(|s| std::time::UNIX_EPOCH + std::time::Duration::from_secs(s))
        .unwrap_or_else(wall_now);
    let secs = now.duration_since(started).unwrap_or_default().as_secs();
    if secs >= 3600 {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn format_number(value: &Value) -> String {
    if let Some(i) = value.as_i64() {
        i.to_string()
    } else if let Some(u) = value.as_u64() {
        u.to_string()
    } else if let Some(f) = value.as_f64() {
        if f.fract() == 0.0 && f.abs() < 9.0e15 {
            format!("{}", f as i64)
        } else {
            format!("{f:.2}")
        }
    } else {
        "无".to_owned()
    }
}

fn budget_short_value(snap: &Value) -> String {
    let budget = &snap["projection"]["status"]["budget"];
    if !budget.is_object() {
        return "未知".to_owned();
    }
    if let Some(risk) = budget["risks"].as_array().and_then(|arr| arr.first()) {
        let kind = risk["kind"].as_str().unwrap_or("unknown");
        return format!(
            "风险 {} {}/{}",
            super::fold::visible(kind),
            format_number(&risk["used"]),
            format_number(&risk["limit"]),
        );
    }
    if let Some(caps) = budget["caps"].as_array() {
        for preferred in ["iterations", "usd", "wall_seconds"] {
            if let Some(cap) = caps
                .iter()
                .find(|c| c["kind"].as_str() == Some(preferred) && !c["limit"].is_null())
            {
                return format!(
                    "{preferred} {}/{}",
                    format_number(&cap["used"]),
                    format_number(&cap["limit"]),
                );
            }
        }
    }
    if let Some(deadline) = budget["deadline_at"].as_str().filter(|s| !s.is_empty()) {
        return format!("deadline {}", super::fold::visible(deadline));
    }
    "无上限".to_owned()
}

fn optional_token(field: &str, input: &StatusInput<'_>, snap: &Value) -> Option<String> {
    match field {
        "git" => Some(format!("git {}", git_branch_value(snap))),
        "candidate" => Some(format!("candidate {}", candidate_value(snap))),
        "elapsed" => Some(format!(
            "elapsed {}",
            elapsed_value(snap, input.now_epoch_secs)
        )),
        "budget" => Some(format!("budget {}", budget_short_value(snap))),
        "agent" => {
            let f = input.focused?;
            Some(format!("agent {}/{}", f.role, f.agent))
        }
        "model" => {
            let f = input.focused?;
            let unavail = activity_unavailable(snap);
            let binding = find_activity_binding(snap, f.role, f.epoch);
            let shown = if f.historical && binding.is_none() {
                format!("未知（{}/{}，历史）", f.role, f.agent)
            } else {
                resolved_model_label(binding, f.role, f.agent, unavail)
            };
            Some(format!("model {shown}"))
        }
        "context" => {
            let f = input.focused?;
            let unavail = activity_unavailable(snap);
            let binding = find_activity_binding(snap, f.role, f.epoch);
            let shown = if f.historical && binding.is_none() {
                format!("未知（{}/{}，历史）", f.role, f.agent)
            } else {
                context_label(binding, f.role, f.agent, unavail)
            };
            Some(format!("context {shown}"))
        }
        "activity" => {
            if let Some(f) = input.focused {
                let unavail = activity_unavailable(snap);
                let binding = find_activity_binding(snap, f.role, f.epoch);
                let shown = if unavail == Some("rebuilding") {
                    format!("未知（{}/{}，重建中）", f.role, f.agent)
                } else if f.historical && binding.is_none() {
                    format!("未知（{}/{}，历史）", f.role, f.agent)
                } else {
                    activity_state_label(
                        binding.and_then(|b| b["state"].as_str()),
                        binding.and_then(|b| b["reason"].as_str()),
                        f.role,
                        f.agent,
                    )
                };
                Some(format!("activity {shown}"))
            } else if let Some(last) = snap["projection"]["ui"]["last_activity"].as_object() {
                let kind = last
                    .get("activity")
                    .and_then(Value::as_str)
                    .or_else(|| last.get("kind").and_then(Value::as_str))
                    .unwrap_or("未知");
                Some(format!("activity {}", super::fold::visible(kind)))
            } else {
                Some("activity 未知".to_owned())
            }
        }
        _ => None,
    }
}

/// Build the wrapped factual statusline lines from ONE `getRun` snapshot H, plus the list of
/// optional field names omitted because they did not fit in the narrow-screen row budget.
pub(super) fn render_factual_lines(
    input: &StatusInput<'_>,
    width: usize,
) -> (Vec<String>, Vec<String>) {
    let width = width.max(1);
    let sep = format!(" {} ", Icon::Bar.glyph(input.icons));
    let Some(snap) = input.snapshot else {
        let mandatory = vec![
            input.mode_label.to_owned(),
            "未附着 Run".to_owned(),
            "n/m=未知".to_owned(),
            "阻塞/issue=未知".to_owned(),
        ];
        return (pack_mandatory(&mandatory, width, &sep), Vec::new());
    };
    let mut mandatory = vec![
        input.mode_label.to_owned(),
        phase_task_token(snap, input.run_label),
        requirements_token(snap),
        blocked_issues_token(snap),
    ];
    if let Some(h) = snap["watermark"].as_i64() {
        mandatory.push(format!("H{h}"));
    }
    let mut lines = pack_mandatory(&mandatory, width, &sep);
    let max_lines = lines.len().max(MAX_FACT_LINES);
    let field_names: Vec<&str> = match input.level {
        "minimal" => Vec::new(),
        "custom" => input.fields.iter().map(String::as_str).collect(),
        _ => STANDARD_FIELDS.to_vec(),
    };
    let mut omitted = Vec::new();
    for name in field_names {
        let Some(token) = optional_token(name, input, snap) else {
            continue;
        };
        let sep = sep.as_str();
        let current = lines.last().map(String::as_str).unwrap_or("");
        let current_w = text_width(current);
        let token_w = text_width(&token);
        if current_w == 0 {
            if token_w < width {
                if let Some(last) = lines.last_mut() {
                    last.push(' ');
                    last.push_str(&token);
                }
            } else {
                omitted.push(name.to_owned());
            }
        } else if current_w + text_width(sep) + token_w <= width {
            if let Some(last) = lines.last_mut() {
                last.push_str(sep);
                last.push_str(&token);
            }
        } else if lines.len() < max_lines && token_w < width {
            lines.push(format!(" {token}"));
        } else {
            omitted.push(name.to_owned());
        }
    }
    // The hint that the Status page shows what was left out: on the last row where it fits, else on a row of its own
    // while the row budget has one, else nowhere (T08S2-R-200: at 120 columns a full single row hid it).
    if !omitted.is_empty()
        && let Some(last) = lines.last_mut()
    {
        let ellipsis = Icon::Ellipsis.glyph(input.icons);
        let hint = format!("{sep}{ellipsis} 状态页");
        let own_row = format!(" {ellipsis} 状态页");
        if text_width(last) + text_width(&hint) <= width {
            last.push_str(&hint);
        } else if lines.len() < max_lines && text_width(&own_row) <= width {
            lines.push(own_row);
        }
    }
    (lines, omitted)
}

fn pack_mandatory(tokens: &[String], width: usize, sep: &str) -> Vec<String> {
    let sep_w = text_width(sep);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for tok in tokens {
        let tok_w = text_width(tok);
        if cur.is_empty() {
            cur.push(' ');
            cur.push_str(tok);
            cur_w = 1 + tok_w;
        } else if cur_w + sep_w + tok_w <= width {
            cur.push_str(sep);
            cur.push_str(tok);
            cur_w += sep_w + tok_w;
        } else {
            lines.push(cur);
            cur = format!(" {tok}");
            cur_w = 1 + tok_w;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Complete scrollable Status page facts: the 4 mandatory groups first (with exact English keys
/// for AC-011-04), followed by Run-level blocked_reason, spec diff, H vs last_applied_seq,
/// optional statusline fields, budget caps/risks, historical ACCEPTED count, cost, and per-role activity.
pub(super) fn status_page_facts(input: &StatusInput<'_>, omitted: &[String]) -> Vec<String> {
    let (phase, task) = ui_task_and_phase(input.snapshot);
    let Some(snap) = input.snapshot else {
        return vec![
            format!("mode {}", input.mode_label),
            format!("phase {}", marked(phase)),
            format!("task {task}"),
            "requirements unknown".to_owned(),
            "blocked unknown".to_owned(),
            "open unknown".to_owned(),
            "reopened unknown".to_owned(),
            "未附着 Run".to_owned(),
        ];
    };
    let progress = &snap["projection"]["progress"];
    let status = &snap["projection"]["status"];
    let req_line = if progress.is_object() {
        if progress["spec_id"].is_null() {
            "requirements 0/0 (未批准规格)".to_owned()
        } else {
            let n = progress["requirements_accepted"].as_i64().unwrap_or(0);
            let m = progress["requirements_total"].as_i64().unwrap_or(0);
            let d = progress["requirements_degraded"].as_i64().unwrap_or(0);
            if d > 0 {
                format!("requirements {n}/{m} accepted degraded={d}")
            } else {
                format!("requirements {n}/{m} accepted")
            }
        }
    } else {
        "requirements unknown".to_owned()
    };
    let blocked_line = match status["blocked_tasks"].as_i64() {
        Some(n) => format!("blocked {n}"),
        None => "blocked unknown".to_owned(),
    };
    let open_line = match progress["issues_open"].as_i64() {
        Some(n) => format!("open {n}"),
        None => "open unknown".to_owned(),
    };
    let reopened_line = match progress["issues_reopened"].as_i64() {
        Some(n) => format!("reopened {n}"),
        None => "reopened unknown".to_owned(),
    };
    let mut facts = vec![
        format!("mode {}", input.mode_label),
        format!("phase {}", marked(phase)),
        format!("task {task}"),
        req_line,
        blocked_line,
        open_line,
        reopened_line,
    ];
    if let Some(reason) = snap["projection"]["blocked_reason"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        facts.push(format!("run_blocked {}", super::fold::visible(reason)));
    }
    if progress.is_object() && !progress["spec_id"].is_null() {
        let rev = progress["spec_revision"].as_i64().unwrap_or(0);
        let added = progress["scope_added"].as_i64().unwrap_or(0);
        let removed = progress["scope_removed"].as_i64().unwrap_or(0);
        facts.push(format!(
            "spec revision {rev} added {added} removed {removed}"
        ));
    }
    if let Some(h) = snap["watermark"].as_i64() {
        let last = input
            .last_applied_seq
            .map_or_else(|| "无".to_owned(), |s| s.to_string());
        facts.push(format!(
            "snapshot_h {h} {} last_applied_seq {last}",
            Icon::Dot.glyph(input.icons)
        ));
    }
    facts.push(format!(
        "statusline {}{}",
        input.level,
        if input.level == "custom" {
            format!(" [{}]", input.fields.join(","))
        } else {
            String::new()
        }
    ));
    if input.focused.is_none()
        && input.level == "custom"
        && input
            .fields
            .iter()
            .any(|f| FOCUS_ONLY_FIELDS.contains(&f.as_str()))
    {
        facts.push("未聚焦：agent/model/context 仅在聚焦时显示".to_owned());
    }
    if !omitted.is_empty() {
        facts.push(format!("状态行未显示项：{}", omitted.join(", ")));
    }
    facts.push(format!("git {}", git_branch_value(snap)));
    facts.push(format!("candidate {}", candidate_value(snap)));
    facts.push(format!(
        "elapsed {}",
        elapsed_value(snap, input.now_epoch_secs)
    ));
    facts.push(format!("budget {}", budget_short_value(snap)));
    if let Some(caps) = status["budget"]["caps"].as_array() {
        for cap in caps {
            if !cap["limit"].is_null() {
                let kind = cap["kind"].as_str().unwrap_or("unknown");
                facts.push(format!(
                    "预算 上限 {} used={} limit={}",
                    super::fold::visible(kind),
                    format_number(&cap["used"]),
                    format_number(&cap["limit"]),
                ));
            }
        }
    }
    if let Some(deadline) = status["budget"]["deadline_at"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        facts.push(format!(
            "预算 上限 deadline {}",
            super::fold::visible(deadline)
        ));
    }
    if let Some(risks) = status["budget"]["risks"].as_array() {
        for risk in risks {
            let kind = risk["kind"].as_str().unwrap_or("unknown");
            let unit = risk["unit"].as_str().unwrap_or("");
            facts.push(format!(
                "预算 风险 {} {}/{} {}",
                super::fold::visible(kind),
                format_number(&risk["used"]),
                format_number(&risk["limit"]),
                super::fold::visible(unit),
            ));
        }
    }
    if let Some(hist) = status["last_accepted"].as_object() {
        let cid = hist
            .get("candidate_id")
            .and_then(Value::as_str)
            .unwrap_or("无");
        let rev = hist
            .get("spec_revision")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let acc = hist
            .get("requirements_accepted")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let tot = hist
            .get("requirements_total")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let deg = hist
            .get("requirements_degraded")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let mut line = format!(
            "历史 ACCEPTED {} (r{rev}): {acc}/{tot} accepted",
            super::fold::visible(cid)
        );
        if deg > 0 {
            line.push_str(&format!(" degraded={deg}"));
        }
        facts.push(line);
    }
    let activity = &snap["projection"]["activity"];
    if activity.is_object() {
        let cost = &activity["cost"];
        match cost["status"].as_str() {
            Some("known_partial") => facts.push("费用 已知部分".to_owned()),
            Some("known") => facts.push("费用 已知".to_owned()),
            _ => facts.push("费用 未知".to_owned()),
        }
        if let Some(known) = cost["known"].as_array() {
            for item in known {
                let role = item["role"].as_str().unwrap_or("?");
                let agent = item["agent"].as_str().unwrap_or("未知");
                let epoch = item["role_epoch"].as_i64().unwrap_or(0);
                let usd = item["cost_usd"]
                    .as_f64()
                    .map(format_usd)
                    .unwrap_or_default();
                facts.push(format!("费用 {role}/{agent} epoch {epoch}: ${usd}"));
            }
        }
        if let Some(missing) = cost["missing"].as_array() {
            for item in missing {
                let role = item["role"].as_str().unwrap_or("?");
                let agent = item["agent"].as_str().unwrap_or("未知");
                let why = cost_unknown_reason_zh(item["reason"].as_str());
                facts.push(format!("缺项 未知（{role}/{agent}，{why}）"));
            }
        }
        let unavail = activity_unavailable(snap);
        if let Some(bindings) = activity["bindings"].as_array() {
            for b in bindings {
                let role = b["role"].as_str().unwrap_or("?");
                let agent = b["agent"].as_str().unwrap_or("未知");
                let epoch = b["role_epoch"].as_i64().unwrap_or(0);
                let st = if unavail == Some("rebuilding") {
                    format!("未知（{role}/{agent}，重建中）")
                } else {
                    activity_state_label(b["state"].as_str(), b["reason"].as_str(), role, agent)
                };
                let at = b["last_activity_at"]
                    .as_str()
                    .filter(|s| !s.is_empty() && *s != "unknown")
                    .map(super::fold::visible)
                    .unwrap_or_else(|| "未知".to_owned());
                let model = resolved_model_label(Some(b), role, agent, unavail);
                let ctx = context_label(Some(b), role, agent, unavail);
                let dot = Icon::Dot.glyph(input.icons);
                let mut line = format!(
                    "活动 {role} epoch {epoch} {agent}: {st} {dot} 最近活动 {at} {dot} 模型 {model} {dot} 上下文 {ctx}"
                );
                if let Some(analysis) = b["analysis"].as_str().filter(|s| !s.is_empty()) {
                    line.push_str(&format!(" {dot} 分析：{}", super::fold::visible(analysis)));
                }
                facts.push(line);
            }
        }
    }
    facts
}

/// 1×1 ASCII diagnosis (AC-011-04): one ASCII cell per character, carrying real values from
/// `projection.progress` and `projection.status` when present, or `unknown` when unattached/absent.
pub(super) fn diagnosis_line(input: &StatusInput<'_>) -> String {
    let (phase, task) = ui_task_and_phase(input.snapshot);
    let (req, blocked, open, reopened) = match input.snapshot {
        Some(snap) if snap["projection"]["progress"].is_object() => {
            let p = &snap["projection"]["progress"];
            let s = &snap["projection"]["status"];
            let n = p["requirements_accepted"].as_i64().unwrap_or(0);
            let m = p["requirements_total"].as_i64().unwrap_or(0);
            let d = p["requirements_degraded"].as_i64().unwrap_or(0);
            let req = if d > 0 {
                format!("{n}/{m},degraded={d}")
            } else {
                format!("{n}/{m}")
            };
            let blocked = s["blocked_tasks"]
                .as_i64()
                .map_or_else(|| "unknown".to_owned(), |v| v.to_string());
            let open = p["issues_open"]
                .as_i64()
                .map_or_else(|| "unknown".to_owned(), |v| v.to_string());
            let reopened = p["issues_reopened"]
                .as_i64()
                .map_or_else(|| "unknown".to_owned(), |v| v.to_string());
            (req, blocked, open, reopened)
        }
        _ => (
            "unknown".to_owned(),
            "unknown".to_owned(),
            "unknown".to_owned(),
            "unknown".to_owned(),
        ),
    };
    format!(
        "small terminal/input/Ctrl+C exit mode={} phase={} task={} requirements={} blocked={} open={} reopened={}",
        ascii_token(input.mode_plain),
        ascii_token(&marked(phase)),
        ascii_token(task),
        ascii_token(&req),
        ascii_token(&blocked),
        ascii_token(&open),
        ascii_token(&reopened),
    )
}

#[cfg(test)]
mod omission_hint_tests {
    use super::{IconSet, MAX_FACT_LINES, StatusInput, render_factual_lines, text_width};
    use serde_json::json;

    fn input<'a>(snapshot: &'a serde_json::Value, icons: IconSet) -> StatusInput<'a> {
        StatusInput {
            mode_label: "BUILD",
            mode_plain: "BUILD",
            level: "standard",
            fields: &[],
            snapshot: Some(snapshot),
            run_label: None,
            last_applied_seq: None,
            focused: None,
            now_epoch_secs: None,
            icons,
        }
    }

    /// T08S2-R-200. A git field too long for any row is left out; the hint that the Status page has it is on the last
    /// row where it fits there, and on a row of its own when that row is full and the row budget has one: never left
    /// out silently while a row is free. Every row keeps to the width and the budget.
    #[test]
    fn t08s2_r_200_an_omitted_field_is_hinted_on_a_row_of_its_own_when_the_last_row_is_full() {
        let branch = format!("branch-{}-END", "x".repeat(600));
        let snapshot = json!({"watermark": 40, "projection": {"status": {"git_branch": branch}}});
        for icons in [IconSet::Auto, IconSet::Ascii] {
            let ellipsis = super::Icon::Ellipsis.glyph(icons);
            let hint = format!("{ellipsis} 状态页");
            // Wide: everything but the branch on one row, the hint at its end.
            let (wide, omitted) = render_factual_lines(&input(&snapshot, icons), 400);
            assert_eq!(omitted, vec!["git".to_owned()], "{icons:?}");
            assert_eq!(wide.len(), 1, "{icons:?}: {wide:?}");
            assert!(wide[0].ends_with(&hint), "{icons:?}: {wide:?}");
            // Exactly as wide as that row without the hint: the row is full.
            let full = wide[0].strip_suffix(&hint).expect("hint").trim_end();
            let sep_tail = format!(" {}", super::Icon::Bar.glyph(icons));
            let full = full.strip_suffix(&sep_tail).unwrap_or(full);
            let width = text_width(full);
            let (rows, omitted) = render_factual_lines(&input(&snapshot, icons), width);
            assert_eq!(omitted, vec!["git".to_owned()], "{icons:?}");
            assert!(rows.len() <= MAX_FACT_LINES, "{icons:?}: {rows:?}");
            assert!(
                rows.iter().all(|r| text_width(r) <= width),
                "{icons:?} at {width}: {rows:?}"
            );
            assert!(
                rows.iter().all(|r| !r.contains("branch-")),
                "{icons:?}: {rows:?}"
            );
            assert_eq!(
                rows.last().map(|r| r.trim()),
                Some(hint.as_str()),
                "{icons:?} at {width}: the omitted git field is not hinted: {rows:?}"
            );
        }
    }

    /// LOW21-R-151. The omitted-field hint gets a row of its own only while the row budget has one and the row fits the
    /// width. At every width from 1 to 200 the rows keep to the budget (the rows the mandatory fields take, at least
    /// `MAX_FACT_LINES`), a hint row is never wider than the width, and widths exist where the budget is full and the
    /// hint is left out, and where the width is narrower than the hint's own row.
    #[test]
    fn low21_r_151_the_own_row_hint_keeps_to_a_full_row_budget_and_a_narrow_width() {
        let branch = format!("branch-{}-END", "x".repeat(600));
        let snapshot = json!({"watermark": 40, "projection": {"status": {"git_branch": branch}}});
        for icons in [IconSet::Auto, IconSet::Ascii] {
            let hint = format!("{} 状态页", super::Icon::Ellipsis.glyph(icons));
            let own_row_width = text_width(&format!(" {hint}"));
            let (mut full_budget, mut narrow) = (0, 0);
            for width in 1..=200 {
                let mandatory = StatusInput {
                    level: "minimal",
                    ..input(&snapshot, icons)
                };
                let budget = render_factual_lines(&mandatory, width)
                    .0
                    .len()
                    .max(MAX_FACT_LINES);
                let (rows, omitted) = render_factual_lines(&input(&snapshot, icons), width);
                assert!(omitted.contains(&"git".to_owned()), "{icons:?} at {width}");
                assert!(
                    rows.len() <= budget,
                    "{icons:?} at {width}: {} rows, a budget of {budget}: {rows:?}",
                    rows.len()
                );
                assert!(
                    rows.iter()
                        .filter(|r| r.trim() == hint)
                        .all(|r| text_width(r) <= width),
                    "{icons:?} at {width}: a hint row wider than the width: {rows:?}"
                );
                let hinted = rows.iter().any(|r| r.ends_with(&hint));
                if rows.len() == budget && !hinted {
                    full_budget += 1;
                }
                if width < own_row_width {
                    narrow += 1;
                    assert!(
                        rows.iter().all(|r| r.trim() != hint),
                        "{icons:?} at {width}: the hint on a row it does not fit: {rows:?}"
                    );
                }
            }
            assert!(full_budget > 0, "{icons:?}: no width filled the budget");
            assert!(narrow > 0, "{icons:?}: no width under {own_row_width}");
        }
    }
}

#[cfg(test)]
pub(super) mod test_clock {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::SystemTime;

    thread_local! {
        static READS: RefCell<Option<VecDeque<SystemTime>>> = const { RefCell::new(None) };
    }

    pub(crate) struct ClockGuard {
        previous: Option<VecDeque<SystemTime>>,
    }

    impl Drop for ClockGuard {
        fn drop(&mut self) {
            let prev = self.previous.take();
            READS.with(|slot| *slot.borrow_mut() = prev);
        }
    }

    /// Install a deterministic sequence of instants for `wall_now()` on the current thread.
    /// Once exhausted, the last instant repeats so tests never fall back to real wall time.
    pub(crate) fn install(instants: impl IntoIterator<Item = SystemTime>) -> ClockGuard {
        let queue: VecDeque<SystemTime> = instants.into_iter().collect();
        assert!(!queue.is_empty(), "test clock needs at least one instant");
        let previous = READS.with(|slot| slot.borrow_mut().replace(queue));
        ClockGuard { previous }
    }

    pub(super) fn next() -> Option<SystemTime> {
        READS.with(|slot| {
            let mut guard = slot.borrow_mut();
            let queue = guard.as_mut()?;
            if queue.len() > 1 {
                queue.pop_front()
            } else {
                queue.front().copied()
            }
        })
    }
}
