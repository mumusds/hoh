//! Public occurrence identities are distinct from reusable content-addressed objects and input delivery.
use super::{PersistError, sqlite_error, writer};
use crate::public_output::digest;
use crate::{
    ids::child_id,
    public_output::{NativeHit, PublicEndGap, PublicKind, PublicPart, Row, WITHHELD},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
type NativeIdentity = (
    String,
    String,
    String,
    String,
    Option<i64>,
    Option<String>,
    i64,
    Option<String>,
);
const INLINE: usize = 16 << 10;
const SEGMENT: usize = 1 << 20;
/// Bytes of `text` whose content-addressed segments are not already sealed objects.
fn unsealed_segment_bytes(root: &std::path::Path, text: &str) -> u64 {
    let mut rest = text;
    let mut missing = 0u64;
    while !rest.is_empty() {
        let mut end = rest.len().min(SEGMENT);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        if !crate::objects::present(root, &digest(&rest[..end])) {
            missing += end as u64;
        }
        rest = &rest[end..];
    }
    missing
}

/// What every public event of an attempt names (DC-M4T09c): the facts [`native`] binds.
struct Identity {
    project: String,
    run: String,
    task: String,
    role: String,
    epoch: Option<i64>,
    session: Option<String>,
    revision: i64,
    spec: Option<String>,
    /// Whether its role binding is still this attempt's epoch and the attempt is RUNNING.
    current: bool,
}

fn identity(tx: &Transaction<'_>, attempt: &str) -> Result<Option<Identity>, PersistError> {
    let facts:Option<NativeIdentity>=tx.query_row("SELECT r.project_id,t.run_id,t.task_id,t.role,a.role_epoch,a.session_id,a.config_revision,t.spec_id FROM attempts a JOIN tasks t USING(task_id) JOIN runs r USING(run_id) WHERE attempt_id=?1",[attempt],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).optional().map_err(sqlite_error)?;
    let Some((project, run, task, role, epoch, session, revision, spec)) = facts else {
        return Ok(None);
    };
    let current:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM role_bindings b JOIN attempts a ON a.attempt_id=?1 WHERE b.run_id=?2 AND b.role=?3 AND b.role_epoch=?4 AND a.state='RUNNING')",params![attempt,run,role,epoch],|r|r.get(0)).map_err(sqlite_error)?;
    Ok(Some(Identity {
        project,
        run,
        task,
        role,
        epoch,
        session,
        revision,
        spec,
        current,
    }))
}

static GAP_KIND: crate::kinds::ProducedEventKind = PublicKind::Gap.produced_kind();

/// The one builder of a `public.gap` event (DC-M4T09c), whatever left the hole: a native stream left unfinished, a
/// dropped body, an interrupted attempt, or output lost by process end or a lost drain. Every gap carries the
/// attempt's identity, so a session-filtered view shows it beside the session's blocks; `fields` add what is specific
/// to the gap and never replace an identity field.
fn gap(
    id: &Identity,
    attempt: &str,
    key: &str,
    block: &str,
    reason: &str,
    fields: serde_json::Map<String, Value>,
) -> writer::NewEvent {
    let mut payload = json!({"block_id":block,"attempt_id":attempt,"run_id":id.run,"task_id":id.task,"role":id.role,"role_epoch":id.epoch,"session_id":id.session,"config_revision":id.revision,"spec_id":id.spec,"current":id.current,"reason":reason,"complete":false});
    for (name, value) in fields {
        if payload.get(&name).is_none() {
            payload[name] = value;
        }
    }
    writer::NewEvent {
        intent: writer::Intent::Record,
        project_id: id.project.clone(),
        run_id: Some(id.run.clone()),
        event_id: child_id(attempt, key),
        kind: GAP_KIND,
        payload,
    }
}

/// Where a native part sits in its stream: a gap in its place names the same.
fn place(part: &PublicPart) -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    map.insert("native_stream".into(), json!(part.native_stream));
    map.insert("native_item_id".into(), json!(part.native_item_id));
    map.insert("received_offset".into(), json!(part.received_offset));
    map.insert("part".into(), json!(part.part));
    map.insert("stream".into(), json!(part.stream));
    map.insert("first_offset".into(), json!(part.first_offset));
    map
}

