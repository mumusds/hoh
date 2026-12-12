//! DC-S2C-ROWS rev 2 (4): the rows' parity across the language boundary, so the class cannot reopen. A case's turns
//! are judged by [`verdict::verdicts`] and written as the verdict file by the live driver's own serialisation
//! ([`driver::fields_json`], [`driver::verdict_value`]); tests/bundle/live_rows_parity.py feeds that JSON to
//! adapter_live.py's `publicstreams_row` with every succeeded set of the three agents (among them none, the subject,
//! every other agent and all three) and, for P8a, runs adapter-live.sh end to end through test_live_adapter's harness.
//! The (status, row) expected for each set comes from the typed verdicts here (the cause's `auth_subject`, never reason
//! text), and for the named table it must also equal what the case names.
//!
//! The mechanism (the developer's pick): the Rust test writes the JSON under its own temp dir and runs the checker with
//! that path (no hand-written copy of the JSON shape exists anywhere). Besides the named table, every verdict the unit
//! tests of verdict.rs and turn/tests.rs reach with a BLOCKED field goes through the same path: their `verdict`,
//! `verdicts` and `judge_turns` are shadowed by wrappers that call [`exported`].

#![allow(dead_code)]

use super::driver::{self, CancelOrder};
use super::faults::{Family, Rule, Tag};
use super::verdict::{
    self, Assertion, Cancel, Class, End, Fault, Outcome, Probe, Row, Seen, Status, Turn, Verdict,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The verdict file's four fields, in the driver's order.
pub const FIELDS: [&str; 4] = ["claude", "codex", "pi", "cancel"];
const AGENTS: [&str; 3] = ["claude", "codex", "pi"];

fn agent_of(field: &str) -> &'static str {
    match field {
        "codex" => "codex",
        "pi" => "pi",
        _ => "claude",
    }
}

/// The verdict file of judged fields `(name, agent)`, written by the driver's functions. A field the case does not
/// name is PASS; every agent with a PASS field has a session (the driver's sessions are the run's attempts).
pub fn verdict_file(names: &[(String, String)], verdicts: &[Verdict]) -> Value {
    let mut names = names.to_vec();
    let mut verdicts = verdicts.to_vec();
    for (name, _) in &names {
        assert!(
            FIELDS.contains(&name.as_str()),
            "a parity case names the unknown field {name}"
        );
        assert_eq!(
            names.iter().filter(|(n, _)| n == name).count(),
            1,
            "a parity case names the field {name} twice"
        );
    }
    for field in FIELDS {
        if !names.iter().any(|(n, _)| n == field) {
            names.push((field.to_owned(), agent_of(field).to_owned()));
            verdicts.push(verdict::passed());
        }
    }
    let ran: BTreeSet<&str> = names
        .iter()
        .zip(&verdicts)
        .filter(|(_, v)| v.status() == Status::Pass)
        .map(|((_, agent), _)| agent.as_str())
        .collect();
    let sessions = ran
        .iter()
        .map(|a| {
            json!({"agent": a, "cli_version": "FAKE-1.0", "session_id": format!("native-parity-{a}"),
                "resolved_model": "fake-model"})
        })
        .collect();
    driver::verdict_value(
        driver::fields_json(&names, &verdicts, &BTreeMap::new()),
        sessions,
        json!({}),
    )
}

