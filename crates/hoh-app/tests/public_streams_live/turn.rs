//! DC-S2C-TURN: IO collects facts; these pure compositions are the only path to per-turn and check verdicts.
use super::faults::{self, Family};
use super::judge::Part;
use super::verdict::{
    self, Assertion, Cancel, Class, End, Fault, Outcome, Probe, Seen, Status, Turn, Verdict,
};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct TurnFacts {
    pub name: String,
    pub agent: String,
    pub family: Family,
    pub probe: Probe,
    pub staffing: Option<Value>,
    pub attempts: Vec<Value>,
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
            attempts: Vec::new(),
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
        let row = self.attempts.last();
        let pid = row
            .and_then(|r| r["pid"].as_u64())
            .and_then(|p| u32::try_from(p).ok());
        let outcome = if let Some(pid) = pid {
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
        let mut assertions = if pid.is_some() {
            self.assertions.clone()
        } else {
            Vec::new()
        };
        if pid.is_some()
            && self.cancel.is_some()
            && !matches!(self.cancel, Some(Cancel::AfterEnd(_)))
        {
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
        if pid.is_some() && matches!(self.cancel, Some(Cancel::Controlled(_))) {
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

/// First derive successful sessions from PASS, including a controlled CANCELLED turn; then rule (5) across turns.
/// No SETTLED shortcut and no self-contradiction against a turn's own session.
pub fn judge_turns(facts: &[TurnFacts]) -> Vec<Verdict> {
    let mut turns: Vec<_> = facts.iter().map(TurnFacts::turn).collect();
    let first = verdict::verdicts(&turns);
    for (i, turn) in turns.iter_mut().enumerate() {
        turn.same_agent_success |= facts.iter().zip(&first).enumerate().any(|(j, (other, v))| {
            i != j && other.agent == facts[i].agent && v.status == Status::Pass
        });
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

/// F's byte offset is in ONE file. For a sibling (or a fallback transport), only absence of any part is known.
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
    // A second transport has its own byte space. Its presence prevents proving this turn had no pre-F part.
    if parts.iter().any(|p| {
        p.received_offset.is_some() && p.native_stream != super::driver::native_stream(fault.family)
    }) {
        return false;
    }
    fault
        .at
        .rsplit('@')
        .next()
        .and_then(|s| s.parse::<u64>().ok())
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

/// The final lifecycle composition used by main: an uncleared process or failed shutdown both override PASS/BLOCKED.
pub fn finalize_check(
    mut value: Value,
    stopped: bool,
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