pub(super) fn accepted(
    tx: &Transaction<'_>,
    run: &str,
    input: &str,
    text: &str,
    target: Option<&str>,
    ctx: &writer::Ctx<'_>,
) -> Result<(), PersistError> {
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM public_input_blocks WHERE input_id=?1)",
            [input],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    if exists {
        return Ok(());
    }
    let (project, spec): (String, Option<String>) = tx
        .query_row(
            "SELECT project_id,spec_id FROM runs WHERE run_id=?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(sqlite_error)?;
    let role = target.unwrap_or("commander");
    let epoch: Option<i64> = tx
        .query_row(
            "SELECT role_epoch FROM role_bindings WHERE run_id=?1 AND role=?2",
            params![run, role],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let block = child_id(input, "public");
    let mut payload = json!({"block_id":block,"input_id":input,"speaker":"user","role":role,"role_epoch":epoch,"attempt_id":Value::Null,"session_id":Value::Null,"task_id":Value::Null,"spec_id":spec,"stream":"text","first_offset":0,"sha256":digest(&text),"complete":true});
    let segments = body(tx, &text, &mut payload, ctx, false)?;
    let seq = writer::insert_event(
        tx,
        &writer::NewEvent {
            intent: writer::Intent::Progress,
            project_id: project,
            run_id: Some(run.into()),
            event_id: child_id(input, "public/message"),
            kind: crate::kinds::ProducedEventKind::PublicMessage,
            payload,
        },
    )?;
    occurrences(tx, &segments, None, Some(input), &block, "text", 0, seq)?;
    tx.execute(
        "INSERT INTO public_input_blocks(input_id,block_id,created_seq) VALUES(?1,?2,?3)",
        params![input, block, seq],
    )
    .map_err(sqlite_error)?;
    Ok(())
}

pub(super) fn native(
    conn: &mut Connection,
    attempt: &str,
    epoch: i64,
    part: &PublicPart,
    ctx: &writer::Ctx<'_>,
) -> Result<NativeHit, PersistError> {
    let tx = writer::begin(conn, ctx)?;
    let hit = native_in(&tx, attempt, epoch, part, ctx)?;
    if matches!(hit, NativeHit::Fresh(_)) {
        writer::commit(tx, ctx)?;
    }
    Ok(hit)
}

/// What one public group may write: CR-028 §5.1 (l.135, l.304) "单 writer 分批（每批≤500 行/1 MiB）", counted by
/// [`writer::Meter`] while the group writes (DC-C5SSE-COUNT): every row a write statement changed, and every byte of
/// every value bound to it (events, live index, native parts, object rows, segments, references alike).
const GROUP_ROW_LIMIT: u64 = 500;
const GROUP_BYTE_LIMIT: u64 = 1 << 20;

/// Parts already waiting, in channel order, in one transaction (DC-C5SSE). An error rolls the group back.
/// After each part the group checks what it wrote so far; over the batch bound, or with a changed row no write
/// statement counted, it rolls back before COMMIT with [`PersistError::BatchLimit`] and the parts take the single path.
/// It commits when a part was written now: a prior-hit group does not fsync.
pub(super) fn native_group(
    conn: &mut Connection,
    attempt: &str,
    epoch: i64,
    parts: &[PublicPart],
    ctx: &writer::Ctx<'_>,
) -> Result<Vec<NativeHit>, PersistError> {
    let tx = writer::begin(conn, ctx)?;
    let before = tx.total_changes();
    let meter = writer::Meter::start();
    let mut stored_now = false;
    let mut hits: Vec<NativeHit> = Vec::with_capacity(parts.len());
    for part in parts {
        let hit = native_in(&tx, attempt, epoch, part, ctx)?;
        stored_now |= matches!(hit, NativeHit::Fresh(_));
        hits.push(hit);
        let written = meter.written();
        let unmetered_rows = tx
            .total_changes()
            .saturating_sub(before)
            .saturating_sub(written.rows);
        if written.rows > GROUP_ROW_LIMIT || written.bytes > GROUP_BYTE_LIMIT || unmetered_rows > 0
        {
            drop(tx);
            return Err(PersistError::BatchLimit {
                rows: written.rows,
                bytes: written.bytes,
                unmetered_rows,
            });
        }
    }
    drop(meter);
    if stored_now {
        writer::commit(tx, ctx)?;
    }
    Ok(hits)
}

impl Row {
    fn from_payload(seq: i64, kind: &str, payload: &Value) -> Result<Self, PersistError> {
        let bytes = if let Some(text) = payload["text"].as_str() {
            Some(text.len() as u64)
        } else {
            payload["refs"].as_array().and_then(|refs| {
                refs.iter()
                    .try_fold(0u64, |n, r| n.checked_add(r["bytes"].as_u64()?))
            })
        };
        Ok(Self {
            seq,
            kind: kind.to_owned(),
            block_id: payload["block_id"]
                .as_str()
                .ok_or_else(|| {
                    PersistError::IntegrityViolation("public event has no block id".into())
                })?
                .to_owned(),
            complete: payload["complete"].as_bool().ok_or_else(|| {
                PersistError::IntegrityViolation("public event has no completion flag".into())
            })?,
            stream: payload["stream"].as_str().map(str::to_owned),
            first_offset: payload["first_offset"].as_u64(),
            bytes,
            sha256: payload["sha256"].as_str().map(str::to_owned),
        })
    }

    fn insert(tx: &Transaction<'_>, event: &writer::NewEvent) -> Result<Self, PersistError> {
        let seq = writer::insert_event(tx, event)?;
        Self::from_payload(seq, event.kind.as_str(), &event.payload)
    }

    fn read(
        conn: &Connection,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Option<Self>, PersistError> {
        let event: Option<(i64, String, String)> = conn
            .query_row(sql, params, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(sqlite_error)?;
        event
            .map(|(seq, kind, json)| {
                let payload = serde_json::from_str(&json).map_err(|e| {
                    PersistError::IntegrityViolation(format!("public event payload: {e}"))
                })?;
                Self::from_payload(seq, &kind, &payload)
            })
            .transpose()
    }

    fn prior(
        conn: &Connection,
        attempt: &str,
        stream: &str,
        item: &str,
        part: i64,
    ) -> Result<Option<Self>, PersistError> {
        Self::read(
            conn,
            "SELECT e.seq,e.kind,e.payload_json FROM public_native_parts p JOIN events e ON e.seq=p.created_seq WHERE p.attempt_id=?1 AND p.native_stream=?2 AND p.native_item_id=?3 AND p.part=?4",
            params![attempt, stream, item, part],
        )
    }
}

/// Which of `keys` already have a committed native-part row, and whether that row's event is a gap. No transaction:
/// this runs on the writer connection after the group job that may have committed them.
pub(super) fn committed_parts(
    conn: &Connection,
    attempt: &str,
    keys: &[(String, String, u64)],
) -> Result<Vec<crate::public_output::CommittedPart>, PersistError> {
    let mut found = Vec::new();
    for (stream, item, part) in keys {
        let Ok(part_n) = i64::try_from(*part) else {
            continue;
        };
        if let Some(row) = Row::prior(conn, attempt, stream, item, part_n)? {
            found.push(crate::public_output::CommittedPart {
                native_stream: stream.clone(),
                native_item_id: item.clone(),
                part: *part,
                gap: crate::kinds::ProducedEventKind::is_public_gap(&row.kind),
                row,
            });
        }
    }
    Ok(found)
}

// events_run_kind(run_id, kind, seq) narrows the lookup to this run's gap events.
// Read their actual block ids, independent of native-key aliases and replay order.
const BLOCK_HAS_GAP: &str = "SELECT EXISTS(SELECT 1 FROM events WHERE run_id=?1 AND kind=?2 AND json_extract(payload_json,'$.block_id')=?3)";

/// [`native`] in `tx`: the event actually linked to the native key, including a prior hit.
fn native_in(
    tx: &Transaction<'_>,
    attempt: &str,
    epoch: i64,
    part: &PublicPart,
    ctx: &writer::Ctx<'_>,
) -> Result<NativeHit, PersistError> {
    let Some(id) = identity(tx, attempt)? else {
        return Err(PersistError::IntegrityViolation(
            "public output has no attempt".into(),
        ));
    };
    if id.epoch != Some(epoch) || epoch <= 0 {
        return Err(PersistError::IntegrityViolation(
            "public output epoch differs from its attempt".into(),
        ));
    }
    if let Some(row) = Row::prior(
        tx,
        attempt,
        &part.native_stream,
        &part.native_item_id,
        sql_number(part.part)?,
    )? {
        return Ok(NativeHit::Prior(row));
    }
    let block = PublicPart::block_id(attempt, &part.native_stream, &part.block_key);
    let key = format!(
        "public-part/{}/{}/{}",
        part.native_stream, part.native_item_id, part.part
    );
    // A native gap part (a stream left unfinished) is a gap like any other: built by the one gap builder.
    if part.kind == PublicKind::Gap {
        let reason = part.activity.as_deref().unwrap_or("native_gap");
        let mut fields = place(part);
        fields.insert("activity".into(), json!(part.activity));
        if let Some(bytes) = part.withheld_bytes {
            fields.insert("withheld_bytes".into(), json!(bytes));
        }
        let row = Row::insert(tx, &gap(&id, attempt, &key, &block, reason, fields))?;
        writer::write_sql(
            tx,
            "INSERT INTO public_native_parts(attempt_id,native_stream,native_item_id,part,block_id,received_offset,created_seq) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                attempt,
                part.native_stream,
                part.native_item_id,
                sql_number(part.part)?,
                block,
                sql_number(part.received_offset)?,
                row.seq
            ],
        )?;
        return Ok(NativeHit::Fresh(row));
    }
    let Identity {
        project,
        run,
        task,
        role,
        session,
        revision,
        spec,
        current,
        ..
    } = id;
    // A native user echo with an accepted input_id links to the existing user block instead of duplicating it (CR-028 §2.2).
    if let Some(input_id) = &part.input_id {
        if let Some(row) = Row::read(
            tx,
            "SELECT e.seq,e.kind,e.payload_json FROM public_input_blocks b JOIN events e ON e.seq=b.created_seq WHERE b.input_id=?1",
            [input_id],
        )? {
            let block = &row.block_id;
            writer::write_sql(
                tx,
                "INSERT INTO public_native_parts(attempt_id,native_stream,native_item_id,part,block_id,received_offset,created_seq) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    attempt,
                    part.native_stream,
                    part.native_item_id,
                    sql_number(part.part)?,
                    block,
                    sql_number(part.received_offset)?,
                    row.seq
                ],
            )?;
            return Ok(NativeHit::Fresh(row));
        }
        // Unverifiable echo: never impersonate a new accepted user submission; record its native source explicitly.
        let block = child_id(
            attempt,
            &format!("public/{}/echo/{}", part.native_stream, part.native_item_id),
        );
        let payload = json!({
            "block_id": block,
            "attempt_id": attempt,
            "run_id": run,
            "task_id": task,
            "role": role,
            "role_epoch": epoch,
            "session_id": session,
            "config_revision": revision,
            "spec_id": spec,
            "native_stream": part.native_stream,
            "native_item_id": part.native_item_id,
            "received_offset": part.received_offset,
            "part": part.part,
            "input_id": input_id,
            "source": "native_echo",
            "activity": "unverified_native_user_echo",
            "current": current,
            "complete": true,
        });
        let event_id = child_id(
            attempt,
            &format!(
                "public-part/{}/{}/{}",
                part.native_stream, part.native_item_id, part.part
            ),
        );
        let row = Row::insert(
            tx,
            &writer::NewEvent {
                intent: writer::Intent::Record,
                project_id: project,
                run_id: Some(run),
                event_id,
                kind: PublicKind::Diagnostic.produced_kind(),
                payload,
            },
        )?;
        writer::write_sql(
            tx,
            "INSERT INTO public_native_parts(attempt_id,native_stream,native_item_id,part,block_id,received_offset,created_seq) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                attempt,
                part.native_stream,
                part.native_item_id,
                sql_number(part.part)?,
                block,
                sql_number(part.received_offset)?,
                row.seq
            ],
        )?;
        return Ok(NativeHit::Fresh(row));
    }
    // This transaction also sees gaps inserted by earlier members of the group.
    // A drain downgrade is final, including during end takeover.
    let has_gap = part.needs_coverage()
        && tx
            .query_row(BLOCK_HAS_GAP, params![run, GAP_KIND.as_str(), block], |r| {
                r.get::<_, bool>(0)
            })
            .map_err(sqlite_error)?;
    let complete = part.complete && !has_gap;
    let mut payload = json!({"block_id":block,"attempt_id":attempt,"run_id":run,"task_id":task,"role":role,"role_epoch":epoch,"session_id":session,"config_revision":revision,"spec_id":spec,"native_stream":part.native_stream,"native_item_id":part.native_item_id,"received_offset":part.received_offset,"part":part.part,"stream":part.stream,"first_offset":part.first_offset,"speaker":part.speaker,"name":part.name,"activity":part.activity,"model":part.model,"usage":part.usage,"redacted":part.redacted,"complete":complete,"current":current,"sha256":part.digest()});
    if let Some(frame_kind) = &part.frame_kind {
        payload["frame_kind"] = json!(frame_kind);
    }
    if let Some(count) = part.count {
        payload["count"] = json!(count);
    }
    let segments = body(tx, &part.text, &mut payload, ctx, true)?;
    let event_id = child_id(attempt, &key);
    // Record semantics preserve a stopped attempt's history without moving its Run or current activity.
    let row = Row::insert(
        tx,
        &writer::NewEvent {
            intent: writer::Intent::Record,
            project_id: project,
            run_id: Some(run),
            event_id,
            kind: part.kind.produced_kind(),
            payload,
        },
    )?;
    occurrences(
        tx,
        &segments,
        Some(attempt),
        None,
        &block,
        &part.stream,
        part.first_offset,
        row.seq,
    )?;
    writer::write_sql(
        tx,
        "INSERT INTO public_native_parts(attempt_id,native_stream,native_item_id,part,block_id,received_offset,created_seq) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            attempt,
            part.native_stream,
            part.native_item_id,
            sql_number(part.part)?,
            block,
            sql_number(part.received_offset)?,
            row.seq
        ],
    )?;
    Ok(NativeHit::Fresh(row))
}

