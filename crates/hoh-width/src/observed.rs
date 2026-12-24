//! Loading the canonical observation tables and deriving per-case results using the shared
//! `classify` predicates (CR-028 §4 rule 2, CR-048 decisions 1 and 2). No width oracle lives here.

use super::classify::{
    CANONICAL_CASES, Case, CaseResults, Cell, Observation, Pane, RULER, Screen, Stage, by_position,
    classify_cases, live_differs,
};
use super::{Measure, PathTable, Range, TableError, TerminalPath};
use alloc::borrow::ToOwned;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use serde_json::{Map, Value};

struct Input {
    schema_version: String,
    platform: String,
    path: String,
    repetitions: u16,
    raw_file: String,
    raw_key: String,
    observations: Vec<Observation>,
    ranges: Vec<InputRange>,
    sequences: Vec<InputSequence>,
}

fn check_cases(cases: &[Case]) -> Result<(), TableError> {
    if cases.len() != CANONICAL_CASES.len()
        || cases
            .iter()
            .zip(CANONICAL_CASES)
            .any(|(case, (start, copies))| case.start != start || case.copies != copies)
    {
        return Err(invalid("missing or invalid measurement cases"));
    }
    Ok(())
}

struct InputRange {
    first: u32,
    last: u32,
    observation: usize,
}

struct InputSequence {
    item: Vec<u32>,
    observation: usize,
}

/// Whether every case's `before_ruler` and `after_ruler` stages carry the layer snapshots
/// required for `path`: `direct` requires none; `ssh` requires DSR; `tmux` and `ssh-tmux`
/// require both `pane` and DSR (CR-048 decision 2, T07S4B1-101 / M4T07S4A-402).
fn has_required_layers(path: TerminalPath, cases: &[Case]) -> bool {
    let (need_pane, need_dsr) = match path {
        TerminalPath::Direct => (false, false),
        TerminalPath::Ssh => (false, true),
        TerminalPath::Tmux | TerminalPath::SshTmux => (true, true),
    };
    cases.iter().all(|case| {
        [&case.before_ruler, &case.after_ruler]
            .into_iter()
            .all(|stage| (!need_pane || stage.pane.is_some()) && (!need_dsr || stage.dsr.is_some()))
    })
}

/// A position holds one cell: a screen that names it twice says nothing certain about it.
fn check_positions(cases: &[Case]) -> Result<(), TableError> {
    for case in cases {
        for stage in [&case.before_ruler, &case.after_ruler] {
            for screen in [Some(&stage.outer), stage.live.as_ref()]
                .into_iter()
                .flatten()
            {
                if by_position(screen).len() != screen.cells.len() {
                    return Err(invalid("a screen has one cell position twice"));
                }
            }
        }
    }
    Ok(())
}

/// A `live` screen stands only where tmux drew into a pane, and only where it is another one than `outer`: a stage has
/// one spelling (DC-T07S4B2-STEP2 Amendment 7, L2).
fn check_live(path: TerminalPath, cases: &[Case]) -> Result<(), TableError> {
    let has_pane = matches!(path, TerminalPath::Tmux | TerminalPath::SshTmux);
    for case in cases {
        for stage in [&case.before_ruler, &case.after_ruler] {
            let Some(live) = &stage.live else { continue };
            let Some(pane) = stage.pane.as_ref().filter(|_| has_pane) else {
                return Err(invalid("live outer screen on a path without a pane"));
            };
            if !live_differs(live, &stage.outer, pane) {
                return Err(invalid("live outer screen is the same as the outer one"));
            }
        }
    }
    Ok(())
}

fn invalid(reason: &str) -> TableError {
    TableError::InvalidMeasurements(reason.to_owned())
}

