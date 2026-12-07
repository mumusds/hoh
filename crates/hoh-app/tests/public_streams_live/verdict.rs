//! DC-S2-VERDICT (ADR-045 decision 0) as code: `verdict(inputs) -> (status, reasons)`, a pure function over the closed
//! input set (V1) evaluated by the ordered first-match table (a)-(g) (V2), with the usage notes (i)-(iv). Nothing else
//! in the driver decides a turn's BLOCKED or FAIL: an assertion that does not hold is only an input (row (a) or (e)).
//!
//! A turn PASSES only when there is nothing for the table to judge: it started, every assertion holds, no tagged frame,
//! no fault cancel, no auth conclusion of any side. Check-level prerequisites (no snapshot, `NOT_REGISTERED`, no
//! snapshot block, root, v0.1, `MODIFIED`, a candidate mismatch, a change during the check) are decided before this
//! function by adapter-live.sh (note (i)); row (f) is the doctor row, which adapter-live.sh evaluates over doctor_live's
//! observations (decision 7 (e)), so no turn input reaches it here.

#![allow(dead_code)]

use super::faults::{Family, Rule, Tag, Terminal, allowed};

/// The run-before login-status probe's conclusion by the test-side rule (scripts/product/live_login_status.py).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Missing,
    LoggedIn,
    Unknown,
}

/// A tagged fault frame, matched by the rule table before any stop (DC-S2-EVIDENCE (2)), with where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub family: Family,
    pub rule: Rule,
    /// The attempt (or doctor turn) whose raw log holds it.
    pub attempt: String,
    /// `<file>:<line>@<offset>`.
    pub at: String,
}

impl Fault {
    fn cite(&self) -> String {
        format!(
            "{} frame {} ({}) of {} at {}",
            self.rule.tag.as_str(),
            self.rule.id,
            self.family.agent(),
            self.attempt,
            self.at
        )
    }
}

/// The product's outcome of a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Refused before it started (no pid, no raw log); `login` when the refusal is the product's login refusal
    /// (LoginMissing / BlockedAuth / BLOCKED_AUTH).
    RefusedBeforeStart { reason: String, login: bool },
    /// Never started because an upstream turn did not give it its start (note (ii)).
    NotStarted { upstream: String, cause: String },
    /// Started with a pid; its terminal state, if it reached one.
    Started { pid: u32, terminal: Option<End> },
}

/// A terminal state and its failure reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Settled,
    Cancelled,
    Failed(String),
}

impl End {
    fn terminal(&self) -> Terminal<'_> {
        match self {
            End::Settled => Terminal::Settled,
            End::Cancelled => Terminal::Cancelled,
            End::Failed(why) => Terminal::Failed(why),
        }
    }
}

/// Why the driver cancelled the run a turn belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cancel {
    /// On a fault frame: F (DC-S2-EVIDENCE (6)); it covers every turn of the run the same CancelRun cancelled.
    Fault(Fault),
    /// For another reason (the controlled cancel turn's own cancel, the first round closed, another turn's FAIL).
    Other(String),
    /// Other-reason cancellation with the controlled turn's observed tool/detach and cancel record.
    Controlled(String),
    /// The normal run's closing CancelRun was issued after this attempt's observed terminal.
    AfterEnd(String),
}

/// An assertion's class by whose output it needs (DC-S2-EVIDENCE (4')).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    ProductAction,
    NeedsAgentOutputAfterF,
    PreFFact,
}

/// What was observed of an assertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    Holds,
    Fails(String),
    /// Not observable: the agent output it needs never came (an observation state, never a verdict; note (iii)).
    NotObserved(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assertion {
    pub name: String,
    pub class: Class,
    pub seen: Seen,
}

impl Assertion {
    pub fn new(name: &str, class: Class, seen: Seen) -> Assertion {
        Assertion {
            name: name.to_owned(),
            class,
            seen,
        }
    }
}

/// The closed input set of one turn (V1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// The turn's name in the verdict (`claude`, `codex`, `pi`, `cancel`).
    pub name: String,
    pub family: Family,
    pub probe: Probe,
    pub outcome: Outcome,
    pub raw_log: bool,
    /// Tagged frames of this turn's own raw log, read before any stop.
    pub frames: Vec<Fault>,
    /// The driver's cancel covering this turn, if any.
    pub cancel: Option<Cancel>,
    /// An auth frame of the same agent cited earlier in this check whose latch the product's refusal follows
    /// (agents.rs:1123-1127; S2D-F-200's second path).
    pub latch: Option<Fault>,
    /// The same agent has a successful live session elsewhere in this check (the contradiction rule (5)).
    pub same_agent_success: bool,
    pub assertions: Vec<Assertion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Blocked,
    Fail,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pass => "PASS",
            Status::Blocked => "BLOCKED",
            Status::Fail => "FAIL",
        }
    }
}

