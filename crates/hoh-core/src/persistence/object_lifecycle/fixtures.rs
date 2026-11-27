//! Debug fixture construction only; roots are actual authority rows and producer payload structures.
use super::*;
use rusqlite::Transaction;
use serde_json::{Value, json};
use std::path::Path;
struct Fixture<'a> {
    tx: &'a Transaction<'a>,
    root: &'a Path,
    project: String,
    expected: Vec<(String, String)>,
}
impl Fixture<'_> {
    fn put(
        &mut self,
        label: &str,
        value: Value,
        registered: bool,
    ) -> Result<ArtifactRow, PersistError> {
        let bytes = if value.is_null() {
            format!("unique root body: {label}").into_bytes()
        } else {
            value.to_string().into_bytes()
        };
        let sha = crate::objects::put_checked(self.root, &bytes, 0, None)
            .map_err(|e| PersistError::Storage(e.to_string()))?;
        let row = ArtifactRow {
            path: crate::objects::relative_path(&sha),
            sha256: sha,
            bytes: bytes.len() as u64,
            mime: "application/json".into(),
            kind: "fixture".into(),
            name: label.into(),
        };
        if registered {
            super::super::runner::register(self.tx, std::slice::from_ref(&row))?;
        }
        self.expected.push((label.into(), row.sha256.to_string()));
        Ok(row)
    }
    fn event(&self, kind: &str, payload: Value) -> Result<i64, PersistError> {
        let kind = crate::kinds::ProducedEventKind::parse(kind)
            .ok_or_else(|| PersistError::Storage("fixture kind".into()))?;
        writer::insert_event(
            self.tx,
            &super::super::NewEvent {
                project_id: self.project.clone(),
                event_id: format!("gc-fixture-{}", kind.as_str()),
                run_id: None,
                kind,
                payload,
                intent: writer::Intent::Progress,
            },
        )
    }
}
fn aid(a: &ArtifactRow) -> String {
    super::super::runner::artifact_id(&a.sha256, &a.path)
}
fn rf(a: &ArtifactRow) -> Value {
    json!({"path":a.path,"sha256":a.sha256})
}

