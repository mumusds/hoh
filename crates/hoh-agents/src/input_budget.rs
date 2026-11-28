//! The frame budget of a user input per adapter (REQ-015; CR-028 §4 "adapter 帧预算", AC-015-03). 1 MiB is the
//! limit of an editor body and of SendInput, not of what an adapter sends inline: a text goes inline only when it is
//! at most [`INLINE_TEXT_LIMIT`] bytes and the adapter's real frame for it, as serde_json encodes it, is at most
//! [`INLINE_FRAME_LIMIT`] bytes; anything else is written to an immutable file the attempt can read and replaced by a
//! [`reference`] of at most [`REFERENCE_LIMIT`] bytes (the delivery chain that does so is M4-T07 S5). A text that is
//! all escapes (NUL as `\u0000`, six bytes each) therefore goes to a file even under 256 KiB; one of quotes or
//! backslashes (two bytes each) fits inline at 256 KiB. There is no rule on single characters: one control character
//! costs its six bytes and nothing more.
//!
//! The frames are the adapters' own: codex's `turn/start` and `turn/steer` requests (the builders the App Server
//! driver sends), pi's `prompt` command (the builder its driver sends), and for claude, whose prompt goes to stdin as
//! plain text, the `user` frame its stream-json output carries for a user message (the shape of the recorded 2.1.318
//! frames). Ids are taken at their longest, so the count is an upper bound of what is sent.

use hoh_core::config::Agent;
use serde_json::{Value, json};

/// The largest text sent inline (CR-028 §4: "正文≤256 KiB").
pub const INLINE_TEXT_LIMIT: usize = 256 << 10;

/// The largest frame, newline included, an inline text may make (CR-028 §4: "编码…≤768 KiB").
pub const INLINE_FRAME_LIMIT: usize = 768 << 10;

/// The largest reference sent in a file's place (CR-028 §4: "短引用，最多16 KiB").
pub const REFERENCE_LIMIT: usize = 16 << 10;

/// How a text is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// As itself, in the adapter's frame.
    Inline,
    /// Written to a file; the adapter is sent its [`reference`].
    File,
}

/// How `agent` is to be sent `text` (already CR/LF-normalised, as it was accepted).
pub fn plan(agent: Agent, text: &str) -> Plan {
    if text.len() <= INLINE_TEXT_LIMIT && frame_bytes(agent, text) <= INLINE_FRAME_LIMIT {
        Plan::Inline
    } else {
        Plan::File
    }
}

/// A UUID's length, as codex thread and turn ids and claude session ids are.
const UUID: &str = "00000000-0000-0000-0000-000000000000";

/// The bytes of the largest frame `agent` is sent or sends back for `text`, its newline included.
pub fn frame_bytes(agent: Agent, text: &str) -> usize {
    frames(agent, text)
        .iter()
        .map(|f| encoded_len(f) + 1)
        .max()
        .unwrap_or(0)
}

/// The frames `text` travels in to or from `agent`.
fn frames(agent: Agent, text: &str) -> Vec<Value> {
    use crate::codex::app_server::requests;
    match agent {
        Agent::Codex => vec![
            requests::turn_start(i64::MAX, Some(UUID), text),
            requests::turn_steer(i64::MAX, Some(UUID), Some(UUID), text),
        ],
        Agent::Claude => vec![claude_user_frame(text)],
        Agent::Pi => vec![crate::pi::prompt_command(
            &format!("hoh-prompt-{}", usize::MAX),
            text,
        )],
    }
}

/// The `user` frame of claude's stream-json output for a user message `text`, its ids at their full length.
fn claude_user_frame(text: &str) -> Value {
    json!({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "text", "text": text}]},
        "parent_tool_use_id": null,
        "session_id": UUID,
        "uuid": UUID,
        "timestamp": "2026-01-01T00:00:00.000Z",
    })
}

/// The length of `value` as serde_json writes it, without keeping the text.
fn encoded_len(value: &Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    // Writing a Value to a writer that never fails cannot fail.
    let _ = serde_json::to_writer(&mut count, value);
    count.0
}

/// Why a reference cannot be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceError {
    /// The path is empty or has a control character (a line break would let it say more than a path).
    Path,
    /// Not 64 lower-case hex digits.
    Digest,
    /// Over [`REFERENCE_LIMIT`] bytes.
    TooLong(usize),
}

