//! The slow-client pair on a small project (M4-T10 S3-A R6): one row, run by hand.

use crate::{R, small_project_on_disk};
use serde_json::{Value, json};

/// S3-A R6: two subscriptions of the load's Run, the slow one without a read for 30 s: the fast one's p95 over all 10,000 lines
/// is at most 500 ms, both are the reference replay through E, and each stream's own gauges are within 500 items and 1 MiB.
#[test]
#[ignore = "the lead's slow-client pair on a small project (S3-A R6): release build, some three minutes"]
fn t10s3a_a_slow_client_holds_up_no_other_on_a_small_project() -> R {
    let out = small_project_on_disk(include_str!("slow.py"), &[])?;
    println!("clause: {:#}", out["clause"]);
    println!("pair {} s, files {}", out["pair_s"], out["files"]);
    assert_eq!(out["problems"], json!([]), "{out}");
    let resources = out["resources"].as_array().ok_or("no resources")?;
    assert!(resources.iter().all(|r| r["ended"] == true), "{out}");
    assert_eq!(out["reread"], true, "{out}");
    let clause: &Value = &out["clause"];
    assert_eq!(clause["status"], "PASS", "{clause}");
    assert_eq!(clause["fast"]["count"], 10_000, "{clause}");
    Ok(())
}