pub(in crate::persistence) fn seed(
    conn: &mut Connection,
    ctx: &writer::Ctx<'_>,
) -> Result<Vec<(String, String)>, PersistError> {
    let root = conn
        .path()
        .and_then(|p| Path::new(p).parent())
        .and_then(Path::parent)
        .ok_or_else(|| PersistError::Storage("fixture root".into()))?
        .to_owned();
    let tx = writer::begin(conn, ctx)?;
    let project: String = tx
        .query_row("SELECT project_id FROM projects LIMIT 1", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    let mut f = Fixture {
        tx: &tx,
        root: &root,
        project: project.clone(),
        expected: vec![],
    };
    tx.execute(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('gc-spec',?1,?2,1)",
        params![project, "0".repeat(64)],
    )
    .map_err(sqlite_error)?;
    tx.execute("INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('gc-run',?1,'gc-spec','RUNNING','AUTO','2026-01-01T00:00:00Z')",[&project]).map_err(sqlite_error)?;
    tx.execute("INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('gc-task','gc-run','gc-spec','RUNNING','developer',0)",[]).map_err(sqlite_error)?;
    tx.execute("INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES('gc-session','codex','reviewer','fixture','{}')",[]).map_err(sqlite_error)?;
    tx.execute("INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision) VALUES('gc-attempt','gc-task','gc-session','RUNNING',1,1,0)",[]).map_err(sqlite_error)?;
    let input = f.put("candidate-input", Value::Null, true)?;
    let environment = f.put("candidate-environment", Value::Null, true)?;
    let plan = f.put("candidate-test-plan", Value::Null, true)?;
    let source = f.put("candidate-source", Value::Null, true)?;
    let candidate=f.put("candidate-manifest",json!({"schema_version":"1.0","spec":rf(&input),"environment":rf(&environment),"test_plan":rf(&plan),"source_files":[rf(&source)]}),true)?;
    tx.execute("INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) VALUES('gc-candidate','gc-run',?1,?1,?2,?2,?2,?3,'STALE','2026-01-01T00:00:00Z')",params!["a".repeat(40),input.sha256,candidate.path]).map_err(sqlite_error)?;
    let stdout = f.put("execution-stdout", Value::Null, true)?;
    let stderr = f.put("execution-stderr", Value::Null, true)?;
    let evidence = f.put("execution-artifact", Value::Null, true)?;
    let execution=f.put("execution",json!({"schema_version":"1.1","stdout":rf(&stdout),"stderr":rf(&stderr),"candidate_manifest":rf(&candidate),"artifacts":[rf(&evidence)]}),true)?;
    tx.execute("INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) VALUES('gc-evidence','gc-candidate','gc-attempt',?1,'fixture','check','FAIL','product','2026-01-01T00:00:00Z')",[aid(&execution)]).map_err(sqlite_error)?;
    tx.execute("INSERT INTO requirements(requirement_id,spec_id,title,required_release) VALUES('gc-req','gc-spec','fixture',1)",[]).map_err(sqlite_error)?;
    tx.execute("INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES('gc-ac','gc-req','gc-spec','fixture','fixture')",[]).map_err(sqlite_error)?;
    tx.execute("INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status) VALUES('gc-ac','gc-spec','gc-candidate','gc-evidence','FAIL')",[]).map_err(sqlite_error)?;
    let raw = f.put("report-raw", Value::Null, true)?;
    let native = f.put("report-native", Value::Null, true)?;
    let finding = f.put("trace-finding", Value::Null, true)?;
    let report=f.put("independent-report",json!({"schema_version":"1.1","raw_session":rf(&raw),"native_attempt":rf(&native),"findings":[{"evidence":[rf(&finding)]}]}),true)?;
    tx.execute("INSERT INTO independent_reports(report_id,run_id,candidate_id,role,session_id,spec_sha256,status,state,reject_reason,attempt_id,report_artifact_id,raw_session_artifact_id,created_at) VALUES('gc-report','gc-run','gc-candidate','reviewer','gc-session',?1,'FAIL','REJECTED','fixture','gc-attempt',?2,?3,'2026-01-01T00:00:00Z')",params![input.sha256,aid(&report),aid(&raw)]).map_err(sqlite_error)?;
    tx.execute("INSERT INTO issues(issue_id,run_id,candidate_id,fingerprint,severity,state,description,report_id,finding_id) VALUES('gc-issue','gc-run','gc-candidate','gc-fingerprint','high','OPEN','fixture','gc-report','finding')",[]).map_err(sqlite_error)?;
    f.event(
        "report.native_sessions",
        json!({"report_id":"gc-report","native_session_ids":["identity-not-a-file"]}),
    )?;
    let handoff_ref = f.put("handoff-reference", Value::Null, true)?;
    let package = json!({"schema_version":"1.0","run_id":"gc-run","task_id":null,"goal":"root lifecycle fixture","role":"developer","role_epoch":1,"spec_sha256":"0".repeat(64),"spec_revision":1,"candidate":null,"acceptance_ids":[],"references":[rf(&handoff_ref)],"output_contract":"TaskResult","budget_tokens":1000,"handoff_kind":"role_change","state":{"applied_decision_ids":[],"open_issue_ids":[],"unacked_message_ids":[],"queued_input_ids":[]}});
    // Handover preparation registers persisted package bytes before product delivery publishes its file.
    let handoff = f.put("handoff-package", package.clone(), false)?;
    let mut prepared = handoff.clone();
    prepared.sha256 = prepared.sha256.to_string().into();
    super::super::runner::register(&tx, std::slice::from_ref(&prepared))?;
    tx.execute("INSERT INTO handoffs(handoff_id,run_id,from_role,to_role,role_epoch,package_artifact_id,state,created_at) VALUES('gc-handoff','gc-run','developer','developer',1,?1,'DELIVERED','2026-01-01T00:00:00Z')",[aid(&handoff)]).map_err(sqlite_error)?;
    // Real role-change settlement fixture; deliver_session_start emits its package-less event variant.
    tx.execute("INSERT INTO role_bindings(run_id,role,agent,session_id,role_epoch,config_revision,bound_at) VALUES('gc-run','developer','codex','gc-session',1,0,'2026-01-01T00:00:00Z')",[]).map_err(sqlite_error)?;
    let event_seq: i64 = tx
        .query_row("SELECT max(seq) FROM events", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    tx.execute(
        "UPDATE handoffs SET state='PREPARED' WHERE handoff_id='gc-handoff'",
        [],
    )
    .map_err(sqlite_error)?;
    tx.execute("INSERT INTO outbox(message_id,event_seq,run_id,recipient_role,role_epoch,payload_json,state) VALUES('gc-handoff',?1,'gc-run','developer',1,?2,'PENDING')",params![event_seq,json!({"kind":"session.start","notice":"runtime","role":"developer","package":package}).to_string()]).map_err(sqlite_error)?;
    tx.execute(
        "INSERT INTO effects(effect_key,attempt_id,state) VALUES(?1,'gc-attempt','STARTED')",
        [crate::reconcile::work_key("gc-attempt")],
    )
    .map_err(sqlite_error)?;
    let active = f.put("active-raw-log", Value::Null, true)?;
    tx.execute(
        "UPDATE attempts SET raw_log_path=?1 WHERE attempt_id='gc-attempt'",
        [&active.path],
    )
    .map_err(sqlite_error)?;
    let output = f.put("attempt-output", Value::Null, true)?;
    f.event(
        "attempt.artifacts",
        json!({"attempt_id":"gc-attempt","items":[output.json()],"failed":[]}),
    )?;
    let effect = f.put("effect", Value::Null, true)?;
    tx.execute("INSERT INTO effects(effect_key,attempt_id,state,artifact_sha256) VALUES('gc-effect','gc-attempt','OBSERVED',?1)",[effect.sha256.as_str()]).map_err(sqlite_error)?;
    let public = f.put("public-segment", Value::Null, true)?;
    let seq = f.event(
        "public.message",
        json!({"block_id":"gc-block","attempt_id":"gc-attempt","refs":[public.json()]}),
    )?;
    tx.execute("INSERT INTO public_segments(artifact_id,attempt_id,block_id,stream,first_offset,bytes,sha256,sealed,created_seq) VALUES(?1,'gc-attempt','gc-block','stdout',0,?2,?3,1,?4)",params![aid(&public),public.bytes as i64,public.sha256,seq]).map_err(sqlite_error)?;
    let event_ref = f.put("public-event-only", Value::Null, true)?;
    f.event("public.tool_completed", json!({"refs":[event_ref.json()]}))?;
    let resource = f.put("resource-without-registration", Value::Null, false)?;
    f.event(
        "resource.pinned",
        json!({"bundle_sha256":resource.sha256,"resource_bundle_version":"fixture"}),
    )?;
    let prompt = f.put("prompt-history-parent", Value::Null, true)?;
    tx.execute("INSERT INTO prompt_revisions(revision_id,layer,role,content_sha256,path,created_at) VALUES('gc-parent','project','developer',?1,?2,'2026-01-01T00:00:00Z')",params![prompt.sha256,prompt.path]).map_err(sqlite_error)?;
    let child = f.put("prompt-history-child", Value::Null, true)?;
    tx.execute("INSERT INTO prompt_revisions(revision_id,layer,role,parent_revision,content_sha256,path,created_at) VALUES('gc-child','run','developer','gc-parent',?1,?2,'2026-01-01T00:00:00Z')",params![child.sha256,child.path]).map_err(sqlite_error)?;
    let replay = f.put("ended-attempt-prompt", Value::Null, true)?;
    tx.execute("INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,prompt_revision,prompt_sha256,resource_bundle_version) VALUES('gc-ended','gc-task','SETTLED',1,1,0,'gc-child',?1,'version-not-a-hash')",[replay.sha256.as_str()]).map_err(sqlite_error)?;
    let template = f.put("context-template", Value::Null, true)?;
    let entry = f.put("context-full-source", Value::Null, true)?;
    let summary = f.put("context-summary", Value::Null, true)?;
    let skill = f.put("context-skill", Value::Null, true)?;
    let registry = f.put("context-registry", Value::Null, true)?;
    let override_text = f.put("context-override", Value::Null, true)?;
    let adr = f.put("context-adr", Value::Null, true)?;
    let convention = f.put("context-convention", Value::Null, true)?;
    let drift = f.put("resource-drift", Value::Null, true)?;
    let context_spec = f.put("context-project-spec", Value::Null, true)?;
    let context_evidence = f.put("context-evidence", Value::Null, true)?;
    let sources = json!({"role_contract":[{"sha256":override_text.sha256}],"project":{"spec":rf(&context_spec),"adrs":[rf(&adr)],"conventions":rf(&convention)},"evidence":[rf(&context_evidence)],"skills":[{"sha256":skill.sha256,"registry_sha256":registry.sha256}]});
    let manifest=f.put("context-manifest",json!({"format":crate::context::FORMAT,"template":rf(&template),"entries":[{"sha256":entry.sha256,"summary_sha256":summary.sha256}],"sources":sources,"override_chain":[rf(&override_text)]}),true)?;
    let index = f.put(
        "context-index",
        json!({"estimator":"fixture","items":[rf(&entry)]}),
        true,
    )?;
    f.event("context.packed",json!({"attempt_id":"gc-ended","manifest":manifest.sha256,"index":index.sha256,"inputs":[rf(&entry)],"sources":sources,"skills":[{"sha256":skill.sha256,"registry_sha256":registry.sha256}],"resource_drift":[rf(&drift)]}))?;
    let spec_raw = f.put("spec-review-raw", Value::Null, true)?;
    let spec_native = f.put("spec-review-native", Value::Null, true)?;
    let spec_evidence = f.put("spec-review-finding", Value::Null, true)?;
    let spec_report = f.put(
        "spec-review-report",
        json!({"schema_version":"1.0","findings":[{"evidence":[rf(&spec_evidence)]}]}),
        true,
    )?;
    f.event("spec_review.reported",json!({"report":rf(&spec_report),"raw_session":rf(&spec_raw),"native_attempt":rf(&spec_native),"raw_sha256":spec_raw.sha256}))?;
    for (kind, label) in [
        ("run.baseline_process", "baseline-start-log"),
        ("run.baseline_process_ended", "baseline-ended-log"),
        ("run.baseline_tests", "baseline-command-log"),
    ] {
        let log = f.put(label, Value::Null, true)?;
        f.event(
            kind,
            if kind == "run.baseline_tests" {
                json!({"commands":[{"log":log.path}]})
            } else {
                json!({"log":log.path})
            },
        )?;
    }
    let result = f.put("task-result-evidence", Value::Null, true)?;
    f.event(
        "candidate_ready",
        json!({"task_result_json":json!({"evidence":[rf(&result)]}).to_string()}),
    )?;
    let probe = f.put("staffing-probe", Value::Null, true)?;
    f.event(
        "team.binding_blocked",
        json!({"probe_artifact_id":aid(&probe),"probe_sha256":probe.sha256}),
    )?;
    let drift_event = f.put("resource-drift-event", Value::Null, true)?;
    f.event("resource.drift", json!({"reports":[rf(&drift_event)]}))?;
    let event_evidence = f.put("evidence-event", Value::Null, true)?;
    f.event(
        "evidence.recorded",
        json!({"artifacts":[event_evidence.json()]}),
    )?;
    let bridge = f.put("bridge-rejection", Value::Null, true)?;
    f.event(
        "bridge.rejected",
        json!({"evidence":bridge.path,"sha256":bridge.sha256}),
    )?;
    f.event("report.rejected", json!({"report":rf(&report)}))?;
    f.event("handoff.delivered", json!({"package":rf(&handoff)}))?;
    let release_diag = f.put("release-diagnostic", Value::Null, true)?;
    let observation = f.put("release-observation", Value::Null, true)?;
    let soak = f.put("release-soak", Value::Null, true)?;
    let delivered = f.put("release-artifact", Value::Null, true)?;
    let release=f.put("release-manifest",json!({"schema_version":"1.1","checks":[{"execution":rf(&execution),"degradation":{"diagnostic":[rf(&release_diag)]}}],"acceptance":[{"observation":rf(&observation)}],"independent_reports":[{"artifact":rf(&report)}],"soak":{"timeline":rf(&soak)},"release_artifact":rf(&delivered),"candidate_manifest":rf(&candidate)}),true)?;
    tx.execute("INSERT INTO releases(release_id,run_id,candidate_id,profile,status,manifest_sha256,created_at) VALUES('gc-release','gc-run','gc-candidate','v1','FAILED',?1,'2026-01-01T00:00:00Z')",[release.sha256.as_str()]).map_err(sqlite_error)?;
    let expected = f.expected;
    writer::commit(tx, ctx)?;
    Ok(expected)
}
