//! Frozen candidates in the product (REQ-052; docs/adr/ADR-027.md decisions 3 to 5): the freeze driver against real
//! git repositories and a real store.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod common;

use hoh_app::verify::check::{
    CheckError, Launch, Ran, Request, checkouts_in_flight, pre_check, run, run_with,
};
use hoh_app::verify::freeze::{FreezeError, Inputs, freeze};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{FaultHooks, Frozen, NoFaults, Options, PersistError, Store};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// `git` in `dir` (a test's own repository, no user configuration), its stdout.
fn git(dir: &Path, args: &[&str]) -> R<String> {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()?;
    if !out.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

/// The product binary's WAL self-test probe.
fn probe() -> ProbeCommand {
    ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

/// The fixture's frozen check plan: `unit` runs in the product, `pack` is a bundle check the product refuses.
const PLAN: &str = r#"{"schema_version": "1.0", "plan_id": "fixture", "checks": {
  "unit": {"mode": "product", "argv": ["bash", "-c", "touch ../sentinel"]},
  "qa": {"mode": "product", "argv": ["bash", "qa.sh"], "artifacts": ["test-results.jsonl"], "timeout_seconds": 60},
  "slow": {"mode": "product", "argv": ["bash", "-c", "sleep 30"], "artifacts": ["test-results.jsonl"],
           "timeout_seconds": 1},
  "pack": {"mode": "bundle", "argv": ["true"]},
  "sleepy": {"mode": "product", "argv": ["bash", "-c", "sleep 30"], "timeout_seconds": 60},
  "blocked": {"mode": "product", "argv": ["bash", "-c", "exit 3"], "artifacts": ["test-results.jsonl"]}}}
"#;

/// The fixture's specification: REQ-001 with AC-001-01, whose TEST is TEST-001-01.
const SPEC: &str = r#"{"requirements": [{"id": "REQ-001", "acceptance": [{"id": "AC-001-01", "test_id": "TEST-001-01"}]}]}
"#;

/// The fixture's qa check: one passing result for TEST-001-01.
const QA_PASSES: &str = r#"printf '%s\n' '{"schema_version": "1.0", "test_id": "TEST-001-01", "name": "test_001_01_works", "status": "PASS"}' > "$HOH_EVIDENCE_DIR/test-results.jsonl"
"#;

/// A clean repository with three committed sources and its spec, environment and test plan files (AC-052-01's
/// fixture), a store under its `.hoh/` holding run R (and run S), and the inputs.
struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
    inputs: Inputs,
}

impl Fixture {
    async fn new() -> R<Fixture> {
        Fixture::with_qa(QA_PASSES).await
    }

    /// The fixture with `qa` as its committed qa.sh.
    async fn with_qa(qa: &str) -> R<Fixture> {
        Fixture::with(PLAN, qa, Arc::new(NoFaults)).await
    }

    /// The fixture with `plan` as its check plan, `qa` as its qa.sh and `faults` in its store.
    async fn with(plan: &str, qa: &str, faults: Arc<dyn FaultHooks>) -> R<Fixture> {
        Fixture::with_files(plan, qa, faults, &[]).await
    }

    /// [`Fixture::with`] and `extra` files committed too.
    async fn with_files(
        plan: &str,
        qa: &str,
        faults: Arc<dyn FaultHooks>,
        extra: &[(&str, String)],
    ) -> R<Fixture> {
        let dir = tempfile::tempdir()?;
        let root = &dir.path().join("repo");
        std::fs::create_dir_all(root)?;
        git(root, &["init", "-q"])?;
        let spec = common::spec::write(root, &serde_json::from_str(SPEC)?, "qa")?;
        for (path, text) in [
            ("src/lib.rs", "pub fn a() {}\n"),
            ("src/b.rs", "pub fn b() {}\n"),
            ("src/c.rs", "pub fn c() {}\n"),
            ("docs/spec/index.json", spec.as_str()),
            ("environment.json", "{\"os\": \"linux\"}\n"),
            ("tests/check-plan.json", plan),
            ("qa.sh", qa),
        ]
        .into_iter()
        .chain(extra.iter().map(|(p, t)| (*p, t.as_str())))
        {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().ok_or("no parent")?)?;
            std::fs::write(file, text)?;
        }
        git(root, &["add", "."])?;
        git(root, &["commit", "-q", "-m", "fixture"])?;
        let state = root.join(".hoh");
        hoh_core::state_dir::ensure(&state)?;
        let options = Options {
            wal_probe: Some(probe()),
            faults,
            ..Options::new(hoh_core::spawn::Direct::shared())
        };
        let store = Store::open(&state.join("state.db"), options)?;
        let repo = root.to_string_lossy().into_owned();
        store.scratch_task("p1", &repo, "R", "T").await?;
        Ok(Fixture {
            dir,
            store,
            inputs: Inputs {
                spec: "docs/spec/index.json".into(),
                environment: "environment.json".into(),
                test_plan: "tests/check-plan.json".into(),
            },
        })
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn state(&self) -> PathBuf {
        self.root().join(".hoh")
    }

    /// Where the `unit` check's command leaves its mark: outside the checkout, so it changes nothing there.
    fn sentinel(&self) -> PathBuf {
        self.dir.path().join("sentinel")
    }

    async fn freeze(&self, run: &str) -> Result<Frozen, FreezeError> {
        freeze(&self.store, &self.root(), &self.state(), run, &self.inputs).await
    }

    /// Every candidate row as `id run state`, by Python's sqlite3 (test code: the product writes only in
    /// persistence).
    fn candidates(&self) -> R<Vec<String>> {
        let out = Command::new("python3")
            .args([
                "-c",
                "import sqlite3,sys\n\
                 c=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro',uri=True)\n\
                 for r in c.execute('SELECT candidate_id, run_id, state FROM candidates ORDER BY 1'):print(*r)",
            ])
            .arg(self.state().join("state.db"))
            .output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        Ok(String::from_utf8(out.stdout)?
            .lines()
            .map(str::to_owned)
            .collect())
    }
}

impl Fixture {
    /// Run `sql` on the project's database: the test's own fixture rows (Python's sqlite3, like host.rs's seeds).
    fn seed(&self, sql: &str) -> R {
        let out = Command::new("python3")
            .args([
                "-c",
                "import sqlite3,sys\nc=sqlite3.connect(sys.argv[1])\nc.executescript(sys.argv[2])\nc.commit()",
            ])
            .arg(self.state().join("state.db"))
            .arg(sql)
            .output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        Ok(())
    }

    /// Run R's qa task Q with attempt `Q/attempt-1`, and a developer task D with attempt `D/attempt-1`.
    fn seed_attempts(&self) -> R {
        self.seed(
            "INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq)
               SELECT 'Q', 'R', spec_id, 'RUNNING', 'qa', 2 FROM runs WHERE run_id = 'R';
             INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq)
               SELECT 'D', 'R', spec_id, 'RUNNING', 'developer', 3 FROM runs WHERE run_id = 'R';
             INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES
               ('Q/attempt-1', 'Q', 'RUNNING', 1, 1, 1), ('D/attempt-1', 'D', 'RUNNING', 1, 1, 1);",
        )
    }

    /// A check of `check_id` with `argv` by `producer` on candidate `candidate_id`, pre-checked.
    fn pre_check(
        &self,
        candidate_id: &str,
        check_id: &str,
        argv: &[&str],
        producer: &str,
    ) -> R<Result<hoh_app::verify::check::Ready, CheckError>> {
        let reader = self.store.reader()?;
        Ok(pre_check(
            &reader,
            &self.root(),
            &self.state(),
            &Request {
                candidate_id: candidate_id.to_owned(),
                check_id: check_id.to_owned(),
                argv: argv.iter().map(|a| (*a).to_owned()).collect(),
                producer_attempt_id: producer.to_owned(),
            },
        ))
    }
}

const ARGV: &[&str] = &["bash", "-c", "touch ../sentinel"];

/// The new candidate's id of a freeze.
fn new_id(frozen: Frozen) -> R<String> {
    match frozen {
        Frozen::New { candidate_id, .. } => Ok(candidate_id),
        other => Err(format!("not new: {other:?}").into()),
    }
}

fn check_refused(result: Result<hoh_app::verify::check::Ready, CheckError>) -> R<Vec<String>> {
    match result {
        Err(CheckError::Refused(reasons)) => Ok(reasons),
        other => Err(format!("not refused: {other:?}").into()),
    }
}

#[tokio::test]
async fn a_check_on_its_frozen_candidate_by_a_qa_attempt_is_cleared_to_run() -> R {
    // The positive control of the pre-check (docs/adr/ADR-027.md decision 6).
    let f = Fixture::new().await?;
    f.seed_attempts()?;
    let id = new_id(f.freeze("R").await?)?;
    let ready = f
        .pre_check(&id, "unit", ARGV, "Q/attempt-1")?
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(ready.run_id, "R");
    assert_eq!(ready.sealed.candidate_id, id);
    assert_eq!(ready.planned.argv, ARGV);
    assert_eq!(ready.planned.mode, "product");
    assert_eq!(ready.planned.cwd, ".");
    Ok(())
}

#[tokio::test]
async fn every_difference_from_the_frozen_candidate_is_named_before_anything_runs() -> R {
    // REQ-052 behaviour 4, failure modes 3, 4 and 6 (docs/adr/ADR-027.md decision 6, principle two): each variant is
    // refused with its own named reason; the sentinel the check would create never appears.
    type Change = fn(&Fixture) -> R;
    /// A case: its name, the change after the freeze, the check, its argv, the producer, and the reason it names.
    type Variant = (
        &'static str,
        Change,
        &'static str,
        &'static [&'static str],
        &'static str,
        &'static str,
    );
    let variants: [Variant; 10] = [
        (
            "test plan changed by a byte",
            |f| {
                let plan = f.root().join("tests/check-plan.json");
                let mut text = std::fs::read_to_string(&plan)?;
                text.push(' ');
                Ok(std::fs::write(plan, text)?)
            },
            "unit",
            ARGV,
            "Q/attempt-1",
            "test_plan_sha256 mismatch",
        ),
        (
            "argv not the plan's",
            |_| Ok(()),
            "unit",
            &["bash", "-c", "true"],
            "Q/attempt-1",
            "argv differs from the frozen plan",
        ),
        (
            "check not in the plan",
            |_| Ok(()),
            "lint",
            ARGV,
            "Q/attempt-1",
            "not in the frozen plan",
        ),
        (
            "a bundle check",
            |_| Ok(()),
            "pack",
            &["true"],
            "Q/attempt-1",
            "bundle",
        ),
        (
            "spec changed",
            |f| {
                Ok(std::fs::write(
                    f.root().join("docs/spec/index.json"),
                    "{}
",
                )?)
            },
            "unit",
            ARGV,
            "Q/attempt-1",
            "spec_sha256 mismatch",
        ),
        (
            "a new commit",
            |f| {
                std::fs::write(
                    f.root().join("src/lib.rs"),
                    "pub fn a() { 1; }
",
                )?;
                git(&f.root(), &["commit", "-q", "-am", "next"])?;
                Ok(())
            },
            "unit",
            ARGV,
            "Q/attempt-1",
            "checkout changed",
        ),
        (
            "an untracked file",
            |f| {
                Ok(std::fs::write(
                    f.root().join("new.txt"),
                    "x
",
                )?)
            },
            "unit",
            ARGV,
            "Q/attempt-1",
            "worktree dirty",
        ),
        (
            "the developer as producer",
            |_| Ok(()),
            "unit",
            ARGV,
            "D/attempt-1",
            "PRODUCER_NOT_INDEPENDENT",
        ),
        (
            "no such producer",
            |_| Ok(()),
            "unit",
            ARGV,
            "nobody",
            "PRODUCER_MISSING",
        ),
        (
            "a source changed under assume-unchanged",
            |f| {
                git(
                    &f.root(),
                    &["update-index", "--assume-unchanged", "src/b.rs"],
                )?;
                Ok(std::fs::write(
                    f.root().join("src/b.rs"),
                    "pub fn b() { 2; }
",
                )?)
            },
            "unit",
            ARGV,
            "Q/attempt-1",
            "src/b.rs",
        ),
    ];
    for (case, change, check, argv, producer, named) in variants {
        let f = Fixture::new().await?;
        f.seed_attempts()?;
        let id = new_id(f.freeze("R").await?)?;
        change(&f)?;
        let reasons = check_refused(f.pre_check(&id, check, argv, producer)?)?;
        assert!(
            reasons.iter().any(|r| r.contains(named)),
            "{case}: {reasons:?}"
        );
        assert!(!f.sentinel().exists(), "{case}");
    }
    // An environment under .hoh/ changed after the freeze (failure mode 3).
    let mut f = Fixture::new().await?;
    f.seed_attempts()?;
    std::fs::write(f.state().join("environment.json"), "{\"os\": \"linux\"}\n")?;
    f.inputs.environment = ".hoh/environment.json".into();
    let id = new_id(f.freeze("R").await?)?;
    std::fs::write(f.state().join("environment.json"), "{\"os\": \"other\"}\n")?;
    let reasons = check_refused(f.pre_check(&id, "unit", ARGV, "Q/attempt-1")?)?;
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("environment_sha256 mismatch")),
        "{reasons:?}"
    );
    // A producer of another run.
    let f = Fixture::new().await?;
    f.seed_attempts()?;
    let id = new_id(f.freeze("R").await?)?;
    f.seed(
        "INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at)
           SELECT 'S', project_id, spec_id, 'RUNNING', 'AUTO', created_at FROM runs WHERE run_id = 'R';
         INSERT INTO tasks(task_id, run_id, spec_id, state, role, created_seq)
           SELECT 'Q2', 'S', spec_id, 'RUNNING', 'qa', 4 FROM runs WHERE run_id = 'S';
         INSERT INTO attempts(attempt_id, task_id, state, role_epoch, host_epoch, config_revision) VALUES
           ('Q2/attempt-1', 'Q2', 'RUNNING', 1, 1, 1);",
    )?;
    let reasons = check_refused(f.pre_check(&id, "unit", ARGV, "Q2/attempt-1")?)?;
    assert!(
        reasons.iter().any(|r| r.contains("PRODUCER_MISMATCH")),
        "{reasons:?}"
    );
    Ok(())
}

fn refused(result: Result<Frozen, FreezeError>) -> R<Vec<String>> {
    match result {
        Err(FreezeError::Refused(reasons)) => Ok(reasons),
        other => Err(format!("not refused: {other:?}").into()),
    }
}

/// Whether Python's jsonschema accepts the export at `path` under the locked contracts/candidate.schema.json, and
/// tools/candidate.py computes `id` from it.
fn export_is_valid(path: &Path, id: &str) -> R {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let script = "import json,sys\n\
        sys.path.insert(0, sys.argv[1] + '/tools')\n\
        import jsonschema\n\
        from candidate import identity\n\
        data = json.load(open(sys.argv[2]))\n\
        jsonschema.validate(data, json.load(open(sys.argv[1] + '/contracts/candidate.schema.json')))\n\
        print(identity(data))\n";
    let out = Command::new("python3")
        .args(["-I", "-c", script, root])
        .arg(path)
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    assert_eq!(String::from_utf8(out.stdout)?.trim(), id);
    Ok(())
}

#[tokio::test]
async fn test_052_01_the_same_content_freezes_to_one_candidate_and_an_untracked_file_is_refused()
-> R {
    // AC-052-01: freezing twice gives one id matching ^CAND-[a-f0-9]{64}$ whose export passes candidate.schema.json;
    // with an untracked file the third freeze fails and the candidates still number one.
    let f = Fixture::new().await?;
    let first = f.freeze("R").await?;
    let Frozen::New { candidate_id, .. } = &first else {
        return Err(format!("first freeze: {first:?}").into());
    };
    let id = candidate_id.clone();
    assert!(
        id.len() == 69
            && id.starts_with("CAND-")
            && id[5..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "{id}"
    );
    let second = f.freeze("R").await?;
    assert_eq!(
        second,
        Frozen::Existing {
            candidate_id: id.clone(),
            state: "FROZEN".to_owned()
        }
    );
    // The export is kept as an object, valid and of the same identity for the bootstrap tool.
    let rows = f.candidates()?;
    assert_eq!(rows, vec![format!("{id} R FROZEN")]);
    let objects = f.state().join("objects/sha256");
    let export = walk(&objects)?
        .into_iter()
        .find(|p| {
            std::fs::read_to_string(p).is_ok_and(|t| {
                t.contains(&format!("\"candidate_id\":\"{id}\""))
                    || t.contains(&format!("\"candidate_id\": \"{id}\""))
            })
        })
        .ok_or("no export object")?;
    export_is_valid(&export, &id)?;
    // An untracked file: refused, naming it; still one candidate.
    std::fs::write(f.root().join("notes.txt"), "draft\n")?;
    let reasons = refused(f.freeze("R").await)?;
    assert!(
        reasons.iter().any(|r| r.contains("notes.txt")),
        "{reasons:?}"
    );
    assert_eq!(f.candidates()?.len(), 1);
    Ok(())
}

fn walk(dir: &Path) -> R<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(walk(&path)?);
        } else {
            found.push(path);
        }
    }
    Ok(found)
}

