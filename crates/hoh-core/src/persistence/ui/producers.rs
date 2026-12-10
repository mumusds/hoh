//! Real Store producer sequences; only project/spec/session metadata is seeded.
use super::super::*;
use rusqlite::Connection;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
struct World {
    store: Store,
    path: PathBuf,
    now: SystemTime,
}
impl World {
    async fn new(dir: &Path) -> R<Self> {
        Self::with_review(dir, true).await
    }
    async fn with_review(dir: &Path, reviewed: bool) -> R<Self> {
        Self::with_options(dir, reviewed, false).await
    }
    async fn with_options(dir: &Path, reviewed: bool, dirty: bool) -> R<Self> {
        let path = dir.join(".hoh/state.db");
        let store = Store::open(
            &path,
            Options {
                faults: std::sync::Arc::new(super::audit::Enabled),
                wal_probe: Some(selftest::test_probe(None)),
                ..Options::new(crate::spawn::Direct::shared())
            },
        )?;
        Connection::open(&path)?.execute_batch("INSERT INTO projects(project_id,repo_path,host_epoch,created_at) VALUES('p1','/repo',1,'2026-11-28T00:00:00Z');
          INSERT INTO specs VALUES('s1','p1',printf('%.64c','1'),1);
          INSERT INTO runs(run_id,project_id,spec_id,state,mode,revision,created_at) VALUES('R','p1','s1','RUNNING','AUTO',1,'2026-11-28T00:00:00Z');
          INSERT INTO requirements VALUES('REQ-1','s1','r',1,'required');
          INSERT INTO acceptance_criteria VALUES('AC-1-01','REQ-1','s1',json_object('id','AC-1-01','given','g','when','w','then','t','test_id','TEST-1'),'unit');
          INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES('sd','claude','developer','1','{}'),('sq','pi','qa','1','{}'),('sr','codex','reviewer','1','{}');
          INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES('R','developer','claude','sd',1,1,'2026-11-28T00:00:00Z'),('R','qa','pi','sq',1,1,'2026-11-28T00:00:00Z'),('R','reviewer','codex','sr',1,1,'2026-11-28T00:00:00Z');")?;
        if dirty {
            Connection::open(&path)?
                .execute_batch("UPDATE runs SET state='DISCOVERING' WHERE run_id='R';")?;
            assert!(store.record_baseline("R",json!({"head":null,"tree":null,"dirty":[{"path":"src/a"}],"untracked":[],"build_commands":[],"test_commands":[],"docs":[]})).await?);
            Connection::open(&path)?
                .execute_batch("UPDATE runs SET state='RUNNING' WHERE run_id='R';")?;
        }
        if reviewed {
            store.commit(Commit {events:vec![NewEvent {project_id:"p1".into(),run_id:Some("R".into()),event_id:"review-fixture".into(),kind:crate::kinds::ProducedEventKind::SpecReviewReported,payload:json!({"review_id":"fixture","spec_id":"s1","spec_revision":1,"status":"PASS","state":"CURRENT","reasons":[],"session_id":"sr","findings":[]}),intent:Intent::Progress}],..Default::default()}).await?;
        }
        store.import_plan("R",json!({"tasks":[{"task_id":"D","title":"source","role":"developer","writer":true,"depends_on":[],"requirement_ids":["REQ-1"]}]})).await?;
        Ok(Self {
            store,
            path,
            now: SystemTime::now(),
        })
    }
    async fn dispatch(&self) -> R<Dispatched> {
        self.store
            .schedule_round(
                "R",
                crate::decision::Context {
                    now: Some(self.now),
                    reader_slots: Some(8),
                    required_capabilities: [
                        ("developer".into(), Default::default()),
                        ("qa".into(), Default::default()),
                        ("reviewer".into(), Default::default()),
                    ]
                    .into(),
                    ..Default::default()
                },
            )
            .await?
            .dispatched
            .ok_or_else(|| "no dispatch".into())
    }
    async fn start(&self, d: &Dispatched) -> R {
        self.start_attempt(&d.attempt_id).await
    }
    async fn start_attempt(&self, attempt: &str) -> R {
        let task: String = Connection::open(&self.path)?.query_row(
            "SELECT task_id FROM attempts WHERE attempt_id=?1",
            [attempt],
            |r| r.get(0),
        )?;
        let notice = self
            .store
            .runner_waiting("p1")
            .await?
            .dispatches
            .into_iter()
            .find(|n| n.attempt_id == attempt)
            .ok_or("notice")?;
        assert!(self.store.runner_received(notice, self.now).await?);
        assert!(
            self.store
                .runner_running(
                    attempt,
                    AttemptFacts {
                        started_at: Some(crate::time::rfc3339_utc(self.now)),
                        ..Default::default()
                    },
                    json!({})
                )
                .await?
        );
        let db = Connection::open(&self.path)?;
        let role: String =
            db.query_row("SELECT role FROM tasks WHERE task_id=?1", [&task], |r| {
                r.get(0)
            })?;
        if matches!(role.as_str(), "qa" | "reviewer") {
            let assigned = team::assignment(&db, "p1", "R", &task, attempt, &role)?;
            let ids = assigned
                .context
                .and_then(|c| c.confirm_ids)
                .ok_or("confirm ids")?;
            self.store
                .commit(Commit {
                    events: vec![NewEvent {
                        project_id: "p1".into(),
                        run_id: Some("R".into()),
                        event_id: crate::ids::child_id(attempt, "context.packed"),
                        kind: crate::kinds::ProducedEventKind::ContextPacked,
                        payload: json!({"attempt_id":attempt,"confirm_ids":ids}),
                        intent: Intent::Progress,
                    }],
                    ..Default::default()
                })
                .await?;
        }
        Ok(())
    }
    async fn observe(&self, attempt: &str) -> R {
        assert!(
            self.store
                .runner_effect(
                    attempt,
                    &crate::reconcile::work_key(attempt),
                    crate::reconcile::EffectState::Started,
                    crate::reconcile::EffectState::Observed,
                    json!({"success":true})
                )
                .await?
        );
        Ok(())
    }
    async fn freeze(&self, d: &Dispatched) -> R<String> {
        self.observe(&d.attempt_id).await?;
        let job = completion::tests::freeze_of('b');
        let candidate = job.sealed.candidate_id.clone();
        let mut result = completion::tests::result(None)?;
        result.attempt_id = d.attempt_id.clone();
        let done = self
            .store
            .complete_writer_attempt(WriterCompletion {
                attempt_id: d.attempt_id.clone(),
                ending: completion::tests::ending(),
                outcome: completion::tests::freeze(job, result),
            })
            .await?;
        assert!(
            matches!(done, WriterCompleted::Verifying { .. }),
            "{done:?}"
        );
        Ok(candidate)
    }
}
#[tokio::test]
async fn test_064_01_cr044_refused_repair_real_producer_equivalence_202() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-refused-repair-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let d = w.dispatch().await?;
    w.store
        .request_repair(RepairRequest {
            run_id: "R".into(),
            task_id: "D".into(),
            repair: Repair::Local {
                fingerprint: "F".into(),
            },
            limit: 0,
            detail: "exhausted".into(),
            action_id: Some("refuse".into()),
            hold: true,
        })
        .await?;
    let notice = w
        .store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|n| n.attempt_id == d.attempt_id)
        .ok_or("notice")?;
    assert!(!w.store.runner_received(notice, w.now).await?);
    let db = Connection::open(&w.path)?;
    assert_eq!(
        db.query_row("SELECT state FROM tasks WHERE task_id='D'", [], |r| r
            .get::<_, String>(0))?,
        "BLOCKED"
    );
    assert_eq!(
        db.query_row(
            "SELECT state FROM attempts WHERE attempt_id=?1",
            [&d.attempt_id],
            |r| r.get::<_, String>(0)
        )?,
        "CANCELLED"
    );
    Ok(())
}
#[tokio::test]
async fn test_064_01_cr044_round_publication_and_verifier_end_equivalence() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-round-equivalence-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let d = w.dispatch().await?;
    w.start(&d).await?;
    let candidate = w.freeze(&d).await?;
    let mut attempts = Vec::new();
    for _ in 0..2 {
        let v = w.dispatch().await?;
        w.start(&v).await?;
        attempts.push(v);
    }
    let db = Connection::open(&w.path)?;
    let qa = attempts
        .iter()
        .find(|v| v.task_id.ends_with("/qa"))
        .ok_or("qa")?;
    let mut record = evidence::tests::recording("publication", &candidate, &qa.attempt_id);
    record.rows[0].ac_id = "AC-1-01".into();
    w.store.record_evidence(record).await?;
    for v in &attempts {
        w.observe(&v.attempt_id).await?;
        let role: String = db.query_row(
            "SELECT role FROM tasks WHERE task_id=?1",
            [&v.task_id],
            |r| r.get(0),
        )?;
        issues::tests::settle(&w.store, &w.path, &v.attempt_id, (&role, "PASS"), &[], &[]).await?;
    }
    for _ in 0..3 {
        issues::tests::reconcile(&w.store).await?;
    }
    assert_eq!(db.query_row("SELECT count(*) FROM ui_evidence_publications WHERE generation=1 AND evidence_id='publication'",[],|r|r.get::<_,i64>(0))?,1);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM tasks WHERE state='ACCEPTED' AND role IN ('qa','reviewer')",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    let mut late = evidence::tests::recording("late-publication", &candidate, &qa.attempt_id);
    late.rows[0].ac_id = "AC-1-01".into();
    late.source = RecordingSource::Recovery;
    w.store.record_evidence(late).await?;
    assert_eq!(db.query_row("SELECT count(*) FROM ui_evidence_publications WHERE generation=1 AND evidence_id='late-publication'",[],|r|r.get::<_,i64>(0))?,1);
    Ok(())
}