/// The table's row that decided, `pass` when there was nothing to judge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Pass,
    A,
    B,
    C,
    D,
    E,
    G,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub status: Status,
    pub row: Row,
    pub reasons: Vec<String>,
}

fn decided(status: Status, row: Row, reasons: Vec<String>) -> Verdict {
    Verdict {
        status,
        row,
        reasons,
    }
}

/// The product's conclusion about the turn's login, if it gave one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Conclusion {
    /// `missing`: BLOCKED_AUTH, or a login refusal before start.
    Missing,
    /// Another failure (a non-`missing` conclusion).
    Other(String),
}

fn conclusion(turn: &Turn) -> Option<Conclusion> {
    match &turn.outcome {
        Outcome::RefusedBeforeStart { login: true, .. } => Some(Conclusion::Missing),
        Outcome::RefusedBeforeStart { reason, .. } => Some(Conclusion::Other(reason.clone())),
        Outcome::Started {
            terminal: Some(End::Failed(why)),
            ..
        } if why == "BLOCKED_AUTH" => Some(Conclusion::Missing),
        Outcome::Started {
            terminal: Some(End::Failed(why)),
            ..
        } => Some(Conclusion::Other(why.clone())),
        _ => None,
    }
}

/// The fault cancel covering `turn`, if any.
fn fault_cancel(turn: &Turn) -> Option<&Fault> {
    match &turn.cancel {
        Some(Cancel::Fault(f)) => Some(f),
        _ => None,
    }
}

