//! Bounded historical projection. The live writer deliberately does not use these budgets.
use super::super::{
    query_sql::{StmtId, stmt},
    sqlite_error, ui_payload,
};
use super::{PersistError, UiIndexStatus, reducer, stream::Parser};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
const BYTE_LIMIT: usize = 1 << 20;
const ROW_LIMIT: u64 = 500;
const RESERVE: u64 = 32;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Array {
    field: String,
    parser: Parser,
    error: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    version: u8,
    phase: String,
    seq: i64,
    run: Option<String>,
    kind: String,
    size: u64,
    validating: bool,
    parser: Parser,
    header: Value,
    arrays: Vec<Array>,
    fixed: bool,
    birth: Option<(String, i64, String)>,
    last_member: Option<(String, u64, String)>,
    last_run: String,
    diagnostic: Option<String>,
}
/// The checkpoint format's version: 2 since `Shape::HandoffTuple` joined the persisted parser state (M4T03S5-956).
/// `check` accepts only the current value, so a checkpoint written by another build is refused, never resumed.
const CURSOR_VERSION: u8 = 2;
impl Cursor {
    fn encode(&self) -> Result<String, PersistError> {
        serde_json::to_string(self).map_err(|e| PersistError::Storage(e.to_string()))
    }
    fn check(
        &self,
        seq: i64,
        run: &Option<String>,
        kind: &str,
        size: u64,
    ) -> Result<(), PersistError> {
        if self.version != CURSOR_VERSION
            || self.seq != seq
            || &self.run != run
            || self.kind != kind
            || self.size != size
            || !self.parser.valid_checkpoint(kind, size)
            || (self.validating
                && (self.phase != "tasks"
                    || self.fixed
                    || self.birth.is_some()
                    || !self.last_run.is_empty()))
            || (matches!(self.phase.as_str(), "winners" | "finish")
                && self.diagnostic.is_none()
                && (!self.fixed || self.birth.is_some() || !self.arrays.is_empty()))
            || self.birth.as_ref().is_some_and(|(r, birth, id)| {
                Some(r) != run.as_ref()
                    || *birth < 0
                    || *birth >= seq
                    || (*birth > 0 && id.is_empty())
                    || !self.fixed
                    || self.phase != "tasks"
            })
            || !matches!(
                self.phase.as_str(),
                "tasks" | "publications" | "winners" | "finish"
            )
            || self.arrays.iter().enumerate().any(|(i, a)| {
                !a.parser.valid_checkpoint(kind, size)
                    || !a.parser.in_array(&a.field)
                    || !matches!(
                        (kind, a.field.as_str()),
                        (
                            "plan.imported"
                                | "verification.round_opened"
                                | "verification.round_closed",
                            "tasks"
                        ) | ("schedule.round", "promoted")
                            | ("verification.round_closed", "published")
                    )
                    || self.arrays[..i]
                        .iter()
                        .any(|earlier| earlier.field == a.field)
            })
            || self
                .last_member
                .as_ref()
                .is_some_and(|(_, end, _)| *end > size)
        {
            return Err(PersistError::IntegrityViolation(
                "invalid UI source sub-checkpoint".into(),
            ));
        }
        Ok(())
    }
}
#[derive(Default, Clone, Debug)]
pub(super) struct Stats {
    pub rows: u64,
    pub input: usize,
    pub carried: usize,
}
struct Budget {
    start: u64,
    stats: Stats,
}
impl Budget {
    fn rows_left(&self, c: &Connection) -> bool {
        c.total_changes() - self.start + RESERVE < ROW_LIMIT
    }
    fn room(&mut self, cursor: &Cursor) -> Result<usize, PersistError> {
        let carry = cursor.encode()?.len();
        self.stats.carried = self.stats.carried.max(carry);
        if carry >= BYTE_LIMIT {
            return Err(PersistError::IntegrityViolation("CR044 indivisible identity exceeds the approved carried-byte budget; requires determining-field/spec decision".into()));
        }
        // A chunk may add at most its bytes (escaped in the canonical cursor) to retained identity text.
        Ok((BYTE_LIMIT.saturating_sub(self.stats.input + self.stats.carried) / 8).min(4096))
    }
}
pub(super) struct Batch {
    pub through: i64,
    pub pending_seq: Option<i64>,
    pub pending_key: Option<String>,
    pub stats: Stats,
}

