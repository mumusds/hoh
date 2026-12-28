//! Bound pagination cursors, shared query errors and `InputStatePageRef` (CR-028 §2, C3, Q12).

use super::query_sql::read_sql::RouteSql;
use super::read_handle::RouteReads;
use super::{PersistError, sqlite_error};
use rusqlite::{Connection, OptionalExtension, Params, Row, Statement, StatementStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Measured SQLite execution work and payload decode count for a single query page (DC-M4T03S5a).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct QueryStats {
    pub(super) rows_read: usize,
    pub(super) payloads_decoded: usize,
    /// Of these, the ones decoded for a Timeline descriptor; a Run's lifecycle payloads are not (M4-T10 S4 R3.9).
    pub(super) descriptors_decoded: usize,
    pub(super) vm_steps: u64,
    pub(super) fullscan_steps: u64,
    pub(super) statements: u64,
    pub(super) compiled_statements: u64,
}

impl QueryStats {
    #[inline]
    pub(super) fn record_stmt(&mut self, stmt: &Statement<'_>) {
        self.statements += 1;
        // Run survives cache reuse; the first execution belongs to a freshly compiled statement.
        // Include automatic schema-driven recompilations, then reset only that delta counter.
        self.compiled_statements += u64::from(stmt.get_status(StatementStatus::Run) == 1)
            + u64::try_from(stmt.get_status(StatementStatus::RePrepare)).unwrap_or(0);
        self.vm_steps = self
            .vm_steps
            .saturating_add(u64::try_from(stmt.get_status(StatementStatus::VmStep)).unwrap_or(0));
        self.fullscan_steps = self.fullscan_steps.saturating_add(
            u64::try_from(stmt.get_status(StatementStatus::FullscanStep)).unwrap_or(0),
        );
        if !super::query_sql::counted::active() {
            stmt.reset_status(StatementStatus::RePrepare);
            stmt.reset_status(StatementStatus::VmStep);
            stmt.reset_status(StatementStatus::FullscanStep);
        }
    }

    pub(super) fn registered_row<T, P, F>(
        &mut self,
        conn: &Connection,
        id: super::query_sql::StmtId,
        params: P,
        f: F,
    ) -> Result<T, PersistError>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    {
        let mut statement = super::query_sql::stmt(conn, id)?;
        let result = statement.query_row(params, f);
        self.record_stmt(&statement);
        result.map_err(sqlite_error)
    }

    pub(super) fn registered_row_optional<T, P, F>(
        &mut self,
        conn: &Connection,
        id: super::query_sql::StmtId,
        params: P,
        f: F,
    ) -> Result<Option<T>, PersistError>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    {
        let mut statement = super::query_sql::stmt(conn, id)?;
        let result = statement.query_row(params, f).optional();
        self.record_stmt(&statement);
        result.map_err(sqlite_error)
    }

    /// ADR-044 D3 (DCT-RR2-451): `registered_row` for a CR-044 route of getRun's chain, which holds a route handle and
    /// names a `RouteSql`, so a Plain statement or a `StmtId` outside the route register does not compile here.
    pub(super) fn read_row<T, P, F>(
        &mut self,
        db: &dyn RouteReads,
        sql: RouteSql,
        params: P,
        f: F,
    ) -> Result<T, PersistError>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    {
        let mut statement = db.registered(sql)?;
        let result = statement.query_row(params, f);
        self.record_stmt(&statement);
        result.map_err(sqlite_error)
    }

    /// `registered_row_optional` for a CR-044 route of getRun's chain (ADR-044 D3).
    pub(super) fn read_row_optional<T, P, F>(
        &mut self,
        db: &dyn RouteReads,
        sql: RouteSql,
        params: P,
        f: F,
    ) -> Result<Option<T>, PersistError>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    {
        let mut statement = db.registered(sql)?;
        let result = statement.query_row(params, f).optional();
        self.record_stmt(&statement);
        result.map_err(sqlite_error)
    }
}

/// Optional measurement hook: zero `sqlite3_stmt_status` overhead when `None` (production),
/// exact per-statement VM-step and fullscan-step accounting when `Some` (budget tests).
#[inline]
pub(super) fn record_stmt_opt(stats: Option<&mut QueryStats>, stmt: &Statement<'_>) {
    if let Some(s) = stats {
        s.record_stmt(stmt);
    }
}

/// Opaque cursor bound to route, run, canonical query digest (including limit), watermark H,
/// index generation, and route-specific seek position, protected by an unkeyed SHA-256 checksum (Q12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub route: String,
    pub run: Option<String>,
    pub query_digest: String,
    pub h: i64,
    pub generation: i64,
    pub position: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCursor {
    route: String,
    run: Option<String>,
    query_digest: String,
    h: i64,
    generation: i64,
    position: String,
    checksum: String,
}

/// Why a cursor was rejected during decoding or verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CursorError {
    Malformed,
    ChecksumMismatch,
    RouteMismatch,
    RunMismatch,
    QueryMismatch,
    WatermarkMismatch,
    GenerationExpired {
        cursor_generation: i64,
        current_generation: i64,
    },
}

