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
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// A directory this test made itself, away with it. The measurer makes its own beneath.
struct Out(PathBuf);

impl Out {
    fn new(name: &str) -> R<Self> {
        let dir = directory(name);
        std::fs::create_dir_all(dir.parent().ok_or("a parent")?)?;
        // Not one that is there already: it is somebody else's, and nothing here may remove it.
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

/// The directory the shell of the test below made, away with what the shell put into it, however the test ends.
struct Planted(PathBuf);

impl Drop for Planted {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("prior"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn directory(name: &str) -> PathBuf {
    let own = format!("live-outer-{}-{name}", std::process::id());
    root().join(".hoh-dev/self-tests").join(own)
}

impl Drop for Out {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The table of `items` on `path`, and the outer bytes of the first repetition, one string a stage.
fn measured(name: &str, path: &str, items: &str) -> R<(Value, Vec<Vec<String>>)> {
    let own = Out::new(name)?;
    let out = own.0.join("measured");
    let run = Command::new(measurer()?)
        .args(["measure", "--path", path, "--items", items, "--out"])
        .arg(&out)
        .current_dir(root())
        .stdin(Stdio::null())
        .output()?;
    if !run.status.success() {
        return Err(String::from_utf8_lossy(&run.stderr).into());
    }
    let table = serde_json::from_slice(&std::fs::read(out.join(format!("{path}.json")))?)?;
    let raw = Command::new("gzip")
        .args(["-dc"])
        .arg(out.join(format!("raw/{path}.jsonl.gz")))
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
        let (table, wires) = measured(path, path, "4E00,261D-FE0F")?;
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

/// When `disturb` goes to the measurer's own tmux.
enum When {
    /// Between the attachment and the first item.
    Before,
    /// From the first item on.
    During,
}

/// What the measurer says of a run on `tmux` whose private server gets the command `disturb` from outside.
fn disturbed(name: &str, count: &str, when: When, disturb: &[&str]) -> R<String> {
    let own = Out::new(name)?;
    let out = own.0.join("measured");
    let mut run = Command::new(measurer()?)
        .args(["measure", "--path", "tmux", "--count", count, "--out"])
        .arg(&out)
        .current_dir(root())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut said = BufReader::new(run.stderr.take().ok_or("stderr")?);
    let done = (|| -> R {
        let mut line = String::new();
        said.read_line(&mut line)?;
        let infrastructure = line
            .trim_end()
            .strip_prefix("owned infrastructure directory: ")
            .ok_or_else(|| line.clone())?;
        let infrastructure = Path::new(infrastructure);
        // The server is known once the measurer has registered it; the attachment's bytes are written when it is over.
        let ready = match when {
            When::Before => infrastructure.join("control.owner.json"),
            When::During => out.join("attach.bytes"),
        };
        while !ready.is_file() {
            if let Some(status) = run.try_wait()? {
                return Err(format!("the measurer ended first: {status}").into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let told = Command::new("tmux")
            .arg("-S")
            .arg(infrastructure.join("tmux.sock"))
            .args(disturb)
            .output()?;
        if !told.status.success() {
            return Err(String::from_utf8_lossy(&told.stderr).into());
        }
        Ok(())
    })();
    // It ends by itself either way, and takes its server with it.
    let mut error = String::new();
    for line in said.lines() {
        error.push_str(&line?);
    }
    let status = run.wait()?;
    done?;
    assert_eq!(
        status.code(),
        Some(1),
        "{disturb:?} was not noticed: {error}"
    );
    assert!(!out.join("tmux.json").exists(), "{disturb:?} left a table");
    Ok(error)
}

/// T07S4-R-100: another window size and a status line make tmux draw by itself, each in its own way.
#[test]
#[ignore = "starts a private tmux 3.6 server; run it in the machine test slot"]
fn t07s4_a_run_in_which_tmux_drew_by_itself_fails_at_that_stage() -> R {
    let size = |x, y| ["resize-window", "-t", "width", "-x", x, "-y", y];
    let status = ["set-option", "-g", "status", "on"];
    for (name, when, disturb) in [
        ("smaller", When::During, &size("126", "7")[..]),
        ("taller", When::Before, &size("128", "9")),
        ("status", When::During, &status),
    ] {
        let error = disturbed(name, "1000", when, disturb)?;
        assert!(
            error.contains("tmux drew by itself during a stage"),
            "{name}: {error}"
        );
    }
    Ok(())
}

/// T07S4-R-100: what changes no byte of a stage, here a window behind the measured one, is noticed at the end of the run by
/// the sizes tmux gives.
#[test]
#[ignore = "starts a private tmux 3.6 server; run it in the machine test slot"]
fn t07s4_a_run_that_ends_with_another_size_fails() -> R {
    let mut behind = vec!["new-window", "-d", "-t", "width", "exec sleep 60", ";"];
    behind.extend(["resize-window", "-t", "width:1", "-x", "100", "-y", "5"]);
    let error = disturbed("behind", "2", When::Before, &behind)?;
    let sizes = r#"at the end tmux has the terminals ["128x8"] and the panes ["128x8", "100x5"]"#;
    assert!(error.contains(sizes), "{error}");
    Ok(())
}

/// T07S4-R-102: a directory of the same name that was there before belongs to somebody else and stays. Theirs is made in a
/// directory of this test's own.
#[test]
fn t07s4_a_directory_this_test_did_not_make_is_not_removed() -> R {
    let own = Out::new("taken")?;
    let theirs = own.0.join("theirs");
    std::fs::create_dir(&theirs)?;
    let kept = theirs.join("kept");
    std::fs::write(&kept, b"theirs")?;
    let refused = measured("taken/theirs", "tmux", "4E00");
    let still = std::fs::read(&kept);
    let error = refused.err().ok_or("measured into it")?.to_string();
    assert!(error.contains("File exists"), "{error}");
    assert_eq!(still?, b"theirs");
    Ok(())
}

/// T07S4-R-202: the test above in a process whose number somebody else's directory carries already. The directory is made
/// for that process here, by the shell it replaces.
#[test]
fn t07s4_the_collision_test_removes_nobody_else_s_directory() -> R {
    let ours = directory("taken");
    let ours = ours.to_str().ok_or("a path")?;
    let number = format!("-{}-", std::process::id());
    let (front, back) = ours.split_once(&number).ok_or("no process number")?;
    // 96: no directory was made, so none is removed; 97: it was made and is empty or cut.
    let plant = r#"mkdir -p "${1%/*}" && mkdir "$1-$$-$2" || exit 96
        echo prior > "$1-$$-$2/prior" || exit 97
        exec "$0" --exact t07s4_a_directory_this_test_did_not_make_is_not_removed"#;
    let run = Command::new("sh")
        .args(["-c", plant])
        .arg(std::env::current_exe()?)
        .args([front, back])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let theirs = PathBuf::from(format!("{front}-{}-{back}", run.id()));
    let status = run.wait_with_output()?.status;
    assert_ne!(status.code(), Some(96), "no directory of its own");
    let theirs = Planted(theirs);
    assert_ne!(status.code(), Some(97), "nothing was put into it");
    let prior = std::fs::read(theirs.0.join("prior")).map_err(|error| error.to_string());
    assert_eq!(
        prior,
        Ok(b"prior\n".to_vec()),
        "the test ended with {status}"
    );
    Ok(())
}
