//! Same-watermark assembly of `getRun.projection.ui` (CR-028 §2/C3, CR-044 §3.1 CR044-104).

use super::PersistError;
use super::pages::{InputStatePageRef, QueryStats};
use super::query_sql::StmtId;
use super::ui_task::UiTask;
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
    read_in_tx_counted(
        conn,
        run_id,
        project_id,
        watermark,
        team_revision,
        &mut QueryStats::default(),
    )
}

/// `read_in_tx` with the caller's stats, so the CR-046 N/16N proof counts every statement of the
/// real read path, including `ui_task`'s own Watermark and ServingGeneration reads.
pub(super) fn read_in_tx_counted(
    conn: &Connection,
    run_id: &str,
    project_id: &str,
    watermark: i64,
    team_revision: i64,
    stats: &mut QueryStats,
) -> Result<UiProjection, PersistError> {
    if conn.is_autocommit() {
        return Err(PersistError::BadRequest(
            "ui_projection::read_in_tx requires an active read transaction".into(),
        ));
    }
    // CR046-012: the only production caller passes the snapshot's max_seq as H.
    let max: i64 = stats.registered_row(conn, StmtId::Watermark, [], |r| r.get(0))?;
    if watermark != max {
        return Err(PersistError::IntegrityViolation(
            "getRun projection.ui requires H equal to the read snapshot watermark".into(),
        ));
    }
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeSpec);
    let spec = read_spec(conn, run_id, stats)?;
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeIndexStatus);
    let mut serving = super::ui::status_counted(conn, stats)?;
    serving.index_ready &= serving.indexed_through >= watermark;

    // No read: the page reference is built from the run id and H alone.
    let input_states = vec![InputStatePageRef {
        run_id: run_id.to_owned(),
        watermark,
        limit: 100,
        cursor: None,
    }];

    // No read here: `team::view` read it in `run_projection` after `BeforeTeamRevision`.
    let team_revision = Some(team_revision);

    // CR-046 D6: rebuilding means unknown, not absence. The fact tables are not read, the
    // baseline object stays with null commit and source, the other three keys are null.
    if !serving.index_ready {
        return Ok(UiProjection {
            spec,
            baseline: UiBaseline {
                commit: None,
                source: None,
            },
            run_baseline: None,
            task: None,
            last_activity: None,
            input_states,
            team_revision,
            index_status: UiServingIndexStatus::Rebuilding {
                generation: None,
                indexed_through: None,
            },
        });
    }
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeBaseline);
    let baseline = read_project_baseline(conn, project_id, serving.generation, watermark, stats)?;
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeRunBaseline);
    let run_baseline = read_run_baseline(conn, run_id, serving.generation, watermark, stats)?;
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeLastActivity);
    let last_activity = read_last_activity(conn, run_id, serving.generation, watermark, stats)?;
    #[cfg(debug_assertions)]
    debug_pause_ui_projection(run_id, DebugUiProjectionReadPoint::BeforeTask);
    let task = super::ui_task::ui_task_in_counted(conn, run_id, watermark, stats)?;
    Ok(UiProjection {
        spec,
        baseline,
        run_baseline,
        task,
        last_activity,
        input_states,
        team_revision,
        index_status: UiServingIndexStatus::Ready {
            generation: serving.generation,
            indexed_through: serving.indexed_through,
        },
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
    generation: i64,
    watermark: i64,
    stats: &mut QueryStats,
) -> Result<UiBaseline, PersistError> {
    type BaselineFactRow = (Option<String>, Option<String>, Option<String>, Option<i64>);
    let found: Option<BaselineFactRow> = stats.registered_row_optional(
        conn,
        StmtId::UiProjectBaselineAtH,
        params![generation, project_id, watermark],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    Ok(match found {
        Some((Some(run_id), Some(candidate_id), Some(commit), Some(seq))) => UiBaseline {
            commit: Some(commit),
            source: Some(format!("run:{run_id}/candidate:{candidate_id}/seq:{seq}")),
        },
        _ => UiBaseline {
            commit: None,
            source: None,
        },
    })
}

fn read_run_baseline(
    conn: &Connection,
    run_id: &str,
    generation: i64,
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

    let unsettled: Option<i64> = stats.registered_row_optional(
        conn,
        StmtId::UiRunBaselineUnsettledAtH,
        params![generation, run_id, watermark],
        |r| r.get(0),
    )?;
    let any_unsettled = unsettled.unwrap_or(0) > 0;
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
    generation: i64,
    watermark: i64,
    stats: &mut QueryStats,
) -> Result<Option<Value>, PersistError> {
    let latest: Option<(i64, String, String, String)> = stats.registered_row_optional(
        conn,
        StmtId::UiRunLastActivityAtH,
        params![generation, run_id, watermark],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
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
    ///
    /// DC-CR046e adds the two hugging points around the whole read, which no caller code can
    /// step between: `BeforeBegin` (B-pre) in `commands::run_projection` immediately before its
    /// `BEGIN`, and `AfterH` (B-post) inside the H read itself (`commands::max_seq` on the getRun
    /// connection), immediately after the H statement returned its row.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DebugUiProjectionReadPoint {
        BeforeBegin,
        AfterH,
        AfterWatermark,
        BeforeTeamRevision,
        BeforeSpec,
        BeforeIndexStatus,
        BeforeBaseline,
        BeforeRunBaseline,
        BeforeLastActivity,
        BeforeTask,
    }

    impl DebugUiProjectionReadPoint {
        /// The two hugging points (DC-CR046e).
        pub const HUGGING: [Self; 2] = [Self::BeforeBegin, Self::AfterH];
        /// The eight named-read points.
        pub const ALL: [Self; 8] = [
            Self::AfterWatermark,
            Self::BeforeTeamRevision,
            Self::BeforeSpec,
            Self::BeforeIndexStatus,
            Self::BeforeBaseline,
            Self::BeforeRunBaseline,
            Self::BeforeLastActivity,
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

    /// Register one hook for every point of the getRuns of `run_id`, the hugging pair included.
    pub fn install_each(
        run_id: impl Into<String>,
        hook: impl Fn(DebugUiProjectionReadPoint) + Send + Sync + 'static,
    ) -> DebugUiProjectionReadBarrierGuard {
        let run_id = run_id.into();
        hooks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.clone(), Arc::new(hook));
        DebugUiProjectionReadBarrierGuard { run_id }
    }

    /// The getRun connections (by address) whose next H read is B-post, with their Run.
    fn armed() -> &'static Mutex<HashMap<usize, String>> {
        static ARMED: OnceLock<Mutex<HashMap<usize, String>>> = OnceLock::new();
        ARMED.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Disarms B-post on its connection when the getRun ends, whether or not H was read.
    #[derive(Debug)]
    pub(in crate::persistence) struct DebugAfterHArmed(Option<usize>);

    impl Drop for DebugAfterHArmed {
        fn drop(&mut self) {
            if let Some(connection) = self.0 {
                armed()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&connection);
            }
        }
    }

    /// B-pre for a hooked Run: pause at `BeforeBegin`, then arm B-post for the next H read on
    /// the getRun connection at `connection`.
    pub(super) fn before_begin(run_id: &str, connection: usize) -> DebugAfterHArmed {
        let hooked = hooks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(run_id);
        if !hooked {
            return DebugAfterHArmed(None);
        }
        pause(run_id, DebugUiProjectionReadPoint::BeforeBegin);
        armed()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(connection, run_id.to_owned());
        DebugAfterHArmed(Some(connection))
    }

    /// B-post: the first H read on an armed getRun connection pauses at `AfterH`, once.
    pub(super) fn after_h(connection: usize) {
        let run_id = armed()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&connection);
        if let Some(run_id) = run_id {
            pause(&run_id, DebugUiProjectionReadPoint::AfterH);
        }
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
    install_each as debug_install_ui_projection_read_barrier_each,
};

#[cfg(debug_assertions)]
pub(super) fn debug_pause_ui_projection(run_id: &str, point: DebugUiProjectionReadPoint) {
    debug_barrier::pause(run_id, point);
}

#[cfg(debug_assertions)]
use debug_barrier::DebugAfterHArmed;

/// DC-CR046e B-pre (see [`DebugUiProjectionReadPoint`]); the returned value disarms B-post.
#[cfg(debug_assertions)]
pub(super) fn debug_before_begin(run_id: &str, connection: usize) -> DebugAfterHArmed {
    debug_barrier::before_begin(run_id, connection)
}

/// DC-CR046e B-post (see [`DebugUiProjectionReadPoint`]).
#[cfg(debug_assertions)]
pub(super) fn debug_after_h(connection: usize) {
    debug_barrier::after_h(connection);
}