impl std::fmt::Display for CursorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed => f.write_str("cursor is malformed"),
            Self::ChecksumMismatch => f.write_str("cursor checksum mismatch"),
            Self::RouteMismatch => f.write_str("cursor belongs to another route"),
            Self::RunMismatch => f.write_str("cursor belongs to another run"),
            Self::QueryMismatch => f.write_str("cursor does not match query parameters"),
            Self::WatermarkMismatch => f.write_str("cursor does not match requested watermark"),
            Self::GenerationExpired {
                cursor_generation,
                current_generation,
            } => write!(
                f,
                "cursor generation {cursor_generation} expired (current generation {current_generation})"
            ),
        }
    }
}

impl std::error::Error for CursorError {}

/// Exact OpenAPI `InputStatePageRef` (`{run_id, watermark, limit, cursor}`, CR-028 C3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputStatePageRef {
    pub run_id: String,
    pub watermark: i64,
    pub limit: usize,
    pub cursor: Option<String>,
}

/// Shared error surface for typed read queries (timeline, evidence, inputs).
#[derive(Debug)]
pub enum QueryError {
    Invalid {
        param: &'static str,
        message: String,
    },
    RunNotFound(String),
    CursorExpired {
        snapshot_watermark: i64,
        message: String,
    },
    IndexRebuilding,
    Store(PersistError),
}

impl From<PersistError> for QueryError {
    fn from(err: PersistError) -> Self {
        match err {
            PersistError::Busy(ref msg) if msg.contains("index_rebuilding") => {
                Self::IndexRebuilding
            }
            other => Self::Store(other),
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            if let Ok(encoded) = serde_json::to_string(s) {
                out.push_str(&encoded);
            }
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            for (idx, key) in keys.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                if let Ok(encoded) = serde_json::to_string(key) {
                    out.push_str(&encoded);
                }
                out.push(':');
                if let Some(v) = map.get(key) {
                    write_canonical_json(v, out);
                }
            }
            out.push('}');
        }
    }
}

/// Canonical SHA-256 hex digest of a JSON query-parameter descriptor.
pub fn query_digest(params: &Value) -> String {
    let mut canonical = String::new();
    write_canonical_json(params, &mut canonical);
    sha256_hex(canonical.as_bytes())
}

