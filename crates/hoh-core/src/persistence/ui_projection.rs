//! Same-watermark assembly of `getRun.projection.ui` (CR-028 §2/C3, CR-044 §3.1 CR044-104).

use super::pages::{InputStatePageRef, QueryStats};
use super::query_sql::{StmtId, stmt};
use super::ui_task::UiTask;
use super::{PersistError, sqlite_error};
use crate::ids::child_id;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// OpenAPI `UiSpecIdentity`: the run's bound spec at H, or `None` when none is bound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSpecIdentity {
    pub id: Option<String>,
    pub revision: Option<i64>,
    pub sha256: Option<String>,
}

/// OpenAPI `UiBaseline`: project baseline from the latest ACCEPTED candidate of a COMPLETED run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiBaseline {
    pub commit: Option<String>,
    pub source: Option<String>,
}

/// OpenAPI `UiProjection.index_status` (CR-044 CR044-104): serviceability at getRun's watermark H.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state")]
pub enum UiServingIndexStatus {
    #[serde(rename = "ready")]
    Ready {
        generation: i64,
        indexed_through: i64,
    },
    #[serde(rename = "rebuilding")]
    Rebuilding {
        generation: Option<i64>,
        indexed_through: Option<i64>,
    },
}

/// OpenAPI `UiProjection`: all seven required keys plus CR-044 `index_status`, assembled in the
/// caller's read transaction at a single watermark H.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiProjection {
    pub spec: Option<UiSpecIdentity>,
    pub baseline: UiBaseline,
    pub run_baseline: Option<Value>,
    pub task: Option<UiTask>,
    pub last_activity: Option<Value>,
    pub input_states: Vec<InputStatePageRef>,
    pub team_revision: Option<i64>,
    pub index_status: UiServingIndexStatus,
}

/// Assemble `projection.ui` inside the caller's active read transaction at `watermark`.
pub(super) fn read_in_tx(
    conn: &Connection,
    run_id: &str,
    project_id: &str,
    watermark: i64,
    team_revision: i64,
) -> Result<UiProjection, PersistError> {
    if conn.is_autocommit() {
        return Err(PersistError::BadRequest(
            "ui_projection::read_in_tx requires an active read transaction".into(),
        ));
    }
    let mut stats = QueryStats::default();
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeSpec);
    let spec = read_spec(conn, run_id, &mut stats)?;
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeBaseline);
    let baseline = read_project_baseline(conn, project_id, watermark, &mut stats)?;
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeRunBaseline);
    let run_baseline = read_run_baseline(conn, run_id, watermark, &mut stats)?;
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeLastActivity);
    let last_activity = read_last_activity(conn, run_id, watermark, &mut stats)?;

    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeIndexStatus);
    let serving = super::ui::serving_at(conn, watermark)?;
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeTask);
    let (task, index_status) = if serving.index_ready {
        let task = super::ui_task::ui_task_in(conn, run_id, watermark)?;
        (
            task,
            UiServingIndexStatus::Ready {
                generation: serving.generation,
                indexed_through: serving.indexed_through,
            },
        )
    } else {
        (
            None,
            UiServingIndexStatus::Rebuilding {
                generation: None,
                indexed_through: None,
            },
        )
    };

    // No read: the page reference is built from the run id and H alone.
    let input_states = vec![InputStatePageRef {
        run_id: run_id.to_owned(),
        watermark,
        limit: 100,
        cursor: None,
    }];

    // No read here: `team::view` read it in `run_projection` after `BeforeTeamRevision`.
    let team_revision = Some(team_revision);

    Ok(UiProjection {
        spec,
        baseline,
        run_baseline,
        task,
        last_activity,
        input_states,
        team_revision,
        index_status,
    })
}

fn read_spec(
    conn: &Connection,
    run_id: &str,
    stats: &mut QueryStats,
) -> Result<Option<UiSpecIdentity>, PersistError> {
    stats.registered_row_optional(conn, StmtId::UiRunSpec, params![run_id], |r| {
        Ok(UiSpecIdentity {
            id: Some(r.get::<_, String>(0)?),
            revision: Some(r.get::<_, i64>(1)?),
            sha256: Some(r.get::<_, String>(2)?),
        })
    })
}