#[tokio::test]
async fn hidden_changes_links_and_submodules_are_refused_by_name() -> R {
    // docs/adr/ADR-027.md decision 4 (failure mode 5, decision 2; M2T10D-04): an index flag that hides a change, a
    // tracked symbolic link and a submodule are refused, each naming its path; nothing is frozen.
    for (case, setup) in [
        ("assume-unchanged", "assume"),
        ("skip-worktree", "skip"),
        ("symbolic link", "link"),
        ("submodule", "submodule"),
        ("uncommitted change", "dirty"),
    ] {
        let f = Fixture::new().await?;
        let root = &f.root();
        let named = match setup {
            "assume" => {
                git(root, &["update-index", "--assume-unchanged", "src/lib.rs"])?;
                std::fs::write(root.join("src/lib.rs"), "pub fn a() { changed() }\n")?;
                "src/lib.rs"
            }
            "skip" => {
                git(root, &["update-index", "--skip-worktree", "src/b.rs"])?;
                std::fs::write(root.join("src/b.rs"), "pub fn b() { changed() }\n")?;
                "src/b.rs"
            }
            "link" => {
                std::os::unix::fs::symlink("a.rs", root.join("src/link.rs"))?;
                git(root, &["add", "src/link.rs"])?;
                git(root, &["commit", "-q", "-m", "link"])?;
                "src/link.rs"
            }
            "submodule" => {
                let head = git(root, &["rev-parse", "HEAD"])?;
                git(
                    root,
                    &[
                        "update-index",
                        "--add",
                        "--cacheinfo",
                        &format!("160000,{},vendor/sub", head.trim()),
                    ],
                )?;
                git(root, &["commit", "-q", "-m", "submodule"])?;
                "vendor/sub"
            }
            _ => {
                std::fs::write(root.join("src/c.rs"), "pub fn c() { changed() }\n")?;
                "src/c.rs"
            }
        };
        let reasons = refused(f.freeze("R").await)?;
        assert!(
            reasons.iter().any(|r| r.contains(named)),
            "{case}: {reasons:?}"
        );
        assert_eq!(f.candidates()?, Vec::<String>::new(), "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn hohs_own_state_must_be_ignored_and_untracked_and_its_environment_may_live_there() -> R {
    // docs/adr/ADR-027.md decision 3 (M2T10D-154) and decision 4 (-69): a HoH path that is tracked or not ignored is
    // refused by name; an environment description under .hoh/ (ignored, not tracked) is bound by its digest.
    let f = Fixture::new().await?;
    std::fs::write(f.state().join("host.json"), "{}\n")?;
    git(&f.root(), &["add", "-f", ".hoh/host.json"])?;
    git(&f.root(), &["commit", "-q", "-m", "tracked state"])?;
    let reasons = refused(f.freeze("R").await)?;
    assert!(
        reasons.iter().any(|r| r.contains(".hoh/host.json")),
        "{reasons:?}"
    );

    let f = Fixture::new().await?;
    std::fs::write(f.state().join(".gitignore"), "state.db*\n.gitignore\n")?;
    std::fs::create_dir_all(f.state().join("objects"))?;
    let reasons = refused(f.freeze("R").await)?;
    assert!(
        reasons.iter().any(|r| r.contains(".hoh/objects")),
        "{reasons:?}"
    );

    let mut f = Fixture::new().await?;
    std::fs::write(
        f.state().join("environment.json"),
        "{\"os\": \"linux\", \"agents\": []}\n",
    )?;
    f.inputs.environment = ".hoh/environment.json".into();
    let Frozen::New { .. } = f.freeze("R").await? else {
        return Err("not frozen".into());
    };
    // The specification must be a tracked file of the candidate.
    let mut g = Fixture::new().await?;
    std::fs::write(g.state().join("spec.json"), "{}\n")?;
    g.inputs.spec = ".hoh/spec.json".into();
    let reasons = refused(g.freeze("R").await)?;
    assert!(reasons.iter().any(|r| r.contains("spec")), "{reasons:?}");
    Ok(())
}

#[tokio::test]
async fn the_guard_names_the_paths_verification_writes_under_hohs_state() -> R {
    // docs/adr/ADR-028.md decision 17: the environment description, the self-test records and a verifier's request
    // directory and helpers are HoH's writes too; each one a .hoh/.gitignore lets git see is refused by name.
    for (included, named) in [
        ("!environment.json", ".hoh/environment.json"),
        ("!self-tests/\n!self-tests/**", ".hoh/self-tests"),
        (
            "!attempts/\n!attempts/*/\n!attempts/*/requests/\n!attempts/*/requests/**",
            ".hoh/attempts/ATTEMPT/requests",
        ),
        (
            "!attempts/\n!attempts/*/\n!attempts/*/run-check",
            ".hoh/attempts/ATTEMPT/run-check",
        ),
        (
            "!attempts/\n!attempts/*/\n!attempts/*/ask",
            ".hoh/attempts/ATTEMPT/ask",
        ),
    ] {
        let f = Fixture::new().await?;
        std::fs::write(f.state().join(".gitignore"), format!("*\n{included}\n"))?;
        let reasons = refused(f.freeze("R").await)?;
        assert!(
            reasons.iter().any(|r| r.contains(named)),
            "{named}: {reasons:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_same_content_for_another_run_is_refused_by_the_store() -> R {
    // CR-017 (REQ-052 decision 1 within one run; docs/adr/ADR-027.md decision 5).
    let f = Fixture::new().await?;
    f.freeze("R").await?;
    // A second run of the project, written as the test's own fixture row (Python's sqlite3, like host.rs's seeds).
    let out = Command::new("python3")
        .args([
            "-c",
            "import sqlite3,sys\n\
             c=sqlite3.connect(sys.argv[1])\n\
             c.execute(\"INSERT INTO runs(run_id, project_id, spec_id, state, mode, created_at) \
             SELECT 'S', project_id, spec_id, 'RUNNING', 'AUTO', created_at FROM runs WHERE run_id='R'\")\n\
             c.commit()",
        ])
        .arg(f.state().join("state.db"))
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let other = f.freeze("S").await;
    assert!(
        matches!(&other, Err(FreezeError::Store(e)) if e.to_string().contains("new commit")),
        "{other:?}"
    );
    Ok(())
}

impl Fixture {
    /// The run's spec as the store knows it: the fixture spec's digest, REQ-001 and its AC-001-01, scenario-checked by
    /// qa.
    fn seed_spec(&self) -> R {
        let (sha, _) = hoh_core::objects::hash_file(&self.root().join("docs/spec/index.json"))?;
        self.seed(&format!(
            "UPDATE specs SET sha256 = '{sha}' WHERE spec_id = (SELECT spec_id FROM runs WHERE run_id = 'R');
             INSERT INTO requirements(requirement_id, spec_id, title, required_release)
               SELECT 'REQ-001', spec_id, 'one', 1 FROM runs WHERE run_id = 'R';
             INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id)
               SELECT 'AC-001-01', 'REQ-001', spec_id, 'it works', 'qa' FROM runs WHERE run_id = 'R';"
        ))
    }

    /// One text column of `sql` over the project's database, by Python's sqlite3.
    fn query(&self, sql: &str) -> R<Vec<String>> {
        let out = Command::new("python3")
            .args([
                "-c",
                "import sqlite3,sys\n\
                 c=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro',uri=True)\n\
                 for r in c.execute(sys.argv[2]):print(r[0])",
            ])
            .arg(self.state().join("state.db"))
            .arg(sql)
            .output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        Ok(String::from_utf8(out.stdout)?
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// A frozen candidate of run R with its qa attempt and spec seeded.
    async fn frozen(&self) -> R<String> {
        self.seed_attempts()?;
        self.seed_spec()?;
        new_id(self.freeze("R").await?)
    }

    async fn run(&self, candidate: &str, check: &str, argv: &[&str]) -> Result<Ran, CheckError> {
        run(
            &self.store,
            &self.root(),
            &self.state(),
            &Request {
                candidate_id: candidate.to_owned(),
                check_id: check.to_owned(),
                argv: argv.iter().map(|a| (*a).to_owned()).collect(),
                producer_attempt_id: "Q/attempt-1".to_owned(),
            },
        )
        .await
    }

    /// The record a run wrote.
    fn record(&self, ran: &Ran) -> R<Value> {
        Ok(serde_json::from_slice(&std::fs::read(
            ran.record_dir.join("execution.json"),
        )?)?)
    }
}

const QA: &[&str] = &["bash", "qa.sh"];

#[tokio::test]
async fn test_052_02_a_check_that_changes_the_source_is_invalid_even_when_it_exits_zero() -> R {
    // AC-052-02 (REQ-052 behaviour 5, failure mode 2; docs/adr/ADR-027.md decisions 6, 7, 9, 12): the positive control
    // in a repository and database of its own (M2T10D-158) gives valid evidence and a PASS row; a qa check that
    // rewrites src/lib.rs (variant: creates an untracked file) and exits 0 gives a record with exit_code 0 and
    // source_unchanged false, evidence INVALID, no PASS row for C, an integrity event, and a vetoed candidate.
    let control = Fixture::new().await?;
    let c0 = control.frozen().await?;
    let ran = control
        .run(&c0, "qa", QA)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let record = control.record(&ran)?;
    assert_eq!(
        (
            record["exit_code"].as_i64(),
            record["source_unchanged"].as_bool()
        ),
        (Some(0), Some(true))
    );
    // The record the product wrote is valid under the locked execution.schema.json (docs/adr/ADR-027.md decision 8,
    // M2T10D-255), by Python's jsonschema, which must be able to check date-time (requirements-dev.txt's extras).
    let script = "import json,sys\nimport jsonschema\n\
        if 'date-time' not in jsonschema.FormatChecker().checkers:\n    \
            sys.exit('jsonschema cannot check date-time: install requirements-dev.txt')\n\
        schema = json.load(open(sys.argv[1] + '/contracts/execution.schema.json'))\n\
        jsonschema.validate(json.load(open(sys.argv[2])), schema, format_checker=jsonschema.FormatChecker())\n";
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            script,
            concat!(env!("CARGO_MANIFEST_DIR"), "/../.."),
        ])
        .arg(ran.record_dir.join("execution.json"))
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(ran.outcome.status.code(), "PASS", "{:?}", ran.reasons);
    assert_eq!(control.query("SELECT outcome FROM evidence")?, ["PASS"]);
    assert_eq!(
        control.query("SELECT ac_id || ':' || status FROM acceptance_results")?,
        ["AC-001-01:PASS"]
    );
    for (variant, script) in [
        (
            "rewrites src/lib.rs",
            format!("printf 'pub fn a() {{ 1; }}\\n' > src/lib.rs\n{QA_PASSES}"),
        ),
        (
            "creates an untracked file",
            format!("touch new.rs\n{QA_PASSES}"),
        ),
    ] {
        let f = Fixture::with_qa(&script).await?;
        let c = f.frozen().await?;
        let ran = f
            .run(&c, "qa", QA)
            .await
            .map_err(|e| format!("{variant}: {e:?}"))?;
        let record = f.record(&ran)?;
        assert_eq!(record["exit_code"], 0, "{variant}");
        assert_eq!(record["source_unchanged"], false, "{variant}");
        assert_eq!(ran.outcome.status.code(), "INVALID", "{variant}");
        assert!(
            ran.reasons.contains(&"SOURCE_CHANGED"),
            "{variant}: {:?}",
            ran.reasons
        );
        assert_eq!(
            f.query("SELECT outcome FROM evidence")?,
            ["INVALID"],
            "{variant}"
        );
        let rows = f.query(&format!(
            "SELECT status FROM acceptance_results WHERE candidate_id = '{c}'"
        ))?;
        assert!(
            !rows.is_empty() && !rows.iter().any(|r| r == "PASS"),
            "{variant}: {rows:?}"
        );
        assert_eq!(
            f.query("SELECT state FROM candidates")?,
            ["INVALID"],
            "{variant}"
        );
        assert_eq!(
            f.query("SELECT count(*) FROM events WHERE kind = 'integrity_violation'")?,
            ["1"],
            "{variant}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn test_052_03_a_check_that_differs_from_its_frozen_candidate_never_runs() -> R {
    // AC-052-03 (REQ-052 behaviour 4, failure mode 6; docs/adr/ADR-027.md decisions 6 and 12): the positive control
    // runs the sentinel check on the clean candidate and the sentinel appears; with the test plan changed by a byte, or
    // with argv not the plan's, the check is refused before it runs: no sentinel, no record.
    let control = Fixture::new().await?;
    let c0 = control.frozen().await?;
    control
        .run(&c0, "unit", ARGV)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(control.sentinel().exists(), "the control ran its command");
    for (variant, plan_byte, argv, named) in [
        ("test plan changed by a byte", true, ARGV, "test_plan"),
        (
            "argv not the plan's",
            false,
            &["bash", "-c", "touch ../sentinel; true"][..],
            "argv differs from the frozen plan",
        ),
    ] {
        let f = Fixture::new().await?;
        let c = f.frozen().await?;
        if plan_byte {
            let plan = f.root().join("tests/check-plan.json");
            let mut text = std::fs::read_to_string(&plan)?;
            text.push(' ');
            std::fs::write(plan, text)?;
        }
        let refused = f.run(&c, "unit", argv).await;
        let Err(CheckError::Refused(reasons)) = refused else {
            return Err(format!("{variant}: not refused: {refused:?}").into());
        };
        assert!(
            reasons.iter().any(|r| r.contains(named)),
            "{variant}: {reasons:?}"
        );
        assert!(!f.sentinel().exists(), "{variant}: the command ran");
        assert!(
            !f.state().join("evidence").exists(),
            "{variant}: a record was written"
        );
        assert!(
            f.query("SELECT evidence_id FROM evidence")?.is_empty(),
            "{variant}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_check_past_its_timeout_fails_without_vetoing_its_candidate() -> R {
    // docs/adr/ADR-027.md principle one (outcome (2), rule 12 on a run that claims nothing): the record says timed out,
    // its missing results are no veto, the evidence is FAIL (TIMED_OUT), the candidate stays FROZEN.
    let f = Fixture::new().await?;
    let c = f.frozen().await?;
    let ran = f
        .run(&c, "slow", &["bash", "-c", "sleep 30"])
        .await
        .map_err(|e| format!("{e:?}"))?;
    let record = f.record(&ran)?;
    assert_eq!(record["timed_out"], true);
    assert_eq!(
        record["missing_artifacts"],
        serde_json::json!(["test-results.jsonl"])
    );
    assert_eq!(
        (ran.outcome.status.code(), ran.outcome.reason),
        ("FAIL", Some("TIMED_OUT"))
    );
    assert!(ran.reasons.is_empty(), "{:?}", ran.reasons);
    assert_eq!(f.query("SELECT state FROM candidates")?, ["FROZEN"]);
    Ok(())
}

#[tokio::test]
async fn a_fail_rows_failing_lines_are_recorded_with_its_evidence() -> R {
    // docs/adr/ADR-028.md implementation correction 5 (M2T16R-200): the check driver records with a FAIL row the lines
    // its conclusion failed on, sorted: the FAIL line and the DEGRADED line (AC-001-01's requirement may not degrade),
    // never the passing one.
    let line = |name: &str, status: &str, extra: &str| {
        format!(
            r#"'{{"schema_version": "1.0", "test_id": "TEST-001-01", "name": "{name}", "status": "{status}"{extra}}}'"#
        )
    };
    let qa = format!(
        "printf '%s\\n' {} {} {} > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"\nexit 1\n",
        line("test_001_01_works", "PASS", ""),
        line("test_001_01_broken", "FAIL", ""),
        line(
            "test_001_01_bare",
            "DEGRADED",
            r#", "detail": "pi plugin x unavailable; upstream: https://example.invalid/issue/1""#
        ),
    );
    let f = Fixture::with_qa(&qa).await?;
    let c = f.frozen().await?;
    let ran = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    assert_eq!(ran.outcome.status.code(), "FAIL", "{:?}", ran.reasons);
    assert_eq!(
        f.query(
            "SELECT json_extract(r.value, '$.ac_id') || ' ' || json_extract(r.value, '$.status') || ' ' || \
             json_extract(r.value, '$.failing') FROM events e, json_each(e.payload_json, '$.rows') r \
             WHERE e.kind = 'evidence.recorded'"
        )?,
        [r#"AC-001-01 FAIL ["test_001_01_bare","test_001_01_broken"]"#]
    );
    Ok(())
}

/// Principle one's replica, scripts/product/traceability.py, on the fixture's records: per record its outcome, its row
/// on AC-001-01 (decision 9: its conclusion on TEST-001-01, a vetoed record's INVALID only where it is the scenario
/// check or names the TEST) and its reasons; the TEST's status over all of them; the invalid members' reasons.
const REPLICA: &str = "import importlib.util,json,sys\nfrom pathlib import Path\n\
    spec=importlib.util.spec_from_file_location('traceability',sys.argv[1]+'/scripts/product/traceability.py')\n\
    tr=importlib.util.module_from_spec(spec);spec.loader.exec_module(tr)\n\
    repo=Path(sys.argv[2]);candidate=json.load(open(repo/sys.argv[3]))\n\
    reqs=[{'id':'REQ-001','release_targets':['v0.1'],'release_class':'required',\
    'acceptance':[{'id':'AC-001-01','test_id':'TEST-001-01'}]}]\n\
    w=tr.World(repo,candidate,'v0.1',requirements=reqs,scenarios={'TEST-001-01':'qa'})\n\
    found=tr.members(w);test=w.tests()['TEST-001-01'];report=tr.report(w,found,[])\n\
    named=lambda m:m.check=='qa' or any(isinstance(o,dict) and o.get('test_id')=='TEST-001-01' for o in m.lines)\n\
    row=lambda m:('INVALID' if named(m) else None) if m.reasons else tr.conclude(w,m,'TEST-001-01',test)\n\
    print(json.dumps({'members':{m.record['record_id']:[m.outcome[0],m.outcome[1],row(m),sorted(m.reasons)]\
    for m in found},\
    'status':report['tests']['TEST-001-01']['status'],'invalid':[i['reasons'] for i in report['invalid']]}))\n";

#[tokio::test]
async fn the_replica_concludes_on_the_products_records_as_the_product_does() -> R {
    // docs/adr/ADR-027.md decision 9: on the same members the product's outcomes and acceptance rows and the
    // replica's outcomes and conclusions agree, record by record; the replica's TEST status follows their history (a
    // FAIL then a PASS is FLAKY) and names the vetoed member, whose veto set the product's candidate INVALID.
    let failing = QA_PASSES.replace("\"PASS\"", "\"FAIL\"");
    let f = Fixture::with_qa(&format!(
        "if [ -e ../fail ]; then\n{failing}exit 1\nfi\n{QA_PASSES}"
    ))
    .await?;
    let c = f.frozen().await?;
    let mut runs: Vec<Ran> = Vec::new();
    let mut go = async |check: &str, argv: &[&str]| -> R {
        runs.push(
            f.run(&c, check, argv)
                .await
                .map_err(|e| format!("{check}: {e:?}"))?,
        );
        Ok(())
    };
    go("qa", QA).await?;
    go("slow", &["bash", "-c", "sleep 30"]).await?;
    std::fs::write(f.dir.path().join("fail"), b"")?;
    go("qa", QA).await?;
    std::fs::remove_file(f.dir.path().join("fail"))?;
    go("qa", QA).await?;
    go("blocked", &["bash", "-c", "exit 3"]).await?;
    // A check claiming success that observed nothing vetoes its candidate (rule 12): last.
    go("unit", &["bash", "-c", "touch ../sentinel"]).await?;
    let outcomes: Vec<_> = runs
        .iter()
        .map(|r| (r.outcome.status.code(), r.outcome.reason))
        .collect();
    assert_eq!(
        outcomes,
        [
            ("PASS", None),
            ("FAIL", Some("TIMED_OUT")),
            ("FAIL", None),
            ("PASS", None),
            ("BLOCKED", None),
            ("INVALID", Some("INSUFFICIENT"))
        ]
    );
    // A run its caller dropped: interrupted (M2T10R-55).
    let dropped = tokio::time::timeout(
        Duration::from_secs(3),
        f.run(&c, "sleepy", &["bash", "-c", "sleep 30"]),
    )
    .await;
    assert!(dropped.is_err());
    for _ in 0..200 {
        if f.query("SELECT count(*) FROM evidence")? == [(runs.len() + 1).to_string()] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let manifest = f.record(&runs[0])?["candidate_manifest"]["path"]
        .as_str()
        .ok_or("no manifest path")?
        .to_owned();
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            REPLICA,
            concat!(env!("CARGO_MANIFEST_DIR"), "/../.."),
        ])
        .arg(f.root())
        .arg(&manifest)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let judged: Value = serde_json::from_slice(&out.stdout)?;
    let rows = f.query("SELECT evidence_id || ' ' || status FROM acceptance_results")?;
    // The product's verdict on each record, as its evidence event carries it.
    let recorded: Vec<Value> = f
        .query("SELECT payload_json FROM events WHERE kind = 'evidence.recorded'")?
        .iter()
        .map(|p| serde_json::from_str(p))
        .collect::<Result<_, _>>()?;
    assert_eq!(recorded.len(), runs.len() + 1);
    assert_eq!(
        judged["members"].as_object().map(|m| m.len()),
        Some(recorded.len())
    );
    let mut seen = Vec::new();
    for product in &recorded {
        let id = product["record_id"].as_str().ok_or("no record id")?;
        let row = rows.iter().find_map(|r| r.strip_prefix(&format!("{id} ")));
        let mut reasons: Vec<&str> = product["reasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        reasons.sort_unstable();
        assert_eq!(
            judged["members"][id],
            serde_json::json!([product["outcome"], product["outcome_reason"], row, reasons]),
            "{id}"
        );
        seen.push((
            product["outcome"].clone(),
            product["outcome_reason"].clone(),
        ));
    }
    assert!(seen.contains(&(serde_json::json!("FAIL"), serde_json::json!("INTERRUPTED"))));
    assert!(seen.contains(&(serde_json::json!("BLOCKED"), Value::Null)));
    assert_eq!(judged["status"], "FLAKY");
    assert_eq!(judged["invalid"], serde_json::json!([["NO_OBSERVATIONS"]]));
    assert_eq!(f.query("SELECT state FROM candidates")?, ["INVALID"]);
    Ok(())
}

#[tokio::test]
async fn a_results_file_that_is_not_utf8_is_a_result_line_invalid() -> R {
    // Rule 1 (docs/adr/ADR-027.md principle one): every line of the results file is read as bytes and held to the
    // schema, as the gate and the replica read it; a file that is not UTF-8 is not taken for one without lines.
    let f = Fixture::with_qa("printf '\\xff\\xfe\\n' > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"\n")
        .await?;
    let c = f.frozen().await?;
    let ran = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    assert_eq!(ran.outcome.status.code(), "INVALID");
    assert_eq!(ran.reasons, ["RESULT_LINE_INVALID"]);
    Ok(())
}

/// A plan whose checks are not of the locked contracts/check-plan.schema.json's shape.
const PLAN_OFF_SCHEMA: &str = r#"{"schema_version": "1.0", "plan_id": "fixture", "checks": {
  "rooted": {"mode": "product", "argv": ["bash", "qa.sh"], "cwd": "/tmp", "artifacts": ["test-results.jsonl"]},
  "above": {"mode": "product", "argv": ["bash", "qa.sh"], "cwd": "..", "artifacts": ["test-results.jsonl"]},
  "named": {"mode": "product", "argv": ["bash", "qa.sh"], "artifacts": ["../test-results.jsonl"]},
  "extra": {"mode": "product", "argv": ["bash", "qa.sh"], "artifacts": ["test-results.jsonl"], "retries": 2}}}
"#;

#[tokio::test]
async fn a_check_planned_off_the_plan_schema_never_runs() -> R {
    // docs/adr/ADR-027.md principle one rule 1 (M2T10R-01): a cwd that is absolute or leaves the checkout, an artifact
    // name that is a path, a key the schema does not know: refused before anything runs, each named.
    let f = Fixture::with(PLAN_OFF_SCHEMA, QA_PASSES, Arc::new(NoFaults)).await?;
    let c = f.frozen().await?;
    for (check, needle) in [
        ("rooted", "cwd"),
        ("above", "cwd"),
        ("named", "artifact"),
        ("extra", "retries"),
    ] {
        let reasons = check_refused(f.pre_check(&c, check, QA, "Q/attempt-1")?)?;
        assert!(
            reasons.iter().any(|r| r.contains(needle)),
            "{check}: {reasons:?}"
        );
        let refused = f.run(&c, check, QA).await;
        assert!(
            matches!(refused, Err(CheckError::Refused(_))),
            "{check}: {refused:?}"
        );
    }
    assert!(!f.state().join("evidence").join(&c).exists());
    Ok(())
}

#[tokio::test]
async fn a_post_check_that_cannot_read_git_is_recorded_invalid() -> R {
    // M2T10R-02: a check that takes the repository's .git away leaves a post-check that cannot prove the source
    // unchanged: the record is written (source_unchanged false), the evidence INVALID, the candidate vetoed and the
    // integrity event raised, as for any other change.
    let f = Fixture::with_qa(&format!("mv .git ../git.saved\n{QA_PASSES}")).await?;
    let c = f.frozen().await?;
    let ran = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    let record = f.record(&ran)?;
    assert_eq!(record["source_unchanged"], false);
    assert_eq!(ran.outcome.status.code(), "INVALID");
    assert!(ran.reasons.contains(&"SOURCE_CHANGED"), "{:?}", ran.reasons);
    std::fs::rename(f.dir.path().join("git.saved"), f.root().join(".git"))?;
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["INVALID"]);
    assert_eq!(f.query("SELECT state FROM candidates")?, ["INVALID"]);
    assert_eq!(
        f.query("SELECT count(*) FROM events WHERE kind = 'integrity_violation'")?,
        ["1"]
    );
    Ok(())
}

#[tokio::test]
async fn a_tracked_file_turned_into_a_fifo_is_a_change_not_a_hang() -> R {
    // M2T10R-04: the post-check never blocks on a tracked path that is no longer a regular file; it names it.
    let f = Fixture::with_qa(&format!("rm src/lib.rs && mkfifo src/lib.rs\n{QA_PASSES}")).await?;
    let c = f.frozen().await?;
    let ran = tokio::time::timeout(Duration::from_secs(30), f.run(&c, "qa", QA))
        .await
        .map_err(|_| "the post-check blocked on a FIFO")?
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(ran.outcome.status.code(), "INVALID");
    let integrity =
        f.query("SELECT payload_json FROM events WHERE kind = 'integrity_violation'")?;
    assert!(
        integrity.iter().any(|p| p.contains("src/lib.rs")),
        "{integrity:?}"
    );
    std::fs::remove_file(f.root().join("src/lib.rs"))?;
    Ok(())
}

#[tokio::test]
async fn a_dropped_run_still_stops_its_command_and_records_it_interrupted() -> R {
    // M2T10R-03 (docs/adr/ADR-027.md decision 6): dropping the run's future is its cancellation: the command is
    // stopped, and the record (exit 130, never a success claim) and the evidence are still written.
    let f = Fixture::new().await?;
    let c = f.frozen().await?;
    let started = tokio::time::timeout(
        Duration::from_secs(3),
        f.run(&c, "sleepy", &["bash", "-c", "sleep 30"]),
    )
    .await;
    assert!(
        started.is_err(),
        "the run should still be going: {started:?}"
    );
    let mut outcomes = Vec::new();
    for _ in 0..200 {
        outcomes = f.query("SELECT outcome FROM evidence")?;
        if !outcomes.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(outcomes, ["FAIL"]);
    let dirs: Vec<_> = std::fs::read_dir(f.state().join("evidence").join(&c).join("sleepy"))?
        .collect::<Result<_, _>>()?;
    assert_eq!(dirs.len(), 1);
    let record: Value =
        serde_json::from_slice(&std::fs::read(dirs[0].path().join("execution.json"))?)?;
    assert_eq!(
        (record["exit_code"].as_i64(), record["timed_out"].as_bool()),
        (Some(130), Some(false))
    );
    assert!(
        record["duration_seconds"].as_f64().unwrap_or(99.0) < 20.0,
        "{record}"
    );
    Ok(())
}

/// Whether checkout `0` was held as read by a check at each commit after it was set.
#[derive(Debug, Default)]
struct HeldAtCommit(std::sync::Mutex<(Option<PathBuf>, Vec<bool>)>);

impl FaultHooks for HeldAtCommit {
    fn before_commit(&self) -> Result<(), PersistError> {
        if let Ok(mut seen) = self.0.lock()
            && let Some(checkout) = seen.0.clone()
        {
            seen.1.push(checkouts_in_flight().contains(&checkout));
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_check_holds_its_checkout_from_its_command_to_its_record() -> R {
    // M2T16R-150, -251 (docs/adr/ADR-028.md decision 8): the check driver holds the checkout it reads while its command
    // runs and until its evidence is committed, so no removal of a run directory takes it from under the check; after,
    // it is released.
    let f = Fixture::new().await?;
    let c = f.frozen().await?;
    let checkout = f.root();
    let seen = Arc::new(std::sync::Mutex::new(None));
    let (during, held) = (seen.clone(), checkout.clone());
    let ran = run_with(
        &f.store,
        &f.root(),
        &f.state(),
        &Request {
            candidate_id: c.clone(),
            check_id: "qa".to_owned(),
            argv: QA.iter().map(|a| (*a).to_owned()).collect(),
            producer_attempt_id: "Q/attempt-1".to_owned(),
        },
        Launch {
            env: Vec::new(),
            adopt: Some(Box::new(move |_pid| {
                if let Ok(mut d) = during.lock() {
                    *d = Some(checkouts_in_flight().contains(&held));
                }
                Ok(())
            })),
            gate: None,
            reconciling: None,
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert_eq!(ran.outcome.status.code(), "PASS", "{:?}", ran.reasons);
    assert_eq!(
        *seen.lock().map_err(|e| e.to_string())?,
        Some(true),
        "held while its command runs"
    );
    assert!(
        !checkouts_in_flight().contains(&checkout),
        "released after its record"
    );
    Ok(())
}

/// The fixture's qa check when it must not run before its adoption: it fails (9) unless the file `$ADOPTED` names is
/// there at its first step, then passes as [`QA_PASSES`].
const QA_AFTER_ADOPTION: &str = r#"[ -f "$ADOPTED" ] || exit 9
printf '%s\n' '{"schema_version": "1.0", "test_id": "TEST-001-01", "name": "test_001_01_works", "status": "PASS"}' > "$HOH_EVIDENCE_DIR/test-results.jsonl"
"#;

#[tokio::test]
async fn a_gated_check_runs_nothing_before_its_adoption_has_returned() -> R {
    // M3B-201 (docs/adr/ADR-028.md decision 7): a verifier's check command starts through the same kind of start gate
    // as the attempt's process; the gate opens only once `adopt` (joining the attempt's cgroup) has returned. Here
    // `adopt` takes 300 ms and then leaves a file; the command's first step needs that file.
    let f = Fixture::with_qa(QA_AFTER_ADOPTION).await?;
    let c = f.frozen().await?;
    let adopted = f.dir.path().join("adopted");
    let marker = adopted.clone();
    let ran = run_with(
        &f.store,
        &f.root(),
        &f.state(),
        &Request {
            candidate_id: c.clone(),
            check_id: "qa".to_owned(),
            argv: QA.iter().map(|a| (*a).to_owned()).collect(),
            producer_attempt_id: "Q/attempt-1".to_owned(),
        },
        Launch {
            env: vec![("ADOPTED".to_owned(), adopted.display().to_string())],
            adopt: Some(Box::new(move |_pid| {
                std::thread::sleep(Duration::from_millis(300));
                let _ = std::fs::write(&marker, "");
                Ok(())
            })),
            gate: Some(env!("CARGO_BIN_EXE_hoh").into()),
            reconciling: None,
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    let record = f.record(&ran)?;
    assert_eq!(record["exit_code"], 0, "{record}");
    assert_eq!(ran.outcome.status.code(), "PASS", "{:?}", ran.reasons);
    Ok(())
}

#[tokio::test]
async fn test_052_04_a_gated_check_whose_adoption_failed_never_runs_and_is_recorded_not_started()
-> R {
    // M3LD-01 (docs/adr/ADR-028.md decision 7): when joining the attempt's cgroup fails (its cgroup.procs write refused,
    // say), the gate is never opened: the command does not run outside the attempt's cgroup, its process group is ended
    // and reaped, and the run is recorded as a command that did not start (exit 127, FAIL NOT_STARTED, the adoption's
    // error as its stderr), never as the gate's own clean exit (which would read as PASS).
    let f = Fixture::with_qa(&format!(": > \"$RAN\"\n{QA_PASSES}")).await?;
    let c = f.frozen().await?;
    let ran_marker = f.dir.path().join("ran");
    let ran = run_with(
        &f.store,
        &f.root(),
        &f.state(),
        &Request {
            candidate_id: c.clone(),
            check_id: "qa".to_owned(),
            argv: QA.iter().map(|a| (*a).to_owned()).collect(),
            producer_attempt_id: "Q/attempt-1".to_owned(),
        },
        Launch {
            env: vec![("RAN".to_owned(), ran_marker.display().to_string())],
            adopt: Some(Box::new(|_pid| {
                Err("its attempt's cgroup could not be joined: Permission denied".to_owned())
            })),
            gate: Some(env!("CARGO_BIN_EXE_hoh").into()),
            reconciling: None,
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    // Give a command that escaped the gate time to leave its marker.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!ran_marker.exists(), "the check's command ran");
    let record = f.record(&ran)?;
    assert_eq!(record["exit_code"], 127, "{record}");
    assert_eq!(record["started"], false, "{record}");
    assert_eq!(record["timed_out"], false, "{record}");
    let stderr = std::fs::read_to_string(ran.record_dir.join("stderr.log"))?;
    assert!(
        stderr.contains("its attempt's cgroup could not be joined: Permission denied"),
        "{stderr}"
    );
    assert_eq!(
        (ran.outcome.status.code(), ran.outcome.reason),
        ("FAIL", Some("NOT_STARTED")),
        "{:?}",
        ran.reasons
    );
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["FAIL"]);
    Ok(())
}

#[tokio::test]
async fn test_052_04_a_missing_command_is_not_started_with_or_without_a_gate() -> R {
    for gated in [false, true] {
        let plan = PLAN.replace(
            "[\"bash\", \"qa.sh\"]",
            "[\"/nonexistent-m3ld100-command\"]",
        );
        let f = Fixture::with(&plan, QA_PASSES, Arc::new(NoFaults)).await?;
        let c = f.frozen().await?;
        let ran = run_with(
            &f.store,
            &f.root(),
            &f.state(),
            &Request {
                candidate_id: c,
                check_id: "qa".into(),
                argv: vec!["/nonexistent-m3ld100-command".into()],
                producer_attempt_id: "Q/attempt-1".into(),
            },
            if gated {
                Launch {
                    adopt: Some(Box::new(|_| Ok(()))),
                    gate: Some(env!("CARGO_BIN_EXE_hoh").into()),
                    ..Launch::default()
                }
            } else {
                Launch::default()
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        let record = f.record(&ran)?;
        assert_eq!(record["started"], false, "gated={gated}: {record}");
        assert_eq!(record["exit_code"], 127);
        assert_eq!(
            (ran.outcome.status.code(), ran.outcome.reason),
            ("FAIL", Some("NOT_STARTED"))
        );
    }
    Ok(())
}

#[tokio::test]
async fn test_052_04_a_gated_command_cannot_forge_its_gate_exec_failure() -> R {
    // M3LS-01/M3LS-51 (CR-038 decision 2): the gate reports a failed exec through a descriptor the command never holds,
    // not through any path the command can write. A started command that writes what the old file marker held, where
    // it was ($HOH_EVIDENCE_DIR/../spawn-error), and exits 127 is still recorded started: an ordinary FAIL.
    // It lists what it holds: never the gate's report socket.
    let f = Fixture::with_qa(concat!(
        "for fd in /proc/$$/fd/*; do readlink \"$fd\"; done\n",
        "printf 'exec_failed\\n' > \"$HOH_EVIDENCE_DIR/../spawn-error\"\nexit 127\n",
    ))
    .await?;
    let c = f.frozen().await?;
    let ran = run_with(
        &f.store,
        &f.root(),
        &f.state(),
        &Request {
            candidate_id: c,
            check_id: "qa".into(),
            argv: QA.iter().map(|a| (*a).to_owned()).collect(),
            producer_attempt_id: "Q/attempt-1".into(),
        },
        Launch {
            adopt: Some(Box::new(|_| Ok(()))),
            gate: Some(env!("CARGO_BIN_EXE_hoh").into()),
            ..Launch::default()
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    let record = f.record(&ran)?;
    assert_eq!(record["exit_code"], 127, "{record}");
    assert_eq!(record["started"], true, "{record}");
    assert_ne!(ran.outcome.reason, Some("NOT_STARTED"), "{record}");
    let held = std::fs::read_to_string(ran.record_dir.join("stdout.log"))?;
    assert!(held.contains("pipe:"), "{held}");
    assert!(
        !held.contains("socket:"),
        "the command holds a socket: {held}"
    );
    Ok(())
}

#[tokio::test]
async fn test_053_02_a_real_started_127_and_a_passing_rerun_are_flaky() -> R {
    use hoh_core::verification::acceptance::{CheckRun, Label, check_label};
    // Both executions use the same frozen candidate; only the ignored runtime marker changes.
    let f = Fixture::with_qa(&format!(
        "[ -f .hoh/second-run ] || exec /nonexistent-m3ld100-command\n{QA_PASSES}"
    ))
    .await?;
    let c = f.frozen().await?;
    let first = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    let record = f.record(&first)?;
    assert_eq!(record["started"], true);
    assert_eq!(record["exit_code"], 127);
    assert_eq!(
        (first.outcome.status.code(), first.outcome.reason),
        ("FAIL", None)
    );
    std::fs::write(f.root().join(".hoh/second-run"), b"")?;
    let second = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    assert_eq!(second.outcome.status.code(), "PASS");
    let run = |r: &Ran| CheckRun {
        check_id: "qa".into(),
        outcome: r.outcome.status.code().into(),
        reason: r.outcome.reason.map(str::to_owned),
        fail_lines: false,
    };
    assert_eq!(check_label(&[&run(&first), &run(&second)]), Label::Flaky);
    Ok(())
}

#[tokio::test]
async fn test_052_04_an_ungated_check_whose_adoption_failed_is_still_recorded_started() -> R {
    // M3LD-01 without a start gate (a test executor's direct start: adopt follows the command's start): the command,
    // already running, is cancelled (its process group ended and reaped, long before its own 30 s end) and the run is
    // recorded as started (exit 127, ordinary FAIL, the adoption's error as its stderr; CR-038).
    let f = Fixture::with_qa(&format!("sleep 30\n{QA_PASSES}")).await?;
    let c = f.frozen().await?;
    let began = std::time::Instant::now();
    let ran = run_with(
        &f.store,
        &f.root(),
        &f.state(),
        &Request {
            candidate_id: c.clone(),
            check_id: "qa".to_owned(),
            argv: QA.iter().map(|a| (*a).to_owned()).collect(),
            producer_attempt_id: "Q/attempt-1".to_owned(),
        },
        Launch {
            adopt: Some(Box::new(|_pid| {
                Err("its attempt's cgroup could not be joined: Permission denied".to_owned())
            })),
            gate: None,
            ..Launch::default()
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "not cancelled: {:?}",
        began.elapsed()
    );
    let record = f.record(&ran)?;
    assert_eq!(record["exit_code"], 127, "{record}");
    assert_eq!(record["started"], true, "{record}");
    assert_eq!(record["timed_out"], false, "{record}");
    let stderr = std::fs::read_to_string(ran.record_dir.join("stderr.log"))?;
    assert!(
        stderr.contains("its attempt's cgroup could not be joined: Permission denied"),
        "{stderr}"
    );
    assert_eq!(
        (ran.outcome.status.code(), ran.outcome.reason),
        ("FAIL", None),
        "{:?}",
        ran.reasons
    );
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["FAIL"]);
    Ok(())
}

#[tokio::test]
async fn a_cancelled_checks_finishing_keeps_its_checkout_until_its_record() -> R {
    // docs/adr/ADR-028.md test plan -158 (M2T16R-150, -251): the attempt's check is cancelled (its run dropped, as an
    // attempt's cancel drops it); the finishing that stops the command and records it interrupted still holds the
    // checkout when it commits the evidence, and releases it after.
    let probe = Arc::new(HeldAtCommit::default());
    let f = Fixture::with(PLAN, QA_PASSES, probe.clone()).await?;
    let c = f.frozen().await?;
    let checkout = f.root();
    if let Ok(mut seen) = probe.0.lock() {
        seen.0 = Some(checkout.clone());
    }
    let started = tokio::time::timeout(
        Duration::from_secs(2),
        f.run(&c, "sleepy", &["bash", "-c", "sleep 30"]),
    )
    .await;
    assert!(started.is_err(), "still running: {started:?}");
    let mut outcomes = Vec::new();
    for _ in 0..200 {
        outcomes = f.query("SELECT outcome FROM evidence")?;
        if !outcomes.is_empty() && !checkouts_in_flight().contains(&checkout) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(outcomes, ["FAIL"]);
    let at_commits = probe.0.lock().map_err(|e| e.to_string())?.1.clone();
    assert!(
        !at_commits.is_empty() && at_commits.iter().all(|h| *h),
        "held at each commit: {at_commits:?}"
    );
    assert!(
        !checkouts_in_flight().contains(&checkout),
        "released after its record"
    );
    Ok(())
}

/// Fails the next commit once armed.
#[derive(Debug, Default)]
struct FailOnce(AtomicBool);

impl FaultHooks for FailOnce {
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.0.swap(false, Ordering::SeqCst) {
            return Err(PersistError::Storage("injected commit failure".to_owned()));
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_record_whose_evidence_failed_to_commit_is_recorded_before_the_next_run() -> R {
    // M2T10R-05: a record written to disk whose evidence did not commit is kept as pending and recorded first when the
    // next check runs, so a failure is never replaced by a later pass; the history holds both.
    let faults = Arc::new(FailOnce::default());
    let failing = QA_PASSES.replace("\"PASS\"", "\"FAIL\"");
    let f = Fixture::with(
        PLAN,
        &format!("if [ -e ../fail ]; then\n{failing}exit 1\nfi\n{QA_PASSES}"),
        faults.clone(),
    )
    .await?;
    let c = f.frozen().await?;
    std::fs::write(f.dir.path().join("fail"), b"")?;
    faults.0.store(true, Ordering::SeqCst);
    let first = f.run(&c, "qa", QA).await;
    assert!(matches!(first, Err(CheckError::Store(_))), "{first:?}");
    assert!(f.query("SELECT outcome FROM evidence")?.is_empty());
    std::fs::remove_file(f.dir.path().join("fail"))?;
    let second = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    assert_eq!(second.outcome.status.code(), "PASS");
    let mut outcomes = f.query("SELECT outcome FROM evidence")?;
    outcomes.sort();
    assert_eq!(outcomes, ["FAIL", "PASS"]);
    let mut rows = f.query("SELECT status FROM acceptance_results")?;
    rows.sort();
    assert_eq!(rows, ["FAIL", "PASS"]);
    Ok(())
}

#[tokio::test]
async fn hohs_state_left_unignored_after_the_freeze_is_refused_before_the_run() -> R {
    // M2T10R-06 (docs/adr/ADR-027.md decision 3): the pre-check repeats the freeze's guard on HoH's own state, naming
    // each path git would see, before any record directory is made.
    let f = Fixture::new().await?;
    let c = f.frozen().await?;
    std::fs::write(
        f.state().join(".gitignore"),
        "*\n!evidence/\n!evidence/**\n",
    )?;
    let reasons = check_refused(f.pre_check(&c, "qa", QA, "Q/attempt-1")?)?;
    assert!(
        reasons.iter().any(|r| r.contains("evidence")),
        "{reasons:?}"
    );
    assert!(matches!(
        f.run(&c, "qa", QA).await,
        Err(CheckError::Refused(_))
    ));
    assert!(!f.state().join("evidence").join(&c).exists());
    Ok(())
}

/// Holds the next commit for two seconds once armed: a run's window between its files and its commit.
#[derive(Debug, Default)]
struct SlowOnce(AtomicBool);

impl FaultHooks for SlowOnce {
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.0.swap(false, Ordering::SeqCst) {
            std::thread::sleep(Duration::from_secs(2));
        }
        Ok(())
    }
}

#[tokio::test]
async fn checks_of_one_candidate_run_side_by_side_without_taking_each_others_records() -> R {
    // M2T10R-101, -150 (REQ-037: QA and Review verify a candidate in parallel): a run's reconciliation leaves alone the
    // record another run is still committing, and both runs record their own evidence.
    let slow = Arc::new(SlowOnce::default());
    let f = Fixture::with(PLAN, QA_PASSES, slow.clone()).await?;
    let c = f.frozen().await?;
    slow.0.store(true, Ordering::SeqCst);
    let (first, second) = tokio::join!(f.run(&c, "qa", QA), async {
        tokio::time::sleep(Duration::from_millis(600)).await;
        f.run(&c, "blocked", &["bash", "-c", "exit 3"]).await
    });
    let (first, second) = (
        first.map_err(|e| format!("{e:?}"))?,
        second.map_err(|e| format!("{e:?}"))?,
    );
    assert_eq!(
        (first.outcome.status.code(), second.outcome.status.code()),
        ("PASS", "BLOCKED")
    );
    let mut outcomes = f.query("SELECT outcome FROM evidence")?;
    outcomes.sort();
    assert_eq!(outcomes, ["BLOCKED", "PASS"]);
    Ok(())
}

/// The fixture's qa failing (a FAIL line, exit 1) while `../fail` exists beside the checkout.
fn qa_failing_on_flag() -> String {
    let failing = QA_PASSES.replace("\"PASS\"", "\"FAIL\"");
    format!("if [ -e ../fail ]; then\n{failing}exit 1\nfi\n{QA_PASSES}")
}

/// Where the pending facts of the record in `dir` are kept: HoH's state outside the record directory (M2T10R-450).
fn pending_of(f: &Fixture, dir: &Path) -> PathBuf {
    f.state().join("pending").join(format!(
        "{}.json",
        dir.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    ))
}

/// The record directories of `check` on candidate `c`.
fn record_dirs(f: &Fixture, c: &str, check: &str) -> R<Vec<PathBuf>> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(f.state().join("evidence").join(c).join(check))?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    dirs.retain(|d| d.is_dir());
    Ok(dirs)
}

#[tokio::test]
async fn a_pending_record_that_cannot_be_read_holds_back_its_candidates_runs_only() -> R {
    // M2T10R-102, -151: an uncommitted record whose pending evidence cannot be read stops the next run of its
    // candidate, naming the file (a later pass must not take its place); once readable it is recorded first. Another
    // candidate's runs are not held back by it.
    use std::os::unix::fs::PermissionsExt as _;
    let faults = Arc::new(FailOnce::default());
    let f = Fixture::with(PLAN, &qa_failing_on_flag(), faults.clone()).await?;
    let c = f.frozen().await?;
    std::fs::write(f.dir.path().join("fail"), b"")?;
    faults.0.store(true, Ordering::SeqCst);
    assert!(f.run(&c, "qa", QA).await.is_err());
    std::fs::remove_file(f.dir.path().join("fail"))?;
    let pending = pending_of(&f, &record_dirs(&f, &c, "qa")?[0]);
    std::fs::set_permissions(&pending, std::fs::Permissions::from_mode(0o000))?;
    let held = f.run(&c, "qa", QA).await;
    assert!(
        matches!(&held, Err(CheckError::Io(why)) if why.contains("pending")),
        "{held:?}"
    );
    assert!(f.query("SELECT outcome FROM evidence")?.is_empty());
    assert_eq!(
        record_dirs(&f, &c, "qa")?.len(),
        1,
        "the held run made no record"
    );
    // A new commit's candidate runs.
    std::fs::write(f.root().join("src/d.rs"), "pub fn d() {}\n")?;
    git(&f.root(), &["add", "src/d.rs"])?;
    git(&f.root(), &["commit", "-q", "-m", "d"])?;
    let c2 = new_id(f.freeze("R").await?)?;
    let other = f.run(&c2, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    assert_eq!(other.outcome.status.code(), "PASS");
    std::fs::set_permissions(&pending, std::fs::Permissions::from_mode(0o644))?;
    let mut outcomes = f.query(&format!(
        "SELECT outcome FROM evidence WHERE candidate_id = '{c}'"
    ))?;
    assert!(outcomes.is_empty());
    super_reconcile(&f, &c).await?;
    outcomes = f.query(&format!(
        "SELECT outcome FROM evidence WHERE candidate_id = '{c}'"
    ))?;
    assert_eq!(outcomes, ["FAIL"]);
    Ok(())
}

/// The reconciliation of candidate `c` alone, as a run of it begins: how many records it recorded.
async fn super_reconcile(f: &Fixture, c: &str) -> R<usize> {
    Ok(
        hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), c)
            .await
            .map_err(|e| format!("{e:?}"))?,
    )
}

#[tokio::test]
async fn a_pending_record_is_judged_on_its_files_as_they_are_when_it_is_recorded() -> R {
    // M2T10R-103: the reconciliation judges the record anew, never replays the judgement it was written with: its
    // stdout changed since, it is INVALID (rule 7) and vetoes its candidate, as the file scan says.
    let faults = Arc::new(FailOnce::default());
    let f = Fixture::with(PLAN, QA_PASSES, faults.clone()).await?;
    let c = f.frozen().await?;
    faults.0.store(true, Ordering::SeqCst);
    assert!(f.run(&c, "qa", QA).await.is_err());
    let dir = record_dirs(&f, &c, "qa")?.remove(0);
    std::fs::write(dir.join("stdout.log"), b"rewritten")?;
    super_reconcile(&f, &c).await?;
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["INVALID"]);
    let payload = f.query("SELECT payload_json FROM events WHERE kind = 'evidence.recorded'")?;
    assert!(payload[0].contains("OUTPUT_CHANGED"), "{payload:?}");
    assert_eq!(f.query("SELECT state FROM candidates")?, ["INVALID"]);
    Ok(())
}

#[tokio::test]
async fn test_052_04_a_pending_record_written_without_started_is_recorded_invalid() -> R {
    // M3LS-02 (CR-038 decision 1): pending facts an older writer left have no `started`. Their recovery is not a
    // permanent failure that holds the candidate back: the record is judged as it was written, RECORD_INVALID, and
    // recorded, so the candidate's history goes on.
    let (f, _faults, c, dir) = pending_qa(&[]).await?;
    let pending = pending_of(&f, &dir);
    let mut facts: serde_json::Value = serde_json::from_slice(&std::fs::read(&pending)?)?;
    facts["record"]
        .as_object_mut()
        .ok_or("pending facts without a record")?
        .remove("started")
        .ok_or("pending record without started")?;
    std::fs::write(&pending, serde_json::to_vec(&facts)?)?;
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["INVALID"]);
    let payload = f.query("SELECT payload_json FROM events WHERE kind = 'evidence.recorded'")?;
    assert!(payload[0].contains("RECORD_INVALID"), "{payload:?}");
    assert_eq!(pending_files(&f)?, 0);
    Ok(())
}

#[tokio::test]
async fn a_committed_records_pending_file_is_never_read_again() -> R {
    // M2T10R-151: once its evidence is recorded, a record's pending file plays no part: damaged later, it stops nothing.
    let f = Fixture::new().await?;
    let c = f.frozen().await?;
    let ran = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    std::fs::write(pending_of(&f, &ran.record_dir), b"{")?;
    let again = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    assert_eq!(again.outcome.status.code(), "PASS");
    assert_eq!(f.query("SELECT count(*) FROM evidence")?, ["2"]);
    Ok(())
}

/// Fails the next commit once `fail` is armed, holds the next commit two seconds once `slow` is.
#[derive(Debug, Default)]
struct Faults {
    fail: AtomicBool,
    slow: AtomicBool,
}

impl FaultHooks for Faults {
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.fail.swap(false, Ordering::SeqCst) {
            return Err(PersistError::Storage("injected commit failure".to_owned()));
        }
        if self.slow.swap(false, Ordering::SeqCst) {
            std::thread::sleep(Duration::from_secs(2));
        }
        Ok(())
    }
}

/// A release policy for the fixture's checks, `qa` in mode `qa_mode`.
fn policy(qa_mode: &str) -> String {
    serde_json::json!({"schema_version": "1.1", "checks": {
        "unit": {"mode": "product"}, "qa": {"mode": qa_mode}, "slow": {"mode": "product"},
        "pack": {"mode": "bundle"}, "sleepy": {"mode": "product"}, "blocked": {"mode": "product"}}})
    .to_string()
}

/// A fixture whose qa evidence did not commit: its record is pending.
async fn pending_qa(extra: &[(&str, String)]) -> R<(Fixture, Arc<Faults>, String, PathBuf)> {
    let faults = Arc::new(Faults::default());
    let f = Fixture::with_files(PLAN, QA_PASSES, faults.clone(), extra).await?;
    let c = f.frozen().await?;
    faults.fail.store(true, Ordering::SeqCst);
    assert!(f.run(&c, "qa", QA).await.is_err());
    let dir = record_dirs(&f, &c, "qa")?.remove(0);
    Ok((f, faults, c, dir))
}

#[tokio::test]
async fn a_pending_record_is_judged_by_its_candidates_frozen_policy_not_a_later_checkout() -> R {
    // M2T10R-200: the release policy the candidate tracks is kept as an object at the freeze and judged by its digest;
    // a later commit's policy plays no part in the reconciliation of an earlier candidate's record.
    let (f, _, c, _) = pending_qa(&[("contracts/release-policy.json", policy("product"))]).await?;
    std::fs::write(
        f.root().join("contracts/release-policy.json"),
        policy("live"),
    )?;
    git(&f.root(), &["commit", "-qam", "another policy"])?;
    new_id(f.freeze("R").await?)?;
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["PASS"]);
    Ok(())
}

#[tokio::test]
async fn a_cancelled_reconciliation_keeps_its_record_until_its_commit_ends() -> R {
    // M2T10R-201: the reconciliation is a task of its own holding the record's lock until its transaction ends, so a
    // caller that stops waiting releases nothing: a second reconciliation meanwhile leaves the record alone.
    let (f, faults, c, _) = pending_qa(&[]).await?;
    faults.slow.store(true, Ordering::SeqCst);
    let first = tokio::time::timeout(Duration::from_millis(500), super_reconcile(&f, &c)).await;
    assert!(
        first.is_err(),
        "the first reconciliation should still be committing"
    );
    assert_eq!(super_reconcile(&f, &c).await?, 0);
    for _ in 0..50 {
        if !f.query("SELECT outcome FROM evidence")?.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["PASS"]);
    Ok(())
}

#[tokio::test]
async fn the_objects_of_a_pending_record_are_restored_or_their_loss_judged_before_its_commit() -> R
{
    // M2T10R-202: an object the evidence names is put back from the record's bytes or a file that still matches its
    // digest; one that cannot be is left out, and then the record is INVALID (its file no longer matches, rule 7).
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let facts: Value = serde_json::from_slice(&std::fs::read(pending_of(&f, &dir))?)?;
    let object = |v: &Value| -> R<(PathBuf, String)> {
        Ok((
            f.root().join(v["path"].as_str().ok_or("no path")?),
            v["sha256"].as_str().ok_or("no sha")?.to_owned(),
        ))
    };
    let (record_object, record_sha) = object(&facts["record_object"])?;
    std::fs::remove_file(&record_object)?;
    let stdout = facts["objects"]
        .as_array()
        .and_then(|a| a.iter().find(|o| o["kind"] == "stdout"))
        .ok_or("no stdout object")?;
    let (stdout_object, _) = object(stdout)?;
    std::fs::remove_file(&stdout_object)?;
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["PASS"]);
    assert_eq!(hoh_core::objects::hash_file(&record_object)?.0, record_sha);
    assert!(
        stdout_object.is_file(),
        "the stdout object put back from the matching file"
    );
    // A second record whose stdout object is lost and whose stdout changed: INVALID, the lost object not registered.
    let (g, _, c2, dir2) = pending_qa(&[]).await?;
    let facts: Value = serde_json::from_slice(&std::fs::read(pending_of(&g, &dir2))?)?;
    let stdout = facts["objects"]
        .as_array()
        .and_then(|a| a.iter().find(|o| o["kind"] == "stdout"))
        .ok_or("no stdout object")?;
    let lost = g.root().join(stdout["path"].as_str().ok_or("no path")?);
    std::fs::remove_file(&lost)?;
    std::fs::write(dir2.join("stdout.log"), b"rewritten")?;
    assert_eq!(super_reconcile(&g, &c2).await?, 1);
    assert_eq!(g.query("SELECT outcome FROM evidence")?, ["INVALID"]);
    // The lost object is not among the evidence's objects (an empty stdout shares its object with an empty stderr, so
    // its path may still be registered for that one).
    let payload: Value = serde_json::from_str(
        &g.query("SELECT payload_json FROM events WHERE kind = 'evidence.recorded'")?[0],
    )?;
    let names: Vec<&str> = payload["artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["name"].as_str())
        .collect();
    assert!(!names.contains(&"stdout.log"), "{names:?}");
    assert!(names.contains(&"stderr.log"), "{names:?}");
    Ok(())
}

#[tokio::test]
async fn a_pending_file_that_is_not_a_regular_file_is_an_error_at_once() -> R {
    // M2T10R-203: the pending facts are read only from a regular file, opened without blocking.
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let pending = pending_of(&f, &dir);
    std::fs::remove_file(&pending)?;
    assert!(Command::new("mkfifo").arg(&pending).status()?.success());
    // Unblocks an old reader after five seconds, so the test ends either way.
    let mut writer = Command::new("timeout")
        .args(["10", "sh", "-c", "sleep 5; : > \"$0\""])
        .arg(&pending)
        .spawn()?;
    let began = std::time::Instant::now();
    let held = hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &c).await;
    let took = began.elapsed();
    let _ = writer.kill();
    let _ = writer.wait();
    assert!(
        took < Duration::from_secs(3),
        "the reconciliation blocked for {took:?}"
    );
    assert!(
        matches!(&held, Err(CheckError::Io(why)) if why.contains("not a regular file")),
        "{held:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_finishing_run_keeps_its_record_from_any_reconciliation_until_its_commit_ends() -> R {
    // M2T10R-150, -252: while a run's evidence is being committed, its record is its own: a reconciliation then leaves it.
    let faults = Arc::new(Faults::default());
    let f = Fixture::with(PLAN, QA_PASSES, faults.clone()).await?;
    let c = f.frozen().await?;
    faults.slow.store(true, Ordering::SeqCst);
    let (ran, reconciled) = tokio::join!(f.run(&c, "qa", QA), async {
        tokio::time::sleep(Duration::from_millis(800)).await;
        super_reconcile(&f, &c).await
    });
    assert_eq!(
        ran.map_err(|e| format!("{e:?}"))?.outcome.status.code(),
        "PASS"
    );
    assert_eq!(reconciled?, 0);
    Ok(())
}

#[tokio::test]
async fn a_record_another_holds_is_left_and_one_it_left_is_recorded() -> R {
    // M2T10R-252: the lock is all that keeps a reconciliation off a record; released, the record is recorded.
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open({
            let locks = f.state().join("locks");
            std::fs::create_dir_all(&locks)?;
            locks.join(format!(
                "{}.lock",
                dir.file_name().ok_or("no name")?.to_string_lossy()
            ))
        })?;
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)?;
    assert_eq!(super_reconcile(&f, &c).await?, 0);
    // Let go explicitly: a drop alone leaves the lock with any child another test thread forked meanwhile, until it
    // execs (ADR-022 decision 10, convention v2).
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::Unlock)?;
    drop(lock);
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["PASS"]);
    Ok(())
}

#[tokio::test]
async fn a_record_file_a_crash_left_unwritten_is_written_from_its_object() -> R {
    // M2T10R-252 (decision 8): a crash between the pending facts and the record file: the reconciliation writes the
    // record file, byte for byte the record object the evidence names.
    let (f, _, c, dir) = pending_qa(&[]).await?;
    std::fs::remove_file(dir.join("execution.json"))?;
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    let named = f.query("SELECT artifact_id FROM evidence")?;
    let sha = named[0].split(':').next().ok_or("no artifact id")?;
    assert_eq!(
        hoh_core::objects::hash_file(&dir.join("execution.json"))?.0,
        sha
    );
    Ok(())
}

#[tokio::test]
async fn a_record_directory_that_cannot_be_listed_holds_back_its_candidate() -> R {
    // M2T10R-102, -252: an enumeration that fails is an error, never "nothing pending".
    use std::os::unix::fs::PermissionsExt as _;
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let check_dir = dir.parent().ok_or("no parent")?.to_owned();
    std::fs::set_permissions(&check_dir, std::fs::Permissions::from_mode(0o000))?;
    let held = hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &c).await;
    std::fs::set_permissions(&check_dir, std::fs::Permissions::from_mode(0o755))?;
    assert!(matches!(held, Err(CheckError::Io(_))), "{held:?}");
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    Ok(())
}

#[tokio::test]
async fn the_replica_judges_a_reconciled_record_as_the_product_did() -> R {
    // M2T10R-252 (decision 9): a record recorded by the reconciliation is judged by the file scan as the product did.
    let (f, _, c, _) = pending_qa(&[]).await?;
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    let manifest = {
        let dir = record_dirs(&f, &c, "qa")?.remove(0);
        let record: Value = serde_json::from_slice(&std::fs::read(dir.join("execution.json"))?)?;
        record["candidate_manifest"]["path"]
            .as_str()
            .ok_or("no manifest")?
            .to_owned()
    };
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            REPLICA,
            concat!(env!("CARGO_MANIFEST_DIR"), "/../.."),
        ])
        .arg(f.root())
        .arg(&manifest)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let judged: Value = serde_json::from_slice(&out.stdout)?;
    let product: Value = serde_json::from_str(
        &f.query("SELECT payload_json FROM events WHERE kind = 'evidence.recorded'")?[0],
    )?;
    let id = product["record_id"].as_str().ok_or("no record id")?;
    assert_eq!(judged["members"][id][0], product["outcome"]);
    assert_eq!(judged["members"][id][1], product["outcome_reason"]);
    assert_eq!(judged["members"][id][3], serde_json::json!([]));
    Ok(())
}

/// A process that opens `path` (a FIFO) from the other end after five seconds, so an old blocking open or read ends and
/// the test with it; killed when the test is done.
fn rescue(path: &Path, write: bool) -> R<std::process::Child> {
    let script = if write {
        "sleep 5; : > \"$0\""
    } else {
        "sleep 5; cat \"$0\" > /dev/null"
    };
    Ok(Command::new("timeout")
        .args(["10", "sh", "-c", script])
        .arg(path)
        .spawn()?)
}

#[tokio::test]
async fn a_record_file_that_is_not_the_record_it_names_holds_back_its_candidate() -> R {
    // M2T10R-300: a published record file is the record object's bytes or the reconciliation refuses: changed, or no
    // longer a regular file, it never lets the record be recorded as the facts say.
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let execution = dir.join("execution.json");
    let mut record: Value = serde_json::from_slice(&std::fs::read(&execution)?)?;
    record["source_unchanged"] = Value::Bool(false);
    std::fs::remove_file(&execution)?;
    std::fs::write(&execution, serde_json::to_vec_pretty(&record)?)?;
    let held = hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &c).await;
    // Trying again cannot make it the record: a permanent fault (docs/adr/ADR-028.md decision 11, M2T16R-62).
    assert!(
        matches!(&held, Err(CheckError::Damaged(why)) if why.contains("execution.json")),
        "{held:?}"
    );
    std::fs::remove_file(&execution)?;
    assert!(Command::new("mkfifo").arg(&execution).status()?.success());
    let mut other_end = rescue(&execution, true)?;
    let began = std::time::Instant::now();
    let held = hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &c).await;
    let took = began.elapsed();
    let _ = other_end.kill();
    let _ = other_end.wait();
    assert!(
        took < Duration::from_secs(3),
        "the reconciliation blocked for {took:?}"
    );
    assert!(matches!(held, Err(CheckError::Io(_))), "{held:?}");
    assert!(f.query("SELECT outcome FROM evidence")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_object_or_a_lock_that_is_a_fifo_never_blocks_the_reconciliation() -> R {
    // M2T10R-301: objects are read, and the record's lock opened, only as regular files and without blocking: a FIFO
    // object is replaced by the record's own bytes; a FIFO lock is an error at once.
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let facts: Value = serde_json::from_slice(&std::fs::read(pending_of(&f, &dir))?)?;
    let object = f
        .root()
        .join(facts["record_object"]["path"].as_str().ok_or("no path")?);
    std::fs::remove_file(&object)?;
    assert!(Command::new("mkfifo").arg(&object).status()?.success());
    let mut other_end = rescue(&object, true)?;
    let began = std::time::Instant::now();
    let recorded = super_reconcile(&f, &c).await;
    let took = began.elapsed();
    let _ = other_end.kill();
    let _ = other_end.wait();
    assert!(
        took < Duration::from_secs(3),
        "blocked on the object for {took:?}"
    );
    assert_eq!(recorded?, 1);
    assert!(std::fs::symlink_metadata(&object)?.file_type().is_file());
    let (g, _, c2, dir2) = pending_qa(&[]).await?;
    let locks = g.state().join("locks");
    std::fs::create_dir_all(&locks)?;
    let lock = locks.join(format!(
        "{}.lock",
        dir2.file_name().ok_or("no name")?.to_string_lossy()
    ));
    let _ = std::fs::remove_file(&lock);
    assert!(Command::new("mkfifo").arg(&lock).status()?.success());
    let mut other_end = rescue(&lock, false)?;
    let began = std::time::Instant::now();
    let held = hoh_app::verify::check::reconcile(&g.store.evidence_handle(), &g.state(), &c2).await;
    let took = began.elapsed();
    let _ = other_end.kill();
    let _ = other_end.wait();
    assert!(
        took < Duration::from_secs(3),
        "blocked on the lock for {took:?}"
    );
    assert!(matches!(held, Err(CheckError::Io(_))), "{held:?}");
    Ok(())
}

#[tokio::test]
async fn a_command_cannot_keep_its_own_run_from_its_record_through_the_lock_path() -> R {
    // M2T10R-350: the record's lock is taken before the command runs and held to the commit, so a command that puts a
    // FIFO where the lock was opened neither hangs the run nor loses its record.
    let f = Fixture::with_qa(&format!(
        "rm -f \"$HOH_EVIDENCE_DIR/../.lock\" && mkfifo \"$HOH_EVIDENCE_DIR/../.lock\"\n{QA_PASSES}"
    ))
    .await?;
    let c = f.frozen().await?;
    let ran = tokio::time::timeout(Duration::from_secs(20), f.run(&c, "qa", QA))
        .await
        .map_err(|_| "the run hung on the lock path")?
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(ran.outcome.status.code(), "PASS");
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["PASS"]);
    Ok(())
}

#[tokio::test]
async fn a_lost_policy_or_spec_object_is_put_back_before_the_command_runs() -> R {
    // M2T10R-352: the pre-check finds the frozen spec and policy objects there, or puts them back from the checkout it
    // has just found unchanged, before the command runs; the record is then judged and recorded as any.
    let f = Fixture::with_files(
        PLAN,
        QA_PASSES,
        Arc::new(NoFaults),
        &[("contracts/release-policy.json", policy("product"))],
    )
    .await?;
    let c = f.frozen().await?;
    for rel in ["contracts/release-policy.json", "docs/spec/index.json"] {
        let (sha, _) = hoh_core::objects::hash_file(&f.root().join(rel))?;
        std::fs::remove_file(f.root().join(hoh_core::objects::relative_path(&sha)))?;
    }
    let ran = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    assert_eq!(ran.outcome.status.code(), "PASS");
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["PASS"]);
    Ok(())
}

#[tokio::test]
async fn a_pending_record_whose_policy_object_is_lost_is_held_never_judged_without_policy() -> R {
    // M2T10R-353: the reconciliation reads no checkout; a frozen policy it cannot read is an error, never no policy.
    let (f, _, c, _) = pending_qa(&[("contracts/release-policy.json", policy("product"))]).await?;
    let (sha, _) = hoh_core::objects::hash_file(&f.root().join("contracts/release-policy.json"))?;
    std::fs::remove_file(f.root().join(hoh_core::objects::relative_path(&sha)))?;
    let held = hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &c).await;
    assert!(
        matches!(&held, Err(CheckError::Io(why)) if why.contains("release policy")),
        "{held:?}"
    );
    assert!(f.query("SELECT outcome FROM evidence")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_damaged_evidence_object_is_put_back_from_its_matching_file() -> R {
    // M2T10R-353: an object whose bytes no longer match its name is not taken as there; it is put back from the record
    // file that still matches its digest.
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let facts: Value = serde_json::from_slice(&std::fs::read(pending_of(&f, &dir))?)?;
    let artifact = facts["objects"]
        .as_array()
        .and_then(|a| a.iter().find(|o| o["kind"] == "artifact"))
        .ok_or("no artifact object")?;
    let object = f.root().join(artifact["path"].as_str().ok_or("no path")?);
    let sha = artifact["sha256"].as_str().ok_or("no sha")?.to_owned();
    std::fs::remove_file(&object)?;
    std::fs::write(&object, b"damaged")?;
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["PASS"]);
    assert_eq!(hoh_core::objects::hash_file(&object)?.0, sha);
    Ok(())
}

#[tokio::test]
async fn the_next_run_on_an_unchanged_checkout_puts_a_lost_policy_back_and_records_what_was_pending()
-> R {
    // M2T10R-352: the pre-check comes before the reconciliation, so a run on the candidate's checkout puts the lost
    // policy object back and the pending record is then recorded before the run's own.
    let (f, _, c, _) = pending_qa(&[("contracts/release-policy.json", policy("product"))]).await?;
    let (sha, _) = hoh_core::objects::hash_file(&f.root().join("contracts/release-policy.json"))?;
    std::fs::remove_file(f.root().join(hoh_core::objects::relative_path(&sha)))?;
    let ran = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    assert_eq!(ran.outcome.status.code(), "PASS");
    assert_eq!(f.query("SELECT outcome FROM evidence")?, ["PASS", "PASS"]);
    Ok(())
}

#[tokio::test]
async fn a_command_clearing_its_record_directory_leaves_the_records_lock_alone() -> R {
    // M2T10R-400: the record's lock is HoH's state outside the directory the command writes to, so a command that
    // clears what lies beside its artifacts cannot let a reconciliation take over the record its run is committing.
    let faults = Arc::new(Faults::default());
    let f = Fixture::with(
        PLAN,
        &format!(
            "rm -f \"$HOH_EVIDENCE_DIR\"/../.lock \"$HOH_EVIDENCE_DIR\"/../.*.lock\n{QA_PASSES}"
        ),
        faults.clone(),
    )
    .await?;
    let c = f.frozen().await?;
    faults.slow.store(true, Ordering::SeqCst);
    let (ran, reconciled) = tokio::join!(f.run(&c, "qa", QA), async {
        tokio::time::sleep(Duration::from_millis(800)).await;
        super_reconcile(&f, &c).await
    });
    assert_eq!(
        ran.map_err(|e| format!("{e:?}"))?.outcome.status.code(),
        "PASS"
    );
    assert_eq!(
        reconciled?, 0,
        "the reconciliation took over a record still being committed"
    );
    Ok(())
}

#[tokio::test]
async fn whatever_a_command_does_to_its_record_directory_its_run_is_recorded() -> R {
    // M2T10R-450 (decision 6, 8): after the command, the finishing task takes its record directory's reserved names
    // back; a command that removed or replaced them, or wrote a record there, leaves a recorded run, INVALID with the
    // change named, never an abort and never a held candidate. A pending file it plants there is a stray file.
    for (label, script, named) in [
        (
            "stdout removed",
            "rm \"$HOH_EVIDENCE_DIR/../stdout.log\"; exit 1",
            Some("stdout.log"),
        ),
        (
            "stderr turned into a directory",
            "rm \"$HOH_EVIDENCE_DIR/../stderr.log\" && mkdir \"$HOH_EVIDENCE_DIR/../stderr.log\"",
            Some("stderr.log"),
        ),
        (
            "a record written",
            "printf '{}' > \"$HOH_EVIDENCE_DIR/../execution.json\"",
            Some("execution.json"),
        ),
        (
            "the record directory removed",
            "rm -rf \"$(dirname \"$HOH_EVIDENCE_DIR\")\"",
            Some("record directory"),
        ),
        (
            "a pending file planted",
            "printf '{' > \"$HOH_EVIDENCE_DIR/../recording.json\"",
            None,
        ),
    ] {
        let f = Fixture::with_qa(&format!("{script}\n{QA_PASSES}")).await?;
        let c = f.frozen().await?;
        let ran = f
            .run(&c, "qa", QA)
            .await
            .map_err(|e| format!("{label}: {e:?}"))?;
        let integrity =
            f.query("SELECT payload_json FROM events WHERE kind = 'integrity_violation'")?;
        match named {
            Some(name) => {
                assert_eq!(ran.outcome.status.code(), "INVALID", "{label}");
                assert!(
                    integrity.iter().any(|p| p.contains(name)),
                    "{label}: {integrity:?}"
                );
            }
            None => {
                assert_eq!(ran.outcome.status.code(), "PASS", "{label}");
                assert!(integrity.is_empty(), "{label}: {integrity:?}");
            }
        }
        assert_eq!(f.query("SELECT count(*) FROM evidence")?, ["1"], "{label}");
        assert!(ran.record_dir.join("execution.json").is_file(), "{label}");
        let again = f.run(&c, "qa", QA).await;
        assert!(again.is_ok(), "{label}: the candidate is held: {again:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_lock_path_that_is_a_link_or_a_fifo_with_a_reader_is_refused() -> R {
    // M2T10R-452: the lock is opened without following links and kept only as a regular file, also when a FIFO there
    // has a reader that lets a non-blocking open through.
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let locks = f.state().join("locks");
    std::fs::create_dir_all(&locks)?;
    let lock = locks.join(format!(
        "{}.lock",
        dir.file_name().ok_or("no name")?.to_string_lossy()
    ));
    let _ = std::fs::remove_file(&lock);
    std::os::unix::fs::symlink(f.dir.path().join("elsewhere"), &lock)?;
    let held = hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &c).await;
    assert!(
        matches!(held, Err(CheckError::Io(_))),
        "a linked lock: {held:?}"
    );
    assert!(
        !f.dir.path().join("elsewhere").exists(),
        "the link was followed"
    );
    std::fs::remove_file(&lock)?;
    assert!(Command::new("mkfifo").arg(&lock).status()?.success());
    let mut reader = Command::new("timeout")
        .args(["10", "sh", "-c", "exec cat \"$0\" > /dev/null"])
        .arg(&lock)
        .spawn()?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let held = hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &c).await;
    let _ = reader.kill();
    let _ = reader.wait();
    assert!(
        matches!(&held, Err(CheckError::Io(why)) if why.contains("not a regular file")),
        "a FIFO lock with a reader: {held:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_command_changing_its_record_directory_is_recorded_whatever_it_changed() -> R {
    // M2T10R-500, -501: permissions taken away and HoH's own logs or directory swapped for others of the same type are
    // changes recorded (INVALID), never an abort or a held candidate; a command rebuilding its own artifacts/ only
    // writes its output, and its run is judged on it.
    for (label, script, invalid) in [
        (
            "stdout made unreadable",
            "chmod 000 \"$HOH_EVIDENCE_DIR/../stdout.log\"; exit 1",
            true,
        ),
        (
            "the record directory made read-only",
            "printf '%s\\n' '{\"schema_version\": \"1.0\", \"test_id\": \"TEST-001-01\", \"name\": \"t\", \"status\": \"PASS\"}' > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"; chmod 0555 \"$HOH_EVIDENCE_DIR/..\"",
            true,
        ),
        (
            "stdout swapped for another file",
            "mv \"$HOH_EVIDENCE_DIR/../stdout.log\" \"$HOH_EVIDENCE_DIR/../old.log\" && printf REPLACED > \"$HOH_EVIDENCE_DIR/../stdout.log\"",
            true,
        ),
        (
            "the record directory swapped for another",
            "d=\"$(dirname \"$HOH_EVIDENCE_DIR\")\"; mv \"$d\" \"$d.old\" && mkdir -p \"$HOH_EVIDENCE_DIR\" && : > \"$d/stdout.log\" && : > \"$d/stderr.log\"",
            true,
        ),
        (
            "its own artifacts rebuilt",
            "rm -rf \"$HOH_EVIDENCE_DIR\" && mkdir \"$HOH_EVIDENCE_DIR\"",
            false,
        ),
    ] {
        let f = Fixture::with_qa(&format!("{script}\n{QA_PASSES}")).await?;
        let c = f.frozen().await?;
        let ran = f
            .run(&c, "qa", QA)
            .await
            .map_err(|e| format!("{label}: {e:?}"))?;
        assert_eq!(
            ran.outcome.status.code() == "INVALID",
            invalid,
            "{label}: {:?}",
            ran.outcome
        );
        assert_eq!(f.query("SELECT count(*) FROM evidence")?, ["1"], "{label}");
        let again = f.run(&c, "qa", QA).await;
        assert!(again.is_ok(), "{label}: the candidate is held: {again:?}");
    }
    Ok(())
}

#[tokio::test]
async fn every_change_a_command_makes_to_its_record_directory_is_named_and_none_stops_the_run() -> R
{
    // M2T10R-550, -552, -553: each case is recorded INVALID with its own change named in full, the run never aborts and
    // the candidate is never held; a command planting HoH's pending file for its own record is one of them.
    for (label, script, change) in [
        (
            "stderr turned into a directory holding a closed one",
            "rm \"$HOH_EVIDENCE_DIR/../stderr.log\" && mkdir -p \"$HOH_EVIDENCE_DIR/../stderr.log/x\" && chmod 0500 \"$HOH_EVIDENCE_DIR/../stderr.log/x\" \"$HOH_EVIDENCE_DIR/../stderr.log\"",
            "the command removed or replaced stderr.log in its record directory",
        ),
        (
            "stderr made unreadable",
            "chmod 000 \"$HOH_EVIDENCE_DIR/../stderr.log\"",
            "the command changed the permissions of stderr.log",
        ),
        (
            "artifacts replaced by a file",
            "rm -rf \"$HOH_EVIDENCE_DIR\" && : > \"$HOH_EVIDENCE_DIR\"; exit 0",
            "the command replaced its artifacts directory",
        ),
        (
            "the record directory removed",
            "rm -rf \"$(dirname \"$HOH_EVIDENCE_DIR\")\"",
            "the command removed or replaced its record directory",
        ),
        (
            "HoH's pending file planted",
            "mkdir -p \"$HOH_EVIDENCE_DIR/../../../../../pending\" && printf '{' > \"$HOH_EVIDENCE_DIR/../../../../../pending/$HOH_CHECK_RECORD_ID.json\"",
            "the command wrote HoH's pending file for its record",
        ),
    ] {
        let f = Fixture::with_qa(&format!("{script}\n{QA_PASSES}")).await?;
        let c = f.frozen().await?;
        let ran = f
            .run(&c, "qa", QA)
            .await
            .map_err(|e| format!("{label}: {e:?}"))?;
        assert_eq!(ran.outcome.status.code(), "INVALID", "{label}");
        let integrity =
            f.query("SELECT payload_json FROM events WHERE kind = 'integrity_violation'")?;
        let named: Vec<String> = integrity
            .iter()
            .filter_map(|p| serde_json::from_str::<Value>(p).ok())
            .flat_map(|p| {
                p["reasons"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r.as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(named.iter().any(|r| r == change), "{label}: {named:?}");
        let again = f.run(&c, "qa", QA).await;
        assert!(again.is_ok(), "{label}: the candidate is held: {again:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_pending_record_is_recorded_only_under_its_own_candidate_and_check() -> R {
    // M2T10R-551: pending facts are bound to the record directory by candidate and check as well as by record id.
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let record_id = dir
        .file_name()
        .ok_or("no name")?
        .to_string_lossy()
        .into_owned();
    // A directory of the same record id under another candidate's evidence (probe X2 of the review).
    let other = format!("CAND-{}", "b".repeat(64));
    let elsewhere = f
        .state()
        .join("evidence")
        .join(&other)
        .join("qa")
        .join(&record_id);
    std::fs::create_dir_all(&elsewhere)?;
    let refused =
        hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &other).await;
    assert!(
        matches!(&refused, Err(CheckError::Damaged(why)) if why.contains(&other)),
        "{refused:?}"
    );
    assert!(!elsewhere.join("execution.json").exists());
    assert_eq!(f.query("SELECT state FROM candidates")?, ["FROZEN"]);
    std::fs::remove_dir(&elsewhere)?;
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_committed_records_pending_file_and_lock_are_removed() -> R {
    // M2T10R-554: once its evidence is recorded, a record's pending facts and lock are no longer kept.
    let f = Fixture::new().await?;
    let c = f.frozen().await?;
    let ran = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    assert!(!pending_of(&f, &ran.record_dir).exists());
    assert!(
        !f.state()
            .join("locks")
            .join(format!("{}.lock", ran.record_id))
            .exists()
    );
    let (g, _, c2, dir) = pending_qa(&[]).await?;
    assert!(pending_of(&g, &dir).exists());
    assert_eq!(super_reconcile(&g, &c2).await?, 1);
    assert!(!pending_of(&g, &dir).exists());
    Ok(())
}

#[tokio::test]
async fn hohs_locks_left_unignored_after_the_freeze_are_refused_before_the_run() -> R {
    // M2T10R-553: the guard names locks/ as it names evidence/.
    let f = Fixture::new().await?;
    let c = f.frozen().await?;
    std::fs::write(f.state().join(".gitignore"), "*\n!locks/\n!locks/**\n")?;
    let reasons = check_refused(f.pre_check(&c, "qa", QA, "Q/attempt-1")?)?;
    assert!(reasons.iter().any(|r| r.contains("locks")), "{reasons:?}");
    Ok(())
}

#[tokio::test]
async fn the_reclaiming_rules_each_hold_on_their_own() -> R {
    // M2T10R-651: a record directory swapped for another holding HoH's own logs, an unreadable artifact, and an
    // artifacts/ closed by the command: each recorded as its rule says, and the candidate's next run goes ahead.
    for (label, script, outcome, change) in [
        (
            "the record directory swapped, HoH's logs moved into the new one",
            "d=\"$(dirname \"$HOH_EVIDENCE_DIR\")\"; mv \"$d\" \"$d.old\" && mkdir -p \"$HOH_EVIDENCE_DIR\" && mv \"$d.old/stdout.log\" \"$d.old/stderr.log\" \"$d/\"",
            "INVALID",
            Some("the command removed or replaced its record directory"),
        ),
        (
            "the results made unreadable",
            "printf '%s\\n' '{\"schema_version\": \"1.0\", \"test_id\": \"TEST-001-01\", \"name\": \"t\", \"status\": \"PASS\"}' > \"$HOH_EVIDENCE_DIR/test-results.jsonl\" && chmod 000 \"$HOH_EVIDENCE_DIR/test-results.jsonl\"; exit 0",
            "INVALID",
            None,
        ),
        (
            "artifacts closed",
            "chmod 000 \"$HOH_EVIDENCE_DIR\"; exit 0",
            "INVALID",
            Some("the command changed the permissions of its artifacts directory"),
        ),
    ] {
        let f = Fixture::with_qa(&format!("{QA_PASSES}{script}\n")).await?;
        let c = f.frozen().await?;
        let ran = f
            .run(&c, "qa", QA)
            .await
            .map_err(|e| format!("{label}: {e:?}"))?;
        assert_eq!(
            ran.outcome.status.code(),
            outcome,
            "{label}: {:?}",
            ran.reasons
        );
        let named: Vec<String> = f
            .query("SELECT payload_json FROM events WHERE kind = 'integrity_violation'")?
            .iter()
            .filter_map(|p| serde_json::from_str::<Value>(p).ok())
            .flat_map(|p| {
                p["reasons"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r.as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
            .collect();
        match change {
            Some(change) => assert!(named.iter().any(|r| r == change), "{label}: {named:?}"),
            None => {
                let record = f.record(&ran)?;
                assert_eq!(
                    record["missing_artifacts"],
                    serde_json::json!(["test-results.jsonl"]),
                    "{label}"
                );
                assert!(
                    ran.reasons.contains(&"ARTIFACT_MISSING"),
                    "{label}: {:?}",
                    ran.reasons
                );
            }
        }
        let again = f.run(&c, "qa", QA).await;
        assert!(again.is_ok(), "{label}: the candidate is held: {again:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_pending_record_under_another_check_of_its_candidate_is_refused() -> R {
    // M2T10R-651: the binding holds by check too, also for a directory that comes first in the enumeration.
    let (f, _, c, dir) = pending_qa(&[]).await?;
    let record_id = dir
        .file_name()
        .ok_or("no name")?
        .to_string_lossy()
        .into_owned();
    let elsewhere = f
        .state()
        .join("evidence")
        .join(&c)
        .join("blocked")
        .join(&record_id);
    std::fs::create_dir_all(&elsewhere)?;
    let refused =
        hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &c).await;
    assert!(
        matches!(&refused, Err(CheckError::Damaged(why)) if why.contains("blocked")),
        "{refused:?}"
    );
    std::fs::remove_dir(&elsewhere)?;
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    Ok(())
}

#[tokio::test]
async fn what_a_crash_between_commit_and_settling_left_is_swept() -> R {
    // M2T10R-652: a recorded record's leftover pending and lock files are removed by the next reconciliation, unread.
    let f = Fixture::new().await?;
    let c = f.frozen().await?;
    let ran = f.run(&c, "qa", QA).await.map_err(|e| format!("{e:?}"))?;
    let lock = f
        .state()
        .join("locks")
        .join(format!("{}.lock", ran.record_id));
    std::fs::write(pending_of(&f, &ran.record_dir), b"{")?;
    std::fs::write(&lock, b"")?;
    assert_eq!(super_reconcile(&f, &c).await?, 0);
    assert!(!pending_of(&f, &ran.record_dir).exists());
    assert!(!lock.exists());
    Ok(())
}

/// [`PLAN`] with the reviewers' planned checks the attempt-level record names.
const PLAN_WITH_INDEPENDENT: &str = r#"{"schema_version": "1.0", "plan_id": "fixture", "checks": {
  "qa": {"mode": "product", "argv": ["bash", "qa.sh"], "artifacts": ["test-results.jsonl"], "timeout_seconds": 60},
  "independent-qa": {"mode": "product", "argv": ["bash", "-c", "true"]}}}
"#;

#[tokio::test]
async fn a_verifier_attempt_whose_run_directory_changed_is_recorded_invalid_by_its_marker_record()
-> R {
    // docs/adr/ADR-028.md decision 8: the attempt-level record of a run directory found changed: check
    // independent-qa, command ["hoh-runtime:verification-attempt", <attempt>] (a marker, never executed), exit 1,
    // source_unchanged false, empty stdout and stderr, no artifacts, both trees in evidence.recorded; valid under the
    // locked execution schema; principle one vetoes it (COMMAND_MISMATCH, SOURCE_CHANGED), the candidate INVALID and
    // integrity_violation in the evidence's transaction. A plan without the check: CHECK_NOT_PLANNED instead.
    for (plan, mismatch) in [
        (PLAN_WITH_INDEPENDENT, "COMMAND_MISMATCH"),
        (PLAN, "CHECK_NOT_PLANNED"),
    ] {
        let f = Fixture::with(plan, QA_PASSES, Arc::new(NoFaults)).await?;
        let c = f.frozen().await?;
        let ran = hoh_app::verify::check::record_attempt_change(
            &f.store,
            &f.state(),
            &hoh_app::verify::check::AttemptChange {
                candidate_id: c.clone(),
                attempt_id: "Q/attempt-1".to_owned(),
                check_id: "independent-qa".to_owned(),
                tree_before: serde_json::json!({"workspace_sha256": "a"}),
                tree_after: serde_json::json!({"workspace_sha256": "b"}),
                reasons: vec!["the run directory changed: src/lib.rs".to_owned()],
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        let record = f.record(&ran)?;
        assert_eq!(
            record["command"],
            serde_json::json!(["hoh-runtime:verification-attempt", "Q/attempt-1"])
        );
        assert_eq!(record["started"], false);
        assert_eq!(
            (
                record["exit_code"].as_i64(),
                record["source_unchanged"].as_bool(),
                record["artifacts"].as_array().map(Vec::len),
                record["producer_attempt_id"].as_str()
            ),
            (Some(127), Some(false), Some(0), Some("Q/attempt-1"))
        );
        for log in ["stdout.log", "stderr.log"] {
            assert_eq!(std::fs::read(ran.record_dir.join(log))?.len(), 0, "{log}");
        }
        let script = "import json,sys\nimport jsonschema\n\
            if 'date-time' not in jsonschema.FormatChecker().checkers:\n    \
                sys.exit('jsonschema cannot check date-time: install requirements-dev.txt')\n\
            schema = json.load(open(sys.argv[1] + '/contracts/execution.schema.json'))\n\
            jsonschema.validate(json.load(open(sys.argv[2])), schema, format_checker=jsonschema.FormatChecker())\n";
        let out = Command::new("python3")
            .args([
                "-I",
                "-c",
                script,
                concat!(env!("CARGO_MANIFEST_DIR"), "/../.."),
            ])
            .arg(ran.record_dir.join("execution.json"))
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(ran.outcome.status.code(), "INVALID");
        assert!(
            ran.reasons.contains(&mismatch) && ran.reasons.contains(&"SOURCE_CHANGED"),
            "{mismatch}: {:?}",
            ran.reasons
        );
        assert_eq!(
            f.query("SELECT outcome || ':' || check_id || ':' || attempt_id FROM evidence")?,
            ["INVALID:independent-qa:Q/attempt-1"]
        );
        assert_eq!(f.query("SELECT state FROM candidates")?, ["INVALID"]);
        assert_eq!(
            f.query("SELECT count(*) FROM events WHERE kind = 'integrity_violation'")?,
            ["1"]
        );
        assert_eq!(
            f.query(
                "SELECT json_extract(payload_json, '$.tree_before.workspace_sha256') || json_extract(payload_json, \
                 '$.tree_after.workspace_sha256') FROM events WHERE kind = 'evidence.recorded'"
            )?,
            ["ab"]
        );
    }
    Ok(())
}

/// Fails the next commit once `fail` is armed; the first time the writer takes an Evidence request, before its
/// transaction begins, commits `stop` (SQL by another connection: a run's stop that lands between a recovery's read of
/// its files and its write; docs/adr/ADR-031.md test plan, 停住之后的写入口 (6)).
#[derive(Debug, Default)]
struct StopBeforeEvidence {
    fail: AtomicBool,
    stop: std::sync::Mutex<Option<(PathBuf, String)>>,
    failed: std::sync::Mutex<Vec<String>>,
}

impl FaultHooks for StopBeforeEvidence {
    fn before_commit(&self) -> Result<(), PersistError> {
        if self.fail.swap(false, Ordering::SeqCst) {
            return Err(PersistError::Storage("injected commit failure".to_owned()));
        }
        Ok(())
    }

    fn before_job(&self, job: &'static str) {
        if job != "Evidence" {
            return;
        }
        let Some((db, sql)) = self.stop.lock().ok().and_then(|mut s| s.take()) else {
            return;
        };
        let out = Command::new("python3")
            .args([
                "-c",
                "import sqlite3,sys\nc=sqlite3.connect(sys.argv[1])\nc.executescript(sys.argv[2])\nc.commit()",
            ])
            .arg(db)
            .arg(sql)
            .output();
        let error = match out {
            Ok(out) if out.status.success() => return,
            Ok(out) => String::from_utf8_lossy(&out.stderr).into_owned(),
            Err(e) => e.to_string(),
        };
        if let Ok(mut failed) = self.failed.lock() {
            failed.push(error);
        }
    }
}

/// Run R's published INCOMPLETE, as another writer's commit leaves it (its run.result named by the revision it moved R
/// to, as the writer names it).
const STOP_INCOMPLETE: &str =
    "UPDATE runs SET state = 'INCOMPLETE', revision = revision + 1 WHERE run_id = 'R';
    INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
      ('p1', 'R/result/' || (SELECT revision FROM runs WHERE run_id = 'R'), 'R', 'run.result',
       json_object('run_id', 'R', 'state', 'INCOMPLETE'), '2026-11-15T00:00:00Z');";

/// A fixture whose qa check of candidate C (run R, a qa script `qa`) left its record pending (its commit failed).
async fn pending_with(qa: &str) -> R<(Fixture, Arc<StopBeforeEvidence>, String)> {
    let hook = Arc::new(StopBeforeEvidence::default());
    let f = Fixture::with_files(PLAN, qa, hook.clone(), &[]).await?;
    let c = f.frozen().await?;
    hook.fail.store(true, Ordering::SeqCst);
    assert!(f.run(&c, "qa", QA).await.is_err());
    assert_eq!(pending_files(&f)?, 1);
    Ok((f, hook, c))
}

fn pending_files(f: &Fixture) -> R<usize> {
    Ok(std::fs::read_dir(f.state().join("pending"))?
        .filter(|e| {
            e.as_ref()
                .is_ok_and(|e| e.path().extension().is_some_and(|x| x == "json"))
        })
        .count())
}

#[tokio::test]
async fn a_live_recovery_whose_run_stops_before_its_write_is_held_and_done_once_the_run_works_again()
-> R {
    // docs/adr/ADR-031.md correction D (-601, the test plan's 停住之后的写入口 (6), interleaving one): candidate C is a
    // live obligation (VERIFYING, its round open); its recovery has read its pending files when the run's INCOMPLETE is
    // published, before its evidence::record: the intent stays Progress (the stop does not make it history), the write
    // is Held — no evidence, no event of it anywhere, the record still pending. Once the run works again (a direct state
    // change: ResumeRun from INCOMPLETE is slice S1d) the recovery records it, as the run's.
    let (f, hook, c) = pending_with(QA_PASSES).await?;
    f.seed(&format!(
        "UPDATE candidates SET state = 'VERIFYING' WHERE candidate_id = '{c}';
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', 'rd/opened', 'R', 'verification.round_opened', json_object('round_id', 'rd', 'candidate_id', '{c}'),
            '2026-11-15T00:00:00Z');"
    ))?;
    if let Ok(mut stop) = hook.stop.lock() {
        *stop = Some((f.state().join("state.db"), STOP_INCOMPLETE.to_owned()));
    }
    let held = hoh_app::verify::check::reconcile(&f.store.evidence_handle(), &f.state(), &c).await;
    assert!(
        matches!(held, Err(CheckError::Store(PersistError::Held { .. }))),
        "{held:?}"
    );
    assert_eq!(
        hook.failed.lock().map(|e| e.clone()).unwrap_or_default(),
        Vec::<String>::new()
    );
    assert_eq!(f.query("SELECT count(*) FROM evidence")?, ["0"]);
    assert_eq!(
        f.query(
            "SELECT count(*) FROM events WHERE kind IN ('evidence.recorded', 'integrity_violation')"
        )?,
        ["0"]
    );
    assert_eq!(pending_files(&f)?, 1);
    f.seed("UPDATE runs SET state = 'RUNNING' WHERE run_id = 'R';")?;
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    assert_eq!(
        f.query("SELECT coalesce(run_id, 'null') FROM events WHERE kind = 'evidence.recorded'")?,
        ["R"]
    );
    assert_eq!(pending_files(&f)?, 0);
    Ok(())
}

#[tokio::test]
async fn a_history_recovery_whose_run_stops_before_its_write_is_written_as_records_and_settled() -> R
{
    // docs/adr/ADR-031.md correction D (-401, -502; the test plan's 停住之后的写入口 (6) interleaving two and (7) with a
    // real pending record): C's qa check rewrote src/lib.rs (SOURCE_CHANGED) and its record stayed pending; C2 frozen
    // from that change supersedes C, so C's recovery is history. The run still works when the recovery reads C's files,
    // and stops (INCOMPLETE published) before the write: the intent is Record, so the evidence row is written and its
    // evidence.recorded and integrity_violation (source changed: src/lib.rs) are project-scoped (run_id null, R in the payload),
    // the run's latest event is still its run.result, and the record is settled. The start's bookkeeping after it is a
    // Record too, and C is no longer unrecovered.
    let (f, hook, c) = pending_with(&format!(
        "printf 'pub fn a() {{ 1; }}\\n' > src/lib.rs\n{QA_PASSES}"
    ))
    .await?;
    git(&f.root(), &["commit", "-qam", "the change the check made"])?;
    let c2 = new_id(f.freeze("R").await?)?;
    assert_ne!(c, c2);
    if let Ok(mut stop) = hook.stop.lock() {
        *stop = Some((f.state().join("state.db"), STOP_INCOMPLETE.to_owned()));
    }
    let reader = f.store.reader()?;
    assert!(reader.start_recovery_wanted(&c)?);
    assert_eq!(super_reconcile(&f, &c).await?, 1);
    assert_eq!(
        hook.failed.lock().map(|e| e.clone()).unwrap_or_default(),
        Vec::<String>::new()
    );
    f.store
        .record_start_recovery(&c, Ok(1), std::time::SystemTime::now())
        .await?;
    assert_eq!(
        f.query(
            "SELECT kind || ' ' || coalesce(run_id, 'null') || ' ' || coalesce(json_extract(payload_json, '$.run_id'), '-') \
             FROM events WHERE kind IN ('evidence.recorded', 'integrity_violation') ORDER BY seq"
        )?,
        ["evidence.recorded null R", "integrity_violation null R"]
    );
    assert!(
        f.query("SELECT json_extract(payload_json, '$.reasons') FROM events WHERE kind = 'integrity_violation'")?[0]
            .contains("source changed: src/lib.rs")
    );
    assert_eq!(f.query("SELECT count(*) FROM evidence")?, ["1"]);
    assert_eq!(
        f.query("SELECT kind FROM events WHERE run_id = 'R' ORDER BY seq DESC LIMIT 1")?,
        ["run.result"]
    );
    assert_eq!(pending_files(&f)?, 0);
    assert!(!f.store.reader()?.unrecovered_candidates()?.contains(&c));
    Ok(())
}

#[tokio::test]
async fn test_052_04_a_gate_report_delivery_failure_is_still_recorded_started() -> R {
    use std::os::unix::fs::PermissionsExt as _;
    let f = Fixture::with_qa("exit 127\n").await?;
    // An owned gate fixture closes its control endpoint before adoption returns, deterministically failing sendmsg.
    let gate = f.state().join("m3ls100-broken-gate");
    std::fs::write(
        &gate,
        "#!/usr/bin/python3\nimport os,time\nos.close(0)\ntime.sleep(30)\n",
    )?;
    std::fs::set_permissions(&gate, std::fs::Permissions::from_mode(0o700))?;
    let c = f.frozen().await?;
    let ran = run_with(
        &f.store,
        &f.root(),
        &f.state(),
        &Request {
            candidate_id: c,
            check_id: "qa".into(),
            argv: QA.iter().map(|a| (*a).to_owned()).collect(),
            producer_attempt_id: "Q/attempt-1".into(),
        },
        Launch {
            gate: Some(gate),
            adopt: Some(Box::new(|pid| {
                let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while std::path::Path::new(&format!("/proc/{pid}/fd/0")).exists() {
                    if std::time::Instant::now() > end {
                        return Err("gate did not close stdin".into());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Ok(())
            })),
            ..Launch::default()
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    let record = f.record(&ran)?;
    assert_eq!(record["started"], true, "{record}");
    assert_ne!(record["exit_code"], 0, "{record}");
    assert_ne!(ran.outcome.reason, Some("NOT_STARTED"));
    assert!(
        std::fs::read_to_string(ran.record_dir.join("stderr.log"))?
            .contains("cannot deliver gate report descriptor")
    );
    Ok(())
}

/// CR044-201: production check/attempt/recovery judges keep a later revision of the same bytes.
/// Revision Y is fixture metadata; all evidence construction and publication use product entry points.
#[tokio::test]
async fn cr044_201_same_bytes_revision_preserves_all_246_acceptance_rows() -> R {
    for entry in ["check", "attempt", "recovery"] {
        let hook = Arc::new(StopBeforeEvidence::default());
        let f = Fixture::with(PLAN, QA_PASSES, hook.clone()).await?;
        let requirements: Vec<Value> = (1..=246).map(|i| serde_json::json!({"id":format!("REQ-{i:03}"),"acceptance":[{"id":format!("AC-{i:03}-01")}]})).collect();
        let spec = common::spec::write(
            &f.root(),
            &serde_json::json!({"requirements":requirements}),
            "qa",
        )?;
        let mut qa =
            "cat > \"$HOH_EVIDENCE_DIR/test-results.jsonl\" <<'CR044_RESULTS'\n".to_owned();
        for i in 1..=246 {
            qa.push_str(&format!("{{\"schema_version\":\"1.0\",\"test_id\":\"TEST-{i:03}-01\",\"name\":\"case\",\"status\":\"PASS\"}}\n"));
        }
        qa.push_str("CR044_RESULTS\n");
        std::fs::write(f.root().join("qa.sh"), qa)?;
        git(&f.root(), &["add", "docs/spec", "qa.sh"])?;
        git(
            &f.root(),
            &["commit", "-q", "-m", "CR044 complete acceptance fixture"],
        )?;
        f.seed_attempts()?;
        let (sha, _) = hoh_core::objects::hash_file(&f.root().join("docs/spec/index.json"))?;
        let mut sql = format!(
            "UPDATE specs SET sha256='{sha}' WHERE spec_id=(SELECT spec_id FROM runs WHERE run_id='R');\n"
        );
        for i in 1..=246 {
            sql.push_str(&format!("INSERT INTO requirements(requirement_id,spec_id,title,required_release) SELECT 'REQ-{i:03}',spec_id,'fixture',1 FROM runs WHERE run_id='R';\nINSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) SELECT 'AC-{i:03}-01','REQ-{i:03}',spec_id,'{{\"test_id\":\"TEST-{i:03}-01\"}}','qa' FROM runs WHERE run_id='R';\n"));
        }
        f.seed(&sql)?;
        let candidate = new_id(f.freeze("R").await?)?;
        let x = f
            .store
            .reader()?
            .run_acceptance("R")?
            .ok_or("spec X")?
            .spec_id;
        if entry == "recovery" {
            hook.fail.store(true, Ordering::SeqCst);
            assert!(f.run(&candidate, "qa", QA).await.is_err());
            assert_eq!(pending_files(&f)?, 1);
            hook.fail.store(false, Ordering::SeqCst);
        }
        f.seed("INSERT INTO specs SELECT 'cr044-Y',project_id,sha256,revision+1 FROM specs WHERE spec_id=(SELECT spec_id FROM runs WHERE run_id='R');
            INSERT INTO requirements SELECT requirement_id,'cr044-Y',title,required_release,release_class FROM requirements WHERE spec_id=(SELECT spec_id FROM runs WHERE run_id='R');
            INSERT INTO acceptance_criteria SELECT ac_id,requirement_id,'cr044-Y',body,check_id FROM acceptance_criteria WHERE spec_id=(SELECT spec_id FROM runs WHERE run_id='R');
            UPDATE runs SET spec_id='cr044-Y' WHERE run_id='R';")?;
        assert_eq!(
            std::fs::read_to_string(f.root().join("docs/spec/index.json"))?,
            spec
        );
        let ran_id = match entry {
            "check" => {
                f.run(&candidate, "qa", QA)
                    .await
                    .map_err(|e| format!("{e:?}"))?
                    .record_id
            }
            "attempt" => {
                hoh_app::verify::check::record_attempt_change(
                    &f.store,
                    &f.state(),
                    &hoh_app::verify::check::AttemptChange {
                        candidate_id: candidate.clone(),
                        attempt_id: "Q/attempt-1".into(),
                        check_id: "qa".into(),
                        tree_before: serde_json::json!({"workspace_sha256":"before"}),
                        tree_after: serde_json::json!({"workspace_sha256":"after"}),
                        reasons: vec!["fixture changed".into()],
                    },
                )
                .await
                .map_err(|e| format!("{e:?}"))?
                .record_id
            }
            _ => {
                assert_eq!(super_reconcile(&f, &candidate).await?, 1);
                assert_eq!(super_reconcile(&f, &candidate).await?, 0);
                f.query("SELECT evidence_id FROM evidence")?
                    .pop()
                    .ok_or("recovered evidence")?
            }
        };
        // The withdrawn frozen-X equality proposal loses every row: preserve this negative control.
        assert_eq!(f.query(&format!("SELECT count(*) FROM acceptance_results WHERE evidence_id='{ran_id}' AND spec_id='{x}'"))?,["0"]);
        let reader = f.store.reader()?;
        let page = reader
            .evidence_page("R", Some(&candidate), None, 500, None)
            .map_err(|e| format!("{e:?}"))?;
        let row = page
            .items
            .iter()
            .find(|r| r.evidence_id == ran_id)
            .ok_or("evidence page row")?;
        assert_eq!(
            row.results.len(),
            246,
            "{entry}: complete results, not frozen spec filtering"
        );
        for (i, result) in row.results.iter().enumerate() {
            assert_eq!(result.ac_id, format!("AC-{:03}-01", i + 1));
            assert_eq!(result.test_id, Some(format!("TEST-{:03}-01", i + 1)));
            assert_eq!(result.spec_id, "cr044-Y");
            assert_eq!(result.spec_revision, 2);
            assert!(
                !result.stale,
                "{entry}: same bytes are the run's adopted revision"
            );
        }
        assert_eq!(
            f.query(&format!(
                "SELECT count(*) FROM acceptance_results WHERE evidence_id='{ran_id}'"
            ))?,
            ["246"]
        );
        assert_eq!(super_reconcile(&f, &candidate).await?, 0);
        assert_eq!(
            f.query(&format!(
                "SELECT count(*) FROM acceptance_results WHERE evidence_id='{ran_id}'"
            ))?,
            ["246"],
            "retry must not republish"
        );
    }
    Ok(())
}

/// Product files (relative to `crates/`) with a count.
type Counts = Vec<(String, usize)>;

/// The product files of the four crates under `crates` that [`acceptance_producers`] reads. Test code is left out by
/// the guards' one classifier (CR-058).
fn acceptance_source_files(crates: &Path) -> R<Vec<PathBuf>> {
    let mut files = Vec::new();
    for name in ["hoh-app", "hoh-agents", "hoh-client", "hoh-core"] {
        files.extend(common::source_tree::product_files(
            &crates.join(name).join("src"),
        )?);
    }
    Ok(files)
}

/// The product files of the four crates under `crates` that call `.record_evidence(` (outside hoh-core) and that
/// insert into acceptance_results, each with its count, sorted.
fn acceptance_producers(crates: &Path) -> R<(Counts, Counts)> {
    let mut callers = Vec::new();
    let mut publishers = Vec::new();
    for path in acceptance_source_files(crates)? {
        let raw = std::fs::read_to_string(&path)?;
        let production = raw.split("#[cfg(test)]").next().ok_or("source")?;
        let compact: String = production.chars().filter(|c| !c.is_whitespace()).collect();
        let relative = path.strip_prefix(crates)?.to_string_lossy().into_owned();
        // hoh-core's own `.record_evidence(` calls are the definition, not a new caller (the guard's old loop).
        if !relative.starts_with("hoh-core/") {
            let count = compact.matches(".record_evidence(").count();
            if count > 0 {
                callers.push((relative.clone(), count));
            }
        }
        let count = compact.matches("INTOacceptance_results(").count();
        if count > 0 {
            publishers.push((relative, count));
        }
    }
    callers.sort();
    publishers.sort();
    Ok((callers, publishers))
}

/// GUARD-TESTMOD (docs/cr/CR-058-source-guards-test-modules.md): the guard judges a file by how its parent declares it.
/// The same file calling `record_evidence` and inserting into acceptance_results is a caller and a publisher as a
/// product module (`pub mod x;`) and neither as a test module (`#[cfg(test)] mod x;`), whose file is compiled only
/// into test builds.
#[test]
fn guard_testmod_acceptance_producer_guard_leaves_a_test_module_file_out() -> R {
    let text = "pub fn f(s: &S) {\n    s.record_evidence(1);\n    let _ = \"INSERT INTO acceptance_results(id) VALUES (1)\";\n}\n";
    for (declared, product) in [("pub mod", true), ("#[cfg(test)]\nmod", false)] {
        let dir = tempfile::tempdir()?;
        let crates = common::source_tree::declared_tree(
            dir.path(),
            "hoh-app/src/verify/x.rs",
            declared,
            text,
        )?;
        let (callers, publishers) = acceptance_producers(&crates)?;
        let x = |found: &Counts| found.contains(&("hoh-app/src/verify/x.rs".to_owned(), 1));
        assert_eq!(
            (x(&callers), x(&publishers)),
            (product, product),
            "declared `{declared}`: {callers:?} {publishers:?}"
        );
    }
    Ok(())
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-102): [`acceptance_source_files`] returns the classifier's error, naming the file,
/// when a module declaration carries a `path` attribute, and on the real tree its file set is the classifier's product
/// files over the four crates this walker reads.
#[test]
fn guard_testmod_acceptance_walker_returns_the_classifier_error_and_reads_its_product_files() -> R {
    let dir = tempfile::tempdir()?;
    let crates = common::source_tree::write_tree(
        dir.path(),
        &[
            (
                "hoh-app/src/lib.rs",
                "#[cfg(test)]\n#[path = \"w.rs\"]\nmod w;\n",
            ),
            ("hoh-app/src/w.rs", "pub fn f() {}\n"),
        ],
    )?;
    let err = acceptance_source_files(&crates).unwrap_err().to_string();
    assert!(
        err.contains("hoh-app/src/lib.rs:3:")
            && err.contains("path attribute")
            && err.contains("mod w"),
        "{err}"
    );
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("crates")?;
    // Each side reads the sources by itself; the two, and the classifier's four crates, at the same time.
    let (got, expect) = std::thread::scope(|scope| {
        // A thread's name is what a panic says of it.
        let named = |name: &str| std::thread::Builder::new().name(name.to_owned());
        let got = named("the acceptance walker")
            .spawn_scoped(scope, || {
                acceptance_source_files(crates).map_err(|e| format!("the acceptance walker: {e}"))
            })
            .expect("a thread");
        let expect = ["hoh-app", "hoh-agents", "hoh-client", "hoh-core"].map(|name| {
            named(name)
                .spawn_scoped(scope, move || {
                    common::source_tree::product_files(&crates.join(name).join("src"))
                        .map_err(|e| format!("{name}: {e}"))
                })
                .expect("a thread")
        });
        let panicked = |panic| std::panic::resume_unwind(panic);
        (
            got.join().unwrap_or_else(panicked),
            expect.map(|files| files.join().unwrap_or_else(panicked)),
        )
    });
    let mut got = got?;
    got.sort();
    let mut expect: Vec<PathBuf> = expect.into_iter().collect::<Result<Vec<_>, _>>()?.concat();
    expect.sort();
    assert_eq!(
        got, expect,
        "the acceptance walker reads a different set than the classifier"
    );
    Ok(())
}

#[test]
fn cr044_201_acceptance_producer_closure_requires_review_for_new_callers() -> R {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("crates")?;
    let (callers, publishers) = acceptance_producers(crates)?;
    assert_eq!(
        callers,
        [("hoh-app/src/verify/check.rs".into(), 3)],
        "CR044-201: audit a new production caller before relying on C=1"
    );
    // Besides that pair, the one other writer is slice 4's GC root fixture (object_lifecycle/fixtures.rs): compiled
    // only under debug_assertions (`#[cfg(debug_assertions)] mod fixtures`), reached only through
    // Store::debug_seed_object_roots, and absent from release builds; it is no production publisher.
    assert_eq!(
        publishers,
        [
            ("hoh-core/src/persistence/closing.rs".into(), 1),
            ("hoh-core/src/persistence/evidence.rs".into(), 1),
            (
                "hoh-core/src/persistence/object_lifecycle/fixtures.rs".into(),
                1
            )
        ],
        "CR044-201: immediate/deferred publishers are the reviewed mutually exclusive pair"
    );
    let check = include_str!("../src/verify/check.rs");
    assert_eq!(check.matches("rows_out.push(AcceptanceRow").count(), 1);
    assert!(check.contains("spec_id: acceptance.spec_id.clone()"));
    Ok(())
}
