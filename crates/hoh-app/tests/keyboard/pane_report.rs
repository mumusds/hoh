//! M4-T07 S4b-2 2b-2, S4 (AC-015-01; DC-T07S4B2-STEP2 Amendment 5, "S2, extension"): what tmux itself says of the last
//! column and the exact fit. Run by `tui_matrix` as `test_015_01_reports_<path>` on the two tmux paths, in the tui-pty
//! check only.
//!
//! The cases are those of [`super::width`] at the same widths. There every cursor is read after the frame's last
//! `MoveTo` and so repeats what hoh meant. Here hoh's debug surface (`tui/corpus.rs` in hoh-client) draws a case's line
//! in a rectangle of the terminal's width, broken into rows and drawn by the product's canvas, and the pane is asked
//! `CSI 6n` directly behind every run, before the next `MoveTo`. So the answer behind the cluster is tmux's own: at the
//! exact fit the column after the last, where a terminal waits before it wraps (the measurer's pending-wrap column),
//! and behind a cluster that moved to the next row its span.
//!
//! The spans are the independent classifier's, as in [`super::width`]. A span one too small or one too large must not
//! fit the same answers, in every case. The cells are [`super::width`]'s and the corpus tests' matter, not looked at here.

use super::corpus::{Record, Session, reports, runs};
use super::evidence::{self, assert, assert_eq};
use super::transport;
use super::width::{COLUMNS, Case, cases, clusters};
use crate::pty::R;
use serde_json::{Value, json};
use std::fmt::Write as _;

/// The row a case starts in: not the first, whose number a cursor that never moved would also have.
const ROW: u16 = 3;
/// The rows hoh gets for a case; the longest takes two.
const HEIGHT: u16 = 3;

/// hoh's list: a case a frame, its whole line in one rectangle.
fn list(width: u16, cases: &[Case]) -> R<String> {
    let mut out = String::new();
    for (n, case) in cases.iter().enumerate() {
        let points: Vec<String> = case
            .line()
            .chars()
            .map(|c| format!("{:04X}", u32::from(c)))
            .collect();
        writeln!(out, "{n} {ROW} 0 {width} {} 0 {HEIGHT}", points.join("-"))?;
    }
    Ok(out)
}

/// Every answer of the frame against the case's rows; the run that ends with the cluster and the answer behind it.
fn judge(case: &Case, width: u16, record: &Record) -> Result<Value, String> {
    let blanked = runs(&record.clear)?.len() + 1;
    let (runs, answers) = (runs(&record.items)?, reports(&record.reports)?);
    if answers.len() != blanked + runs.len() + 1 {
        return Err(format!(
            "{} reports for {} questions",
            answers.len(),
            blanked + runs.len() + 1
        ));
    }
    let rows = case.rows(width);
    let mut behind = Vec::new();
    for (run, answer) in runs.iter().zip(&answers[blanked + 1..]) {
        let heads = run
            .row
            .checked_sub(ROW)
            .and_then(|y| rows.get(usize::from(y)))
            .ok_or_else(|| format!("hoh drew outside the case's rows: {run:?}"))?;
        let (mut left, mut end) = (run.text.as_str(), run.column);
        for (_, text, span) in heads.iter().filter(|(x, ..)| *x >= run.column) {
            if left.is_empty() {
                break;
            }
            left = left
                .strip_prefix(text.as_str())
                .ok_or_else(|| format!("hoh sent {run:?}, the case has {text:?} there"))?;
            end += span;
        }
        if !left.is_empty() {
            return Err(format!("hoh sent {run:?}, {left:?} is not of the case"));
        }
        if *answer != (run.row, end) {
            return Err(format!(
                "tmux reports {answer:?} behind {:?} at ({}, {}), expected ({}, {end})",
                run.text, run.row, run.column, run.row
            ));
        }
        if run.text.ends_with(case.cluster.text.as_str()) {
            behind.push(json!({"run": run.text, "at": [run.row, run.column], "report": answer}));
        }
    }
    let (y, x) = case.at;
    let want = json!([usize::from(ROW) + y, x + case.cluster.span]);
    match &behind[..] {
        [one] if one["report"] == want => Ok(one.clone()),
        _ => Err(format!(
            "asked directly behind the cluster: {behind:?}, expected one answer {want}"
        )),
    }
}

/// The widths and cases the platform manifest names for `path`.
fn manifest_reports(path: &str) -> R<Value> {
    let file = transport::manifest_path(&transport::platform_id()?);
    let doc: Value = serde_json::from_slice(&std::fs::read(file)?)?;
    Ok(doc["paths"][path]["pane_reports"].clone())
}

/// Every width on the active path, one record each.
pub(crate) fn run_reports() -> R {
    let picked = clusters()?;
    let path = transport::active_kind().id();
    let named = manifest_reports(path)?;
    assert_eq!(
        named["columns"],
        json!(COLUMNS),
        "{path}: the manifest's widths"
    );
    for width in COLUMNS {
        let view = format!("{path}-reports");
        let kept = evidence::case("TEST-015-01", &view, &width.to_string(), "product");
        let cases = cases(width, picked);
        for case in &cases {
            let (text, span) = (&case.cluster.text, case.cluster.span);
            evidence::input(format!(
                "{}: {text:?}, {span} columns, at {:?}",
                case.name, case.at
            ));
        }
        let mut session = Session::open(&list(width, &cases)?, width)?;
        let mut done = Vec::new();
        let mut captured = serde_json::Map::new();
        for (n, case) in cases.iter().enumerate() {
            let (record, late) = session.frame(n)?;
            // What came before the first frame is the terminal's way in, not an answer.
            if n > 0 {
                assert_eq!(late, "", "{path}, {width} columns, before {}", case.name);
            }
            evidence::action(format!(
                "frame {n}: {} drawn, the pane asked behind every run",
                case.name
            ));
            let raw =
                json!({"items": record.items, "clear": record.clear, "reports": record.reports});
            evidence::file(&format!("{}.frame.json", case.name), raw.to_string());
            let said = |span: u16| {
                let mut case = case.clone();
                case.cluster.span = span;
                judge(&case, width, &record)
            };
            let span = case.cluster.span;
            let seen = said(span).map_err(|e| {
                let what = case.cluster.text.escape_unicode();
                format!("{path}, {width} columns, {} ({what}): {e}", case.name)
            })?;
            let (y, x) = case.at;
            assert_eq!(
                seen["report"],
                json!([usize::from(ROW) + y, x + span]),
                "{}",
                case.name
            );
            for wrong in [span - 1, span + 1] {
                assert!(
                    said(wrong).is_err(),
                    "{path}, {width} columns, {}: {wrong} columns fit the answers as well",
                    case.name
                );
            }
            done.push(case.name.clone());
            captured.insert(case.name.clone(), seen);
            session.step()?;
        }
        assert_eq!(session.close()?, "", "{path}, {width} columns, at the end");
        assert_eq!(named["cases"], json!(done), "{path}: the manifest's cases");
        transport::record_width(&json!({
            "path": path,
            "pane_reports": {"columns": width, "cases": done, "captured": captured},
        }))?;
        kept.done()?;
    }
    Ok(())
}
