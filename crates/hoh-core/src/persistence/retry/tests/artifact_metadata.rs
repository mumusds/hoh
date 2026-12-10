//! REQ-012 producer regression: full effect integrity and pre-field recovery (DC-T05-KINDS r4 + r4a decision 2).
use super::*;
use crate::persistence::{ArtifactRow, PersistError};
use crate::reconcile::EffectState;

async fn running(dir: &tempfile::TempDir) -> R<(Store, PathBuf, String)> {
    let (store, path) = open(dir)?;
    artifact_world(&path, dir.path())?;
    let clock = at("2026-11-07T00:00:00Z")?;
    let attempts = tick(&store, clock).await?;
    assert_eq!(attempts.len(), 1);
    let attempt = attempts[0].clone();
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no dispatch")?;
    assert!(store.runner_received(notice, clock).await?);
    assert!(
        store
            .runner_running(
                &attempt,
                crate::persistence::AttemptFacts::default(),
                json!({})
            )
            .await?
    );
    Ok((store, path, attempt))
}

fn published(project: &Path, body: &[u8], text_kind: &str) -> R<ArtifactRow> {
    let sha = crate::objects::put_checked(project, body, 0, None)?;
    let path = crate::objects::relative_path(&sha);
    let value = json!({"artifact_id":format!("{sha}:{path}"),"sha256":sha,"path":path,
        "bytes":body.len(),"mime":"application/octet-stream","kind":"raw_log","name":"stdout.log",
        "text_kind":text_kind});
    let mut row = ArtifactRow::from_json(&value).ok_or("row")?;
    row.sha256 = sha;
    Ok(row)
}

async fn observed(
    store: &Store,
    attempt: &str,
    detail: Value,
    row: ArtifactRow,
) -> Result<bool, PersistError> {
    store
        .runner_effect_with_artifacts(
            attempt,
            &crate::reconcile::work_key(attempt),
            EffectState::Started,
            EffectState::Observed,
            json!({"success":true,"artifacts":[detail]}),
            vec![row],
        )
        .await
}

#[test]
fn artifact_json_round_trips_classification_and_accepts_historical_absence() -> R {
    let dir = tempfile::tempdir()?;
    for (body, kind) in [
        (b"text".as_slice(), "text"),
        (b"nul\0".as_slice(), "binary"),
    ] {
        let row = published(dir.path(), body, kind)?;
        assert_eq!(row.json()["text_kind"], kind);
        assert_eq!(
            serde_json::to_vec(&ArtifactRow::from_json(&row.json()).ok_or("row")?.json())?,
            serde_json::to_vec(&row.json())?,
            "byte-for-byte JSON round trip"
        );
        assert_eq!(
            ArtifactRow::from_json(&row.json())
                .ok_or("roundtrip")?
                .json(),
            row.json()
        );
        let encoded = serde_json::to_value(&row)?;
        let decoded: ArtifactRow = serde_json::from_value(encoded.clone())?;
        assert_eq!(decoded.json(), row.json(), "pending Facts uses serde too");
        let mut historical = encoded;
        historical
            .as_object_mut()
            .ok_or("object")?
            .remove("text_kind");
        let decoded: ArtifactRow = serde_json::from_value(historical)?;
        assert!(decoded.json().get("text_kind").is_none());
    }
    Ok(())
}

#[test]
fn classified_artifact_event_is_preserved_and_charged_by_sse_byte_bounding() -> R {
    let dir = tempfile::tempdir()?;
    let row = published(dir.path(), b"SSE classification", "text")?;
    let event = crate::persistence::EventRow {
        seq: 19,
        project_id: "P".into(),
        event_id: "record/evidence".into(),
        run_id: Some("R".into()),
        kind: "evidence.recorded".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        payload: json!({"candidate_id":"C","kind":"check","artifacts":[row.json()]}),
    };
    let json = crate::persistence::sse_event_json(&event);
    assert_eq!(json["payload"], event.payload);
    assert_eq!(json["payload"]["artifacts"][0]["text_kind"], "text");
    assert_eq!(
        crate::persistence::sse_event_bytes(&event),
        format!("id: 19\ndata: {json}\n\n").len()
    );
    Ok(())
}

