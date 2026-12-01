//! Actual terminal snapshots and the DSR responder. No width calculation lives here.
use crate::Result;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU16;

pub use hoh_terminal_width::{COLUMNS as COLS, ROWS, RULER};

#[derive(Debug, Default)]
pub struct Replies {
    pub bytes: Vec<u8>,
    pub dsr: u64,
    pub marker: u64,
}

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if i1.is_none() && i2.is_none() && c == 'n' && params == [&[6][..]] {
            let (row, col) = screen.cursor_position();
            self.bytes
                .extend_from_slice(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes());
            self.dsr += 1;
        }
        // A passthrough marker is only an output barrier; it supplies no cursor or cell values.
        if i1.is_none() && i2.is_none() && c == 'n' && params == [&[999][..]] {
            self.marker += 1;
        }
    }
}

pub fn parser() -> Result<vt100::Parser<Replies>> {
    Ok(vt100::Parser::new_with_callbacks(
        NonZeroU16::new(ROWS).ok_or("zero rows")?,
        NonZeroU16::new(COLS).ok_or("zero columns")?,
        0,
        Replies::default(),
    ))
}

/// Positive values are literal Unicode scalars; -1, -2, ... refer to the corresponding code point of the item.
/// This reversible substitution allows adjacent single-code-point measurements to share an observation template.
pub fn encode(text: &str, item: &[u32]) -> Vec<i64> {
    text.chars()
        .map(|c| {
            let cp = u32::from(c);
            item.iter()
                .position(|&i| i == cp)
                .map_or(i64::from(cp), |i| -(i as i64) - 1)
        })
        .collect()
}

pub fn decode(text: &[i64], item: &[u32]) -> Result<String> {
    text.iter()
        .map(|&token| {
            let cp = if token < 0 {
                *item
                    .get(usize::try_from(-token - 1)?)
                    .ok_or("invalid item reference")?
            } else {
                u32::try_from(token)?
            };
            char::from_u32(cp).ok_or_else(|| "invalid scalar".into())
        })
        .collect()
}

/// A real vt100 cell: row, column, its exact contents (reversibly encoded), wide and continuation flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell(pub u16, pub u16, pub Vec<i64>, pub bool, pub bool);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub cursor: [u16; 2],
    pub cells: Vec<Cell>,
}

pub fn screen(value: &vt100::Screen, item: &[u32]) -> Screen {
    let (row, col) = value.cursor_position();
    let mut cells = Vec::new();
    for r in 0..ROWS {
        for c in 0..COLS {
            if let Some(cell) = value.cell(r, c)
                && (cell.has_contents() || cell.is_wide_continuation())
            {
                cells.push(Cell(
                    r,
                    c,
                    encode(cell.contents(), item),
                    cell.is_wide(),
                    cell.is_wide_continuation(),
                ));
            }
        }
    }
    Screen {
        cursor: [row, col],
        cells,
    }
}

/// tmux's own grid, from capture-pane, not re-parsed with vt100. A capture row preserves the stored cell text;
/// the independent DSR and display-message cursors supply its measured span. No width library decodes its rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pane {
    pub origin: [u16; 2],
    pub cursor: [u16; 2],
    pub rows: Vec<Vec<i64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub outer: Screen,
    pub pane: Option<Pane>,
    pub dsr: Option<[u16; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub start: [u16; 2],
    pub copies: u16,
    pub before_ruler: Stage,
    pub after_ruler: Stage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    /// None is Unsafe. Numeric values only come from observed cursor differences and checked cells.
    pub cells: Option<u16>,
    pub unsafe_reasons: Vec<String>,
    pub cases: Vec<Case>,
}

pub fn text(item: &[u32]) -> Result<String> {
    item.iter()
        .map(|&cp| char::from_u32(cp).ok_or_else(|| "invalid corpus scalar".into()))
        .collect()
}

pub type Setup = ([u16; 2], u16, Vec<u8>);