/// Metadata precomputed once per deduplicated observation entry in a canonical table.
struct PreparedObservation {
    observation: Observation,
    has_required_layers: bool,
    reason_set: BTreeSet<String>,
    /// Code points that are compared by literal value inside `classify_cases` (`' '`, `'L'`, ruler
    /// digits, or any positive scalar token present in the observation's snapshots). Any two
    /// scalars outside this set behave identically under `classify_cases`.
    sensitive: BTreeSet<u32>,
    /// Cached result for any single-scalar item outside `sensitive`.
    generic_single: Option<Measure>,
    /// Cached results for multi-scalar sequences of distinct non-sensitive scalars, keyed by length.
    generic_seq: BTreeMap<usize, Measure>,
}

impl PreparedObservation {
    fn new(path: TerminalPath, observation: Observation) -> Result<Self, TableError> {
        check_cases(&observation.cases)?;
        check_positions(&observation.cases)?;
        check_live(path, &observation.cases)?;
        match (observation.cells, observation.unsafe_reasons.is_empty()) {
            (Some(cells), true) if cells > 0 => {}
            (None, false) if observation.unsafe_reasons.iter().all(|s| !s.is_empty()) => {}
            _ => return Err(invalid("inconsistent safe measurement or Unsafe reason")),
        }
        let has_required_layers = has_required_layers(path, &observation.cases);
        let reason_set: BTreeSet<String> = observation.unsafe_reasons.iter().cloned().collect();
        let mut sensitive = BTreeSet::new();
        sensitive.insert(u32::from(' '));
        sensitive.insert(u32::from('L'));
        for ch in RULER.chars() {
            sensitive.insert(u32::from(ch));
        }
        for case in &observation.cases {
            for stage in [&case.before_ruler, &case.after_ruler] {
                for cell in &stage.outer.cells {
                    for &token in &cell.2 {
                        if let Ok(cp) = u32::try_from(token) {
                            sensitive.insert(cp);
                        }
                    }
                }
                if let Some(pane) = &stage.pane {
                    for row in &pane.rows {
                        for &token in row {
                            if let Ok(cp) = u32::try_from(token) {
                                sensitive.insert(cp);
                            }
                        }
                    }
                }
            }
        }
        Ok(Self {
            observation,
            has_required_layers,
            reason_set,
            sensitive,
            generic_single: None,
            generic_seq: BTreeMap::new(),
        })
    }

    /// Derive the `Measure` (with per-case `CaseResults` when snapshots match) for `item`.
    /// If required per-path layer snapshots are missing, snapshots fail to decode, or the union
    /// of per-case reasons differs from the table's merged `unsafe_reasons` (or `cells` disagrees),
    /// no per-case result is kept and the item is treated as plain `Measure::Unsafe` (CR-048
    /// decision 2).
    fn classify_item(&self, item: &[u32]) -> Measure {
        if !self.has_required_layers {
            return Measure::Unsafe;
        }
        let Ok(classified) = classify_cases(&self.observation.cases, item) else {
            return Measure::Unsafe;
        };
        if classified.cases.len() != 4 {
            return Measure::Unsafe;
        }
        let mut iter = classified.cases.into_iter();
        let (Some(start), Some(non_zero), Some(concatenation), Some(last_column)) =
            (iter.next(), iter.next(), iter.next(), iter.next())
        else {
            return Measure::Unsafe;
        };
        let case_results = CaseResults {
            start,
            non_zero,
            concatenation,
            last_column,
        };
        finalize_case_results(
            case_results,
            classified.cells,
            self.observation.cells,
            &self.reason_set,
        )
    }

    fn measure_generic_single(&mut self, sample: u32) -> Measure {
        if let Some(cached) = &self.generic_single {
            return cached.clone();
        }
        let computed = self.classify_item(&[sample]);
        self.generic_single = Some(computed.clone());
        computed
    }

    fn measure_sequence(&mut self, item: &[u32]) -> Measure {
        // Distinct scalars outside `sensitive` are isomorphic under `classify_cases`.
        let mut distinct_non_sensitive = true;
        for (idx, &cp) in item.iter().enumerate() {
            if self.sensitive.contains(&cp) || item[..idx].contains(&cp) {
                distinct_non_sensitive = false;
                break;
            }
        }
        if distinct_non_sensitive {
            if let Some(cached) = self.generic_seq.get(&item.len()) {
                return cached.clone();
            }
            let computed = self.classify_item(item);
            self.generic_seq.insert(item.len(), computed.clone());
            return computed;
        }
        self.classify_item(item)
    }
}