/// The gap of a dropped public body (M4T09R-201): the identity [`native`] binds, the dropped part's place
/// (stream, first_offset, received_offset) and why, in the part's own block, so a session-filtered view shows it.
pub(super) fn dropped(
    conn: &mut Connection,
    attempt: &str,
    epoch: i64,
    drop: &crate::public_output::PublicDrop,
    ctx: &writer::Ctx<'_>,
) -> Result<Option<i64>, PersistError> {
    let part = &drop.part;
    let tx = writer::begin(conn, ctx)?;
    let Some(id) = identity(&tx, attempt)? else {
        return Err(PersistError::IntegrityViolation(
            "public gap has no attempt".into(),
        ));
    };
    if id.epoch != Some(epoch) || epoch <= 0 {
        return Err(PersistError::IntegrityViolation(
            "public gap epoch differs from its attempt".into(),
        ));
    }
    let prior:Option<i64>=tx.query_row("SELECT created_seq FROM public_native_parts WHERE attempt_id=?1 AND native_stream=?2 AND native_item_id=?3 AND part=?4",params![attempt,part.native_stream,part.native_item_id,sql_number(part.part)?],|r|r.get(0)).optional().map_err(sqlite_error)?;
    if let Some(seq) = prior {
        return Ok(Some(seq));
    }
    let block = child_id(
        attempt,
        &format!("public/{}/{}", part.native_stream, part.block_key),
    );
    let mut fields = place(part);
    fields.insert("dropped_bytes".into(), json!(drop.dropped_bytes));
    for (key, value) in &drop.details {
        fields.entry(key.clone()).or_insert_with(|| value.clone());
    }
    let key = format!(
        "public/gap/{}/{}/{}/{}",
        part.native_stream, part.received_offset, part.native_item_id, part.part
    );
    let seq = writer::insert_event(&tx, &gap(&id, attempt, &key, &block, &drop.reason, fields))?;
    tx.execute("INSERT INTO public_native_parts(attempt_id,native_stream,native_item_id,part,block_id,received_offset,created_seq) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![attempt,part.native_stream,part.native_item_id,sql_number(part.part)?,block,sql_number(part.received_offset)?,seq]).map_err(sqlite_error)?;
    writer::commit(tx, ctx)?;
    Ok(Some(seq))
}

fn body(
    tx: &Transaction<'_>,
    text: &str,
    payload: &mut Value,
    ctx: &writer::Ctx<'_>,
    streaming: bool,
) -> Result<Vec<super::runner::ArtifactRow>, PersistError> {
    if text.len() <= INLINE {
        payload["text"] = json!(text);
        return Ok(Vec::new());
    }
    let root = tx
        .path()
        .and_then(|p| std::path::Path::new(p).parent())
        .and_then(std::path::Path::parent)
        .ok_or_else(|| {
            PersistError::Storage("public object needs a file-backed project database".into())
        })?;
    let min_free = ctx.min_free_bytes();
    // DC-C5SSE-SPACE: the preflight charges only the bytes written now (CR-028 l.247 refuses only a new object
    // write). A segment already sealed, e.g. by a rolled-back group, is neither charged nor deleted; when every
    // segment is sealed nothing new is written and min_free refuses nothing. A streamed body still reserves at
    // least one 1 MiB segment.
    let write_bytes = if streaming {
        let missing = unsealed_segment_bytes(root, text);
        (missing > 0).then(|| missing.max(SEGMENT as u64))
    } else {
        Some(text.len() as u64)
    };
    if let Some(write_bytes) = write_bytes
        && let Err(err) = crate::space::preflight_with(
            &root.join(".hoh"),
            Some(write_bytes),
            min_free,
            ctx.public_available_bytes(),
        )
    {
        return Err(match err {
            crate::space::SpaceError::LowSpace(low) => PersistError::StorageLowSpace {
                available_bytes: low.available_bytes,
                required_bytes: low.required_bytes,
                min_free_bytes: low.min_free_bytes,
            },
            crate::space::SpaceError::Io(io) => PersistError::Storage(io.to_string()),
        });
    }
    let mut rest = text;
    let mut segments = Vec::new();
    while !rest.is_empty() {
        let mut end = rest.len().min(SEGMENT);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let bytes = &rest.as_bytes()[..end];
        let sha = crate::objects::put_public_with_fault(
            root,
            bytes,
            min_free,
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
                let low = crate::space::low_space_after_io(
                    &root.join(".hoh"),
                    Some(write_bytes.unwrap_or(bytes.len() as u64)),
                    min_free,
                );
                PersistError::StorageLowSpace {
                    available_bytes: low.available_bytes,
                    required_bytes: low.required_bytes,
                    min_free_bytes: low.min_free_bytes,
                }
            }
            crate::objects::PutError::Io(io) => {
                PersistError::Storage(format!("public object seal: {io}"))
            }
        })?;
        let row = super::runner::ArtifactRow {
            path: crate::objects::relative_path(&sha),
            text_kind: sha.text_classification().map(Into::into),
            sha256: sha,
            bytes: bytes.len() as u64,
            mime: "text/plain; charset=utf-8".into(),
            kind: "public_segment".into(),
            name: "public text".into(),
        };
        super::runner::register(tx, std::slice::from_ref(&row))?;
        segments.push(row);
        rest = &rest[end..];
    }
    payload["refs"] = json!(
        segments
            .iter()
            .map(super::runner::ArtifactRow::json)
            .collect::<Vec<_>>()
    );
    Ok(segments)
}
#[allow(clippy::too_many_arguments)]
fn occurrences(
    tx: &Transaction<'_>,
    segments: &[super::runner::ArtifactRow],
    attempt: Option<&str>,
    input: Option<&str>,
    block: &str,
    stream: &str,
    first: u64,
    seq: i64,
) -> Result<(), PersistError> {
    let mut offset = first;
    for segment in segments {
        let artifact = super::runner::artifact_id(&segment.sha256, &segment.path);
        writer::write_sql(
            tx,
            "INSERT INTO public_segments(artifact_id,attempt_id,input_id,block_id,stream,first_offset,bytes,sha256,sealed,created_seq) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,1,?9)",
            params![
                artifact,
                attempt,
                input,
                block,
                stream,
                sql_number(offset)?,
                sql_number(segment.bytes)?,
                segment.sha256,
                seq
            ],
        )?;
        writer::write_sql(
            tx,
            "INSERT OR IGNORE INTO ui_object_references(owner_kind,owner_id,object_sha256,artifact_id) VALUES('public_block',?1,?2,?3)",
            params![block, segment.sha256, artifact],
        )?;
        offset += segment.bytes;
    }
    Ok(())
}
#[cfg(test)]
mod tests;