/// The verdict of one turn. `upstream` gives the verdict of the turn a `NotStarted` one waited for (the cascade).
pub fn verdict(turn: &Turn, upstream: Option<&Verdict>) -> Verdict {
    let fault = fault_cancel(turn);
    let auth_frames: Vec<&Fault> = turn
        .frames
        .iter()
        .chain(turn.latch.iter())
        .filter(|f| f.family == turn.family && f.rule.tag == Tag::Auth)
        .collect();
    let conclusion = conclusion(turn);
    let end = match &turn.outcome {
        Outcome::Started {
            terminal: Some(end),
            ..
        } => Some(end),
        _ => None,
    };
    // A successful controlled cancellation keeps CANCELLED. Other/deadline cancellation, a bare Cancelled,
    // or no terminal remains row (g); no synthetic Settled outcome is manufactured by the caller.
    let successful_end = matches!(
        (&turn.outcome, &turn.cancel),
        (
            Outcome::Started {
                terminal: Some(End::Settled),
                ..
            },
            None | Some(Cancel::AfterEnd(_))
        ) | (
            Outcome::Started {
                terminal: Some(End::Cancelled),
                ..
            },
            Some(Cancel::Controlled(_))
        )
    );
    if successful_end
        && turn.assertions.iter().all(|a| a.seen == Seen::Holds)
        && turn.frames.is_empty()
        && auth_frames.is_empty()
        && fault.is_none()
        && conclusion.is_none()
        && turn.probe != Probe::Missing
    {
        return decided(Status::Pass, Row::Pass, Vec::new());
    }
    // (a) a product-action or pre-F assertion that does not hold. Without a fault cancel there is no F: every fact is
    // before it and is judged as it is (DC-S2-EVIDENCE (6)), except what a non-fault cancel left unobserved (note iii).
    let failing: Vec<String> = turn
        .assertions
        .iter()
        .filter(|a| match (&a.seen, a.class) {
            (Seen::Holds, _) => false,
            (_, Class::ProductAction | Class::PreFFact) => true,
            // Row (a) keys this class on the fault, not on any cancel (P1 OTHER_CANCEL_FAILS).
            (Seen::Fails(_), Class::NeedsAgentOutputAfterF) => fault.is_none(),
            (Seen::NotObserved(_), Class::NeedsAgentOutputAfterF) => false,
        })
        .map(|a| match &a.seen {
            Seen::Fails(why) => format!("{}: {why}", a.name),
            Seen::NotObserved(why) => format!("{}: NOT_OBSERVED ({why})", a.name),
            Seen::Holds => a.name.clone(),
        })
        .collect();
    if !failing.is_empty() {
        return decided(Status::Fail, Row::A, failing);
    }
    // (b) misclassified or contradicted auth conclusions; the contradiction rule (5) on every auth conclusion (iv).
    let auth_evidence = !auth_frames.is_empty() || turn.probe == Probe::Missing;
    if auth_evidence && let Some(Conclusion::Other(why)) = &conclusion {
        let cited: Vec<String> = auth_frames.iter().map(|f| f.cite()).collect();
        return decided(
            Status::Fail,
            Row::B,
            vec![format!(
                "auth_misclassified: {why} with {}",
                if cited.is_empty() {
                    "the probe's MISSING".to_owned()
                } else {
                    cited.join(", ")
                }
            )],
        );
    }
    if conclusion == Some(Conclusion::Missing)
        && turn.probe == Probe::LoggedIn
        && auth_frames.is_empty()
    {
        return decided(
            Status::Fail,
            Row::B,
            vec![
                "missing_contradicted: missing with the probe LOGGED_IN and no auth frame"
                    .to_owned(),
            ],
        );
    }
    let auth_conclusion = auth_evidence || conclusion == Some(Conclusion::Missing);
    // The turn's own observed success contradicts a missing probe/conclusion too; cross-turn success is supplied
    // only by judge_turns' PASS set. A controlled cancellation keeps its real Cancelled terminal here.
    let own_success = successful_end;
    if auth_conclusion && (turn.same_agent_success || own_success) {
        return decided(
            Status::Fail,
            Row::B,
            vec![format!(
                "missing_contradicted: an auth conclusion on {} with a successful live session of it in this check",
                turn.family.agent()
            )],
        );
    }
    // (c) a quota/service frame with a terminal outside the family's allowed table.
    for frame in turn.frames.iter().filter(|f| f.rule.tag != Tag::Auth) {
        if let Some(end) = end
            && !allowed(frame.family, frame.rule, end.terminal())
        {
            let mut why = format!("{} with failure_reason {end:?}", frame.cite());
            if conclusion == Some(Conclusion::Missing) {
                why.push_str(" (missing_on_quota_frame)");
            }
            return decided(Status::Fail, Row::C, vec![why]);
        }
    }
    // (d) a login refusal before start, backed by the probe's MISSING or a cited auth frame's latch; and its cascade.
    if let Outcome::RefusedBeforeStart {
        login: true,
        reason,
    } = &turn.outcome
        && !turn.raw_log
    {
        if turn.probe == Probe::Missing {
            return decided(
                Status::Blocked,
                Row::D,
                vec![format!(
                    "{reason}: login-status/{}.json MISSING",
                    turn.family.agent()
                )],
            );
        }
        if let Some(latch) = turn
            .latch
            .as_ref()
            .filter(|f| f.family == turn.family && f.rule.tag == Tag::Auth)
        {
            return decided(
                Status::Blocked,
                Row::D,
                vec![format!("{reason}: the latch of {}", latch.cite())],
            );
        }
    }
    if let Outcome::NotStarted { upstream: up, .. } = &turn.outcome
        && let Some(v) = upstream
        && v.row == Row::D
    {
        let mut reasons = vec![format!("not started: {up} BLOCKED (d)")];
        reasons.extend(v.reasons.iter().cloned());
        return decided(Status::Blocked, Row::D, reasons);
    }
    // (e) an assertion that needs the agent's output after a fault cancel, the frame's rule matched and the terminal
    // allowed; a turn the same fault cancel kept from starting with it (note ii, item (6)).
    if let Some(f) = fault {
        // A sibling is judged by its own frames, never by the faulting agent's rule (P1).
        // No frame of its own may only end Cancelled; one with frames uses those frames' rules.
        let terminal_allowed = match &turn.outcome {
            Outcome::Started { terminal, .. } => match terminal {
                Some(end) if turn.frames.is_empty() => matches!(end, End::Cancelled),
                Some(end) => turn
                    .frames
                    .iter()
                    .any(|frame| allowed(frame.family, frame.rule, end.terminal())),
                None => false,
            },
            Outcome::NotStarted { .. } => true,
            Outcome::RefusedBeforeStart { .. } => false,
        };
        let needs: Vec<String> = turn
            .assertions
            .iter()
            .filter(|a| a.class == Class::NeedsAgentOutputAfterF && a.seen != Seen::Holds)
            .map(|a| a.name.clone())
            .collect();
        let not_started = matches!(turn.outcome, Outcome::NotStarted { .. });
        if terminal_allowed && (!needs.is_empty() || not_started) {
            let mut reasons = vec![format!("after {}", f.cite())];
            reasons.extend(needs);
            return decided(Status::Blocked, Row::E, reasons);
        }
    }
    // (g) the default: fail closed, with the notation of notes (ii) and (iii).
    let reason = match (&turn.outcome, &turn.cancel) {
        (Outcome::NotStarted { upstream, cause }, _) => {
            format!("turn_not_started (upstream={upstream}, cause={cause})")
        }
        (Outcome::Started { .. }, Some(Cancel::Other(why))) => {
            format!("turn_not_observed: cancelled by the driver ({why})")
        }
        _ => "unknown_case".to_owned(),
    };
    decided(Status::Fail, Row::G, vec![reason])
}

