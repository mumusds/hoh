//! The judge's own pi-rpc-v1 domain (DC-LIVESHAPE L7), the pi part of G. It is never read from the product's
//! tests/fixtures/protocol/families/pi-rpc-v1/reviewed-keys.json: a member the product reviews alone stays outside G.
//!
//! One row a line: what the gate does with it, where it is, its JSON type and the line that shows it.
//!
//! | Use | The gate |
//! | --- | --- |
//! | frame, variant | closed: the rows below it are its only members |
//! | ignored-frame, ignored-variant | in G by its name alone, its content is not read |
//! | member, required | has this type; a required one is there |
//! | ignored | in G by its name alone. The type is what the cited line shows; the gate does not check it |
//! | bag | this key of a tool's open bag has this type when it is there; the bag's other keys are free |
//!
//! `message[role=user]` is the message whose role is user, `content[type=text]` each text item of an array. A citation
//! is a committed recording under tests/fixtures/protocol, `<file>:<line>`, one for each alternative of the type.
//! `_provider-faults` are recordings of the real CLI against a faulting provider (record_faults.py). What no committed
//! recording shows cites the protocol review that admitted it ([`REVIEWS`]); its type is from the sources that review
//! pins (pi-agent-core and pi-ai dist/types.d.ts, pi-coding-agent dist/core/agent-session.d.ts and tools/bash.d.ts).
//! tests.rs opens every cited line, and compares this table with the product's.
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

/// The protocol reviews a row may cite, each with its record.
const REVIEWS: &[(&str, &str)] = &[
    // The family table, its unprojected lists and the message_end roles.
    ("S1-c", "reports/reviews/M4-T11-S1c.md"),
    // The tool end's details, an open bag read for fullOutputError only.
    ("S1-e", "reports/reviews/M4-T11-S1e.md"),
    // pi 1.8.0's Usage.imageOutput.
    ("S2-b3", "reports/reviews/M4-T11-S2b3.md"),
];

const ROWS: &str = "
frame           message_update                                                     object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:10
member          message_update/type                                                string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:10
member          message_update/assistantMessageEvent                               object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:10
ignored         message_update/message                                             object        S1-c
ignored         message_update/usage                                               object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:10
ignored-variant message_update/assistantMessageEvent[type=text_end]                object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:210
ignored-variant message_update/assistantMessageEvent[type=text_start]              object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:179
ignored-variant message_update/assistantMessageEvent[type=thinking_delta]          object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:11
ignored-variant message_update/assistantMessageEvent[type=thinking_end]            object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:69
ignored-variant message_update/assistantMessageEvent[type=thinking_start]          object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:10
ignored-variant message_update/assistantMessageEvent[type=toolcall_delta]          object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:44
ignored-variant message_update/assistantMessageEvent[type=toolcall_end]            object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:70
ignored-variant message_update/assistantMessageEvent[type=toolcall_start]          object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:43
variant         message_update/assistantMessageEvent[type=text_delta]              object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:180
member          message_update/assistantMessageEvent[type=text_delta]/type         string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:180
required        message_update/assistantMessageEvent[type=text_delta]/contentIndex integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:180
required        message_update/assistantMessageEvent[type=text_delta]/delta        string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:180

frame           message_start                                                      object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:5
member          message_start/type                                                 string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:5
member          message_start/message                                              object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:5
ignored-variant message_start/message[role=system]                                 object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:5
ignored-variant message_start/message[role=toolResult]                             object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:74
ignored-variant message_start/message[role=user]                                   object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:7
variant         message_start/message[role=assistant]                              object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:9
member          message_start/message[role=assistant]/role                         string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:9
member          message_start/message[role=assistant]/responseId                   string        S1-c
ignored         message_start/message[role=assistant]/api                          string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:9
ignored         message_start/message[role=assistant]/content                      array         pi/1.10.0/rpc-read-file-success/stdout.jsonl:9
ignored         message_start/message[role=assistant]/durationMs                   integer       _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:9
ignored         message_start/message[role=assistant]/errorMessage                 string        _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:9
ignored         message_start/message[role=assistant]/model                        string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:9
ignored         message_start/message[role=assistant]/provider                     string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:9
ignored         message_start/message[role=assistant]/stopReason                   string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:9
ignored         message_start/message[role=assistant]/thinkingLevel                string        _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:9
ignored         message_start/message[role=assistant]/timestamp                    integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:9
ignored         message_start/message[role=assistant]/usage                        object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:9

