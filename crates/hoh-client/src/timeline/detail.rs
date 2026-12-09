//! Source-bound details of one Timeline block's typed refs (REQ-013, AC-013-01).
//!
//! A detail field is never copied from the list row (the block's [`BlockDescriptor`]): each one
//! comes from the source its ref names, read through existing locked routes only.
//! - evidence: its row in `GET /v1/runs/{run_id}/evidence`.
//! - requirement: the evidence row's acceptance results, mapped by AC through getRun's
//!   `projection.trace.acceptance`; shown with `projection.ui.spec` and `trace.candidate_id`.
//! - issue and decision: the committed event the existing S4 reader delivered (`/v1/events`); an
//!   issue also shows whether `GET /v1/runs/{run_id}/issues` keeps a row for it.
//! - commit: no existing route gives a candidate's commit, so it is named as unresolved.
//!
//! A field its source lacks is `unknown`; a ref whose source cannot be read says so.

use crate::client::{HostInfo, call, encode};
use hoh_core::persistence::BlockDescriptor;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The Run whose detail sources one worker read fetches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailQuery {
    pub run_id: String,
}

/// One Run's detail sources: getRun and every page of its evidence and issues.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetailSources {
    pub run: Value,
    pub evidence: Vec<Value>,
    pub issues: Vec<Value>,
}

/// Read `query`'s sources with GETs only (the T02 S4 worker calls this).
pub fn load_detail(host: &HostInfo, query: &DetailQuery) -> Result<DetailSources, String> {
    let run = format!("/v1/runs/{}", encode(&query.run_id));
    Ok(DetailSources {
        run: get_json(host, &run)?,
        evidence: all_items(host, &format!("{run}/evidence?limit=100"))?,
        issues: all_items(host, &format!("{run}/issues?limit=100"))?,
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

/// Every page of a Page route; a cursor already followed ends the pages.
fn all_items(host: &HostInfo, first: &str) -> Result<Vec<Value>, String> {
    let mut items = Vec::new();
    let mut followed = BTreeSet::new();
    let mut path = first.to_owned();
    loop {
        let page = get_json(host, &path)?;
        items.extend(page["items"].as_array().cloned().unwrap_or_default());
        match page["next_cursor"].as_str() {
            Some(cursor) if followed.insert(cursor.to_owned()) => {
                path = format!("{first}&cursor={}", encode(cursor));
            }
            _ => return Ok(items),
        }
    }
}

/// One committed event kept as a detail source.
#[derive(Debug, Clone, PartialEq)]
struct Fact {
    seq: i64,
    kind: String,
    payload: Value,
}

/// The committed `issue.opened` and `decision.applied`/`decision.rejected` events the S4 reader
/// delivered, one per id (the first committed one names the identity).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    issues: BTreeMap<String, Fact>,
    decisions: BTreeMap<String, Fact>,
}

impl Facts {
    /// Keep `event` (an SSE event object) when it is an issue's opening or a decision's result.
    pub fn record(&mut self, event: &Value) {
        let kind = event["kind"].as_str().unwrap_or_default();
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
                    payload: event["payload"].clone(),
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
            "issue" => vec![issue(&r.id, sources, facts)],
            "decision" => vec![decision(&r.id, facts)],
            "commit" => vec![DetailEntry::unresolved(
                "commit",
                &r.id,
                "现有接口不给出候选的 commit".to_owned(),
            )],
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

fn issue(id: &str, sources: Option<&DetailSources>, facts: &Facts) -> DetailEntry {
    let mut entry = match facts.issues.get(id) {
        Some(fact) => DetailEntry {
            ref_type: "issue".to_owned(),
            id: id.to_owned(),
            spec: text(&fact.payload["spec_id"]),
            candidate: text(&fact.payload["candidate_id"]),
            hash: text(&fact.payload["fingerprint"]),
            source: format!("已提交事件 #{} {}", fact.seq, fact.kind),
            extra: Vec::new(),
        },
        None => DetailEntry::unresolved("issue", id, "未收到该 Issue 的已提交事件".to_owned()),
    };
    let row = match sources {
        None => "读取中".to_owned(),
        Some(sources) => match sources.issues.iter().find(|row| row["issue_id"] == id) {
            Some(row) => text(&row["state"]).unwrap_or_else(|| "unknown".to_owned()),
            None => "无该行".to_owned(),
        },
    };
    entry.extra.push(format!("  issues 接口 {row}"));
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
