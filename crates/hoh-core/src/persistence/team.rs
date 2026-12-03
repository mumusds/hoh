//! Team revisions and a new run's bindings (REQ-018, docs/adr/ADR-022.md decisions 3 and 7).
//!
//! Team revisions are the project's: revision 0 is the built-in defaults, written by the first team transaction that
//! needs it; an accepted change is APPLIED at once and is the project's current team. A run binds every role of the
//! current revision when it starts, at role epoch 1; the checkpoint carries later revisions into it.

use super::{PersistError, sqlite_error};
use crate::config::{Budget, Config, Role};
use crate::protocol::{SchedulerSettings, SchedulerWeights};
use crate::schedule::Params;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A team revision's configuration, as `team_revisions.config_json` holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamConfig {
    /// By role name.
    pub team: BTreeMap<String, Role>,
    /// The scheduler settings runs started under this revision snapshot (CR-007 S3); a member left out is its default.
    pub scheduler: SchedulerSettings,
    /// Where it came from: `{"kind": "builtin"}`, a command, or the configuration file and its sha256.
    pub source: serde_json::Value,
}

impl TeamConfig {
    /// Revision 0: the built-in defaults.
    pub fn builtin() -> TeamConfig {
        TeamConfig {
            team: Config::default().team,
            scheduler: SchedulerSettings::default(),
            source: serde_json::json!({"kind": "builtin"}),
        }
    }
}

/// The project's current team revision and its configuration; revision 0 is written first when there is none.
pub(super) fn current(
    tx: &Connection,
    project_id: &str,
) -> Result<(i64, TeamConfig), PersistError> {
    let row: Option<(i64, String)> = tx
        .query_row(
            "SELECT revision, config_json FROM team_revisions WHERE project_id = ?1 AND state = 'APPLIED' \
             ORDER BY revision DESC LIMIT 1",
            params![project_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    if let Some((revision, json)) = row {
        let config = serde_json::from_str(&json).map_err(|e| {
            PersistError::IntegrityViolation(format!(
                "team revision {revision} of {project_id}: {e}"
            ))
        })?;
        return Ok((revision, config));
    }
    let config = TeamConfig::builtin();
    let json = serde_json::to_string(&config)
        .map_err(|e| PersistError::IntegrityViolation(format!("the built-in team: {e}")))?;
    let now = crate::time::now_rfc3339();
    tx.execute(
        "INSERT INTO team_revisions(project_id, revision, config_json, state, created_at, applied_at) \
         VALUES (?1, 0, ?2, 'APPLIED', ?3, ?3)",
        params![project_id, json, now],
    )
    .map_err(sqlite_error)?;
    Ok((0, config))
}

/// The project's current team revision, read only (0 before any team transaction).
pub(super) fn revision(conn: &Connection, project_id: &str) -> Result<i64, PersistError> {
    conn.query_row(
        "SELECT coalesce(max(revision), 0) FROM team_revisions WHERE project_id = ?1 AND state = 'APPLIED'",
        params![project_id],
        |r| r.get(0),
    )
    .map_err(sqlite_error)
}

/// What StartRun freezes of the configuration into a new run (its snapshot, budget and deadline).
pub(super) struct Frozen<'a> {
    pub project: &'a crate::config::Project,
    pub mode_cycle: &'a [String],
    pub budget: &'a Budget,
    pub policy: &'a str,
    pub max_discussion_rounds: u32,
    pub assumptions: &'a std::collections::BTreeMap<String, crate::config::Assumed>,
    pub unattended: bool,
}

/// In StartRun's transaction: bind every role of the current revision to run `run_id` at epoch 1, snapshot the
/// scheduler (CR-007 S2), the supervision policy (docs/adr/ADR-025.md decision 9), `[assumptions]` and whether the run
/// is unattended (ADR-035 decision 11), and write the run's budget and deadline (ADR-020 decision 7).
pub(super) fn start_run(
    tx: &Connection,
    run_id: &str,
    project_id: &str,
    frozen: Frozen<'_>,
) -> Result<(), PersistError> {
    let Frozen {
        project,
        mode_cycle,
        budget,
        policy,
        max_discussion_rounds,
        assumptions,
        unattended,
    } = frozen;
    let (revision, config) = current(tx, project_id)?;
    let now = crate::time::now_rfc3339();
    for (role, binding) in &config.team {
        tx.execute(
            "INSERT INTO role_bindings(run_id, role, agent, model, role_epoch, config_revision, state, bound_at) \
             VALUES (?1, ?2, ?3, ?4, 1, ?5, 'ACTIVE', ?6)",
            params![
                run_id,
                role,
                binding.agent.as_str(),
                binding.model,
                revision,
                now
            ],
        )
        .map_err(sqlite_error)?;
    }
    // The run's packing parameters, frozen for its life (docs/adr/ADR-026.md decision 7).
    let context = crate::context::CONTEXT_V1;
    let snapshot = serde_json::json!({
        "project": project,
        "scheduler": settings(&Params::from_settings(Some(&config.scheduler))),
        "supervision": {"policy": policy, "max_discussion_rounds": max_discussion_rounds},
        "ui": {"mode_cycle": mode_cycle},
        "context": {"budget_tokens": context.budget_tokens, "shares": context.shares},
        // The repair limits the run's completions and verification rounds count against (docs/adr/ADR-028.md
        // decisions 11 and 12), frozen like the rest.
        "repairs": {"local": budget.max_local_repairs, "protocol": budget.max_protocol_repairs},
        // What the run may assume when unattended, and whether it is (REQ-030 behaviour 4): its record_assumptions are
        // checked against these (docs/adr/ADR-035.md decision 11).
        "unattended": unattended,
        "assumptions": assumptions,
    });
    tx.execute(
        "UPDATE runs SET config_revision = ?2, config_snapshot_json = ?3, deadline_at = ?4 WHERE run_id = ?1",
        params![run_id, revision, snapshot.to_string(), budget.deadline_at],
    )
    .map_err(sqlite_error)?;
    let mut limits = vec![
        ("iterations", f64::from(budget.max_iterations), true),
        ("wall_seconds", budget.max_duration_hours * 3600.0, true),
    ];
    // No price table: every model's price is unknown (CR-002), so a cost cap cannot be enforced yet.
    if let Some(usd) = budget.max_usd {
        limits.push(("usd", usd, false));
    }
    for (kind, limit, price_known) in limits {
        tx.execute(
            "INSERT INTO budgets(scope_kind, scope_id, kind, limit_value, price_known) VALUES ('run', ?1, ?2, ?3, ?4)",
            params![run_id, kind, limit, price_known],
        )
        .map_err(sqlite_error)?;
    }
    Ok(())
}

/// A ConfigureTeam's change (decision 4): a merge patch over the team and scheduler settings for later runs.
#[derive(Debug, Clone, PartialEq)]
pub struct TeamChange {
    pub bindings: Option<serde_json::Value>,
    pub scheduler: Option<SchedulerSettings>,
    /// The project's root, against which the prompt override files the bindings name are checked
    /// (docs/adr/ADR-022.md decision 11); none: not checked.
    pub root: Option<std::path::PathBuf>,
    /// The project's configuration file as a whole (decision 6): its team and scheduler replace the current ones.
    pub file: Option<FileTeam>,
}

/// The team and scheduler settings of the project's configuration file, or the built-in defaults when there is none
/// (decision 6), already checked by the loader; `source` is `{"kind": "file", "path", "sha256"}` or
/// `{"kind": "builtin"}`.
#[derive(Debug, Clone, PartialEq)]
pub struct FileTeam {
    pub team: BTreeMap<String, Role>,
    pub scheduler: Params,
    pub source: serde_json::Value,
}

/// In the command's transaction: the team revision `command` makes over the current one (decisions 3 and 4): stale
/// unless `expected_revision` is the current revision, refused unless the patched team passes the configuration's
/// rules; otherwise revision r+1, its source the command, for [`record`] to write once the command's row is.
pub(super) fn configure(
    tx: &Connection,
    command: &super::commands::SubmitCommand,
    change: &TeamChange,
) -> Result<NewRevision, PersistError> {
    let project_id = &command.event.project_id;
    let (current, config) = current(tx, project_id)?;
    if command.expected_revision != current {
        return Err(PersistError::StaleRevision {
            entity: super::writer::Entity::Team,
            id: project_id.clone(),
            expected: command.expected_revision,
            actual: Some(current),
        });
    }
    if let Some(file) = &change.file {
        let next = TeamConfig {
            team: file.team.clone(),
            scheduler: settings(&file.scheduler),
            source: file.source.clone(),
        };
        return Ok(NewRevision {
            revision: current + 1,
            config_json: serde_json::to_string(&next)
                .map_err(|e| PersistError::IntegrityViolation(format!("team revision: {e}")))?,
        });
    }
    let team = match &change.bindings {
        Some(bindings) => crate::config::patch_team(&config.team, bindings).map_err(|e| {
            PersistError::InvalidTeamConfig {
                key_path: e.key.unwrap_or_else(|| "bindings".to_owned()),
                message: e.message,
                current_revision: current,
            }
        })?,
        None => config.team,
    };
    // The prompt files this change names, checked once its key and revision were (M2T07R-53).
    if let (Some(root), Some(serde_json::Value::Object(roles))) = (&change.root, &change.bindings) {
        for (name, keys) in roles {
            if let Some(prompt) = keys.get("prompt").and_then(serde_json::Value::as_str) {
                crate::config::check_prompt(root, &format!("bindings.{name}.prompt"), prompt)
                    .map_err(|e| PersistError::InvalidTeamConfig {
                        key_path: e.key.unwrap_or_default(),
                        message: e.message,
                        current_revision: current,
                    })?;
            }
        }
    }
    let mut scheduler = config.scheduler;
    if let Some(change) = &change.scheduler {
        if let Some(rounds) = change.max_wait_rounds {
            scheduler.max_wait_rounds = Some(rounds);
        }
        if let Some(weights) = &change.weights {
            let into = scheduler
                .weights
                .get_or_insert_with(SchedulerWeights::default);
            for (value, slot) in [
                (weights.user_value, &mut into.user_value),
                (weights.unblock_value, &mut into.unblock_value),
                (weights.risk_reduction, &mut into.risk_reduction),
                (weights.information_gain, &mut into.information_gain),
            ] {
                if value.is_some() {
                    *slot = value;
                }
            }
        }
    }
    let next = TeamConfig {
        team,
        scheduler,
        source: serde_json::json!({"kind": "command", "command_id": command.command_id}),
    };
    Ok(NewRevision {
        revision: current + 1,
        config_json: serde_json::to_string(&next)
            .map_err(|e| PersistError::IntegrityViolation(format!("team revision: {e}")))?,
    })
}

/// A team revision a command makes, written after the command's row (it references it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NewRevision {
    pub(super) revision: i64,
    config_json: String,
}