pub fn setups(item: &[u32]) -> Result<Vec<Setup>> {
    let value = text(item)?;
    Ok([(0, 1), (5, 1), (5, 2), (COLS - 1, 1)]
        .into_iter()
        .map(|(col, copies)| {
            let mut bytes = b"\x1b[0m\x1b[?7h\x1b[2J\x1b[H".to_vec();
            // A left neighbour detects combining characters that consume or mutate a previous cell.
            if col > 0 {
                bytes.extend_from_slice(format!("\x1b[2;{col}HL").as_bytes());
            }
            bytes.extend_from_slice(format!("\x1b[2;{}H", col + 1).as_bytes());
            for _ in 0..copies {
                bytes.extend_from_slice(value.as_bytes());
            }
            ([1, col], copies, bytes)
        })
        .collect())
}

pub fn direct(item: &[u32]) -> Result<(Observation, Vec<Vec<u8>>)> {
    let mut parser = parser()?;
    let mut cases = Vec::new();
    let mut wire = Vec::new();
    for (start, copies, bytes) in setups(item)? {
        parser.process(&bytes);
        let before_ruler = Stage {
            outer: screen(parser.screen(), item),
            pane: None,
            dsr: None,
        };
        parser.process(RULER.as_bytes());
        let after_ruler = Stage {
            outer: screen(parser.screen(), item),
            pane: None,
            dsr: None,
        };
        cases.push(Case {
            start,
            copies,
            before_ruler,
            after_ruler,
        });
        wire.push(bytes);
        wire.push(RULER.as_bytes().to_vec());
    }
    Ok((classify(cases, item)?, wire))
}

fn position(cursor: [u16; 2]) -> i32 {
    i32::from(cursor[0]) * i32::from(COLS) + i32::from(cursor[1])
}