fn cursor_checksum(cursor: &Cursor) -> String {
    let mut hasher = Sha256::new();
    let feed_str = |h: &mut Sha256, s: &str| {
        h.update((s.len() as u64).to_be_bytes());
        h.update(s.as_bytes());
    };
    feed_str(&mut hasher, &cursor.route);
    match &cursor.run {
        Some(run) => {
            hasher.update([1u8]);
            feed_str(&mut hasher, run);
        }
        None => hasher.update([0u8]),
    }
    feed_str(&mut hasher, &cursor.query_digest);
    hasher.update(cursor.h.to_be_bytes());
    hasher.update(cursor.generation.to_be_bytes());
    feed_str(&mut hasher, &cursor.position);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64URL[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64URL[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64URL[((triple >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(B64URL[(triple & 0x3f) as usize] as char);
        }
    }
    out
}

fn b64url_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

fn b64url_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3 + 2);
    for chunk in bytes.chunks(4) {
        let v0 = u32::from(b64url_val(chunk[0])?);
        let v1 = u32::from(b64url_val(chunk[1])?);
        match chunk.len() {
            2 => {
                // Non-canonical trailing bits are rejected.
                if (v1 & 0x0f) != 0 {
                    return None;
                }
                out.push(((v0 << 2) | (v1 >> 4)) as u8);
            }
            3 => {
                let v2 = u32::from(b64url_val(chunk[2])?);
                if (v2 & 0x03) != 0 {
                    return None;
                }
                out.push(((v0 << 2) | (v1 >> 4)) as u8);
                out.push((((v1 & 0x0f) << 4) | (v2 >> 2)) as u8);
            }
            4 => {
                let v2 = u32::from(b64url_val(chunk[2])?);
                let v3 = u32::from(b64url_val(chunk[3])?);
                out.push(((v0 << 2) | (v1 >> 4)) as u8);
                out.push((((v1 & 0x0f) << 4) | (v2 >> 2)) as u8);
                out.push((((v2 & 0x03) << 6) | v3) as u8);
            }
            _ => return None,
        }
    }
    Some(out)
}

impl Cursor {
    /// Encode as URL-safe base64 JSON carrying an unkeyed SHA-256 checksum (Q12).
    pub fn encode(&self) -> String {
        let wire = WireCursor {
            route: self.route.clone(),
            run: self.run.clone(),
            query_digest: self.query_digest.clone(),
            h: self.h,
            generation: self.generation,
            position: self.position.clone(),
            checksum: cursor_checksum(self),
        };
        let bytes = serde_json::to_vec(&wire).unwrap_or_default();
        b64url_encode(&bytes)
    }

    /// Decode and validate the unkeyed SHA-256 checksum.
    pub fn decode(raw: &str) -> Result<Self, CursorError> {
        let bytes = b64url_decode(raw).ok_or(CursorError::Malformed)?;
        let wire: WireCursor =
            serde_json::from_slice(&bytes).map_err(|_| CursorError::Malformed)?;
        if wire.h < 0 || wire.generation < 0 {
            return Err(CursorError::Malformed);
        }
        let cursor = Self {
            route: wire.route,
            run: wire.run,
            query_digest: wire.query_digest,
            h: wire.h,
            generation: wire.generation,
            position: wire.position,
        };
        let expected = cursor_checksum(&cursor);
        if wire.checksum != expected {
            return Err(CursorError::ChecksumMismatch);
        }
        Ok(cursor)
    }

    /// Verify route, run, query digest and optional explicit watermark (everything except index generation).
    pub fn verify_binding(
        &self,
        expected_route: &str,
        expected_run: Option<&str>,
        expected_query_digest: &str,
        explicit_h: Option<i64>,
    ) -> Result<(), CursorError> {
        if self.route != expected_route {
            return Err(CursorError::RouteMismatch);
        }
        if self.run.as_deref() != expected_run {
            return Err(CursorError::RunMismatch);
        }
        if self.query_digest != expected_query_digest {
            return Err(CursorError::QueryMismatch);
        }
        if explicit_h.is_some_and(|h| h != self.h) {
            return Err(CursorError::WatermarkMismatch);
        }
        Ok(())
    }

    /// Verify index generation against the active generation.
    pub fn verify_generation(&self, current_generation: i64) -> Result<(), CursorError> {
        if self.generation != current_generation {
            return Err(CursorError::GenerationExpired {
                cursor_generation: self.generation,
                current_generation,
            });
        }
        Ok(())
    }

    /// Verify route, run, query digest, optional explicit watermark, and index generation.
    /// Binding mismatches are checked before generation expiry so tampered/cross-query cursors
    /// never masquerade as 410 CURSOR_EXPIRED.
    pub fn verify(
        &self,
        expected_route: &str,
        expected_run: Option<&str>,
        expected_query_digest: &str,
        explicit_h: Option<i64>,
        current_generation: i64,
    ) -> Result<(), CursorError> {
        self.verify_binding(
            expected_route,
            expected_run,
            expected_query_digest,
            explicit_h,
        )?;
        self.verify_generation(current_generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cursor_roundtrips_and_verifies_exact_binding() {
        let digest = query_digest(&json!({"limit": 100, "level": "iteration"}));
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            digest,
            query_digest(&json!({"level": "iteration", "limit": 100}))
        );

        let cursor = Cursor {
            route: "timeline".to_owned(),
            run: Some("run-1".to_owned()),
            query_digest: digest.clone(),
            h: 42,
            generation: 1,
            position: "17".to_owned(),
        };
        let encoded = cursor.encode();
        assert!(!encoded.is_empty());
        assert!(
            encoded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "base64url without padding: {encoded}"
        );
        let decoded = Cursor::decode(&encoded).expect("decode valid cursor");
        assert_eq!(decoded, cursor);
        decoded
            .verify("timeline", Some("run-1"), &digest, Some(42), 1)
            .expect("verify exact binding");
        decoded
            .verify("timeline", Some("run-1"), &digest, None, 1)
            .expect("verify with omitted watermark");
    }

    #[test]
    fn cursor_rejects_tampering_and_field_mismatches() {
        let digest = query_digest(&json!({"limit": 10}));
        let cursor = Cursor {
            route: "inputs".to_owned(),
            run: Some("run-a".to_owned()),
            query_digest: digest.clone(),
            h: 99,
            generation: 2,
            position: "5:inp-1".to_owned(),
        };
        let encoded = cursor.encode();
        let mut tampered = encoded.clone().into_bytes();
        let mid = tampered.len() / 2;
        tampered[mid] = if tampered[mid] == b'A' { b'B' } else { b'A' };
        let tampered = String::from_utf8(tampered).expect("ascii");
        assert!(matches!(
            Cursor::decode(&tampered),
            Err(CursorError::Malformed | CursorError::ChecksumMismatch)
        ));

        // JSON with forged position but original checksum is caught by ChecksumMismatch.
        let mut wire: WireCursor =
            serde_json::from_slice(&b64url_decode(&encoded).expect("b64")).expect("json");
        wire.position = "999:other".to_owned();
        let forged = b64url_encode(&serde_json::to_vec(&wire).expect("ser"));
        assert_eq!(Cursor::decode(&forged), Err(CursorError::ChecksumMismatch));

        let decoded = Cursor::decode(&encoded).expect("valid");
        assert_eq!(
            decoded.verify("timeline", Some("run-a"), &digest, Some(99), 2),
            Err(CursorError::RouteMismatch)
        );
        assert_eq!(
            decoded.verify("inputs", Some("run-b"), &digest, Some(99), 2),
            Err(CursorError::RunMismatch)
        );
        let other_digest = query_digest(&json!({"limit": 20}));
        assert_eq!(
            decoded.verify("inputs", Some("run-a"), &other_digest, Some(99), 2),
            Err(CursorError::QueryMismatch)
        );
        assert_eq!(
            decoded.verify("inputs", Some("run-a"), &digest, Some(100), 2),
            Err(CursorError::WatermarkMismatch)
        );
        assert_eq!(
            decoded.verify("inputs", Some("run-a"), &digest, Some(99), 3),
            Err(CursorError::GenerationExpired {
                cursor_generation: 2,
                current_generation: 3,
            })
        );
        assert_eq!(
            decoded.verify("inputs", Some("run-b"), &digest, Some(99), 3),
            Err(CursorError::RunMismatch)
        );
    }

    #[test]
    fn input_state_page_ref_serializes_exact_c3_shape() {
        let page_ref = InputStatePageRef {
            run_id: "run-1".to_owned(),
            watermark: 55,
            limit: 100,
            cursor: None,
        };
        assert_eq!(
            serde_json::to_value(&page_ref).expect("serialize"),
            json!({
                "run_id": "run-1",
                "watermark": 55,
                "limit": 100,
                "cursor": null,
            })
        );
    }
}