/// The verdicts of a check's turns, each `NotStarted` one after the turn it waited for (the cascade, S2D-F-200).
pub fn verdicts(turns: &[Turn]) -> Vec<Verdict> {
    let mut out: Vec<Option<Verdict>> = vec![None; turns.len()];
    // Up to as many passes as turns: an upstream is judged before what waited for it.
    for _ in 0..=turns.len() {
        for (i, turn) in turns.iter().enumerate() {
            if out[i].is_some() {
                continue;
            }
            let upstream = match &turn.outcome {
                Outcome::NotStarted { upstream, .. } => {
                    match turns.iter().position(|t| &t.name == upstream) {
                        Some(j) if j != i => match &out[j] {
                            Some(v) => Some(v.clone()),
                            None => continue,
                        },
                        _ => None,
                    }
                }
                _ => None,
            };
            out[i] = Some(verdict(turn, upstream.as_ref()));
        }
    }
    out.into_iter()
        .zip(turns)
        .map(|(v, t)| {
            v.unwrap_or_else(|| {
                decided(
                    Status::Fail,
                    Row::G,
                    vec![format!(
                        "turn_not_started ({}: a cycle of upstreams)",
                        t.name
                    )],
                )
            })
        })
        .collect()
}

/// The row's status from its fields (ADR-043:167; decision 6 "四个字段混合时"): any FAIL is FAIL, all PASS is PASS,
/// else BLOCKED.
pub fn row(fields: &[Status]) -> Status {
    if fields.contains(&Status::Fail) || fields.is_empty() {
        Status::Fail
    } else if fields.iter().all(|s| *s == Status::Pass) {
        Status::Pass
    } else {
        Status::Blocked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(family: Family, id: &'static str, tag: Tag) -> Fault {
        Fault {
            family,
            rule: Rule { id, tag },
            attempt: "A1".to_owned(),
            at: "stdout.jsonl:4@100".to_owned(),
        }
    }

    fn quota() -> Fault {
        frame(Family::Claude, "claude.assistant.rate_limit", Tag::Quota)
    }

    fn auth() -> Fault {
        frame(
            Family::Claude,
            "claude.assistant.authentication_failed",
            Tag::Auth,
        )
    }

    fn holds(name: &str, class: Class) -> Assertion {
        Assertion::new(name, class, Seen::Holds)
    }

    /// A claude turn that settled with every assertion holding and the probe LOGGED_IN.
    fn passing() -> Turn {
        Turn {
            name: "claude".to_owned(),
            family: Family::Claude,
            probe: Probe::LoggedIn,
            outcome: Outcome::Started {
                pid: 42,
                terminal: Some(End::Settled),
            },
            raw_log: true,
            frames: Vec::new(),
            cancel: None,
            latch: None,
            same_agent_success: false,
            assertions: vec![
                holds("tool_pairs", Class::PreFFact),
                holds("cancel_ladder", Class::ProductAction),
                holds("reply_marker", Class::NeedsAgentOutputAfterF),
            ],
        }
    }

    /// A claude turn with a quota frame, the run cancelled on it, the terminal Cancelled and its reply never seen.
    fn quota_cancelled() -> Turn {
        let mut t = passing();
        t.frames = vec![quota()];
        t.cancel = Some(Cancel::Fault(quota()));
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Cancelled),
        };
        t.assertions[2].seen = Seen::NotObserved("no reply after F".to_owned());
        t
    }

    /// A claude turn the product refused before start for its login.
    fn refused() -> Turn {
        let mut t = passing();
        t.outcome = Outcome::RefusedBeforeStart {
            reason: "LoginMissing".to_owned(),
            login: true,
        };
        t.raw_log = false;
        t.assertions.clear();
        t
    }

    #[test]
    fn verdict_pass_when_nothing_is_left_to_judge() {
        let v = verdict(&passing(), None);
        assert_eq!((v.status, v.row), (Status::Pass, Row::Pass), "{v:?}");
    }

    #[test]
    fn verdict_row_a_a_product_action_or_pre_f_assertion_that_fails_is_fail() {
        for at in [0, 1] {
            let mut t = quota_cancelled();
            t.assertions[at].seen = Seen::Fails("broken".to_owned());
            let v = verdict(&t, None);
            assert_eq!((v.status, v.row), (Status::Fail, Row::A), "{at}: {v:?}");
            assert!(v.reasons[0].ends_with(": broken"), "{v:?}");
        }
        // A product action left unobserved (no process sample, a prefix never read before the end) is not a hold.
        let mut t = passing();
        t.assertions[1].seen = Seen::NotObserved("no sample".to_owned());
        assert_eq!(verdict(&t, None).row, Row::A);
        // (a) comes before (e): a quota-cancelled turn that left a tool group behind is FAIL, not BLOCKED (S2D-R-550).
        let mut t = quota_cancelled();
        t.assertions[1].seen = Seen::Fails("tool group alive after 16 s".to_owned());
        assert_eq!(verdict(&t, None).status, Status::Fail);
        // Without any F, an assertion on the agent's output is judged as it is.
        let mut t = passing();
        t.assertions[2].seen = Seen::Fails("no reply marker".to_owned());
        assert_eq!(verdict(&t, None).row, Row::A);
    }

    #[test]
    fn verdict_row_b_auth_evidence_with_a_non_missing_conclusion_is_auth_misclassified() {
        // An auth frame, the product's is_error.
        let mut t = passing();
        t.frames = vec![auth()];
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Failed("is_error".to_owned())),
        };
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::B), "{v:?}");
        assert!(v.reasons[0].starts_with("auth_misclassified"), "{v:?}");
        // The probe's MISSING, the product's TRANSIENT_EXTERNAL.
        let mut t = passing();
        t.probe = Probe::Missing;
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Failed("TRANSIENT_EXTERNAL".to_owned())),
        };
        let v = verdict(&t, None);
        assert!(v.reasons[0].starts_with("auth_misclassified"), "{v:?}");
    }

    #[test]
    fn verdict_row_b_missing_with_the_probe_logged_in_and_no_auth_frame_is_missing_contradicted() {
        let mut t = passing();
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Failed("BLOCKED_AUTH".to_owned())),
        };
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::B), "{v:?}");
        assert!(v.reasons[0].starts_with("missing_contradicted"), "{v:?}");
        // A login refusal before start, LOGGED_IN, no frame: (b) before (d) (S2D-F-200).
        let v = verdict(&refused(), None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::B), "{v:?}");
    }

    #[test]
    fn verdict_row_b_the_contradiction_rule_covers_every_auth_conclusion_including_the_drivers() {
        // LOGGED_IN, an auth frame in the turn, the driver's own cancel on it, and a successful session of the same
        // agent elsewhere in this check: missing_contradicted (S2D-F-209, note iv).
        let mut t = passing();
        t.frames = vec![auth()];
        t.cancel = Some(Cancel::Fault(auth()));
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Cancelled),
        };
        t.assertions[2].seen = Seen::NotObserved("no reply after F".to_owned());
        t.same_agent_success = true;
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::B), "{v:?}");
        assert!(v.reasons[0].starts_with("missing_contradicted"), "{v:?}");
        // The same turn without that success is (e) BLOCKED.
        t.same_agent_success = false;
        assert_eq!(verdict(&t, None).row, Row::E);
        // It never applies to quota or service conclusions (rule (5)).
        let mut t = quota_cancelled();
        t.same_agent_success = true;
        assert_eq!(verdict(&t, None).row, Row::E);
    }

    #[test]
    fn verdict_row_c_a_quota_or_service_frame_with_a_terminal_outside_the_allowed_table_is_fail() {
        for terminal in [
            End::Settled,
            End::Failed("PROTOCOL_INCOMPLETE".to_owned()),
            End::Failed("DEADLINE_EXCEEDED".to_owned()),
            End::Failed("TRANSIENT_EXTERNAL".to_owned()),
        ] {
            let mut t = quota_cancelled();
            t.outcome = Outcome::Started {
                pid: 42,
                terminal: Some(terminal.clone()),
            };
            let v = verdict(&t, None);
            assert_eq!(
                (v.status, v.row),
                (Status::Fail, Row::C),
                "{terminal:?}: {v:?}"
            );
        }
        // The family's own terminal is allowed: is_error for claude's quota.
        let mut t = quota_cancelled();
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Failed("is_error".to_owned())),
        };
        assert_eq!(verdict(&t, None).row, Row::E);
    }

    #[test]
    fn verdict_row_d_a_login_refusal_with_the_probe_missing_or_a_cited_latch_is_blocked_and_cascades()
     {
        let mut t = refused();
        t.probe = Probe::Missing;
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Blocked, Row::D), "{v:?}");
        assert!(
            v.reasons[0].contains("login-status/claude.json MISSING"),
            "{v:?}"
        );
        // The latch of an auth frame cited earlier in this check (the cancel turn after a normal turn's auth frame).
        let mut t = refused();
        t.latch = Some(auth());
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Blocked, Row::D), "{v:?}");
        assert!(v.reasons[0].contains("authentication_failed"), "{v:?}");
        // The cascade: a turn that waited for it is BLOCKED by it.
        let waited = Turn {
            name: "pi".to_owned(),
            family: Family::Pi,
            probe: Probe::LoggedIn,
            outcome: Outcome::NotStarted {
                upstream: "claude".to_owned(),
                cause: "refused before start".to_owned(),
            },
            raw_log: false,
            frames: Vec::new(),
            cancel: None,
            latch: None,
            same_agent_success: false,
            assertions: Vec::new(),
        };
        let mut upstream = refused();
        upstream.probe = Probe::Missing;
        let all = verdicts(&[waited.clone(), upstream]);
        assert_eq!(
            (all[0].status, all[0].row),
            (Status::Blocked, Row::D),
            "{all:?}"
        );
        // With the probe UNKNOWN and no frame the refusal is (g): no evidence, no BLOCKED.
        let mut t = refused();
        t.probe = Probe::Unknown;
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");
        // And what waited for that one is not BLOCKED either: turn_not_started.
        let mut unknown = refused();
        unknown.probe = Probe::Unknown;
        let all = verdicts(&[waited, unknown]);
        assert_eq!(
            (all[0].status, all[0].row),
            (Status::Fail, Row::G),
            "{all:?}"
        );
        assert!(all[0].reasons[0].starts_with("turn_not_started"), "{all:?}");
    }

    #[test]
    fn verdict_row_e_agent_output_after_a_fault_cancel_is_blocked_for_the_turn_and_its_siblings() {
        let v = verdict(&quota_cancelled(), None);
        assert_eq!((v.status, v.row), (Status::Blocked, Row::E), "{v:?}");
        assert!(v.reasons[0].contains("rate_limit"), "{v:?}");
        // A sibling QA turn cancelled by the same CancelRun, with no frame of its own (DC-S2-EVIDENCE (6)).
        let mut sibling = quota_cancelled();
        sibling.name = "pi".to_owned();
        sibling.family = Family::Pi;
        sibling.frames.clear();
        let v = verdict(&sibling, None);
        assert_eq!((v.status, v.row), (Status::Blocked, Row::E), "{v:?}");
        // The same sibling whose product action fails is FAIL (a).
        sibling.assertions[1].seen = Seen::Fails("open tool part marked complete".to_owned());
        assert_eq!(verdict(&sibling, None).row, Row::A);
        // A turn the same fault cancel kept from starting (note ii).
        let mut later = quota_cancelled();
        later.name = "codex".to_owned();
        later.family = Family::CodexAppServer;
        later.frames.clear();
        later.outcome = Outcome::NotStarted {
            upstream: "claude".to_owned(),
            cause: "cancelled on a quota frame".to_owned(),
        };
        later.assertions.clear();
        assert_eq!(verdict(&later, None).row, Row::E);
    }

    #[test]
    fn verdict_row_g_the_default_is_fail_unknown_case() {
        // The product says BLOCKED_AUTH, the probe UNKNOWN, no frame at all: no evidence for anything.
        let mut t = passing();
        t.probe = Probe::Unknown;
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Failed("BLOCKED_AUTH".to_owned())),
        };
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");
        assert_eq!(v.reasons, vec!["unknown_case".to_owned()]);
        // A quota conclusion without a quota frame is unknown too (its terminal is not evidence).
        let mut t = passing();
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Failed("is_error".to_owned())),
        };
        assert_eq!(verdict(&t, None).reasons, vec!["unknown_case".to_owned()]);
    }

    #[test]
    fn verdict_note_iii_a_non_fault_cancel_leaves_turn_not_observed_and_fail() {
        // The QA turn still running when the driver cancelled the run because the Reviewer had already FAILED.
        let mut t = passing();
        t.cancel = Some(Cancel::Other("codex FAILED".to_owned()));
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Cancelled),
        };
        t.assertions[2].seen = Seen::NotObserved("cancelled before its reply".to_owned());
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");
        assert!(v.reasons[0].starts_with("turn_not_observed"), "{v:?}");
    }

    #[test]
    fn verdict_note_ii_a_turn_that_never_started_without_a_blocked_upstream_is_turn_not_started() {
        let t = Turn {
            name: "codex".to_owned(),
            family: Family::CodexAppServer,
            probe: Probe::LoggedIn,
            outcome: Outcome::NotStarted {
                upstream: "claude".to_owned(),
                cause: "no candidate".to_owned(),
            },
            raw_log: false,
            frames: Vec::new(),
            cancel: None,
            latch: None,
            same_agent_success: false,
            assertions: Vec::new(),
        };
        let v = verdict(
            &t,
            Some(&decided(Status::Fail, Row::A, vec!["x".to_owned()])),
        );
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");
        assert_eq!(
            v.reasons,
            vec!["turn_not_started (upstream=claude, cause=no candidate)".to_owned()]
        );
    }

    #[test]
    fn verdict_the_probe_missing_against_a_settled_turn_is_contradicted() {
        // The test-side rule said MISSING but the turn ran: the success contradicts that auth conclusion (rule 5).
        let mut t = passing();
        t.probe = Probe::Missing;
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::B), "{v:?}");
    }

    #[test]
    fn verdict_the_rows_fields_mix_fail_over_blocked_over_pass() {
        use Status::*;
        assert_eq!(row(&[Pass, Pass, Pass, Pass]), Pass);
        assert_eq!(row(&[Pass, Blocked, Pass, Pass]), Blocked);
        assert_eq!(row(&[Fail, Blocked, Pass, Pass]), Fail);
        assert_eq!(row(&[]), Fail);
    }

    /// S2C-R-100 / R-200 and reviewer probes RA-P1 / P1: PASS only with `Some(Settled)` and no cancel.
    /// A LOOP-deadline cancel, a bare `Cancelled`, or no terminal is table (g) FAIL; the deadline is cited.
    #[test]
    fn verdict_pass_requires_settled_and_no_cancel_ra_p1_and_p1() {
        let mut deadline = passing();
        deadline.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Cancelled),
        };
        deadline.cancel = Some(Cancel::Other("no cancel trigger within 3600 s".to_owned()));
        let v = verdict(&deadline, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");
        assert!(
            v.reasons[0].contains("no cancel trigger within 3600 s"),
            "{v:?}"
        );

        let mut bare = passing();
        bare.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Cancelled),
        };
        let v = verdict(&bare, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");

        let mut none = passing();
        none.outcome = Outcome::Started {
            pid: 42,
            terminal: None,
        };
        none.cancel = Some(Cancel::Other("no cancel trigger within 3600 s".to_owned()));
        let v = verdict(&none, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");
        assert!(
            v.reasons[0].contains("no cancel trigger within 3600 s"),
            "{v:?}"
        );

        let mut open = passing();
        open.outcome = Outcome::Started {
            pid: 42,
            terminal: None,
        };
        let v = verdict(&open, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");

        // Already row (g); the probe records it so a later PASS shortcut cannot swallow it.
        let mut failed = passing();
        failed.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Failed("PROTOCOL_INCOMPLETE".to_owned())),
        };
        let v = verdict(&failed, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");
        assert_eq!(v.reasons, vec!["unknown_case".to_owned()]);
    }

    /// P1 SIBLING_FAILED_PERM / SIBLING_UNBACKED_AUTH: a sibling is judged by its own frames.
    /// No frame of its own may only end Cancelled; a Failed terminal is not row (e).
    #[test]
    fn verdict_row_e_judges_a_sibling_by_its_own_frames_p1() {
        let mut perm = quota_cancelled();
        perm.name = "pi".to_owned();
        perm.family = Family::Pi;
        perm.frames.clear();
        perm.outcome = Outcome::Started {
            pid: 99,
            terminal: Some(End::Failed("PERMANENT_EXTERNAL".to_owned())),
        };
        let v = verdict(&perm, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");

        let mut unbacked = passing();
        unbacked.name = "pi".to_owned();
        unbacked.family = Family::Pi;
        unbacked.probe = Probe::Unknown;
        unbacked.cancel = Some(Cancel::Fault(auth()));
        unbacked.outcome = Outcome::Started {
            pid: 99,
            terminal: Some(End::Failed("BLOCKED_AUTH".to_owned())),
        };
        unbacked.assertions[2].seen = Seen::NotObserved("no reply".to_owned());
        let v = verdict(&unbacked, None);
        assert_ne!(v.row, Row::E, "{v:?}");
        assert_eq!(v.status, Status::Fail, "{v:?}");

        // Own quota frame, not the faulting agent's auth rule: is_error is allowed for that frame.
        let mut own = quota_cancelled();
        own.cancel = Some(Cancel::Fault(auth()));
        own.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Failed("is_error".to_owned())),
        };
        assert_eq!(verdict(&own, None).row, Row::E, "{own:?}");
    }

    /// P1 OTHER_CANCEL_FAILS: row (a) keys NeedsAgentOutputAfterF on the fault, not on any cancel.
    #[test]
    fn verdict_row_a_a_failed_reply_under_a_non_fault_cancel_is_fail_p1() {
        let mut t = passing();
        t.cancel = Some(Cancel::Other("codex FAILED".to_owned()));
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Cancelled),
        };
        t.assertions[2].seen = Seen::Fails("wrong reply text".to_owned());
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::A), "{v:?}");
        assert!(v.reasons[0].contains("wrong reply text"), "{v:?}");
    }

    /// P1 CASCADE_MISMATCH: the lookup is Turn.name. The role "developer" does not hit a turn named "claude".
    #[test]
    fn verdict_cascade_matches_the_agent_name_not_the_role_p1() {
        let mut dev = refused();
        dev.name = "claude".to_owned();
        dev.probe = Probe::Missing;
        let waiter = |upstream: &str| Turn {
            name: "pi".to_owned(),
            family: Family::Pi,
            probe: Probe::LoggedIn,
            outcome: Outcome::NotStarted {
                upstream: upstream.to_owned(),
                cause: "no qa attempt".to_owned(),
            },
            raw_log: false,
            frames: Vec::new(),
            cancel: None,
            latch: None,
            same_agent_success: false,
            assertions: Vec::new(),
        };
        let missed = verdicts(&[dev.clone(), waiter("developer")]);
        assert_eq!(
            (missed[1].status, missed[1].row),
            (Status::Fail, Row::G),
            "{missed:?}"
        );
        assert!(
            missed[1].reasons[0].starts_with("turn_not_started"),
            "{missed:?}"
        );
        let hit = verdicts(&[dev, waiter("claude")]);
        assert_eq!(
            (hit[1].status, hit[1].row),
            (Status::Blocked, Row::D),
            "{hit:?}"
        );
    }

    /// S2C-R-205: BLOCKED_AUTH on a quota frame with the probe UNKNOWN is (c) `missing_on_quota_frame`, not (e).
    #[test]
    fn verdict_row_c_missing_on_a_quota_frame_is_fail() {
        let mut t = quota_cancelled();
        t.probe = Probe::Unknown;
        t.outcome = Outcome::Started {
            pid: 42,
            terminal: Some(End::Failed("BLOCKED_AUTH".to_owned())),
        };
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::C), "{v:?}");
        assert!(v.reasons[0].contains("missing_on_quota_frame"), "{v:?}");
    }
}
