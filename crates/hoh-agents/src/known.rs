//! The known frames of each transport's protocol family (docs/13 "已知帧登记", M1-T07; docs/adr/ADR-043.md decision 3,
//! CR-049): the registries in `tests/fixtures/protocol/<agent>/<reference-version>/known-frames.json` that the reviewed
//! family table (`tests/fixtures/protocol/families.json`) names, gathered from the recordings and the CLI's own
//! documentation, schema or executable, and built into the adapters. A family classifies by the union of its
//! registries; a transport by its one selected family, or by the keys all its families share when none or several are
//! selected (CR049-204). Classification needs no manifest and no public verdict. A frame whose key is not in its
//! registry is kept as one `adapter.unknown_event` with the frame as received and the sha256 of its bytes (AC-027-02).
//! A known frame the adapter does not act on is ignored without an event.

use crate::compat::Transport;
use crate::compat::public::{self, Family, Table};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// The keys of one registry.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Registry {
    keys: BTreeSet<String>,
}

impl Registry {
    /// The `key` of every entry of the lists at `paths` in a registry file.
    fn parse(text: &str, paths: &[Vec<String>]) -> Registry {
        let doc: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        let mut keys = BTreeSet::new();
        for path in paths {
            let mut list = &doc;
            for step in path {
                list = &list[step.as_str()];
            }
            keys.extend(
                list.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| entry["key"].as_str().map(str::to_owned)),
            );
        }
        Registry { keys }
    }

    pub fn contains(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.keys.iter()
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// The registry of `family`: the union of the sections of every known-frames file it names, read from the files this
/// build embeds with the suite's definition (a file it does not embed counts nothing).
pub fn family_registry(family: &Family) -> Registry {
    let mut keys = BTreeSet::new();
    for registry in &family.known_frames {
        let text = crate::compat::embedded(&registry.path)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or_default();
        keys.extend(Registry::parse(text, &registry.sections).keys);
    }
    Registry { keys }
}

/// The table `transport` classifies by, given the families its selection hit (CR049-204): exactly one, that family's
/// registry; none or several, only the keys every family of the transport knows (the rest stay unknown).
pub fn classifier(table: &Table, transport: Transport, hits: &[String]) -> Registry {
    if let [id] = hits
        && let Some(family) = table.family(id).filter(|f| f.transport == transport)
    {
        return family_registry(family);
    }
    let mut shared: Option<BTreeSet<String>> = None;
    for family in table.of(transport) {
        let keys = family_registry(family).keys;
        shared = Some(match shared {
            None => keys,
            Some(so_far) => so_far.intersection(&keys).cloned().collect(),
        });
    }
    Registry {
        keys: shared.unwrap_or_default(),
    }
}

/// The table a transport's adapter classifies by before any selection is known: its one active family's (schema-less
/// transports), or the keys its families share (the App Server). Empty when this build's family table is unreadable,
/// which its unit tests rule out.
fn built_in(transport: Transport) -> Registry {
    match public::table() {
        Ok(table) => classifier(table, transport, &public::select(table, transport, None)),
        Err(_) => Registry::default(),
    }
}

static CLAUDE: LazyLock<Registry> = LazyLock::new(|| built_in(Transport::StreamJson));
static PI: LazyLock<Registry> = LazyLock::new(|| built_in(Transport::Rpc));
static CODEX_APP_SERVER: LazyLock<Registry> = LazyLock::new(|| built_in(Transport::AppServer));
static CODEX_EXEC: LazyLock<Registry> = LazyLock::new(|| built_in(Transport::Exec));

/// claude stream-json records (`claude-stream-json-v1`: 2.1.318 and 2.1.333).
pub fn claude() -> &'static Registry {
    &CLAUDE
}

/// pi `--mode rpc` stdout records (`pi-rpc-v1`'s registries: 1.5.0, 1.6.0, 1.6.1, 1.8.0).
pub fn pi() -> &'static Registry {
    &PI
}

/// codex app-server server notification and server request methods before any selection: the keys its families share
/// (`codex-app-server-v1`'s 0.166.0 registry, which `codex-app-server-v2`'s 0.174.0 registry contains).
pub fn codex_app_server() -> &'static Registry {
    &CODEX_APP_SERVER
}

/// codex `exec --json` event types (`codex-exec-v1`'s registries: 0.166.0, 0.171.0, 0.174.0). They classify only: exec's
/// public channel admits neither 0.171.0 nor 0.174.0, whose display decision exec drops (M4-T11 S2-b3 fix 1).
pub fn codex_exec() -> &'static Registry {
    &CODEX_EXEC
}

/// The built-in table of `transport` (the adapter's).
pub fn of(transport: Transport) -> &'static Registry {
    match transport {
        Transport::StreamJson => claude(),
        Transport::Rpc => pi(),
        Transport::AppServer => codex_app_server(),
        Transport::Exec => codex_exec(),
    }
}

/// The registry key of a claude record: its type, with the subtype for system and result records.
pub fn claude_key(frame: &Value) -> Option<String> {
    let kind = frame["type"].as_str()?;
    match (kind, frame["subtype"].as_str()) {
        ("system" | "result", Some(subtype)) => Some(format!("{kind}/{subtype}")),
        _ => Some(kind.to_owned()),
    }
}

