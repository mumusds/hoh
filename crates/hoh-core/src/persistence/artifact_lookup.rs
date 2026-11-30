//! The artifact-row lookup shared by `GET /v1/artifacts/{id}` (`Reader::artifact`, slice 4) and
//! `GET /v1/artifacts/{id}/search` (`Reader::artifact_record`, CR-028 §2): one statement, one tombstone rule
//! (M4T03INT2-R2). Neither route writes its own copy of the SQL.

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

/// One registered artifact with its lifecycle facts, as both readers see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ArtifactRow {
    pub(super) artifact_id: String,
    pub(super) sha256: String,
    pub(super) path: String,
    pub(super) bytes: u64,
    pub(super) mime: String,
    /// A tombstone exists for the digest at this artifact's path, which only the canonical path can have.
    pub(super) collected: bool,
    pub(super) text_kind: Option<String>,
}

/// GC deletes canonical objects only (`Reader::artifact`): a tombstone collects the artifact registered at the
/// digest's canonical path, never a copy registered at another path (a raw log kept in place). One statement
/// serves both routes, so the rule cannot drift between GET and search.
const ARTIFACT_ROW: &str = "SELECT a.artifact_id, a.sha256, a.path, a.bytes, a.mime, \
     EXISTS(SELECT 1 FROM ui_object_tombstones t WHERE t.object_sha256 = a.sha256 \
            AND a.path = ('.hoh/objects/sha256/' || substr(a.sha256, 1, 2) || '/' || a.sha256)), \
     m.text_kind \
     FROM artifacts a LEFT JOIN ui_object_metadata m ON m.object_sha256 = a.sha256 \
     WHERE a.artifact_id = ?1";

/// The registered artifact `artifact_id`, or `None` when no such id is registered.
pub(super) fn row(
    conn: &Connection,
    artifact_id: &str,
) -> Result<Option<ArtifactRow>, PersistError> {
    let found = conn
        .query_row(ARTIFACT_ROW, [artifact_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, bool>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })
        .optional()
        .map_err(sqlite_error)?;
    let Some((artifact_id, sha256, path, bytes_i64, mime, collected, text_kind)) = found else {
        return Ok(None);
    };
    let bytes = u64::try_from(bytes_i64).map_err(|_| {
        PersistError::IntegrityViolation(format!("artifact {artifact_id} has negative byte size"))
    })?;
    Ok(Some(ArtifactRow {
        artifact_id,
        sha256,
        path,
        bytes,
        mime,
        collected,
        text_kind,
    }))
}

/// The search route's view of the row (`Reader::artifact_record`).
pub(super) fn by_id(
    conn: &Connection,
    artifact_id: &str,
) -> Result<Option<ArtifactRecord>, PersistError> {
    Ok(row(conn, artifact_id)?.map(ArtifactRecord::from))
}

impl From<ArtifactRow> for ArtifactRecord {
    fn from(r: ArtifactRow) -> Self {
        Self {
            artifact_id: r.artifact_id,
            sha256: r.sha256,
            path: r.path,
            bytes: r.bytes,
            mime: r.mime,
            tombstoned: r.collected,
            text_kind: r.text_kind,
        }
    }
}
