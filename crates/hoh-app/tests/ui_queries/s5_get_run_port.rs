//! ADR-044 G5: accidental changes to the handler capability and its trusted module.
//! These text tripwires do not claim to detect deliberate TCB/module-tree obfuscation (R6).
use super::*;
use sha2::{Digest, Sha256};

const SIGNATURE: &str = "async fn get_run(\n    State(port): State<GetRunPort>,\n    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,\n) -> Response {";
const PORT_SHA256: &str = "bf973a94a5bf2003b70134d76b271491019bc787e74c14760de3bce41a89604d";

fn signature_problem(http: &str) -> Vec<String> {
    let actual = http
        .split_once("\nasync fn get_run(")
        .and_then(|(_, rest)| rest.split_once(" {"))
        .map(|(rest, _)| format!("async fn get_run({rest} {{"));
    if actual.as_deref() == Some(SIGNATURE) {
        Vec::new()
    } else {
        vec!["G5: get_run signature differs from the port-and-path extractor list".into()]
    }
}

fn declaration_problem(host: &str) -> Vec<String> {
    let n = host
        .lines()
        .filter(|line| *line == "mod get_run_port;")
        .count();
    if n == 1 {
        Vec::new()
    } else {
        vec![format!(
            "G5: expected one plain mod get_run_port; line, found {n}"
        )]
    }
}

fn words(source: &str) -> Vec<&str> {
    source
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .collect()
}

/// Deliberately small shape checks over the pinned file; the digest covers every byte.
fn port_shape_problems(port: &str) -> Vec<String> {
    let mut wrong = super::s3_one_h::other_store_access(port);
    let tokens = words(port);
    if tokens.contains(&"mod") {
        wrong.push("G5: the port file declares a module".into());
    }
    let compact: String = port.chars().filter(|c| !c.is_whitespace()).collect();
    let before_port = compact
        .split_once("structGetRunPort{")
        .map_or("", |(before, _)| before);
    let attributes = before_port.rsplit([';', '}']).next().unwrap_or_default();
    let derives_copying = attributes.split("#[derive(").skip(1).any(|derive| {
        let names = words(derive.split_once(")]").map_or("", |(names, _)| names));
        names.contains(&"Clone") || names.contains(&"Copy")
    });
    let implements_copying = tokens.windows(3).any(|part| {
        matches!(part[0], "Clone" | "Copy") && part[1] == "for" && part[2] == "GetRunPort"
    });
    // Whole-file words also cover conditional derives and intervening comments.
    let contains_copying = tokens.contains(&"Clone") || tokens.contains(&"Copy");
    if derives_copying || implements_copying || contains_copying {
        wrong.push("G5: the port file permits Clone or Copy".into());
    }
    let fields = port
        .split_once("struct GetRunPort {")
        .and_then(|(_, rest)| rest.split_once('}'))
        .map(|(fields, _)| fields);
    if fields.is_none_or(|fields| words(fields).contains(&"pub")) {
        wrong.push("G5: GetRunPort must have private fields".into());
    }
    let mut functions: Vec<_> = tokens
        .windows(2)
        .filter(|pair| pair[0] == "fn")
        .map(|pair| pair[1])
        .collect();
    functions.sort_unstable();
    if functions != ["from_ref", "projection"] {
        wrong.push(format!(
            "G5: function names are {functions:?}, expected from_ref and projection"
        ));
    }
    if port
        .matches("async fn projection(self, run_id: String) -> GetRunRead {")
        .count()
        != 1
    {
        wrong.push("G5: projection must consume self by value".into());
    }
    if port.matches("read(").count() != 1
        || port
            .matches("read(&self.shared, move |r| r.run_projection(&wanted))")
            .count()
            != 1
    {
        wrong.push("G5: the port must perform exactly one traced projection read".into());
    }
    wrong
}

