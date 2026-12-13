//! DC-M4T02S3a: independent full received-fact-log model, synthetic pages/SSE (not live).
use super::*;
use crate::tui::fold::{InputView, MAX_INPUT_CACHE};
use hoh_core::persistence::{InputStateItem, InputsPage};
use serde_json::json;
use std::collections::BTreeMap;

const SEEDS: [u64; 4] = [
    0x200_201_202_203,
    0x5eed_cafe,
    0x0123_4567_89ab_cdef,
    0xfedc_ba98_7654_3210,
];
const SEQUENCES_PER_SEED: usize = 64;
const OPERATIONS: usize = 128;

#[derive(Clone)]
enum Fact {
    Page(i64, Vec<InputStateItem>),
    Event(Value),
}

// Reconstruct from the full received log every time, without calling any production fold or
// page-to-view helper. A page covers only its own IDs. Arrival order is not event order.
fn model(log: &[Fact], capacity: usize) -> (BTreeMap<String, InputView>, usize) {
    model_at(log, capacity, i64::MAX)
}

fn model_at(log: &[Fact], capacity: usize, watermark: i64) -> (BTreeMap<String, InputView>, usize) {
    let mut bases: BTreeMap<String, (i64, &InputStateItem)> = BTreeMap::new();
    let mut events = BTreeMap::new();
    for fact in log {
        match fact {
            Fact::Page(h, items) => {
                for item in items {
                    if *h > watermark {
                        continue;
                    }
                    if bases.get(&item.input_id).is_none_or(|(old, _)| old <= h) {
                        bases.insert(item.input_id.clone(), (*h, item));
                    }
                }
            }
            Fact::Event(event) => {
                let seq = event["seq"].as_i64().unwrap();
                if seq <= watermark {
                    events.entry(seq).or_insert(event);
                }
            }
        }
    }
    let mut expected = BTreeMap::new();
    for (id, (_, item)) in &bases {
        let states: &[&str] = match item.state.as_str() {
            "QUEUED" => &["QUEUED"],
            "DELIVERED" => &["QUEUED", "DELIVERED"],
            "APPLIED" => &["QUEUED", "DELIVERED", "APPLIED"],
            "REJECTED" => &["QUEUED", "REJECTED"],
            state => panic!("unexpected fixture state {state}"),
        };
        expected.insert(
            id.clone(),
            InputView {
                path: states.iter().map(|s| (*s).to_owned()).collect(),
                last_seq: item.last_seq.max(item.accept_seq),
                role: item.role.clone(),
                role_epoch: item.role_epoch,
                boundary: item.boundary.clone(),
                reason: item.rejection_reason.clone(),
            },
        );
    }
    for (seq, event) in events {
        let id = event["payload"]["input_id"].as_str().unwrap();
        if bases.get(id).is_some_and(|(h, _)| seq <= *h) {
            continue;
        }
        let entry = expected.entry(id.to_owned()).or_default();
        entry.last_seq = entry.last_seq.max(seq);
        let payload = &event["payload"];
        if let Some(state) = payload["to"].as_str()
            && entry.path.last().map(String::as_str) != Some(state)
        {
            entry.path.push(state.to_owned());
        }
        if let Some(role) = payload["role"].as_str() {
            entry.role = Some(role.to_owned());
        }
        if let Some(epoch) = payload["role_epoch"].as_i64() {
            entry.role_epoch = Some(epoch);
        }
        if let Some(boundary) = payload["boundary"].as_str() {
            entry.boundary = Some(boundary.to_owned());
        }
        if event["kind"] == "input.rejected" {
            entry.reason = payload["reason"].as_str().map(str::to_owned);
        }
    }
    let dropped = expected.len().saturating_sub(capacity);
    let mut ranked: Vec<_> = expected.into_iter().collect();
    ranked.sort_by(|(a, av), (b, bv)| (bv.last_seq, b).cmp(&(av.last_seq, a)));
    (ranked.into_iter().take(capacity).collect(), dropped)
}

fn item(id: &str, seq: i64, state: &str) -> InputStateItem {
    serde_json::from_value(json!({
        "input_id": id, "kind": "REPLY", "state": state, "accept_seq": seq, "last_seq": seq,
        "role": "commander", "role_epoch": 1, "boundary": "turn", "attempt_id": null,
        "rejection_reason": null, "rejection_source": null,
        "accept_source": {"event_seq":seq,"event_id":format!("e{seq}"),"kind":"input.accepted"},
        "state_source": {"event_seq":seq,"event_id":format!("e{seq}"),"kind":"input.queued"}, "public_block_id": null
    })).unwrap()
}