fn sql_number(n: u64) -> Result<i64, PersistError> {
    i64::try_from(n)
        .map_err(|_| PersistError::IntegrityViolation("public offset exceeds SQLite range".into()))
}

/// An attempt's interrupted stream is history, never current agent activity.
pub(super) fn interrupted(
    tx: &Transaction<'_>,
    attempt: &str,
    reason: &str,
) -> Result<(), PersistError> {
    let has: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM public_native_parts WHERE attempt_id=?1)",
            [attempt],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    if !has {
        return Ok(());
    }
    let mut id = identity(tx, attempt)?.ok_or_else(|| {
        PersistError::IntegrityViolation("interrupted public stream has no attempt".into())
    })?;
    id.current = false;
    let key = "public/interrupted";
    let block = child_id(attempt, key);
    writer::insert_event(
        tx,
        &gap(&id, attempt, key, &block, reason, serde_json::Map::new()),
    )?;
    Ok(())
}

/// At an attempt's end, in that end's transaction: first every retained fact its drain could not store
/// ([`writer::Unwritten`], FLAKE-25, extending CR-054 section 3.6). Original native identities make a previously
/// committed drain write a no-op; retained facts go only once this transaction commits (S2BP-R-304),
/// then one gap on each registered block that nothing complete and no gap came on: the held block's own gap, with its
/// registration's identity (native item id naming the phase and the message, receive offset), history (`current`
/// false). A block published whole (or as its notice) reads complete, with no gap; one never completed never does.
/// Idempotent: the gap is a native part of its own (`<registration>/gap`).
pub(super) fn withheld(
    tx: &Transaction<'_>,
    attempt: &str,
    ctx: &writer::Ctx<'_>,
) -> Result<(), PersistError> {
    for (epoch, part) in ctx.unwritten.map(|u| u.read(attempt)).unwrap_or_default() {
        match native_in(tx, attempt, epoch, &part, ctx) {
            Ok(_) | Err(PersistError::IntegrityViolation(_)) => {}
            Err(other) => return Err(other),
        }
    }
    let registrations: Vec<(String, String, i64, Value)> = {
        let mut statement = tx
            .prepare(
                "SELECT p.native_stream,p.block_id,p.created_seq,e.payload_json FROM public_native_parts p \
                 JOIN events e ON e.seq=p.created_seq WHERE p.attempt_id=?1 AND substr(p.native_item_id,1,9)='withheld/' \
                 AND json_extract(e.payload_json,'$.activity')=?2 AND json_extract(e.payload_json,'$.reason') IS NULL \
                 ORDER BY p.created_seq",
            )
            .map_err(sqlite_error)?;
        let rows = statement
            .query_map(params![attempt, WITHHELD], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sqlite_error)?;
        let mut out = Vec::new();
        for row in rows {
            let (stream, block, seq, payload) = row.map_err(sqlite_error)?;
            let payload: Value = serde_json::from_str(&payload).map_err(|e| {
                PersistError::IntegrityViolation(format!("public registration payload: {e}"))
            })?;
            out.push((stream, block, seq, payload));
        }
        out
    };
    if registrations.is_empty() {
        return Ok(());
    }
    let mut ended: std::collections::HashSet<String> = {
        // S2BP-R-305: load already-ended blocks (gap with `reason` or complete part) once per
        // attempt end instead of scanning `public_native_parts` once per registration; only the
        // blocks with a registration, so no other part's event JSON is read (PK3A-R-103).
        let mut statement = tx
            .prepare(
                "SELECT p.block_id FROM public_native_parts p JOIN events e ON e.seq=p.created_seq \
                 WHERE p.attempt_id=?1 AND p.block_id IN (SELECT r.block_id FROM public_native_parts r \
                 WHERE r.attempt_id=?1 AND substr(r.native_item_id,1,9)='withheld/') \
                 AND (json_extract(e.payload_json,'$.reason') IS NOT NULL \
                 OR json_extract(e.payload_json,'$.complete')=1)",
            )
            .map_err(sqlite_error)?;
        let rows = statement
            .query_map(params![attempt], |r| r.get::<_, String>(0))
            .map_err(sqlite_error)?;
        let mut out = std::collections::HashSet::new();
        for row in rows {
            out.insert(row.map_err(sqlite_error)?);
        }
        out
    };
    let mut id = identity(tx, attempt)?.ok_or_else(|| {
        PersistError::IntegrityViolation("withheld public answer has no attempt".into())
    })?;
    id.current = false;
    for (stream, block, _, registration) in registrations {
        // A gap is the one part with a `reason` (the gap builder's); a complete part reads `complete` true.
        // Recording `block` here also keeps a duplicate registration for the same block from emitting a second gap.
        if !ended.insert(block.clone()) {
            continue;
        }
        let native = registration["native_item_id"].as_str().unwrap_or_default();
        let item = format!("{native}/gap");
        let mut fields = serde_json::Map::new();
        for name in ["native_stream", "received_offset", "stream", "first_offset"] {
            fields.insert(name.into(), registration[name].clone());
        }
        fields.insert("native_item_id".into(), json!(native));
        fields.insert("activity".into(), json!(WITHHELD));
        let key = format!("public/withheld/{stream}/{native}");
        let seq = writer::insert_event(tx, &gap(&id, attempt, &key, &block, WITHHELD, fields))?;
        writer::write_sql(
            tx,
            "INSERT INTO public_native_parts(attempt_id,native_stream,native_item_id,part,block_id,received_offset,created_seq) VALUES(?1,?2,?3,0,?4,?5,?6)",
            params![
                attempt,
                stream,
                item,
                block,
                registration["received_offset"].as_i64().unwrap_or(0),
                seq
            ],
        )?;
    }
    Ok(())
}

