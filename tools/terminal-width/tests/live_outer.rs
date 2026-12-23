//! The measurer's two looks at the outer screen, on a real tmux 3.6 (DC-T07S4B2-STEP2 Amendment 7, L1): what tmux's own
//! drawing leaves there, and what its redraw does. `measure --items` goes through `Transport::measure` like the whole
//! corpus. Ignored in an ordinary run: it starts a private tmux server and a loopback sshd, and the measurer refuses any
//! other tmux than the committed platform's (CI's is older). tui-pty's regeneration phase measures both items each time
//! and compares them with the committed tables. To run it, holding the machine test slot:
//! `cargo test -p hoh-terminal-width --locked --test live_outer -- --ignored`

#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

mod measurer;

use hoh_client::width::PathTable;
use measurer::{R, measurer, root};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// A fresh directory of this test's own, away with it.
struct Out(PathBuf);

impl Drop for Out {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The table of `items` on `path`, and the outer bytes of the first repetition, one string a stage.
fn measured(path: &str, items: &str) -> R<(Value, Vec<Vec<String>>)> {
    let out = root().join(".hoh-dev/self-tests");
    std::fs::create_dir_all(&out)?;
    let out = Out(out.join(format!("live-outer-{}-{path}", std::process::id())));
    let run = Command::new(measurer()?)
        .args(["measure", "--path", path, "--items", items, "--out"])
        .arg(&out.0)
        .current_dir(root())
        .stdin(Stdio::null())
        .output()?;
    if !run.status.success() {
        return Err(String::from_utf8_lossy(&run.stderr).into());
    }
    let table = serde_json::from_slice(&std::fs::read(out.0.join(format!("{path}.json")))?)?;
    let raw = Command::new("gzip")
        .args(["-dc"])
        .arg(out.0.join(format!("raw/{path}.jsonl.gz")))
        .output()?;
    let wires = String::from_utf8(raw.stdout)?
        .lines()
        .map(|line| -> R<Vec<String>> {
            let record: Value = serde_json::from_str(line)?;
            let stages: Vec<Vec<u8>> = serde_json::from_value(record["repetitions"][0][1].clone())?;
            Ok(stages
                .iter()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .collect())
        })
        .collect::<R<_>>()?;
    Ok((table, wires))
}

fn stages(observation: &Value) -> Vec<&Value> {
    let cases = observation["cases"].as_array().into_iter().flatten();
    cases
        .flat_map(|case| [&case["before_ruler"], &case["after_ruler"]])
        .collect()
}

/// tmux writes the bare base of 261D-FE0F, counts it as two columns and goes back two when FE0F comes; the outer
/// terminal had drawn it in one. A user sees the row one column to the left until tmux draws it again.
#[test]
#[ignore = "starts a private tmux 3.6 server and a loopback sshd; run it in the machine test slot"]
fn t07s4_inside_tmux_261d_fe0f_shifts_the_outer_row_and_4e00_does_not() -> R {
    for path in ["tmux", "ssh-tmux"] {
        let (table, wires) = measured(path, "4E00,261D-FE0F")?;
        let of = |entry: &Value| -> R<Value> {
            let at = entry["observation"].as_u64().ok_or("an observation")?;
            Ok(table["observations"][usize::try_from(at)?].clone())
        };
        let (ideograph, pointing) = (of(&table["ranges"][0])?, of(&table["sequences"][0])?);

        assert_eq!(ideograph["cells"], json!(2), "{path}");
        assert_eq!(ideograph["unsafe_reasons"], json!([]), "{path}");
        let live = |observation: &Value| -> Vec<bool> {
            let stages = stages(observation);
            stages.iter().map(|s| s.get("live").is_some()).collect()
        };
        assert_eq!(live(&ideograph), [false; 8], "{path}");

        assert_eq!(pointing["cells"], Value::Null, "{path}");
        assert_eq!(
            pointing["unsafe_reasons"],
            json!(["live-outer-drift"]),
            "{path}"
        );
        // Alone behind the neighbour and twice; at column 0 and on a new row tmux goes back with a carriage return.
        let drifts = [false, false, true, false, true, false, false, false];
        assert_eq!(live(&pointing), drifts, "{path}");
        // Behind `L` in column 4: the glyph's head in column 4 in place of the neighbour, in column 5 after the redraw.
        let stage = &pointing["cases"][1]["before_ruler"];
        let heads = |screen: &Value| -> Vec<Value> {
            let cells = screen["cells"].as_array().into_iter().flatten();
            cells.filter(|c| c[4] == json!(false)).cloned().collect()
        };
        assert_eq!(
            heads(&stage["live"]),
            [json!([1, 4, [-1, -2], true, false])],
            "{path}"
        );
        let after = [
            json!([1, 4, [76], false, false]),
            json!([1, 5, [-1, -2], true, false]),
        ];
        assert_eq!(heads(&stage["outer"]), after, "{path}");
        assert_eq!(stage["live"]["cursor"], json!([1, 6]), "{path}");
        assert_eq!(stage["outer"]["cursor"], json!([1, 7]), "{path}");

        // Both looks are in the raw record: tmux's drawing, the marker, then its redraw and the other marker.
        for wire in wires.iter().flatten() {
            let (drawn, rest) = wire.split_once("\x1b[998n").ok_or("no live marker")?;
            assert!(!drawn.contains("\x1b[K"), "{path}: {wire:?}");
            assert!(
                rest.contains("\x1b[K") && rest.contains("\x1b[999n"),
                "{path}: {wire:?}"
            );
        }
        let drawn = "L\u{261d}\x08\x08\u{261d}\u{fe0f}\x1b[998n";
        assert!(wires[1][2].contains(drawn), "{path}: {:?}", wires[1][2]);

        let bytes = serde_json::to_vec(&table)?;
        let table = PathTable::from_measurements_json(&bytes).map_err(|e| format!("{e:?}"))?;
        let results = table
            .case_results("\u{261d}\u{fe0f}")
            .ok_or("case results")?;
        let reasons: Vec<String> = results.union_reasons().into_iter().collect();
        assert_eq!(reasons, ["live-outer-drift"], "{path}");
    }
    Ok(())
}
