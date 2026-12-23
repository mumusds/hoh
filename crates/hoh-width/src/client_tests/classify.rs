#[cfg(test)]
mod tests {
    use std::prelude::rust_2024::panic;
    use std::prelude::rust_2024::*;

    use crate::classify::*;

    fn stage(cursor: [u16; 2], cells: Vec<Cell>) -> Stage {
        Stage {
            outer: Screen { cursor, cells },
            live: None,
            pane: None,
            dsr: None,
        }
    }

    fn measurement(start: [u16; 2], copies: u16, before: [u16; 2], cells: Vec<Cell>) -> Case {
        let after = [before[0], before[1].saturating_add(RULER.len() as u16)];
        Case {
            start,
            copies,
            before_ruler: stage(before, cells.clone()),
            after_ruler: stage(after, cells),
        }
    }

    fn last_column_drift(classified: &Classified) -> bool {
        match &classified.cases[3] {
            CaseResult::Unsafe(reasons) => reasons.iter().any(|r| r == "last-column-span-drift"),
            CaseResult::Safe(_) => false,
        }
    }

    // LOW9-R-202: span >= 2, a wide head, and no continuation cell. The cursor gap is span+1, which a
    // wrap would explain, but without the continuation cell it is a capture fault. Drops the
    // continuation conjunct and this reason disappears.
    #[test]
    fn test_015_01_wide_span_without_a_continuation_is_not_a_wrap() {
        let classified = classify_cases(
            &[
                measurement([0, 0], 1, [0, 2], Vec::new()),
                measurement([1, 5], 1, [1, 7], Vec::new()),
                measurement([1, 5], 2, [1, 9], Vec::new()),
                measurement(
                    [1, COLUMNS - 1],
                    1,
                    [2, 2],
                    vec![Cell(2, 0, vec![i64::from(b'A')], true, false)],
                ),
            ],
            &[u32::from('A')],
        )
        .expect("synthetic cases classify");
        assert!(
            last_column_drift(&classified),
            "last-column-span-drift missing: {:?}",
            classified.cases[3]
        );
    }

    // LOW9-R-202: span 1 with both a wide head and a continuation cell, gap span+1. A real wrap needs
    // span >= 2, so this is still drift. Drops that conjunct and the reason disappears.
    #[test]
    fn test_015_01_span_one_with_a_continuation_is_not_a_wrap() {
        let classified = classify_cases(
            &[
                measurement([0, 0], 1, [0, 1], Vec::new()),
                measurement([1, 5], 1, [1, 6], Vec::new()),
                measurement([1, 5], 2, [1, 7], Vec::new()),
                measurement(
                    [1, COLUMNS - 1],
                    1,
                    [2, 1],
                    vec![
                        Cell(2, 0, vec![i64::from(b'A')], true, false),
                        Cell(2, 1, Vec::new(), false, true),
                    ],
                ),
            ],
            &[u32::from('A')],
        )
        .expect("synthetic cases classify");
        assert!(
            last_column_drift(&classified),
            "last-column-span-drift missing: {:?}",
            classified.cases[3]
        );
    }

    /// Span-2 geometry: one wide head plus its continuation, including a wrapped last-column pair.
    /// `unpair_start` clears only case 0's wide-head flag and keeps the continuation cell.
    fn span2_cases(unpair_start: bool) -> Vec<Case> {
        let left = i64::from(b'L');
        let item = -1_i64;
        let ruler: Vec<i64> = RULER.chars().map(|c| i64::from(u32::from(c))).collect();
        let head = |row: u16, col: u16, wide: bool| Cell(row, col, vec![item], wide, false);
        let cont = |row: u16, col: u16| Cell(row, col, Vec::new(), false, true);
        let neighbour = |row: u16, col: u16| Cell(row, col, vec![left], false, false);
        let ruler_cells = |row: u16, col: u16| -> Vec<Cell> {
            ruler
                .iter()
                .enumerate()
                .map(|(i, &tok)| {
                    Cell(
                        row,
                        col + u16::try_from(i).unwrap(),
                        vec![tok],
                        false,
                        false,
                    )
                })
                .collect()
        };
        let stage = |cursor: [u16; 2], cells: Vec<Cell>| Stage {
            outer: Screen { cursor, cells },
            live: None,
            pane: None,
            dsr: None,
        };
        let case = |start: [u16; 2],
                    copies: u16,
                    before_cur: [u16; 2],
                    after_cur: [u16; 2],
                    before_cells: Vec<Cell>,
                    ruler_at: [u16; 2]| {
            let mut after_cells = before_cells.clone();
            after_cells.extend(ruler_cells(ruler_at[0], ruler_at[1]));
            Case {
                start,
                copies,
                before_ruler: stage(before_cur, before_cells),
                after_ruler: stage(after_cur, after_cells),
            }
        };
        let start_wide = !unpair_start;
        vec![
            case(
                [1, 0],
                1,
                [1, 2],
                [1, 12],
                vec![head(1, 0, start_wide), cont(1, 1)],
                [1, 2],
            ),
            case(
                [1, 5],
                1,
                [1, 7],
                [1, 17],
                vec![neighbour(1, 4), head(1, 5, true), cont(1, 6)],
                [1, 7],
            ),
            case(
                [1, 5],
                2,
                [1, 9],
                [1, 19],
                vec![
                    neighbour(1, 4),
                    head(1, 5, true),
                    cont(1, 6),
                    head(1, 7, true),
                    cont(1, 8),
                ],
                [1, 9],
            ),
            case(
                [1, 127],
                1,
                [2, 2],
                [2, 12],
                vec![neighbour(1, 126), head(2, 0, true), cont(2, 1)],
                [2, 2],
            ),
        ]
    }

    #[test]
    fn test_t07s4b2_r153_paired_span2_stays_safe() {
        let classified = classify_cases(&span2_cases(false), &[u32::from('A')])
            .expect("paired span-2 fixture classifies");
        assert_eq!(
            classified.cells,
            Some(2),
            "paired wide head + continuation must measure Safe(2), got {:?}",
            classified.cases
        );
        assert!(
            classified
                .cases
                .iter()
                .all(|case| matches!(case, CaseResult::Safe(2))),
            "every paired case must be Safe(2), got {:?}",
            classified.cases
        );
    }

    #[test]
    fn test_t07s4b2_r153_unpaired_continuation_is_unsafe() {
        let classified = classify_cases(&span2_cases(true), &[u32::from('A')])
            .expect("unpaired span-2 fixture classifies");
        match &classified.cases[0] {
            CaseResult::Unsafe(reasons) if reasons.iter().any(|r| r == "unpaired-continuation") => {
            }
            other => panic!(
                "unpaired continuation must be Unsafe(unpaired-continuation), got {other:?}; cells={:?}",
                classified.cells
            ),
        }
        assert!(
            classified.cells.is_none(),
            "an unpaired continuation makes the observation Unsafe, got {:?}",
            classified.cells
        );
        assert!(
            classified.cases[1..]
                .iter()
                .all(|case| matches!(case, CaseResult::Safe(2))),
            "wrapped and paired cases stay Safe(2), got {:?}",
            classified.cases
        );
    }
}
