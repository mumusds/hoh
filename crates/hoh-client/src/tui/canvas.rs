//! The only writer of terminal cells. A head owns its measured columns until the
//! next frame. The same stream of indivisible heads and single fallback bytes
//! drives word wrapping, scrolling and painting.
use crate::width::{Drawn, Intersection, TableError, fallback};
use ratatui::Frame;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::symbols::border::PLAIN;
use ratatui::text::Line;
use std::num::NonZeroU16;
use std::sync::OnceLock;
use unicode_segmentation::UnicodeSegmentation;

#[cfg(test)]
thread_local! {
    /// Since a test set it: the graphemes [`heads`] gave out, whoever asked, and those whose [`columns`] were looked up.
    pub(super) static READ: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
}

static TABLE: OnceLock<Result<Intersection, TableError>> = OnceLock::new();

pub(super) fn load() -> Result<(), ()> {
    cached().map(|_| ()).map_err(|_| ())
}

pub(super) fn cached() -> Result<&'static Intersection, &'static TableError> {
    TABLE
        .get_or_init(|| {
            let table = Intersection::embedded()?;
            if !table.check_fallback().is_empty() {
                return Err(TableError::InvalidMeasurements("fallback".into()));
            }
            Ok(table)
        })
        .as_ref()
}

// run_with checks the cached result before entering the terminal. Unit tests
// can also exercise the pure layout functions without entering a terminal.
fn table() -> &'static Intersection {
    #[cfg(debug_assertions)]
    if let Some(table) = super::corpus::selected() {
        return table;
    }
    match cached() {
        Ok(table) => table,
        Err(_) => unreachable!("terminal entry requires the measured table"),
    }
}

pub(super) fn columns(g: &str) -> usize {
    #[cfg(test)]
    READ.with(|read| read.update(|[given, measured]| [given, measured + 1]));
    if g.chars().any(char::is_control) {
        0
    } else {
        table().columns(g)
    }
}

/// A control is retained at zero cost for source positions, never printed.
/// Only fallback text can be split, and its alphabet was checked on load.
pub(super) fn glyph(g: &str, width: usize) -> Drawn<'_> {
    if g.chars().any(char::is_control) {
        return Drawn::Itself {
            cluster: g,
            span: 0,
        };
    }
    match table().draw(g) {
        Drawn::Itself { span, .. } if usize::from(span) > width => Drawn::Fallback(fallback(g)),
        drawn => drawn,
    }
}

/// The graphemes of `text` and where they start, without the repeats in a run of ASCII control characters. Each of these
/// stands alone in any text and takes no column, and after the first one the next of its kind (white space or not) changes
/// nothing in a row: a million line feeds are one (T07S5B-R-1012).
pub(super) fn heads(text: &str) -> impl Iterator<Item = (usize, &str)> + Clone {
    let kind = |b: u8| b.is_ascii_control().then_some(matches!(b, b'\t'..=b'\r'));
    let (mut from, mut rest) = (0, text.grapheme_indices(true));
    // Where the control character given out last ends, and its kind: its repeats are passed over when the next is asked for.
    let mut last = None;
    std::iter::from_fn(move || {
        if let Some((end, run)) = last.take() {
            let more = text.as_bytes()[end..].iter();
            let more = more.take_while(|b| kind(**b) == Some(run)).count();
            if more > 0 {
                from = end + more;
                rest = text[from..].grapheme_indices(true);
            }
        }
        let (at, g) = rest.next()?;
        #[cfg(test)]
        READ.with(|read| read.update(|[given, measured]| [given + 1, measured]));
        let at = from + at;
        last = kind(text.as_bytes()[at]).map(|run| (at + g.len(), run));
        Some((at, g))
    })
}

/// Source boundary (byte or block grapheme index) plus the number of ASCII
/// fallback cells already displayed. Raw offsets remain valid across edits
/// only as long as the owning text and width remain unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Offset {
    pub at: usize,
    pub inside: usize,
}

impl From<usize> for Offset {
    fn from(at: usize) -> Self {
        Self { at, inside: 0 }
    }
}

pub(crate) fn pieces(
    g: &str,
    width: usize,
    skip: usize,
    mut visit: impl FnMut(&str, usize, usize) -> bool,
) -> bool {
    match glyph(g, width) {
        Drawn::Itself { span, .. } => visit(g, usize::from(span), 0),
        Drawn::Fallback(text) => (skip..text.len()).all(|i| visit(&text[i..i + 1], 1, i)),
    }
}

