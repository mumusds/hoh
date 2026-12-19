//! Dev/release digest of the standalone width crate (T6).
//!
//! Prints one canonical payload. The hoh-client test hashes it and compares the two profiles.
//! Failure text of that test names the rule and the profile, not this payload.

#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

use std::io::{BufWriter, Write};
use std::process::ExitCode;

use hoh_width_nostd::width::classify::CaseResult;
use hoh_width_nostd::width::{
    ADOPTS_LAST_COLUMN_EXCEPTION, Drawn, Intersection, Measure, PathTable, Placed, TerminalPath,
};
use serde_json::Value;

fn main() -> ExitCode {
    match write_payload() {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            let _ = std::io::stderr().write_all(reason.as_bytes());
            let _ = std::io::stderr().write_all(b"\n");
            ExitCode::from(1u8)
        }
    }
}

fn write_payload() -> Result<(), &'static str> {
    let mut args = std::env::args_os();
    let _argv0 = args.next();
    let corpus_path = args.next().ok_or("usage")?;
    if args.next().is_some() {
        return Err("usage");
    }
    let corpus_bytes = std::fs::read(corpus_path).map_err(|_| "corpus")?;
    let corpus: Value = serde_json::from_slice(&corpus_bytes).map_err(|_| "corpus")?;
    let intersection = hoh_width_nostd::production_intersection().map_err(|_| "intersection")?;
    let tables = hoh_width_nostd::width::embedded::load_embedded_tables().map_err(|_| "tables")?;
    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    writeln!(
        out,
        "adopts {flag}",
        flag = if ADOPTS_LAST_COLUMN_EXCEPTION {
            "true"
        } else {
            "false"
        }
    )
    .map_err(|_| "write")?;
    write_tables(&mut out, &tables, &intersection)?;
    write_corpus(&mut out, &corpus, &intersection)?;
    write_lines(&mut out, &corpus, &intersection)?;
    out.flush().map_err(|_| "write")
}

fn write_tables(
    out: &mut impl Write,
    tables: &[PathTable],
    intersection: &Intersection,
) -> Result<(), &'static str> {
    for table in tables {
        let path = path_name(&table.path);
        for range in &table.ranges {
            let cluster = scalar(range.first)?;
            let drawn = intersection.draw(&cluster);
            let option = cells_option_text(intersection.cells(&cluster));
            writeln!(
                out,
                "table {path} {first:04X}..{last:04X} {cluster} {measure} {drawn} {option}",
                first = range.first,
                last = range.last,
                measure = measure_text(&range.measure),
                drawn = drawn_text(&drawn),
                option = option,
            )
            .map_err(|_| "write")?;
        }
        for (cluster, measure) in &table.sequences {
            let drawn = intersection.draw(cluster);
            let option = cells_option_text(intersection.cells(cluster));
            writeln!(
                out,
                "table {path} {cluster} {measure} {drawn} {option}",
                measure = measure_text(measure),
                drawn = drawn_text(&drawn),
                option = option,
            )
            .map_err(|_| "write")?;
        }
    }
    Ok(())
}

fn write_corpus(
    out: &mut impl Write,
    corpus: &Value,
    intersection: &Intersection,
) -> Result<(), &'static str> {
    let ranges = corpus
        .get("single_code_point_ranges")
        .and_then(Value::as_array)
        .ok_or("corpus")?;
    for range in ranges {
        let pair = range.as_array().ok_or("corpus")?;
        let first = hex_point(pair.first().ok_or("corpus")?)?;
        let last = hex_point(pair.get(1).ok_or("corpus")?)?;
        if last < first {
            return Err("corpus");
        }
        let mut at = first;
        loop {
            let cluster = scalar(at)?;
            let drawn = intersection.draw(&cluster);
            let option = cells_option_text(intersection.cells(&cluster));
            writeln!(
                out,
                "corpus {cluster} {drawn} {option}",
                drawn = drawn_text(&drawn),
                option = option,
            )
            .map_err(|_| "write")?;
            if at == last {
                break;
            }
            at += 1;
        }
    }
    let sequences = corpus
        .get("sequences")
        .and_then(Value::as_array)
        .ok_or("corpus")?;
    for sequence in sequences {
        let points = sequence
            .get("code_points")
            .and_then(Value::as_array)
            .ok_or("corpus")?;
        let mut cluster = String::new();
        for point in points {
            let scalar = char::from_u32(hex_point(point)?).ok_or("corpus")?;
            cluster.push(scalar);
        }
        let drawn = intersection.draw(&cluster);
        let option = cells_option_text(intersection.cells(&cluster));
        writeln!(
            out,
            "corpus {cluster} {drawn} {option}",
            drawn = drawn_text(&drawn),
            option = option,
        )
        .map_err(|_| "write")?;
    }
    Ok(())
}