fn push_range(ranges: &mut Vec<Range>, first: u32, last: u32, measure: Measure) {
    match ranges.last_mut() {
        Some(prev) if prev.last + 1 == first && prev.measure == measure => prev.last = last,
        _ => ranges.push(Range {
            first,
            last,
            measure,
        }),
    }
}

enum DupError {
    Duplicate,
    Malformed,
    /// Nesting deeper than `serde_json`'s own limit (128 enters, then refuse).
    Depth,
}

/// Structural walk of one JSON value. Object keys are recorded per object, before any map
/// is built. A repeated key is `Duplicate`. Anything that is not JSON is `Malformed`, which
/// the caller ignores so the existing parser still reports malformed input.
struct DupParser<'a> {
    bytes: &'a [u8],
    index: usize,
    /// serde_json 1.0.157 starts `remaining_depth` at 128 and refuses the enter that hits 0.
    remaining_depth: u8,
}

impl<'a> DupParser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.index).copied()
    }

    fn consume(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn bump(&mut self, byte: u8) -> Result<(), DupError> {
        if self.consume(byte) {
            Ok(())
        } else {
            Err(DupError::Malformed)
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.index += 1;
        }
    }

    /// Count this container before any nested value is parsed. Matches serde_json's
    /// `check_recursion!`: decrement, then refuse when the budget is exhausted.
    fn enter(&mut self) -> Result<(), DupError> {
        self.remaining_depth = self.remaining_depth.checked_sub(1).ok_or(DupError::Depth)?;
        if self.remaining_depth == 0 {
            return Err(DupError::Depth);
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.remaining_depth = self.remaining_depth.saturating_add(1);
    }

    fn parse_value(&mut self) -> Result<(), DupError> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some(b't') => self.skip_literal(b"true"),
            Some(b'f') => self.skip_literal(b"false"),
            Some(b'n') => self.skip_literal(b"null"),
            Some(b'-' | b'0'..=b'9') => self.skip_number(),
            _ => Err(DupError::Malformed),
        }
    }

    fn parse_object(&mut self) -> Result<(), DupError> {
        self.enter()?;
        let result = self.parse_object_body();
        self.leave();
        result
    }

    fn parse_object_body(&mut self) -> Result<(), DupError> {
        self.bump(b'{')?;
        self.skip_ws();
        if self.consume(b'}') {
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        loop {
            let key = self.parse_string()?;
            if !seen.insert(key) {
                return Err(DupError::Duplicate);
            }
            self.skip_ws();
            self.bump(b':')?;
            self.parse_value()?;
            self.skip_ws();
            if self.consume(b'}') {
                return Ok(());
            }
            self.bump(b',')?;
            self.skip_ws();
        }
    }

    fn parse_array(&mut self) -> Result<(), DupError> {
        self.enter()?;
        let result = self.parse_array_body();
        self.leave();
        result
    }

    fn parse_array_body(&mut self) -> Result<(), DupError> {
        self.bump(b'[')?;
        self.skip_ws();
        if self.consume(b']') {
            return Ok(());
        }
        loop {
            self.parse_value()?;
            self.skip_ws();
            if self.consume(b']') {
                return Ok(());
            }
            self.bump(b',')?;
            self.skip_ws();
        }
    }

    fn parse_string(&mut self) -> Result<String, DupError> {
        self.bump(b'"')?;
        let mut out = Vec::new();
        loop {
            let byte = self.peek().ok_or(DupError::Malformed)?;
            self.index += 1;
            match byte {
                b'"' => {
                    return String::from_utf8(out).map_err(|_| DupError::Malformed);
                }
                b'\\' => self.push_escape(&mut out)?,
                c if c < 0x20 => return Err(DupError::Malformed),
                c => out.push(c),
            }
        }
    }

    fn push_escape(&mut self, out: &mut Vec<u8>) -> Result<(), DupError> {
        let esc = self.peek().ok_or(DupError::Malformed)?;
        self.index += 1;
        let byte = match esc {
            b'"' | b'\\' | b'/' => esc,
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'u' => {
                self.push_unicode(out)?;
                return Ok(());
            }
            _ => return Err(DupError::Malformed),
        };
        out.push(byte);
        Ok(())
    }

    fn push_unicode(&mut self, out: &mut Vec<u8>) -> Result<(), DupError> {
        let unit = self.read_hex4()?;
        let cp = if (0xD800..=0xDBFF).contains(&unit) {
            self.bump(b'\\')?;
            self.bump(b'u')?;
            let low = self.read_hex4()?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return Err(DupError::Malformed);
            }
            0x1_0000 + (((unit - 0xD800) << 10) | (low - 0xDC00))
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            return Err(DupError::Malformed);
        } else {
            unit
        };
        let ch = char::from_u32(cp).ok_or(DupError::Malformed)?;
        let mut buf = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        Ok(())
    }

    fn read_hex4(&mut self) -> Result<u32, DupError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let digit = self.peek().ok_or(DupError::Malformed)?;
            self.index += 1;
            let nibble = match digit {
                b'0'..=b'9' => digit - b'0',
                b'a'..=b'f' => digit - b'a' + 10,
                b'A'..=b'F' => digit - b'A' + 10,
                _ => return Err(DupError::Malformed),
            };
            value = (value << 4) | u32::from(nibble);
        }
        Ok(value)
    }

    fn skip_literal(&mut self, literal: &[u8]) -> Result<(), DupError> {
        if self
            .bytes
            .get(self.index..)
            .is_some_and(|rest| rest.starts_with(literal))
        {
            self.index += literal.len();
            Ok(())
        } else {
            Err(DupError::Malformed)
        }
    }

    fn skip_number(&mut self) -> Result<(), DupError> {
        if self.peek() == Some(b'-') {
            self.index += 1;
        }
        match self.peek() {
            Some(b'0') => self.index += 1,
            Some(b'1'..=b'9') => {
                self.index += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.index += 1;
                }
            }
            _ => return Err(DupError::Malformed),
        }
        if self.consume(b'.') {
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(DupError::Malformed);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.index += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.index += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.index += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(DupError::Malformed);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.index += 1;
            }
        }
        Ok(())
    }
}