/// The process-end gap of an attempt's public stream (M4T09R-301), in the transaction of the attempt's end and with
/// its identity (DC-M4T09c): an ended attempt's gap is history, never current activity.
pub(super) fn ended(
    tx: &Transaction<'_>,
    attempt: &str,
    end: &PublicEndGap,
    ctx: &writer::Ctx<'_>,
) -> Result<Option<writer::NewEvent>, PersistError> {
    let mut id = identity(tx, attempt)?
        .ok_or_else(|| PersistError::IntegrityViolation("public end gap has no attempt".into()))?;
    id.current = false;
    // The terminal transition wrote the retained facts before this gap (withheld). Count only facts whose
    // original native identity is now durable in this transaction, including a drain job that committed first.
    // An evicted entry or a refused epoch stays unrecorded. No new identity, query outside the writer, or wait.
    let mut recorded = 0u64;
    let mut recorded_bytes = 0u64;
    for (epoch, part) in ctx
        .unwritten
        .map(|u| u.read_snapshot(attempt))
        .unwrap_or_default()
    {
        if id.epoch != Some(epoch) {
            continue;
        }
        let Ok(number) = i64::try_from(part.part) else {
            continue;
        };
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM public_native_parts WHERE attempt_id=?1 AND native_stream=?2 AND native_item_id=?3 AND part=?4)",
            params![attempt, part.native_stream, part.native_item_id, number], |r| r.get(0),
        ).map_err(sqlite_error)?;
        if exists {
            recorded += 1;
            recorded_bytes += part.text.len() as u64;
        }
    }
    let unrecorded = end.unrecorded_parts.saturating_sub(recorded);
    let dropped_bytes = end.dropped_bytes.saturating_sub(recorded_bytes);
    // Repair can account for all lost output. A drain failure is still a gap even with zero counts.
    if end.reason == "public_output_lost"
        && unrecorded == 0
        && dropped_bytes == 0
        && end.dropped_parts == 0
        && end.frames_after_close == 0
        && end.facts_evicted == 0
    {
        return Ok(None);
    }
    let mut fields = serde_json::Map::new();
    fields.insert(
        "first_dropped_offset".into(),
        json!(end.first_dropped_offset),
    );
    fields.insert("dropped_parts".into(), json!(end.dropped_parts));
    fields.insert("unrecorded_parts".into(), json!(unrecorded));
    fields.insert("dropped_bytes".into(), json!(dropped_bytes));
    fields.insert("frames_after_close".into(), json!(end.frames_after_close));
    if end.facts_evicted != 0 {
        fields.insert("facts_evicted".into(), json!(end.facts_evicted));
    }
    // DC-C5SSE-END (C5SSE-R-450): a count the end-of-stream reconciliation could not make exact says so in the
    // committed event, and why; an exact count's event is unchanged.
    if unrecorded > 0
        && let Some(why) = &end.unrecorded_upper_bound
    {
        fields.insert("unrecorded_upper_bound".into(), json!(why));
    }
    let block = child_id(attempt, "public/end");
    let event = gap(&id, attempt, "public/gap", &block, &end.reason, fields);
    Ok(Some(event))
}

