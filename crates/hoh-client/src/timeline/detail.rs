//! Source-bound details of one Timeline block's typed refs (REQ-013, AC-013-01).
//!
//! A detail field is never copied from the list row (the block's [`BlockDescriptor`]): each one
//! comes from the source its ref names, read through existing locked routes only.
//! - evidence: its row in `GET /v1/runs/{run_id}/evidence`.
//! - requirement: the evidence row's acceptance results, mapped by AC through getRun's
//!   `projection.trace.acceptance`; shown with `projection.ui.spec` and `trace.candidate_id`.
//! - issue: its row in `GET /v1/runs/{run_id}/issues` (candidate, fingerprint, state); without
//!   one, the committed `issue.opened` the existing S4 reader delivered (`/v1/events`).
//! - decision: the committed event the existing S4 reader delivered.
//! - commit: the block's own committed `candidate.frozen` (the S4 reader's `/v1/events`), whose
//!   payload carries its candidates row's `git_commit`, `git_tree` and `spec_sha256` (S5D-001); an
//!   older event without them shows them `unknown`. A commit ref of another kind names no candidate.
//!
//! A field its source lacks is `unknown`; a ref whose source cannot be read says so.

use crate::client::{HostInfo, call, encode};
use hoh_core::persistence::BlockDescriptor;
use serde_json::Value;
use std::collections::BTreeMap;

/// The Run whose detail sources one worker read fetches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailQuery {
    pub run_id: String,
}

/// One Run's detail sources at the current frontier.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Frontier {
    evidence: Option<String>,
    issues: Option<String>,
}