/// Write `revision`, applied now, made by command `command_id` of project `project_id`.
pub(super) fn record(
    tx: &Connection,
    project_id: &str,
    command_id: &str,
    revision: &NewRevision,
) -> Result<(), PersistError> {
    let now = crate::time::now_rfc3339();
    tx.execute(
        "INSERT INTO team_revisions(project_id, revision, config_json, state, command_id, created_at, applied_at) \
         VALUES (?1, ?2, ?3, 'APPLIED', ?4, ?5, ?5)",
        params![project_id, revision.revision, revision.config_json, command_id, now],
    )
    .map_err(sqlite_error)?;
    Ok(())
}

/// The project's latest applied revision and its configuration, read only.
fn latest(conn: &Connection, project_id: &str) -> Result<Option<(i64, TeamConfig)>, PersistError> {
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT revision, config_json FROM team_revisions WHERE project_id = ?1 AND state = 'APPLIED' \
             ORDER BY revision DESC LIMIT 1",
            params![project_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    row.map(|(revision, json)| Ok((revision, parsed(project_id, revision, &json)?)))
        .transpose()
}

/// The source of the project's latest revision made from its configuration file or the built-in defaults (decision 6);
/// none before any revision.
pub(super) fn file_source(
    conn: &Connection,
    project_id: &str,
) -> Result<Option<serde_json::Value>, PersistError> {
    let mut statement = conn
        .prepare(
            "SELECT revision, config_json FROM team_revisions WHERE project_id = ?1 AND state = 'APPLIED' \
             ORDER BY revision DESC",
        )
        .map_err(sqlite_error)?;
    let rows: Vec<(i64, String)> = statement
        .query_map(params![project_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(sqlite_error)?
        .collect::<Result<_, _>>()
        .map_err(sqlite_error)?;
    for (revision, json) in rows {
        let source = parsed(project_id, revision, &json)?.source;
        if matches!(source["kind"].as_str(), Some("file" | "builtin")) {
            return Ok(Some(source));
        }
    }
    Ok(None)
}

/// The configuration of revision `revision`, if it is recorded.
pub(super) fn at_revision(
    conn: &Connection,
    project_id: &str,
    revision: i64,
) -> Result<Option<TeamConfig>, PersistError> {
    let json: Option<String> = conn
        .query_row(
            "SELECT config_json FROM team_revisions WHERE project_id = ?1 AND revision = ?2",
            params![project_id, revision],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    json.map(|json| parsed(project_id, revision, &json))
        .transpose()
}

fn parsed(project_id: &str, revision: i64, json: &str) -> Result<TeamConfig, PersistError> {
    serde_json::from_str(json).map_err(|e| {
        PersistError::IntegrityViolation(format!("team revision {revision} of {project_id}: {e}"))
    })
}

/// A run's binding of one role.
#[derive(Debug, Clone)]
struct Bound {
    role: String,
    agent: String,
    model: Option<String>,
    role_epoch: i64,
    config_revision: i64,
    session_id: Option<String>,
}

fn bound(conn: &Connection, run_id: &str, role: Option<&str>) -> Result<Vec<Bound>, PersistError> {
    let mut statement = conn
        .prepare(
            "SELECT role, agent, model, role_epoch, config_revision, session_id \
             FROM role_bindings WHERE run_id = ?1 AND (?2 IS NULL OR role = ?2)",
        )
        .map_err(sqlite_error)?;
    statement
        .query_map(params![run_id, role], |r| {
            Ok(Bound {
                role: r.get(0)?,
                agent: r.get(1)?,
                model: r.get(2)?,
                role_epoch: r.get(3)?,
                config_revision: r.get(4)?,
                session_id: r.get(5)?,
            })
        })
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)
}

/// A role as the revision its binding was made at configured it.
enum Before {
    Configured(Role),
    /// That revision has no such role: it was removed at it.
    Absent,
    /// That revision is not recorded (a binding written by hand): only its agent and model are known.
    Unrecorded,
}

fn before(conn: &Connection, project_id: &str, binding: &Bound) -> Result<Before, PersistError> {
    Ok(
        match at_revision(conn, project_id, binding.config_revision)? {
            Some(config) => match config.team.get(&binding.role) {
                Some(role) => Before::Configured(role.clone()),
                None => Before::Absent,
            },
            None => Before::Unrecorded,
        },
    )
}

/// Whether revision `wanted`'s team changes `binding` (decision 8, second version): only the two configurations are
/// compared, the role in the revision the binding was made at and in `wanted` (agent, model, fallback, prompt, session
/// independence, and whether it is there at all); the binding's availability (BLOCKED_AUTH, AGENT_UNAVAILABLE) is
/// never read as configuration (M2T07R-01, -51).
fn changes(
    conn: &Connection,
    project_id: &str,
    binding: &Bound,
    wanted: &TeamConfig,
) -> Result<bool, PersistError> {
    let target = wanted.team.get(&binding.role);
    Ok(match (before(conn, project_id, binding)?, target) {
        (Before::Configured(was), Some(now)) => &was != now,
        (Before::Configured(_), None) | (Before::Absent, Some(_)) => true,
        (Before::Absent, None) => false,
        (Before::Unrecorded, Some(now)) => {
            binding.agent != now.agent.as_str() || binding.model != now.model
        }
        (Before::Unrecorded, None) => true,
    })
}

/// Why a removed role, or a role whose agent is unavailable, is BLOCKED (`$defs.BlockedReason` has no other code for a
/// removed role; which one it is comes from the configuration, never from this code, decision 8).
const AGENT_UNAVAILABLE: &str = "AGENT_UNAVAILABLE";

/// Why a change to an agent not logged in is refused (`$defs.BlockedReason`).
const BLOCKED_AUTH: &str = "BLOCKED_AUTH";

/// The event kinds of a checkpoint's verdict on a changed role (decision 8, third version): the change is refused (its
/// new agent unavailable: the old binding works on), or pending again (the agent is there: the role is held until its
/// checkpoint).
const REFUSED: &str = "team.binding_refused";
const PENDING_AGAIN: &str = "team.binding_pending";

/// How many verdicts the checkpoints wrote on run `run_id`'s change of `role` at `revision`, and whether the last one
/// refuses it.
fn verdicts(
    conn: &Connection,
    run_id: &str,
    role: &str,
    revision: i64,
) -> Result<(i64, Option<(String, String)>), PersistError> {
    // Whole statement texts, so getRun's static guard compares them by text (DC-CR046e amendment).
    let written: i64 = conn
        .query_row(
            "SELECT count(*) FROM events WHERE run_id = ?1 AND kind IN (?4, ?5) \
             AND json_extract(payload_json, '$.role') = ?2 AND json_extract(payload_json, '$.config_revision') = ?3",
            params![run_id, role, revision, REFUSED, PENDING_AGAIN],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    // The last verdict, when it is a refusal: its reason and detail (a new one is written when they change).
    let last: Option<(String, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT kind, json_extract(payload_json, '$.reason'), json_extract(payload_json, '$.detail') \
             FROM events WHERE run_id = ?1 AND kind IN (?4, ?5) AND json_extract(payload_json, '$.role') = ?2 \
             AND json_extract(payload_json, '$.config_revision') = ?3 ORDER BY seq DESC LIMIT 1",
            params![run_id, role, revision, REFUSED, PENDING_AGAIN],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let refused = last
        .filter(|(kind, _, _)| kind == REFUSED)
        .map(|(_, reason, detail)| (reason.unwrap_or_default(), detail.unwrap_or_default()));
    Ok((written, refused))
}

/// The run's project and its binding of `role`, or none when the run has no project or no such binding.
/// A pin mismatch on a run with no project stays false (M3G-100).
fn lag_scope(
    conn: &Connection,
    run_id: &str,
    role: &str,
) -> Result<Option<(String, Bound)>, PersistError> {
    let project_id: Option<String> = conn
        .query_row(
            "SELECT project_id FROM runs WHERE run_id = ?1",
            params![run_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some(project_id) = project_id else {
        return Ok(None);
    };
    Ok(bound(conn, run_id, Some(role))?
        .pop()
        .map(|binding| (project_id, binding)))
}

/// Whether `role`'s pin differs from the host bundle (CR-026 C14). Runs predating pins keep their compatibility
/// path until the first idle checkpoint.
pub(super) fn resource_lag(
    conn: &Connection,
    run_id: &str,
    role: &str,
    resource_version: &str,
) -> Result<bool, PersistError> {
    if lag_scope(conn, run_id, role)?.is_none() {
        return Ok(false);
    }
    Ok(super::resources::latest(conn, run_id, role, None)?
        .is_some_and(|pin| pin.resource_bundle_version != resource_version))
}

/// Whether the project's current revision changes `role` and that change is not refused (decision 8).
/// A refused configuration change alone leaves the old binding working (M2T07R-150).
pub(super) fn config_lag(
    conn: &Connection,
    run_id: &str,
    role: &str,
) -> Result<bool, PersistError> {
    let Some((project_id, binding)) = lag_scope(conn, run_id, role)? else {
        return Ok(false);
    };
    let Some((revision, wanted)) = latest(conn, &project_id)? else {
        return Ok(false);
    };
    if binding.config_revision >= revision || !changes(conn, &project_id, &binding, &wanted)? {
        return Ok(false);
    }
    Ok(verdicts(conn, run_id, role, revision)?.1.is_none())
}

/// Whether run `run_id`'s binding of `role` waits for its checkpoint (decision 8): a configuration change or a
/// resource pin behind the host bundle. Such a role is not dispatched, so no new attempt prolongs the old binding
/// or pin. A refused configuration change does not waive a pending resource upgrade.
pub(super) fn pending(
    conn: &Connection,
    run_id: &str,
    role: &str,
    resource_version: &str,
) -> Result<bool, PersistError> {
    Ok(resource_lag(conn, run_id, role, resource_version)? || config_lag(conn, run_id, role)?)
}

/// What the host's registry knows of the agents, for a checkpoint (decisions 8 and 10): the agents it found available,
/// and those it found unavailable with why; an agent in neither was not looked at yet (whatever the checkpoint's own
/// read of the team names, M2T07R-255). A host without a registry (`available` none) takes every agent not found
/// unavailable as available.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Availability {
    pub available: Option<std::collections::BTreeSet<String>>,
    pub unavailable: BTreeMap<String, String>,
    /// Agents found installed and usable but not logged in (their auth status says so), with what to do: a change to
    /// one is refused, BLOCKED_AUTH (REQ-019 failure mode 3; docs/adr/ADR-024.md decision 7).
    pub auth_missing: BTreeMap<String, String>,
}

impl Availability {
    /// Whether `agent` was not looked at yet.
    pub fn unknown(&self, agent: &str) -> bool {
        self.available.as_ref().is_some_and(|a| !a.contains(agent))
            && !self.unavailable.contains_key(agent)
    }
}

impl From<std::collections::BTreeSet<String>> for Availability {
    /// `unavailable` found so with no reason given, every other agent available.
    fn from(unavailable: std::collections::BTreeSet<String>) -> Availability {
        Availability {
            available: None,
            unavailable: unavailable
                .into_iter()
                .map(|agent| (agent, "unavailable".to_owned()))
                .collect(),
            auth_missing: BTreeMap::new(),
        }
    }
}

/// Run `run_id`'s checkpoint (decision 8, third version), in one transaction. A role the project's current revision
/// does not change moves to it as it is, live attempt or not. A changed role whose new agent was not looked at yet
/// waits, held, with no verdict. A changed role whose new agent is unavailable (the registry's, probed outside the
/// writer) is refused: the old binding and epoch stay and keep being dispatched (REQ-019 decision 2, M2T07R-150).
/// Otherwise a changed role with an attempt PREPARED, STARTING or RUNNING waits, held from
/// dispatch; one with none takes its new binding at epoch+1 with no session yet (a removed role BLOCKED, a new role
/// bound at epoch 1) and a team.binding_applied event. A refused change is judged again at every checkpoint: each turn
/// of the verdict (refused, or pending again once its agent is there) is one event. Once every role is at the
/// revision, so is the run. Whether anything changed.
pub(super) fn checkpoint(
    conn: &mut Connection,
    run_id: &str,
    availability: &Availability,
    ctx: &super::writer::Ctx<'_>,
) -> Result<bool, PersistError> {
    let tx = super::writer::begin(conn, ctx)?;
    let run: Option<(String, i64)> = tx
        .query_row(
            "SELECT project_id, config_revision FROM runs WHERE run_id = ?1",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((project_id, run_revision)) = run else {
        return Ok(false);
    };
    let Some((revision, wanted)) = latest(&tx, &project_id)? else {
        return Ok(false);
    };
    let live: std::collections::BTreeSet<String> = {
        let mut statement = tx
            .prepare(
                "SELECT DISTINCT t.role FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                 WHERE t.run_id = ?1 AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')",
            )
            .map_err(sqlite_error)?;
        statement
            .query_map(params![run_id], |r| r.get(0))
            .map_err(sqlite_error)?
            .collect::<Result<_, _>>()
            .map_err(sqlite_error)?
    };
    let now = crate::time::now_rfc3339();
    let bindings = bound(&tx, run_id, None)?;
    let mut events = super::resources::events(
        &tx,
        &project_id,
        run_id,
        bindings
            .iter()
            .filter(|b| !live.contains(&b.role))
            .map(|b| b.role.clone()),
        ctx,
    )?;
    let mut outbox = Vec::new();
    let mut changed = !events.is_empty();
    let mut behind = false;
    let applied = |role: &str, epoch: i64, from: serde_json::Value, to: serde_json::Value| {
        super::writer::NewEvent {
            intent: super::writer::Intent::Progress,
            project_id: project_id.clone(),
            event_id: crate::ids::child_id(run_id, &format!("team/{role}/{epoch}")),
            run_id: Some(run_id.to_owned()),
            kind: crate::kinds::ProducedEventKind::TeamBindingApplied,
            payload: serde_json::json!({
                "run_id": run_id, "role": role, "config_revision": revision, "from": from, "to": to,
            }),
        }
    };
    for binding in bindings.iter().filter(|b| b.config_revision < revision) {
        if !changes(&tx, &project_id, binding, &wanted)? {
            changed = true;
            tx.execute(
                "UPDATE role_bindings SET config_revision = ?3 WHERE run_id = ?1 AND role = ?2",
                params![run_id, binding.role, revision],
            )
            .map_err(sqlite_error)?;
            continue;
        }
        let (written, refused) = verdicts(&tx, run_id, &binding.role, revision)?;
        let verdict = |kind: crate::kinds::ProducedEventKind, payload: serde_json::Value| {
            super::writer::NewEvent {
                intent: super::writer::Intent::Progress,
                project_id: project_id.clone(),
                event_id: crate::ids::child_id(
                    run_id,
                    &format!("team-verdict/{}/{revision}/{}", binding.role, written + 1),
                ),
                run_id: Some(run_id.to_owned()),
                kind,
                payload,
            }
        };
        let target = wanted.team.get(&binding.role);
        if target.is_some_and(|role| availability.unknown(role.agent.as_str())) {
            behind = true;
            continue;
        }
        // A refusal is written when the change was not refused yet, or for another reason or detail than its last
        // (M2T17R-51: not installed, then not logged in, says what to do now).
        let new_refusal = |reason: &str, detail: &str| {
            refused.as_ref() != Some(&(reason.to_owned(), detail.to_owned()))
        };
        if let Some(role) = target
            && let Some(why) = availability.unavailable.get(role.agent.as_str())
        {
            behind = true;
            if new_refusal("AGENT_UNAVAILABLE", why) {
                changed = true;
                events.push(verdict(
                    crate::kinds::ProducedEventKind::TeamBindingRefused,
                    serde_json::json!({
                        "run_id": run_id, "role": binding.role, "config_revision": revision,
                        "agent": role.agent.as_str(), "reason": "AGENT_UNAVAILABLE", "detail": why,
                        "kept": {"agent": binding.agent, "model": binding.model, "role_epoch": binding.role_epoch},
                    }),
                ));
            }
            continue;
        }
        // An agent not logged in cannot take the role: refused, the old binding working on, until its auth is there
        // (REQ-019 failure mode 3; ADR-024 decision 7).
        if let Some(role) = target
            && let Some(why) = availability.auth_missing.get(role.agent.as_str())
        {
            behind = true;
            if new_refusal(BLOCKED_AUTH, why) {
                changed = true;
                events.push(verdict(
                    crate::kinds::ProducedEventKind::TeamBindingRefused,
                    serde_json::json!({
                        "run_id": run_id, "role": binding.role, "config_revision": revision,
                        "agent": role.agent.as_str(), "reason": BLOCKED_AUTH, "detail": why,
                        "kept": {"agent": binding.agent, "model": binding.model, "role_epoch": binding.role_epoch},
                    }),
                ));
            }
            continue;
        }
        // A change to a new holder hands the role over with a package naming the run's spec, whatever the role
        // (ADR-024 decisions 1 and 2, M2T17R-03): none while the run has none (CR-014: the package says so with nulls,
        // the change applies as REQ-018 behaviour 5 says, M2T17R-100). A role left with no agent has no new holder.
        let handover_spec = match target {
            Some(_) => Some(super::handover::spec(&tx, run_id)?),
            None => None,
        };
        if live.contains(&binding.role) {
            behind = true;
            if refused.is_some() {
                changed = true;
                events.push(verdict(
                    crate::kinds::ProducedEventKind::TeamBindingPending,
                    serde_json::json!({
                        "run_id": run_id, "role": binding.role, "config_revision": revision,
                        "agent": target.map(|role| role.agent.as_str()),
                    }),
                ));
            }
            continue;
        }
        changed = true;
        let epoch = binding.role_epoch + 1;
        let from = serde_json::json!({
            "agent": binding.agent, "model": binding.model, "role_epoch": binding.role_epoch,
            "session_id": binding.session_id,
        });
        let to = match wanted.team.get(&binding.role) {
            Some(role) => {
                tx.execute(
                    "UPDATE role_bindings SET agent = ?3, model = ?4, role_epoch = ?5, config_revision = ?6, \
                     session_id = NULL, state = 'ACTIVE', blocked_reason = NULL, missing_json = '[]', bound_at = ?7 \
                     WHERE run_id = ?1 AND role = ?2",
                    params![
                        run_id,
                        binding.role,
                        role.agent.as_str(),
                        role.model,
                        epoch,
                        revision,
                        now
                    ],
                )
                .map_err(sqlite_error)?;
                serde_json::json!({"agent": role.agent.as_str(), "model": role.model, "role_epoch": epoch})
            }
            None => {
                tx.execute(
                    "UPDATE role_bindings SET role_epoch = ?3, config_revision = ?4, session_id = NULL, \
                     state = 'BLOCKED', blocked_reason = ?5, bound_at = ?6 WHERE run_id = ?1 AND role = ?2",
                    params![run_id, binding.role, epoch, revision, AGENT_UNAVAILABLE, now],
                )
                .map_err(sqlite_error)?;
                serde_json::Value::Null
            }
        };
        events.push(applied(&binding.role, epoch, from.clone(), to.clone()));
        if let Some(spec) = handover_spec {
            let (event, mut notice) = super::handover::prepare(
                &tx,
                &project_id,
                run_id,
                &binding.role,
                epoch,
                spec,
                &from,
                &to,
            )?;
            events.push(event);
            notice.event = events.len() - 1;
            outbox.push(notice);
        }
    }
    for (name, role) in &wanted.team {
        if bindings.iter().any(|b| &b.role == name) {
            continue;
        }
        changed = true;
        tx.execute(
            "INSERT INTO role_bindings(run_id, role, agent, model, role_epoch, config_revision, state, bound_at) \
             VALUES (?1, ?2, ?3, ?4, 1, ?5, 'ACTIVE', ?6)",
            params![run_id, name, role.agent.as_str(), role.model, revision, now],
        )
        .map_err(sqlite_error)?;
        let to =
            serde_json::json!({"agent": role.agent.as_str(), "model": role.model, "role_epoch": 1});
        events.extend(super::resources::events(
            &tx,
            &project_id,
            run_id,
            [name.clone()],
            ctx,
        )?);
        events.push(applied(name, 1, serde_json::Value::Null, to));
    }
    if !behind && run_revision < revision {
        changed = true;
        tx.execute(
            "UPDATE runs SET config_revision = ?2 WHERE run_id = ?1",
            params![run_id, revision],
        )
        .map_err(sqlite_error)?;
    }
    if !changed {
        // Nothing to write: the transaction ends without a commit.
        return Ok(false);
    }
    super::writer::write(
        &tx,
        &super::writer::Commit {
            events,
            outbox,
            ..super::writer::Commit::default()
        },
        ctx,
    )?;
    super::writer::commit(tx, ctx)?;
    Ok(true)
}

/// A session staffing grants: for run `run_id`'s `role` at `role_epoch`, with its agent's version, the capabilities a
/// turn of it will have (decision 9) and the identity it is granted under (docs/adr/ADR-030.md decision 4: a session
/// is fresh only while its agent is still that identity).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionGrant {
    pub run_id: String,
    pub role: String,
    pub role_epoch: i64,
    pub agent: String,
    pub agent_version: String,
    pub capabilities: serde_json::Value,
    pub identity: crate::staffing::AgentIdentity,
}

/// What a dispatched attempt runs as (docs/adr/ADR-022.md decisions 9, 11 and 12): its agent, model and session as
/// its binding gave them, the role's prompt in the revision it was bound at, and the run's goal and the task's title
/// for the prompt's header.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Assignment {
    /// Inputs routed to this attempt before its prompt is packed (ADR-036).
    pub inputs: Vec<serde_json::Value>,
    /// The store's event watermark when this assignment (and its context) was read: an event after it was not seen
    /// by the turn's prompt (docs/adr/ADR-028.md decision 3, M2T16R-01).
    pub context_seq: i64,
    /// Immutable resource pin selected when the attempt was prepared.
    pub resource_bundle: Option<crate::resource_bundle::Pin>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub role_epoch: i64,
    pub config_revision: i64,
    pub session_id: Option<String>,
    /// The agent's own session id, to resume; none when the session's capabilities say it cannot be resumed (decision
    /// 9, M2T07R-257), or while no turn of the session completed: only the id a completed turn recorded in its settle (a
    /// session.native event) is resumed, never the session row's, which an id given before any input (Pi's get_state,
    /// Codex's thread/start), an older version or a direct adapter may have filled with a session never persisted; the
    /// next turn then starts a new one of its own (docs/adr/ADR-024.md decision 4, M2T17R-450, -451, -600, -601).
    pub native_session: Option<String>,
    pub agent_version: Option<String>,
    /// The session's capabilities (`sessions.capabilities_json`) and the identity it was granted under
    /// (`team.session_bound.identity`; none when its record has no whole one): prepare checks the session is fresh for
    /// the agent's fact (docs/adr/ADR-030.md decision 9 (d)).
    pub session_capabilities: Option<serde_json::Value>,
    pub session_identity: Option<crate::staffing::AgentIdentity>,
    /// A prompt override file (relative to the project) or `builtin:<role>`; none: the role's own built-in contract.
    pub prompt: Option<String>,
    pub goal: Option<String>,
    pub title: Option<String>,
    /// This attempt's turn starts from its session's first input: the session was given one (its session.start
    /// delivered to it) and no turn of it completed yet (no attempt of it SETTLED), so a turn that never reached the
    /// agent, or failed, leaves it owed; a native session id is no proof (docs/adr/ADR-024.md decision 4, M2T17R-151,
    /// -152, -200, -300).
    pub first_input: bool,
    /// A supervision turn's input (docs/adr/ADR-025.md decisions 7 and 8): none for a work task.
    pub supervision: Option<crate::persistence::Supervision>,
    /// What its context is packed from (docs/adr/ADR-026.md decision 3); none from a store too old to say.
    pub context: Option<crate::context::Facts>,
    /// A verifier attempt's handoff, its dispatch's (docs/adr/ADR-028.md decision 9): its message id and package.
    pub handoff: Option<Handoff>,
    /// Its task holds the write lease: a successful attempt ends through its completion commit (docs/adr/ADR-028.md
    /// decision 4).
    pub writer: bool,
    /// Runtime specification drafting, never a candidate-producing writer.
    pub spec_draft: bool,
}

/// The assignment of attempt `attempt_id` of task `task_id` in run `run_id` (project `project_id`), `role`.
pub(super) fn assignment(
    conn: &Connection,
    project_id: &str,
    run_id: &str,
    task_id: &str,
    attempt_id: &str,
    role: &str,
) -> Result<Assignment, PersistError> {
    // The watermark first: whatever the reads below see is at or after it, so an event past it may have been missed
    // and is treated as unseen (docs/adr/ADR-028.md decision 3, M2T16R-01).
    let context_seq: i64 = conn
        .query_row("SELECT coalesce(max(seq), 0) FROM events", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    let row: Option<Assignment> = conn
        .query_row(
            "SELECT a.agent, b.model, a.role_epoch, a.config_revision, a.session_id, \
             CASE WHEN json_extract(s.capabilities_json, '$.resume') = 1 THEN (SELECT json_extract(n.payload_json, \
              '$.native_id') FROM events n WHERE n.run_id = ?2 AND n.kind = 'session.native' \
              AND json_extract(n.payload_json, '$.session_id') = a.session_id \
              AND EXISTS(SELECT 1 FROM attempts p WHERE p.attempt_id = json_extract(n.payload_json, '$.attempt_id') \
               AND p.session_id = a.session_id AND p.state = 'SETTLED') ORDER BY n.seq DESC LIMIT 1) END, \
             s.agent_version, \
             (SELECT json_extract(e.payload_json, '$.goal') FROM events e WHERE e.run_id = ?2 AND e.kind = 'run.created' \
              ORDER BY e.seq LIMIT 1), \
             (SELECT json_extract(j.value, '$.title') FROM events e, json_each(json_extract(e.payload_json, '$.tasks')) j \
              WHERE e.run_id = ?2 AND e.kind = 'plan.imported' AND json_extract(j.value, '$.task_id') = ?3 \
              ORDER BY e.seq DESC LIMIT 1), \
             (SELECT t.writer FROM tasks t WHERE t.task_id = ?3), s.capabilities_json, \
             (SELECT t.kind='spec_draft' FROM tasks t WHERE t.task_id=?3) \
             FROM attempts a LEFT JOIN sessions s ON s.session_id = a.session_id \
             LEFT JOIN role_bindings b ON b.run_id = ?2 AND b.role = ?4 WHERE a.attempt_id = ?1",
            params![attempt_id, run_id, task_id, role],
            |r| {
                Ok(Assignment {
                    inputs: Vec::new(),
                    spec_draft: r.get(11)?,
                    context_seq,
                    resource_bundle: None,
                    agent: r.get(0)?,
                    model: r.get(1)?,
                    role_epoch: r.get(2)?,
                    config_revision: r.get(3)?,
                    session_id: r.get(4)?,
                    native_session: r.get(5)?,
                    agent_version: r.get(6)?,
                    session_capabilities: r
                        .get::<_, Option<String>>(10)?
                        .and_then(|json| serde_json::from_str(&json).ok()),
                    session_identity: None,
                    prompt: None,
                    goal: r.get(7)?,
                    title: r.get(8)?,
                    first_input: false,
                    supervision: None,
                    context: None,
                    handoff: None,
                    writer: r.get::<_, Option<bool>>(9)?.unwrap_or(false),
                })
            },
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some(mut assignment) = row else {
        return Ok(Assignment {
            context_seq,
            ..Assignment::default()
        });
    };
    let version: Option<String> = conn
        .query_row(
            "SELECT resource_bundle_version FROM attempts WHERE attempt_id = ?1",
            [attempt_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    assignment.resource_bundle = super::resources::latest(conn, run_id, role, version.as_deref())?;
    if version.is_some() && assignment.resource_bundle.is_none() {
        return Err(PersistError::IntegrityViolation(
            "attempt resource pin is missing".to_owned(),
        ));
    }
    assignment.prompt = at_revision(conn, project_id, assignment.config_revision)?
        .and_then(|config| config.team.get(role).and_then(|r| r.prompt.clone()));
    if let Some(session) = &assignment.session_id {
        assignment.first_input =
            super::handover::first_input_owed(conn, run_id, role, assignment.role_epoch, session)?;
        assignment.session_identity = session_identity(conn, session)?;
    }
    if role == super::wakes::COMMANDER {
        assignment.supervision = super::wakes::supervision_input(conn, run_id, attempt_id)?;
    }
    // A verifier's turn is packed from its handoff (docs/adr/ADR-028.md decisions 9 and 14), in a new native session
    // each time: its run directory is new, and it carries nothing of an earlier candidate (decision 6).
    assignment.handoff = handoff(conn, attempt_id)?;
    if assignment.handoff.is_some() {
        assignment.native_session = None;
    }
    assignment.context = Some(match &assignment.handoff {
        Some(handoff) => {
            let mut facts =
                super::context::verification(conn, &handoff.package, &handoff.source_task_ids)?;
            // A verifier's own previous attempt's correction or verify-again, with its reasons (M2T16R-07).
            facts
                .scope
                .extend(super::context::corrections(conn, task_id, attempt_id)?);
            // A reverification's checks to run again (docs/adr/ADR-029.md decision 4).
            facts.scope.extend(super::context::reverification(
                conn,
                run_id,
                &handoff.round_id,
                role,
            )?);
            // The Issues it is to confirm fixed, in its mandatory scope; the ids delivered with their description are
            // recorded with its packing (docs/adr/ADR-029.md decision 10).
            let delivery =
                super::issues::deliver(conn, run_id, &handoff.round_id, &handoff.source_task_ids)?;
            facts.scope.extend(delivery.lines);
            facts.confirm_ids = Some(delivery.confirm_ids);
            facts
        }
        None => super::context::facts(
            conn,
            run_id,
            task_id,
            attempt_id,
            assignment.supervision.as_ref(),
        )?,
    });
    Ok(assignment)
}

/// A verifier attempt's handoff (docs/adr/ADR-028.md decision 9): its message id and its package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    pub message_id: String,
    /// Its round and the development tasks the round verifies (not the verifier's own task).
    pub round_id: String,
    pub source_task_ids: Vec<String>,
    pub package: crate::protocol::ContextHandoff,
}

/// The handoff attempt `attempt_id`'s dispatch names, if it names one.
fn handoff(conn: &Connection, attempt_id: &str) -> Result<Option<Handoff>, PersistError> {
    let named: Option<(String, String, String, Option<String>)> = conn
        .query_row(
            "SELECT h.message_id, h.payload_json, json_extract(d.payload_json, '$.round_id'), \
             (SELECT json_extract(e.payload_json, '$.source_task_ids') FROM events e WHERE e.kind = ?2 \
              AND json_extract(e.payload_json, '$.round_id') = json_extract(d.payload_json, '$.round_id')) \
             FROM outbox d JOIN outbox h ON h.message_id = json_extract(d.payload_json, '$.handoff') \
             WHERE d.message_id = ?1",
            params![
                crate::ids::child_id(attempt_id, "dispatch"),
                super::verification::ROUND_OPENED
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((message_id, payload, round_id, sources)) = named else {
        return Ok(None);
    };
    let source_task_ids: Vec<String> = sources
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let message: crate::protocol::Message = serde_json::from_str::<serde_json::Value>(&payload)
        .map_err(|e| e.to_string())
        .and_then(|v| crate::protocol::decode(&v).map_err(|e| e.to_string()))
        .map_err(|e| PersistError::IntegrityViolation(format!("handoff {message_id}: {e}")))?;
    let package = crate::protocol::decode(&serde_json::Value::Object(message.payload))
        .map_err(|e| PersistError::IntegrityViolation(format!("handoff {message_id}: {e}")))?;
    Ok(Some(Handoff {
        message_id,
        round_id,
        source_task_ids,
        package,
    }))
}

/// The identity session `session_id` was granted under, as its `team.session_bound` records it (looked up by the event's
/// id, docs/adr/ADR-030.md decision 4); none when it has no record or the record has no whole identity (granted before
/// identities were recorded: the session is stale).
pub(super) fn session_identity(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<crate::staffing::AgentIdentity>, PersistError> {
    let identity: Option<Option<String>> = conn
        .query_row(
            "SELECT json_extract(payload_json, '$.identity') FROM events WHERE event_id = ?1",
            params![crate::ids::child_id(session_id, "bound")],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    Ok(identity
        .flatten()
        .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
        .and_then(|value| crate::staffing::AgentIdentity::from_json(&value)))
}

/// The id of the session of `role` at `role_epoch` in run `run_id`: one per run, role and epoch.
pub fn session_id(run_id: &str, role: &str, role_epoch: i64) -> String {
    crate::ids::child_id(run_id, &format!("session/{role}/{role_epoch}"))
}

/// The project's current team: each role and the built-in role contract it follows.
pub(super) fn roles(
    conn: &Connection,
    project_id: &str,
) -> Result<Vec<(String, Option<String>)>, PersistError> {
    let team = latest(conn, project_id)?
        .map(|(_, config)| config.team)
        .unwrap_or_else(|| TeamConfig::builtin().team);
    Ok(team
        .into_iter()
        .map(|(name, role)| {
            let contract = if crate::config::BUILTIN_ROLES.contains(&name.as_str()) {
                Some(name.clone())
            } else {
                role.prompt
                    .as_deref()
                    .and_then(|p| p.strip_prefix(crate::config::BUILTIN_PROMPT))
                    .map(str::to_owned)
            };
            (name, contract)
        })
        .collect())
}

/// The agents the runner needs looked at (decision 10): the project's current team's, and those of every binding in a
/// run not ended, so an agent kept by a refused change or bound before a restart is looked at too (M2T07R-250); with
/// each of those roles' fallbacks, the binding's as the revision it was made at configured its role, so staffing finds
/// its candidates looked at (docs/adr/ADR-030.md decision 2).
pub(super) fn agents(
    conn: &Connection,
    project_id: &str,
) -> Result<std::collections::BTreeSet<String>, PersistError> {
    let team = latest(conn, project_id)?
        .map(|(_, config)| config.team)
        .unwrap_or_else(|| TeamConfig::builtin().team);
    let mut agents: std::collections::BTreeSet<String> = team
        .values()
        .flat_map(|role| std::iter::once(&role.agent).chain(&role.fallback))
        .map(|agent| agent.as_str().to_owned())
        .collect();
    let mut statement = conn
        .prepare(
            "SELECT DISTINCT b.agent, b.role, b.config_revision FROM role_bindings b JOIN runs r ON r.run_id = b.run_id \
             WHERE r.project_id = ?1 AND r.state NOT IN ('CANCELLED', 'COMPLETED', 'FAILED', 'INCOMPLETE')",
        )
        .map_err(sqlite_error)?;
    let bindings = statement
        .query_map(params![project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
    let mut revisions: BTreeMap<i64, Option<TeamConfig>> = BTreeMap::new();
    for (agent, role, revision) in bindings {
        agents.insert(agent);
        let config = match revisions.entry(revision) {
            std::collections::btree_map::Entry::Occupied(known) => known.into_mut(),
            std::collections::btree_map::Entry::Vacant(new) => {
                new.insert(at_revision(conn, project_id, revision)?)
            }
        };
        // A revision not recorded (a binding written by hand) has no fallbacks (decision 3's order).
        if let Some(role) = config.as_ref().and_then(|c| c.team.get(&role)) {
            agents.extend(role.fallback.iter().map(|a| a.as_str().to_owned()));
        }
    }
    Ok(agents)
}

/// In one transaction: the session of `grant`, and the binding at its epoch bound to it (ACTIVE again if it was BLOCKED
/// for a vacancy, docs/adr/ADR-030.md decision 7's set), with a team.session_bound event carrying the whole identity
/// it is granted under (decision 4); whether the binding was still the one granted, with no session yet.
pub(super) fn bind_session(
    conn: &mut Connection,
    grant: &SessionGrant,
    ctx: &super::writer::Ctx<'_>,
) -> Result<bool, PersistError> {
    let tx = super::writer::begin(conn, ctx)?;
    let id = session_id(&grant.run_id, &grant.role, grant.role_epoch);
    tx.execute(
        "INSERT OR IGNORE INTO sessions(session_id, agent, role, agent_version, capabilities_json) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            grant.agent,
            grant.role,
            grant.agent_version,
            grant.capabilities.to_string()
        ],
    )
    .map_err(sqlite_error)?;
    let vacancy = serde_json::Value::from(
        crate::staffing::VACANCY
            .iter()
            .map(|r| r.as_str())
            .collect::<Vec<_>>(),
    )
    .to_string();
    let bound = tx
        .execute(
            "UPDATE role_bindings SET session_id = ?1, state = 'ACTIVE', blocked_reason = NULL, missing_json = '[]' \
             WHERE run_id = ?2 AND role = ?3 AND role_epoch = ?4 AND agent = ?5 AND session_id IS NULL \
             AND (state = 'ACTIVE' OR (state = 'BLOCKED' AND blocked_reason IN (SELECT value FROM json_each(?6))))",
            params![id, grant.run_id, grant.role, grant.role_epoch, grant.agent, vacancy],
        )
        .map_err(sqlite_error)?;
    if bound == 0 {
        return Ok(false);
    }
    let project_id: String = tx
        .query_row(
            "SELECT project_id FROM runs WHERE run_id = ?1",
            params![grant.run_id],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    super::writer::write(
        &tx,
        &super::writer::Commit {
            events: vec![super::writer::NewEvent {
                intent: super::writer::Intent::Progress,
                project_id,
                event_id: crate::ids::child_id(&id, "bound"),
                run_id: Some(grant.run_id.clone()),
                kind: crate::kinds::ProducedEventKind::TeamSessionBound,
                payload: serde_json::json!({
                    "run_id": grant.run_id, "role": grant.role, "role_epoch": grant.role_epoch,
                    "session_id": id, "agent": grant.agent, "agent_version": grant.agent_version,
                    "identity": grant.identity,
                }),
            }],
            ..super::writer::Commit::default()
        },
        ctx,
    )?;
    super::writer::commit(tx, ctx)?;
    Ok(true)
}

/// One role of a run's team, as the snapshot and the team page show it (decision 18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TeamMember {
    pub role: String,
    /// `None` for a role the project's current revision adds that the run has not bound yet.
    pub agent: Option<String>,
    pub model: Option<String>,
    pub role_epoch: i64,
    pub config_revision: i64,
    pub session_id: Option<String>,
    pub state: String,
    pub blocked_reason: Option<String>,
    /// The lines of its last block (`role_bindings.missing_json`, docs/adr/ADR-030.md decision 5): which agents were
    /// evaluated and why none could fill the role.
    pub missing: Vec<String>,
    /// A change waiting for this role, with its `cause`: `"config"`, what the project's current revision changes for
    /// it, applied at its next checkpoint (decision 8), `agent` null when the role is removed, `refused` the reason while
    /// the change is refused (the old binding works on), else null; `"fallback"` or `"rebind"`, a change staffing
    /// holds pending while the role's attempt is in flight (docs/adr/ADR-030.md decision 5); or `"resource"`, only the
    /// resource pin lags the host bundle (M3G-100). A configuration or staffing change keeps its own cause when the
    /// pin lags too. `{"cause", "agent", "model", "config_revision", "refused"}`.
    pub pending: Option<serde_json::Value>,
    /// The role was removed from the team (its row stays, BLOCKED, so an old epoch stays fenced): not an availability
    /// block.
    pub removed: bool,
    /// The role's new holder waits for its first input (its session.start at the binding's epoch not delivered yet):
    /// it is dispatched nothing meanwhile (docs/adr/ADR-024.md decision 4, M2T17R-150).
    pub first_input_pending: bool,
}

/// A run's team: the project's current team revision and the run's roles, in the role order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamView {
    pub team_revision: i64,
    pub members: Vec<TeamMember>,
}

/// The order roles are shown in: the built-in roles in their order, then the custom roles by name.
fn shown_order(role: &str) -> (usize, String) {
    let at = crate::config::BUILTIN_ROLES
        .iter()
        .position(|r| *r == role)
        .unwrap_or(crate::config::BUILTIN_ROLES.len());
    (at, role.to_owned())
}

/// The team of run `run_id` of project `project_id` (read only: with no revision written yet, revision 0 is the
/// built-in defaults).
pub(super) fn view(
    conn: &Connection,
    run_id: &str,
    project_id: &str,
    resource_version: &str,
) -> Result<TeamView, PersistError> {
    let latest: Option<(i64, String)> = conn
        .query_row(
            "SELECT revision, config_json FROM team_revisions WHERE project_id = ?1 AND state = 'APPLIED' \
             ORDER BY revision DESC LIMIT 1",
            params![project_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sqlite_error)?;
    let (team_revision, config) = match latest {
        Some((revision, json)) => (
            revision,
            serde_json::from_str::<TeamConfig>(&json).map_err(|e| {
                PersistError::IntegrityViolation(format!(
                    "team revision {revision} of {project_id}: {e}"
                ))
            })?,
        ),
        None => (0, TeamConfig::builtin()),
    };
    let mut statement = conn
        .prepare(
            "SELECT role, agent, model, role_epoch, config_revision, session_id, state, blocked_reason, missing_json \
             FROM role_bindings WHERE run_id = ?1",
        )
        .map_err(sqlite_error)?;
    let mut members = statement
        .query_map(params![run_id], |r| {
            Ok(TeamMember {
                role: r.get(0)?,
                agent: Some(r.get(1)?),
                model: r.get(2)?,
                role_epoch: r.get(3)?,
                config_revision: r.get(4)?,
                session_id: r.get(5)?,
                state: r.get(6)?,
                blocked_reason: r.get(7)?,
                missing: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
                pending: None,
                removed: false,
                first_input_pending: false,
            })
        })
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
    for member in &mut members {
        let binding = Bound {
            role: member.role.clone(),
            agent: member.agent.clone().unwrap_or_default(),
            model: member.model.clone(),
            role_epoch: member.role_epoch,
            config_revision: member.config_revision,
            session_id: member.session_id.clone(),
        };
        member.removed = matches!(before(conn, project_id, &binding)?, Before::Absent);
        member.first_input_pending =
            super::handover::first_input_pending(conn, run_id, &member.role, member.role_epoch)?;
        if member.config_revision < team_revision && changes(conn, project_id, &binding, &config)? {
            let wanted = config.team.get(&member.role);
            let refused = verdicts(conn, run_id, &member.role, team_revision)?.1;
            member.pending = Some(serde_json::json!({
                "cause": "config",
                "agent": wanted.map(|role| role.agent.as_str()),
                "model": wanted.and_then(|role| role.model.clone()),
                "config_revision": team_revision,
                // Why it is refused, as its last refusal said (not always AGENT_UNAVAILABLE: M2T17R-51).
                "refused": refused.map(|(reason, _)| reason),
            }));
        } else if let Some((change, model)) =
            super::staffing::pending_change(conn, run_id, &member.role, member.role_epoch)?
        {
            member.pending = Some(serde_json::json!({
                "cause": change.cause.as_str(),
                "agent": change.to,
                "model": model,
                "config_revision": member.config_revision,
                "refused": null,
            }));
        }
        if member.pending.is_none() && resource_lag(conn, run_id, &member.role, resource_version)? {
            member.pending = Some(serde_json::json!({
                "cause": "resource",
                "agent": member.agent,
                "model": member.model,
                "config_revision": member.config_revision,
                "refused": null,
            }));
        }
    }
    for (name, role) in &config.team {
        if members.iter().all(|m| &m.role != name) {
            members.push(TeamMember {
                role: name.clone(),
                agent: None,
                model: None,
                role_epoch: 0,
                config_revision: team_revision,
                session_id: None,
                state: "UNBOUND".to_owned(),
                blocked_reason: None,
                missing: Vec::new(),
                removed: false,
                first_input_pending: false,
                pending: Some(serde_json::json!({
                    "cause": "config",
                    "agent": role.agent.as_str(),
                    "model": role.model,
                    "config_revision": team_revision,
                    "refused": null,
                })),
            });
        }
    }
    members.sort_by_key(|m| shown_order(&m.role));
    Ok(TeamView {
        team_revision,
        members,
    })
}

/// Every member of `params`, as a snapshot records them.
fn settings(params: &Params) -> SchedulerSettings {
    let narrow = |weight: u32| u8::try_from(weight).ok();
    SchedulerSettings {
        weights: Some(SchedulerWeights {
            user_value: narrow(params.weights.user_value),
            unblock_value: narrow(params.weights.unblock_value),
            risk_reduction: narrow(params.weights.risk_reduction),
            information_gain: narrow(params.weights.information_gain),
        }),
        max_wait_rounds: Some(params.max_wait_rounds),
    }
}

#[cfg(test)]
mod tests;
