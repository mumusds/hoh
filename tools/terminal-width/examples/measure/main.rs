//! Development tool, deliberately separate from the product's shell surface.
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

mod drawing;
mod isolation;
mod model;
mod table;
mod terminal;
mod transport;
use hoh_terminal_width::PATHS;
pub use model::{Record, Result};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

const SOURCES: &[(&str, &[u8])] = &[
    (
        "tools/terminal-width/src/lib.rs",
        include_bytes!("../../src/lib.rs"),
    ),
    (
        "tools/terminal-width/Cargo.toml",
        include_bytes!("../../Cargo.toml"),
    ),
    (
        "tools/terminal-width/examples/measure/main.rs",
        include_bytes!("main.rs"),
    ),
    (
        "tools/terminal-width/examples/measure/model.rs",
        include_bytes!("model.rs"),
    ),
    (
        "tools/terminal-width/examples/measure/table.rs",
        include_bytes!("table.rs"),
    ),
    (
        "tools/terminal-width/examples/measure/terminal.rs",
        include_bytes!("terminal.rs"),
    ),
    (
        "tools/terminal-width/examples/measure/transport.rs",
        include_bytes!("transport.rs"),
    ),
    (
        "tools/terminal-width/examples/measure/drawing.rs",
        include_bytes!("drawing.rs"),
    ),
    (
        "tools/terminal-width/examples/measure/isolation.rs",
        include_bytes!("isolation.rs"),
    ),
    (
        "crates/hoh-width/src/classify.rs",
        include_bytes!("../../../../crates/hoh-width/src/classify.rs"),
    ),
    (
        "crates/hoh-width/src/width_serde.rs",
        include_bytes!("../../../../crates/hoh-width/src/width_serde.rs"),
    ),
];