fn write_lines(
    out: &mut impl Write,
    corpus: &Value,
    intersection: &Intersection,
) -> Result<(), &'static str> {
    let named = corpus
        .get("named_clusters")
        .and_then(Value::as_array)
        .ok_or("corpus")?;
    for group in named {
        let id = group.get("id").and_then(Value::as_str).ok_or("corpus")?;
        let phrase = group
            .get("phrase")
            .and_then(Value::as_str)
            .ok_or("corpus")?;
        for width in [1_usize, 2, 4, 8, 16, 40, 80] {
            write!(out, "line {id} {width}").map_err(|_| "write")?;
            for (row_at, row) in intersection.layout(phrase, width).iter().enumerate() {
                write!(out, " r{row_at}").map_err(|_| "write")?;
                for placed in row {
                    write!(out, " {}", placed_text(placed)).map_err(|_| "write")?;
                }
            }
            writeln!(out).map_err(|_| "write")?;
        }
    }
    Ok(())
}

fn cells_option_text(cells: Option<u16>) -> String {
    match cells {
        Some(cells) => format!("cells-option=Some({cells})"),
        None => "cells-option=None".to_owned(),
    }
}

fn path_name(path: &TerminalPath) -> &'static str {
    match path {
        TerminalPath::Direct => "direct",
        TerminalPath::Ssh => "ssh",
        TerminalPath::Tmux => "tmux",
        TerminalPath::SshTmux => "ssh-tmux",
    }
}

fn scalar(point: u32) -> Result<String, &'static str> {
    let ch = char::from_u32(point).ok_or("corpus")?;
    Ok(ch.to_string())
}

fn hex_point(value: &Value) -> Result<u32, &'static str> {
    let text = value.as_str().ok_or("corpus")?;
    u32::from_str_radix(text, 16).map_err(|_| "corpus")
}

fn measure_text(measure: &Measure) -> String {
    match measure {
        Measure::Cells(cells) => format!("cells({cells})"),
        Measure::Unsafe => "unsafe".to_owned(),
        Measure::UnsafeCases(cases) => format!(
            "unsafe-cases({start},{non_zero},{concatenation},{last})",
            start = case_text(&cases.start),
            non_zero = case_text(&cases.non_zero),
            concatenation = case_text(&cases.concatenation),
            last = case_text(&cases.last_column)
        ),
    }
}

fn case_text(case: &CaseResult) -> String {
    match case {
        CaseResult::Safe(cells) => format!("safe({cells})"),
        CaseResult::Unsafe(reasons) => format!("unsafe[{list}]", list = reasons.join("+")),
    }
}

fn drawn_text(drawn: &Drawn<'_>) -> String {
    match drawn {
        Drawn::Itself { cluster, span } => format!("itself({cluster},cells={span})"),
        // The payload is hashed by the caller. A length-only draw would miss a fallback
        // whose spelling changed and whose length did not.
        Drawn::Fallback(text) => format!("fallback({text})"),
    }
}

fn placed_text(placed: &Placed<'_>) -> String {
    let at = placed.at;
    match &placed.cell {
        hoh_width_nostd::width::Cell::Head { cluster, span } => {
            format!("H({cluster},cells={span})@{at}")
        }
        hoh_width_nostd::width::Cell::Continuation => format!("C@{at}"),
        hoh_width_nostd::width::Cell::Fallback(ch) => format!("F{ch}@{at}"),
    }
}