/// Look ahead only to the end of the available space. A word which cannot
/// fit starts on a fresh row, and an overflowing separator is consumed.
/// The spaces in a fallback are data, never word boundaries.
///
/// Each row after the first starts with `gutter` blank cells, fewer when
/// that leaves less than two for the text (DC-PK5A-ROWS). One head wider
/// than the text columns takes what it needs of the gutter and shares its
/// row with no other head (PK5A-R-300).
pub(super) fn walk<'a, T: Copy>(
    input: impl Iterator<Item = (usize, &'a str, T)> + Clone,
    width: usize,
    mut skip: usize,
    limit: usize,
    words: bool,
    gutter: usize,
    mut emit: impl FnMut(usize, Offset, &str, usize, usize, T),
) -> usize {
    if width == 0 || limit == 0 {
        return limit.min(1);
    }
    let mut input = input;
    let gutter = gutter.min(width.saturating_sub(2));
    let (mut row, mut start, mut x, mut space, mut any) = (0, 0, 0, true, false);
    while let Some((at, g, style)) = input.next() {
        let gap = words && g.chars().all(char::is_whitespace);
        if words && space && !gap && x > start {
            let mut end = x + columns(g);
            for (_, after, _) in input.clone() {
                if end > width || after.chars().all(char::is_whitespace) {
                    break;
                }
                end += columns(after);
            }
            if end > width {
                row += 1;
                if row >= limit {
                    return limit;
                }
                (start, x, any) = (gutter, gutter, false);
            }
        }
        space = gap;
        let complete = pieces(g, width, skip, |s, n, inside| {
            if any && x + n > width {
                row += 1;
                if row >= limit {
                    return false;
                }
                (start, x, any) = (gutter, gutter, false);
                if gap && inside == 0 && s == g {
                    return true;
                }
            }
            let offset = Offset { at, inside };
            if !any {
                start = start.min(width - n);
                x = start;
                for i in 0..start {
                    emit(row, offset, " ", i, 1, style);
                }
            }
            emit(row, offset, s, x, n, style);
            x += n;
            any = true;
            true
        });
        if !complete {
            return limit;
        }
        skip = 0;
    }
    (row + usize::from(any)).max(1)
}

pub(super) fn rows(text: &str, width: usize, words: bool) -> Vec<String> {
    let mut rows = Vec::new();
    let count = walk(
        text.grapheme_indices(true).map(|(at, g)| (at, g, ())),
        width,
        0,
        usize::MAX,
        words,
        0,
        |row, _, s, _, _, ()| {
            if rows.len() == row {
                rows.push(String::new());
            }
            rows[row].push_str(s);
        },
    );
    rows.resize_with(count, String::new);
    rows
}

fn put(buf: &mut Buffer, x: u16, y: u16, symbol: &str, cells: usize, style: Style) {
    let Some(span) = u16::try_from(cells).ok().and_then(NonZeroU16::new) else {
        return;
    };
    // A non-clearing overlay (search or status continuation) may
    // replace only a prefix of a previous wide glyph.
    let end = x + span.get();
    // Every caller cut its area to the frame's. The draw-path guard cannot follow a
    // rectangle's numbers through MIR; this can (CR-048 decision 2, proof 1).
    let area = buf.area;
    debug_assert!(
        x >= area.x && end <= area.right() && y >= area.y && y < area.bottom(),
        "a head outside the frame: columns {x}..{end} of {}..{}, row {y} of {}..{}",
        area.x,
        area.right(),
        area.y,
        area.bottom(),
    );
    if buf[(x, y)].diff_option == CellDiffOption::Skip
        || (end < buf.area.right() && buf[(end, y)].diff_option == CellDiffOption::Skip)
    {
        erase(buf, y, x, end);
    }
    buf[(x, y)]
        .set_symbol(symbol)
        .set_style(style)
        .set_diff_option(CellDiffOption::ForcedWidth(span));
    // Skip differs from an untouched blank. A shorter next frame will
    // therefore explicitly overwrite each former continuation, even if
    // ratatui has already advanced past its new (shorter) head.
    for i in 1..span.get() {
        let cell = &mut buf[(x + i, y)];
        cell.reset();
        cell.set_diff_option(CellDiffOption::Skip);
    }
}

fn paint_row(buf: &mut Buffer, area: Rect, line: &Line<'_>) {
    let mut x = area.x;
    for span in &line.spans {
        let style = line.style.patch(span.style);
        for g in span.content.graphemes(true) {
            if x == area.right()
                || !pieces(g, area.width.into(), 0, |s, n, _| {
                    if n > usize::from(area.right() - x) {
                        return false;
                    }
                    put(buf, x, area.y, s, n, style);
                    x += n as u16;
                    true
                })
            {
                return;
            }
        }
    }
}