fn read_project_baseline(
    conn: &Connection,
    project_id: &str,
    watermark: i64,
    stats: &mut QueryStats,
) -> Result<UiBaseline, PersistError> {
    let completed_runs: Vec<String> = {
        let mut statement = stmt(conn, StmtId::UiCompletedRuns)?;
        let rows = statement
            .query_map(params![project_id], |r| r.get::<_, String>(0))
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        stats.record_stmt(&statement);
        rows
    };

    let mut best: Option<(i64, String, String, String)> = None;
    for completed_run in completed_runs {
        let found: Option<(String, String, i64)> = stats.registered_row_optional(
            conn,
            StmtId::UiRunAcceptedCandidate,
            params![&completed_run, watermark],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if let Some((candidate_id, git_commit, seq)) = found
            && best
                .as_ref()
                .is_none_or(|(best_seq, _, _, _)| seq > *best_seq)
        {
            best = Some((seq, completed_run, candidate_id, git_commit));
        }
    }

    Ok(match best {
        Some((seq, run_id, candidate_id, commit)) => UiBaseline {
            commit: Some(commit),
            source: Some(format!("run:{run_id}/candidate:{candidate_id}/seq:{seq}")),
        },
        None => UiBaseline {
            commit: None,
            source: None,
        },
    })
}

fn read_run_baseline(
    conn: &Connection,
    run_id: &str,
    watermark: i64,
    stats: &mut QueryStats,
) -> Result<Option<Value>, PersistError> {
    let raw: Option<String> = stats.registered_row_optional(
        conn,
        StmtId::UiEventPayloadAtH,
        params![child_id(run_id, "baseline"), watermark],
        |r| r.get(0),
    )?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
        PersistError::IntegrityViolation(format!("run {run_id} baseline json: {e}"))
    })?;
    let mut map = match parsed {
        Value::Object(map) => map,
        _ => {
            return Err(PersistError::IntegrityViolation(format!(
                "run {run_id} baseline is not an object"
            )));
        }
    };

    let tested_raw: Option<String> = stats.registered_row_optional(
        conn,
        StmtId::UiEventPayloadAtH,
        params![child_id(run_id, "baseline/commands"), watermark],
        |r| r.get(0),
    )?;
    let tested: Option<Value> = tested_raw.and_then(|s| serde_json::from_str::<Value>(&s).ok());

    let started_processes: Vec<String> = {
        let mut statement = stmt(conn, StmtId::UiBaselineProcessesAtH)?;
        let rows = statement
            .query_map(params![run_id, watermark], |r| r.get::<_, String>(0))
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        stats.record_stmt(&statement);
        rows
    };
    let mut any_unsettled = false;
    for process_id in started_processes {
        let ended: Option<String> = stats.registered_row_optional(
            conn,
            StmtId::UiEventPayloadAtH,
            params![child_id(&process_id, "ended"), watermark],
            |r| r.get(0),
        )?;
        if ended.is_none() {
            any_unsettled = true;
            break;
        }
    }
    let complete =
        if any_unsettled {
            false
        } else if let Some(t) = &tested {
            t["commands"].as_array().into_iter().flatten().all(|c| {
                c["incomplete"] != Value::Bool(true) && c["timed_out"] != Value::Bool(true)
            })
        } else {
            let asked: Option<String> = stats.registered_row_optional(
                conn,
                StmtId::UiEventPayloadAtH,
                params![child_id(run_id, "baseline_tests/question"), watermark],
                |r| r.get(0),
            )?;
            asked.is_none()
        };

    map.insert("baseline_complete".to_owned(), Value::Bool(complete));
    map.insert("baseline_tests".to_owned(), tested.unwrap_or(Value::Null));
    Ok(Some(Value::Object(map)))
}