impl World {
    fn context(&self) -> crate::decision::Context {
        crate::decision::Context {
            now: Some(self.now),
            wall: Some(self.now),
            reader_slots: Some(8),
            required_capabilities: [
                ("developer".into(), Default::default()),
                ("qa".into(), Default::default()),
                ("reviewer".into(), Default::default()),
                ("commander".into(), Default::default()),
            ]
            .into(),
            ..Default::default()
        }
    }
    fn state(&self, table: &str, id: &str) -> R<String> {
        let column = if table == "tasks" {
            "task_id"
        } else {
            "attempt_id"
        };
        Ok(Connection::open(&self.path)?.query_row(
            &format!("SELECT state FROM {table} WHERE {column}=?1"),
            [id],
            |r| r.get(0),
        )?)
    }
    fn command(
        &self,
        id: &str,
        kind: &str,
        target: RunTarget,
        event: crate::kinds::ProducedEventKind,
    ) -> R<SubmitCommand> {
        let revision = Connection::open(&self.path)?.query_row(
            "SELECT revision FROM runs WHERE run_id='R'",
            [],
            |r| r.get(0),
        )?;
        Ok(SubmitCommand {
            command_id: id.into(),
            idempotency_key: id.into(),
            kind: kind.into(),
            run_id: "R".into(),
            expected_revision: revision,
            payload: json!({}),
            payload_sha256: crate::context::sha256_hex(id.as_bytes()),
            target,
            event: NewEvent {
                project_id: "p1".into(),
                run_id: Some("R".into()),
                event_id: format!("command/{id}"),
                kind: event,
                payload: json!({"command_id":id}),
                intent: Intent::Progress,
            },
            outbox: None,
        })
    }
    async fn answer(&self, choice: &str) -> R {
        let q = questions::open(&Connection::open(&self.path)?, "R")?
            .into_iter()
            .last()
            .ok_or("question")?
            .question_id;
        self.store
            .submit_command(self.command(
                "answer",
                "AnswerQuestion",
                RunTarget::Input(Input::Answer {
                    question_id: q,
                    answer: choice.into(),
                    choice_id: Some(choice.into()),
                }),
                crate::kinds::ProducedEventKind::QuestionAnswerAccepted,
            )?)
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn test_064_01_cr044_correction_decision_question_and_retry_equivalence() -> R {
    for mode in ["correct", "continue", "cancel", "retry", "permanent"] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-completion-equivalence-")
            .tempdir()?;
        let w = World::new(dir.path()).await?;
        let d = w.dispatch().await?;
        w.start(&d).await?;
        w.observe(&d.attempt_id).await?;
        if mode == "retry" || mode == "permanent" {
            let mut end = completion::tests::ending();
            end.success = false;
            end.at = w.now;
            end.observed.workspace = Some(json!({"workspace_sha256":"fixture"}));
            if mode == "permanent" {
                end.class = crate::retry::FailureClass::Auth;
            }
            w.store.runner_finished(&d.attempt_id, end).await?;
            assert_eq!(
                w.state("tasks", "D")?,
                if mode == "retry" { "READY" } else { "BLOCKED" }
            );
            w.store.pace_run("R", w.context()).await?;
        } else {
            let outcome = if mode == "correct" {
                WriterOutcome::Correct {
                    reasons: vec!["missing output".into()],
                }
            } else {
                WriterOutcome::Decide {
                    reason: need::WorkReason::AgentBlocked,
                    detail: "external input needed".into(),
                }
            };
            w.store
                .complete_writer_attempt(WriterCompletion {
                    attempt_id: d.attempt_id.clone(),
                    ending: completion::tests::ending(),
                    outcome,
                })
                .await?;
            assert_eq!(
                w.state("tasks", "D")?,
                if mode == "correct" {
                    "READY"
                } else {
                    "BLOCKED"
                }
            );
            if mode != "correct" {
                w.answer(mode).await?;
                assert_eq!(
                    w.state("tasks", "D")?,
                    if mode == "cancel" {
                        "CANCELLED"
                    } else {
                        "READY"
                    }
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn test_064_01_cr044_verifier_reverify_correction_unknown_equivalence() -> R {
    for mode in ["reverify", "correct", "unknown"] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-verifier-equivalence-")
            .tempdir()?;
        let w = World::new(dir.path()).await?;
        let d = w.dispatch().await?;
        w.start(&d).await?;
        w.freeze(&d).await?;
        let v = w.dispatch().await?;
        w.start(&v).await?;
        if mode == "unknown" {
            let mut end = completion::tests::ending();
            end.success = false;
            end.unknown_effect = true;
            w.store.runner_finished(&v.attempt_id, end).await?;
            assert_eq!(w.state("tasks", &v.task_id)?, "BLOCKED");
        } else {
            w.observe(&v.attempt_id).await?;
            let outcome = if mode == "reverify" {
                VerifierOutcome::Reverify {
                    status: "FAILED".into(),
                    reason: "temporary refusal".into(),
                }
            } else {
                VerifierOutcome::Correct {
                    reasons: vec!["missing result".into()],
                }
            };
            w.store
                .complete_verifier_attempt(VerifierCompletion {
                    attempt_id: v.attempt_id.clone(),
                    ending: completion::tests::ending(),
                    outcome,
                })
                .await?;
            assert_eq!(w.state("tasks", &v.task_id)?, "READY");
        }
    }
    Ok(())
}

#[tokio::test]
async fn test_064_01_cr044_pause_withdraw_and_direct_attempt_equivalence() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-control-equivalence-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let d = w.dispatch().await?;
    w.store
        .submit_command(w.command(
            "pause",
            "PauseRun",
            RunTarget::To(crate::protocol::RunState::PauseRequested),
            crate::kinds::ProducedEventKind::RunPauseRequested,
        )?)
        .await?;
    w.store.pause_step("R", w.now).await?;
    assert_eq!(w.state("tasks", "D")?, "READY");
    assert_eq!(w.state("attempts", &d.attempt_id)?, "CANCELLED");
    w.store
        .submit_command(w.command(
            "resume",
            "ResumeRun",
            RunTarget::Resume,
            crate::kinds::ProducedEventKind::RunResumed,
        )?)
        .await?;
    let d = w.dispatch().await?;
    use crate::lifecycle::AttemptState::*;
    for (from, to) in [
        (Prepared, Starting),
        (Starting, Running),
        (Running, Settled),
    ] {
        w.store
            .move_attempt(AttemptMove {
                attempt_id: d.attempt_id.clone(),
                from,
                to,
                facts: AttemptFacts {
                    started_at: (to == Running).then(|| crate::time::rfc3339_utc(w.now)),
                    ..Default::default()
                },
            })
            .await?;
        assert_eq!(
            w.state("tasks", "D")?,
            "LEASED",
            "adapter moves never invent a Task transition"
        );
    }
    Ok(())
}

impl World {
    fn commander(&self) -> R {
        Connection::open(&self.path)?.execute_batch("INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES('sc','codex','commander','test','{}'); INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES('R','commander','codex','sc',1,1,'2026-11-28T00:00:00Z');")?;
        Ok(())
    }
}
#[tokio::test]
async fn test_064_01_cr044_supervisor_birth_failure_rearm_withdraw_equivalence() -> R {
    for mode in ["withdraw", "failure", "success"] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-supervisor-equivalence-")
            .tempdir()?;
        let mut w = World::new(dir.path()).await?;
        w.commander()?;
        w.store
            .request_repair(RepairRequest {
                run_id: "R".into(),
                task_id: "D".into(),
                repair: Repair::Local {
                    fingerprint: "F".into(),
                },
                limit: 0,
                detail: "needs commander".into(),
                action_id: Some("wake".into()),
                hold: false,
            })
            .await?;
        w.now += std::time::Duration::from_secs(3);
        w.store.supervise("R", w.context()).await?;
        let turn = w
            .store
            .allocate_supervision("p1", w.context())
            .await?
            .ok_or("no supervisor allocation")?;
        if mode == "withdraw" {
            assert!(w.store.withdraw_turn(&turn.attempt_id, w.now).await?);
        } else {
            w.start_attempt(&turn.attempt_id).await?;
            w.observe(&turn.attempt_id).await?;
            let mut end = completion::tests::ending();
            end.at = w.now;
            end.success = mode == "success";
            w.store.runner_finished(&turn.attempt_id, end).await?;
        }
        assert_eq!(
            w.state("tasks", &turn.task_id)?,
            if mode == "success" {
                "IMPLEMENTED"
            } else {
                "CANCELLED"
            }
        );
        w.now += std::time::Duration::from_secs(3);
        w.store.supervise("R", w.context()).await?;
    }
    Ok(())
}
#[tokio::test]
async fn test_064_01_cr044_commander_decision_dispatch_equivalence() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-decision-equivalence-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    w.commander()?;
    let revision: i64 = Connection::open(&w.path)?.query_row(
        "SELECT revision FROM runs WHERE run_id='R'",
        [],
        |r| r.get(0),
    )?;
    let message: crate::protocol::Message = serde_json::from_value(
        json!({"schema_version":"1.0","message_id":"dispatch","run_id":"R","task_id":"-","attempt_id":"-","sender_role":"commander","recipient_role":"runtime","role_epoch":1,"correlation_id":"c","causation_id":null,"idempotency_key":"dispatch","expected_revision":revision,"spec_sha256":"1".repeat(64),"candidate_id":null,"kind":"decision","payload":{"kind":"dispatch","task_id":"D","role":"developer"}}),
    )?;
    let applied = w
        .store
        .decide(
            crate::decision::Proposal::from_message(&message)?,
            w.context(),
        )
        .await?;
    assert!(matches!(applied, Decided::Applied { .. }), "{applied:?}");
    assert_eq!(w.state("tasks", "D")?, "LEASED");
    Ok(())
}

#[tokio::test]
async fn test_064_01_cr043_plan_decision_and_refused_proposal_equivalence_and_timeline_refs() -> R {
    // CR-043 (main) on the CR-044 read models: a create_tasks decision with its basis imports its plan in the
    // decision's transaction and its plan.imported names the decision; a refused dispatch publishes the proposal it
    // refused. Every commit passes the reducer/authority equivalence (audit::Enabled), the imported Task is born
    // READY in the derived heads, and the run timeline links the decision's import to it by id, while the import
    // made without a decision (World::new's Store::import_plan) links none.
    let dir = tempfile::Builder::new()
        .prefix("m4t03-int2-cr043-equivalence-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    w.commander()?;
    let decide = |id: &'static str, payload: serde_json::Value| {
        let w = &w;
        async move {
            let revision: i64 = Connection::open(&w.path)?.query_row(
                "SELECT revision FROM runs WHERE run_id='R'",
                [],
                |r| r.get(0),
            )?;
            let message: crate::protocol::Message = serde_json::from_value(
                json!({"schema_version":"1.0","message_id":id,"run_id":"R","task_id":"-","attempt_id":"-","sender_role":"commander","recipient_role":"runtime","role_epoch":1,"correlation_id":"c","causation_id":null,"idempotency_key":id,"expected_revision":revision,"spec_sha256":"1".repeat(64),"candidate_id":null,"kind":"decision","payload":payload}),
            )?;
            Ok::<Decided, Box<dyn std::error::Error>>(
                w.store
                    .decide(
                        crate::decision::Proposal::from_message(&message)?,
                        w.context(),
                    )
                    .await?,
            )
        }
    };
    let basis = "REQ-1 has an AC no task covers yet";
    let applied = decide(
        "plan-decision",
        json!({"kind":"create_tasks","basis":basis,"plan":{"tasks":[{"task_id":"P1","title":"P1","role":"developer","writer":true,"depends_on":[],"requirement_ids":["REQ-1"]}]}}),
    )
    .await?;
    assert!(matches!(applied, Decided::Applied { .. }), "{applied:?}");
    let refused = decide(
        "refused-dispatch",
        json!({"kind":"dispatch","task_id":"NO-SUCH-TASK","role":"developer","note":"a refused proposal"}),
    )
    .await?;
    assert!(matches!(refused, Decided::Rejected { .. }), "{refused:?}");
    assert_eq!(w.state("tasks", "P1")?, "READY");
    let db = Connection::open(&w.path)?;
    let head: String = db.query_row(
        "SELECT state FROM ui_task_heads WHERE task_id='P1' AND generation=(SELECT generation FROM ui_index_generations WHERE active=1 AND index_ready=1)",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(head, "READY");
    let (rejected_kind, rejected_note): (String, String) = db.query_row(
        "SELECT json_extract(payload_json,'$.payload.kind'),json_extract(payload_json,'$.payload.note') FROM events WHERE kind='decision.rejected'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(
        (rejected_kind.as_str(), rejected_note.as_str()),
        ("dispatch", "a refused proposal")
    );
    let page = w
        .store
        .reader()?
        .timeline_page(
            "run_timeline",
            &TimelineFilter {
                run_id: Some("R".into()),
                limit: 500,
                ..Default::default()
            },
        )
        .map_err(|e| format!("{e:?}"))?;
    assert!(page.next_cursor.is_none(), "{page:?}");
    let decisions = |item: &BlockDescriptor| {
        item.refs
            .iter()
            .filter(|r| r.ref_type == "decision")
            .map(|r| r.id.clone())
            .collect::<Vec<_>>()
    };
    let imports: Vec<_> = page
        .items
        .iter()
        .filter(|i| i.kind == "plan.imported")
        .map(decisions)
        .collect();
    assert_eq!(
        imports,
        [Vec::<String>::new(), vec!["plan-decision".to_owned()]],
        "{page:?}"
    );
    let rejected: Vec<_> = page
        .items
        .iter()
        .filter(|i| i.kind == "decision.rejected")
        .map(decisions)
        .collect();
    assert_eq!(rejected, [vec!["refused-dispatch".to_owned()]]);
    Ok(())
}

#[tokio::test]
async fn test_064_01_cr044_readiness_and_pace_equivalence() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-readiness-equivalence-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let db = Connection::open(&w.path)?;
    db.execute_batch("INSERT INTO requirements VALUES('REQ-B','s1','unobservable',1,'required');")?;
    w.store.import_plan("R",json!({"tasks":[{"task_id":"B","title":"needs AC","role":"developer","writer":false,"depends_on":["D"],"requirement_ids":["REQ-B"]}]})).await?;
    assert!(w.store.settle_readiness("R").await?);
    assert_eq!(w.state("tasks", "B")?, "BLOCKED");
    db.execute_batch("INSERT INTO acceptance_criteria VALUES('AC-B-01','REQ-B','s1',json_object('given','g','when','w','then','t','test_id','TEST-B'),'unit');")?;
    assert!(w.store.settle_readiness("R").await?);
    assert_eq!(w.state("tasks", "B")?, "PENDING");
    db.execute_batch("UPDATE role_bindings SET state='BLOCKED',blocked_reason='BLOCKED_AUTH' WHERE role='developer';")?;
    w.store.pace_run("R", w.context()).await?;
    assert_eq!(w.state("tasks", "D")?, "BLOCKED");
    db.execute_batch(
        "UPDATE role_bindings SET state='ACTIVE',blocked_reason=NULL WHERE role='developer';",
    )?;
    w.store.pace_run("R", w.context()).await?;
    assert_eq!(w.state("tasks", "D")?, "READY");
    Ok(())
}
#[tokio::test]
async fn test_064_01_cr044_host_reconcile_actual_attempt_and_project_scope_equivalence() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-reconcile-equivalence-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let d = w.dispatch().await?;
    w.start(&d).await?;
    let rows = w
        .store
        .reconcile_scan("p1", w.now + std::time::Duration::from_secs(3600))
        .await?;
    let mut row = rows
        .into_iter()
        .find(|r| r.attempt_id == d.attempt_id)
        .ok_or("unfinished")?;
    row.workspace = Some(json!({"workspace_sha256":"fixture"}));
    w.store.reconcile_started("p1", 2, 1).await?;
    w.store
        .reconcile_apply(
            row,
            crate::reconcile::Disposition::Ended {
                to: crate::lifecycle::AttemptState::Failed,
                task_to: crate::protocol::TaskState::Ready,
                effects: vec![],
            },
            crate::reconcile::Process::Gone {
                basis: "process absent".into(),
            },
            "reconcile",
            w.now,
            0,
        )
        .await?;
    w.store
        .reconcile_completed("p1", 2, json!({"ended":1}))
        .await?;
    assert_eq!(w.state("tasks", "D")?, "READY");
    assert_eq!(w.state("attempts", &d.attempt_id)?, "FAILED");
    let db = Connection::open(&w.path)?;
    assert_eq!(db.query_row("SELECT count(*) FROM ui_run_winner_facts w JOIN events e ON e.seq=w.seq WHERE e.run_id IS NULL",[],|r|r.get::<_,i64>(0))?,0);
    Ok(())
}
#[tokio::test]
async fn test_064_01_cr044_verifier_refusal_equivalence() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-verifier-refusal-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let d = w.dispatch().await?;
    w.start(&d).await?;
    let candidate = w.freeze(&d).await?;
    let round = crate::ids::child_id(&candidate, "round/1");
    let qa = crate::ids::child_id(&round, "verify/qa");
    Connection::open(&w.path)?.execute("UPDATE outbox SET payload_json=json_set(payload_json,'$.payload.acceptance_ids',json('[]')) WHERE message_id=?1",[qa])?;
    w.store.schedule_round("R", w.context()).await?;
    assert_eq!(
        w.state("tasks", &crate::ids::child_id(&round, "task/qa"))?,
        "BLOCKED"
    );
    Ok(())
}