impl Frontier {
    pub(crate) fn more(&self) -> bool {
        self.evidence.is_some() || self.issues.is_some()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetailSources {
    pub(crate) frontier: Frontier,
    pub run: Value,
    pub evidence: Vec<Value>,
    pub issues: Vec<Value>,
}

/// Read `query`'s sources with GETs only (the T02 S4 worker calls this).
pub fn load_detail(host: &HostInfo, query: &DetailQuery) -> Result<DetailSources, String> {
    let run = format!("/v1/runs/{}", encode(&query.run_id));
    let snapshot = get_json(host, &run)?;
    let mut page = detail_page(host, &query.run_id, None)?;
    page.run = snapshot;
    Ok(page)
}

pub(crate) fn detail_page(
    host: &HostInfo,
    id: &str,
    frontier: Option<&Frontier>,
) -> Result<DetailSources, String> {
    let route = format!("/v1/runs/{}", encode(id));
    let read =
        |name: &str, previous: Option<&String>| -> Result<(Vec<Value>, Option<String>), String> {
            if frontier.is_some() && previous.is_none() {
                return Ok((Vec::new(), None));
            }
            let mut path = format!("{route}/{name}?limit=100");
            if let Some(c) = previous {
                path.push_str(&format!("&cursor={}", encode(c)));
            }
            let mut page = get_json(host, &path)?;
            let next = page["next_cursor"].as_str().map(str::to_owned);
            if previous.is_some() && previous == next.as_ref() {
                return Err("detail cursor stalled".into());
            }
            let rows = page["items"].as_array_mut().ok_or("no detail items")?;
            Ok((std::mem::take(rows), next))
        };
    let (evidence, e) = read("evidence", frontier.and_then(|f| f.evidence.as_ref()))?;
    let (issues, i) = read("issues", frontier.and_then(|f| f.issues.as_ref()))?;
    Ok(DetailSources {
        run: Value::Null,
        evidence,
        issues,
        frontier: Frontier {
            evidence: e,
            issues: i,
        },
    })
}

fn get_json(host: &HostInfo, path: &str) -> Result<Value, String> {
    let reply = call(host, "GET", path, None)
        .map_err(|error| format!("{path}: the host did not answer: {error}"))?;
    let body = reply.json();
    if reply.status != 200 {
        return Err(format!(
            "{path}: {} {}",
            reply.status,
            body["code"].as_str().unwrap_or("ERROR")
        ));
    }
    Ok(body)
}

/// One committed event kept as a detail source.
#[derive(Debug, Clone, PartialEq)]
struct Fact {
    seq: i64,
    kind: String,
    payload: Value,
}

/// The committed `issue.opened` and `decision.applied`/`decision.rejected` events the S4 reader
/// delivered, one per id (the first committed one names the identity), and its `candidate.frozen`
/// events by seq (a candidate's block is its own event).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    issues: BTreeMap<String, Fact>,
    decisions: BTreeMap<String, Fact>,
    frozen: BTreeMap<i64, Fact>,
}

impl Facts {
    /// Keep `event` (an SSE event object) when it is an issue's opening, a decision's result or a
    /// candidate's freeze.
    pub fn record(&mut self, event: &Value) {
        let kind = event["kind"].as_str().unwrap_or_default();
        if !matches!(
            kind,
            "candidate.frozen" | "issue.opened" | "decision.applied" | "decision.rejected"
        ) {
            return;
        }
        // Keep only the fields that feed the source lines. Account a fixed
        // descriptor charge plus payload capacity, independent of open/closed.
        let payload = Value::Object(
            [
                "spec_id",
                "candidate_id",
                "fingerprint",
                "spec_sha256",
                "git_tree",
                "git_commit",
            ]
            .into_iter()
            .filter_map(|key| {
                event["payload"]
                    .get(key)
                    .map(|v| (key.to_owned(), v.clone()))
            })
            .collect(),
        );
        if self.count() >= 1000 {
            let first = self
                .issues
                .iter()
                .map(|(id, f)| (f.seq, 0, id))
                .chain(self.decisions.iter().map(|(id, f)| (f.seq, 1, id)))
                .min()
                .map(|(s, k, id)| (s, k, id.clone()));
            match first {
                Some((seq, k, id))
                    if self.frozen.first_key_value().is_none_or(|(s, _)| seq < *s) =>
                {
                    if k == 0 {
                        self.issues.remove(&id);
                    } else {
                        self.decisions.remove(&id);
                    }
                }
                _ => {
                    self.frozen.pop_first();
                }
            }
        }
        if kind == "candidate.frozen" {
            if let Some(seq) = event["seq"].as_i64() {
                self.frozen.insert(
                    seq,
                    Fact {
                        seq,
                        kind: kind.to_owned(),
                        payload,
                    },
                );
            }
            return;
        }
        let (facts, key) = match kind {
            "issue.opened" => (&mut self.issues, "issue_id"),
            "decision.applied" | "decision.rejected" => (&mut self.decisions, "decision_id"),
            _ => return,
        };
        let (Some(id), Some(seq)) = (event["payload"][key].as_str(), event["seq"].as_i64()) else {
            return;
        };
        if facts.get(id).is_none_or(|fact| seq < fact.seq) {
            facts.insert(
                id.to_owned(),
                Fact {
                    seq,
                    kind: kind.to_owned(),
                    payload,
                },
            );
        }
    }
}

/// One ref's detail: what its source says, and which source said it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailEntry {
    pub ref_type: String,
    pub id: String,
    pub spec: Option<String>,
    pub candidate: Option<String>,
    pub hash: Option<String>,
    pub source: String,
    pub extra: Vec<String>,
}

