//! Read-only artifact metadata lookup for `/v1/artifacts/{artifact_id}/search` (CR-028 §2).

use super::{PersistError, sqlite_error};
use rusqlite::{Connection, OptionalExtension};

/// Registered artifact row joined with object lifecycle tombstone and text classification metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactRecord {
    pub artifact_id: String,
    pub sha256: String,
    pub path: String,
    pub bytes: u64,
    pub mime: String,
    pub tombstoned: bool,
    pub text_kind: Option<String>,
}

pub(super) fn by_id(
    conn: &Connection,
    artifact_id: &str,
) -> Result<Option<ArtifactRecord>, PersistError> {
    // GC deletes canonical objects only (`Reader::artifact`): a tombstone collects the artifact registered at the
    // digest's canonical path, never a copy registered at another path (a raw log kept in place).
    let row = conn
        .query_row(
            "SELECT a.artifact_id, a.sha256, a.path, a.bytes, a.mime, \
                    EXISTS(SELECT 1 FROM ui_object_tombstones t WHERE t.object_sha256 = a.sha256 \
                           AND a.path = ('.hoh/objects/sha256/' || substr(a.sha256, 1, 2) || '/' || a.sha256)), \
                    m.text_kind \
             FROM artifacts a \
             LEFT JOIN ui_object_metadata m ON m.object_sha256 = a.sha256 \
             WHERE a.artifact_id = ?1",
            [artifact_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((artifact_id, sha256, path, bytes_i64, mime, tombstoned, text_kind)) = row else {
        return Ok(None);
    };
    let bytes = u64::try_from(bytes_i64).map_err(|_| {
        PersistError::IntegrityViolation(format!("artifact {artifact_id} has negative byte size"))
    })?;
    Ok(Some(ArtifactRecord {
        artifact_id,
        sha256,
        path,
        bytes,
        mime,
        tombstoned,
        text_kind,
    }))
}
