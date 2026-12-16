//! DC-CTXUSE Amendment 14 M2. docs/m4-native-public-streams.md:578-590:
//! after completion every subsequent frame for that exact id is reuse except a
//! processed start/completion repeated verbatim. A message crossing another
//! item class (either direction) and a withheld restart of a streaming message
//! are reuses too. No normalized frame, summary or gap decides what happened.
use super::native::Family;
use super::{Part, gate, persisted_block};
use serde::de::IgnoredAny;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const REASON: &str = "final_answer_item_id_reused";
const STREAM: &str = "codex-app-server";

#[derive(Default, Debug)]
pub(super) struct Obligations {
    positions: BTreeMap<String, Vec<u64>>,
    // First reuse of each exact public block. For an unsafe id the obligation
    // is still once for that block, but is delivered at the receive position.
    gaps: Vec<(u64, String, bool)>,
}

#[derive(Default)]
struct History {
    completed: bool,
    message: Option<bool>,
    streaming: bool,
    processed: BTreeSet<(String, Vec<u8>)>,
}

// DC-S2BP-REUSE-DUP (:583-585) compares method and params, not envelope
// timestamps. Keep params byte-for-byte, including member order and escapes.
// Let serde delimit each top-level JSON token, including nested values.
fn params_bytes(line: &[u8]) -> Option<&[u8]> {
    fn skip(input: &[u8]) -> &[u8] {
        input.trim_ascii_start()
    }
    let mut rest = skip(line).strip_prefix(b"{")?;
    loop {
        let mut keys = serde_json::Deserializer::from_slice(skip(rest)).into_iter::<String>();
        let Ok(key) = keys.next()? else { return None };
        rest = skip(&skip(rest)[keys.byte_offset()..]).strip_prefix(b":")?;
        rest = skip(rest);
        let mut values = serde_json::Deserializer::from_slice(rest).into_iter::<IgnoredAny>();
        if values.next()?.is_err() {
            return None;
        }
        let (value, tail) = rest.split_at(values.byte_offset());
        if key == "params" {
            return Some(value);
        }
        rest = skip(tail).strip_prefix(b",")?;
    }
}

fn block(ty: &str, id: &str) -> Option<String> {
    // :46 reasoning and other non-public kinds have no destination.
    let namespace = match ty {
        "agentMessage" => "message",
        "commandExecution" | "mcpToolCall" | "dynamicToolCall" | "collabAgentToolCall" => "tool",
        "contextCompaction" => "activity",
        _ => return None,
    };
    Some(format!("{namespace}/{id}"))
}