#[tokio::test]
async fn test_064_01_cr044_repair_protocol_and_reverify_hold_pairs_equivalence() -> R {
    for reverify in [false, true] {
        for hold in [false, true] {
            let dir = tempfile::Builder::new()
                .prefix("m4t03-repair-all-")
                .tempdir()?;
            let w = World::new(dir.path()).await?;
            let d = w.dispatch().await?;
            w.start(&d).await?;
            let repair = if reverify {
                let candidate = w.freeze(&d).await?;
                Repair::Reverify {
                    root: crate::ids::child_id(&candidate, "round/1"),
                }
            } else {
                Repair::Protocol {
                    attempt_id: d.attempt_id.clone(),
                }
            };
            w.store
                .request_repair(RepairRequest {
                    run_id: "R".into(),
                    task_id: "D".into(),
                    repair,
                    limit: 0,
                    detail: "limit".into(),
                    action_id: Some("repair".into()),
                    hold,
                })
                .await?;
            assert_eq!(
                w.state("tasks", "D")?,
                if !hold {
                    "BLOCKED"
                } else if reverify {
                    "VERIFYING"
                } else {
                    "RUNNING"
                }
            );
        }
    }
    Ok(())
}
#[tokio::test]
async fn test_064_01_cr044_standing_refusal_and_superseded_source_equivalence() -> R {
    for mode in ["refusal", "superseded"] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-closing-exits-")
            .tempdir()?;
        let w = World::new(dir.path()).await?;
        if mode == "refusal" {
            w.store
                .request_repair(RepairRequest {
                    run_id: "R".into(),
                    task_id: "D".into(),
                    repair: Repair::Local {
                        fingerprint: "F".into(),
                    },
                    limit: 0,
                    detail: "standing".into(),
                    action_id: Some("hold".into()),
                    hold: true,
                })
                .await?;
            assert_eq!(w.state("tasks", "D")?, "READY");
            w.store
                .reconcile_verification("R", Default::default())
                .await?;
            assert_eq!(w.state("tasks", "D")?, "BLOCKED");
        } else {
            let d = w.dispatch().await?;
            w.start(&d).await?;
            let candidate = w.freeze(&d).await?;
            w.store
                .freeze_candidate(completion::tests::freeze_of('c'))
                .await?;
            let done = w
                .store
                .reconcile_verification("R", Default::default())
                .await?;
            assert_eq!(done.cancelled.len(), 2);
            assert_eq!(w.state("tasks", "D")?, "READY");
            assert_eq!(
                w.state(
                    "tasks",
                    &crate::ids::child_id(&candidate, "round/1/task/qa")
                )?,
                "CANCELLED"
            );
        }
    }
    Ok(())
}
impl World {
    async fn verifier_pair(&self) -> R<Vec<Dispatched>> {
        let mut out = Vec::new();
        for _ in 0..2 {
            let d = self.dispatch().await?;
            self.start(&d).await?;
            out.push(d);
        }
        Ok(out)
    }
    async fn settle_pair(&self, pair: &[Dispatched], qa_status: &str) -> R {
        for v in pair {
            self.observe(&v.attempt_id).await?;
            let role: String = Connection::open(&self.path)?.query_row(
                "SELECT role FROM tasks WHERE task_id=?1",
                [&v.task_id],
                |r| r.get(0),
            )?;
            issues::tests::settle(
                &self.store,
                &self.path,
                &v.attempt_id,
                (&role, if role == "qa" { qa_status } else { "PASS" }),
                &[],
                &[],
            )
            .await?;
        }
        Ok(())
    }
}
#[tokio::test]
async fn test_064_01_cr044_round_failure_flaky_and_reverify_exhaustion_equivalence() -> R {
    for mode in ["fail", "flaky", "inconclusive"] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-round-exits-")
            .tempdir()?;
        let w = World::new(dir.path()).await?;
        let d = w.dispatch().await?;
        w.start(&d).await?;
        let candidate = w.freeze(&d).await?;
        for round in 1..=if mode == "inconclusive" { 3 } else { 1 } {
            let pair = w.verifier_pair().await?;
            if mode != "inconclusive" {
                let qa = pair
                    .iter()
                    .find(|v| v.task_id.ends_with("/qa"))
                    .ok_or("qa")?;
                let mut record = evidence::tests::recording(
                    &format!("round-{round}-check"),
                    &candidate,
                    &qa.attempt_id,
                );
                record.rows[0].ac_id = "AC-1-01".into();
                if mode == "fail" {
                    record.outcome.status = crate::verification::Status::Fail;
                    record.record.exit_code = 1;
                    record.rows[0].status = "FAIL";
                }
                w.store.record_evidence(record).await?;
                if mode == "flaky" {
                    let reviewer = pair
                        .iter()
                        .find(|v| v.task_id.ends_with("/reviewer"))
                        .ok_or("reviewer")?;
                    let mut record = evidence::tests::recording(
                        "flaky-not-run",
                        &candidate,
                        &reviewer.attempt_id,
                    );
                    record.rows[0].ac_id = "AC-1-01".into();
                    record.rows[0].status = "NOT_RUN";
                    w.store.record_evidence(record).await?;
                }
            }
            w.settle_pair(
                &pair,
                if mode == "fail" {
                    "FAIL"
                } else if mode == "inconclusive" {
                    "UNKNOWN"
                } else {
                    "PASS"
                },
            )
            .await?;
            w.store
                .reconcile_verification("R", Default::default())
                .await?;
        }
        assert_eq!(
            w.state("tasks", "D")?,
            if mode == "fail" { "READY" } else { "BLOCKED" }
        );
    }
    Ok(())
}
#[tokio::test]
async fn test_064_01_cr044_live_601_publications_rebuild_and_append_only_refusal() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-publication-fanout-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let d = w.dispatch().await?;
    w.start(&d).await?;
    let candidate = w.freeze(&d).await?;
    let pair = w.verifier_pair().await?;
    let qa = pair
        .iter()
        .find(|v| v.task_id.ends_with("/qa"))
        .ok_or("qa")?;
    for n in 0..601 {
        let mut record =
            evidence::tests::recording(&format!("publication-{n:04}"), &candidate, &qa.attempt_id);
        record.rows[0].ac_id = "AC-1-01".into();
        w.store.record_evidence(record).await?;
    }
    w.settle_pair(&pair, "PASS").await?;
    w.store
        .reconcile_verification("R", Default::default())
        .await?;
    let db = Connection::open(&w.path)?;
    let rows = |generation: i64| -> R<Vec<(String, i64)>> {
        Ok(db.prepare("SELECT evidence_id,seq FROM ui_evidence_publications WHERE generation=?1 ORDER BY evidence_id,seq")?.query_map([generation],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<Result<_,_>>()?)
    };
    let before = rows(1)?;
    assert_eq!(before.len(), 601);
    assert!(
        w.store
            .update_acceptance_result(
                AcceptanceKey {
                    ac_id: "AC-1-01".into(),
                    spec_id: "s1".into(),
                    candidate_id: candidate,
                    evidence_id: "publication-0000".into()
                },
                "FAIL"
            )
            .await
            .is_err()
    );
    assert_eq!(rows(1)?, before);
    #[cfg(debug_assertions)]
    {
        let build = w.store.debug_rebuild_ui_index(false).await?;
        loop {
            let ready = w.store.ui_backfill().await?;
            if ready.index_ready {
                assert_eq!(ready.generation, build.generation);
                break;
            }
        }
        assert_eq!(rows(build.generation)?, before);
    }
    Ok(())
}
#[tokio::test]
async fn test_064_01_cr044_direct_attempt_birth_and_dirty_workspace_hold_equivalence() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-direct-dirty-")
        .tempdir()?;
    let w = World::with_options(dir.path(), true, true).await?;
    w.store
        .create_attempt(NewAttempt {
            attempt_id: "standalone".into(),
            task_id: "D".into(),
            session_id: Some("sd".into()),
            role_epoch: 1,
            host_epoch: 1,
            config_revision: 1,
            agent: Some("claude".into()),
        })
        .await?;
    assert_eq!(w.state("tasks", "D")?, "READY");
    w.store
        .move_attempt(AttemptMove {
            attempt_id: "standalone".into(),
            from: crate::lifecycle::AttemptState::Prepared,
            to: crate::lifecycle::AttemptState::Cancelled,
            facts: Default::default(),
        })
        .await?;
    w.store.import_plan("R",json!({"tasks":[{"task_id":"dirty","title":"path scope","role":"developer","writer":true,"paths":["src/a"],"depends_on":[],"requirement_ids":["REQ-1"]}]})).await?;
    w.store.schedule_round("R", w.context()).await?;
    assert_eq!(w.state("tasks", "dirty")?, "BLOCKED");
    Ok(())
}