fn snapshot(h: i64, generation: i64) -> Value {
    json!({"run_id":"model-run", "state":"RUNNING", "watermark":h, "projection":{
        "mode":"BUILD", "ui":{"index_status":{"state":"ready","generation":generation},
        "input_states":[{"run_id":"model-run","watermark":h,"limit":100,"cursor":null}]}}})
}

fn page(h: i64, items: Vec<InputStateItem>) -> InputsPage {
    let tail = items.last().map_or("empty", |item| item.input_id.as_str());
    let next_cursor = Some(format!("cursor-{h}-{tail}"));
    InputsPage {
        items,
        watermark: h,
        next_cursor,
    }
}

fn event(seq: i64, id: &str, state: &str) -> Value {
    let kind = match state {
        "QUEUED" => "input.queued",
        "DELIVERED" => "input.delivered",
        "APPLIED" => "input.applied",
        "REJECTED" => "input.rejected",
        _ => unreachable!(),
    };
    json!({"seq":seq,"kind":kind,"payload":{"input_id":id,"to":state,"role":"commander","role_epoch":2,"boundary":"next_attempt","reason":"fixture rejection"}})
}

fn check(app: &App, log: &[Fact], capacity: usize, context: &str) -> Result<(), String> {
    let (expected, dropped) = model(log, capacity);
    let store = &app.run.as_ref().unwrap().folded;
    if store.input_counts().into_iter().any(|n| n > capacity) {
        return Err(format!(
            "{context}: excessive input owners {:?}",
            store.input_counts()
        ));
    }
    if store.inputs != expected {
        let id = expected
            .keys()
            .chain(store.inputs.keys())
            .find(|id| expected.get(*id) != store.inputs.get(*id))
            .unwrap();
        return Err(format!(
            "{context}: input {id}: actual {:?}, expected {:?}; sizes {} / {}",
            store.inputs.get(id),
            expected.get(id),
            store.inputs.len(),
            expected.len()
        ));
    }
    if (store.evicted_inputs > 0) != (dropped > 0) {
        return Err(format!(
            "{context}: dropped indicator {} != {dropped}",
            store.evicted_inputs
        ));
    }
    Ok(())
}

