//! Resource pin publication shares the StartRun/checkpoint transaction. No schema changes (ADR-034).
use super::{
    PersistError, sqlite_error,
    writer::{self, Intent, NewEvent},
};
use crate::resource_bundle::Pin;
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn latest(
    conn: &Connection,
    run: &str,
    role: &str,
    version: Option<&str>,
) -> Result<Option<Pin>, PersistError> {
    let text: Option<String> = conn.query_row(
        "SELECT payload_json FROM events WHERE run_id = ?1 AND kind = 'resource.pinned' AND json_extract(payload_json, '$.role') = ?2 AND (?3 IS NULL OR json_extract(payload_json, '$.resource_bundle_version') = ?3) ORDER BY seq DESC LIMIT 1",
        params![run, role, version], |r| r.get(0)).optional().map_err(sqlite_error)?;
    text.map(|s| {
        serde_json::from_str(&s).map_err(|e| PersistError::IntegrityViolation(e.to_string()))
    })
    .transpose()
}

pub(super) fn events(
    conn: &Connection,
    project: &str,
    run: &str,
    roles: impl IntoIterator<Item = String>,
    ctx: &writer::Ctx<'_>,
) -> Result<Vec<NewEvent>, PersistError> {
    let bundle = ctx.resource_bundle;
    // Objects are relative to the store, not an untrusted repo_path row. The host always opens <project>/.hoh/state.db.
    let db = conn.path().ok_or_else(|| {
        PersistError::Storage("resource pins need a file-backed store".to_owned())
    })?;
    let state = std::path::Path::new(db)
        .parent()
        .ok_or_else(|| PersistError::Storage("store has no parent".to_owned()))?;
    let root = if state.file_name().is_some_and(|n| n == ".hoh") {
        state.parent().unwrap_or(state)
    } else {
        state
    };
    let mut pin = None;
    let mut events = Vec::new();
    for role in roles {
        let old = latest(conn, run, &role, None)?;
        if old
            .as_ref()
            .is_some_and(|p| p.resource_bundle_version == bundle.version())
        {
            continue;
        }
        let saved = match &pin {
            Some(p) => p,
            None => pin.insert(
                bundle
                    .store_with_fault(
                        root,
                        ctx.min_free_bytes(),
                        ctx.public_available_bytes(),
                        &|step| ctx.public_put_step(step),
                    )
                    .map_err(|e| match e {
                        crate::objects::PutError::LowSpace(low) => PersistError::StorageLowSpace {
                            available_bytes: low.available_bytes,
                            required_bytes: low.required_bytes,
                            min_free_bytes: low.min_free_bytes,
                        },
                        crate::objects::PutError::Io(io) if crate::space::is_space_error(&io) => {
                            let len = serde_json::to_vec(bundle).ok().map(|b| b.len() as u64);
                            let low = crate::space::low_space_after_io(
                                &root.join(".hoh"),
                                len,
                                ctx.min_free_bytes(),
                            );
                            PersistError::StorageLowSpace {
                                available_bytes: low.available_bytes,
                                required_bytes: low.required_bytes,
                                min_free_bytes: low.min_free_bytes,
                            }
                        }
                        crate::objects::PutError::Io(io) => {
                            PersistError::Storage(format!("object store disk I/O error: {io}"))
                        }
                    })?,
            ),
        };
        // Published on this same writer, before the resource-root event commits.
        conn.execute(
            "DELETE FROM ui_object_tombstones WHERE object_sha256=?1",
            [saved.bundle_sha256.as_str()],
        )
        .map_err(sqlite_error)?;
        let previous_seq: i64 = conn.query_row("SELECT coalesce(max(seq), 0) FROM events WHERE run_id = ?1 AND kind = 'resource.pinned' AND json_extract(payload_json, '$.role') = ?2", params![run,role],|r|r.get(0)).map_err(sqlite_error)?;
        events.push(NewEvent {
            intent: Intent::Progress, project_id: project.to_owned(), run_id: Some(run.to_owned()),
            event_id: crate::ids::child_id(run, &format!("resource/{}/{}/after-{previous_seq}", crate::layout::component(&role), saved.resource_bundle_version)),
            kind: crate::kinds::ProducedEventKind::ResourcePinned,
            payload: serde_json::json!({"role": role, "resource_bundle_version": saved.resource_bundle_version, "bundle_sha256": saved.bundle_sha256}),
        });
    }
    Ok(events)
}

#[cfg(test)]
mod tests;