#[tokio::test]
async fn test_064_01_cr044_spec_migration_release_cancel_and_revision_birth_equivalence() -> R {
    for mode in ["release", "cancel", "draft"] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-spec-migrate-")
            .tempdir()?;
        let w = World::new(dir.path()).await?;
        if mode == "draft" {
            w.store
                .submit_command(w.command(
                    "mode",
                    "SetMode",
                    RunTarget::SetMode(crate::protocol::Mode::Plan),
                    crate::kinds::ProducedEventKind::RunModeChanged,
                )?)
                .await?;
            assert!(w.store.draft_step("R", true).await?);
            assert_eq!(
                Connection::open(&w.path)?.query_row(
                    "SELECT count(*) FROM tasks WHERE kind='spec_draft' AND state='READY'",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
            continue;
        }
        if mode == "release" {
            let d = w.dispatch().await?;
            w.start(&d).await?;
            w.observe(&d.attempt_id).await?;
            w.store
                .complete_writer_attempt(WriterCompletion {
                    attempt_id: d.attempt_id,
                    ending: completion::tests::ending(),
                    outcome: WriterOutcome::Decide {
                        reason: need::WorkReason::SpecMismatch,
                        detail: "requires current spec".into(),
                    },
                })
                .await?;
        }
        let req = if mode == "release" { "1" } else { "2" };
        let sources=vec![crate::specindex::Source{path:"docs/spec/main.md".into(),bytes:format!("# 用户\n用户\n# 范围\n范围\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n## REQ-{req} 标题\n### AC-{req}-01\ngiven: 前提\nwhen: 操作\nthen: 结果\ncheck: unit\n").into_bytes()}];
        let index = crate::specindex::generate_index(&sources)?;
        let files = SpecFiles {
            sources,
            existing_index: Some(index.bytes().into()),
            tracked_index: Some(index.bytes().into()),
        };
        for propose in [true, false] {
            let action = if propose {
                SpecAction::Propose(crate::protocol::ProposeSpecChange {
                    reason: "source amendment".into(),
                    spec_sha256: index.sha256(),
                })
            } else {
                SpecAction::Approve(crate::protocol::ApproveSpec {
                    spec_sha256: index.sha256(),
                    decision: crate::protocol::SpecDecision::ApproveOnly,
                    note: None,
                })
            };
            let target = RunTarget::Specification(Box::new(SpecRequest {
                origin: crate::origin::Origin::User,
                action,
                files: Ok(files.clone()),
            }));
            w.store
                .submit_command(w.command(
                    if propose { "propose" } else { "approve" },
                    if propose {
                        "ProposeSpecChange"
                    } else {
                        "ApproveSpec"
                    },
                    target,
                    crate::kinds::ProducedEventKind::SpecChanged,
                )?)
                .await?;
        }
        assert_eq!(
            w.state("tasks", "D")?,
            if mode == "release" {
                "READY"
            } else {
                "CANCELLED"
            }
        );
    }
    Ok(())
}

#[tokio::test]
async fn test_064_01_cr044_spec_review_birth_report_and_no_report_equivalence() -> R {
    for reported in [false, true] {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-spec-review-equivalence-")
            .tempdir()?;
        let w = World::with_review(dir.path(), false).await?;
        assert!(w.store.open_spec_review("R", "s1", &"c".repeat(40)).await?);
        let d = w.dispatch().await?;
        let work = w
            .store
            .reader()?
            .spec_review_work(&d.task_id)?
            .ok_or("review work")?;
        let notice = w
            .store
            .runner_waiting("p1")
            .await?
            .dispatches
            .into_iter()
            .find(|n| n.attempt_id == d.attempt_id)
            .ok_or("notice")?;
        assert!(w.store.runner_received(notice, w.now).await?);
        assert!(
            w.store
                .runner_running(
                    &d.attempt_id,
                    AttemptFacts {
                        started_at: Some(crate::time::rfc3339_utc(w.now)),
                        ..Default::default()
                    },
                    json!({})
                )
                .await?
        );
        w.observe(&d.attempt_id).await?;
        let intake = if reported {
            let bytes = b"review raw output";
            let sha = crate::context::sha256_hex(bytes);
            Some(SpecReviewIntake {
                review_id: work.review_id,
                attempt_id: d.attempt_id.clone(),
                report: None,
                native: None,
                raw: ArtifactRow {
                    path: format!(".hoh/runs/R/attempts/{}/stdout.jsonl", d.attempt_id),
                    text_kind: None,
                    sha256: sha.clone().into(),
                    bytes: bytes.len() as u64,
                    mime: "application/jsonl".into(),
                    kind: "raw_log".into(),
                    name: "stdout.jsonl".into(),
                },
                raw_sha256: sha,
            })
        } else {
            None
        };
        let mut ending = completion::tests::ending();
        ending.at = w.now;
        assert!(
            w.store
                .finish_spec_review(&d.attempt_id, ending, intake)
                .await?
        );
        assert_eq!(w.state("tasks", &d.task_id)?, "ACCEPTED");
        assert_eq!(w.state("attempts", &d.attempt_id)?, "SETTLED");
    }
    Ok(())
}
#[tokio::test]
async fn test_064_01_cr044_live_mid_fanout_failure_rolls_back_every_source_member() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-mid-fanout-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let db = Connection::open(&w.path)?;
    db.execute_batch("CREATE TRIGGER cr044_fail_member BEFORE INSERT ON ui_task_facts WHEN NEW.task_id='extra-0300' BEGIN SELECT RAISE(ABORT,'member 300 failure'); END;")?;
    let tasks:Vec<_>=(0..601).map(|n|json!({"task_id":format!("extra-{n:04}"),"title":"fanout","role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-1"]})).collect();
    let before = w.store.reader()?.snapshot("R")?.ok_or("run")?.0.revision;
    assert!(
        w.store
            .import_plan("R", json!({"tasks":tasks}))
            .await
            .is_err()
    );
    assert_eq!(
        w.store.reader()?.snapshot("R")?.ok_or("run")?.0.revision,
        before
    );
    for sql in [
        "SELECT count(*) FROM tasks WHERE task_id LIKE 'extra-%'",
        "SELECT count(*) FROM ui_task_facts WHERE task_id LIKE 'extra-%'",
        "SELECT count(*) FROM ui_task_heads WHERE task_id LIKE 'extra-%'",
        "SELECT count(*) FROM events WHERE payload_json LIKE '%extra-0300%'",
    ] {
        assert_eq!(db.query_row(sql, [], |r| r.get::<_, i64>(0))?, 0);
    }
    db.execute_batch("DROP TRIGGER cr044_fail_member;")?;
    loop {
        if w.store.ui_backfill().await?.index_ready {
            break;
        }
    }
    assert_eq!(
        w.store
            .import_plan("R", json!({"tasks":tasks}))
            .await?
            .task_ids
            .len(),
        601
    );
    Ok(())
}

