//! DC-S2C-TURN: IO collects facts; these pure compositions are the only path to per-turn and check verdicts.
use super::faults::{self, Family};
use super::judge::Part;
use super::verdict::{
    self, Assertion, Cancel, Class, End, Fault, Outcome, Probe, Seen, Status, Turn, Verdict,
};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// The facts of ONE attempt row of a turn (S2C-R-400: its own parts, raw file, frames and terminal), or of a turn with
/// no attempt row at all (`attempt: None`). A turn is the [`turn_attempts`] of its rows, judged by [`judge_turns`].
#[derive(Debug, Clone)]
pub struct TurnFacts {
    pub name: String,
    pub agent: String,
    pub family: Family,
    pub probe: Probe,
    pub staffing: Option<Value>,
    /// This attempt's own row (`attempt_id`, `pid`, `state`, `failure_reason`, `cancel_requested`).
    pub attempt: Option<Value>,
    /// The ids of the turn's attempts before this one, in order (set by [`turn_attempts`]).
    pub earlier: Vec<String>,
    /// The driver followed this attempt (sampled its process, read its parts and raw log); false for [`unfollowed`].
    pub followed: bool,
    pub raw_file: String,
    pub raw_log: bool,
    pub frames: Vec<Fault>,
    pub cancel: Option<Cancel>,
    pub cancel_accepted: Option<bool>,
    pub prior_frames: Vec<Fault>,
    pub same_agent_success: bool,
    pub upstream: String,
    pub cause: String,
    pub assertions: Vec<Assertion>,
}
impl TurnFacts {
    pub fn new(name: &str, agent: &str, family: Family, probe: Probe) -> Self {
        Self {
            name: name.into(),
            agent: agent.into(),
            family,
            probe,
            staffing: None,
            attempt: None,
            earlier: Vec::new(),
            followed: true,
            raw_file: String::new(),
            raw_log: false,
            frames: Vec::new(),
            cancel: None,
            cancel_accepted: None,
            prior_frames: Vec::new(),
            same_agent_success: false,
            upstream: String::new(),
            cause: String::new(),
            assertions: Vec::new(),
        }
    }
    pub fn turn(&self) -> Turn {
        let row = self.attempt.as_ref();
        let pid = row
            .and_then(|r| r["pid"].as_u64())
            .and_then(|p| u32::try_from(p).ok());
        let id = row
            .and_then(|r| r["attempt_id"].as_str())
            .unwrap_or_default();
        // S2C-R-500: an attempt row whose own raw log has content ran, pid or not (ADR-045 table row (a), "产品没记 pid").
        let ran = row.is_some() && started(pid, self.raw_log);
        let outcome = if ran {
            let row = row.unwrap_or(&Value::Null);
            let end = match row["state"].as_str() {
                Some("SETTLED") => Some(End::Settled),
                Some("CANCELLED") => Some(End::Cancelled),
                Some("FAILED") => Some(End::Failed(
                    row["failure_reason"].as_str().unwrap_or("").into(),
                )),
                _ => None,
            };
            Outcome::Started { pid, terminal: end }
        } else if let Some(refusal) = staffing_refusal(self.staffing.as_ref()) {
            refusal
        } else if let Some(row) = row.filter(|r| r["state"] == "CANCELLED") {
            // Cancelled with neither a pid nor raw log content: kept from starting by the run's cancel (note (ii)), never
            // a refusal.
            Outcome::NotStarted {
                upstream: String::new(),
                cause: format!(
                    "attempt {} cancelled before start",
                    row["attempt_id"].as_str().unwrap_or_default()
                ),
            }
        } else if let Some(row) = row {
            let reason = row["failure_reason"]
                .as_str()
                .or(row["state"].as_str())
                .unwrap_or("")
                .to_owned();
            Outcome::RefusedBeforeStart {
                login: login_reason(&reason),
                reason,
            }
        } else {
            Outcome::NotStarted {
                upstream: self.upstream.clone(),
                cause: self.cause.clone(),
            }
        };
        let latch = if matches!(outcome, Outcome::RefusedBeforeStart { login: true, .. }) {
            self.prior_frames
                .iter()
                .find(|f| f.family == self.family && f.rule.tag == faults::Tag::Auth)
                .cloned()
        } else {
            None
        };
        let mut assertions = if ran {
            self.assertions.clone()
        } else {
            Vec::new()
        };
        if ran && pid.is_none() {
            assertions.push(Assertion::new(
                "pid_recorded",
                Class::ProductAction,
                Seen::Fails(format!(
                    "attempt {id} wrote its raw log {} but the product recorded no pid",
                    self.raw_file
                )),
            ));
        }
        // ADR-045 table row (a): a second Attempt that is not inside a fault cancel. Inside one, it follows a fault frame
        // the driver cited on an earlier attempt of this turn and the same CancelRun covers it (decision 6 fixture).
        let covered =
            matches!(&self.cancel, Some(Cancel::Fault(f)) if self.earlier.contains(&f.attempt));
        if !self.earlier.is_empty() {
            assertions.push(Assertion::new(
                "second_attempt",
                Class::ProductAction,
                if covered {
                    Seen::Holds
                } else {
                    Seen::Fails(format!(
                        "attempt {id} is attempt {} of the turn, outside any fault cancel",
                        self.earlier.len() + 1
                    ))
                },
            ));
        }
        // A started attempt the driver did not follow: a retry inside the fault cancel began after F, so what it would
        // show needs the agent's output after F (NOT_OBSERVED); any other one fails closed (row (a)).
        if !self.followed && ran {
            assertions.push(if covered {
                Assertion::new(
                    "followed",
                    Class::NeedsAgentOutputAfterF,
                    Seen::NotObserved(format!(
                        "attempt {id} began after the fault frame the run was cancelled on; not followed"
                    )),
                )
            } else {
                Assertion::new(
                    "followed",
                    Class::ProductAction,
                    Seen::Fails(format!(
                        "attempt {id} was not followed by the driver: no observation of its process or reads"
                    )),
                )
            });
        }
        if ran && self.cancel.is_some() && !matches!(self.cancel, Some(Cancel::AfterEnd(_))) {
            assertions.push(Assertion::new(
                "cancel_accepted",
                Class::ProductAction,
                if self.cancel_accepted == Some(true) {
                    Seen::Holds
                } else {
                    Seen::Fails("CancelRun acceptance was not observed".into())
                },
            ));
        }
        if ran && matches!(self.cancel, Some(Cancel::Controlled(_))) {
            let holds = row.is_some_and(|r| {
                r["state"] == "CANCELLED" && r["cancel_requested"].as_i64() == Some(1)
            });
            assertions.push(Assertion::new(
                "cancel_terminal",
                Class::ProductAction,
                if holds {
                    Seen::Holds
                } else {
                    Seen::Fails(
                        "controlled cancellation lacks CANCELLED with cancel_requested=1".into(),
                    )
                },
            ));
        }
        Turn {
            name: self.name.clone(),
            family: self.family,
            probe: self.probe,
            outcome,
            raw_log: self.raw_log,
            frames: self.frames.clone(),
            cancel: self.cancel.clone(),
            latch,
            same_agent_success: self.same_agent_success,
            assertions,
        }
    }
}
/// Whether an attempt ran (S2C-R-500): it has a pid, or its own raw log has content (`raw_log`). The one rule
/// [`TurnFacts::turn`], judge_check and cancel_turn decide by, for followed and unfollowed rows alike.
pub fn started(pid: Option<u32>, raw_log: bool) -> bool {
    pid.is_some() || raw_log
}
fn login_reason(reason: &str) -> bool {
    ["BLOCKED_AUTH", "BlockedAuth", "LoginMissing"]
        .iter()
        .any(|key| reason.contains(key))
}
/// Staffing is checked on every poll BEFORE waiting, even when no attempt row was ever created.
pub fn staffing_refusal(binding: Option<&Value>) -> Option<Outcome> {
    let binding = binding?;
    let blocked = binding["blocked_reason"].as_str().unwrap_or("");
    let missing = binding["missing_json"].as_str().unwrap_or("");
    let listed =
        serde_json::from_str::<Value>(missing).map_or(!missing.trim().is_empty(), |value| {
            match value {
                Value::Null => false,
                Value::Array(items) => !items.is_empty(),
                Value::Object(items) => !items.is_empty(),
                Value::String(text) => !text.is_empty(),
                _ => true,
            }
        });
    if !blocked.is_empty() || listed || binding["state"] == "BLOCKED" {
        Some(Outcome::RefusedBeforeStart {
            login: login_reason(blocked) || login_reason(missing),
            reason: format!(
                "role_bindings: state={}; {blocked}; {missing}",
                binding["state"]
            ),
        })
    } else {
        None
    }
}