/// The two starting points for the public-stream fixtures (C5SSE-LEAD-01).
#[cfg(debug_assertions)]
#[derive(Debug)]
pub enum DebugPublicAttempt<'a> {
    Running(&'a std::path::Path),
    PendingDispatch(&'a std::path::Path),
}

#[cfg(debug_assertions)]
impl<'a, P: AsRef<std::path::Path> + ?Sized> From<&'a P> for DebugPublicAttempt<'a> {
    fn from(db: &'a P) -> Self {
        Self::Running(db.as_ref())
    }
}

#[cfg(debug_assertions)]
impl super::Store {
    /// Number of facts retained for the attempt's end, for real-store drain handover tests (R-151).
    pub fn debug_unwritten_public_count(&self, attempt: &str) -> usize {
        self.writer.unwritten_count(attempt)
    }

    /// Leave `a` at PREPARED with a pending dispatch for the scripted host runner.
    pub async fn debug_dispatch_public_attempt(
        &self,
        db: &std::path::Path,
    ) -> Result<(), PersistError> {
        self.debug_seed_public_attempt(DebugPublicAttempt::PendingDispatch(db))
            .await
    }

    /// A path alone seeds a RUNNING attempt for the drain tests. Both fixtures use the
    /// product's attempt jobs and share the one debug connection listed by G6.
    pub async fn debug_seed_public_attempt<'a>(
        &self,
        fixture: impl Into<DebugPublicAttempt<'a>>,
    ) -> Result<(), PersistError> {
        use crate::lifecycle::AttemptState;
        let (db, pending_dispatch) = match fixture.into() {
            DebugPublicAttempt::Running(db) => (db, false),
            DebugPublicAttempt::PendingDispatch(db) => (db, true),
        };
        let dispatch = {
            let conn = Connection::open(db).map_err(sqlite_error)?;
            conn.busy_timeout(std::time::Duration::from_secs(5))
                .map_err(sqlite_error)?;
            conn.execute_batch(
                "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); \
                 INSERT INTO specs VALUES('s','p',printf('%064d',1),1); \
                 INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now'); \
                 INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','LEASED','developer',1);",
            )
            .map_err(sqlite_error)?;
            pending_dispatch.then_some(conn)
        };
        self.create_attempt(super::NewAttempt {
            attempt_id: "a".into(),
            task_id: "t".into(),
            session_id: None,
            role_epoch: 1,
            host_epoch: 1,
            config_revision: 1,
            agent: None,
        })
        .await?;
        if let Some(conn) = dispatch {
            conn.execute(
                "INSERT INTO outbox(message_id,event_seq,run_id,recipient_role,payload_json,state) \
                 SELECT 'dispatch',seq,'r','developer','{}','PENDING' FROM events WHERE event_id='a/PREPARED'",
                [],
            )
            .map_err(sqlite_error)?;
            return Ok(());
        }
        for (from, to, facts) in [
            (
                AttemptState::Prepared,
                AttemptState::Starting,
                super::AttemptFacts {
                    started_at: Some("2026-12-07T00:00:00Z".into()),
                    ..Default::default()
                },
            ),
            (
                AttemptState::Starting,
                AttemptState::Running,
                super::AttemptFacts {
                    pid: Some(4242),
                    ..Default::default()
                },
            ),
        ] {
            self.move_attempt(super::AttemptMove {
                attempt_id: "a".into(),
                from,
                to,
                facts,
            })
            .await?;
        }
        Ok(())
    }
}