frame           message_end                                                        object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:6
member          message_end/type                                                   string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:6
member          message_end/message                                                object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:6
member          message_end/input_id                                               string        S1-c
variant         message_end/message[role=assistant]                                object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/role                           string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/responseId                     string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/content                        array         pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/model                          string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/stopReason                     string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/usage                          object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/errorMessage                   string        pi/1.6.0/rpc-abort/stdout.jsonl:15
ignored         message_end/message[role=assistant]/api                            string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/durationMs                     integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/provider                       string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/rawStopReason                  string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/thinkingLevel                  string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/timestamp                      integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/usage/input                    integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/usage/output                   integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/usage/totalTokens              integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/usage/cost                     object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/usage/cacheRead                integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/usage/cacheWrite               integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/usage/imageOutput              number        S2-b3
ignored         message_end/message[role=assistant]/usage/reasoning                integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
member          message_end/message[role=assistant]/usage/cost/total               number        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/usage/cost/cacheRead           number        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/usage/cost/cacheWrite          integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/usage/cost/input               number        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/usage/cost/output              number        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored         message_end/message[role=assistant]/usage/cost/totalFromProvider   boolean       pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored-variant message_end/message[role=assistant]/content[type=thinking]         object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
ignored-variant message_end/message[role=assistant]/content[type=toolCall]         object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:71
variant         message_end/message[role=assistant]/content[type=text]             object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:211
member          message_end/message[role=assistant]/content[type=text]/type        string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:211
required        message_end/message[role=assistant]/content[type=text]/text        string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:211
variant         message_end/message[role=user]                                     object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:8
member          message_end/message[role=user]/role                                string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:8
member          message_end/message[role=user]/content                             array|string  pi/1.10.0/rpc-read-file-success/stdout.jsonl:8|S1-c
member          message_end/message[role=user]/input_id                            string        S1-c
ignored         message_end/message[role=user]/timestamp                           integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:8
variant         message_end/message[role=user]/content[type=text]                  object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:8
member          message_end/message[role=user]/content[type=text]/type             string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:8
required        message_end/message[role=user]/content[type=text]/text             string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:8
variant         message_end/message[role=system]                                   object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:6
member          message_end/message[role=system]/role                              string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:6
member          message_end/message[role=system]/errorMessage                      string        S1-c
ignored         message_end/message[role=system]/content                           string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:6
ignored         message_end/message[role=system]/sections                          object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:6
ignored         message_end/message[role=system]/timestamp                         integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:6
ignored         message_end/message[role=system]/toolsAdded                        array         pi/1.10.0/rpc-read-file-success/stdout.jsonl:6
variant         message_end/message[role=toolResult]                               object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:75
member          message_end/message[role=toolResult]/role                          string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:75
member          message_end/message[role=toolResult]/errorMessage                  string        S1-c
ignored         message_end/message[role=toolResult]/content                       array         pi/1.10.0/rpc-read-file-success/stdout.jsonl:75
ignored         message_end/message[role=toolResult]/details                       object        pi/1.10.0/rpc-tool-details-success/stdout.jsonl:85
ignored         message_end/message[role=toolResult]/durationMs                    integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:75
ignored         message_end/message[role=toolResult]/isError                       boolean       pi/1.10.0/rpc-read-file-success/stdout.jsonl:75
ignored         message_end/message[role=toolResult]/timestamp                     integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:75
ignored         message_end/message[role=toolResult]/toolCallId                    string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:75
ignored         message_end/message[role=toolResult]/toolName                      string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:75