/// Reject a repeated object key at every depth before `serde_json::Value` collapses it.
fn reject_duplicate_keys(bytes: &[u8]) -> Result<(), TableError> {
    let mut parser = DupParser {
        bytes,
        index: 0,
        remaining_depth: 128,
    };
    match parser.parse_value() {
        Err(DupError::Duplicate) => Err(invalid("duplicate field")),
        Err(DupError::Depth) => Err(invalid("recursion limit exceeded")),
        Ok(()) | Err(DupError::Malformed) => Ok(()),
    }
}

fn parse_input(bytes: &[u8]) -> Result<Input, TableError> {
    reject_duplicate_keys(bytes)?;
    let value: Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(err) if err.to_string().contains("recursion limit exceeded") => {
            return Err(invalid("recursion limit exceeded"));
        }
        Err(_) => return Err(invalid("malformed measurement json")),
    };
    let obj = expect_object(&value)?;
    deny_unknown(
        obj,
        &[
            "schema_version",
            "platform",
            "path",
            "repetitions",
            "raw_file",
            "raw_key",
            "observations",
            "ranges",
            "sequences",
        ],
    )?;
    Ok(Input {
        schema_version: expect_string(require(obj, "schema_version")?)?,
        platform: expect_string(require(obj, "platform")?)?,
        path: expect_string(require(obj, "path")?)?,
        repetitions: expect_u16(require(obj, "repetitions")?)?,
        raw_file: expect_string(require(obj, "raw_file")?)?,
        raw_key: expect_string(require(obj, "raw_key")?)?,
        observations: {
            let items = expect_array(require(obj, "observations")?)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(parse_observation(item)?);
            }
            out
        },
        ranges: {
            let items = expect_array(require(obj, "ranges")?)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(parse_range(item)?);
            }
            out
        },
        sequences: {
            let items = expect_array(require(obj, "sequences")?)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(parse_sequence(item)?);
            }
            out
        },
    })
}