/// Native parts of `attempt` visible to a connection that is not the writer (debug builds only).
#[cfg(debug_assertions)]
pub fn debug_count_native_parts(db: &std::path::Path, attempt: &str) -> Result<i64, PersistError> {
    let conn = Connection::open(db).map_err(sqlite_error)?;
    conn.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(sqlite_error)?;
    conn.query_row(
        "SELECT count(*) FROM public_native_parts WHERE attempt_id=?1",
        [attempt],
        |row| row.get(0),
    )
    .map_err(sqlite_error)
}

/// One read connection for sampling how many native parts are visible (debug builds only).
#[cfg(debug_assertions)]
pub struct DebugPartCount {
    conn: Connection,
}

#[cfg(debug_assertions)]
impl DebugPartCount {
    pub fn open(db: &std::path::Path) -> Result<Self, PersistError> {
        let conn = Connection::open(db).map_err(sqlite_error)?;
        conn.busy_timeout(std::time::Duration::from_secs(2))
            .map_err(sqlite_error)?;
        Ok(Self { conn })
    }

    /// Named apart from any method of the read path: the CR-046 call-chain guard resolves an untyped `.count()`
    /// by name (C5SSE-LEAD-01).
    pub fn visible_native_parts(&self, attempt: &str) -> Result<i64, PersistError> {
        self.conn
            .query_row(
                "SELECT count(*) FROM public_native_parts WHERE attempt_id=?1",
                [attempt],
                |row| row.get(0),
            )
            .map_err(sqlite_error)
    }
}

#[cfg(debug_assertions)]
impl std::fmt::Debug for DebugPartCount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DebugPartCount")
    }
}