fn main() {
    if let Err(error) = run() {
        let _ = writeln!(std::io::stderr(), "terminal-width: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result {
    let args: Vec<_> = std::env::args().skip(1).collect();
    // The remote probe needs only its control socket; its SSH login directory is not a checkout.
    if args.first().map(String::as_str) == Some("probe") && args.len() == 2 {
        return transport::probe(Path::new(&args[1]));
    }
    let root = repository_root(&std::env::current_dir()?)?;
    let root = root.as_path();
    match args.first().map(String::as_str) {
        Some("measure") => measure(root, &args[1..]),
        Some("compare") if args.len() == 3 => compare_dirs(root, Path::new(&args[1]), Path::new(&args[2])),
        Some("identity") if args.len() == 1 => { println!("{}", serde_json::to_string_pretty(&identity(root)?)?); Ok(()) },
        _ => Err("usage: hoh-terminal-width measure --path direct|ssh|tmux|ssh-tmux --out FRESH_DIR [--items HEX[,HEX]...] [--offset N --count N] | compare EXPECTED ACTUAL | identity".into()),
    }
}

fn repository_root(start: &Path) -> Result<PathBuf> {
    start
        .ancestors()
        .find(|path| {
            path.join("Cargo.lock").is_file()
                && path.join("tools/terminal-width/gen_corpus.py").is_file()
        })
        .map(Path::to_path_buf)
        .ok_or_else(|| "run from the repository root or one of its subdirectories".into())
}

fn output_allowed(root: &Path, out: &Path) -> bool {
    !out.starts_with(root)
        || [".hoh-dev/self-tests", ".hoh-dev/evidence"]
            .iter()
            .any(|name| {
                let evidence = root.join(name);
                out != evidence && out.starts_with(evidence)
            })
}

fn output_directory(root: &Path, out: &Path) -> Result<PathBuf> {
    // A bare name has no parent component and is relative to the working directory (M4T07S4A-300); every
    // refusal names the argument and the reason instead of the operating system's wording alone.
    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent.canonicalize().map_err(|error| {
        format!(
            "--out {}: its parent directory cannot be resolved: {error}",
            out.display()
        )
    })?;
    let name = out
        .file_name()
        .ok_or_else(|| format!("--out {}: a new directory name is required", out.display()))?;
    let out = parent.join(name);
    if !output_allowed(&root.canonicalize()?, &out) {
        return Err("output must be outside the checkout or beneath .hoh-dev/self-tests or .hoh-dev/evidence".into());
    }
    Ok(out)
}

/// Facts about the measuring host. A measurement requires and records them. They stay apart from the
/// build identity so unit tests can supply them on hosts (CI) without the pinned tmux, locale or test sshd.
struct Host {
    platform: String,
    os_release: BTreeMap<String, String>,
    machine: String,
    tmux: String,
    ssh: String,
    sshd: String,
    sshd_package: Value,
    setsid: String,
    gzip: String,
    system_packages: String,
    executables_sha256: BTreeMap<String, String>,
}

fn identity(root: &Path) -> Result<Value> {
    identity_on(root, host(root)?)
}

fn host(root: &Path) -> Result<Host> {
    let release = fs::read_to_string("/etc/os-release")?;
    let os_release: BTreeMap<_, _> = release
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.trim_matches('"').to_owned()))
        .collect();
    let machine = isolation::string(Command::new("uname").arg("-m"))?;
    let platform = format!(
        "{}-{}-{machine}",
        os_release.get("ID").ok_or("os ID")?,
        os_release.get("VERSION_ID").ok_or("os version")?
    );
    let tmux = isolation::string(Command::new("tmux").arg("-V"))?;
    if tmux != "tmux 3.6" {
        return Err(format!("requires tmux 3.6, found {tmux}").into());
    }
    let locale = isolation::string(
        Command::new("locale")
            .arg("charmap")
            .env("LC_ALL", "C.UTF-8"),
    )?;
    if locale != "UTF-8" {
        return Err("C.UTF-8 locale unavailable".into());
    }
    let ssh = isolation::output(Command::new("ssh").arg("-V"))?;
    let infra = isolation::test_infra(root)?;
    let infra = &infra["test_sshd"];
    let mut executables_sha256 = BTreeMap::new();
    for name in ["tmux", "ssh", "ssh-keygen", "setsid", "sh", "gzip"] {
        let found = std::env::split_paths(&std::env::var_os("PATH").ok_or("PATH")?)
            .map(|dir| dir.join(name))
            .find(|file| file.is_file())
            .ok_or("executable not found")?;
        executables_sha256.insert(name.to_owned(), isolation::digest(&found)?);
    }
    for name in ["sshd", "sshd_session", "sshd_auth"] {
        if let Some(path) = infra[name]["path"].as_str() {
            executables_sha256.insert(name.to_owned(), isolation::digest(Path::new(path))?);
        }
    }
    let sshd = isolation::output(
        Command::new(infra["sshd"]["path"].as_str().ok_or("test sshd path")?).arg("-V"),
    )?;
    Ok(Host {
        platform,
        os_release,
        machine,
        tmux,
        ssh: String::from_utf8(ssh.stderr)?.trim().to_owned(),
        sshd: String::from_utf8(sshd.stderr)?.trim().to_owned(),
        sshd_package: infra["version"].clone(),
        setsid: isolation::string(Command::new("setsid").arg("--version"))?,
        gzip: isolation::string(Command::new("gzip").arg("--version"))?
            .lines()
            .next()
            .ok_or("gzip version")?
            .to_owned(),
        system_packages: isolation::string(Command::new("dpkg-query").args([
            "-W",
            "-f=${Package}=${Version}\n",
            "tmux",
            "openssh-client",
            "libc6",
            "libtinfo6",
            "util-linux",
            "gzip",
            "dash",
            "ncurses-bin",
        ]))?,
        executables_sha256,
    })
}

