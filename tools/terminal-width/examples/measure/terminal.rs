//! Actual terminal snapshots and the DSR responder. No width calculation lives here.
//! The observation model and `classify()` predicates live in `hoh_client::width::classify`
//! so the measurer and client loader execute one single source of truth.
use crate::Result;
use std::num::NonZeroU16;

#[cfg(test)]
use hoh_client::width::classify::decode;
pub use hoh_client::width::classify::{Case, Cell, Observation, Pane, Screen, Stage, encode, text};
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

pub fn classify(cases: Vec<Case>, item: &[u32]) -> Result<Observation> {
    Ok(hoh_client::width::classify::classify(cases, item)?)
}

#[cfg(test)]
fn outer_line(screen: &Screen, row: u16, origin: [u16; 2], item: &[u32]) -> Result<String> {
    Ok(hoh_client::width::classify::outer_line(
        screen, row, origin, item,
    )?)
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
    fn shared_classifier_grid_parameters_match_measurer_constants() {
        assert_eq!(COLS, hoh_client::width::classify::COLUMNS);
        assert_eq!(ROWS, hoh_client::width::classify::ROWS);
        assert_eq!(RULER, hoh_client::width::classify::RULER);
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