#[tokio::test]
async fn normal_attempt_artifact_commit_preserves_registered_text_kind() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path, attempt) = running(&dir).await?;
    let row = published(dir.path(), b"normal attempt output", "text")?;
    assert!(observed(&store, &attempt, row.json(), row.clone()).await?);
    let conn = Connection::open(path)?;
    let payload: String = conn.query_row(
        "SELECT payload_json FROM events WHERE kind='attempt.artifacts'",
        [],
        |r| r.get(0),
    )?;
    let payload: Value = serde_json::from_str(&payload)?;
    assert_eq!(payload["items"][0], row.json());
    assert_eq!(payload["items"][0]["text_kind"], "text");
    let kind: String = conn.query_row(
        "SELECT text_kind FROM ui_object_metadata WHERE object_sha256=?1",
        [row.sha256.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(kind, "text");
    Ok(())
}

#[tokio::test]
async fn effect_rejects_each_changed_identity_on_either_side() -> R {
    for typed_side in [false, true] {
        for (field, changed) in [
            ("sha256", json!("f".repeat(64))),
            ("path", json!("changed/path")),
            ("bytes", json!(999)),
            ("mime", json!("changed/mime")),
            ("kind", json!("changed-kind")),
            ("name", json!("changed-name")),
        ] {
            let dir = tempfile::tempdir()?;
            let (store, path, attempt) = running(&dir).await?;
            let row = published(dir.path(), b"identity", "text")?;
            let mut altered = row.json();
            altered[field] = changed;
            // artifact_id is derived from sha/path; change it consistently to isolate the other identity field.
            altered["artifact_id"] = json!(format!(
                "{}:{}",
                altered["sha256"].as_str().ok_or("sha")?,
                altered["path"].as_str().ok_or("path")?
            ));
            let (detail, typed) = if typed_side {
                (
                    row.json(),
                    ArtifactRow::from_json(&altered).ok_or("altered row")?,
                )
            } else {
                (altered, row)
            };
            assert!(
                matches!(
                    observed(&store, &attempt, detail, typed).await,
                    Err(PersistError::IntegrityViolation(_))
                ),
                "{field}, typed={typed_side}"
            );
            let state: String = Connection::open(path)?.query_row(
                "SELECT state FROM effects WHERE effect_key=?1",
                [crate::reconcile::work_key(&attempt)],
                |r| r.get(0),
            )?;
            assert_eq!(state, "STARTED", "failed publication rolls back");
        }
    }
    Ok(())
}

#[tokio::test]
async fn effect_rederives_a_supplied_artifact_id() -> R {
    let dir = tempfile::tempdir()?;
    let (store, _, attempt) = running(&dir).await?;
    let row = published(dir.path(), b"id", "text")?;
    let mut detail = row.json();
    detail["artifact_id"] = json!("another-artifact");
    let reparsed = ArtifactRow::from_json(&detail).ok_or("rederived row")?;
    assert_eq!(reparsed.json()["artifact_id"], row.json()["artifact_id"]);
    assert!(observed(&store, &attempt, detail, row).await?);
    Ok(())
}

#[tokio::test]
async fn recovered_effect_fills_either_missing_kind_from_registration() -> R {
    for typed_side in [false, true] {
        let dir = tempfile::tempdir()?;
        let (store, path, attempt) = running(&dir).await?;
        let row = published(dir.path(), b"registered before crash", "text")?;
        // This fixture represents a registration committed before the crash (also in release libtests).
        register_before_crash(&path, &row)?;
        let mut historical = row.json();
        historical
            .as_object_mut()
            .ok_or("object")?
            .remove("text_kind");
        let (detail, typed) = if typed_side {
            (
                row.json(),
                ArtifactRow::from_json(&historical).ok_or("old row")?,
            )
        } else {
            (historical, row)
        };
        assert!(observed(&store, &attempt, detail, typed).await?);
        let payload: String = Connection::open(path)?.query_row(
            "SELECT payload_json FROM events WHERE kind='attempt.artifacts'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(
            serde_json::from_str::<Value>(&payload)?["items"][0]["text_kind"],
            "text"
        );
    }
    Ok(())
}

#[tokio::test]
async fn effect_fills_missing_kind_from_stored_bytes_without_registration() -> R {
    for typed_side in [false, true] {
        for (bytes, kind) in [
            (b"plain".as_slice(), "text"),
            (b"nul\0".as_slice(), "binary"),
        ] {
            let dir = tempfile::tempdir()?;
            let (store, path, attempt) = running(&dir).await?;
            let mut row = published(dir.path(), bytes, kind)?;
            // Neither MIME nor name may supply the missing classification.
            row.mime = "text/plain".into();
            row.name = "looks-like-text.txt".into();
            let mut historical = row.json();
            historical
                .as_object_mut()
                .ok_or("object")?
                .remove("text_kind");
            let (detail, typed) = if typed_side {
                (
                    row.json(),
                    ArtifactRow::from_json(&historical).ok_or("old row")?,
                )
            } else {
                (historical, row)
            };
            assert!(observed(&store, &attempt, detail, typed).await?);
            let payload: String = Connection::open(&path)?.query_row(
                "SELECT payload_json FROM events WHERE kind='attempt.artifacts'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(
                serde_json::from_str::<Value>(&payload)?["items"][0]["text_kind"],
                kind
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn effect_missing_kind_without_registration_requires_readable_object() -> R {
    for missing in [true, false] {
        let dir = tempfile::tempdir()?;
        let (store, _, attempt) = running(&dir).await?;
        let row = published(dir.path(), b"missing or unreadable", "text")?;
        let object = dir.path().join(&row.path);
        std::fs::remove_file(&object)?;
        if !missing {
            std::fs::create_dir(&object)?;
        }
        let mut detail = row.json();
        detail.as_object_mut().ok_or("object")?.remove("text_kind");
        assert!(
            matches!(
                observed(&store, &attempt, detail, row).await,
                Err(PersistError::IntegrityViolation(_))
            ),
            "missing={missing}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn effect_missing_kind_uses_registration_and_rejects_a_different_kind() -> R {
    for typed_side in [false, true] {
        let dir = tempfile::tempdir()?;
        let (store, path, attempt) = running(&dir).await?;
        let row = published(dir.path(), b"durable metadata", "text")?;
        register_before_crash(&path, &row)?;
        change_registered_kind(&path, &row.sha256, "binary")?;
        let mut historical = row.json();
        historical
            .as_object_mut()
            .ok_or("object")?
            .remove("text_kind");
        let (detail, typed) = if typed_side {
            (
                row.json(),
                ArtifactRow::from_json(&historical).ok_or("old row")?,
            )
        } else {
            (historical, row)
        };
        assert!(matches!(
            observed(&store, &attempt, detail, typed).await,
            Err(PersistError::IntegrityViolation(_))
        ));
    }
    Ok(())
}

#[tokio::test]
async fn effect_rejects_differing_text_kinds() -> R {
    let dir = tempfile::tempdir()?;
    let (store, _, attempt) = running(&dir).await?;
    let row = published(dir.path(), b"text kind integrity", "text")?;
    let mut detail = row.json();
    detail["text_kind"] = json!("binary");
    assert!(matches!(
        observed(&store, &attempt, detail, row).await,
        Err(PersistError::IntegrityViolation(_))
    ));
    Ok(())
}

#[tokio::test]
async fn pre_field_observed_effect_survives_store_reopen_and_real_reconcile() -> R {
    use crate::reconcile::{Disposition, Effect, Process, Unfinished, dispose};
    let dir = tempfile::tempdir()?;
    let (store, path, attempt) = running(&dir).await?;
    let row = published(dir.path(), b"pre-field committed output", "text")?;
    let mut historical = row.json();
    historical
        .as_object_mut()
        .ok_or("object")?
        .remove("text_kind");
    // Persist the old publication format through the real writer entry, then reopen the store.
    // No typed producer survives the crash. Reconcile settles OBSERVED work rather than
    // re-publishing it through runner::effect's typed comparison (tested separately above).
    assert!(
        store
            .runner_effect(
                &attempt,
                &crate::reconcile::work_key(&attempt),
                EffectState::Started,
                EffectState::Observed,
                json!({"success":true,"artifacts":[historical.clone()]})
            )
            .await?
    );
    let read_event = || -> R<String> {
        Ok(Connection::open(&path)?.query_row(
            "SELECT payload_json FROM events WHERE kind='attempt.artifacts'",
            [],
            |r| r.get(0),
        )?)
    };
    let before = read_event()?;
    assert_eq!(
        serde_json::from_str::<Value>(&before)?["items"][0],
        historical
    );
    drop(row);
    drop(store);
    let (store, _) = open(&dir)?;
    let now = at("2026-11-07T00:01:00Z")?;
    let rows = store.reconcile_scan("p1", now).await?;
    let found = rows
        .iter()
        .find(|r| r.attempt_id == attempt)
        .ok_or("unfinished attempt")?;
    assert_eq!(found.work_outcome, Some(true));
    let process = Process::Gone {
        basis: "fixture_without_process".into(),
    };
    let disposition = dispose(&Unfinished {
        attempt_id: attempt.clone(),
        state: found.state,
        task_state: found.task_state,
        process: process.clone(),
        effects: found
            .effects
            .iter()
            .map(|e| Effect {
                key: e.key.clone(),
                state: e.state,
                observation: None,
            })
            .collect(),
        lease_expired: found.lease_expired,
        work_outcome: found.work_outcome,
        writer: found.writer,
        verifier: found.verifier,
    });
    assert!(matches!(disposition, Disposition::Completed { .. }));
    store
        .reconcile_apply(found.clone(), disposition, process, "reconcile", now, 0)
        .await?;
    let state: String = Connection::open(&path)?.query_row(
        "SELECT state FROM attempts WHERE attempt_id=?1",
        [&attempt],
        |r| r.get(0),
    )?;
    assert_eq!(state, "SETTLED");
    let effect: String = Connection::open(&path)?.query_row(
        "SELECT state FROM effects WHERE effect_key=?1",
        [crate::reconcile::work_key(&attempt)],
        |r| r.get(0),
    )?;
    assert_eq!(effect, "COMMITTED");
    assert_eq!(
        read_event()?,
        before,
        "recovery preserves historical publication bytes"
    );
    assert!(store.reconcile_scan("p1", now).await?.is_empty());
    Ok(())
}
