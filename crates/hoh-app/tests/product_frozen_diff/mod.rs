//! S5B0-R-200 / REQ-012, REQ-064: the scripted agent completes through the real product runner.
use super::*;

#[tokio::test]
async fn writer_completion_freezes_its_run_base_stats_and_stored_patch() -> R {
    let world = World::new()?;
    let body = world.claude_body(None)?;
    let marker = "*RESULT*) python3";
    assert_eq!(
        body.matches(marker).count(),
        1,
        "one scripted writer result"
    );
    // This fake's turn writes and commits after runner records workspace_start. All git and completion
    // behavior under test is real; no installed agent or model is involved.
    let body = body.replacen(marker,
        "*RESULT*) printf 'pub fn a() { /* completed writer */ }\\n' > src/lib.rs; /usr/bin/git add src/lib.rs && /usr/bin/git -c user.name=fixture -c user.email=fixture@example.invalid commit -qm writer || exit 1; python3", 1);
    world.script("claude", &body)?;
    let spec_sha = verified_project(&world)?;
    let project = world.project();
    let base = git(&project, &["rev-parse", "HEAD"])?.trim().to_owned();
    let host = start_when_free(world.config()).await?;
    let result = async {
        let (_, _, candidate) = first_qa_prompt(&world, &host, &spec_sha).await?;
        let start = query(&project,
            "SELECT json_extract(payload_json,'$.head') FROM events WHERE kind='attempt.workspace_start'
             AND json_extract(payload_json,'$.attempt_id')='T-RESULT/attempt-1'")?;
        assert_eq!(start, base, "runner recorded the writer's actual starting commit");
        let committed = git(&project, &["rev-parse", "HEAD"])?.trim().to_owned();
        assert_ne!(committed, base, "the scripted writer committed a real change");
        let event: Value = serde_json::from_str(&query(&project,
            "SELECT payload_json FROM events WHERE kind='candidate.frozen'")?)?;
        assert_eq!(event["candidate_id"], candidate);
        assert_eq!(event["diff_base"], base, "completion passes the Run base into freeze");
        assert_eq!(event["diff_stats"], json!({"files_changed":1,"insertions":1,"deletions":1}));
        let artifacts = event["artifacts"].as_array().ok_or("diff artifacts")?;
        assert_eq!(artifacts.len(), 1);
        let artifact = &artifacts[0];
        assert_eq!(artifact["kind"], "candidate_diff");
        assert_eq!(artifact["name"], "candidate.diff");
        assert_eq!(artifact["text_kind"], "text");
        let sha = artifact["sha256"].as_str().ok_or("diff sha")?;
        let path = artifact["path"].as_str().ok_or("diff path")?;
        assert_eq!(path, hoh_core::objects::relative_path(sha));
        assert_eq!(artifact["artifact_id"], format!("{sha}:{path}"));
        let bytes = hoh_core::objects::get(&project, sha)?;
        assert_eq!(artifact["bytes"], bytes.len());
        assert_eq!(hoh_core::specindex::digest(&bytes), sha);
        let expected = git(&project,
            &["diff","--binary","--no-ext-diff","--no-textconv","--no-color",&base,&committed])?;
        assert_eq!(bytes, expected.as_bytes());
        assert!(expected.contains("+pub fn a() { /* completed writer */ }"));
        assert_eq!(query(&project, &format!(
            "SELECT count(*) FROM artifacts a JOIN ui_object_metadata m ON m.object_sha256=a.sha256
             WHERE a.sha256='{sha}' AND a.path='{path}' AND a.bytes={} AND m.text_kind='text'",bytes.len()))?, "1");
        Ok(())
    }.await;
    host.shutdown().await;
    world.stop_fakes()?;
    result
}