/// One measurement's identity: the host facts plus the build (locked vt100, embedded measurer sources,
/// toolchain, generator, corpus and fixed configuration), never the build path.
fn identity_on(root: &Path, host: Host) -> Result<Value> {
    let lock = fs::read_to_string(root.join("Cargo.lock"))?;
    let vt100 = lock
        .split("[[package]]")
        .find(|block| block.lines().any(|line| line == "name = \"vt100\""))
        .ok_or("vt100 missing from Cargo.lock")?;
    let locked: BTreeMap<_, _> = vt100
        .lines()
        .filter_map(|line| line.split_once(" = "))
        .filter(|(key, _)| ["name", "version", "checksum"].contains(key))
        .map(|(key, value)| (key, value.trim_matches('"')))
        .collect();
    if locked.get("version") != Some(&"0.18.1") {
        return Err("requires locked vt100 0.18.1".into());
    }
    let mut sources = BTreeMap::new();
    for (name, compiled) in SOURCES {
        let current = fs::read(root.join(name))?;
        if current != *compiled {
            return Err(format!(
                "measurer executable is stale: {name}; rebuild before measurement"
            )
            .into());
        }
        sources.insert((*name).to_owned(), isolation::digest(&root.join(name))?);
    }
    for entry in fs::read_dir(root.join("tools/terminal-width/examples/measure"))? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "rs")
            && !sources.contains_key(path.strip_prefix(root)?.to_string_lossy().as_ref())
        {
            return Err(format!(
                "measurer source is not embedded in the executable: {}",
                path.display()
            )
            .into());
        }
    }
    let manifest: Value = serde_json::from_slice(&fs::read(
        root.join("tests/fixtures/terminal-width/manifest.json"),
    )?)?;
    Ok(json!({
        "schema_version":"1.0", "platform":host.platform, "os_release":host.os_release, "machine":host.machine,
        "vt100_lock":locked, "versions":{
            "tmux":host.tmux, "ssh":host.ssh, "sshd":host.sshd,
            "sshd_package":host.sshd_package,
            "rustc":isolation::string(Command::new("rustc").arg("-vV"))?,
            "cargo":isolation::string(Command::new("cargo").arg("-V"))?,
            "setsid":host.setsid,
            "gzip":host.gzip,
            "system_packages":host.system_packages,
        },
        "executables_sha256":host.executables_sha256,
        "measurer":{"sources_sha256":sources},
        "generator_sha256":isolation::digest(&root.join("tools/terminal-width/gen_corpus.py"))?,
        "regenerator_sha256":isolation::digest(&root.join("tools/terminal-width/regenerate.py"))?,
        "corpus_sha256":isolation::digest(&root.join("tests/fixtures/terminal-width/corpus.json"))?,
        "unicode":manifest["unicode"],
        "configuration":{
            "rows":terminal::ROWS,"columns":terminal::COLS,"repetitions":2,"ruler":terminal::RULER,
            "locale":"C.UTF-8","outer_term":"xterm-256color","pane_term":"tmux-256color",
            "tmux_config":transport::TMUX_CONFIG,
            "scenarios":["cleared screen at (1,0)","left neighbour L; start (1,5)","left neighbour L; two copies at (1,5)","left neighbour L; last-column start (1,127)"],
            "paths":{
                "direct":"raw bytes -> in-process locked vt100; read screen/cursor",
                "ssh":"probe application PTY -> test sshd on 127.0.0.1/free port -> ssh client PTY -> vt100",
                "tmux":"probe pane -> private tmux 3.6 socket/config -> attached client PTY -> vt100",
                "ssh-tmux":"probe remote pane -> private tmux 3.6 -> SSH application PTY -> ssh client PTY -> vt100"
            },
            "ssh_config":"ListenAddress 127.0.0.1; free port; temporary ed25519 host/user keys, known_hosts, AuthorizedKeysFile and PidFile; PasswordAuthentication no; KbdInteractiveAuthentication no; UsePAM no; StrictModes no; PermitUserRC no; PermitUserEnvironment no; PrintMotd no; PrintLastLog no; UseDNS no; LogLevel ERROR; registered test SshdSessionPath/SshdAuthPath",
            "ssh_client":"-F /dev/null -tt; BatchMode=yes; ObscureKeystrokeTiming=no (machine probe, no keystrokes); IdentityAgent=none; IdentitiesOnly=yes; GlobalKnownHostsFile=/dev/null; StrictHostKeyChecking=yes; temporary UserKnownHostsFile and identity",
            "dsr":"Application sends CSI 6n. For SSH, vt100 Callbacks::unhandled_csi reads current screen.cursor_position() and returns CSI row+1;col+1 R. tmux answers pane DSR itself; capture-pane and display-message are independent pane observations. Remote probe calls no width function.",
            "outer_barrier":"two looks at the outer screen a stage, each at a DCS tmux passthrough marker as vt100 unhandled_csi observes it; never wait for cursor equality. live: CSI 998n, written by the probe after its DSR reply, before anything asks tmux to redraw; recorded where a cell or the cursor differs from outer (a cursor waiting for the wrap in column 128 with the pane's own is the place 127 the redraw gives it). outer: the screen at CSI 999n, after tmux refresh-client completed. A stage's bytes end at its 999; the next begins with tmux's return to the pane's cursor. The first item starts 6 s after the client attached, when tmux's own redraw is over, behind a 999 of its own. Before 998 only tmux's first drawing of the probe's text may stand, from 998 to 999 one whole redraw (drawing.rs); anything else fails the measurement, as does another size of the terminal or the pane at the end",
            "raw_reference":"raw/<path>.jsonl.gz, keyed by uppercase code points joined by '-'; both repetitions with exact outer bytes; cells use reversible code point references, never width estimates"
        }
    }))
}