pub(super) fn run(
    conn: &Connection,
    state: &UiIndexStatus,
    max: i64,
) -> Result<Batch, PersistError> {
    let mut budget = Budget {
        start: conn.total_changes(),
        stats: Stats::default(),
    };
    let mut through = state.indexed_through;
    let mut birth_group_in_batch = None;
    let mut cursor: Option<Cursor> = state
        .pending_key
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|e| PersistError::IntegrityViolation(format!("UI checkpoint JSON: {e}")))?;
    if cursor.as_ref().map(|c| c.seq) != state.pending_seq {
        return Err(PersistError::IntegrityViolation(
            "UI checkpoint source/key mismatch".into(),
        ));
    }
    loop {
        if !budget.rows_left(conn) {
            break;
        }
        let source: Option<(i64, Option<String>, String)> = if let Some(c) = &cursor {
            stmt(conn, StmtId::BackfillSourceAt)?
                .query_row([c.seq], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()
                .map_err(sqlite_error)?
        } else {
            stmt(conn, StmtId::BackfillSourceNext)?
                .query_row(params![through, max], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()
                .map_err(sqlite_error)?
        };
        let Some((seq, run, kind)) = source else {
            if cursor.is_some() {
                return Err(PersistError::IntegrityViolation(
                    "UI pending source disappeared".into(),
                ));
            }
            break;
        };
        budget.stats.input += 8 + kind.len() + run.as_ref().map_or(0, String::len);
        let mut source = ui_payload::event_payload(conn, seq)?;
        let size = source.seek(SeekFrom::End(0)).map_err(io)?;
        if let Some(c) = &cursor {
            c.check(seq, &run, &kind, size)?
        } else {
            cursor = Some(Cursor {
                version: CURSOR_VERSION,
                phase: "tasks".into(),
                seq,
                run,
                kind: kind.clone(),
                size,
                validating: true,
                parser: Parser::new(&kind),
                header: Value::Null,
                arrays: Vec::new(),
                fixed: false,
                birth: None,
                last_member: None,
                last_run: String::new(),
                diagnostic: None,
            });
        }
        let c = cursor
            .as_mut()
            .ok_or_else(|| PersistError::IntegrityViolation("missing cursor".into()))?;
        if c.validating {
            let room = budget.room(c)?;
            if room < 128 {
                break;
            }
            source.seek(SeekFrom::Start(c.parser.pos)).map_err(io)?;
            let mut bytes = vec![0; room];
            let read = source.read(&mut bytes).map_err(io)?;
            budget.stats.input += read;
            let start = c.parser.pos;
            if read == 0 {
                if let Err(error) = c.parser.finish() {
                    c.diagnostic.get_or_insert(error);
                }
                c.header = c.parser.header.clone();
                c.arrays.retain(|a| c.header[&a.field].is_array());
                if c.diagnostic.is_none() {
                    c.diagnostic = c.arrays.iter().find_map(|a| a.error.clone());
                }
                if c.diagnostic.is_none()
                    && let Err(error) = super::classification(
                        conn,
                        state.generation,
                        c.seq,
                        &c.kind,
                        &c.header,
                        c.run.as_deref(),
                    )?
                {
                    c.diagnostic = Some(error);
                }
                c.validating = false;
                if c.diagnostic.is_some() {
                    c.arrays.clear();
                    c.phase = "finish".into();
                }
                continue;
            }
            while c.parser.pos - start < read as u64 {
                let byte = bytes[(c.parser.pos - start) as usize];
                match c.parser.feed(byte) {
                    Ok(member) => {
                        if byte == b'['
                            && let Some(field) = c.parser.array_start()
                        {
                            let field = field.to_owned();
                            c.arrays.retain(|a| a.field != field);
                            c.arrays.push(Array {
                                field,
                                parser: c.parser.clone(),
                                error: None,
                            });
                        }
                        if let Some(member) = member {
                            let classified =
                                reducer::array_member(&c.kind, &member.field, &member.value);
                            let error = match classified {
                                Ok(changes) => {
                                    reducer::resolve(conn, state.generation, changes)?.err()
                                }
                                Err(e) => Some(e),
                            };
                            if let Some(array) =
                                c.arrays.iter_mut().find(|a| a.field == member.field)
                                && array.error.is_none()
                            {
                                array.error = error;
                            }
                        }
                    }
                    Err(error) => {
                        c.diagnostic = Some(error);
                        c.validating = false;
                        c.phase = "finish".into();
                        c.arrays.clear();
                        break;
                    }
                }
            }
            continue;
        }
        if matches!(c.phase.as_str(), "tasks" | "publications") {
            if !c.arrays.is_empty() {
                c.phase = if c.arrays[0].field == "published" {
                    "publications"
                } else {
                    "tasks"
                }
                .into();
                let room = budget.room(c)?;
                if room < 128 {
                    break;
                }
                let array = &mut c.arrays[0];
                source.seek(SeekFrom::Start(array.parser.pos)).map_err(io)?;
                let mut bytes = vec![0; room];
                let read = source.read(&mut bytes).map_err(io)?;
                budget.stats.input += read;
                if read == 0 {
                    return Err(PersistError::IntegrityViolation(
                        "validated UI array truncated".into(),
                    ));
                }
                let start = array.parser.pos;
                while array.parser.pos - start < read as u64 && budget.rows_left(conn) {
                    let byte = bytes[(array.parser.pos - start) as usize];
                    let member = array.parser.feed(byte).map_err(|e| {
                        PersistError::IntegrityViolation(format!("validated UI array changed: {e}"))
                    })?;
                    if let Some(member) = member {
                        let changes = reducer::array_member(&c.kind, &member.field, &member.value)
                            .map_err(PersistError::IntegrityViolation)?;
                        let changes = reducer::resolve(conn, state.generation, changes)?
                            .map_err(PersistError::IntegrityViolation)?;
                        for change in &changes {
                            reducer::apply_one(conn, state.generation, c.seq, change)?;
                        }
                        let identity = member
                            .value
                            .as_str()
                            .or_else(|| member.value["task_id"].as_str())
                            .unwrap_or_default()
                            .to_owned();
                        c.last_member = Some((member.field, member.end, identity));
                    }
                    if !array.parser.in_array(&array.field) {
                        break;
                    }
                }
                if !array.parser.in_array(&array.field) {
                    c.arrays.remove(0);
                }
                continue;
            }
            if !c.fixed {
                let changes = super::classification(
                    conn,
                    state.generation,
                    c.seq,
                    &c.kind,
                    &c.header,
                    c.run.as_deref(),
                )?
                .map_err(PersistError::IntegrityViolation)?;
                for change in &changes {
                    if let reducer::Change::CancelRun(run) = change {
                        c.birth = Some((run.clone(), 0, String::new()));
                    } else {
                        reducer::apply_one(conn, state.generation, c.seq, change)?;
                    }
                }
                c.fixed = true;
                continue;
            }
            if let Some((run, seq, id)) = &c.birth {
                let page = reducer::birth_page(
                    conn,
                    state.generation,
                    run,
                    c.seq - 1,
                    &(*seq, id.clone()),
                    1,
                )?;
                if let Some((birth, id)) = page.into_iter().next() {
                    // Yield at an immutable birth-group boundary as well as the resource budget.
                    // The saved key remains the last applied member; the next batch takes the Page seek.
                    if birth_group_in_batch
                        .is_some_and(|(source, previous)| source == c.seq && previous != birth)
                    {
                        break;
                    }
                    birth_group_in_batch = Some((c.seq, birth));
                    if budget.room(c)? < id.len() + 128 {
                        break;
                    }
                    budget.stats.input += id.len() + 8;
                    reducer::apply_one(
                        conn,
                        state.generation,
                        c.seq,
                        &reducer::Change::Task {
                            id: id.clone(),
                            state: "CANCELLED".into(),
                            birth: false,
                            guard: reducer::Guard::Cancel,
                        },
                    )?;
                    c.birth = Some((run.clone(), birth, id));
                } else {
                    c.birth = None;
                    c.phase = "winners".into();
                }
                continue;
            }
            c.phase = "winners".into();
            continue;
        }
        if c.phase == "winners" {
            let run: Option<String> = stmt(conn, StmtId::PendingRunPage)?
                .query_row(params![state.generation, c.seq, c.last_run, 1], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(sqlite_error)?;
            if let Some(run) = run {
                if budget.room(c)? < run.len() + 128 {
                    break;
                }
                budget.stats.input += run.len();
                reducer::winner(conn, state.generation, c.seq, &run)?;
                c.last_run = run;
            } else {
                c.phase = "finish".into();
            }
            continue;
        }
        drop(source);
        super::index_base(
            conn,
            state.generation,
            c.seq,
            c.run.as_deref(),
            &c.kind,
            &c.header,
            c.diagnostic.is_none(),
        )?;
        if let Some(reason) = &c.diagnostic {
            super::diagnose(
                conn,
                state.generation,
                c.seq,
                &format!("{}: {reason}", c.kind),
            )?;
        }
        through = c.seq;
        cursor = None;
        if budget.stats.input > BYTE_LIMIT - 4096 {
            break;
        }
    }
    budget.stats.rows = conn.total_changes() - budget.start;
    let pending_seq = cursor.as_ref().map(|c| c.seq);
    let pending_key = cursor.as_ref().map(Cursor::encode).transpose()?;
    if let Some(key) = &pending_key {
        budget.stats.carried = budget.stats.carried.max(key.len());
    }
    if budget.stats.input + budget.stats.carried > BYTE_LIMIT || budget.stats.rows + 1 > ROW_LIMIT {
        return Err(PersistError::IntegrityViolation(
            "UI backfill exceeded its derived/input budget".into(),
        ));
    }
    Ok(Batch {
        through,
        pending_seq,
        pending_key,
        stats: budget.stats,
    })
}
fn io(e: std::io::Error) -> PersistError {
    PersistError::Storage(format!("UI source blob: {e}"))
}

#[cfg(test)]
thread_local! {static LAST:std::cell::RefCell<Stats>=std::cell::RefCell::new(Stats::default());}
#[cfg(test)]
pub(super) fn record_stats(stats: Stats) {
    LAST.with(|last| *last.borrow_mut() = stats);
}
#[cfg(test)]
pub(super) fn stats() -> Stats {
    LAST.with(|last| last.borrow().clone())
}
