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
    /// `<tag> frame <rule> (<agent>) of <attempt> at <file:line@offset>`.
    pub fn cite(&self) -> String {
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
    /// Started: with the pid the product recorded, or `None` when it recorded none though the attempt's own raw log
    /// has content (it ran; the failing `pid_recorded` assertion is the table's row (a), S2C-R-500); its terminal
    /// state, if it reached one.
    Started {
        pid: Option<u32>,
        terminal: Option<End>,
    },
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
    /// The run's closing CancelRun was issued after this attempt's observed terminal (the normal run's, or the cancel
    /// turn's when its attempt ended before its tool was observed, S2C-R-403).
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

/// A FAIL row of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailRow {
    A,
    B,
    C,
    G,
}

/// A BLOCKED row of the table (row (f) is the doctor row, decided by adapter_live.py).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedRow {
    D,
    E,
}

/// DC-S2C-ROWS rev 2: where a BLOCKED conclusion comes from, relative to the turn it is the verdict of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The turn's own refusal ((d)) or a fault frame of the turn's own family ((e)).
    Own,
    /// (d) inherited from the turn this one waited for (note (ii)).
    Cascade { upstream: String },
    /// (e) after a fault frame of another family (DC-S2-EVIDENCE (6)).
    Sibling,
}

impl Origin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Origin::Own => "own",
            Origin::Cascade { .. } => "cascade",
            Origin::Sibling => "sibling",
        }
    }
}

/// What backs a BLOCKED conclusion: (d) the probe's MISSING or a cited auth frame's latch; (e) the fault frame's label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CauseTag {
    ProbeMissing,
    Latch,
    Auth,
    Quota,
    Service,
}

impl CauseTag {
    pub fn as_str(self) -> &'static str {
        match self {
            CauseTag::ProbeMissing => "probe_missing",
            CauseTag::Latch => "latch",
            CauseTag::Auth => "auth",
            CauseTag::Quota => "quota",
            CauseTag::Service => "service",
        }
    }

    fn of(tag: Tag) -> CauseTag {
        match tag {
            Tag::Auth => CauseTag::Auth,
            Tag::Quota => CauseTag::Quota,
            Tag::Service => CauseTag::Service,
        }
    }
}

/// The typed fact of a BLOCKED verdict, set only by the deciding row and never parsed from reason text:
/// `auth_subject` is the agent whose login the conclusion is about (the contradiction rule (5) reads only it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cause {
    pub origin: Origin,
    pub tag: CauseTag,
    pub agent: String,
    pub auth_subject: Option<String>,
}

/// A verdict is built by [`passed`], [`failed`] or [`blocked`] only (its private `sealed` field keeps literals out of
/// other modules): a BLOCKED verdict without its cause does not compile. `status`, `row`, `reasons` and `cause` are
/// private as well (S2C-R-551): another module reads them through the accessors and cannot drop a BLOCKED cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    status: Status,
    row: Row,
    reasons: Vec<String>,
    /// `Some` exactly for BLOCKED.
    cause: Option<Cause>,
    sealed: (),
}

impl Verdict {
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn row(&self) -> Row {
        self.row
    }
    pub fn reasons(&self) -> &[String] {
        &self.reasons
    }
    pub fn cause(&self) -> Option<&Cause> {
        self.cause.as_ref()
    }
}

/// The PASS verdict (no cause).
pub fn passed() -> Verdict {
    Verdict {
        status: Status::Pass,
        row: Row::Pass,
        reasons: Vec::new(),
        cause: None,
        sealed: (),
    }
}

fn failed(row: FailRow, reasons: Vec<String>) -> Verdict {
    Verdict {
        status: Status::Fail,
        row: match row {
            FailRow::A => Row::A,
            FailRow::B => Row::B,
            FailRow::C => Row::C,
            FailRow::G => Row::G,
        },
        reasons,
        cause: None,
        sealed: (),
    }
}

fn blocked(row: BlockedRow, reasons: Vec<String>, cause: Cause) -> Verdict {
    Verdict {
        status: Status::Blocked,
        row: match row {
            BlockedRow::D => Row::D,
            BlockedRow::E => Row::E,
        },
        reasons,
        cause: Some(cause),
        sealed: (),
    }
}