fn measure(root: &Path, args: &[String]) -> Result {
    let mut path = None;
    let mut out = None;
    let mut selected = None;
    let mut offset = 0usize;
    let mut count = None;
    for pair in args.chunks(2) {
        if pair.len() != 2 {
            return Err("measurement options need values".into());
        }
        match pair[0].as_str() {
            "--path" => path = Some(pair[1].as_str()),
            "--out" => out = Some(PathBuf::from(&pair[1])),
            "--items" => {
                selected = Some(
                    pair[1]
                        .split(',')
                        .map(|item| {
                            item.split('-')
                                .map(|cp| u32::from_str_radix(cp, 16).map_err(Into::into))
                                .collect::<Result<Vec<_>>>()
                        })
                        .collect::<Result<Vec<_>>>()?,
                )
            }
            "--offset" => offset = pair[1].parse()?,
            "--count" => count = Some(pair[1].parse::<usize>()?),
            other => return Err(format!("unknown option {other}").into()),
        }
    }
    let path = path.ok_or("--path required")?;
    if !PATHS.contains(&path) {
        return Err("invalid path".into());
    }
    let out = output_directory(root, &out.ok_or("--out required")?)?;
    fs::create_dir(&out)?;
    fs::create_dir(out.join("raw"))?;
    fs::write(
        out.join("measurer.owner.json"),
        serde_json::to_vec(
            &json!({"pid":std::process::id(),"start":isolation::start(std::process::id())?}),
        )?,
    )?;
    let identity = identity(root)?;
    let corpus: Value = serde_json::from_slice(&fs::read(
        root.join("tests/fixtures/terminal-width/corpus.json"),
    )?)?;
    let all = table::corpus(&corpus)?;
    let items = selected.unwrap_or_else(|| {
        all.into_iter()
            .skip(offset)
            .take(count.unwrap_or(usize::MAX))
            .collect()
    });
    if items.is_empty() {
        return Err("empty measurement selection".into());
    }
    fs::write(
        out.join("identity.json"),
        serde_json::to_vec_pretty(&identity)?,
    )?;
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    let start = Instant::now();
    let mut transport = if path == "direct" {
        None
    } else {
        let exe = std::env::current_exe()?;
        Some(transport::Transport::new(
            path,
            &exe,
            root,
            &out,
            stop.clone(),
        )?)
    };
    let mut raw = isolation::RawReport::new(&out, path)?;
    let mut builder = table::Builder::new(identity["platform"].as_str().ok_or("platform")?, path);
    let mut safe = 0usize;
    for (index, item) in items.iter().enumerate() {
        isolation::interrupted(&stop)?;
        let mut repetitions = Vec::new();
        for _ in 0..2 {
            repetitions.push(match &mut transport {
                Some(value) => value.measure(item)?,
                None => terminal::direct(item)?,
            });
        }
        let first = Record {
            item: item.clone(),
            observation: serde_json::to_value(&repetitions[0].0)?,
        };
        let second = Record {
            item: item.clone(),
            observation: serde_json::to_value(&repetitions[1].0)?,
        };
        raw.record(&json!({"key":table::key(item),"item":item,"repetitions":repetitions}))?;
        let record = model::repeated(first, second)?;
        safe += usize::from(record.observation["cells"].is_number());
        builder.push(record)?;
        if index % 1000 == 0 {
            println!(
                "{path}: {}/{} items, {:.3}s",
                index + 1,
                items.len(),
                start.elapsed().as_secs_f64()
            );
        }
    }
    if let Some(transport) = &mut transport {
        transport.finish()?;
    }
    drop(transport);
    raw.finish()?;
    let table = builder.finish()?;
    let bytes = table::encode(&table)?;
    hoh_client::width::PathTable::from_measurements_json(&bytes)
        .map_err(|error| format!("client rejects measured table: {error:?}"))?;
    fs::write(out.join(format!("{path}.json")), bytes)?;
    let summary = json!({"path":path,"items":items.len(),"elapsed_seconds":start.elapsed().as_secs_f64(),
        "measurer_executable_sha256":isolation::digest(&std::env::current_exe()?)?,
        "raw_sha256":isolation::digest(&out.join(format!("raw/{path}.jsonl.gz")))?,
        "safe":safe});
    fs::write(out.join("run.json"), serde_json::to_vec_pretty(&summary)?)?;
    println!("{}", serde_json::to_string(&summary)?);
    Ok(())
}

