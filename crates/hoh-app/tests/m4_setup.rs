//! DC-ADR042a: debug product setup, fixture agents, no database seeding and no acceptance TEST id.
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;
use std::process::Command;

type R = Result<(), Box<dyn std::error::Error>>;

#[test]
fn m4_setup_reaches_developer_running() -> R {
    // The scripted CTO invokes this same debug executable solely as a frontend to the product index generator.
    // No host, database, Runtime method or state transition is available through this helper.
    if let Some(project) = std::env::var_os("HOH_M4_SETUP_SPEC_INDEX") {
        let project = Path::new(&project);
        let mut sources = Vec::new();
        for entry in std::fs::read_dir(project.join("docs/spec"))? {
            let path = entry?.path();
            if path.extension().is_some_and(|extension| extension == "md") {
                sources.push(hoh_core::specindex::Source {
                    path: path.strip_prefix(project)?.to_string_lossy().into_owned(),
                    bytes: std::fs::read(path)?,
                });
            }
        }
        sources.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(
            sources
                .iter()
                .map(|source| source.path.as_str())
                .collect::<Vec<_>>(),
            ["docs/spec/m4.md", "docs/spec/spec.md"]
        );
        let index = hoh_core::specindex::generate_index(&sources)?;
        std::fs::write(project.join(hoh_core::specindex::PATH), index.bytes())?;
        return Ok(());
    }
    let driver = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/m4_setup/driver.py");
    // libtest's stdout is the integration check's parsed log: `test_results.py --check-stdout` refuses any line a child
    // writes there (C5F-1). The driver and everything it starts inherit a file instead, which must stay empty.
    let mut stdout = tempfile::tempfile()?;
    let status = Command::new("python3")
        .arg(driver)
        .arg(env!("CARGO_BIN_EXE_hoh"))
        .arg(std::env::current_exe()?)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdout(stdout.try_clone()?)
        .status()?;
    let mut leaked = String::new();
    stdout.seek(SeekFrom::Start(0))?;
    stdout.read_to_string(&mut leaked)?;
    assert!(status.success(), "setup driver: {status}");
    assert!(
        leaked.is_empty(),
        "the setup driver wrote to its stdout, which is libtest's: {leaked}"
    );
    Ok(())
}