/// The registry key of a pi record: its type.
pub fn pi_key(frame: &Value) -> Option<String> {
    frame["type"].as_str().map(str::to_owned)
}

/// sha256 (lowercase hex) of a frame's bytes.
pub fn frame_sha256(line: &[u8]) -> String {
    Sha256::digest(line)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether a frame with `key` (none: no string type) is in `registry`.
pub fn is_known(registry: &Registry, key: Option<&str>) -> bool {
    key.is_some_and(|k| registry.contains(k))
}

/// The payload of an `adapter.unknown_event`: the frame as received, its key and the sha256 of its bytes.
pub fn unknown_event(attempt_id: &str, key: Option<&str>, line: &[u8], frame: &Value) -> Value {
    json!({"attempt_id": attempt_id, "key": key, "frame_sha256": frame_sha256(line), "frame": frame})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registries_are_built_in_and_keyed_as_recorded() {
        // claude-stream-json-v1 is the union of 2.1.318's 92 keys and 2.1.333's 97 (six new system subtypes, and
        // system/hook_callback kept through 2.1.318).
        assert_eq!(claude().len(), 98);
        for key in [
            "system/hook_callback",
            "system/ui_notify",
            "system/shell_cwd",
        ] {
            assert!(claude().contains(key), "{key}");
        }
        assert_eq!(pi().len(), 26);
        assert_eq!(codex_app_server().len(), 95);
        assert_eq!(codex_exec().len(), 8);
        for key in [
            "system/init",
            "system/task_started",
            "result/success",
            "assistant",
            "rate_limit_event",
        ] {
            assert!(claude().contains(key), "{key}");
        }
        for key in [
            "agent_settled",
            "response",
            "extension_ui_request",
            "compaction_end",
        ] {
            assert!(pi().contains(key), "{key}");
        }
        assert!(codex_app_server().contains("remoteControl/status/changed"));
        assert!(codex_app_server().contains("item/commandExecution/requestApproval"));
        assert_eq!(
            claude_key(&json!({"type": "system", "subtype": "init"})).as_deref(),
            Some("system/init")
        );
        assert_eq!(
            claude_key(&json!({"type": "assistant", "subtype": "x"})).as_deref(),
            Some("assistant")
        );
        assert_eq!(claude_key(&json!({"subtype": "init"})), None);
        assert!(
            !is_known(claude(), None),
            "a record without a type is unknown"
        );
        assert!(!is_known(claude(), Some("system/hoh_future")));
    }

    /// The frame keys of `version`'s own recordings (JSON lines) its own known-frames file (`text`, read at the
    /// family's sections for it) does not know: the family classifies by the union of its versions' files, so a key
    /// dropped from one version's file would go unseen there (S2B3-R-201).
    fn uncovered(family: &Family, version: &public::ReferenceVersion, text: &str) -> Vec<String> {
        let Some(known) = &version.known_frames else {
            return Vec::new();
        };
        let sections = family
            .known_frames
            .iter()
            .find(|k| k.path == known.path)
            .map(|k| k.sections.clone())
            .unwrap_or_default();
        let registry = Registry::parse(text, &sections);
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let mut out = Vec::new();
        for recording in version
            .recordings
            .iter()
            .filter(|r| r.path.ends_with(".jsonl"))
        {
            let stdout = std::fs::read_to_string(format!("{root}/{}", recording.path))
                .expect("a recording the family table names");
            for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
                let frame: Value = serde_json::from_str(line).expect("a JSON frame");
                let key = match family.transport {
                    Transport::StreamJson => claude_key(&frame),
                    Transport::Rpc => pi_key(&frame),
                    Transport::Exec => frame["type"].as_str().map(str::to_owned),
                    // A response is matched by its id, never classified by a method.
                    Transport::AppServer => match frame["method"].as_str() {
                        Some(method) => Some(method.to_owned()),
                        None => continue,
                    },
                };
                if !is_known(&registry, key.as_deref()) {
                    out.push(format!("{} {}: {key:?}", version.version, recording.path));
                }
            }
        }
        out
    }

    #[test]
    fn s2b3_fix1_201_each_version_s_known_frames_cover_its_own_recordings() {
        // S2B3-R-201: every reference version with a known-frames file of its own knows every frame key of its own
        // recordings, read from the file this build embeds; a key dropped from one version's file (the reviewer's M3b,
        // the family's union still knowing it) is found.
        let table = public::table().expect("this build's family table");
        let mut checked = 0;
        for family in &table.families {
            for version in &family.reference_versions {
                let Some(known) = &version.known_frames else {
                    continue;
                };
                let text = std::str::from_utf8(
                    crate::compat::embedded(&known.path).expect("an embedded registry"),
                )
                .expect("UTF-8");
                assert_eq!(
                    uncovered(family, version, text),
                    Vec::<String>::new(),
                    "{} {}",
                    family.id,
                    version.version
                );
                checked += version
                    .recordings
                    .iter()
                    .filter(|r| r.path.ends_with(".jsonl"))
                    .count();
            }
        }
        assert!(checked >= 12, "{checked} recordings checked");
        let pi = table.family("pi-rpc-v1").expect("pi-rpc-v1");
        let v1_8 = pi
            .reference_versions
            .iter()
            .find(|r| r.version == "1.8.0")
            .expect("pi 1.8.0");
        let path = &v1_8.known_frames.as_ref().expect("its known-frames").path;
        let mut doc: Value =
            serde_json::from_slice(crate::compat::embedded(path).expect("embedded")).expect("JSON");
        doc["frames"]
            .as_array_mut()
            .expect("frames")
            .retain(|e| e["key"] != "message_end");
        let gaps = uncovered(pi, v1_8, &doc.to_string());
        assert!(gaps.iter().any(|g| g.contains("message_end")), "{gaps:?}");
        assert!(family_registry(pi).contains("message_end"));
    }

    /// pi 1.6.0's registry (its recordings and its docs, PI16) has the keys of the built-in pi registry, so the one
    /// built-in registry judges 1.6.0's records as it judges 1.5.0's (REQ-027), and every record type 1.6.0 was
    /// recorded writing is in it.
    #[test]
    fn pi_1_6_0_has_the_built_in_registry_and_its_recordings_are_known() {
        let root = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/protocol/pi/1.6.0"
        );
        let registry = Registry::parse(
            &std::fs::read_to_string(format!("{root}/known-frames.json"))
                .expect("pi 1.6.0 known-frames.json"),
            &[vec!["frames".to_owned()]],
        );
        assert_eq!(
            registry.keys().collect::<Vec<_>>(),
            pi().keys().collect::<Vec<_>>()
        );
        let mut recorded = 0;
        for case in [
            "rpc-prompt",
            "rpc-resume",
            "rpc-abort",
            "rpc-invalid-model",
            "rpc-no-provider",
        ] {
            let stdout =
                std::fs::read_to_string(format!("{root}/{case}/stdout.jsonl")).expect(case);
            for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
                let frame: serde_json::Value = serde_json::from_str(line).expect(case);
                let key = pi_key(&frame);
                assert!(is_known(pi(), key.as_deref()), "{case}: {key:?}");
                recorded += 1;
            }
        }
        assert!(recorded > 0);
    }

    /// A table whose claude transport has two families, one per registry: `a` (2.1.318's) and `b` (2.1.333's).
    fn split_claude() -> Table {
        let mut value: Value = serde_json::from_slice(
            crate::compat::embedded(public::TABLE_PATH).expect("the embedded table"),
        )
        .expect("JSON");
        let families = value["families"].as_array_mut().expect("families");
        let claude = families[0].clone();
        let mut a = claude.clone();
        a["id"] = json!("claude-a");
        a["known_frames"] = json!([claude["known_frames"][0].clone()]);
        let mut b = claude;
        b["id"] = json!("claude-b");
        b["known_frames"] = json!([families[0]["known_frames"][1].clone()]);
        families[0] = a;
        families.push(b);
        Table::parse(&serde_json::to_vec(&value).expect("JSON")).expect("a table")
    }

    /// TEST-027-02 (CR049-204/303): classification needs no manifest or public verdict and is by family: the unique
    /// selected family's registry (its own auxiliary frames are known), or with none or several selected only the
    /// keys every family of the transport shares.
    #[test]
    fn test_027_02_classification_is_by_the_selected_family_or_the_shared_keys() {
        let table = split_claude();
        let a = classifier(&table, Transport::StreamJson, &["claude-a".to_owned()]);
        let b = classifier(&table, Transport::StreamJson, &["claude-b".to_owned()]);
        // An auxiliary frame known only to its own family is not unknown there...
        assert!(a.contains("system/hook_callback") && !b.contains("system/hook_callback"));
        assert!(b.contains("system/ui_notify") && !a.contains("system/ui_notify"));
        // ...and with no unique family only the shared keys are known.
        for hits in [vec![], vec!["claude-a".to_owned(), "claude-b".to_owned()]] {
            let shared = classifier(&table, Transport::StreamJson, &hits);
            assert!(
                !shared.contains("system/hook_callback") && !shared.contains("system/ui_notify")
            );
            assert!(shared.contains("assistant") && shared.contains("result/success"));
            assert_eq!(
                shared.keys().collect::<Vec<_>>(),
                a.keys().filter(|k| b.contains(k)).collect::<Vec<_>>()
            );
        }
        // A hit of another transport is no selection of this one.
        let exec = classifier(&table, Transport::Exec, &["claude-a".to_owned()]);
        assert_eq!(exec.len(), codex_exec().len());
        // The built-in tables are the families' (one per transport in this build).
        let built = public::table().expect("the table");
        for transport in [
            Transport::StreamJson,
            Transport::AppServer,
            Transport::Exec,
            Transport::Rpc,
        ] {
            let family = built.of(transport).next().expect("a family");
            assert_eq!(*of(transport), family_registry(family), "{transport:?}");
        }
    }
}