fn compare_dirs(root: &Path, expected: &Path, actual: &Path) -> Result {
    let a: Value = serde_json::from_slice(&fs::read(expected.join("identity.json"))?)?;
    let b: Value = serde_json::from_slice(&fs::read(actual.join("identity.json"))?)?;
    if let Some(diff) = model::difference(&a, &b, "identity") {
        return Err(diff.into());
    }
    let corpus: Value = serde_json::from_slice(&fs::read(
        root.join("tests/fixtures/terminal-width/corpus.json"),
    )?)?;
    let items = table::corpus(&corpus)?;
    for dir in [expected, actual] {
        let paths: Vec<_> = PATHS
            .into_iter()
            .filter(|path| dir.join(format!("{path}.json")).is_file())
            .collect();
        model::check_paths(paths.into_iter())?;
    }
    for path in PATHS {
        let load = |dir: &Path| -> Result<table::Table> {
            let bytes = fs::read(dir.join(format!("{path}.json")))?;
            hoh_client::width::PathTable::from_measurements_json(&bytes)
                .map_err(|error| format!("{path}: client rejects table: {error:?}"))?;
            let table: table::Table = serde_json::from_slice(&bytes)?;
            if table.path != path || Some(table.platform.as_str()) != a["platform"].as_str() {
                return Err("table path/platform differs from identity".into());
            }
            Ok(table)
        };
        let left = load(expected)?;
        let right = load(actual)?;
        if left.raw_file != right.raw_file || left.raw_key != right.raw_key {
            return Err(format!("{path}: raw record reference differs").into());
        }
        let left_index = table::index(&left)?;
        let right_index = table::index(&right)?;
        for index in [&left_index, &right_index] {
            if !index.keys().eq(items.iter()) {
                return Err(
                    format!("{path}: expanded items differ from the complete corpus").into(),
                );
            }
        }
        model::compare_items(&left_index, &right_index, path)?;
    }
    println!("version/config/corpus and every expanded observation match");
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Host facts no real host reports, so the identity below cannot have probed this machine.
    fn unit_test_host() -> Host {
        Host {
            platform: "unit-test-host".to_owned(),
            os_release: BTreeMap::from([("ID".to_owned(), "unit-test".to_owned())]),
            machine: "unit-test-machine".to_owned(),
            tmux: "tmux (unit test)".to_owned(),
            ssh: "ssh (unit test)".to_owned(),
            sshd: "sshd (unit test)".to_owned(),
            sshd_package: json!("sshd package (unit test)"),
            setsid: "setsid (unit test)".to_owned(),
            gzip: "gzip (unit test)".to_owned(),
            system_packages: "packages (unit test)".to_owned(),
            executables_sha256: BTreeMap::from([("tmux".to_owned(), "0".repeat(64))]),
        }
    }

    #[test]
    fn identity_binds_sources_and_toolchain_instead_of_the_build_path() {
        let cwd = std::env::current_dir().unwrap();
        let root = cwd
            .ancestors()
            .find(|p| p.join("Cargo.lock").is_file())
            .unwrap();
        // The measuring host's pinned tmux, locale and test sshd are gates of a measurement, not of this
        // property, so CI hosts without them run it too (PR #161: CI has tmux 3.4).
        let actual = identity_on(root, unit_test_host()).unwrap();
        assert_eq!(actual["platform"], "unit-test-host");
        assert_eq!(actual["os_release"], json!({"ID": "unit-test"}));
        assert_eq!(actual["machine"], "unit-test-machine");
        assert_eq!(
            actual["versions"]
                .as_object()
                .unwrap()
                .iter()
                .filter(|(_, value)| value.as_str().is_some_and(|v| v.ends_with("(unit test)")))
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            [
                "gzip",
                "setsid",
                "ssh",
                "sshd",
                "sshd_package",
                "system_packages",
                "tmux"
            ]
        );
        assert_eq!(
            actual["executables_sha256"],
            json!({"tmux": "0".repeat(64)})
        );
        assert!(
            actual["measurer"].get("executable_sha256").is_none(),
            "build-path-dependent executable digest must belong only to run.json"
        );
        assert_eq!(
            actual["measurer"]["sources_sha256"]
                .as_object()
                .unwrap()
                .len(),
            SOURCES.len()
        );
        assert!(actual["versions"]["rustc"].is_string());
        assert!(actual["versions"]["cargo"].is_string());
        assert_eq!(actual["vt100_lock"]["version"], "0.18.1");
    }

    #[test]
    fn repository_root_is_found_at_runtime_from_nested_directories() {
        let root = repository_root(&std::env::current_dir().unwrap()).unwrap();
        assert_eq!(
            repository_root(&root.join("tools/terminal-width")).unwrap(),
            root
        );
        assert!(repository_root(Path::new("/")).is_err());
    }

    // M4T07S4A-300: a bare `--out name` resolves against the working directory; `.`/`..` and a missing parent
    // are refused with the argument and the reason, never a bare operating-system error.
    #[test]
    fn output_directory_names_the_argument_in_every_refusal() {
        let root = std::env::current_dir().unwrap();
        let out = output_directory(&root, Path::new("s4a-fresh-output")).unwrap_err();
        assert_eq!(
            out.to_string(),
            "output must be outside the checkout or beneath .hoh-dev/self-tests or .hoh-dev/evidence",
            "a bare name is resolved before the confinement check"
        );
        assert!(!root.join("s4a-fresh-output").exists());
        for name in [".", ".."] {
            let error = output_directory(&root, Path::new(name))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!("--out {name}")) && error.contains("directory name"),
                "{error}"
            );
        }
        let error = output_directory(&root, Path::new("s4a-missing-parent/run"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("--out s4a-missing-parent/run") && error.contains("parent directory"),
            "{error}"
        );
    }

    #[test]
    fn output_is_confined_to_evidence_or_outside_the_checkout() {
        let root = Path::new("/checkout");
        for name in [
            "",
            "tools/new",
            "crates/new",
            ".hoh-dev/new",
            ".hoh-dev/self-tests",
            ".hoh-dev/evidence",
        ] {
            assert!(!output_allowed(root, &root.join(name)), "{name}");
        }
        for name in [".hoh-dev/self-tests/new", ".hoh-dev/evidence/new"] {
            assert!(output_allowed(root, &root.join(name)), "{name}");
        }
        assert!(output_allowed(root, Path::new("/external/new")));
    }
}