#[test]
fn s3_m4t02s3_201_203_input_store_matches_full_fact_log_fixed_seeds() {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s3fix2-model-")
        .tempdir()
        .unwrap();
    let mut failures = Vec::new();
    let mut operations = 0;
    for seed in SEEDS {
        for sequence in 0..SEQUENCES_PER_SEED {
            let result = sequence_run(dir.path(), seed, sequence, MAX_INPUT_CACHE, &mut operations);
            if let Err(error) = result {
                failures.push(error);
            }
        }
    }
    eprintln!(
        "input-store seeds={SEEDS:x?}; sequences={}; operations={operations}; cap={MAX_INPUT_CACHE}; operations_per_sequence={OPERATIONS}",
        SEEDS.len() * SEQUENCES_PER_SEED
    );
    assert!(
        failures.is_empty(),
        "{} of {} sequences failed; first failures:\n{}",
        failures.len(),
        SEEDS.len() * SEQUENCES_PER_SEED,
        failures
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

fn sequence_run(
    root: &std::path::Path,
    seed: u64,
    sequence: usize,
    capacity: usize,
    operations: &mut usize,
) -> Result<(), String> {
    let mut random = seed.wrapping_add(sequence as u64);
    let mut next = || {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        random
    };
    let mut app = App::open(root);
    app.attach("model-run", "RUNNING");
    app.run
        .as_mut()
        .unwrap()
        .folded
        .set_input_capacity_for_test(capacity);
    let mut h = 2000;
    let mut seq = h;
    let mut generation = 1;
    let mut invalid = false;
    let mut log = Vec::new();
    let initial_items: Vec<_> = (1..=capacity)
        .map(|n| item(&format!("in-{n:04}"), n as i64, "QUEUED"))
        .collect();
    let mut chunks = initial_items.chunks(100);
    let initial = page(h, chunks.next().unwrap().to_vec());
    app.projection(&snapshot(h, generation));
    assert!(app.apply_inputs_first_page("model-run", h, 100, &initial));
    log.push(Fact::Page(h, initial.items.clone()));
    check(&app, &log, capacity, "initial page")?;
    // Fill the cache through real-size pages, never a synthetic response above request.limit.
    for chunk in chunks {
        let cursor = app
            .run
            .as_ref()
            .unwrap()
            .input_paging
            .next_cursor
            .clone()
            .unwrap();
        let request = InputsPageRequest {
            run_id: "model-run".into(),
            watermark: h,
            limit: 100,
            cursor,
        };
        let p = page(h, chunk.to_vec());
        assert!(app.apply_inputs_next_page(&request, &p));
        log.push(Fact::Page(h, p.items));
        check(&app, &log, capacity, "initial continuation")?;
    }
    for step in 0..OPERATIONS {
        *operations += 1;
        let kind = if step < 3 {
            (step + sequence % 3) % 3
        } else {
            (next() % 7) as usize
        };
        let context =
            format!("cap={capacity} seed={seed:x} sequence={sequence} step={step} kind={kind}");
        match kind {
            0 => {
                // Exercise every previously received input, including evicted IDs. The binding
                // full-fact-log invariant must also hold when a new SSE makes an old ID recent.
                seq += 1;
                let (known, _) = model(&log, usize::MAX);
                let mut id = if step == 0 {
                    "in-0001".to_owned()
                } else if next() % 2 == 0 {
                    format!("live-{seq}")
                } else {
                    known
                        .keys()
                        .nth(next() as usize % known.len())
                        .unwrap()
                        .clone()
                };
                let state = match known
                    .get(&id)
                    .and_then(|v| v.path.last())
                    .map(String::as_str)
                {
                    None => "QUEUED",
                    Some("QUEUED") => {
                        if next() % 2 == 0 {
                            "DELIVERED"
                        } else {
                            "REJECTED"
                        }
                    }
                    Some("DELIVERED") => "APPLIED",
                    Some(_) => {
                        id = format!("live-{seq}");
                        "QUEUED"
                    }
                };
                let fact = event(seq, &id, state);
                app.event(&fact);
                log.push(Fact::Event(fact));
                // ADR-041 d27. Only the synthetic server retains the full log.
                // Answer the same id-scoped request as the real asynchronous reader.
                if let Some((_, missing, at)) = app.input_lookup() {
                    assert_eq!((missing.as_str(), at), (id.as_str(), seq));
                    let (all, _) = model_at(&log, usize::MAX, at);
                    let v = &all[&missing];
                    let mut answer = item(&missing, v.last_seq, v.path.last().unwrap());
                    answer.role.clone_from(&v.role);
                    answer.role_epoch = v.role_epoch;
                    answer.boundary.clone_from(&v.boundary);
                    answer.rejection_reason.clone_from(&v.reason);
                    app.input_answer(&missing, at, &page(at, vec![answer]));
                }
            }
            1 => {
                // Continuation contains previously unseen old inputs and may force eviction.
                let p = page(
                    h,
                    vec![item(&format!("older-{step}"), 1001 + step as i64, "QUEUED")],
                );
                if !invalid {
                    let cursor = app
                        .run
                        .as_ref()
                        .unwrap()
                        .input_paging
                        .next_cursor
                        .clone()
                        .unwrap();
                    let req = InputsPageRequest {
                        run_id: "model-run".into(),
                        watermark: h,
                        limit: 100,
                        cursor,
                    };
                    assert!(app.apply_inputs_next_page(&req, &p));
                    log.push(Fact::Page(h, p.items));
                }
            }
            2..=4 => {
                let old_h = h;
                if kind == 2 {
                    seq += 1;
                    h = seq;
                }
                if kind == 4 {
                    generation += 1;
                }
                app.projection(&snapshot(h, generation));
                // Real load_inputs_history uses this readiness query to request only page one.
                let needs_page = app.inputs_watermark() != Some(h);
                let expected_request = invalid || h != old_h || kind == 4;
                if needs_page != expected_request {
                    return Err(format!(
                        "{context}: first-page request={needs_page}, expected={expected_request} after snapshot H={h} generation={generation}"
                    ));
                }
                if needs_page {
                    // The synthetic server retains history even when the client evicts it.
                    let (known, _) = model_at(&log, usize::MAX, h);
                    let mut items: Vec<_> = initial
                        .items
                        .iter()
                        .take((capacity / 2).clamp(1, 100))
                        .cloned()
                        .collect();
                    for item in &mut items {
                        if let Some(view) = known.get(&item.input_id) {
                            item.state = view.path.last().unwrap().clone();
                            item.last_seq = view.last_seq;
                            item.role.clone_from(&view.role);
                            item.role_epoch = view.role_epoch;
                            item.boundary.clone_from(&view.boundary);
                            item.rejection_reason.clone_from(&view.reason);
                        }
                    }
                    assert!(
                        items
                            .iter()
                            .all(|item| item.accept_seq <= h && item.last_seq <= h)
                    );
                    let p = page(h, items);
                    assert!(app.apply_inputs_first_page("model-run", h, 100, &p));
                    log.push(Fact::Page(h, p.items));
                    invalid = false;
                }
            }
            5 => {
                let req = InputsPageRequest {
                    run_id: "model-run".into(),
                    watermark: h,
                    limit: 100,
                    cursor: format!("cursor-{h}"),
                };
                app.inputs_page_failed(&req, true);
                invalid = true;
            }
            6 => {
                if let Some(Fact::Event(fact)) =
                    log.iter().rev().find(|f| matches!(f, Fact::Event(_)))
                {
                    let fact = fact.clone();
                    app.event(&fact);
                    log.push(Fact::Event(fact));
                }
            }
            _ => unreachable!(),
        }
        check(&app, &log, capacity, &context)?;
    }
    Ok(())
}

#[test]
fn s3_m4t02s3_201_refresh_merges_per_input_coverage_and_post_page_deltas() {
    let mut store = crate::tui::fold::Projection::default();
    store.seed_inputs(
        10,
        &[item("covered", 3, "QUEUED"), item("omitted", 4, "QUEUED")],
    );
    store.absorb_all(&[
        event(9, "received-before-page-h", "QUEUED"),
        event(11, "covered", "DELIVERED"),
        event(12, "live-omitted", "QUEUED"),
        event(14, "covered", "APPLIED"),
    ]);
    let updated = item("covered", 11, "DELIVERED");
    assert!(store.seed_inputs_page(13, &page(13, vec![updated])));
    assert_eq!(
        store.inputs["covered"].path,
        ["QUEUED", "DELIVERED", "APPLIED"]
    );
    assert_eq!(store.inputs["covered"].last_seq, 14);
    assert_eq!(store.inputs["omitted"].path, ["QUEUED"]);
    assert_eq!(store.inputs["live-omitted"].path, ["QUEUED"]);
    assert_eq!(store.inputs["received-before-page-h"].path, ["QUEUED"]);
    let before = store.inputs.clone();
    store.absorb_all(&[event(14, "covered", "APPLIED")]);
    assert_eq!(store.inputs, before);
}

#[test]
fn s3_m4t02s3_201_203_input_store_matches_fact_log_at_small_caps() {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s3fix2-small-caps-")
        .tempdir()
        .unwrap();
    let mut failures = Vec::new();
    let mut operations = 0;
    for capacity in [3, 7, 17] {
        for seed in SEEDS {
            for sequence in 0..16 {
                if let Err(error) =
                    sequence_run(dir.path(), seed, sequence, capacity, &mut operations)
                {
                    failures.push(error);
                }
            }
        }
    }
    eprintln!(
        "input-store seeds={SEEDS:x?}; sequences=192; operations={operations}; caps=[3,7,17]; operations_per_sequence={OPERATIONS}"
    );
    assert!(
        failures.is_empty(),
        "{} of 192 small-cap sequences failed:\n{}",
        failures.len(),
        failures
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn s3_m4t02s3_203_evicted_input_later_delta_retains_received_base() {
    let mut store = crate::tui::fold::Projection::default();
    store.set_input_capacity_for_test(3);
    store.seed_inputs(
        10,
        &[
            item("old", 1, "QUEUED"),
            item("new-1", 2, "QUEUED"),
            item("new-2", 3, "QUEUED"),
        ],
    );
    assert!(store.append_inputs_page(10, &page(10, vec![item("new-3", 4, "QUEUED")])));
    assert!(!store.inputs.contains_key("old"));
    store.absorb_all(&[event(11, "old", "DELIVERED")]);
    assert!(store.needs_base("old"));
    assert_eq!(store.inputs["old"].path, ["DELIVERED"]);
    store.merge_input_page(11, &[item("old", 11, "DELIVERED")]);
    assert_eq!(store.inputs["old"].path, ["QUEUED", "DELIVERED"]);
    assert_eq!(store.inputs["old"].last_seq, 11);
    assert_eq!(store.inputs.len(), 3);
    assert!(store.evicted_inputs > 0);
}