/// The (status, row) adapter_live.py must give a verdict file of `verdicts` when `succeeded` are the agents with a
/// successful session in another scenario: DC-S2C-ROWS's order a, b, c, PASS, d, e, g, with the contradiction rule
/// (5) read from the typed `auth_subject` only; a FAIL field of row (g) is the post-assertion's (a).
pub fn expected(verdicts: &[Verdict], succeeded: &BTreeSet<String>) -> (Status, &'static str) {
    let has = |status: Status, rows: &[Row]| {
        verdicts
            .iter()
            .any(|v| v.status() == status && rows.contains(&v.row()))
    };
    let contradicted = verdicts.iter().any(|v| {
        v.status() == Status::Blocked
            && v.cause()
                .and_then(|c| c.auth_subject.as_ref())
                .is_some_and(|s| succeeded.contains(s))
    });
    if has(Status::Fail, &[Row::A, Row::G]) {
        (Status::Fail, "a")
    } else if has(Status::Fail, &[Row::B]) || contradicted {
        (Status::Fail, "b")
    } else if has(Status::Fail, &[Row::C]) {
        (Status::Fail, "c")
    } else if verdicts.iter().all(|v| v.status() == Status::Pass) {
        (Status::Pass, "pass")
    } else if has(Status::Blocked, &[Row::D]) {
        (Status::Blocked, "d")
    } else if has(Status::Blocked, &[Row::E]) {
        (Status::Blocked, "e")
    } else {
        (Status::Fail, "g")
    }
}

/// Every subset of the three agents.
pub fn succeeded_sets() -> Vec<BTreeSet<String>> {
    (0..8u8)
        .map(|bits| {
            AGENTS
                .iter()
                .enumerate()
                .filter(|(i, _)| bits & (1 << i) != 0)
                .map(|(_, a)| (*a).to_owned())
                .collect()
        })
        .collect()
}

/// The end-to-end run of a case through adapter-live.sh (test_live_adapter's harness), which must give TEST-014-05
/// SKIPPED (BLOCKED) and exit 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E2e {
    /// P8a: this agent's login missing everywhere, its own scenario BLOCKED, every other *_live scenario PASS.
    MissingLogin(&'static str),
    /// Every login present and every other row PASS: the exit code is TEST-014-05's alone (S2C-R-501).
    EveryLoginPresent,
}

/// One case file for the checker: the verdict file, the expected (status, row) for every succeeded set, and the
/// end-to-end run `e2e`.
pub fn case(
    name: &str,
    names: &[(String, String)],
    verdicts: &[Verdict],
    e2e: Option<E2e>,
) -> Value {
    let expect: Vec<Value> = succeeded_sets()
        .into_iter()
        .map(|s| {
            let (status, row) = expected(verdicts, &s);
            json!({"succeeded": s, "status": status.as_str(), "row": row})
        })
        .collect();
    json!({"name": name, "verdict": verdict_file(names, verdicts), "expect": expect,
    "e2e": e2e.map(|run| match run {
        E2e::MissingLogin(missing) => json!({"missing": missing}),
        E2e::EveryLoginPresent => json!({"missing": null}),
    })})
}