fn require<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a Value, TableError> {
    obj.get(key).ok_or_else(|| invalid("missing field"))
}

fn deny_unknown(obj: &Map<String, Value>, keys: &[&str]) -> Result<(), TableError> {
    for key in obj.keys() {
        if !keys.contains(&key.as_str()) {
            return Err(invalid("unknown field"));
        }
    }
    Ok(())
}

fn expect_object(value: &Value) -> Result<&Map<String, Value>, TableError> {
    value
        .as_object()
        .ok_or_else(|| invalid("malformed measurement json"))
}

fn expect_array(value: &Value) -> Result<&Vec<Value>, TableError> {
    value
        .as_array()
        .ok_or_else(|| invalid("malformed measurement json"))
}

fn expect_string(value: &Value) -> Result<String, TableError> {
    match value.as_str() {
        Some(text) => Ok(text.to_owned()),
        None => Err(invalid("malformed measurement json")),
    }
}

fn expect_u16(value: &Value) -> Result<u16, TableError> {
    let number = value
        .as_u64()
        .ok_or_else(|| invalid("malformed measurement json"))?;
    u16::try_from(number).map_err(|_| invalid("malformed measurement json"))
}

fn expect_u32(value: &Value) -> Result<u32, TableError> {
    let number = value
        .as_u64()
        .ok_or_else(|| invalid("malformed measurement json"))?;
    u32::try_from(number).map_err(|_| invalid("malformed measurement json"))
}

fn expect_usize(value: &Value) -> Result<usize, TableError> {
    let number = value
        .as_u64()
        .ok_or_else(|| invalid("malformed measurement json"))?;
    usize::try_from(number).map_err(|_| invalid("malformed measurement json"))
}

fn expect_i64(value: &Value) -> Result<i64, TableError> {
    value
        .as_i64()
        .ok_or_else(|| invalid("malformed measurement json"))
}

fn expect_bool(value: &Value) -> Result<bool, TableError> {
    value
        .as_bool()
        .ok_or_else(|| invalid("malformed measurement json"))
}

fn expect_pair(value: &Value) -> Result<[u16; 2], TableError> {
    let items = expect_array(value)?;
    if items.len() != 2 {
        return Err(invalid("malformed measurement json"));
    }
    Ok([expect_u16(&items[0])?, expect_u16(&items[1])?])
}

fn expect_opt_pair(value: &Value) -> Result<Option<[u16; 2]>, TableError> {
    if value.is_null() {
        Ok(None)
    } else {
        Ok(Some(expect_pair(value)?))
    }
}

fn parse_i64_row(value: &Value) -> Result<Vec<i64>, TableError> {
    let items = expect_array(value)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(expect_i64(item)?);
    }
    Ok(out)
}

fn parse_cell(value: &Value) -> Result<Cell, TableError> {
    let items = expect_array(value)?;
    if items.len() != 5 {
        return Err(invalid("malformed measurement json"));
    }
    Ok(Cell(
        expect_u16(&items[0])?,
        expect_u16(&items[1])?,
        parse_i64_row(&items[2])?,
        expect_bool(&items[3])?,
        expect_bool(&items[4])?,
    ))
}