#[cfg(test)]
mod p09 {
    use super::*;

    /// Addendum 6 / E.4 P09: the public boundary refuses copied-value CAS before any write.
    #[tokio::test]
    async fn test_064_01_cr044_p09_public_task_cas_refused_without_writes() -> R {
        use crate::protocol::AllVariants as _;
        use std::sync::atomic::{AtomicUsize, Ordering};
        #[derive(Debug, Default)]
        struct Begun(AtomicUsize);
        impl FaultHooks for Begun {
            fn at(&self, job: &'static str, point: WritePoint) {
                if job == "Commit" && point == WritePoint::Begun {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        let hooks = std::sync::Arc::new(Begun::default());
        let dir = tempfile::Builder::new()
            .prefix("m4t03-p09-refusal-")
            .tempdir()?;
        let path = dir.path().join("state.db");
        let store = Store::open(
            &path,
            Options {
                faults: hooks.clone(),
                wal_probe: Some(selftest::test_probe(None)),
                ..Options::new(crate::spawn::Direct::shared())
            },
        )?;
        let db = Connection::open(&path)?;
        db.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/fixture','now'); INSERT INTO specs VALUES('s','p',printf('%.64c','1'),1); INSERT INTO requirements VALUES('REQ-1','s','fixture',1,'required'); INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('R','p','s','RUNNING','AUTO','now');")?;
        store.import_plan("R",json!({"tasks":[{"task_id":"D","title":"public Commit","role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-1"]}]})).await?;
        type Rows = Vec<Vec<rusqlite::types::Value>>;
        let snapshot = || -> rusqlite::Result<Vec<Rows>> {
            [
                "runs",
                "tasks",
                "ui_task_heads",
                "ui_task_facts",
                "ui_run_winner_facts",
                "events",
                "outbox",
            ]
            .into_iter()
            .map(|table| {
                let mut statement = db.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
                let columns = statement.column_count();
                statement
                    .query_map([], |row| (0..columns).map(|i| row.get(i)).collect())?
                    .collect()
            })
            .collect()
        };
        let before_seq = commands::max_seq(&db)?;
        let before = snapshot()?;
        for &target in crate::protocol::TaskState::ALL {
            for mixed in [false, true] {
                let mut commit = Commit {
                    cas: vec![StateCas {
                        id: "D".into(),
                        expected_revision: 0,
                        change: Change::Task(target),
                    }],
                    ..Default::default()
                };
                if mixed {
                    commit.cas.insert(
                        0,
                        StateCas {
                            id: "R".into(),
                            expected_revision: 1,
                            change: Change::Touch(Entity::Run),
                        },
                    );
                    commit.events.push(NewEvent {
                        project_id: "p".into(),
                        run_id: Some("R".into()),
                        event_id: "refused-event".into(),
                        kind: crate::kinds::ProducedEventKind::TaskBlocked,
                        payload: json!({"task_id":"D","from":"READY","to":"BLOCKED"}),
                        intent: Intent::Progress,
                    });
                    commit.outbox.push(NewOutbox {
                        message_id: "refused-message".into(),
                        event: 0,
                        run_id: Some("R".into()),
                        recipient_role: "commander".into(),
                        role_epoch: 1,
                        payload: json!({"refused":true}),
                    });
                }
                let refused = store.commit(commit).await;
                assert!(
                    matches!(refused, Err(PersistError::UnauditedStateChange {
            ref id, change: Change::Task(actual)
        }) if id == "D" && actual == target),
                    "P09 must refuse public Task CAS: {refused:?}"
                );
                assert_eq!(
                    hooks.0.load(Ordering::SeqCst),
                    0,
                    "public refusal must precede the writer transaction"
                );
                assert_eq!(
                    commands::max_seq(&db)?,
                    before_seq,
                    "refusal cannot append an event"
                );
                assert_eq!(
                    snapshot()?,
                    before,
                    "authority, derived heads/facts, revisions and outbox stay unchanged"
                );
            }
        }
        // Touch(Task) changes only the revision, which Appendix E does not copy.
        let touched = store
            .commit(Commit {
                cas: vec![StateCas {
                    id: "D".into(),
                    expected_revision: 0,
                    change: Change::Touch(Entity::Task),
                }],
                ..Default::default()
            })
            .await?;
        assert_eq!(touched.revisions, vec![1]);
        assert_eq!(hooks.0.load(Ordering::SeqCst), 1);
        let after = snapshot()?;
        assert_eq!(after[0], before[0]);
        assert_eq!(
            after[2..],
            before[2..],
            "revision-only touch preserves all copied values and source seq"
        );
        assert_eq!(
            db.query_row(
                "SELECT state,revision FROM tasks WHERE task_id='D'",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            )?,
            ("READY".into(), 1)
        );
        Ok(())
    }
}

#[cfg(test)]
mod costs {
    use super::super::{backfill, begin_new_generation};
    use super::*;
    #[derive(Debug, Default)]
    struct BackfillCost {
        begun: std::sync::Mutex<Option<std::time::Instant>>,
        batches: std::sync::Mutex<Vec<(f64, backfill::Stats)>>,
    }
    impl FaultHooks for BackfillCost {
        fn at(&self, job: &'static str, point: WritePoint) {
            if job != "UiBackfill" {
                return;
            }
            if point == WritePoint::Begun {
                *self
                    .begun
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(std::time::Instant::now());
            }
            if point == WritePoint::Committed
                && let Some(start) = self
                    .begun
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
            {
                self.batches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((start.elapsed().as_secs_f64() * 1000., backfill::stats()));
            }
        }
    }
    #[tokio::test]
    #[ignore = "CR-044 reducer-heavy real producer backfill cost; explicit release run under shared slot"]
    async fn cr044_cost_reducer_heavy_two_runs_large_payload_and_publications() -> R {
        let dir = tempfile::Builder::new()
            .prefix("m4t03-heavy-backfill-cost-")
            .tempdir()?;
        let w = World::new(dir.path()).await?;
        let d = w.dispatch().await?;
        w.start(&d).await?;
        let candidate = w.freeze(&d).await?;
        let pair = w.verifier_pair().await?;
        let qa = pair
            .iter()
            .find(|v| v.task_id.ends_with("/qa"))
            .ok_or("qa")?;
        for n in 0..601 {
            let mut record = evidence::tests::recording(
                &format!("publication-{n:04}"),
                &candidate,
                &qa.attempt_id,
            );
            record.rows[0].ac_id = "AC-1-01".into();
            w.store.record_evidence(record).await?;
        }
        w.settle_pair(&pair, "PASS").await?;
        w.store
            .reconcile_verification("R", Default::default())
            .await?;
        Connection::open(&w.path)?.execute_batch("INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('R2','p1','s1','RUNNING','AUTO','2026-11-28T00:00:00Z');")?;
        for run in ["R", "R2"] {
            let tasks:Vec<_>=(0..1201).map(|n|json!({"task_id":format!("{run}/fanout-{n:04}"),"title":"x".repeat(5000),"role":"qa","writer":false,"depends_on":[],"requirement_ids":["REQ-1"]})).collect();
            w.store.import_plan(run, json!({"tasks":tasks})).await?;
        }
        w.store
            .submit_command(w.command(
                "cancel",
                "CancelRun",
                RunTarget::To(crate::protocol::RunState::CancelRequested),
                crate::kinds::ProducedEventKind::RunCancelRequested,
            )?)
            .await?;
        assert_eq!(
            w.store
                .finish_cancel(
                    "R",
                    json!({"fixture":"workspace"}),
                    Default::default(),
                    w.now
                )
                .await?,
            Finished::Cancelled
        );
        let path = w.path.clone();
        let ended = w.store.writer_ended();
        drop(w);
        assert!(ended.await);
        let db = Connection::open(&path)?;
        let max = commands::max_seq(&db)?;
        let read = |generation: i64,
                    table: &str,
                    cols: &str,
                    order: &str|
         -> R<Vec<Vec<rusqlite::types::Value>>> {
            let mut q = db.prepare(&format!(
                "SELECT {cols} FROM {table} WHERE generation=?1 ORDER BY {order}"
            ))?;
            let n = q.column_count();
            Ok(
                q.query_map([generation], |r| (0..n).map(|i| r.get(i)).collect())?
                    .collect::<Result<_, _>>()?,
            )
        };
        let tables = [
            (
                "ui_task_facts",
                "seq,task_id,run_id,birth,state,running_count,running_attempt_id,rank_known,started_sec,started_ns",
                "task_id,seq",
            ),
            (
                "ui_task_heads",
                "task_id,run_id,state,known,started_sec,started_ns",
                "task_id",
            ),
            (
                "ui_attempt_heads",
                "attempt_id,task_id,state,started_at",
                "attempt_id",
            ),
            ("ui_run_winner_facts", "run_id,seq,task_id", "run_id,seq"),
            (
                "ui_evidence_publications",
                "evidence_id,seq",
                "evidence_id,seq",
            ),
        ];
        // Fixture starts a replacement through the production hole-repair primitive. No debug-only timing path.
        db.execute_batch("BEGIN IMMEDIATE")?;
        begin_new_generation(&db, 1, max)?;
        db.execute_batch("COMMIT")?;
        let hooks = std::sync::Arc::new(BackfillCost::default());
        let start = std::time::Instant::now();
        let store = Store::open(
            &path,
            Options {
                faults: hooks.clone(),
                wal_probe: Some(selftest::test_probe(None)),
                ..Options::new(crate::spawn::Direct::shared())
            },
        )?;
        let open_ms = start.elapsed().as_secs_f64() * 1000.;
        let begin = std::time::Instant::now();
        loop {
            if store.ui_backfill().await?.index_ready {
                break;
            }
        }
        let backfill_ms = begin.elapsed().as_secs_f64() * 1000.;
        for (table, cols, order) in tables {
            assert_eq!(
                read(1, table, cols, order)?,
                read(2, table, cols, order)?,
                "{table}"
            );
        }
        let raw=hooks.batches.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().map(|(ms,s)|json!({"commit_ms":ms,"derived_rows":s.rows,"input_bytes":s.input,"carried_bytes":s.carried})).collect::<Vec<_>>();
        let mut timings: Vec<_> = raw.iter().filter_map(|v| v["commit_ms"].as_f64()).collect();
        timings.sort_by(f64::total_cmp);
        eprintln!(
            "CR044_HEAVY_BACKFILL_COST {}",
            json!({"events":max,"runs":2,"large_plan_members":2402,"title_bytes_each":5000,"publications":601,"attempts":3,"source":"actual Store producers, synthetic metadata/reports; full authority oracle during setup, disabled during timed production backfill","replacement_trigger":"same production primitive as hole repair; not migration or Host startup timing","open_ms":open_ms,"backfill_ms":backfill_ms,"batch_p95_ms":timings[(timings.len()*95).div_ceil(100)-1],"batch_max_ms":timings.last(),"batches":raw,"live_rebuild_all_columns_equal":true,"self_test":"not acceptance"})
        );
        let ended = store.writer_ended();
        drop(store);
        assert!(ended.await);
        Ok(())
    }
}

// debug_rebuild_ui_index exists only with debug_assertions, like the other rebuild proofs here.
#[cfg(debug_assertions)]
#[tokio::test]
async fn cr046_rev2_real_producer_baseline_accept_complete_invalid_equivalence() -> R {
    let dir = tempfile::Builder::new()
        .prefix("cr046-rev2-producer-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let d = w.dispatch().await?;
    w.start(&d).await?;
    let candidate = w.freeze(&d).await?;
    let pair = w.verifier_pair().await?;
    let qa = pair
        .iter()
        .find(|v| v.task_id.ends_with("/qa"))
        .ok_or("qa")?;
    let mut record = evidence::tests::recording("cr046-pass", &candidate, &qa.attempt_id);
    record.rows[0].ac_id = "AC-1-01".into();
    w.store.record_evidence(record).await?;
    w.settle_pair(&pair, "PASS").await?;
    for _ in 0..3 {
        issues::tests::reconcile(&w.store).await?;
    }
    let db = Connection::open(&w.path)?;
    let state: String = db.query_row(
        "SELECT state FROM candidates WHERE candidate_id=?1",
        [&candidate],
        |r| r.get(0),
    )?;
    assert_eq!(state, "ACCEPTED");
    w.commander()?;
    for (i, to) in ["VERIFYING", "COMPLETED"].into_iter().enumerate() {
        let revision: i64 =
            db.query_row("SELECT revision FROM runs WHERE run_id='R'", [], |r| {
                r.get(0)
            })?;
        let message: crate::protocol::Message = serde_json::from_value(json!({
            "schema_version":"1.0","message_id":format!("cr046-decision-{i}"),"run_id":"R","task_id":"-","attempt_id":"-",
            "sender_role":"commander","recipient_role":"runtime","role_epoch":1,"correlation_id":"cr046","causation_id":null,
            "idempotency_key":format!("cr046-decision-{i}"),"expected_revision":revision,"spec_sha256":"1".repeat(64),
            "candidate_id":candidate,"kind":"decision","payload":{"kind":"transition_run","to_state":to,"accepted_requirements":["REQ-1"],"reason":"CR046 real producer proof"}
        }))?;
        let result = w
            .store
            .decide(
                crate::decision::Proposal::from_message(&message)?,
                w.context(),
            )
            .await?;
        assert!(
            matches!(result, Decided::Applied { .. }),
            "{to}: {result:?}"
        );
    }
    let winner:Option<String>=db.query_row("SELECT candidate_id FROM ui_project_baseline_facts WHERE generation=1 ORDER BY seq DESC LIMIT 1",[],|r|r.get(0))?;
    assert_eq!(winner.as_deref(), Some(candidate.as_str()));
    // CR046-400: the oracle compares the COMPLETED Run's frontier candidate and accepted_seq with the
    // authority's ACCEPTED candidate and its child_id(c,"accepted") event seq.
    let other = format!("{candidate}-cr046-other");
    for (label, sql) in [
        (
            "re-stamped accepted_seq",
            "UPDATE ui_project_baseline_runs SET accepted_seq=(SELECT max(seq) FROM events) WHERE generation=1 AND run_id='R'".to_owned(),
        ),
        (
            "other candidate",
            format!("INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) SELECT '{other}',run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,'STALE',created_at FROM candidates WHERE candidate_id='{candidate}'; UPDATE ui_project_baseline_runs SET candidate_id='{other}' WHERE generation=1 AND run_id='R'"),
        ),
    ] {
        cr046_rev3_audit_outcome(&db, label, &sql, false)?;
    }
    let mut invalid = evidence::tests::recording("cr046-invalid", &candidate, &qa.attempt_id);
    invalid.source = RecordingSource::Recovery;
    invalid.record.source_unchanged = false;
    invalid.outcome = crate::verification::Outcome {
        status: crate::verification::Status::Invalid,
        reason: None,
    };
    invalid.reasons = vec!["SOURCE_CHANGED"];
    invalid.tree_after = json!({"head":"a","tree":"b","diff":"c"});
    invalid.integrity = vec!["source changed: src/lib.rs".into()];
    invalid.rows[0].ac_id = "AC-1-01".into();
    invalid.rows[0].status = "INVALID";
    invalid.rows[0].reason = "SOURCE_CHANGED".into();
    w.store.record_evidence(invalid).await?;
    let state: String = db.query_row(
        "SELECT state FROM candidates WHERE candidate_id=?1",
        [&candidate],
        |r| r.get(0),
    )?;
    assert_eq!(state, "INVALID");
    let winner:Option<String>=db.query_row("SELECT candidate_id FROM ui_project_baseline_facts WHERE generation=1 ORDER BY seq DESC LIMIT 1",[],|r|r.get(0))?;
    assert_eq!(winner, None);
    let live = super::cr046::snapshot(&db, 1)?;
    let build = w.store.debug_rebuild_ui_index(false).await?;
    for n in 0..100 {
        let ready = w.store.ui_backfill().await?;
        if ready.index_ready {
            break;
        }
        assert!(n < 99, "producer backfill did not finish");
    }
    assert_eq!(super::cr046::snapshot(&db, build.generation)?, live);
    eprintln!(
        "CR046_EQ real_producer freeze_round_accept_complete_invalid live=backfill rows={}",
        live.len()
    );
    Ok(())
}

#[tokio::test]
async fn cr046_rev2_audit_refuses_frontier_authority_mismatch() -> R {
    let dir = tempfile::Builder::new()
        .prefix("cr046-rev2-audit-")
        .tempdir()?;
    let w = World::new(dir.path()).await?;
    let d = w.dispatch().await?;
    w.start(&d).await?;
    let candidate = w.freeze(&d).await?;
    let db = Connection::open(&w.path)?;
    for (label, sql) in [
        (
            "accepted",
            "UPDATE ui_project_baseline_runs SET candidate_state='ACCEPTED',accepted_seq=1 WHERE generation=1 AND run_id='R'",
        ),
        (
            "completed",
            "UPDATE ui_project_baseline_runs SET completed=1 WHERE generation=1 AND run_id='R'",
        ),
    ] {
        db.execute_batch("BEGIN")?;
        super::audit::begin(&db, true)?;
        db.execute_batch(sql)?;
        let result = super::audit::verify(&db);
        assert!(
            matches!(result,Err(PersistError::IntegrityViolation(ref s)) if s.contains("CR046_EQUIVALENCE")),
            "audit must reject {label}: {result:?}"
        );
        db.execute_batch("ROLLBACK")?;
    }
    // CR046-401 narrowed by CR046-700: the one stated exclusion. On a Run that is not COMPLETED,
    // the candidate was accepted (its real `child_id(c,"accepted")` event), judged
    // `evidence_unrecoverable` (its real `child_id(c,"stale")` event keeps ACCEPTED), and then
    // recovery's spec_changed turned it STALE without an event; the frontier stays ACCEPTED.
    // The events go through the writer's one insert function, in the rolled-back transaction.
    let write = |db: &Connection,
                 event_id: String,
                 kind: crate::kinds::ProducedEventKind,
                 payload: serde_json::Value|
     -> R<i64> {
        let intent = if super::super::hold::RECORD_KINDS.contains(&kind) {
            Intent::Record
        } else {
            Intent::Progress
        };
        Ok(super::super::writer::insert_event(
            db,
            &NewEvent {
                project_id: "p1".into(),
                run_id: Some("R".into()),
                event_id,
                kind,
                payload,
                intent,
            },
        )?)
    };
    let accept = |db: &Connection| -> R<i64> {
        write(
            db,
            crate::ids::child_id(&candidate, "accepted"),
            crate::kinds::ProducedEventKind::CandidateAccepted,
            json!({"candidate_id": candidate, "join_id": "cr046-700"}),
        )
    };
    let judge = |db: &Connection, reason: &str| -> R<i64> {
        let (id, kind) = super::super::recovery::judgment(&candidate);
        write(
            db,
            id,
            kind,
            json!({"candidate_id": candidate, "reason": reason}),
        )
    };
    let refreeze = |db: &Connection| -> R<i64> {
        let other = format!("{candidate}-cr046-700");
        db.execute(
            "INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) SELECT ?2,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,'FROZEN',created_at FROM candidates WHERE candidate_id=?1",
            [&candidate, &other],
        )?;
        write(
            db,
            crate::ids::child_id(&other, "frozen"),
            crate::kinds::ProducedEventKind::CandidateFrozen,
            json!({"candidate_id": other, "superseded": [candidate], "source_path": "/repo"}),
        )
    };
    // Recovery's event-less spec_changed, and the frontier the exclusion is about: the
    // candidate ACCEPTED at `accepted_seq`.
    let event_less_stale = |db: &Connection, accepted_seq: i64| -> R {
        db.execute(
            "UPDATE candidates SET state='STALE' WHERE candidate_id=?1",
            [&candidate],
        )?;
        db.execute(
            "UPDATE ui_project_baseline_runs SET candidate_id=?1,git_commit=(SELECT git_commit FROM candidates WHERE candidate_id=?1),candidate_state='ACCEPTED',accepted_seq=?2 WHERE generation=1 AND run_id='R'",
            rusqlite::params![candidate, accepted_seq],
        )?;
        Ok(())
    };
    let mut wrong = Vec::new();
    wrong.extend(cr046_700_audit_outcome(
        &db,
        "event-less STALE of a judged ACCEPTED candidate on a Run that is not COMPLETED",
        |db| {
            let accepted = accept(db)?;
            judge(db, "evidence_unrecoverable")?;
            event_less_stale(db, accepted)
        },
        true,
    )?);
    // CR046-700: each negative below passed the wide exclusion (Run not COMPLETED, authority STALE).
    wrong.extend(cr046_700_audit_outcome(
        &db,
        "a judgment with an event whose reason is spec_changed",
        |db| {
            let accepted = accept(db)?;
            judge(db, "spec_changed")?;
            event_less_stale(db, accepted)
        },
        false,
    )?);
    wrong.extend(cr046_700_audit_outcome(
        &db,
        "a candidate.frozen{superseded:[c]} after the acceptance that the frontier missed",
        |db| {
            let accepted = accept(db)?;
            judge(db, "evidence_unrecoverable")?;
            refreeze(db)?;
            event_less_stale(db, accepted)
        },
        false,
    )?);
    wrong.extend(cr046_700_audit_outcome(
        &db,
        "a tampered STALE frontier accepted_seq",
        |db| {
            accept(db)?;
            let judged = judge(db, "evidence_unrecoverable")?;
            event_less_stale(db, judged)
        },
        false,
    )?);
    // Every scenario is evaluated before the verdict, so a red names each one that is wrong.
    assert!(wrong.is_empty(), "CR046-700 oracle outcomes: {wrong:#?}");
    Ok(())
}

/// Run `setup` in a rolled-back transaction between the oracle's begin and verify (CR046-700).
/// The outcome is printed; a wrong one is returned for the caller's verdict.
fn cr046_700_audit_outcome(
    db: &Connection,
    label: &str,
    setup: impl Fn(&Connection) -> R,
    accepted: bool,
) -> R<Option<String>> {
    db.execute_batch("BEGIN")?;
    super::audit::begin(db, true)?;
    let done = setup(db);
    let result = done.map(|()| super::audit::verify(db));
    db.execute_batch("ROLLBACK")?;
    let result = result?;
    let right = if accepted {
        result.is_ok()
    } else {
        matches!(result,Err(PersistError::IntegrityViolation(ref s)) if s.contains("CR046_EQUIVALENCE"))
    };
    let verb = if accepted { "accept" } else { "reject" };
    eprintln!(
        "CR046_700 {label}: must {verb}, got {result:?} -> {}",
        if right { "ok" } else { "WRONG" }
    );
    Ok((!right).then(|| format!("audit must {verb} {label}: {result:?}")))
}

/// Run `sql` in a rolled-back transaction between the oracle's begin and verify. Its one user is
/// the debug-only real-producer equivalence test.
#[cfg(debug_assertions)]
fn cr046_rev3_audit_outcome(db: &Connection, label: &str, sql: &str, accepted: bool) -> R {
    db.execute_batch("BEGIN")?;
    super::audit::begin(db, true)?;
    db.execute_batch(sql)?;
    let result = super::audit::verify(db);
    db.execute_batch("ROLLBACK")?;
    if accepted {
        assert!(result.is_ok(), "audit must accept {label}: {result:?}");
    } else {
        assert!(
            matches!(result,Err(PersistError::IntegrityViolation(ref s)) if s.contains("CR046_EQUIVALENCE")),
            "audit must reject {label}: {result:?}"
        );
    }
    Ok(())
}