/// Runs tests/bundle/live_rows_parity.py over `cases` written under a temp dir of this test's own: Ok when it checked
/// every expectation and end-to-end run with no mismatch, else what it printed.
pub fn through_python(cases: &[Value]) -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| format!("a temp dir for the parity cases: {e}"))?;
    let mut want = 0;
    for (i, case) in cases.iter().enumerate() {
        want += case["expect"].as_array().map_or(0, Vec::len) + usize::from(!case["e2e"].is_null());
        let bytes = serde_json::to_vec_pretty(case).map_err(|e| e.to_string())?;
        std::fs::write(dir.path().join(format!("{i:03}.json")), bytes)
            .map_err(|e| format!("the case file: {e}"))?;
    }
    let checker =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/bundle/live_rows_parity.py");
    println!("parity cases: {}", dir.path().display());
    let out = Command::new("python3")
        .arg("-B")
        .arg(&checker)
        .arg(dir.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .map_err(|e| format!("python3 runs the parity checker: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let checked = text
        .lines()
        .filter_map(|l| l.strip_prefix("checked "))
        .next_back()
        .and_then(|n| n.trim().parse::<usize>().ok());
    if !out.status.success() || checked != Some(want) {
        return Err(format!(
            "the parity checker exited {:?} after {checked:?} of {want} checks on {}:\n{text}",
            out.status.code(),
            dir.path().display()
        ));
    }
    Ok(())
}

static UNIT: AtomicUsize = AtomicUsize::new(0);

/// A unit test's judged fields through the checker when one of them is BLOCKED (the shadowing wrappers' hook). The
/// case is named after the test's thread (libtest names it after the test).
pub fn exported(names: &[(String, String)], verdicts: &[Verdict]) -> Result<(), String> {
    if !verdicts.iter().any(|v| v.status() == Status::Blocked) {
        return Ok(());
    }
    let test = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_owned();
    let name = format!("{test}#{}", UNIT.fetch_add(1, Ordering::Relaxed));
    through_python(&[case(&name, names, verdicts, None)])
}

/// `(name, agent)` of each turn, as judge_check takes them.
pub fn names_of(turns: &[Vec<Turn>]) -> Vec<(String, String)> {
    turns
        .iter()
        .filter_map(|t| {
            t.first()
                .map(|t| (t.name.clone(), t.family.agent().to_owned()))
        })
        .collect()
}

// ---------------------------------------------------------------- the named table

fn fault(family: Family, id: &'static str, tag: Tag, attempt: &str) -> Fault {
    Fault {
        family,
        rule: Rule { id, tag },
        attempt: attempt.to_owned(),
        at: "stdout.jsonl:2@50".to_owned(),
    }
}

fn claude_auth() -> Fault {
    fault(
        Family::Claude,
        "claude.assistant.authentication_failed",
        Tag::Auth,
        "A-dev-1",
    )
}

fn claude_quota() -> Fault {
    fault(
        Family::Claude,
        "claude.assistant.rate_limit",
        Tag::Quota,
        "A-dev-1",
    )
}

fn claude_service() -> Fault {
    fault(
        Family::Claude,
        "claude.assistant.server_error",
        Tag::Service,
        "A-dev-1",
    )
}

fn pi_auth() -> Fault {
    fault(Family::Pi, "pi.agent_end.401_403", Tag::Auth, "A-qa-1")
}

fn family_of(field: &str) -> Family {
    match field {
        "codex" => Family::CodexAppServer,
        "pi" => Family::Pi,
        _ => Family::Claude,
    }
}

fn base(field: &str) -> Turn {
    Turn {
        name: field.to_owned(),
        family: family_of(field),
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
            Assertion::new("tool_pairs", Class::PreFFact, Seen::Holds),
            Assertion::new("reply_marker", Class::NeedsAgentOutputAfterF, Seen::Holds),
        ],
    }
}

/// A turn that settled with everything holding.
fn settled(field: &str) -> Turn {
    base(field)
}

/// The product's login refusal before start, with the probe `probe`.
fn refused(field: &str, probe: Probe) -> Turn {
    let mut t = base(field);
    t.probe = probe;
    t.outcome = Outcome::RefusedBeforeStart {
        reason: "role_bindings: state=\"BLOCKED\"; BLOCKED_AUTH; ".to_owned(),
        login: true,
    };
    t.raw_log = false;
    t.assertions.clear();
    t
}

/// A turn that waited for `upstream`, which never gave it its start.
fn waited(field: &str, upstream: &str) -> Turn {
    let mut t = base(field);
    t.outcome = Outcome::NotStarted {
        upstream: upstream.to_owned(),
        cause: "no attempt".to_owned(),
    };
    t.raw_log = false;
    t.assertions.clear();
    t
}

/// The seq of the `run.cancel_requested` event F's CancelRun committed in these cases; an attempt it cancelled ends
/// after it, one that had ended before it ended at [`ENDED_BEFORE`].
const CANCEL_SEQ: i64 = 50;
const CANCELLED_BY_IT: i64 = 60;
const ENDED_BEFORE: i64 = 10;

fn state_of(end: &End) -> Value {
    match end {
        End::Settled => json!({"state": "SETTLED"}),
        End::Cancelled => json!({"state": "CANCELLED"}),
        End::Failed(why) => json!({"state": "FAILED", "failure_reason": why}),
    }
}

/// The cancel the driver gives an attempt of the fault-cancelled run (judge_check's own mapping,
/// [`driver::attempt_cancel`]): never written by hand here (S2C-R-501).
fn mapped(
    f: &Fault,
    id: &str,
    end: &End,
    cancel_requested: i64,
    terminal_seq: i64,
) -> Option<Cancel> {
    let mut row = state_of(end);
    row["attempt_id"] = json!(id);
    row["pid"] = json!(42);
    row["cancel_requested"] = json!(cancel_requested);
    let (cancel, note) = driver::attempt_cancel(
        Some(f),
        None,
        &row,
        CancelOrder {
            terminal_seq: Some(terminal_seq),
            cancel_seq: Some(CANCEL_SEQ),
        },
    );
    assert_eq!(note, None, "{row}");
    assert!(
        cancel.is_some(),
        "an attempt of a fault-cancelled run carries a cancel"
    );
    cancel
}

/// A started turn of the fault-cancelled run: F's own attempt when `frames` holds F, else an attempt F's CancelRun
/// marked and cancelled (it ended after the CancelRun); `frames` its own tagged frames, `end` its terminal, its reply
/// never seen after F. Its cancel is the driver's.
fn covered(field: &str, f: &Fault, frames: Vec<Fault>, end: End) -> Turn {
    let mut t = base(field);
    let id = if frames.contains(f) {
        f.attempt.clone()
    } else {
        frames
            .first()
            .map_or_else(|| format!("A-{field}-1"), |own| own.attempt.clone())
    };
    t.cancel = mapped(f, &id, &end, 1, CANCELLED_BY_IT);
    t.frames = frames;
    t.outcome = Outcome::Started {
        pid: Some(42),
        terminal: Some(end),
    };
    t.assertions[1].seen = Seen::NotObserved("no reply after F".to_owned());
    t
}

/// A turn of the fault-cancelled run that SETTLED, every check holding, before F's CancelRun committed (the developer
/// turn before the QA's and the Reviewer's): its cancel is the driver's, a record after its end.
fn ended_before(field: &str, f: &Fault) -> Turn {
    let mut t = settled(field);
    t.cancel = mapped(
        f,
        &format!("A-{field}-before"),
        &End::Settled,
        0,
        ENDED_BEFORE,
    );
    t
}

/// A turn the fault cancel `f` kept from starting (note (ii)): no attempt row, the run's cancel (the driver's).
fn kept(field: &str, f: &Fault) -> Turn {
    let mut t = waited(field, "");
    t.cancel = driver::template_cancel(Some(f), None);
    t
}

/// One named case: its turns in field order, the subject the BLOCKED fields' causes must name (as a set), the (status,
/// row) it names for no success elsewhere and for every agent's success, and the end-to-end run.
pub struct Named {
    pub name: &'static str,
    pub turns: Vec<Vec<Turn>>,
    pub subjects: &'static [&'static str],
    pub alone: (Status, &'static str),
    pub everyone: (Status, &'static str),
    /// One middle succeeded set (neither empty nor all three) and the (status, row) it names
    /// (S2C-R-556). Hand-written, so a twin that is wrong only on those six sets fails here.
    pub middle: (&'static [&'static str], Status, &'static str),
    pub e2e: Option<E2e>,
}

/// The named table: P8a (with its end-to-end run), the latch, a cascade of a cascade, quota and service (e) on the
/// faulting field and its siblings, the family's own allowed terminal, a sibling's own quota frame under another
/// agent's auth cancel, P8b, a turn's worst attempt, FAIL over BLOCKED, all PASS and the unknown case.
pub fn named() -> Vec<Named> {
    use Status::{Blocked, Fail, Pass};
    let one = |t: Turn| vec![t];
    let quota = claude_quota();
    let service = claude_service();
    let auth = claude_auth();
    let pi = pi_auth();
    let mut latched = refused("cancel", Probe::LoggedIn);
    latched.latch = Some(auth.clone());
    let mut fail = covered("codex", &quota, Vec::new(), End::Cancelled);
    fail.assertions[0].seen = Seen::Fails("open tool part marked complete".to_owned());
    let codex_quota = fault(
        Family::CodexAppServer,
        "codex.app.usageLimitExceeded",
        Tag::Quota,
        "A-rv-1",
    );
    vec![
        Named {
            name: "p8a_one_missing_login_and_its_cascade",
            turns: vec![
                one(refused("claude", Probe::Missing)),
                one(waited("codex", "claude")),
                one(waited("pi", "claude")),
                one(refused("cancel", Probe::Missing)),
            ],
            subjects: &["claude"],
            alone: (Blocked, "d"),
            everyone: (Fail, "b"),
            middle: (&["claude"], Fail, "b"),
            e2e: Some(E2e::MissingLogin("claude")),
        },
        Named {
            name: "d_latch_after_the_own_auth_frame_and_its_siblings",
            turns: vec![
                one(covered("claude", &auth, vec![auth.clone()], End::Cancelled)),
                one(covered("codex", &auth, Vec::new(), End::Cancelled)),
                one(kept("pi", &auth)),
                one(latched),
            ],
            subjects: &["claude"],
            alone: (Blocked, "d"),
            everyone: (Fail, "b"),
            middle: (&["codex"], Blocked, "d"),
            e2e: None,
        },
        Named {
            name: "d_cascade_of_a_cascade",
            turns: vec![
                one(refused("claude", Probe::Missing)),
                one(waited("codex", "claude")),
                one(waited("pi", "codex")),
                one(refused("cancel", Probe::Missing)),
            ],
            subjects: &["claude"],
            alone: (Blocked, "d"),
            everyone: (Fail, "b"),
            middle: (&["claude", "codex"], Fail, "b"),
            e2e: None,
        },
        Named {
            name: "e_quota_on_the_faulting_field_and_its_siblings",
            turns: vec![
                one(covered(
                    "claude",
                    &quota,
                    vec![quota.clone()],
                    End::Cancelled,
                )),
                one(covered("codex", &quota, Vec::new(), End::Cancelled)),
                one(kept("pi", &quota)),
                one(kept("cancel", &quota)),
            ],
            subjects: &[],
            alone: (Blocked, "e"),
            everyone: (Blocked, "e"),
            middle: (&["claude"], Blocked, "e"),
            e2e: None,
        },
        Named {
            name: "e_service_on_the_faulting_field_and_its_siblings",
            turns: vec![
                one(covered(
                    "claude",
                    &service,
                    vec![service.clone()],
                    End::Cancelled,
                )),
                one(covered("codex", &service, Vec::new(), End::Cancelled)),
                one(covered("pi", &service, Vec::new(), End::Cancelled)),
                one(kept("cancel", &service)),
            ],
            subjects: &[],
            alone: (Blocked, "e"),
            everyone: (Blocked, "e"),
            middle: (&["codex", "pi"], Blocked, "e"),
            e2e: None,
        },
        Named {
            name: "e_quota_with_the_familys_own_allowed_terminal",
            turns: vec![
                one(covered(
                    "claude",
                    &quota,
                    vec![quota.clone()],
                    End::Failed("is_error".to_owned()),
                )),
                one(ended_before("codex", &quota)),
                one(ended_before("pi", &quota)),
                one(kept("cancel", &quota)),
            ],
            subjects: &[],
            alone: (Blocked, "e"),
            everyone: (Blocked, "e"),
            middle: (&["pi"], Blocked, "e"),
            e2e: None,
        },
        Named {
            name: "e_auth_on_the_faulting_field_and_its_siblings",
            turns: vec![
                one(covered("claude", &auth, vec![auth.clone()], End::Cancelled)),
                one(covered("codex", &auth, Vec::new(), End::Cancelled)),
                one(kept("pi", &auth)),
                one(kept("cancel", &auth)),
            ],
            subjects: &["claude"],
            alone: (Blocked, "e"),
            everyone: (Fail, "b"),
            middle: (&["claude", "pi"], Fail, "b"),
            e2e: None,
        },
        Named {
            name: "e_a_siblings_own_quota_frame_under_another_agents_auth_cancel",
            turns: vec![
                one(covered("claude", &auth, vec![auth.clone()], End::Cancelled)),
                one(covered(
                    "codex",
                    &auth,
                    vec![codex_quota],
                    End::Failed("TRANSIENT_EXTERNAL".to_owned()),
                )),
                one(kept("pi", &auth)),
                one(kept("cancel", &auth)),
            ],
            subjects: &["claude"],
            alone: (Blocked, "e"),
            everyone: (Fail, "b"),
            middle: (&["codex"], Blocked, "e"),
            e2e: None,
        },
        Named {
            name: "p8b_a_siblings_e_after_another_agents_auth_frame",
            turns: vec![
                one(ended_before("claude", &pi)),
                one(covered("codex", &pi, Vec::new(), End::Cancelled)),
                one(covered("pi", &pi, vec![pi.clone()], End::Cancelled)),
                one(settled("cancel")),
            ],
            subjects: &["pi"],
            alone: (Blocked, "e"),
            everyone: (Fail, "b"),
            middle: (&["pi", "codex"], Fail, "b"),
            e2e: None,
        },
        Named {
            name: "r400_the_worst_attempt_decides_the_turn",
            turns: vec![
                vec![
                    ended_before("claude", &quota),
                    covered("claude", &quota, vec![quota.clone()], End::Cancelled),
                ],
                one(ended_before("codex", &quota)),
                one(ended_before("pi", &quota)),
                one(settled("cancel")),
            ],
            subjects: &[],
            alone: (Blocked, "e"),
            everyone: (Blocked, "e"),
            middle: (&["claude", "codex"], Blocked, "e"),
            e2e: None,
        },
        Named {
            name: "fail_beats_blocked",
            turns: vec![
                one(refused("claude", Probe::Missing)),
                one(fail),
                one(waited("pi", "claude")),
                one(refused("cancel", Probe::Missing)),
            ],
            subjects: &["claude"],
            alone: (Fail, "a"),
            everyone: (Fail, "a"),
            middle: (&["pi"], Fail, "a"),
            e2e: None,
        },
        Named {
            name: "all_pass",
            turns: FIELDS.iter().map(|f| one(settled(f))).collect(),
            subjects: &[],
            alone: (Pass, "pass"),
            everyone: (Pass, "pass"),
            middle: (&["claude", "pi"], Pass, "pass"),
            e2e: None,
        },
        Named {
            name: "g_unknown_is_fail_closed",
            turns: vec![
                one(refused("claude", Probe::Unknown)),
                one(settled("codex")),
                one(settled("pi")),
                one(settled("cancel")),
            ],
            subjects: &[],
            alone: (Fail, "a"),
            everyone: (Fail, "a"),
            middle: (&["codex"], Fail, "a"),
            e2e: None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DC-S2C-ROWS rev 2 (4): the named table and its end-to-end P8a through adapter_live.py, from the driver's JSON.
    #[test]
    fn test_014_05_fix3_rows_parity_rust_json_python_r450() {
        let table = named();
        let mut cases = Vec::new();
        for c in &table {
            let verdicts = verdict::verdicts(&c.turns);
            let subjects: BTreeSet<&str> = verdicts
                .iter()
                .filter(|v| v.status() == Status::Blocked)
                .filter_map(|v| v.cause().and_then(|c| c.auth_subject.as_deref()))
                .collect();
            assert_eq!(
                subjects,
                c.subjects.iter().copied().collect(),
                "{}: {verdicts:?}",
                c.name
            );
            let all: BTreeSet<String> = AGENTS.iter().map(|a| (*a).to_owned()).collect();
            assert_eq!(
                expected(&verdicts, &BTreeSet::new()),
                c.alone,
                "{}: {verdicts:?}",
                c.name
            );
            assert_eq!(
                expected(&verdicts, &all),
                c.everyone,
                "{}: {verdicts:?}",
                c.name
            );
            // S2C-R-556: one hand-named middle set, not only the value expected() would write for itself.
            let mid: BTreeSet<String> = c.middle.0.iter().map(|a| (*a).to_owned()).collect();
            assert!(
                !mid.is_empty() && mid.len() < AGENTS.len(),
                "{}: the named middle set is one of the six",
                c.name
            );
            assert_eq!(
                expected(&verdicts, &mid),
                (c.middle.1, c.middle.2),
                "{} middle {mid:?}: {verdicts:?}",
                c.name
            );
            let built = case(c.name, &names_of(&c.turns), &verdicts, c.e2e);
            let named: BTreeSet<&str> = c.middle.0.iter().copied().collect();
            let entry = built["expect"]
                .as_array()
                .and_then(|rows| {
                    rows.iter().find(|e| {
                        let got: BTreeSet<&str> = e["succeeded"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|v| v.as_str())
                            .collect();
                        got == named
                    })
                })
                .unwrap_or_else(|| panic!("{}: no expect entry for {mid:?}", c.name));
            assert_eq!(entry["status"], c.middle.1.as_str(), "{}", c.name);
            assert_eq!(entry["row"], c.middle.2, "{}", c.name);
            cases.push(built);
        }
        assert!(cases.len() >= 13, "{}", cases.len());
        through_python(&cases).unwrap();
    }

    /// S2C-R-501 (round 4 half A, probe P5), through the driver's own composition: the developer turn (claude) SETTLED
    /// before the reviewer's (codex) quota frame F; F's CancelRun (seq 50) marked and cancelled the QA (pi) and the
    /// reviewer. DC-S2-EVIDENCE (6): F covers only the turns that CancelRun cancelled, so claude, ended at seq 10 and
    /// not marked, is judged normally (PASS); pi and codex are (e) with their causes; the row is BLOCKED, and through
    /// adapter_live.py and adapter-live.sh TEST-014-05 is SKIPPED with exit 3, every other row PASS.
    #[test]
    fn test_014_05_fix4_a_turn_ended_before_the_fault_cancel_is_judged_normally_p5_r501() {
        use super::super::turn::{self, Cleanup, TurnFacts};
        use std::time::Duration;
        let f = fault(
            Family::CodexAppServer,
            "codex.app.usageLimitExceeded",
            Tag::Quota,
            "A-rv-1",
        );
        let normal = [
            (
                "claude",
                Family::Claude,
                json!({"attempt_id":"A-dev-1","pid":31,"state":"SETTLED","cancel_requested":0}),
                10,
            ),
            (
                "pi",
                Family::Pi,
                json!({"attempt_id":"A-qa-1","pid":32,"state":"CANCELLED","cancel_requested":1}),
                60,
            ),
            (
                "codex",
                Family::CodexAppServer,
                json!({"attempt_id":"A-rv-1","pid":33,"state":"CANCELLED","cancel_requested":1}),
                61,
            ),
        ];
        let mut turns = Vec::new();
        for (agent, family, row, terminal_seq) in normal {
            // judge_check: the template carries the run's cancel, each attempt row the driver's mapping of it.
            let mut template = TurnFacts::new(agent, agent, family, Probe::LoggedIn);
            template.cancel = driver::template_cancel(Some(&f), None);
            let mut facts = template.clone();
            let (cancel, note) = driver::attempt_cancel(
                Some(&f),
                None,
                &row,
                CancelOrder {
                    terminal_seq: Some(terminal_seq),
                    cancel_seq: Some(50),
                },
            );
            assert_eq!(note, None, "{agent}");
            facts.cancel = cancel;
            facts.cancel_accepted = Some(true);
            facts.attempt = Some(row.clone());
            facts.raw_log = true;
            facts.raw_file = "stdout.jsonl".into();
            if row["attempt_id"] == f.attempt.as_str() {
                facts.frames = vec![f.clone()];
            }
            let covered = matches!(facts.cancel, Some(Cancel::Fault(_)));
            let output = if covered {
                Class::NeedsAgentOutputAfterF
            } else {
                Class::PreFFact
            };
            let reply = if covered {
                Err("tool_read: no tool_completed reads the second file with its marker".to_owned())
            } else {
                Ok(())
            };
            facts.assertions = turn::turn_assertions(
                true,
                facts.cancel.as_ref(),
                vec![
                    ("native_session", Class::PreFFact, Ok(())),
                    ("tool_pairs", output, Ok(())),
                    ("markers", output, reply),
                    ("complete_with_native_end", Class::ProductAction, Ok(())),
                    ("closure", Class::ProductAction, Ok(())),
                ],
                None,
                Some(Cleanup {
                    gone_after: Some(Duration::from_secs(1)),
                }),
            );
            turns.push(turn::turn_attempts(template, vec![facts]));
        }
        // The controlled cancel turn runs in a run of its own after the normal one: F's CancelRun is not its cancel.
        let mut cancel = TurnFacts::new("cancel", "claude", Family::Claude, Probe::LoggedIn);
        cancel.attempt = Some(
            json!({"attempt_id":"A-cancel-1","pid":41,"state":"CANCELLED","cancel_requested":1}),
        );
        cancel.raw_log = true;
        cancel.raw_file = "stdout.jsonl".into();
        cancel.cancel_accepted = Some(true);
        cancel.cancel = Some(Cancel::Controlled(
            "tool and sleep observed; detach/reconnect completed".into(),
        ));
        cancel.assertions = turn::turn_assertions(
            true,
            cancel.cancel.as_ref(),
            vec![("closure", Class::ProductAction, Ok(()))],
            Some(&json!({"holds": true})),
            Some(Cleanup {
                gone_after: Some(Duration::from_secs(1)),
            }),
        );
        turns.push(turn::turn_attempts(cancel.clone(), vec![cancel]));
        let verdicts = turn::judge_turns(&turns);
        assert_eq!(
            (verdicts[0].status(), verdicts[0].row()),
            (Status::Pass, Row::Pass),
            "claude ended before F's CancelRun: {:?}",
            verdicts[0]
        );
        for (i, origin) in [(1, verdict::Origin::Sibling), (2, verdict::Origin::Own)] {
            let v = &verdicts[i];
            assert_eq!((v.status(), v.row()), (Status::Blocked, Row::E), "{v:?}");
            assert_eq!(
                v.cause().cloned(),
                Some(verdict::Cause {
                    origin,
                    tag: verdict::CauseTag::Quota,
                    agent: "codex".to_owned(),
                    auth_subject: None,
                }),
                "{v:?}"
            );
        }
        assert_eq!(verdicts[3].status(), Status::Pass, "{:?}", verdicts[3]);
        assert_eq!(
            verdict::row(&verdicts.iter().map(|v| v.status()).collect::<Vec<_>>()),
            Status::Blocked
        );
        let names: Vec<(String, String)> = turns
            .iter()
            .filter_map(|t| t.first().map(|f| (f.name.clone(), f.agent.clone())))
            .collect();
        through_python(&[case(
            "p5_a_turn_ended_before_the_fault_cancel",
            &names,
            &verdicts,
            Some(E2e::EveryLoginPresent),
        )])
        .unwrap();
    }
}