fn parse_screen(value: &Value) -> Result<Screen, TableError> {
    let obj = expect_object(value)?;
    deny_unknown(obj, &["cursor", "cells"])?;
    let cells_v = expect_array(require(obj, "cells")?)?;
    let mut cells = Vec::with_capacity(cells_v.len());
    for cell in cells_v {
        cells.push(parse_cell(cell)?);
    }
    Ok(Screen {
        cursor: expect_pair(require(obj, "cursor")?)?,
        cells,
    })
}

fn parse_pane(value: &Value) -> Result<Pane, TableError> {
    let obj = expect_object(value)?;
    deny_unknown(obj, &["origin", "cursor", "rows"])?;
    let rows_v = expect_array(require(obj, "rows")?)?;
    let mut rows = Vec::with_capacity(rows_v.len());
    for row in rows_v {
        rows.push(parse_i64_row(row)?);
    }
    Ok(Pane {
        origin: expect_pair(require(obj, "origin")?)?,
        cursor: expect_pair(require(obj, "cursor")?)?,
        rows,
    })
}

fn parse_stage(value: &Value) -> Result<Stage, TableError> {
    let obj = expect_object(value)?;
    deny_unknown(obj, &["outer", "live", "pane", "dsr"])?;
    let pane = match require(obj, "pane")? {
        Value::Null => None,
        other => Some(parse_pane(other)?),
    };
    Ok(Stage {
        outer: parse_screen(require(obj, "outer")?)?,
        live: obj.get("live").map(parse_screen).transpose()?,
        pane,
        dsr: expect_opt_pair(require(obj, "dsr")?)?,
    })
}

fn parse_case(value: &Value) -> Result<Case, TableError> {
    let obj = expect_object(value)?;
    deny_unknown(obj, &["start", "copies", "before_ruler", "after_ruler"])?;
    Ok(Case {
        start: expect_pair(require(obj, "start")?)?,
        copies: expect_u16(require(obj, "copies")?)?,
        before_ruler: parse_stage(require(obj, "before_ruler")?)?,
        after_ruler: parse_stage(require(obj, "after_ruler")?)?,
    })
}

fn parse_observation(value: &Value) -> Result<Observation, TableError> {
    let obj = expect_object(value)?;
    deny_unknown(obj, &["cells", "unsafe_reasons", "cases"])?;
    let cells = match require(obj, "cells")? {
        Value::Null => None,
        other => Some(expect_u16(other)?),
    };
    let reasons_v = expect_array(require(obj, "unsafe_reasons")?)?;
    let mut unsafe_reasons = Vec::with_capacity(reasons_v.len());
    for reason in reasons_v {
        unsafe_reasons.push(expect_string(reason)?);
    }
    let cases_v = expect_array(require(obj, "cases")?)?;
    let mut cases = Vec::with_capacity(cases_v.len());
    for case in cases_v {
        cases.push(parse_case(case)?);
    }
    Ok(Observation {
        cells,
        unsafe_reasons,
        cases,
    })
}

fn parse_range(value: &Value) -> Result<InputRange, TableError> {
    let obj = expect_object(value)?;
    deny_unknown(obj, &["first", "last", "observation"])?;
    Ok(InputRange {
        first: expect_u32(require(obj, "first")?)?,
        last: expect_u32(require(obj, "last")?)?,
        observation: expect_usize(require(obj, "observation")?)?,
    })
}

fn parse_sequence(value: &Value) -> Result<InputSequence, TableError> {
    let obj = expect_object(value)?;
    deny_unknown(obj, &["item", "observation"])?;
    Ok(InputSequence {
        item: {
            let items = expect_array(require(obj, "item")?)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(expect_u32(item)?);
            }
            out
        },
        observation: expect_usize(require(obj, "observation")?)?,
    })
}

