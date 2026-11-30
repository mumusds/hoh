//! Incremental, restartable JSON projection. Unknown fields are validated without retaining their text.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Shape {
    Root,
    Task,
    Transition,
    HandoffTuple,
    Verifiers,
    Fanout(String),
    /// `candidate.frozen.superseded`: a list of string ids kept on the header, not fanned out.
    IdList,
    Scalar,
    Presence,
    Skip,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Frame {
    object: bool,
    state: u8,
    shape: Shape,
    key: Option<String>,
    value: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
enum Chars {
    Plain,
    Escape,
    Hex { left: u8, value: u16 },
    LowSlash,
    LowU,
    LowHex { left: u8, value: u16 },
    Utf8 { left: u8, min: u8, max: u8 },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
enum Token {
    String {
        key: bool,
        shape: Shape,
        raw: Vec<u8>,
        chars: Chars,
        overflow: bool,
    },
    Atom {
        shape: Shape,
        raw: Vec<u8>,
        lex: Atom,
        overflow: bool,
    },
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Parser {
    pub pos: u64,
    kind: String,
    frames: Vec<Frame>,
    token: Option<Token>,
    pub header: Value,
    pub done: bool,
}
#[derive(Debug)]
pub(super) struct Member {
    pub field: String,
    pub end: u64,
    pub value: Value,
}
impl Parser {
    pub fn new(kind: &str) -> Self {
        Self {
            kind: kind.into(),
            ..Self::default()
        }
    }
    pub fn valid_checkpoint(&self, kind: &str, size: u64) -> bool {
        self.kind == kind
            && self.pos <= size
            && self.frames.len() <= 128
            && (!self.done || (self.frames.is_empty() && self.token.is_none()))
            && self.frames.iter().all(|f| {
                if f.object {
                    f.state <= 4 && f.value.is_object()
                } else {
                    f.state <= 2 && f.value.is_array()
                }
            })
    }
    fn selected(&self, key: &str) -> bool {
        if matches!(
            key,
            "task_id"
                | "attempt_id"
                | "input_id"
                | "candidate_id"
                | "role"
                | "target_role"
                | "role_epoch"
                | "session_id"
                | "iteration"
        ) {
            return true;
        }
        match self.kind.as_str() {
            "handoff.prepared" => matches!(key, "from" | "to"),
            "plan.imported" | "verification.round_opened" => key == "tasks",
            "verification.round_closed" => matches!(key, "tasks" | "published" | "round_id"),
            "attempt.created" => matches!(key, "state" | "task_transition"),
            "attempt.moved" => matches!(key, "from" | "to" | "task_transition"),
            "decision.applied" | "reconcile.attempt" => key == "task",
            "schedule.round" => key == "promoted",
            "need_decision" => matches!(key, "reason" | "task_transition" | "count" | "limit"),
            "attempt.tracking"
            | "task.implemented"
            | "task.migrated"
            | "supervisor.withdrawn"
            | "pause.withdrawn"
            | "blocked.withdrawn" => key == "task_transition",
            "task.unblocked" => key == "to",
            "runner.refused" | "question.asked" => key == "reason",
            "question.answered" => matches!(key, "reason" | "choice_id" | "subject" | "exit"),
            "task.consult_finished" => key == "status",
            "run.result" | "run.cancelled" => key == "state",
            "run.resumed" => matches!(key, "command_id" | "reason" | "from" | "to" | "due"),
            "run.incomplete" => matches!(key, "stop" | "from" | "remaining"),
            "evidence.recorded" => matches!(key, "evidence_id" | "deferred_rows" | "outcome"),
            "candidate.frozen" => key == "superseded",
            kind if super::super::recovery::is_judgment_event(kind) => key == "reason",
            "run.baseline_process_ended" => key == "process",
            "public.activity" | "public.usage" => key == "current",
            _ => false,
        }
    }

    fn shape(&self) -> Shape {
        let Some(p) = self.frames.last() else {
            return Shape::Root;
        };
        match &p.shape {
            Shape::Root if !self.selected(p.key.as_deref().unwrap_or("")) => Shape::Skip,
            Shape::Root => match p.key.as_deref().unwrap_or("") {
                "from" | "to" if self.kind == "handoff.prepared" => Shape::HandoffTuple,
                "tasks" => Shape::Verifiers,
                "promoted" | "published" => Shape::Fanout(p.key.clone().unwrap_or_default()),
                "task_transition" => Shape::Transition,
                "task" => Shape::Task,
                "remaining" => Shape::Presence,
                "superseded" if self.kind == "candidate.frozen" => Shape::IdList,
                "evidence_id" | "deferred_rows" | "outcome" | "process" | "current" | "task_id"
                | "attempt_id" | "input_id" | "candidate_id" | "round_id" | "role"
                | "target_role" | "role_epoch" | "session_id" | "iteration" | "state" | "from"
                | "to" | "due" | "command_id" | "reason" | "stop" | "subject" | "exit"
                | "choice_id" | "status" => Shape::Scalar,
                _ => Shape::Skip,
            },
            Shape::Verifiers => {
                if matches!(p.key.as_deref(), Some("qa" | "reviewer")) {
                    Shape::Scalar
                } else {
                    Shape::Skip
                }
            }
            Shape::Task => {
                if matches!(p.key.as_deref(), Some("task_id" | "state" | "from" | "to")) {
                    Shape::Scalar
                } else {
                    Shape::Skip
                }
            }
            Shape::Transition => {
                if matches!(p.key.as_deref(), Some("from" | "to")) {
                    Shape::Scalar
                } else {
                    Shape::Skip
                }
            }
            Shape::HandoffTuple => {
                if matches!(p.key.as_deref(), Some("role_epoch" | "session_id")) {
                    Shape::Scalar
                } else {
                    Shape::Skip
                }
            }
            Shape::Fanout(field) => {
                if field == "tasks" {
                    Shape::Task
                } else {
                    Shape::Scalar
                }
            }
            Shape::IdList => Shape::Scalar,
            _ => Shape::Skip,
        }
    }
    fn end_value(&mut self, value: Value) -> Result<Option<Member>, String> {
        let Some(p) = self.frames.last_mut() else {
            self.header = value;
            self.done = true;
            return Ok(None);
        };
        if p.object {
            if p.state != 2 {
                return Err("unexpected object value".into());
            }
            if !matches!(p.shape, Shape::Skip | Shape::Scalar | Shape::Presence) {
                let key = p.key.take().ok_or("missing object key")?;
                if !key.is_empty() {
                    p.value
                        .as_object_mut()
                        .ok_or("object frame")?
                        .insert(key, value);
                }
            } else {
                p.key = None;
            }
            p.state = 3;
        } else {
            if !matches!(p.state, 0 | 2) {
                return Err("unexpected array value".into());
            }
            p.state = 1;
            let fanout = match &p.shape {
                Shape::Fanout(field) => Some(field.clone()),
                Shape::IdList => None,
                _ => None,
            };
            let keep_id = matches!(p.shape, Shape::IdList);
            if let Some(field) = fanout {
                return Ok(Some(Member {
                    field,
                    end: self.pos,
                    value,
                }));
            }
            if keep_id && let Some(items) = p.value.as_array_mut() {
                items.push(value);
            }
        }
        Ok(None)
    }
    fn wants_value(&self) -> bool {
        self.frames.last().is_none_or(|p| {
            if p.object {
                p.state == 2
            } else {
                matches!(p.state, 0 | 2)
            }
        })
    }
    /// One byte is consumed exactly once. The caller persists pos together with all parser state.
    pub fn feed(&mut self, b: u8) -> Result<Option<Member>, String> {
        self.pos += 1;
        if let Some(token) = self.token.take() {
            match token {
                Token::String {
                    key,
                    shape,
                    mut raw,
                    mut chars,
                    mut overflow,
                } => {
                    let ended = string_byte(&mut chars, b)?;
                    let keep = key || !matches!(shape, Shape::Skip);
                    if keep && !overflow {
                        raw.push(b);
                        if key && raw.len() > 512 {
                            raw.clear();
                            overflow = true;
                        }
                    }
                    if ended {
                        if key {
                            let value = if overflow {
                                String::new()
                            } else {
                                serde_json::from_slice::<String>(&raw).map_err(|e| e.to_string())?
                            };
                            let p = self.frames.last_mut().ok_or("key outside object")?;
                            p.key = Some(value);
                            if matches!(self.shape(), Shape::Skip) {
                                self.frames.last_mut().ok_or("key frame")?.key =
                                    Some(String::new());
                            }
                            self.frames.last_mut().ok_or("key frame")?.state = 1;
                            return Ok(None);
                        }
                        let value = if keep {
                            serde_json::from_slice(&raw).map_err(|e| e.to_string())?
                        } else {
                            Value::Null
                        };
                        return self.end_value(value);
                    }
                    self.token = Some(Token::String {
                        key,
                        shape,
                        raw,
                        chars,
                        overflow,
                    });
                    return Ok(None);
                }
                Token::Atom {
                    shape,
                    mut raw,
                    mut lex,
                    mut overflow,
                } => {
                    if !b.is_ascii_whitespace() && !matches!(b, b',' | b'}' | b']') {
                        lex.byte(b)?;
                        if !matches!(shape, Shape::Skip) && !overflow {
                            raw.push(b);
                            if raw.len() > 128 {
                                raw.clear();
                                overflow = true;
                            }
                        }
                        self.token = Some(Token::Atom {
                            shape,
                            raw,
                            lex,
                            overflow,
                        });
                        return Ok(None);
                    }
                    lex.finish()?;
                    let value = if matches!(shape, Shape::Skip) {
                        Value::Null
                    } else if overflow {
                        // Selected numeric fields are i64 identities. Other selected fields
                        // require strings/bools. A number this long is neither: do not invent
                        // a replacement scalar or retain an unbounded invalid value.
                        return Err(
                            "selected event scalar is not a supported integer/string/bool".into(),
                        );
                    } else {
                        serde_json::from_slice(&raw).map_err(|e| e.to_string())?
                    };
                    self.pos -= 1;
                    let member = self.end_value(value)?;
                    if member.is_some() {
                        return Ok(member);
                    }
                    self.pos += 1;
                }
            }
        }
        if b.is_ascii_whitespace() {
            return Ok(None);
        }
        if self.done {
            return Err("trailing JSON data".into());
        }
        if let Some(p) = self.frames.last_mut() {
            if p.object {
                if matches!(p.state, 0 | 4) {
                    if b == b'}' && p.state == 0 {
                        let p = self.frames.pop().ok_or("object")?;
                        return self.end_value(p.value);
                    }
                    if b != b'"' {
                        return Err("object key expected".into());
                    }
                    self.token = Some(Token::String {
                        key: true,
                        shape: Shape::Scalar,
                        raw: vec![b],
                        chars: Chars::Plain,
                        overflow: false,
                    });
                    return Ok(None);
                }
                if p.state == 1 {
                    if b != b':' {
                        return Err("colon expected".into());
                    }
                    p.state = 2;
                    return Ok(None);
                }
                if p.state == 3 {
                    if b == b',' {
                        p.state = 4;
                        return Ok(None);
                    }
                    if b == b'}' {
                        let p = self.frames.pop().ok_or("object")?;
                        return self.end_value(p.value);
                    }
                    return Err("object delimiter expected".into());
                }
            } else {
                if b == b']' && matches!(p.state, 0 | 1) {
                    let p = self.frames.pop().ok_or("array")?;
                    return self.end_value(p.value);
                }
                if p.state == 1 {
                    if b != b',' {
                        return Err("array delimiter expected".into());
                    }
                    p.state = 2;
                    return Ok(None);
                }
            }
        }
        if !self.wants_value() {
            return Err("value not expected".into());
        }
        let mut shape = self.shape();
        match b {
            b'{' | b'[' => {
                if self.frames.len() >= 128 {
                    return Err("JSON recursion limit exceeded".into());
                }
                if self.frames.is_empty() && b != b'{' {
                    return Err("event payload must be an object".into());
                }
                if b == b'[' && matches!(shape, Shape::Verifiers) {
                    shape = Shape::Fanout("tasks".into());
                }
                if b == b'{' && matches!(shape, Shape::Fanout(_)) {
                    shape = Shape::Skip;
                }
                self.frames.push(Frame {
                    object: b == b'{',
                    state: 0,
                    shape,
                    key: None,
                    value: if b == b'{' {
                        Value::Object(Map::new())
                    } else {
                        Value::Array(Vec::new())
                    },
                });
            }
            b'"' => {
                self.token = Some(Token::String {
                    key: false,
                    shape,
                    raw: vec![b],
                    chars: Chars::Plain,
                    overflow: false,
                })
            }
            b'-' | b'0'..=b'9' | b't' | b'f' | b'n' => {
                self.token = Some(Token::Atom {
                    shape,
                    raw: vec![b],
                    lex: Atom::new(b)?,
                    overflow: false,
                })
            }
            _ => return Err("JSON value expected".into()),
        }
        Ok(None)
    }
    pub fn array_start(&self) -> Option<&str> {
        self.frames
            .last()
            .filter(|f| !f.object && f.state == 0)
            .and_then(|f| {
                if let Shape::Fanout(field) = &f.shape {
                    Some(field.as_str())
                } else {
                    None
                }
            })
    }
    pub fn in_array(&self, field: &str) -> bool {
        self.frames
            .iter()
            .any(|f| matches!(&f.shape,Shape::Fanout(fld) if fld==field))
    }
    pub fn finish(&self) -> Result<(), String> {
        if self.done && self.frames.is_empty() && self.token.is_none() {
            Ok(())
        } else {
            Err("truncated JSON source".into())
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
enum Atom {
    Sign,
    Zero,
    Int,
    Dot,
    Frac,
    Exp,
    ExpSign,
    ExpDigits,
    Literal { kind: u8, used: usize },
}
impl Atom {
    fn new(b: u8) -> Result<Self, String> {
        Ok(match b {
            b'-' => Self::Sign,
            b'0' => Self::Zero,
            b'1'..=b'9' => Self::Int,
            b't' => Self::Literal { kind: 0, used: 1 },
            b'f' => Self::Literal { kind: 1, used: 1 },
            b'n' => Self::Literal { kind: 2, used: 1 },
            _ => return Err("invalid JSON atom".into()),
        })
    }
    fn literal(kind: u8) -> &'static [u8] {
        match kind {
            0 => b"true",
            1 => b"false",
            _ => b"null",
        }
    }
    fn byte(&mut self, b: u8) -> Result<(), String> {
        *self = match *self {
            Self::Literal { kind, used } => {
                if Self::literal(kind).get(used) != Some(&b) {
                    return Err("invalid literal".into());
                }
                Self::Literal {
                    kind,
                    used: used + 1,
                }
            }
            Self::Sign => match b {
                b'0' => Self::Zero,
                b'1'..=b'9' => Self::Int,
                _ => return Err("digit after minus expected".into()),
            },
            Self::Zero => match b {
                b'.' => Self::Dot,
                b'e' | b'E' => Self::Exp,
                _ => return Err("invalid number after zero".into()),
            },
            Self::Int => match b {
                b'0'..=b'9' => Self::Int,
                b'.' => Self::Dot,
                b'e' | b'E' => Self::Exp,
                _ => return Err("invalid number".into()),
            },
            Self::Dot => match b {
                b'0'..=b'9' => Self::Frac,
                _ => return Err("fraction digit expected".into()),
            },
            Self::Frac => match b {
                b'0'..=b'9' => Self::Frac,
                b'e' | b'E' => Self::Exp,
                _ => return Err("invalid fraction".into()),
            },
            Self::Exp => match b {
                b'+' | b'-' => Self::ExpSign,
                b'0'..=b'9' => Self::ExpDigits,
                _ => return Err("exponent expected".into()),
            },
            Self::ExpSign | Self::ExpDigits => match b {
                b'0'..=b'9' => Self::ExpDigits,
                _ => return Err("invalid exponent".into()),
            },
        };
        Ok(())
    }
    fn finish(&self) -> Result<(), String> {
        match *self {
            Self::Zero | Self::Int | Self::Frac | Self::ExpDigits => Ok(()),
            Self::Literal { kind, used } if used == Self::literal(kind).len() => Ok(()),
            _ => Err("incomplete JSON atom".into()),
        }
    }
}

fn string_byte(state: &mut Chars, b: u8) -> Result<bool, String> {
    *state = match *state {
        Chars::Plain => match b {
            b'"' => return Ok(true),
            b'\\' => Chars::Escape,
            0..=31 => return Err("control in string".into()),
            32..=127 => Chars::Plain,
            0xc2..=0xdf => Chars::Utf8 {
                left: 1,
                min: 0x80,
                max: 0xbf,
            },
            0xe0 => Chars::Utf8 {
                left: 2,
                min: 0xa0,
                max: 0xbf,
            },
            0xe1..=0xec | 0xee..=0xef => Chars::Utf8 {
                left: 2,
                min: 0x80,
                max: 0xbf,
            },
            0xed => Chars::Utf8 {
                left: 2,
                min: 0x80,
                max: 0x9f,
            },
            0xf0 => Chars::Utf8 {
                left: 3,
                min: 0x90,
                max: 0xbf,
            },
            0xf1..=0xf3 => Chars::Utf8 {
                left: 3,
                min: 0x80,
                max: 0xbf,
            },
            0xf4 => Chars::Utf8 {
                left: 3,
                min: 0x80,
                max: 0x8f,
            },
            _ => return Err("invalid UTF-8 lead".into()),
        },
        Chars::Escape => match b {
            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => Chars::Plain,
            b'u' => Chars::Hex { left: 4, value: 0 },
            _ => return Err("invalid escape".into()),
        },
        Chars::Hex { left, value } => {
            let value = value * 16 + hex(b)?;
            if left > 1 {
                Chars::Hex {
                    left: left - 1,
                    value,
                }
            } else if (0xd800..=0xdbff).contains(&value) {
                Chars::LowSlash
            } else if (0xdc00..=0xdfff).contains(&value) {
                return Err("unpaired low surrogate".into());
            } else {
                Chars::Plain
            }
        }
        Chars::LowSlash => {
            if b != b'\\' {
                return Err("missing low surrogate".into());
            }
            Chars::LowU
        }
        Chars::LowU => {
            if b != b'u' {
                return Err("missing low surrogate escape".into());
            }
            Chars::LowHex { left: 4, value: 0 }
        }
        Chars::LowHex { left, value } => {
            let value = value * 16 + hex(b)?;
            if left > 1 {
                Chars::LowHex {
                    left: left - 1,
                    value,
                }
            } else {
                if !(0xdc00..=0xdfff).contains(&value) {
                    return Err("invalid low surrogate".into());
                }
                Chars::Plain
            }
        }
        Chars::Utf8 { left, min, max } => {
            if b < min || b > max {
                return Err("invalid UTF-8 continuation".into());
            }
            if left == 1 {
                Chars::Plain
            } else {
                Chars::Utf8 {
                    left: left - 1,
                    min: 0x80,
                    max: 0xbf,
                }
            }
        }
    };
    Ok(false)
}
fn hex(b: u8) -> Result<u16, String> {
    match b {
        b'0'..=b'9' => Ok((b - b'0') as u16),
        b'a'..=b'f' => Ok((b - b'a' + 10) as u16),
        b'A'..=b'F' => Ok((b - b'A' + 10) as u16),
        _ => Err("invalid Unicode escape".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn decode(kind: &str, source: &[u8], restart: bool) -> Result<(Value, Vec<Value>), String> {
        let mut parser = Parser::new(kind);
        let mut members = Vec::new();
        while parser.pos < (source.len() as u64) {
            let old = parser.pos;
            let member = parser.feed(source[old as usize])?;
            if let Some(m) = member {
                members.push(m.value)
            } else if parser.pos == old {
                return Err("no progress".into());
            }
            if restart {
                parser = serde_json::from_slice(
                    &serde_json::to_vec(&parser).map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
            }
        }
        parser.finish()?;
        Ok((parser.header, members))
    }
    #[test]
    fn test_064_01_cr044_stream_cursor_preserves_every_byte_boundary() -> Result<(), String> {
        let source=br#" {"tasks":[{"task_id":"t\u4e2d\ud83d\ude03","state":"READY","text":"ignored\\text"},{"task_id":"b","state":"PENDING"}],"ignored":{"number":-12.3e+4,"null":null,"list":[true,false]},"input_id":"i"} "#;
        let (header, members) = decode("plan.imported", source, true)?;
        assert_eq!(header, serde_json::json!({"tasks":[],"input_id":"i"}));
        assert_eq!(
            members,
            vec![
                serde_json::json!({"task_id":"t中😃","state":"READY"}),
                serde_json::json!({"task_id":"b","state":"PENDING"})
            ]
        );
        assert_eq!(decode("plan.imported", source, false)?, (header, members));
        Ok(())
    }
    #[test]
    fn s5_impl5_h13_stream_preserves_tuples_at_every_restart_boundary() -> Result<(), String> {
        let source = br#"{"role":"developer","role_epoch":9,"from":{"session_id":"s\u4e2d","role_epoch":7,"ignored":{"text":"unused"}},"to":{"session_id":"other","role_epoch":9}}"#;
        let expected = serde_json::json!({"role":"developer","role_epoch":9,
            "from":{"session_id":"s中","role_epoch":7},
            "to":{"session_id":"other","role_epoch":9}});
        for restart in [false, true] {
            let (header, members) = decode("handoff.prepared", source, restart)?;
            assert_eq!(header, expected);
            assert!(
                members.is_empty(),
                "H13 tuples are fixed identities, not fanout"
            );
        }
        let source = format!(
            "{{\"from\":{{\"ignored\":\"{}\",\"session_id\":\"real\",\"role_epoch\":7}},\"to\":null}}",
            "x".repeat(2 << 20)
        );
        let mut parser = Parser::new("handoff.prepared");
        while parser.pos < source.len() as u64 {
            parser.feed(source.as_bytes()[parser.pos as usize])?;
            if parser.pos.is_multiple_of(4096) {
                let checkpoint = serde_json::to_vec(&parser).map_err(|e| e.to_string())?;
                assert!(
                    checkpoint.len() < 2048,
                    "unknown tuple fields must stay bounded"
                );
                parser = serde_json::from_slice(&checkpoint).map_err(|e| e.to_string())?;
            }
        }
        parser.finish()?;
        assert_eq!(
            parser.header,
            serde_json::json!({"from":{"session_id":"real","role_epoch":7},"to":null})
        );
        Ok(())
    }
    #[test]
    fn test_064_01_cr044_stream_validates_skipped_text_and_structure() {
        for source in [
            r#"{"text":"\uD800"}"#,
            r#"{"text":"\uDC00"}"#,
            r#"{"text":"\x"}"#,
            r#"{"items":[1,]}"#,
            r#"{"items":{"x":1,}}"#,
            r#"{"x":01}"#,
            r#"{"x":falseX}"#,
            r#"{"text":"unterminated}"#,
            r#"{} {}"#,
        ] {
            assert!(serde_json::from_str::<Value>(source).is_err());
            assert!(
                decode("adapter.item", source.as_bytes(), true).is_err(),
                "{source}"
            );
        }
        let mut bad = b"{\"text\":\"".to_vec();
        bad.extend([0xf0, 0x80, 0x80, 0x80]);
        bad.extend(b"\"}");
        assert!(decode("adapter.item", &bad, true).is_err());
    }
    #[test]
    fn test_064_01_cr044_stream_does_not_retain_large_ignored_atoms() -> Result<(), String> {
        let source = format!(
            "{{\"text\":1e{},\"input_id\":\"real-id\"}}",
            "0".repeat(2 << 20)
        );
        let mut parser = Parser::new("adapter.item");
        while parser.pos < source.len() as u64 {
            parser.feed(source.as_bytes()[parser.pos as usize])?;
            if parser.pos.is_multiple_of(4096) {
                let checkpoint = serde_json::to_vec(&parser).map_err(|e| e.to_string())?;
                assert!(
                    checkpoint.len() < 1024,
                    "ignored atom must not become carried bytes"
                );
                parser = serde_json::from_slice(&checkpoint).map_err(|e| e.to_string())?;
            }
        }
        parser.finish()?;
        assert_eq!(parser.header, serde_json::json!({"input_id":"real-id"}));
        let invalid = format!("{{\"role_epoch\":{}}}", "1".repeat(512));
        assert!(decode("adapter.item", invalid.as_bytes(), false).is_err());
        Ok(())
    }

    #[test]
    fn cr046_rev2_backfill_header_keeps_baseline_fields() -> Result<(), Box<dyn std::error::Error>>
    {
        use serde_json::json;
        for (kind, payload) in [
            (
                "candidate.frozen",
                json!({"candidate_id":"c2","superseded":["c1"]}),
            ),
            (
                "candidate.stale",
                json!({"candidate_id":"c1","reason":"evidence_unrecoverable"}),
            ),
            (
                "evidence.recorded",
                json!({"evidence_id":"e1","outcome":"INVALID","deferred_rows":false}),
            ),
            ("run.baseline_process_ended", json!({"process":"p1"})),
            ("public.activity", json!({"current":false})),
            ("public.usage", json!({"current":0.0})),
        ] {
            for checkpoint in [false, true] {
                let (header, members) = decode(kind, payload.to_string().as_bytes(), checkpoint)?;
                assert_eq!(header, payload, "{kind} checkpoint={checkpoint}");
                assert!(
                    members.is_empty(),
                    "baseline scalar/header fields must not fan out"
                );
            }
        }
        Ok(())
    }
}