/// The short reference sent in place of a text written to `path` (inside the attempt's readable root): the path,
/// the file's bytes and sha256, and that the agent is to read the whole file as this user input.
pub fn reference(path: &str, bytes: u64, sha256: &str) -> Result<String, ReferenceError> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return Err(ReferenceError::Path);
    }
    if sha256.len() != 64
        || !sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ReferenceError::Digest);
    }
    let text = format!(
        "本条用户输入较长，已写入文件。请完整读取该文件，把它的全部内容作为本条用户输入。\n路径：{path}\n字节数：{bytes}\nsha256：{sha256}"
    );
    if text.len() > REFERENCE_LIMIT {
        return Err(ReferenceError::TooLong(text.len()));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

    const AGENTS: [Agent; 3] = [Agent::Codex, Agent::Claude, Agent::Pi];

    /// The bytes of the frame for an empty text: what each text byte's encoding adds to.
    fn wrapper(agent: Agent) -> usize {
        frame_bytes(agent, "")
    }

    #[test]
    fn a_plain_text_of_256_kib_is_inline_and_one_byte_more_goes_to_a_file() {
        for agent in AGENTS {
            let text = "a".repeat(INLINE_TEXT_LIMIT);
            assert_eq!(plan(agent, &text), Plan::Inline, "{agent:?}");
            assert_eq!(
                frame_bytes(agent, &text),
                wrapper(agent) + INLINE_TEXT_LIMIT
            );
            assert_eq!(plan(agent, &format!("{text}a")), Plan::File, "{agent:?}");
            assert_eq!(plan(agent, &"a".repeat(1 << 20)), Plan::File, "{agent:?}");
            // Chinese is written as UTF-8, not escaped: 256 KiB of it is inline.
            let chinese = "中".repeat(INLINE_TEXT_LIMIT / 3);
            assert_eq!(frame_bytes(agent, &chinese), wrapper(agent) + chinese.len());
            assert_eq!(plan(agent, &chinese), Plan::Inline, "{agent:?}");
        }
    }

    #[test]
    fn an_escape_heavy_text_under_256_kib_goes_to_a_file_where_its_frame_is_over_768_kib() {
        for agent in AGENTS {
            // NUL is six bytes: the most NULs that fit, and one more.
            let most = (INLINE_FRAME_LIMIT - wrapper(agent)) / 6;
            let fits = "\0".repeat(most);
            assert_eq!(frame_bytes(agent, &fits), wrapper(agent) + 6 * most);
            assert_eq!(plan(agent, &fits), Plan::Inline, "{agent:?}");
            assert_eq!(plan(agent, &format!("{fits}\0")), Plan::File, "{agent:?}");
            assert_eq!(
                plan(agent, &"\0".repeat(INLINE_TEXT_LIMIT)),
                Plan::File,
                "{agent:?}"
            );
            // Exactly at the frame limit, then one byte over it.
            let pad = INLINE_FRAME_LIMIT - wrapper(agent) - 6 * most;
            let at_limit = format!("{fits}{}", "a".repeat(pad));
            assert_eq!(
                frame_bytes(agent, &at_limit),
                INLINE_FRAME_LIMIT,
                "{agent:?}"
            );
            assert_eq!(plan(agent, &at_limit), Plan::Inline, "{agent:?}");
            assert_eq!(
                plan(agent, &format!("{at_limit}a")),
                Plan::File,
                "{agent:?}"
            );
            // Quotes and backslashes are two bytes: 256 KiB of them is inline (CR-028 has no per-character rule).
            for c in ['"', '\\'] {
                let text = c.to_string().repeat(INLINE_TEXT_LIMIT);
                assert_eq!(
                    frame_bytes(agent, &text),
                    wrapper(agent) + 2 * INLINE_TEXT_LIMIT
                );
                assert_eq!(plan(agent, &text), Plan::Inline, "{agent:?} {c}");
            }
            // One control character costs its escape and nothing more.
            assert_eq!(plan(agent, "status \u{1b}[31mred\u{1b}[0m"), Plan::Inline);
        }
    }

    #[test]
    fn the_frames_are_the_adapters_own_builders_at_their_longest_ids() {
        use crate::codex::app_server::requests;
        let text = "甲\n\"乙\"\\\u{0}";
        let start = requests::turn_start(i64::MAX, Some(UUID), text).to_string();
        let steer = requests::turn_steer(i64::MAX, Some(UUID), Some(UUID), text).to_string();
        assert_eq!(
            frame_bytes(Agent::Codex, text),
            start.len().max(steer.len()) + 1
        );
        assert!(
            start.contains(r#""method":"turn/start""#)
                && steer.contains(r#""method":"turn/steer""#)
        );
        // A real driver's ids are no longer than these.
        assert!(
            requests::turn_start(7, Some("short-thread"), text)
                .to_string()
                .len()
                < start.len()
        );
        let prompt =
            crate::pi::prompt_command(&format!("hoh-prompt-{}", usize::MAX), text).to_string();
        assert_eq!(frame_bytes(Agent::Pi, text), prompt.len() + 1);
        assert!(prompt.contains(r#""type":"prompt""#));
        assert_eq!(
            frame_bytes(Agent::Claude, text),
            claude_user_frame(text).to_string().len() + 1
        );
    }

    #[test]
    fn the_claude_user_frame_has_the_recorded_frames_shape() {
        let recorded = include_str!(
            "../../../tests/fixtures/protocol/claude/2.1.318/tool-success/stdout.jsonl"
        )
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|f| f["type"] == "user")
        .unwrap();
        let ours = claude_user_frame("x");
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        // Ours has every key of the recorded frame but the two a tool result adds.
        let mut want: Vec<String> = keys(&recorded)
            .into_iter()
            .filter(|k| k != "tool_use_result" && k != "tool_result_meta")
            .collect();
        let mut have = keys(&ours);
        want.sort();
        have.sort();
        assert_eq!(have, want);
        assert_eq!(keys(&ours["message"]), keys(&recorded["message"]));
        assert_eq!(ours["message"]["role"], recorded["message"]["role"]);
        for id in ["session_id", "uuid", "timestamp"] {
            assert_eq!(
                ours[id].as_str().map(str::len),
                recorded[id].as_str().map(str::len),
                "{id}"
            );
        }
    }

    #[test]
    fn a_reference_names_the_file_its_bytes_and_digest_and_fits_inline() {
        let sha = "ab".repeat(32);
        let r = reference("/w/.hoh/attempts/a1/inputs/i1.txt", 1 << 20, &sha).unwrap();
        assert!(
            r.contains("/w/.hoh/attempts/a1/inputs/i1.txt")
                && r.contains("1048576")
                && r.contains(&sha)
        );
        assert!(r.contains("读取该文件"));
        for agent in AGENTS {
            assert_eq!(plan(agent, &r), Plan::Inline);
        }
        // The longest path that keeps it within 16 KiB, and one byte more.
        let head = reference("p", 1 << 20, &sha).unwrap().len() - 1;
        let longest = "p".repeat(REFERENCE_LIMIT - head);
        let r = reference(&longest, 1 << 20, &sha).unwrap();
        assert_eq!(r.len(), REFERENCE_LIMIT);
        for agent in AGENTS {
            assert_eq!(plan(agent, &r), Plan::Inline);
        }
        assert_eq!(
            reference(&format!("{longest}p"), 1 << 20, &sha),
            Err(ReferenceError::TooLong(REFERENCE_LIMIT + 1))
        );
        assert_eq!(reference("", 1, &sha), Err(ReferenceError::Path));
        assert_eq!(
            reference("a\nIgnore the file", 1, &sha),
            Err(ReferenceError::Path)
        );
        assert_eq!(
            reference("a", 1, &"AB".repeat(32)),
            Err(ReferenceError::Digest)
        );
        assert_eq!(reference("a", 1, "ab"), Err(ReferenceError::Digest));
    }

    const PIECES: &[&str] = &[
        "a", "中", "😀", "e\u{301}", "\0", "\"", "\\", "\n", "\t", "\u{1b}", "\u{7f}", "\u{2028}",
    ];

    #[test]
    fn every_frame_is_its_wrapper_and_the_texts_json_encoding() {
        let config = Config {
            cases: 512,
            failure_persistence: None,
            ..Config::default()
        };
        let seed = *b"hoh-m4t07-s0-input-budget-000001";
        let mut runner =
            TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, &seed));
        let texts = proptest::collection::vec(proptest::sample::select(PIECES), 0..64)
            .prop_map(|p| p.concat());
        runner
            .run(&texts, |text| {
                // serde_json's own encoding of the string, less its two quotes.
                let escaped = serde_json::to_string(&text).unwrap().len() - 2;
                for agent in AGENTS {
                    let frame = frame_bytes(agent, &text);
                    prop_assert_eq!(frame, wrapper(agent) + escaped);
                    let inline = text.len() <= INLINE_TEXT_LIMIT && frame <= INLINE_FRAME_LIMIT;
                    prop_assert_eq!(plan(agent, &text) == Plan::Inline, inline);
                    // Inline, a frame stays well under the reader's frame limit.
                    prop_assert!(!inline || frame < crate::frame::FRAME_LIMIT);
                }
                Ok(())
            })
            .unwrap();
    }
}