fn read_last_activity(
    conn: &Connection,
    run_id: &str,
    watermark: i64,
    stats: &mut QueryStats,
) -> Result<Option<Value>, PersistError> {
    let mut latest: Option<(i64, String, String, String)> = None;
    for kind in ["public.activity", "public.usage"] {
        let row: Option<(i64, String, String, String)> = stats.registered_row_optional(
            conn,
            StmtId::UiLastPublicActivityAtH,
            params![run_id, kind, watermark],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        if let Some(candidate) = row
            && latest
                .as_ref()
                .is_none_or(|(best_seq, _, _, _)| candidate.0 > *best_seq)
        {
            latest = Some(candidate);
        }
    }
    let Some((seq, kind, raw, created_at)) = latest else {
        return Ok(None);
    };
    let payload: Value = serde_json::from_str(&raw).map_err(|e| {
        PersistError::IntegrityViolation(format!("run {run_id} {kind} at seq {seq}: {e}"))
    })?;
    let activity = payload
        .get("activity")
        .cloned()
        .filter(|v| !v.is_null())
        .unwrap_or_else(|| {
            if kind == "public.usage" {
                Value::String("usage".to_owned())
            } else {
                Value::Null
            }
        });
    let mut out = json!({
        "seq": seq,
        "kind": kind,
        "activity": activity,
        "role": payload.get("role").cloned().unwrap_or(Value::Null),
        "role_epoch": payload.get("role_epoch").cloned().unwrap_or(Value::Null),
        "attempt_id": payload.get("attempt_id").cloned().unwrap_or(Value::Null),
        "session_id": payload.get("session_id").cloned().unwrap_or(Value::Null),
        "observed_at": created_at,
    });
    if let Some(obj) = out.as_object_mut() {
        for opt_key in ["usage", "model", "block_id"] {
            if let Some(val) = payload.get(opt_key)
                && !val.is_null()
            {
                obj.insert(opt_key.to_owned(), val.clone());
            }
        }
    }
    Ok(Some(out))
}

#[cfg(debug_assertions)]
mod debug_barrier {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};

    /// Every getRun snapshot seam, in execution order. Each named point precedes a real read:
    /// `AfterWatermark` the run row read right after H is fixed, `BeforeTeamRevision` the
    /// `team::view` read in `run_projection`, the others the key read inside `read_in_tx`.
    /// `input_states` reads nothing (it is built from the run id and H), so it has no point.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DebugUiProjectionReadPoint {
        AfterWatermark,
        BeforeTeamRevision,
        BeforeSpec,
        BeforeBaseline,
        BeforeRunBaseline,
        BeforeLastActivity,
        BeforeIndexStatus,
        BeforeTask,
    }

    impl DebugUiProjectionReadPoint {
        pub const ALL: [Self; 8] = [
            Self::AfterWatermark,
            Self::BeforeTeamRevision,
            Self::BeforeSpec,
            Self::BeforeBaseline,
            Self::BeforeRunBaseline,
            Self::BeforeLastActivity,
            Self::BeforeIndexStatus,
            Self::BeforeTask,
        ];
    }

    type Hook = Arc<dyn Fn(DebugUiProjectionReadPoint) + Send + Sync>;

    fn hooks() -> &'static Mutex<HashMap<String, Hook>> {
        static HOOKS: OnceLock<Mutex<HashMap<String, Hook>>> = OnceLock::new();
        HOOKS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Removes the debug-only `ui_projection::read_in_tx` inter-key barrier on drop.
    #[derive(Debug)]
    pub struct DebugUiProjectionReadBarrierGuard {
        run_id: String,
    }

    impl Drop for DebugUiProjectionReadBarrierGuard {
        fn drop(&mut self) {
            hooks()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.run_id);
        }
    }

    /// Register a debug-only barrier invoked inside `ui_projection::read_in_tx` between `spec`
    /// and the remaining key reads (`baseline`, `run_baseline`, `input_states`, etc.).
    pub fn install(
        run_id: impl Into<String>,
        hook: impl Fn() + Send + Sync + 'static,
    ) -> DebugUiProjectionReadBarrierGuard {
        install_at(run_id, DebugUiProjectionReadPoint::BeforeBaseline, hook)
    }

    /// Register one named seam. Only debug builds contain the hook or its callers.
    pub fn install_at(
        run_id: impl Into<String>,
        point: DebugUiProjectionReadPoint,
        hook: impl Fn() + Send + Sync + 'static,
    ) -> DebugUiProjectionReadBarrierGuard {
        let run_id = run_id.into();
        hooks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                run_id.clone(),
                Arc::new(move |at| {
                    if at == point {
                        hook();
                    }
                }),
            );
        DebugUiProjectionReadBarrierGuard { run_id }
    }

    pub(super) fn pause(run_id: &str, point: DebugUiProjectionReadPoint) {
        let hook = hooks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .cloned();
        if let Some(hook) = hook {
            hook(point);
        }
    }
}

#[cfg(debug_assertions)]
pub use debug_barrier::{
    DebugUiProjectionReadBarrierGuard, DebugUiProjectionReadPoint,
    install as debug_install_ui_projection_read_barrier,
    install_at as debug_install_ui_projection_read_barrier_at,
};

#[cfg(debug_assertions)]
pub(super) fn debug_pause_ui_projection(run_id: &str, point: DebugUiProjectionReadPoint) {
    debug_barrier::pause(run_id, point);
}