impl Obligations {
    pub(super) fn scan(raw: &[u8]) -> Self {
        let mut reuse = Self::default();
        let mut ids = BTreeMap::<String, History>::new();
        let mut tainted = BTreeSet::<String>::new();
        for (index, line) in raw.split_inclusive(|&b| b == b'\n').enumerate() {
            if !line.ends_with(b"\n") {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let Some(method) = v["method"].as_str() else {
                continue;
            };
            let params = &v["params"];
            let item = &params["item"];
            let (id, ty) = match method {
                "item/started" | "item/completed" => (
                    item["id"].as_str(),
                    item["type"].as_str().unwrap_or("unknown"),
                ),
                "item/agentMessage/delta" => (params["itemId"].as_str(), "agentMessage"),
                _ => continue,
            };
            let Some(id) = id else { continue };
            let history = ids.entry(id.to_owned()).or_default();
            let delta = method == "item/agentMessage/delta";
            let signature = if delta {
                None
            } else {
                params_bytes(line).map(|p| (method.to_owned(), p.to_vec()))
            };
            if signature
                .as_ref()
                .is_some_and(|s| history.processed.contains(s))
            {
                continue;
            }
            let message = ty == "agentMessage";
            let start = method == "item/started";
            let streams = matches!(
                item["phase"].as_str(),
                Some("commentary" | "partial_answer")
            );
            let crossed = history.message.is_some_and(|prior| prior != message);
            let restart = history.streaming && start && message && !streams;
            let at = index as u64;
            if history.completed || crossed || restart {
                history.completed |= restart;
                let kind = if delta {
                    method.to_owned()
                } else {
                    format!("{method}/{ty}")
                };
                reuse.positions.entry(kind).or_default().push(at);
                if let Some(key) = block(ty, id)
                    && tainted.insert(key.clone())
                {
                    // :295,582-583. Never split a native id at a slash.
                    let safe = id.len() <= 128 && !id.chars().any(char::is_control);
                    reuse.gaps.push((at, key, safe));
                }
                continue;
            }
            if start && history.message.is_some() {
                continue;
            }
            if let Some(signature) = signature {
                history.processed.insert(signature);
            }
            history.completed = method == "item/completed";
            // :288-300 a refused message cannot open a published stream,
            // but its block is tainted. Completion is terminal even if refused.
            let reviewed = gate::reviewed(Family::CodexHeld, &v) == Some(true);
            if message && !reviewed {
                tainted.insert(format!("message/{id}"));
                continue;
            }
            if history.message.is_none() {
                history.message = Some(message);
                history.streaming = start && message && streams;
            }
            // :549-553,652-653. A restricted streamed answer has already
            // tainted this exact message. A held replacement has not.
            if history.completed && history.streaming {
                let m = &item["moderation"];
                if !m.is_null() && m["moderated"] != false && m["display"]["mode"] != "show" {
                    tainted.insert(format!("message/{id}"));
                }
            }
        }
        reuse
    }

    pub(super) fn positions(&self, kind: &str) -> Vec<u64> {
        self.positions.get(kind).cloned().unwrap_or_default()
    }

    fn expected(&self, attempt: &str) -> Vec<Fact> {
        let mut facts = Vec::new();
        // :39-41,582. Count 1 is the first diagnostic itself. For N > 1
        // there must be exactly one cumulative summary at the last reuse.
        for (kind, positions) in &self.positions {
            let key = format!("diagnostic/{REASON}/{kind}");
            let mut diagnostic = |offset, suffix: &str| {
                facts.push(Fact {
                    offset,
                    name: format!("{key}/{suffix}"),
                    block: persisted_block(attempt, STREAM, &key),
                    part_kind: "public.diagnostic".into(),
                })
            };
            diagnostic(positions[0], "first");
            if positions.len() > 1 {
                diagnostic(
                    positions[positions.len() - 1],
                    &format!("summary/{}", positions.len()),
                );
            }
        }
        for (offset, key, safe) in &self.gaps {
            let base = format!("gap/{offset}");
            let (name, block) = if *safe {
                (format!("{base}/{REASON}/{key}"), key)
            } else {
                (format!("{base}/{REASON}"), &base)
            };
            facts.push(Fact {
                offset: *offset,
                name,
                block: persisted_block(attempt, STREAM, block),
                part_kind: "public.gap".into(),
            });
        }
        facts.sort();
        facts
    }
}

// Offset uniquely identifies the raw frame kind. The native name pins that
// kind on diagnostics, and the full block identity on gaps. Keep multiplicity.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Fact {
    offset: u64,
    name: String,
    block: String,
    part_kind: String,
}

pub(super) fn check<'a>(parts: &[Part], raw: &impl Fn(&Part) -> &'a [u8]) -> Result<(), String> {
    // The driver resolves a log by native_stream. Query it even if the entire
    // diagnostic group, or every part of this stream, has disappeared.
    let selector = Part::of(
        0,
        "",
        &serde_json::json!({"native_stream":STREAM}),
        String::new(),
    );
    let source = parts
        .iter()
        .find(|p| p.native_stream == STREAM)
        .unwrap_or(&selector);
    let expected = Obligations::scan(raw(source)).expected(&source.attempt_id);
    let mut actual = Vec::new();
    for p in parts.iter().filter(|p| p.native_stream == STREAM) {
        let diagnostic = p
            .native_item_id
            .starts_with(&format!("diagnostic/{REASON}/"));
        let gap = p
            .native_item_id
            .strip_prefix("gap/")
            .and_then(|s| s.split('/').nth(1))
            == Some(REASON);
        if p.activity.as_deref() != Some(REASON) {
            if diagnostic || gap {
                return Err("reuse: missing activity".into());
            }
            continue;
        }
        if p.attempt_id != source.attempt_id {
            return Err("reuse: wrong attempt".into());
        }
        actual.push(Fact {
            offset: p.received_offset.ok_or("reuse: missing offset")?,
            name: p.native_item_id.clone(),
            block: p.block_id.clone(),
            part_kind: p.kind.clone(),
        });
    }
    actual.sort();
    if actual != expected {
        return Err(format!("reuse: expected {expected:?}, got {actual:?}"));
    }
    Ok(())
}