pub fn classify(cases: Vec<Case>, item: &[u32]) -> Result<Observation> {
    let mut reasons = std::collections::BTreeSet::new();
    let first = cases.first().ok_or("no measurement cases")?;
    let span = position(local_stage(&first.before_ruler).outer.cursor) - position(first.start);
    if span <= 0 {
        reasons.insert("zero-or-negative-span".to_owned());
    }
    let original = text(item)?;
    for (index, case) in cases.iter().enumerate() {
        let before = &case.before_ruler;
        let after = &case.after_ruler;
        for stage in [before, after] {
            if let Some(pane) = &stage.pane {
                let absolute = [
                    pane.cursor[0] + pane.origin[0],
                    pane.cursor[1] + pane.origin[1],
                ];
                let visible = |cursor: [u16; 2]| {
                    [
                        cursor[0],
                        cursor[1].min(pane.origin[1].saturating_add(COLS - 1)),
                    ]
                };
                if visible(stage.outer.cursor) != visible(absolute)
                    || stage.dsr != Some(pane.cursor)
                {
                    reasons.insert("layer-cursors-disagree".into());
                }
                // Compare the actual displayed row contents, including truncation or replacement by a wrapper.
                if pane.rows.len() != usize::from(ROWS) {
                    reasons.insert("layer-cells-disagree".into());
                }
                for (row, captured) in pane.rows.iter().enumerate() {
                    let line = outer_line(&stage.outer, row as u16, pane.origin, item)?;
                    if line.trim_end_matches(' ') != decode(captured, item)?.trim_end_matches(' ') {
                        reasons.insert("layer-cells-disagree".into());
                    }
                }
            } else if stage.dsr.is_some_and(|dsr| dsr != stage.outer.cursor) {
                reasons.insert("dsr-cursor-disagrees".into());
            }
        }
        // Geometry below is pane-relative. Keep the original absolute snapshots in the returned observation.
        let before = local_stage(before);
        let after = local_stage(after);
        let delta = position(logical_cursor(&before)) - position(case.start);
        if index < 3 {
            if delta != span * i32::from(case.copies) {
                reasons.insert("neighbour-dependent-span".into());
            }
        } else {
            // A wide head cannot fit in the last column: its observed gap adds exactly one cell.
            // A narrow head stays in that column. Neither geometry may change the measured span.
            let at_start = before
                .outer
                .cells
                .iter()
                .find(|cell| [cell.0, cell.1] == case.start);
            let wrapped_wide = at_start.is_none()
                && before
                    .outer
                    .cells
                    .iter()
                    .any(|cell| [cell.0, cell.1] == [case.start[0] + 1, 0] && cell.3);
            if !(at_start.is_some() || wrapped_wide) || delta != span + i32::from(wrapped_wide) {
                reasons.insert("last-column-span-drift".into());
            }
        }
        let end = position(logical_cursor(&before));
        let after_end = position(logical_cursor(&after));
        if after_end - end != RULER.len() as i32 {
            reasons.insert("ruler-cursor-drift".into());
        }
        // Cursor repositioning by a wrapper must not conceal cells beyond its claimed span.
        if before
            .outer
            .cells
            .iter()
            .any(|cell| position([cell.0, cell.1]) >= end)
        {
            reasons.insert("occupied-cells-exceed-span".into());
        }
        for stage in [&before, &after] {
            if stage.outer.cells.iter().any(|cell| {
                let at = position([cell.0, cell.1]);
                let start = position(case.start);
                at < start
                    && !(case.start[1] > 0
                        && at == start - 1
                        && !cell.3
                        && !cell.4
                        && decode(&cell.2, item).is_ok_and(|value| value == "L"))
            }) {
                reasons.insert("occupied-cells-before-start".into());
            }
        }
        let stored = segment(&before.outer, position(case.start), end, item)?;
        if stored != original.repeat(usize::from(case.copies)) {
            reasons.insert("input-not-preserved-in-cells".into());
        }
        if segment(&after.outer, position(case.start), after_end, item)?
            != format!("{}{RULER}", original.repeat(usize::from(case.copies)))
        {
            reasons.insert("ruler-overwrites-or-splits-input".into());
        }
        for (offset, expected) in RULER.chars().enumerate() {
            let at = end + offset as i32;
            let found = after
                .outer
                .cells
                .iter()
                .find(|cell| position([cell.0, cell.1]) == at);
            if !found.is_some_and(|cell| {
                !cell.3
                    && !cell.4
                    && decode(&cell.2, item).is_ok_and(|value| value == expected.to_string())
            }) {
                reasons.insert("ruler-cell-position-drift".into());
            }
        }
        if case.start[1] > 0 {
            let left = before
                .outer
                .cells
                .iter()
                .find(|cell| cell.0 == case.start[0] && cell.1 + 1 == case.start[1]);
            if !left.is_some_and(|cell| decode(&cell.2, item).is_ok_and(|value| value == "L")) {
                reasons.insert("left-neighbour-changed".into());
            }
        }
        // Every occupied head/continuation survives writing the ruler at the observed cursor.
        if before
            .outer
            .cells
            .iter()
            .any(|cell| !after.outer.cells.contains(cell))
        {
            reasons.insert("ruler-changes-input-cells".into());
        }
    }
    let cells = if reasons.is_empty() {
        Some(u16::try_from(span)?)
    } else {
        None
    };
    Ok(Observation {
        cells,
        unsafe_reasons: reasons.into_iter().collect(),
        cases,
    })
}

fn local_stage(stage: &Stage) -> std::borrow::Cow<'_, Stage> {
    let Some(pane) = &stage.pane else {
        return std::borrow::Cow::Borrowed(stage);
    };
    if pane.origin == [0, 0] {
        return std::borrow::Cow::Borrowed(stage);
    }
    let mut local = stage.clone();
    local.outer.cursor = [
        stage.outer.cursor[0].saturating_sub(pane.origin[0]),
        stage.outer.cursor[1].saturating_sub(pane.origin[1]),
    ];
    local.outer.cells.retain_mut(|cell| {
        let Some(row) = cell.0.checked_sub(pane.origin[0]) else {
            return false;
        };
        let Some(col) = cell.1.checked_sub(pane.origin[1]) else {
            return false;
        };
        cell.0 = row;
        cell.1 = col;
        row < ROWS && col < COLS
    });
    if let Some(pane) = &mut local.pane {
        pane.origin = [0, 0];
    }
    std::borrow::Cow::Owned(local)
}

fn logical_cursor(stage: &Stage) -> [u16; 2] {
    stage.pane.as_ref().map_or(stage.outer.cursor, |pane| {
        [
            pane.cursor[0] + pane.origin[0],
            pane.cursor[1] + pane.origin[1],
        ]
    })
}