frame           tool_execution_start                                               object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:72
member          tool_execution_start/type                                          string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:72
required        tool_execution_start/toolCallId                                    string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:72
member          tool_execution_start/toolName                                      string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:72
member          tool_execution_start/args                                          object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:72
bag             tool_execution_start/args/command                                  string        pi/1.10.0/rpc-tool-details-success/stdout.jsonl:80
bag             tool_execution_start/args/file_path                                string        S1-c
bag             tool_execution_start/args/path                                     string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:72

frame           tool_execution_end                                                 object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
member          tool_execution_end/type                                            string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
required        tool_execution_end/result                                          object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
required        tool_execution_end/toolCallId                                      string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
member          tool_execution_end/toolName                                        string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
member          tool_execution_end/isError                                         boolean       pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
ignored         tool_execution_end/durationMs                                      integer       pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
required        tool_execution_end/result/content                                  array         pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
member          tool_execution_end/result/details                                  object|null   pi/1.10.0/rpc-tool-details-success/stdout.jsonl:83|S1-e
ignored         tool_execution_end/result/isError                                  boolean       S1-c
ignored         tool_execution_end/result/structuredContent                        string|object pi/1.10.0/rpc-read-file-success/stdout.jsonl:73|pi/1.10.0/rpc-tool-details-success/stdout.jsonl:83
ignored         tool_execution_end/result/terminate                                boolean       S1-c
ignored         tool_execution_end/result/usage                                    object        S1-c
bag             tool_execution_end/result/details/fullOutputError                  string        S1-e
variant         tool_execution_end/result/content[type=text]                       object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
member          tool_execution_end/result/content[type=text]/type                  string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:73
required        tool_execution_end/result/content[type=text]/text                  string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:73

frame           response                                                           object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:1
member          response/type                                                      string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:1
member          response/success                                                   boolean       pi/1.10.0/rpc-read-file-success/stdout.jsonl:1
member          response/error                                                     string        pi/1.6.0/rpc-invalid-model/stdout.jsonl:5
ignored         response/command                                                   string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:1
ignored         response/data                                                      object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:1
ignored         response/id                                                        string        pi/1.10.0/rpc-read-file-success/stdout.jsonl:1

frame           compaction_start                                                   object        S1-c
member          compaction_start/type                                              string        S1-c
ignored         compaction_start/reason                                            string        S1-c

frame           compaction_end                                                     object        S1-c
member          compaction_end/type                                                string        S1-c
ignored         compaction_end/aborted                                             boolean       S1-c
ignored         compaction_end/errorMessage                                        string        S1-c
ignored         compaction_end/reason                                              string        S1-c
ignored         compaction_end/result                                              object        S1-c
ignored         compaction_end/willRetry                                           boolean       S1-c

frame           auto_retry_start                                                   object        _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:13
member          auto_retry_start/type                                              string        _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:13
ignored         auto_retry_start/attempt                                           integer       _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:13
ignored         auto_retry_start/delayMs                                           integer       _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:13
ignored         auto_retry_start/errorMessage                                      string        _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:13
ignored         auto_retry_start/maxAttempts                                       integer       _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:13

frame           auto_retry_end                                                     object        _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:37
member          auto_retry_end/type                                                string        _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:37
ignored         auto_retry_end/attempt                                             integer       _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:37
ignored         auto_retry_end/finalError                                          string        _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:37
ignored         auto_retry_end/success                                             boolean       _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:37

ignored-frame   agent_end                                                          object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:213
ignored-frame   agent_settled                                                      object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:214
ignored-frame   agent_start                                                        object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:3
ignored-frame   bash_execution_update                                              object        S1-c
ignored-frame   entry_appended                                                     object        _provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:14
ignored-frame   extension_error                                                    object        S1-c
ignored-frame   extension_ui_request                                               object        pi/1.6.0/rpc-abort/stdout.jsonl:1
ignored-frame   queue_update                                                       object        S1-c
ignored-frame   session_info_changed                                               object        S1-c
ignored-frame   summarization_retry_attempt_start                                  object        S1-c
ignored-frame   summarization_retry_finished                                       object        S1-c
ignored-frame   summarization_retry_scheduled                                      object        S1-c
ignored-frame   thinking_level_changed                                             object        S1-c
ignored-frame   tool_execution_update                                              object        pi/1.10.0/rpc-tool-details-success/stdout.jsonl:81
ignored-frame   turn_end                                                           object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:76
ignored-frame   turn_start                                                         object        pi/1.10.0/rpc-read-file-success/stdout.jsonl:4
";

