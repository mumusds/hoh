//! Synthetic metadata and result artifacts driving real Store lifecycle producers (no agent process).
use super::*;
use hoh_core::persistence::*;
use hoh_core::verification::{FileRef, Manifest, NamedRef, Outcome, Record, Runner, Status};
use std::time::SystemTime;

pub(super) fn read(path: &Path, sql: &str) -> R<Value> {
    let out=std::process::Command::new("python3").arg("-c").arg("import json,sqlite3,sys;print(json.dumps(sqlite3.connect(sys.argv[1]).execute(sys.argv[2]).fetchall()))").arg(path).arg(sql).output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}
fn object(id: &str, kind: &str) -> ArtifactRow {
    let sha256 = sha256(id.as_bytes());
    ArtifactRow {
        path: hoh_core::objects::relative_path(&sha256),
        text_kind: None,
        sha256: sha256.into(),
        bytes: 10,
        mime: "application/json".into(),
        kind: kind.into(),
        name: format!("{kind}.json"),
    }
}
fn numbered(n: char, kind: &str) -> ArtifactRow {
    let sha256 = n.to_string().repeat(64);
    ArtifactRow {
        path: hoh_core::objects::relative_path(&sha256),
        text_kind: None,
        sha256: sha256.into(),
        bytes: 10,
        mime: "application/json".into(),
        kind: kind.into(),
        name: format!("{kind}.json"),
    }
}
pub(super) struct World<'a> {
    pub store: &'a Store,
    pub path: &'a Path,
    pub project: &'a str,
    pub run: String,
    pub spec: String,
    pub source: String,
    pub candidate: String,
    pub now: SystemTime,
}
impl<'a> World<'a> {
    pub async fn pending_round(
        store: &'a Store,
        path: &'a Path,
        project: &'a str,
        run: &str,
        members: usize,
        consult: bool,
    ) -> R<Self> {
        let spec = format!("{run}-spec");
        let source = format!("{run}-source");
        seed_sql(
            path,
            &format!(
                "INSERT INTO specs SELECT '{spec}','{project}',printf('%.64c','1'),coalesce(max(revision),0)+1 FROM specs WHERE project_id='{project}'; INSERT INTO requirements VALUES('REQ-1','{spec}','fixture',1,'required'); INSERT INTO acceptance_criteria VALUES('AC-1-01','REQ-1','{spec}',json_object('id','AC-1-01','given','g','when','w','then','t','test_id','TEST-1'),'unit'); INSERT INTO runs(run_id,project_id,spec_id,state,mode,revision,created_at) VALUES('{run}','{project}','{spec}','RUNNING','AUTO',1,'2026-11-28T00:00:00Z');"
            ),
        )?;
        for (role, agent) in [
            ("developer", "claude"),
            ("qa", "pi"),
            ("reviewer", "codex"),
            ("researcher", "pi"),
        ] {
            seed_sql(
                path,
                &format!(
                    "INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES('{run}-{role}','{agent}','{role}','fixture','{{}}'); INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES('{run}','{role}','{agent}','{run}-{role}',1,1,'2026-11-28T00:00:00Z');"
                ),
            )?;
        }
        let mut w = Self {
            store,
            path,
            project,
            run: run.into(),
            spec,
            source,
            candidate: String::new(),
            now: SystemTime::now(),
        };
        let spec_revision = read(
            path,
            &format!("SELECT revision FROM specs WHERE spec_id='{}'", w.spec),
        )?[0][0]
            .as_i64()
            .ok_or("spec revision")?;
        w.event("review-fixture",ProducedEventKind::SpecReviewReported,json!({"review_id":"fixture","spec_id":w.spec,"spec_revision":spec_revision,"status":"PASS","state":"CURRENT","reasons":[],"session_id":format!("{run}-reviewer"),"findings":[]})).await?;
        store.import_plan(run,json!({"tasks":[{"task_id":w.source,"title":"source","role":"developer","writer":true,"depends_on":[],"requirement_ids":["REQ-1"]}]})).await?;
        let d = w.dispatch().await?;
        assert_eq!(d.task_id, w.source);
        w.start(&d).await?;
        if consult {
            w.finished_consult(&d).await?;
        }
        w.observe(&d.attempt_id).await?;
        let spec = numbered('1', "spec");
        let env = numbered('2', "environment");
        let plan = numbered('3', "test_plan");
        let file = |path: &str, o: &ArtifactRow| FileRef {
            path: path.into(),
            sha256: o.sha256.to_string(),
        };
        let sealed = Manifest {
            git_commit: "a".repeat(40),
            git_tree: sha256(run.as_bytes())[..40].into(),
            spec: file("docs/spec/index.json", &spec),
            environment: file(".hoh/environment.json", &env),
            test_plan: file("tests/check-plan.json", &plan),
            source_files: vec![FileRef {
                path: "src/lib.rs".into(),
                sha256: "4".repeat(64),
            }],
        }
        .seal();
        w.candidate = sealed.candidate_id.clone();
        let result = serde_json::from_value(
            json!({"schema_version":"1.0","run_id":run,"task_id":d.task_id,"attempt_id":d.attempt_id,"role":"developer","role_epoch":1,"status":"COMPLETED","summary":"synthetic result for real Store test","candidate_id":null,"evidence":[],"issues":[],"next_action":"verify"}),
        )?;
        assert!(matches!(
            store
                .complete_writer_attempt(WriterCompletion {
                    attempt_id: d.attempt_id,
                    ending: w.ending(),
                    outcome: WriterOutcome::Freeze {
                        job: Box::new(Freeze {
                            diff: Default::default(),
                            run_id: run.into(),
                            sealed,
                            export: object(run, "candidate"),
                            inputs: vec![spec, env, plan]
                        }),
                        result: Box::new(result),
                        self_tests: Default::default()
                    }
                })
                .await?,
            WriterCompleted::Verifying { .. }
        ));
        let mut pair = Vec::new();
        for _ in 0..2 {
            let v = w.dispatch().await?;
            w.start(&v).await?;
            w.event(
                &format!("{}/context", v.attempt_id),
                ProducedEventKind::ContextPacked,
                json!({"attempt_id":v.attempt_id,"confirm_ids":[]}),
            )
            .await?;
            pair.push(v);
        }
        let qa = pair
            .iter()
            .find(|v| v.task_id.ends_with("/qa"))
            .ok_or("qa")?;
        for n in 0..members {
            store
                .record_evidence(w.recording(&qa.attempt_id, n))
                .await?;
        }
        for v in pair {
            w.observe(&v.attempt_id).await?;
            let role = if v.task_id.ends_with("/qa") {
                "qa"
            } else {
                "reviewer"
            };
            let session = format!("{run}-{role}");
            let report = object(&format!("{run}/{role}/report"), "independent_report");
            let native_attempt = object(&format!("{run}/{role}/native"), "native_attempt");
            let raw_session = object(&format!("{run}/{role}/raw"), "raw_log");
            let rf = |o: &ArtifactRow| hoh_core::verification::report::ObjectRef {
                path: o.path.clone(),
                sha256: o.sha256.to_string(),
            };
            let report_json = hoh_core::verification::report::build(
                &json!({"status":"PASS","scope":["AC-1-01"],"findings":[]}),
                role,
                &session,
                (&w.candidate, &"1".repeat(64)),
                &rf(&raw_session),
                &rf(&native_attempt),
            )?;
            store
                .complete_verifier_attempt(VerifierCompletion {
                    attempt_id: v.attempt_id,
                    ending: w.ending(),
                    outcome: VerifierOutcome::Settle {
                        report: Box::new(VerifierReport {
                            role: role.into(),
                            status: "PASS".into(),
                            findings: vec![],
                            report,
                            native_attempt,
                            report_json,
                            raw_session,
                            native_session_ids: vec![session],
                            native_status: "COMPLETED".into(),
                            confirmations: vec![],
                        }),
                    },
                })
                .await?;
        }
        Ok(w)
    }
    fn ending(&self) -> Ending {
        Ending {
            success: true,
            detail: "fixture end".into(),
            class: hoh_core::retry::FailureClass::Transient { retry_after: None },
            at: self.now,
            draw: 0,
            observed: Default::default(),
            unknown_effect: false,
        }
    }
    pub async fn dispatch(&self) -> R<Dispatched> {
        Ok(self
            .store
            .schedule_round(
                &self.run,
                hoh_core::decision::Context {
                    now: Some(self.now),
                    reader_slots: Some(8),
                    required_capabilities: [
                        ("developer".into(), Default::default()),
                        ("qa".into(), Default::default()),
                        ("reviewer".into(), Default::default()),
                        ("researcher".into(), Default::default()),
                    ]
                    .into(),
                    ..Default::default()
                },
            )
            .await?
            .dispatched
            .ok_or("dispatch")?)
    }
    pub async fn start(&self, d: &Dispatched) -> R {
        let notice = self
            .store
            .runner_waiting(self.project)
            .await?
            .dispatches
            .into_iter()
            .find(|n| n.attempt_id == d.attempt_id)
            .ok_or("notice")?;
        assert!(self.store.runner_received(notice, self.now).await?);
        assert!(
            self.store
                .runner_running(
                    &d.attempt_id,
                    AttemptFacts {
                        started_at: Some(hoh_core::time::rfc3339_utc(self.now)),
                        ..Default::default()
                    },
                    json!({})
                )
                .await?
        );
        Ok(())
    }
    async fn observe(&self, id: &str) -> R {
        assert!(
            self.store
                .runner_effect(
                    id,
                    &hoh_core::reconcile::work_key(id),
                    hoh_core::reconcile::EffectState::Started,
                    hoh_core::reconcile::EffectState::Observed,
                    json!({"success":true})
                )
                .await?
        );
        Ok(())
    }
    async fn event(&self, id: &str, kind: ProducedEventKind, payload: Value) -> R {
        self.store
            .commit(Commit {
                events: vec![NewEvent {
                    project_id: self.project.into(),
                    run_id: Some(self.run.clone()),
                    event_id: format!("{}/{id}", self.run),
                    kind,
                    payload,
                    intent: Intent::Progress,
                }],
                ..Default::default()
            })
            .await?;
        Ok(())
    }
    fn recording(&self, attempt: &str, n: usize) -> Recording {
        let id = format!("{}/publication-{n:04}", self.run);
        let dir = format!(".hoh/evidence/{}/{id}", self.candidate);
        let named = |name: &str, c: char| FileRef {
            path: format!("{dir}/{name}"),
            sha256: c.to_string().repeat(64),
        };
        Recording {
            record: Record {
                schema_version: "1.1".into(),
                record_type: "command_execution".into(),
                started: true,
                record_id: id.clone(),
                check_id: "unit".into(),
                candidate_id: self.candidate.clone(),
                spec_sha256: "1".repeat(64),
                mode: "product".into(),
                command: vec!["fixture".into()],
                cwd: ".".into(),
                started_at: "2026-11-28T00:00:00Z".into(),
                finished_at: "2026-11-28T00:00:01Z".into(),
                duration_seconds: 1.,
                exit_code: 0,
                timed_out: false,
                stdout: named("stdout.log", '5'),
                stderr: named("stderr.log", '6'),
                candidate_manifest: FileRef {
                    path: object(&self.run, "candidate").path,
                    sha256: object(&self.run, "candidate").sha256.to_string(),
                },
                source_unchanged: true,
                environment_sha256: "2".repeat(64),
                test_plan_sha256: "3".repeat(64),
                artifacts: vec![NamedRef {
                    name: "test-results.jsonl".into(),
                    path: format!("{dir}/test-results.jsonl"),
                    sha256: "7".repeat(64),
                }],
                missing_artifacts: vec![],
                producer_attempt_id: attempt.into(),
                runner: Runner {
                    tool: "hoh".into(),
                    euid: 1000,
                    boot_id: None,
                },
            },
            record_object: object(&id, "execution"),
            objects: vec![
                numbered('5', "stdout"),
                numbered('6', "stderr"),
                numbered('7', "artifact"),
            ],
            outcome: Outcome {
                status: Status::Pass,
                reason: None,
            },
            reasons: vec![],
            tree_before: json!({}),
            tree_after: json!({}),
            clock: json!({}),
            observations: vec![json!({"test_id":"TEST-1","status":"PASS"})],
            rows: vec![AcceptanceRow {
                ac_id: "AC-1-01".into(),
                spec_id: self.spec.clone(),
                status: "PASS",
                reason: "fixture result".into(),
                failing: vec![],
            }],
            integrity: vec![],
            source: RecordingSource::Run,
        }
    }
    async fn finished_consult(&self, parent: &Dispatched) -> R {
        let revision = read(
            self.path,
            &format!(
                "SELECT revision FROM tasks WHERE task_id='{}'",
                parent.task_id
            ),
        )?[0][0]
            .as_i64()
            .ok_or("revision")?;
        let id = format!("{}/consult", self.run);
        let request = serde_json::from_value(
            json!({"schema_version":"1.0","message_id":id,"run_id":self.run,"task_id":parent.task_id,"attempt_id":parent.attempt_id,"sender_role":"developer","recipient_role":"researcher","role_epoch":1,"correlation_id":id,"causation_id":null,"idempotency_key":id,"expected_revision":revision,"spec_sha256":"1".repeat(64),"candidate_id":null,"kind":"query","payload":{"intent":"consult","question":"fixture consultation","budget":{"wall_seconds":100},"deadline":"2099-01-01T00:00:00Z"}}),
        )?;
        let reply = self
            .store
            .consult_request(request)
            .await?
            .ok_or("consult")?;
        let id = reply["task_id"].as_str().ok_or("child")?;
        let d = self.dispatch().await?;
        assert_eq!(d.task_id, id);
        self.start(&d).await?;
        self.observe(&d.attempt_id).await?;
        let result = json!({"schema_version":"1.0","run_id":self.run,"task_id":d.task_id,"attempt_id":d.attempt_id,"role":"researcher","role_epoch":1,"status":"COMPLETED","summary":"fixture consult","candidate_id":null,"evidence":[],"issues":[],"next_action":"return"});
        let mut ending = self.ending();
        ending.observed.messages = vec![result.to_string()];
        self.store.runner_finished(&d.attempt_id, ending).await?;
        Ok(())
    }
}

#[tokio::test]
async fn cr044_actual_round_fixture_closes_and_preserves_consult() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-round-fixture-")
        .tempdir()?;
    let host = Host::start(config(dir.path())).await?;
    let path = dir.path().join(".hoh/state.db");
    let w = World::pending_round(host.store(), &path, &host.project_id, "R", 601, true).await?;
    host.store()
        .reconcile_verification("R", Default::default())
        .await?;
    let rows = read(
        &path,
        "SELECT count(*) FROM ui_evidence_publications WHERE generation=1",
    )?;
    assert_eq!(rows[0][0], 601);
    assert_eq!(
        read(
            &path,
            &format!("SELECT state FROM tasks WHERE task_id='{}'", w.source)
        )?[0][0],
        "ACCEPTED"
    );
    assert_eq!(
        read(
            &path,
            "SELECT count(*) FROM tasks t WHERE state='IMPLEMENTED' AND EXISTS(SELECT 1 FROM events e WHERE kind='task.consult_finished' AND json_extract(payload_json,'$.task_id')=t.task_id)"
        )?[0][0],
        1
    );
    assert!(host.shutdown().await);
    Ok(())
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect()
}