/// One turn's facts from the per-attempt facts of its rows in order (S2C-R-400): each attempt knows the ids of the
/// earlier ones, and their tagged frames join its `prior_frames` (the latch a later refusal may follow). With no attempt
/// row the turn is `template` alone.
pub fn turn_attempts(template: TurnFacts, attempts: Vec<TurnFacts>) -> Vec<TurnFacts> {
    if attempts.is_empty() {
        return vec![template];
    }
    let mut earlier: Vec<String> = Vec::new();
    let mut frames: Vec<Fault> = Vec::new();
    attempts
        .into_iter()
        .map(|mut a| {
            a.earlier.clone_from(&earlier);
            a.prior_frames.extend(frames.iter().cloned());
            earlier.push(
                a.attempt
                    .as_ref()
                    .and_then(|r| r["attempt_id"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
            );
            frames.extend(a.frames.iter().cloned());
            a
        })
        .collect()
}

/// An attempt row the driver did not follow (its process, parts and reads were never observed): judged by its row, its
/// own raw log (`raw_file`, `raw_log`: whether it has content; judge_check reads it as for a followed row) and the
/// `followed` input of [`TurnFacts::turn`], never by another attempt's observations (S2C-R-400).
pub fn unfollowed(template: &TurnFacts, row: Value, raw_file: &str, raw_log: bool) -> TurnFacts {
    let mut facts = template.clone();
    facts.attempt = Some(row);
    facts.followed = false;
    facts.frames.clear();
    facts.raw_log = raw_log;
    raw_file.clone_into(&mut facts.raw_file);
    facts.assertions.clear();
    facts
}

/// First derive successful sessions from PASS, including a controlled CANCELLED turn; then rule (5) across turns.
/// No SETTLED shortcut and no self-contradiction against a turn's own session. Each element of `facts` is one turn's
/// attempts ([`turn_attempts`]); every attempt is judged and the turn's verdict is the worst (S2C-R-400).
pub fn judge_turns(facts: &[Vec<TurnFacts>]) -> Vec<Verdict> {
    let agent = |turn: &[TurnFacts]| turn.first().map(|f| f.agent.clone());
    let mut turns: Vec<Vec<Turn>> = facts
        .iter()
        .map(|t| t.iter().map(TurnFacts::turn).collect())
        .collect();
    let first = verdict::verdicts(&turns);
    for (i, attempts) in turns.iter_mut().enumerate() {
        let success = facts.iter().zip(&first).enumerate().any(|(j, (other, v))| {
            i != j && agent(other) == agent(&facts[i]) && v.status() == Status::Pass
        });
        for turn in attempts {
            turn.same_agent_success |= success;
        }
    }
    verdict::verdicts(&turns)
}

/// Observation of one native fault frame: eligible before any driver cancellation or product stop.
/// Both normal and cancel IO loops call this path; after-stop frames stay diagnostic.
pub fn fault_action(
    cancel: Option<&Cancel>,
    cancel_requested: bool,
    failure: Option<&str>,
    native_cancel: bool,
) -> bool {
    let stopped = native_cancel
        || failure.is_some_and(|r| r.starts_with("PROTOCOL_") || r.starts_with("DEADLINE_"));
    super::driver::fault_cancels_now(cancel.is_some(), stopped, cancel_requested)
}

/// F's received offset is in ONE file. For a sibling (or a fallback transport), only absence of any part is known.
pub fn no_part_before_fault(
    attempt: &str,
    log: &Path,
    parts: &[Part],
    fault: Option<&Fault>,
) -> bool {
    let Some(fault) = fault else {
        return false;
    };
    let same_file = fault
        .at
        .split(':')
        .next()
        .is_some_and(|file| log.file_name().is_some_and(|n| n == file));
    if fault.attempt != attempt || !same_file {
        return parts.is_empty();
    }
    // A second transport has its own offsets. Its presence prevents proving this turn had no pre-F part.
    if parts.iter().any(|p| {
        p.received_offset.is_some() && p.native_stream != super::driver::native_stream(fault.family)
    }) {
        return false;
    }
    // F's received offset: its frame's ordinal in its file, the line number `<file>:<line>@<byte>` cites less one
    // (observed_faults numbers every complete line, as the product's reader does; S2C2-FIX1-H-OFFSET), never the byte
    // position.
    fault
        .at
        .rsplit_once('@')
        .and_then(|(head, _)| head.rsplit_once(':'))
        .and_then(|(_, line)| line.parse::<u64>().ok())
        .and_then(|line| line.checked_sub(1))
        .is_some_and(|off| {
            !parts
                .iter()
                .any(|p| p.received_offset.is_some_and(|got| got < off))
        })
}

/// The raw result of the read-only group scan, always measured from CancelRun's original Instant.
#[derive(Debug, Clone, Copy)]
pub struct Cleanup {
    pub gone_after: Option<Duration>,
}
impl Cleanup {
    pub fn holds(self) -> bool {
        self.gone_after.is_some_and(|t| t <= super::driver::GONE)
    }
}

/// One read-only sample of a group against the original cancel clock: pending, cleared in time, or timed out.
pub fn cleanup_sample(elapsed: Duration, clear: bool) -> Option<Cleanup> {
    if elapsed > super::driver::GONE {
        Some(Cleanup { gone_after: None })
    } else if clear {
        Some(Cleanup {
            gone_after: Some(elapsed),
        })
    } else {
        None
    }
}

/// The exact composition used by judge_check and cancel_turn. IO never fills in a successful cleanup assertion.
pub fn turn_assertions(
    started: bool,
    cancel: Option<&Cancel>,
    checks: Vec<(&str, Class, Result<(), String>)>,
    reconnect: Option<&Value>,
    cleanup: Option<Cleanup>,
) -> Vec<Assertion> {
    if !started {
        return Vec::new();
    }
    let fault = matches!(cancel, Some(Cancel::Fault(_)));
    let other = matches!(cancel, Some(Cancel::Other(_)));
    let mut checks = checks;
    if matches!(cancel, Some(Cancel::Controlled(_))) {
        if !reconnect.is_some_and(|seen| seen["holds"] == true && seen["not_observed"] != true) {
            checks.push((
                "reconnect",
                Class::ProductAction,
                Err("the controlled cancel requires an observed reconnect".into()),
            ));
        }
    } else if let Some(seen) = reconnect
        && let Some(why) = super::driver::reconnect_failure(seen)
    {
        checks.push(("reconnect", Class::ProductAction, Err(why)));
    }
    if let Some(proof) = cleanup {
        checks.push((
            "left_after",
            Class::ProductAction,
            super::driver::left_after_holds(proof.holds()),
        ));
    }
    checks
        .into_iter()
        .map(|(name, class, result)| {
            let seen = match result {
                Ok(()) => Seen::Holds,
                Err(why) => super::driver::seen_of(false, &why, fault, other, class),
            };
            Assertion::new(name, class, seen)
        })
        .collect()
}

/// The final lifecycle composition used by main: an uncleared process or failed shutdown both override PASS/BLOCKED;
/// `stopped` is the host's shutdown result, `None` when no host was started (S2C-R-305).
pub fn finalize_check(
    mut value: Value,
    stopped: Option<bool>,
    cleared: bool,
) -> (Value, super::driver::WorldFate) {
    let fate = super::driver::world_fate(stopped, cleared);
    if !value["observations"].is_object() {
        value["observations"] = json!({});
    }
    if let super::driver::WorldFate::Keep { because } = &fate {
        let detail = value["detail"].as_str().unwrap_or("");
        value["detail"] = json!(format!("{detail}; {because}"));
        value["status"] = json!("FAIL");
        value["observations"]["world_removed"] = json!(false);
        value["observations"]["world_kept_because"] = json!(because);
    }
    (value, fate)
}

#[cfg(test)]
mod tests;