#[derive(Debug, Clone, Copy)]
struct Row<'a> {
    what: &'a str,
    at: &'a str,
    ty: &'a str,
    cite: &'a str,
}

fn rows(table: &str) -> Vec<Row<'_>> {
    let lines = table.lines().filter(|line| !line.trim().is_empty());
    lines
        .map(
            |line| match line.split_whitespace().collect::<Vec<_>>()[..] {
                [what, at, ty, cite] => Row { what, at, ty, cite },
                _ => panic!("pi table: not four columns: {line}"),
            },
        )
        .collect()
}

/// `content[type=text]` is the member `content` and the tag `(type, text)`; a plain name has no tag.
fn tagged(part: &str) -> (&str, Option<(&str, &str)>) {
    let tag = part.strip_suffix(']').and_then(|p| p.split_once('['));
    match tag.and_then(|(key, tag)| Some((key, tag.split_once('=')?))) {
        Some((key, tag)) => (key, Some(tag)),
        None => (part, None),
    }
}

/// The shape of a member's object, or of its array's elements.
fn edge<'t>(shape: &'t mut Value, key: &str) -> &'t mut Value {
    let array = shape["mapped"][key]
        .as_str()
        .is_some_and(|ty| ty.split('|').any(|ty| ty == "array"));
    &mut shape[if array { "arrays" } else { "objects" }][key]
}

fn shape<'t>(table: &'t mut Value, at: &str) -> &'t mut Value {
    let mut parts = at.split('/');
    let mut shape = &mut table["frames"][parts.next().unwrap_or_default()];
    for part in parts {
        let (key, tag) = tagged(part);
        shape = edge(shape, key);
        if let Some((_, name)) = tag {
            shape = &mut shape["variants"][name];
        }
    }
    shape
}

fn list(names: &mut Value, name: &str) {
    match names {
        Value::Array(names) => names.push(json!(name)),
        none => *none = json!([name]),
    }
}

/// The rows in the schema [`super::conforms`] follows, the one the protocol reviews are written in.
fn build(rows: &[Row<'_>]) -> Value {
    let mut table = json!({
        "schema_version": "1.0", "family": "pi-rpc-v1", "mapping_revision": 3, "frame_key": "type",
        "unprojected": [], "frames": {},
    });
    for Row { what, at, ty, .. } in rows {
        let (parent, last) = at.rsplit_once('/').unwrap_or(("", at));
        match *what {
            "frame" => table["frames"][last] = json!({}),
            "ignored-frame" => list(&mut table["unprojected"], last),
            "variant" | "ignored-variant" => {
                let (key, tag) = tagged(last);
                let (by, name) = tag.unwrap_or_else(|| panic!("pi table: {at} names no variant"));
                let member = edge(shape(&mut table, parent), key);
                member["discriminator"] = json!(by);
                if *what == "variant" {
                    member["variants"][name] = json!({});
                } else {
                    list(&mut member["unprojected"], name);
                }
            }
            "member" | "required" => {
                let shape = shape(&mut table, parent);
                shape["mapped"][last] = json!(ty);
                if *what == "required" {
                    list(&mut shape["required"], last);
                }
            }
            "ignored" => list(&mut shape(&mut table, parent)["reviewed_ignored"], last),
            "bag" => {
                let (owner, bag) = parent.rsplit_once('/').unwrap_or(("", parent));
                list(&mut shape(&mut table, owner)["bags"][bag], last);
            }
            _ => panic!("pi table: no use {what}"),
        }
    }
    table
}

pub(super) fn table() -> Value {
    build(&rows(ROWS))
}