fn segment(screen: &Screen, start: i32, end: i32, item: &[u32]) -> Result<String> {
    let mut result = String::new();
    for at in start..end {
        match screen
            .cells
            .iter()
            .find(|cell| position([cell.0, cell.1]) == at)
        {
            Some(cell) if cell.4 => {}
            Some(cell) => result.push_str(&decode(&cell.2, item)?),
            None => {
                // A two-cell head at the next row cannot fit in the preceding last column. This gap is
                // observed from actual cell flags, not inferred from a Unicode width function.
                let wrapped_wide = at % i32::from(COLS) == i32::from(COLS) - 1
                    && screen
                        .cells
                        .iter()
                        .any(|cell| position([cell.0, cell.1]) == at + 1 && cell.3);
                if !wrapped_wide {
                    result.push(' ');
                }
            }
        }
    }
    Ok(result)
}

fn outer_line(screen: &Screen, row: u16, origin: [u16; 2], item: &[u32]) -> Result<String> {
    let mut out = String::new();
    for col in 0..COLS {
        match screen.cells.iter().find(|c| {
            u32::from(c.0) == u32::from(row) + u32::from(origin[0])
                && u32::from(c.1) == u32::from(col) + u32::from(origin[1])
        }) {
            Some(cell) if cell.4 => {}
            Some(cell) => out.push_str(&decode(&cell.2, item)?),
            None => out.push(' '),
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn last_column_fault(item: u32, replacement: u32) {
        let (mut observation, _) = direct(&[item]).unwrap();
        assert!(observation.cells.is_some());
        let (other, _) = direct(&[replacement]).unwrap();
        // Both glyphs are encoded as -1, so this changes geometry, preserving the original text.
        observation.cases[3] = other.cases[3].clone();
        let actual = classify(observation.cases, &[item]).unwrap();
        assert_eq!(actual.cells, None, "last-column width drift was accepted");
        assert!(
            actual
                .unsafe_reasons
                .contains(&"last-column-span-drift".into())
        );
    }

    #[test]
    fn last_column_narrowing_is_unsafe() {
        last_column_fault(0x4e2d, 65);
    }

    #[test]
    fn last_column_widening_is_unsafe() {
        last_column_fault(65, 0x4e2d);
    }

    fn with_pane() -> Observation {
        let item = [65];
        let (mut observation, _) = direct(&item).unwrap();
        for case in &mut observation.cases {
            for stage in [&mut case.before_ruler, &mut case.after_ruler] {
                stage.dsr = Some(stage.outer.cursor);
                stage.pane = Some(Pane {
                    origin: [0, 0],
                    cursor: stage.outer.cursor,
                    rows: (0..ROWS)
                        .map(|r| {
                            encode(&outer_line(&stage.outer, r, [0, 0], &item).unwrap(), &item)
                        })
                        .collect(),
                });
            }
        }
        observation
    }

    fn incomplete_pane(rows: usize) {
        let mut observation = with_pane();
        // Remove trailing blank rows: checking only the rows that remain cannot detect this fault.
        observation.cases[0]
            .before_ruler
            .pane
            .as_mut()
            .unwrap()
            .rows
            .truncate(rows);
        let actual = classify(observation.cases, &[65]).unwrap();
        assert_eq!(actual.cells, None, "incomplete pane capture was accepted");
        assert!(
            actual
                .unsafe_reasons
                .contains(&"layer-cells-disagree".into())
        );
    }

    #[test]
    fn empty_pane_capture_is_unsafe() {
        incomplete_pane(0);
    }

    #[test]
    fn truncated_pane_capture_is_unsafe() {
        incomplete_pane(usize::from(ROWS - 1));
    }

    #[test]
    fn pane_origin_aligns_both_rows_and_columns() {
        let mut observation = with_pane();
        for case in &mut observation.cases {
            for stage in [&mut case.before_ruler, &mut case.after_ruler] {
                let pane = stage.pane.as_mut().unwrap();
                pane.origin = [2, 3];
                stage.outer.cursor[0] += 2;
                stage.outer.cursor[1] += 3;
                for cell in &mut stage.outer.cells {
                    cell.0 += 2;
                    cell.1 += 3;
                }
            }
        }
        assert_eq!(
            classify(observation.cases.clone(), &[65]).unwrap().cells,
            Some(1)
        );
        // A shifted capture with the right cursor but changed text must still fail.
        observation.cases[0]
            .before_ruler
            .pane
            .as_mut()
            .unwrap()
            .rows[1] = vec![88];
        assert_eq!(classify(observation.cases, &[65]).unwrap().cells, None);
    }

    #[test]
    fn occupied_cells_before_start_are_unsafe_in_both_snapshots() {
        for ruler_only in [false, true] {
            for at in [[0, 0], [1, 0], [1, 3]] {
                let (mut observation, _) = direct(&[65]).unwrap();
                let case = &mut observation.cases[1];
                let stray = Cell(at[0], at[1], vec![88], false, false);
                if !ruler_only {
                    case.before_ruler.outer.cells.push(stray.clone());
                }
                case.after_ruler.outer.cells.push(stray);
                let actual = classify(observation.cases, &[65]).unwrap();
                assert_eq!(
                    actual.cells, None,
                    "stray cell {at:?}, ruler_only={ruler_only}"
                );
                assert!(
                    actual
                        .unsafe_reasons
                        .contains(&"occupied-cells-before-start".into())
                );
            }
        }
    }

    #[test]
    fn dsr_is_answered_from_the_actual_screen_after_raw_bytes() {
        let mut parser = parser().unwrap();
        parser.process(b"\x1b[4;8Habc\x1b[6n");
        assert_eq!(parser.callbacks().bytes, b"\x1b[4;11R");
        assert_eq!(parser.callbacks().dsr, 1);
    }

    #[test]
    fn a_repositioned_cursor_does_not_hide_cells_beyond_the_span() {
        // Fault: a wrapper presents eight occupied cells but repositions its cursor to column two.
        let item = vec![65; 8]; // Synthetic ASCII sequence; no observed emoji width is a test expectation.
        let (mut observation, _) = direct(&item).unwrap();
        for case in &mut observation.cases[..3] {
            case.before_ruler.outer.cursor[1] = case.start[1] + 2 * case.copies;
            case.after_ruler.outer.cursor[1] =
                case.before_ruler.outer.cursor[1] + RULER.len() as u16;
        }
        let actual = classify(observation.cases, &item).unwrap();
        assert_eq!(
            actual.cells, None,
            "cursor repositioning concealed occupied cells"
        );
        assert!(
            actual
                .unsafe_reasons
                .contains(&"occupied-cells-exceed-span".to_owned())
        );
    }

    #[test]
    fn code_point_substitution_is_lossless_even_for_repeated_points_and_ascii() {
        for item in [
            vec![65],
            vec![0x1f468, 0x200d, 0x1f469, 0x200d],
            vec![32],
            vec![76],
        ] {
            let value = format!("L{}0123456789", text(&item).unwrap());
            assert_eq!(decode(&encode(&value, &item), &item).unwrap(), value);
        }
    }

    #[test]
    fn a_pending_margin_cursor_and_its_visible_column_are_equivalent() {
        let item = vec![65];
        let (mut observation, _) = direct(&item).unwrap();
        for case in &mut observation.cases {
            for stage in [&mut case.before_ruler, &mut case.after_ruler] {
                let cursor = stage.outer.cursor;
                stage.dsr = Some(cursor);
                stage.pane = Some(Pane {
                    origin: [0, 0],
                    cursor,
                    rows: (0..ROWS)
                        .map(|r| {
                            encode(&outer_line(&stage.outer, r, [0, 0], &item).unwrap(), &item)
                        })
                        .collect(),
                });
                stage.outer.cursor[1] = stage.outer.cursor[1].min(COLS - 1);
            }
        }
        let actual = classify(observation.cases, &item).unwrap();
        assert_eq!(
            actual.cells,
            Some(1),
            "physical last column and pending-wrap cursor were confused"
        );
    }
}