impl PathTable {
    /// Load a canonical S4a table, keeping every validation check and deriving per-case results
    /// from the recorded per-case snapshots with the shared `classify` predicates (CR-048 decision 2).
    pub fn from_measurements_json(bytes: &[u8]) -> Result<Self, TableError> {
        let input = parse_input(bytes)?;
        if input.schema_version != "1.0" || input.platform.is_empty() {
            return Err(invalid("invalid table identity"));
        }
        if input.repetitions < 2
            || input.raw_file != format!("raw/{}.jsonl.gz", input.path)
            || input.raw_key.trim().is_empty()
        {
            return Err(invalid("missing repetitions or raw record reference"));
        }
        if input.ranges.is_empty() && input.sequences.is_empty() {
            return Err(invalid("empty measurement table"));
        }
        let path = match input.path.as_str() {
            "direct" => TerminalPath::Direct,
            "ssh" => TerminalPath::Ssh,
            "tmux" => TerminalPath::Tmux,
            "ssh-tmux" => TerminalPath::SshTmux,
            _ => return Err(invalid("unknown terminal path")),
        };
        let mut observations = Vec::with_capacity(input.observations.len());
        for obs in input.observations {
            observations.push(PreparedObservation::new(path, obs)?);
        }
        let mut used = BTreeSet::new();

        // Check raw input ranges for ordering and scalar validity before splitting around sensitive scalars.
        let mut raw_ranges = Vec::with_capacity(input.ranges.len());
        for r in &input.ranges {
            if r.observation >= observations.len() {
                return Err(invalid("unknown observation reference"));
            }
            raw_ranges.push(Range {
                first: r.first,
                last: r.last,
                measure: Measure::Unsafe,
            });
        }
        super::check(&raw_ranges)?;

        let mut ranges = Vec::with_capacity(input.ranges.len());
        for r in input.ranges {
            used.insert(r.observation);
            let obs = observations
                .get_mut(r.observation)
                .ok_or_else(|| invalid("unknown observation reference"))?;
            let splits: Vec<u32> = obs.sensitive.range(r.first..=r.last).copied().collect();
            let mut cursor = r.first;
            for &special in &splits {
                if cursor < special {
                    let m = obs.measure_generic_single(cursor);
                    push_range(&mut ranges, cursor, special - 1, m);
                }
                let m = obs.classify_item(&[special]);
                push_range(&mut ranges, special, special, m);
                cursor = special.saturating_add(1);
                if special == r.last {
                    break;
                }
            }
            if cursor <= r.last && (splits.last().copied() != Some(r.last)) {
                let m = obs.measure_generic_single(cursor);
                push_range(&mut ranges, cursor, r.last, m);
            }
        }
        super::check(&ranges)?;

        let mut sequences = BTreeMap::new();
        for sequence in input.sequences {
            if sequence.item.len() < 2 {
                return Err(invalid("sequence has fewer than two code points"));
            }
            let text = sequence
                .item
                .iter()
                .map(|&cp| char::from_u32(cp).ok_or(TableError::NotAScalar { at: cp }))
                .collect::<Result<String, _>>()?;
            used.insert(sequence.observation);
            let obs = observations
                .get_mut(sequence.observation)
                .ok_or_else(|| invalid("unknown observation reference"))?;
            let measure = obs.measure_sequence(&sequence.item);
            if sequences.insert(text, measure).is_some() {
                return Err(invalid("duplicate sequence"));
            }
        }
        if used.len() != observations.len() {
            return Err(invalid("unreferenced observation"));
        }
        Ok(Self {
            platform: input.platform,
            path,
            ranges,
            sequences,
        })
    }
}

// `pub(crate)` for the client tests that live outside this module (see `build_intersection`).
pub(crate) fn finalize_case_results(
    case_results: CaseResults,
    classified_cells: Option<u16>,
    table_cells: Option<u16>,
    table_reasons: &BTreeSet<String>,
) -> Measure {
    if !case_results.is_well_formed()
        || classified_cells != table_cells
        || case_results.union_reasons() != *table_reasons
    {
        return Measure::Unsafe;
    }
    match table_cells {
        Some(cells) if cells > 0 && !case_results.has_any_unsafe() => Measure::Cells(cells),
        None if case_results.has_any_unsafe() => Measure::UnsafeCases(Arc::new(case_results)),
        _ => Measure::Unsafe,
    }
}