/// Preplanned rows are clipped, never reflowed. Apply the base style to
/// the padding too, as on the Workspace bars.
pub(super) fn lines(frame: &mut Frame, area: Rect, lines: &[Line<'_>], base: Style) {
    let area = area.intersection(frame.area());
    if area.is_empty() {
        return;
    }
    let buf = frame.buffer_mut();
    if base != Style::default() {
        buf.set_style(area, base);
    }
    for (y, line) in (area.y..area.bottom()).zip(lines) {
        paint_row(
            buf,
            Rect {
                y,
                height: 1,
                ..area
            },
            line,
        );
    }
}

pub(super) fn line<'a>(frame: &mut Frame, area: Rect, text: impl Into<Line<'a>>) {
    lines(frame, area, &[text.into()], Style::default());
}

/// A word-wrapped page preserves span boundaries and styles.
pub(super) fn page(frame: &mut Frame, area: Rect, lines: &[Line<'_>]) {
    let area = area.intersection(frame.area());
    let mut y = area.y;
    for line in lines {
        if y >= area.bottom() {
            break;
        }
        let input = line.spans.iter().flat_map(|span| {
            let style = line.style.patch(span.style);
            span.content.graphemes(true).map(move |g| (0, g, style))
        });
        let count = walk(
            input,
            area.width.into(),
            0,
            (area.bottom() - y).into(),
            true,
            0,
            |row, _, s, x, n, style| {
                put(
                    frame.buffer_mut(),
                    area.x + x as u16,
                    y + row as u16,
                    s,
                    n,
                    style,
                );
            },
        );
        y += count as u16;
    }
}

/// A dialog can start or end inside a head from the underlying pane.
/// Erase the whole intersected head or the diff would skip the border.
fn erase(buf: &mut Buffer, y: u16, mut start: u16, mut end: u16) {
    while start > buf.area.x && buf[(start, y)].diff_option == CellDiffOption::Skip {
        start -= 1;
    }
    while end < buf.area.right() && buf[(end, y)].diff_option == CellDiffOption::Skip {
        end += 1;
    }
    for x in start..end {
        buf[(x, y)].reset();
    }
}

pub(super) fn clear(frame: &mut Frame, area: Rect) {
    let area = area.intersection(frame.area());
    if area.is_empty() {
        return;
    }
    for y in area.y..area.bottom() {
        erase(frame.buffer_mut(), y, area.x, area.right());
    }
}

/// The test backend stores emitted heads and omits their continuations.
#[cfg(debug_assertions)]
pub(super) fn buffer_rows(buffer: &Buffer, area: Rect) -> Vec<String> {
    (area.y..area.bottom())
        .map(|y| {
            let mut row = String::new();
            let mut x = area.x;
            while x < area.right() {
                let cell = &buffer[(x, y)];
                row.push_str(cell.symbol());
                x += match cell.diff_option {
                    CellDiffOption::ForcedWidth(n) => n.get(),
                    _ => 1,
                };
            }
            row
        })
        .collect()
}

/// The locked default border, eight single measured cells (also covered by the UI inventory), drawn like any other text.
/// ratatui's widgets write text by its own widths, so none is used here (T07B1-R-200).
pub(super) fn panel(frame: &mut Frame, area: Rect, title: &str) -> Rect {
    let area = area.intersection(frame.area());
    clear(frame, area);
    let inner = Rect::new(
        (area.x + 1).min(area.right()),
        (area.y + 1).min(area.bottom()),
        area.width.saturating_sub(2),
        area.height.saturating_sub(2),
    );
    if area.is_empty() {
        return inner;
    }
    let set = PLAIN;
    let glyphs = [
        [set.top_left, set.horizontal_top, set.top_right],
        [set.vertical_left, "", set.vertical_right],
        [set.bottom_left, set.horizontal_bottom, set.bottom_right],
    ];
    let index = |v, start, end| {
        if v == start {
            0
        } else if v + 1 == end {
            2
        } else {
            1
        }
    };
    for y in area.y..area.bottom() {
        let j = index(y, area.y, area.bottom());
        for x in area.x..area.right() {
            let i = index(x, area.x, area.right());
            if (i, j) != (1, 1) {
                let cell = Rect::new(x, y, 1, 1);
                paint_row(frame.buffer_mut(), cell, &Line::from(glyphs[j][i]));
            }
        }
    }
    let top = Rect::new(inner.x, area.y, inner.width, 1);
    paint_row(frame.buffer_mut(), top, &Line::from(title));
    inner
}

/// No entry point can place this head (`t07s4b2b_every_canvas_entry_point_cuts_its_area_to_the_frame`).
#[cfg(all(test, debug_assertions))]
#[test]
#[should_panic(expected = "a head outside the frame: columns 6..8 of 0..7, row 0 of 0..3")]
fn t07s4b2b_a_head_outside_the_frame_is_refused() {
    let mut buf = Buffer::empty(Rect::new(0, 0, 7, 3));
    put(&mut buf, 6, 0, "中", 2, Style::default());
}