fn port_problems(port: &str) -> Vec<String> {
    let mut wrong = port_shape_problems(port);
    let digest: String = Sha256::digest(port.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if digest != PORT_SHA256 {
        wrong.push("G5: get_run_port.rs SHA-256 differs".into());
    }
    wrong
}

#[test]
fn s5_g5_handler_extractors_are_the_port_and_path() -> R {
    let http =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host/http.rs"))?;
    assert_eq!(signature_problem(&http), Vec::<String>::new());
    Ok(())
}

#[test]
fn s5_g5_port_is_pinned_by_digest_and_shape() -> R {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host/get_run_port.rs");
    assert!(file.is_file(), "G5: get_run_port.rs is missing");
    assert_eq!(
        port_problems(&std::fs::read_to_string(file)?),
        Vec::<String>::new()
    );
    Ok(())
}

#[test]
fn s5_g5_host_declares_the_port_once() -> R {
    let host =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host/mod.rs"))?;
    assert_eq!(declaration_problem(&host), Vec::<String>::new());
    Ok(())
}

/// A source fixture of D5's shape makes each shape refusal independently observable before the
/// product port exists. The separate product tests above must still fail on that pre-port tree.
const SHAPE: &str = "pub(super) struct GetRunPort { shared: Arc<Shared> }\n\
impl FromRef<Arc<Shared>> for GetRunPort { fn from_ref(shared: &Arc<Shared>) -> Self { Self { shared: Arc::clone(shared) } } }\n\
impl GetRunPort { pub(super) async fn projection(self, run_id: String) -> GetRunRead {\n\
    read(&self.shared, move |r| r.run_projection(&wanted)).await\n\
} }\n";

#[test]
fn s5_g5_each_negative_reports_its_own_reason() {
    assert!(port_shape_problems(SHAPE).is_empty());
    assert!(signature_problem(&format!("\n{SIGNATURE}")).is_empty());
    assert!(declaration_problem("mod get_run_port;\n").is_empty());
    let signature = format!("\n{SIGNATURE}").replace(
        "    State(port)",
        "    State(shared): State<Arc<Shared>>,\n    State(port)",
    );
    assert_eq!(
        signature_problem(&signature),
        ["G5: get_run signature differs from the port-and-path extractor list"]
    );
    println!("G5 NEGATIVE extra-shared-extractor: REFUSED (signature)");
    for (label, port, expected) in [
        (
            "derive-clone",
            format!("#[derive(Clone)]\n{SHAPE}"),
            "G5: the port file permits Clone or Copy",
        ),
        (
            "impl-clone",
            format!("{SHAPE}\nimpl Clone for GetRunPort {{}}"),
            "G5: the port file permits Clone or Copy",
        ),
        (
            "derive-copy",
            format!("#[derive(Copy)]\n{SHAPE}"),
            "G5: the port file permits Clone or Copy",
        ),
        (
            "extra-method",
            format!("{SHAPE}\nimpl GetRunPort {{ fn extra(&self) {{}} }}"),
            "G5: function names are [\"extra\", \"from_ref\", \"projection\"], expected from_ref and projection",
        ),
        (
            "borrowed-self",
            SHAPE.replace("projection(self,", "projection(&self,"),
            "G5: projection must consume self by value",
        ),
        (
            "public-field",
            SHAPE.replace("{ shared:", "{ pub shared:"),
            "G5: GetRunPort must have private fields",
        ),
        (
            "child-module",
            format!("{SHAPE}\nmod extra;"),
            "G5: the port file declares a module",
        ),
    ] {
        let problems = port_shape_problems(&port);
        assert_eq!(problems, [expected], "{label}");
        println!("G5 NEGATIVE {label}: REFUSED {problems:?}");
    }
    for (label, host, count) in [
        ("rename-module", "mod renamed_port;\n", 0),
        ("delete-module", "", 0),
        (
            "duplicate-module",
            "mod get_run_port;\nmod get_run_port;\n",
            2,
        ),
    ] {
        let problems = declaration_problem(host);
        assert_eq!(
            problems,
            [format!(
                "G5: expected one plain mod get_run_port; line, found {count}"
            )],
            "{label}"
        );
        println!("G5 NEGATIVE {label}: REFUSED {problems:?}");
    }
}

// TS5-R-200: punctuation in a comment must not hide a copying derive from G5.
#[test]
fn s5_g5_derive_clone_before_semicolon_comment_is_refused() {
    let port = format!("#[derive(Clone)]\n// comment with ; punctuation\n{SHAPE}");
    let problems = port_shape_problems(&port);
    assert_eq!(problems, ["G5: the port file permits Clone or Copy"]);
    println!("G5 NEGATIVE derive-clone-before-semicolon-comment: REFUSED {problems:?}");
}

#[test]
fn s5_g5_derive_clone_before_brace_comment_is_refused() {
    let port = format!("#[derive(Clone)]\n// comment with }} punctuation\n{SHAPE}");
    let problems = port_shape_problems(&port);
    assert_eq!(problems, ["G5: the port file permits Clone or Copy"]);
    println!("G5 NEGATIVE derive-clone-before-brace-comment: REFUSED {problems:?}");
}

// TS5-R-200: a conditional derive carries the same copying capability.
#[test]
fn s5_g5_cfg_attr_derive_clone_is_refused() {
    let port = format!("#[cfg_attr(debug_assertions, derive(Clone))]\n{SHAPE}");
    let problems = port_shape_problems(&port);
    assert_eq!(problems, ["G5: the port file permits Clone or Copy"]);
    println!("G5 NEGATIVE cfg-attr-derive-clone: REFUSED {problems:?}");
}

// TS5-R-201: an untraced reader in from_ref must have its own shape refusal.
#[test]
fn s5_g5_from_ref_store_reader_without_read_call_is_refused() {
    let port = SHAPE.replace(
        "fn from_ref(shared: &Arc<Shared>) -> Self {",
        "fn from_ref(shared: &Arc<Shared>) -> Self { let _reader = shared.store.reader();",
    );
    assert_eq!(port.matches("read(").count(), 1);
    let problems = port_shape_problems(&port);
    assert_eq!(
        problems,
        ["another store path: .store", "another store path: reader()"]
    );
    println!("G5 NEGATIVE from-ref-store-reader-without-read-call: REFUSED {problems:?}");
}

#[test]
fn s5_g5_product_negatives_are_refused_by_the_pinned_checks() -> R {
    let host_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host");
    let port_file = host_dir.join("get_run_port.rs");
    assert!(
        port_file.is_file(),
        "G5: product port negatives need get_run_port.rs"
    );
    let port = std::fs::read_to_string(port_file)?;
    let http = std::fs::read_to_string(host_dir.join("http.rs"))?;
    let host = std::fs::read_to_string(host_dir.join("mod.rs"))?;
    assert!(port_problems(&port).is_empty());
    assert!(signature_problem(&http).is_empty());
    assert!(declaration_problem(&host).is_empty());
    let signature = http.replacen(
        SIGNATURE,
        &SIGNATURE.replace(
            "    State(port)",
            "    State(shared): State<Arc<Shared>>,\n    State(port)",
        ),
        1,
    );
    assert_eq!(
        signature_problem(&signature),
        ["G5: get_run signature differs from the port-and-path extractor list"]
    );
    println!("G5 PRODUCT NEGATIVE extra-shared-extractor: REFUSED (signature)");
    for (label, source, reason) in [
        (
            "clone",
            port.replacen(
                "pub(super) struct GetRunPort",
                "#[derive(Clone)]\npub(super) struct GetRunPort",
                1,
            ),
            "G5: the port file permits Clone or Copy",
        ),
        (
            "method",
            format!("{port}\nimpl GetRunPort {{ fn extra(&self) {{}} }}"),
            "G5: function names are [\"extra\", \"from_ref\", \"projection\"], expected from_ref and projection",
        ),
        (
            "borrowed-self",
            port.replacen("projection(self,", "projection(&self,", 1),
            "G5: projection must consume self by value",
        ),
    ] {
        let problems = port_problems(&source);
        assert_eq!(
            problems,
            [reason, "G5: get_run_port.rs SHA-256 differs"],
            "{label}"
        );
        println!("G5 PRODUCT NEGATIVE {label}: REFUSED {problems:?}");
    }
    for (label, replacement) in [
        ("rename-module", "mod renamed_port;"),
        ("delete-module", ""),
    ] {
        let mutated = host.replacen("mod get_run_port;", replacement, 1);
        let problems = declaration_problem(&mutated);
        assert_eq!(
            problems,
            ["G5: expected one plain mod get_run_port; line, found 0"],
            "{label}"
        );
        println!("G5 PRODUCT NEGATIVE {label}: REFUSED {problems:?}");
    }
    Ok(())
}