impl DetailEntry {
    fn unresolved(ref_type: &str, id: &str, source: String) -> Self {
        Self {
            ref_type: ref_type.to_owned(),
            id: id.to_owned(),
            spec: None,
            candidate: None,
            hash: None,
            source,
            extra: Vec::new(),
        }
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn spec_of(id: &Value, revision: &Value) -> Option<String> {
    text(id).map(|id| match revision.as_i64() {
        Some(revision) => format!("{id}@{revision}"),
        None => id,
    })
}

/// The details of `block`'s typed refs, in ref order; an evidence ref is followed by the
/// requirements its acceptance rows name. `sources` is the block's Run's, `None` while unread.
pub fn entries(
    block: &BlockDescriptor,
    sources: Option<&DetailSources>,
    facts: &Facts,
) -> Vec<DetailEntry> {
    let run = block.run_id.as_deref().unwrap_or("");
    let mut out: Vec<DetailEntry> = Vec::new();
    for r in &block.refs {
        let found = match r.ref_type.as_str() {
            "evidence" => {
                let mut found = vec![evidence(run, &r.id, sources)];
                found.extend(
                    requirements_of(&r.id, sources)
                        .into_iter()
                        .map(|req| requirement(run, &req, sources)),
                );
                found
            }
            "requirement" => vec![requirement(run, &r.id, sources)],
            "issue" => vec![issue(run, &r.id, sources, facts)],
            "decision" => vec![decision(&r.id, facts)],
            "commit" => vec![commit(block, &r.id, facts)],
            _ => Vec::new(),
        };
        for entry in found {
            if !out
                .iter()
                .any(|seen| seen.ref_type == entry.ref_type && seen.id == entry.id)
            {
                out.push(entry);
            }
        }
    }
    // A freeze committed before its payload named the commit has no commit ref: its detail still
    // says the commit is unknown rather than leaving it out.
    if block.kind == "candidate.frozen" && !out.iter().any(|entry| entry.ref_type == "commit") {
        out.push(commit(block, "unknown", facts));
    }
    out
}

fn evidence(run: &str, id: &str, sources: Option<&DetailSources>) -> DetailEntry {
    let route = format!("GET /v1/runs/{run}/evidence");
    let Some(sources) = sources else {
        return DetailEntry::unresolved("evidence", id, format!("{route} 读取中"));
    };
    match sources
        .evidence
        .iter()
        .find(|item| item["evidence_id"] == id)
    {
        Some(item) => DetailEntry {
            ref_type: "evidence".to_owned(),
            id: id.to_owned(),
            spec: spec_of(&item["spec_id"], &item["spec_revision"]),
            candidate: text(&item["candidate_id"]),
            hash: text(&item["artifact"]["sha256"]),
            source: route,
            extra: Vec::new(),
        },
        None if sources.frontier.evidence.is_some() => {
            DetailEntry::unresolved("evidence", id, format!("{route} 未载入"))
        }
        None => DetailEntry::unresolved("evidence", id, format!("{route} 无该记录")),
    }
}

/// The requirements of evidence `id`'s acceptance rows, by AC through the Run's trace.
fn requirements_of(id: &str, sources: Option<&DetailSources>) -> Vec<String> {
    let Some(sources) = sources else {
        return Vec::new();
    };
    let acceptance = sources.run["projection"]["trace"]["acceptance"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for item in sources
        .evidence
        .iter()
        .filter(|item| item["evidence_id"] == id)
    {
        for row in item["results"].as_array().into_iter().flatten() {
            for node in acceptance
                .iter()
                .filter(|node| node["ac_id"] == row["ac_id"])
            {
                if let Some(req) = text(&node["requirement_id"])
                    && !out.contains(&req)
                {
                    out.push(req);
                }
            }
        }
    }
    out
}

fn requirement(run: &str, id: &str, sources: Option<&DetailSources>) -> DetailEntry {
    let route = format!("GET /v1/runs/{run} trace + ui.spec");
    let Some(sources) = sources else {
        return DetailEntry::unresolved("requirement", id, format!("{route} 读取中"));
    };
    let trace = &sources.run["projection"]["trace"];
    let known = trace["requirements"]
        .as_array()
        .is_some_and(|all| all.iter().any(|req| req["requirement_id"] == id));
    if !known {
        return DetailEntry::unresolved("requirement", id, format!("{route} 无该需求"));
    }
    let spec = &sources.run["projection"]["ui"]["spec"];
    DetailEntry {
        ref_type: "requirement".to_owned(),
        id: id.to_owned(),
        spec: spec_of(&spec["id"], &spec["revision"]),
        candidate: text(&trace["candidate_id"]),
        hash: text(&spec["sha256"]),
        source: route,
        extra: Vec::new(),
    }
}

/// Issue `id`: its issues row when the route has one, else its committed `issue.opened`.
fn issue(run: &str, id: &str, sources: Option<&DetailSources>, facts: &Facts) -> DetailEntry {
    let row = sources.and_then(|sources| sources.issues.iter().find(|row| row["issue_id"] == id));
    let mut entry = match (row, facts.issues.get(id)) {
        (Some(row), _) => DetailEntry {
            ref_type: "issue".to_owned(),
            id: id.to_owned(),
            spec: text(&row["spec_id"]),
            candidate: text(&row["candidate_id"]),
            hash: text(&row["fingerprint"]),
            source: format!("GET /v1/runs/{run}/issues"),
            extra: Vec::new(),
        },
        (None, Some(fact)) => DetailEntry {
            ref_type: "issue".to_owned(),
            id: id.to_owned(),
            spec: text(&fact.payload["spec_id"]),
            candidate: text(&fact.payload["candidate_id"]),
            hash: text(&fact.payload["fingerprint"]),
            source: format!("已提交事件 #{} {}", fact.seq, fact.kind),
            extra: Vec::new(),
        },
        (None, None) => {
            DetailEntry::unresolved("issue", id, "未收到该 Issue 的已提交事件".to_owned())
        }
    };
    let state = match (sources, row) {
        (None, _) => "读取中".to_owned(),
        (Some(_), Some(row)) => text(&row["state"]).unwrap_or_else(|| "unknown".to_owned()),
        (Some(source), None) if source.frontier.issues.is_some() => "未载入".to_owned(),
        (Some(_), None) => "无该行".to_owned(),
    };
    entry.extra.push(format!("  issues 接口 {state}"));
    entry
}

fn decision(id: &str, facts: &Facts) -> DetailEntry {
    match facts.decisions.get(id) {
        Some(fact) => DetailEntry {
            ref_type: "decision".to_owned(),
            id: id.to_owned(),
            spec: text(&fact.payload["spec_id"]),
            candidate: text(&fact.payload["candidate_id"]),
            hash: None,
            source: format!("已提交事件 #{} {}", fact.seq, fact.kind),
            extra: Vec::new(),
        },
        None => DetailEntry::unresolved("decision", id, "未收到该决定的已提交事件".to_owned()),
    }
}

/// Commit `id` of `block`: its own committed `candidate.frozen`. ID, candidate, tree (hash) and
/// spec digest are that event's; the product's freeze names no spec id, so the spec reads
/// `unknown sha256 <spec_sha256>`. Nothing missing is taken from the list row or another event.
fn commit(block: &BlockDescriptor, id: &str, facts: &Facts) -> DetailEntry {
    if block.kind != "candidate.frozen" {
        return DetailEntry::unresolved(
            "commit",
            id,
            "只有 candidate.frozen 给出候选的 commit".to_owned(),
        );
    }
    let Some(fact) = facts.frozen.get(&block.seq) else {
        return DetailEntry::unresolved("commit", id, "未收到该候选的已提交事件".to_owned());
    };
    let payload = &fact.payload;
    let spec = match (text(&payload["spec_id"]), text(&payload["spec_sha256"])) {
        (None, None) => None,
        (spec_id, sha256) => Some(format!(
            "{} sha256 {}",
            spec_id.as_deref().unwrap_or("unknown"),
            sha256.as_deref().unwrap_or("unknown")
        )),
    };
    DetailEntry {
        ref_type: "commit".to_owned(),
        id: text(&payload["git_commit"]).unwrap_or_else(|| "unknown".to_owned()),
        spec,
        candidate: text(&payload["candidate_id"]),
        hash: text(&payload["git_tree"]),
        source: format!("已提交事件 #{} {}", fact.seq, fact.kind),
        extra: Vec::new(),
    }
}

/// The display lines of `entries`: one heading and four fields each, then any extra rows.
pub fn lines(entries: &[DetailEntry]) -> Vec<String> {
    let shown = |value: &Option<String>| value.clone().unwrap_or_else(|| "unknown".to_owned());
    let mut out = Vec::new();
    for entry in entries {
        out.push(format!("{} {}", entry.ref_type, entry.id));
        out.push(format!("  spec {}", shown(&entry.spec)));
        out.push(format!("  candidate {}", shown(&entry.candidate)));
        out.push(format!("  hash {}", shown(&entry.hash)));
        out.push(format!("  来源 {}", entry.source));
        out.extend(entry.extra.iter().cloned());
    }
    out
}

#[cfg(test)]
mod tests;

impl Facts {
    pub(crate) fn count(&self) -> usize {
        self.issues.len() + self.decisions.len() + self.frozen.len()
    }
}
