//! The compat suite's definition (docs/adr/ADR-030.md decision 10, "套件集摘要"): the files whose tree digest is
//! [`super::DEFINITION_SHA256`], beside the embedded fixtures ([`super::fixtures::FILES`]), each embedded here by a
//! literal path and named by its path in the workspace. They are every other file under this crate's src/ (the request
//! builders, the suite, the probe's validator, the adapters' replays, this file), the crate's Cargo.toml, the protocol
//! family table (tests/fixtures/protocol/families.json), every known-frames.json under tests/fixtures/protocol and the
//! reviewed definitions the table names (docs/adr/ADR-043.md decision 2, CR049-208), and
//! `definition/cargo-lock.sha256`, the sha256 of the workspace's Cargo.lock, through which the dependencies count in.
//! tests/compat_definition.rs fails on a file under src/ without an entry here (or, for a fixture, in fixtures.rs), on
//! a missing or extra entry outside src/, on an entry that differs from its file, on a hash the family table records
//! that is not its file's and on a lock digest that is not the current lock's; refresh the digest, from the workspace
//! root, with
//! `sha256sum Cargo.lock | cut -d' ' -f1 > crates/hoh-agents/src/compat/definition/cargo-lock.sha256`.

/// The definition files but the embedded fixtures, by their path in the workspace.
pub(crate) const FILES: &[(&str, &[u8])] = &[
    (
        "crates/hoh-agents/Cargo.toml",
        include_bytes!("../../Cargo.toml") as &[u8],
    ),
    (
        "crates/hoh-agents/src/adapter.rs",
        include_bytes!("../adapter.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/adapter/tests.rs",
        include_bytes!("../adapter/tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/capabilities.rs",
        include_bytes!("../capabilities.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/claude.rs",
        include_bytes!("../claude.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/claude/tests.rs",
        include_bytes!("../claude/tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/clock.rs",
        include_bytes!("../clock.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/codex.rs",
        include_bytes!("../codex.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/codex/app_server.rs",
        include_bytes!("../codex/app_server.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/codex/app_server/requests.rs",
        include_bytes!("../codex/app_server/requests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/codex/exec.rs",
        include_bytes!("../codex/exec.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/codex/tests.rs",
        include_bytes!("../codex/tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat.rs",
        include_bytes!("../compat.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/admission.rs",
        include_bytes!("admission.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/admission/tests.rs",
        include_bytes!("admission/tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/definition.rs",
        include_bytes!("definition.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/definition/cargo-lock.sha256",
        include_bytes!("definition/cargo-lock.sha256") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/fixtures.rs",
        include_bytes!("fixtures.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/public.rs",
        include_bytes!("public.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/public/keys.rs",
        include_bytes!("public/keys.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/public/tests.rs",
        include_bytes!("public/tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/probe/closed.rs",
        include_bytes!("../probe/closed.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/suite.rs",
        include_bytes!("suite.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/suite/tests.rs",
        include_bytes!("suite/tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/compat/tests.rs",
        include_bytes!("tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/frame/reduce.rs",
        include_bytes!("../frame/reduce.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/frame/reduce/tests/reduce_c1.rs",
        include_bytes!("../frame/reduce/tests/reduce_c1.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/frame/tests/responsiveness.rs",
        include_bytes!("../frame/tests/responsiveness.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/frame/tests/toolstream_c1.rs",
        include_bytes!("../frame/tests/toolstream_c1.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/frame.rs",
        include_bytes!("../frame.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/identity.rs",
        include_bytes!("../identity.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/input_budget.rs",
        include_bytes!("../input_budget.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/known.rs",
        include_bytes!("../known.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/launch.rs",
        include_bytes!("../launch.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/lib.rs",
        include_bytes!("../lib.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/login.rs",
        include_bytes!("../login.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/observed.rs",
        include_bytes!("../observed.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/observed/tests.rs",
        include_bytes!("../observed/tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/public_stream.rs",
        include_bytes!("../public_stream.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/public_stream/hold.rs",
        include_bytes!("../public_stream/hold.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/public_stream/hold_tests.rs",
        include_bytes!("../public_stream/hold_tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/process/toolstream_c2b.rs",
        include_bytes!("../process/toolstream_c2b.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/public_stream/reread.rs",
        include_bytes!("../public_stream/reread.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/public_stream/tests.rs",
        include_bytes!("../public_stream/tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/pi.rs",
        include_bytes!("../pi.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/pi/tests.rs",
        include_bytes!("../pi/tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/probe.rs",
        include_bytes!("../probe.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/probe/capability_tests.rs",
        include_bytes!("../probe/capability_tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/probe/compat_tests.rs",
        include_bytes!("../probe/compat_tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/probe/sandbox_tests.rs",
        include_bytes!("../probe/sandbox_tests.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/probe/conform.rs",
        include_bytes!("../probe/conform.rs") as &[u8],
    ),
    (
        "crates/hoh-agents/src/process.rs",
        include_bytes!("../process.rs") as &[u8],
    ),
    (
        "tests/fixtures/protocol/claude/2.1.318/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/claude/2.1.318/known-frames.json")
            as &[u8],
    ),
    (
        "tests/fixtures/protocol/codex/0.166.0/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/codex/0.166.0/known-frames.json")
            as &[u8],
    ),
    (
        "tests/fixtures/protocol/pi/1.5.0/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/pi/1.5.0/known-frames.json") as &[u8],
    ),
    (
        "tests/fixtures/protocol/families.json",
        include_bytes!("../../../../tests/fixtures/protocol/families.json") as &[u8],
    ),
    (
        "tests/fixtures/protocol/families/claude-stream-json-v1/reviewed-keys.json",
        include_bytes!(
            "../../../../tests/fixtures/protocol/families/claude-stream-json-v1/reviewed-keys.json"
        ) as &[u8],
    ),
    (
        "tests/fixtures/protocol/families/codex-app-server-v1/reviewed-keys.json",
        include_bytes!(
            "../../../../tests/fixtures/protocol/families/codex-app-server-v1/reviewed-keys.json"
        ) as &[u8],
    ),
    (
        "tests/fixtures/protocol/families/codex-app-server-v1/schema-snapshot.json",
        include_bytes!(
            "../../../../tests/fixtures/protocol/families/codex-app-server-v1/schema-snapshot.json"
        ) as &[u8],
    ),
    (
        "tests/fixtures/protocol/families/codex-app-server-v2/reviewed-keys.json",
        include_bytes!(
            "../../../../tests/fixtures/protocol/families/codex-app-server-v2/reviewed-keys.json"
        ) as &[u8],
    ),
    (
        "tests/fixtures/protocol/families/codex-app-server-v2/schema-snapshot.json",
        include_bytes!(
            "../../../../tests/fixtures/protocol/families/codex-app-server-v2/schema-snapshot.json"
        ) as &[u8],
    ),
    (
        "tests/fixtures/protocol/families/codex-exec-v1/reviewed-keys.json",
        include_bytes!(
            "../../../../tests/fixtures/protocol/families/codex-exec-v1/reviewed-keys.json"
        ) as &[u8],
    ),
    (
        "tests/fixtures/protocol/families/pi-rpc-v1/reviewed-keys.json",
        include_bytes!("../../../../tests/fixtures/protocol/families/pi-rpc-v1/reviewed-keys.json")
            as &[u8],
    ),
    (
        "tests/fixtures/protocol/claude/2.1.333/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/claude/2.1.333/known-frames.json")
            as &[u8],
    ),
    (
        "tests/fixtures/protocol/codex/0.171.0/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/codex/0.171.0/known-frames.json")
            as &[u8],
    ),
    (
        "tests/fixtures/protocol/pi/1.6.0/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/pi/1.6.0/known-frames.json") as &[u8],
    ),
    (
        "tests/fixtures/protocol/pi/1.6.1/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/pi/1.6.1/known-frames.json") as &[u8],
    ),
    (
        "tests/fixtures/protocol/codex/0.174.0/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/codex/0.174.0/known-frames.json")
            as &[u8],
    ),
    (
        "tests/fixtures/protocol/pi/1.8.0/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/pi/1.8.0/known-frames.json") as &[u8],
    ),
    (
        "tests/fixtures/protocol/claude/2.1.346/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/claude/2.1.346/known-frames.json")
            as &[u8],
    ),
    (
        "tests/fixtures/protocol/codex/0.177.3/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/codex/0.177.3/known-frames.json")
            as &[u8],
    ),
    (
        "tests/fixtures/protocol/pi/1.10.0/known-frames.json",
        include_bytes!("../../../../tests/fixtures/protocol/pi/1.10.0/known-frames.json")
            as &[u8],
    ),
];
