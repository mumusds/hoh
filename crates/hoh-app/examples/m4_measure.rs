//! The M4 release measurement's candidate-side tool (docs/adr/ADR-042.md decisions 1 and 2), built by `release_build`
//! with the candidate (`cargo build --release --locked --offline -p hoh-app --bin hoh --example m4_measure`). It is
//! never a client of the product's private modules: what it reads of a host goes through the public HTTP API.
//!
//! - `m4_measure spec-index`: in the scripted CTO's turn (the working directory is the project), the product's own
//!   index generator over exactly `docs/spec/m4.md` and `docs/spec/spec.md`, written to `docs/spec/index.json`
//!   (`hoh_core::specindex`, as the debug setup proof's test binary does).
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

use std::path::Path;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn spec_index(project: &Path) -> R {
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
    let paths: Vec<&str> = sources.iter().map(|source| source.path.as_str()).collect();
    if paths != ["docs/spec/m4.md", "docs/spec/spec.md"] {
        return Err(format!("docs/spec holds {paths:?}, not exactly m4.md and spec.md").into());
    }
    let index = hoh_core::specindex::generate_index(&sources)?;
    std::fs::write(project.join(hoh_core::specindex::PATH), index.bytes())?;
    Ok(())
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.first().map(String::as_str) {
        Some("spec-index") if args.len() == 1 => std::env::current_dir()
            .map_err(Into::into)
            .and_then(|project| spec_index(&project)),
        _ => Err("usage: m4_measure spec-index".into()),
    };
    match done {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("m4_measure: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
