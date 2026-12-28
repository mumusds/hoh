//! `m4_measure stats --project P --hoh H`: what the product's own query function does for the requests the scale probe
//! recorded, over the stopped clone P (M4-T10 S4 R3.9). Standard input is a JSON array of them; standard output one array of
//! an answer for each, in order: the page as the route gives it (`seqs`, `next_cursor`, `watermark`) and the work of its
//! statements (`descriptors_decoded`, `fullscan_steps`). H is the measured `hoh`, the second process of the store's WAL
//! self-test. It decides nothing: scripts/product/m4measure/scale_judge.py does.

use super::{Args, R};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{Reader, Store, TimelineFilter};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// One recorded request of a Run's timeline.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    run_id: String,
    limit: usize,
    watermark: i64,
    iteration_id: Option<String>,
    attempt_id: Option<String>,
    cursor: Option<String>,
}

fn answer(reader: &Reader, request: Request) -> R<Value> {
    let filter = TimelineFilter {
        run_id: Some(request.run_id),
        limit: request.limit,
        watermark: Some(request.watermark),
        iteration_id: request.iteration_id,
        attempt_id: request.attempt_id,
        cursor: request.cursor,
        ..Default::default()
    };
    let (page, descriptors_decoded, fullscan_steps) = reader
        .timeline_page_work("run_timeline", &filter)
        .map_err(|e| format!("{filter:?}: {e:?}"))?;
    let seqs: Vec<i64> = page.items.iter().map(|item| item.seq).collect();
    Ok(
        json!({"seqs": seqs, "next_cursor": page.next_cursor, "watermark": page.watermark,
              "descriptors_decoded": descriptors_decoded, "fullscan_steps": fullscan_steps}),
    )
}

pub(super) fn run(args: &Args) -> R<i32> {
    let project = Path::new(args.get("project")?);
    let requests: Vec<Request> = serde_json::from_reader(std::io::stdin().lock())?;
    let mut options = hoh_app::host::HostConfig::new(project).store;
    options.wal_probe = Some(ProbeCommand {
        program: args.get("hoh")?.into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    });
    let reader = Store::open(&project.join(".hoh/state.db"), options)?.reader()?;
    let answers = requests
        .into_iter()
        .map(|request| answer(&reader, request))
        .collect::<R<Vec<_>>>()?;
    println!("{}", Value::from(answers));
    Ok(0)
}