/// The turn's own (d) cause: its family's agent is the subject.
fn own_login(turn: &Turn, tag: CauseTag) -> Cause {
    let agent = turn.family.agent().to_owned();
    Cause {
        origin: Origin::Own,
        tag,
        auth_subject: Some(agent.clone()),
        agent,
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
        return passed();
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
        return failed(FailRow::A, failing);
    }
    // (b) misclassified or contradicted auth conclusions; the contradiction rule (5) on every auth conclusion (iv).
    let auth_evidence = !auth_frames.is_empty() || turn.probe == Probe::Missing;
    if auth_evidence && let Some(Conclusion::Other(why)) = &conclusion {
        let cited: Vec<String> = auth_frames.iter().map(|f| f.cite()).collect();
        return failed(
            FailRow::B,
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
        return failed(
            FailRow::B,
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
        return failed(
            FailRow::B,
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
            return failed(FailRow::C, vec![why]);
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
            return blocked(
                BlockedRow::D,
                vec![format!(
                    "{reason}: login-status/{}.json MISSING",
                    turn.family.agent()
                )],
                own_login(turn, CauseTag::ProbeMissing),
            );
        }
        if let Some(latch) = turn
            .latch
            .as_ref()
            .filter(|f| f.family == turn.family && f.rule.tag == Tag::Auth)
        {
            return blocked(
                BlockedRow::D,
                vec![format!("{reason}: the latch of {}", latch.cite())],
                own_login(turn, CauseTag::Latch),
            );
        }
    }
    if let Outcome::NotStarted { upstream: up, .. } = &turn.outcome
        && let Some(v) = upstream
        && v.row == Row::D
        && let Some(first) = &v.cause
    {
        let mut reasons = vec![format!("not started: {up} BLOCKED (d)")];
        reasons.extend(v.reasons.iter().cloned());
        // A cascade of a cascade keeps the first origin's tag, agent and subject.
        let cause = Cause {
            origin: Origin::Cascade {
                upstream: up.clone(),
            },
            ..first.clone()
        };
        return blocked(BlockedRow::D, reasons, cause);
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
            let agent = f.family.agent().to_owned();
            let cause = Cause {
                origin: if f.family == turn.family {
                    Origin::Own
                } else {
                    Origin::Sibling
                },
                tag: CauseTag::of(f.rule.tag),
                auth_subject: (f.rule.tag == Tag::Auth).then(|| agent.clone()),
                agent,
            };
            return blocked(BlockedRow::E, reasons, cause);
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
    failed(FailRow::G, vec![reason])
}

/// The verdicts of a check's turns, one per turn. A turn is its attempts in order (a turn with no attempt row is one
/// `Turn` with that outcome): every attempt is judged by [`verdict`] and the turn's verdict is [`worst`] of them
/// (S2C-R-400); each `NotStarted` one is judged after the turn it waited for (the cascade, S2D-F-200).
pub fn verdicts(turns: &[Vec<Turn>]) -> Vec<Verdict> {
    let mut out: Vec<Option<Verdict>> = vec![None; turns.len()];
    // Up to as many passes as turns: an upstream is judged before what waited for it.
    for _ in 0..=turns.len() {
        'turns: for (i, attempts) in turns.iter().enumerate() {
            if out[i].is_some() {
                continue;
            }
            let mut judged = Vec::with_capacity(attempts.len());
            for turn in attempts {
                let upstream = match &turn.outcome {
                    Outcome::NotStarted { upstream, .. } => {
                        match turns
                            .iter()
                            .position(|t| t.first().is_some_and(|t| &t.name == upstream))
                        {
                            Some(j) if j != i => match &out[j] {
                                Some(v) => Some(v.clone()),
                                None => continue 'turns,
                            },
                            _ => None,
                        }
                    }
                    _ => None,
                };
                judged.push(verdict(turn, upstream.as_ref()));
            }
            out[i] = Some(worst(judged));
        }
    }
    out.into_iter()
        .zip(turns)
        .map(|(v, t)| {
            v.unwrap_or_else(|| {
                failed(
                    FailRow::G,
                    vec![format!(
                        "turn_not_started ({}: a cycle of upstreams)",
                        t.first().map_or("", |t| t.name.as_str())
                    )],
                )
            })
        })
        .collect()
}

/// A turn's verdict from its attempts' verdicts (S2C-R-400): FAIL over BLOCKED over PASS; the first attempt with the
/// worst status decides (its row, reasons and cause). A turn without any verdict is fail closed.
pub fn worst(attempts: Vec<Verdict>) -> Verdict {
    let rank = |s: Status| match s {
        Status::Fail => 2,
        Status::Blocked => 1,
        Status::Pass => 0,
    };
    let n = attempts.len();
    let Some(top) = attempts.iter().map(|v| rank(v.status)).max() else {
        return failed(
            FailRow::G,
            vec!["unknown_case: a turn without attempts".to_owned()],
        );
    };
    let Some((k, mut v)) = attempts
        .into_iter()
        .enumerate()
        .find(|(_, v)| rank(v.status) == top)
    else {
        return failed(FailRow::G, vec!["unknown_case".to_owned()]);
    };
    if n > 1 && v.status != Status::Pass {
        v.reasons
            .push(format!("decided by attempt {} of {n}", k + 1));
    }
    v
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

    /// DC-S2C-ROWS rev 2 (4): these tests' `verdict` and `verdicts` shadow the module's; every verdict they reach with a
    /// BLOCKED turn is also written by the driver's serialisation and checked through adapter_live.py.
    fn verdict(turn: &Turn, upstream: Option<&Verdict>) -> Verdict {
        let v = super::verdict(turn, upstream);
        super::super::parity::exported(
            &[(turn.name.clone(), turn.family.agent().to_owned())],
            std::slice::from_ref(&v),
        )
        .unwrap();
        v
    }

    fn verdicts(turns: &[Vec<Turn>]) -> Vec<Verdict> {
        let v = super::verdicts(turns);
        super::super::parity::exported(&super::super::parity::names_of(turns), &v).unwrap();
        v
    }

    /// S2C-R-551: `status`, `row`, `reasons` and `cause` are private to this module. A sibling can
    /// otherwise clear `cause` on a BLOCKED verdict after `blocked` built it (the private `sealed`
    /// field already stops a struct literal). A restricted visibility (`pub(super)`, `pub(crate)`,
    /// `pub(in ...)`) is refused as well (LOW19-R-104).
    #[test]
    fn low19_r551_verdict_fields_are_private_to_the_module() {
        let src = include_str!("verdict.rs");
        let start = src
            .find("pub struct Verdict {")
            .expect("the Verdict struct");
        let body = &src[start..];
        let end = body.find("\n}").expect("the end of Verdict");
        let body = &body[..end];
        for field in ["status", "row", "reasons", "cause"] {
            let public = body.lines().any(|line| {
                let t = line.trim();
                (t.starts_with("pub ") || t.starts_with("pub(")) && t.contains(&format!("{field}:"))
            });
            assert!(
                !public,
                "{field} is public on Verdict; a sibling module can drop a BLOCKED cause"
            );
        }
    }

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
                pid: Some(42),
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
            pid: Some(42),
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
            pid: Some(42),
            terminal: Some(End::Failed("is_error".to_owned())),
        };
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::B), "{v:?}");
        assert!(v.reasons[0].starts_with("auth_misclassified"), "{v:?}");
        // The probe's MISSING, the product's TRANSIENT_EXTERNAL.
        let mut t = passing();
        t.probe = Probe::Missing;
        t.outcome = Outcome::Started {
            pid: Some(42),
            terminal: Some(End::Failed("TRANSIENT_EXTERNAL".to_owned())),
        };
        let v = verdict(&t, None);
        assert!(v.reasons[0].starts_with("auth_misclassified"), "{v:?}");
    }

    #[test]
    fn verdict_row_b_missing_with_the_probe_logged_in_and_no_auth_frame_is_missing_contradicted() {
        let mut t = passing();
        t.outcome = Outcome::Started {
            pid: Some(42),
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
            pid: Some(42),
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
                pid: Some(42),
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
            pid: Some(42),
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
        let all = verdicts(&[vec![waited.clone()], vec![upstream]]);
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
        let all = verdicts(&[vec![waited], vec![unknown]]);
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
            pid: Some(42),
            terminal: Some(End::Failed("BLOCKED_AUTH".to_owned())),
        };
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");
        assert_eq!(v.reasons, vec!["unknown_case".to_owned()]);
        // A quota conclusion without a quota frame is unknown too (its terminal is not evidence).
        let mut t = passing();
        t.outcome = Outcome::Started {
            pid: Some(42),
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
            pid: Some(42),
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
        let v = verdict(&t, Some(&failed(FailRow::A, vec!["x".to_owned()])));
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
            pid: Some(42),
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
            pid: Some(42),
            terminal: Some(End::Cancelled),
        };
        let v = verdict(&bare, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");

        let mut none = passing();
        none.outcome = Outcome::Started {
            pid: Some(42),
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
            pid: Some(42),
            terminal: None,
        };
        let v = verdict(&open, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::G), "{v:?}");

        // Already row (g); the probe records it so a later PASS shortcut cannot swallow it.
        let mut failed = passing();
        failed.outcome = Outcome::Started {
            pid: Some(42),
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
            pid: Some(99),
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
            pid: Some(99),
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
            pid: Some(42),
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
            pid: Some(42),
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
        let missed = verdicts(&[vec![dev.clone()], vec![waiter("developer")]]);
        assert_eq!(
            (missed[1].status, missed[1].row),
            (Status::Fail, Row::G),
            "{missed:?}"
        );
        assert!(
            missed[1].reasons[0].starts_with("turn_not_started"),
            "{missed:?}"
        );
        let hit = verdicts(&[vec![dev], vec![waiter("claude")]]);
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
            pid: Some(42),
            terminal: Some(End::Failed("BLOCKED_AUTH".to_owned())),
        };
        let v = verdict(&t, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::C), "{v:?}");
        assert!(v.reasons[0].contains("missing_on_quota_frame"), "{v:?}");
    }

    fn cause(origin: Origin, tag: CauseTag, agent: &str, subject: Option<&str>) -> Option<Cause> {
        Some(Cause {
            origin,
            tag,
            agent: agent.to_owned(),
            auth_subject: subject.map(str::to_owned),
        })
    }

    /// DC-S2C-ROWS rev 2 (1): the deciding row sets the typed cause; PASS and the FAIL rows have none.
    #[test]
    fn fix3_the_deciding_row_sets_the_cause_and_its_auth_subject_r450() {
        let mut t = refused();
        t.probe = Probe::Missing;
        let v = verdict(&t, None);
        assert_eq!(
            v.cause,
            cause(
                Origin::Own,
                CauseTag::ProbeMissing,
                "claude",
                Some("claude")
            )
        );
        let mut latched = refused();
        latched.latch = Some(auth());
        assert_eq!(
            verdict(&latched, None).cause,
            cause(Origin::Own, CauseTag::Latch, "claude", Some("claude"))
        );
        // The cascade copies the upstream's cause; a cascade of a cascade keeps the first origin's subject.
        let waiter = |name: &str, family: Family, upstream: &str| Turn {
            name: name.to_owned(),
            family,
            probe: Probe::LoggedIn,
            outcome: Outcome::NotStarted {
                upstream: upstream.to_owned(),
                cause: "refused before start".to_owned(),
            },
            raw_log: false,
            frames: Vec::new(),
            cancel: None,
            latch: None,
            same_agent_success: false,
            assertions: Vec::new(),
        };
        let all = verdicts(&[
            vec![waiter("codex", Family::CodexAppServer, "pi")],
            vec![waiter("pi", Family::Pi, "claude")],
            vec![t],
        ]);
        assert_eq!(
            all[1].cause,
            cause(
                Origin::Cascade {
                    upstream: "claude".to_owned()
                },
                CauseTag::ProbeMissing,
                "claude",
                Some("claude")
            )
        );
        assert_eq!(
            all[0].cause,
            cause(
                Origin::Cascade {
                    upstream: "pi".to_owned()
                },
                CauseTag::ProbeMissing,
                "claude",
                Some("claude")
            )
        );
        // (e): own or sibling by the fault frame's family; the subject only for an auth frame, the frame's agent.
        let own = verdict(&quota_cancelled(), None);
        assert_eq!(
            own.cause,
            cause(Origin::Own, CauseTag::Quota, "claude", None)
        );
        let mut sibling = quota_cancelled();
        sibling.family = Family::Pi;
        sibling.frames.clear();
        assert_eq!(
            verdict(&sibling, None).cause,
            cause(Origin::Sibling, CauseTag::Quota, "claude", None)
        );
        let service = frame(
            Family::Claude,
            "claude.assistant.server_error",
            Tag::Service,
        );
        sibling.cancel = Some(Cancel::Fault(service));
        assert_eq!(
            verdict(&sibling, None).cause,
            cause(Origin::Sibling, CauseTag::Service, "claude", None)
        );
        sibling.cancel = Some(Cancel::Fault(auth()));
        assert_eq!(
            verdict(&sibling, None).cause,
            cause(Origin::Sibling, CauseTag::Auth, "claude", Some("claude"))
        );
        let mut own_auth = quota_cancelled();
        own_auth.frames = vec![auth()];
        own_auth.cancel = Some(Cancel::Fault(auth()));
        assert_eq!(
            verdict(&own_auth, None).cause,
            cause(Origin::Own, CauseTag::Auth, "claude", Some("claude"))
        );
        // PASS and every FAIL row: no cause.
        assert_eq!(verdict(&passing(), None).cause, None);
        let mut failing = quota_cancelled();
        failing.assertions[1].seen = Seen::Fails("broken".to_owned());
        assert_eq!(verdict(&failing, None).cause, None);
        let mut unknown = refused();
        unknown.probe = Probe::Unknown;
        assert_eq!(verdict(&unknown, None).cause, None);
    }

    /// S2C-R-552 (lead ruling): the (e) cause is F's frame. A sibling's own auth frame under a
    /// foreign quota cancel does not become the cause (no auth_subject). (b) still applies in that
    /// agent's own run when its auth conclusion is contradicted. The rule is not changed.
    #[test]
    fn low19_r552_a_siblings_own_auth_frame_under_a_foreign_quota_cancel_keeps_fs_cause() {
        let mut sibling = quota_cancelled();
        sibling.name = "pi".to_owned();
        sibling.family = Family::Pi;
        sibling.frames = vec![frame(Family::Pi, "pi.agent_end.401_403", Tag::Auth)];
        let v = verdict(&sibling, None);
        assert_eq!((v.status, v.row), (Status::Blocked, Row::E), "{v:?}");
        assert_eq!(
            v.cause,
            cause(Origin::Sibling, CauseTag::Quota, "claude", None),
            "the (e) cause stays F's quota frame, not the sibling's auth frame: {v:?}"
        );
        let mut own = sibling.clone();
        own.cancel = Some(Cancel::Fault(own.frames[0].clone()));
        own.same_agent_success = true;
        let v = verdict(&own, None);
        assert_eq!((v.status, v.row), (Status::Fail, Row::B), "{v:?}");
        assert!(
            v.reasons[0].contains("missing_contradicted"),
            "the same auth frame in its own run is (b): {v:?}"
        );
    }

    /// S2C-R-400: a turn's verdict is the worst of its attempts' verdicts, the first such attempt deciding.
    #[test]
    fn fix3_a_turns_verdict_is_the_worst_attempt_r400() {
        let pass = verdict(&passing(), None);
        let blocked = verdict(&quota_cancelled(), None);
        let mut broken = quota_cancelled();
        broken.assertions[1].seen = Seen::Fails("broken".to_owned());
        let fail = verdict(&broken, None);
        assert_eq!(worst(vec![pass.clone()]), pass);
        let v = worst(vec![pass.clone(), blocked.clone()]);
        assert_eq!(
            (v.status, v.row, v.cause),
            (Status::Blocked, Row::E, blocked.cause.clone())
        );
        assert_eq!(
            v.reasons.last().map(String::as_str),
            Some("decided by attempt 2 of 2")
        );
        let v = worst(vec![blocked.clone(), fail.clone(), blocked]);
        assert_eq!((v.status, v.row, v.cause), (Status::Fail, Row::A, None));
        assert_eq!(v.reasons[0], fail.reasons[0]);
        assert_eq!(worst(Vec::new()).row, Row::G);
        // verdicts() judges every attempt of a turn.
        let all = verdicts(&[vec![passing(), broken]]);
        assert_eq!((all[0].status, all[0].row), (Status::Fail, Row::A));
    }

    /// S2C-R-502 (mutant A3, the last worst attempt deciding): of two BLOCKED attempts with different causes the first
    /// decides, as [`worst`] documents: its row, reasons and cause, whichever of the two comes first. The other one's
    /// cause (here the only auth subject) is not exported.
    #[test]
    fn low11_r502_of_two_blocked_attempts_the_first_decides() {
        let quota = verdict(&quota_cancelled(), None);
        let mut missing = refused();
        missing.probe = Probe::Missing;
        let login = verdict(&missing, None);
        assert_eq!((quota.status, quota.row), (Status::Blocked, Row::E));
        assert_eq!((login.status, login.row), (Status::Blocked, Row::D));
        assert_ne!(quota.cause, login.cause);
        for (first, second) in [(&quota, &login), (&login, &quota)] {
            let v = worst(vec![first.clone(), second.clone()]);
            assert_eq!(
                (v.status, v.row, &v.cause),
                (Status::Blocked, first.row, &first.cause)
            );
            assert_eq!(v.reasons[..first.reasons.len()], first.reasons[..]);
            assert_eq!(
                v.reasons.last().map(String::as_str),
                Some("decided by attempt 1 of 2")
            );
        }
    }
}
