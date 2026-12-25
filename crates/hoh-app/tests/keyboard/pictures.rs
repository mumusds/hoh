//! What the S3 clauses ([`super::clauses`]) add to a settled look (Amendment 17): the pictures hoh itself drew behind a change of
//! the terminal's size before the output came to rest (S3-30), and the one way they wait for anything (S3-31).

use super::clauses::{Judge, Look, QUIET, SENTINEL_AFTER, timeline, uncounted};
use super::{WAIT, world};
use crate::pty::R;
use serde_json::Value;
use std::cell::RefCell;
use std::time::{Duration, Instant};

/// Run `wait`, which gives up at `limit` by itself, and ask the clock when it comes back: a yes behind the limit is late (S3-31).
/// Most of the waits the tests share ask it only before a no, and a clause calls none of them but through this. One that has
/// several waits in it, each with that limit, has it for all of them together.
pub(super) fn in_time<T>(what: &str, limit: Duration, wait: impl FnOnce(Duration) -> R<T>) -> R<T> {
    let end = Instant::now() + limit;
    let got = wait(limit).map_err(|e| format!("{what}: {e}"))?;
    if Instant::now() >= end {
        return Err(format!("{what}: not in time").into());
    }
    Ok(got)
}

/// What `read` gives once it gives something, within the clause's limit; what it gives behind that is late (S3-29).
pub(super) fn until<T>(what: &str, read: impl Fn() -> R<Option<T>>) -> R<T> {
    until_by(Instant::now() + WAIT, what, read)
}

/// What `read` gives once the shell's last word is in it (S3-11). The shell says it after hoh has ended, on the same
/// terminal, so nothing of the session comes later; that hoh has left the screen, or that the shell is ready, does not say
/// that the rest has arrived. A source that cannot be read is an error at once.
pub(super) fn to_the_end(what: &str, read: impl Fn() -> R<Vec<u8>>) -> R<Vec<u8>> {
    until(&format!("{SENTINEL_AFTER} in {what}"), || {
        let bytes = read()?;
        let said = String::from_utf8_lossy(&bytes).contains(SENTINEL_AFTER);
        Ok(said.then_some(bytes))
    })
}

/// What `read` gives once it gives something; what it gives behind `end` is late (S3-29).
pub(crate) fn until_by<T>(end: Instant, what: &str, read: impl Fn() -> R<Option<T>>) -> R<T> {
    loop {
        let got = read().map_err(|e| format!("{what}: {e}"))?;
        match got {
            _ if Instant::now() >= end => return Err(format!("{what}: not in time").into()),
            Some(got) => return Ok(got),
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// What hoh wrote behind a change of size.
pub(super) struct Anew {
    /// Its own bytes, from the change to the first look behind it: on a tmux path the pane's, elsewhere the terminal's.
    pub(super) bytes: Vec<u8>,
    /// The host's last event in the last look before the change.
    pub(super) since: u64,
}

/// hoh's own bytes from byte `from` on up to `look`, once `read` has all of them and nothing came for [`QUIET`]: a terminal of
/// its size that got them shows what the pane showed, with the cursor in the same place. The tap is written by a process beside
/// tmux: it may be behind the terminal the look was taken at, and hoh may have drawn more since. So it is the last end of a draw
/// where that is so.
fn whole(read: &dyn Fn() -> R<Vec<u8>>, from: usize, look: &Look, end: Instant) -> R<Vec<u8>> {
    let Some(pane) = &look.pane else {
        return Ok(read()?[from..look.at].to_vec());
    };
    let pane: Vec<&str> = pane.iter().map(|row| row.trim_end_matches(' ')).collect();
    let seen = RefCell::new((0, Instant::now(), String::new()));
    let got = until_by(end, "the pane's own bytes, all of them", || {
        let bytes = read()?;
        let new = bytes.get(from..).ok_or("the tap is shorter than it was")?;
        let mut seen = seen.borrow_mut();
        if bytes.len() != seen.0 {
            (seen.0, seen.1) = (bytes.len(), Instant::now());
        }
        if seen.1.elapsed() < QUIET {
            return Ok(None);
        }
        seen.2 = look.made_of(new)?.to_string();
        // Before the first clear the tap may begin in the middle of a draw.
        let first = new.windows(CLEAR.len()).position(|some| some == CLEAR);
        let (mut at, mut same) = (first.unwrap_or(new.len()), None);
        while let (Some(end), _) = draw_end(&new[at..])? {
            at += end;
            let shown = look.made_of(&new[..at])?;
            if shown.texts(0..look.size().0) == pane && shown.cursor() == look.cursor() {
                same = Some(new[..at].to_vec());
            }
        }
        Ok(same)
    });
    got.map_err(|e| format!("{e}; they show\n{}\nthe look is\n{look}", seen.borrow().2).into())
}

/// What ends the cells of every draw, also of one that changes none (ratatui-crossterm, the end of `draw`).
const CELLS_END: &[u8] = b"\x1b[39m\x1b[49m\x1b[59m\x1b[0m";
const CLEAR: &[u8] = b"\x1b[2J";
const SHOW: &[u8] = b"\x1b[?25h";
const HIDE: &[u8] = b"\x1b[?25l";

/// Where the first draw in `bytes` ends, if it does, and whether anything is printed. Its cells end with [`CELLS_END`]; at once
/// behind that ratatui (`apply_buffer_with_cursor`) writes the cursor: shown and put in its place, `ESC[?25h ESC[<row>;<column>H`,
/// or hidden, `ESC[?25l`. Anything else there is an error, and so is a cursor before it (S3-32): searched for, a missing end
/// would be found in the next draw.
fn draw_end(bytes: &[u8]) -> Result<(Option<usize>, bool), String> {
    let find = |what: &[u8]| bytes.windows(what.len()).position(|some| some == what);
    let cells = find(CELLS_END);
    let said = |what: &str, at: usize| {
        let from = String::from_utf8_lossy(&bytes[at..bytes.len().min(at + 40)]);
        Err(format!("{what}: {from:?}"))
    };
    if let Some(at) = find(SHOW).into_iter().chain(find(HIDE)).min()
        && cells.is_none_or(|cells| at < cells)
    {
        return said("the cursor before the end of a draw's cells", at);
    }
    let Some(at) = cells.map(|at| at + CELLS_END.len()) else {
        return Ok((None, prints(bytes)));
    };
    let rest = &bytes[at..];
    if rest.starts_with(HIDE) {
        return Ok((Some(at + HIDE.len()), true));
    }
    let Some(place) = rest.strip_prefix(SHOW) else {
        return match SHOW.starts_with(rest) || HIDE.starts_with(rest) {
            true => Ok((None, true)),
            false => said("a draw's end without the cursor", at),
        };
    };
    // Two numbers, as `MoveTo` writes them.
    let Some(place) = place.strip_prefix(b"\x1b[") else {
        return match b"\x1b[".starts_with(place) {
            true => Ok((None, true)),
            false => said("the cursor is shown and not put in its place", at),
        };
    };
    let args = place
        .iter()
        .take_while(|byte| matches!(byte, b'0'..=b'9' | b';'));
    let args = &place[..args.count()];
    let numbers: Vec<_> = args.split(|byte| *byte == b';').collect();
    match (place.get(args.len()), &numbers[..]) {
        (None, [_]) => Ok((None, true)),
        (None, [row, _]) if !row.is_empty() => Ok((None, true)),
        (Some(b'H'), [row, column]) if !row.is_empty() && !column.is_empty() => {
            let place = SHOW.len() + b"\x1b[".len() + args.len() + 1;
            Ok((Some(at + place), true))
        }
        _ => said("the cursor is shown and not put in its place", at),
    }
}

/// Whether there is text in `bytes`, or a sequence that is cut off.
fn prints(bytes: &[u8]) -> bool {
    let mut at = 0;
    while let Some(rest) = bytes.get(at..).filter(|rest| !rest.is_empty()) {
        let last = rest.iter().skip(2).position(|b| (0x40..0x7f).contains(b));
        match last.filter(|_| rest.starts_with(b"\x1b[")) {
            Some(n) => at += n + 3,
            None => return true,
        }
    }
    false
}

/// Where a clear begins in `bytes`.
fn clears(bytes: &[u8]) -> Vec<usize> {
    let all = bytes.windows(CLEAR.len()).enumerate();
    all.filter_map(|(at, four)| (four == CLEAR).then_some(at))
        .collect()
}

/// The pictures in `bytes`, each from a clear to the end of the draw behind it. Behind a clear for which nothing was printed and
/// no draw ended before the next there is none: ratatui clears twice for a narrower terminal. What comes behind a draw's end
/// without a clear is a later change, for which the settled look answers.
fn pictures(bytes: &[u8]) -> Result<Vec<&[u8]>, String> {
    let mut at = clears(bytes);
    at.push(bytes.len());
    let mut all = Vec::new();
    for two in at.windows(2) {
        let part = &bytes[two[0]..two[1]];
        match draw_end(&part[CLEAR.len()..])? {
            (Some(end), _) => all.push(&part[..CLEAR.len() + end]),
            (None, false) => {}
            (None, true) => {
                let part = String::from_utf8_lossy(part);
                return Err(format!("a picture was not finished: {part:?}"));
            }
        }
    }
    Ok(all)
}

/// S3-30: every picture behind the change of size was one of this size, whole and right when it was drawn. On an empty terminal
/// of the size of `look`, the first that rests, it is what `judge`, who has judged that look, accepts with the host's events up
/// to one of those between the look before the change and this one: hoh may have drawn it before the later ones came. What the
/// judge leaves to hoh is what it is in `look` ([`beside`]). There is at least one. The same right picture twice is not found out.
/// The last event that each shows.
fn first(anew: &Anew, look: &Look, judge: &Judge) -> Result<Vec<u64>, String> {
    let all = pictures(&anew.bytes)?;
    if all.is_empty() {
        return Err("no picture was drawn behind the change of size".to_owned());
    }
    let events = look.events.borrow();
    let since = events
        .iter()
        .position(|e| e["seq"].as_u64() == Some(anew.since));
    let since = since.ok_or("a look without the host's events before the change")?;
    let mut shown = Vec::new();
    for (n, bytes) in all.iter().enumerate() {
        let picture = look.made_of(bytes).map_err(|e| e.to_string())?;
        let mut why = "it shows the last of none of the events that may be in it".to_owned();
        let good = (since..events.len()).rev().find(|last| {
            picture.events.replace(events[..=*last].to_vec());
            let said = match picture.follows() {
                true => judge(&picture).and_then(|()| beside(&picture, look)),
                false => return false,
            };
            said.map_err(|e| why = e).is_ok()
        });
        let Some(last) = good else {
            let of = all.len();
            return Err(format!(
                "picture {n} of {of} behind the change of size: {why}\n{picture}"
            ));
        };
        shown.extend(events[last]["seq"].as_u64());
    }
    Ok(shown)
}

/// What the judge of a settled look cannot say of a picture before it, above all for the first look of a size, whose rows are all
/// hoh's own: the cursor and the timeline are where they are in `look`; and if no event came since, so is every row that was not
/// computed, but for the numbers of the clock and the counters outside the timeline.
fn beside(picture: &Look, look: &Look) -> Result<(), String> {
    let place = |look: &Look| (look.cursor(), timeline(look).ok());
    let (is, due) = (place(picture), place(look));
    if is != due {
        return Err(format!(
            "the cursor and the timeline are at {is:?}, in the settled look at {due:?}"
        ));
    }
    if picture.events.borrow().len() < look.events.borrow().len() {
        return Ok(());
    }
    let computed = picture.computed.borrow();
    for y in (0..look.size().0).filter(|y| !computed.contains(y)) {
        let (is, then) = (picture.text(y), look.text(y));
        let counts = !due.1.as_ref().is_some_and(|rows| rows.contains(&y));
        if is != then && !(counts && uncounted(&is) == uncounted(&then)) {
            return Err(format!("row {y} is {is:?}, in the settled look {then:?}"));
        }
    }
    Ok(())
}

/// What hoh wrote behind the change of size at byte `from` of its own, whose [`first`] pictures `judge` accepts.
pub(super) fn judged(
    read: &dyn Fn() -> R<Vec<u8>>,
    (from, since): (usize, u64),
    look: &Look,
    judge: &Judge,
    end: Instant,
) -> R<Anew> {
    let bytes = whole(read, from, look, end)?;
    let anew = Anew { bytes, since };
    let shown = first(&anew, look, judge)?;
    let (size, last) = (look.size(), look.events.borrow().last().cloned());
    let last = last.map(|event| event["seq"].clone());
    eprintln!("S3_PICTURES {size:?}, events {since} to {last:?}: {shown:?}");
    Ok(anew)
}

/// S3-33: hoh is gone, its last word is in its own bytes, and behind each judged part of them (from the change of size to its
/// look) no clear begins before the next change, or the end: a picture that came into the tap behind the look was not judged. The
/// clears are found in all of the bytes: the next change may have taken its place inside one.
pub(super) fn the_rest(
    read: &dyn Fn() -> R<Vec<u8>>,
    judged: &[(usize, usize)],
    end: Instant,
) -> R {
    if judged.is_empty() {
        return Ok(());
    }
    let there = |bytes: &[u8]| bytes.windows(8).any(|some| some == b"\x1b[?1049l");
    let all = until_by(end, "hoh's last word", || {
        Ok(Some(read()?).filter(|bytes| there(bytes)))
    })?;
    let clears = clears(&all);
    for (n, (_, last)) in judged.iter().enumerate() {
        let next = judged.get(n + 1).map_or(all.len(), |(from, _)| *from);
        let rest = all.get(*last..next).ok_or("hoh's own bytes overlap")?;
        if clears.iter().any(|at| (*last..next).contains(at)) {
            let rest = String::from_utf8_lossy(rest);
            return Err(format!("a picture behind the look that nobody judged: {rest:?}").into());
        }
    }
    Ok(())
}

/// `look` as one draw of hoh's, from its clear on.
fn drawn(look: &Look) -> Vec<u8> {
    let mut bytes = CLEAR.to_vec();
    for y in 0..look.size().0 {
        bytes.extend(format!("\x1b[{};1H{}", y + 1, look.text(y)).into_bytes());
    }
    bytes.extend(end_at(look.cursor()));
    bytes
}

/// The end of a draw that leaves the cursor there; a draw that changes nothing is no more than this.
fn end_at(cursor: Option<(u16, u16)>) -> Vec<u8> {
    match cursor {
        Some((y, x)) => {
            let place = format!("\x1b[{};{}H", y + 1, x + 1);
            [CELLS_END, SHOW, place.as_bytes()].concat()
        }
        None => [CELLS_END, HIDE].concat(),
    }
}

/// Draws with the cursor there that lack a part of their end, each with the next one behind it, which changes nothing and has it
/// whole (S3-32).
fn unended(cells: &[u8], cursor: Option<(u16, u16)>) -> Vec<(&'static str, Vec<u8>)> {
    let end = end_at(cursor);
    let word = &end[CELLS_END.len()..];
    let mut all = vec![("its styles left on", [cells, word, &end].concat())];
    if cursor.is_some() {
        let place = &word[SHOW.len()..];
        all.extend([
            (
                "the cursor not placed",
                [cells, CELLS_END, SHOW, &end].concat(),
            ),
            (
                "the cursor not shown",
                [cells, CELLS_END, place, &end].concat(),
            ),
        ]);
    } else {
        all.push(("the cursor not hidden", [cells, CELLS_END, &end].concat()));
    }
    all
}

/// [`first`] refuses hoh's real bytes behind the change before `look` with one more picture before the right one, though the
/// screen ends as it was: the last one of the size before, `old`; the right one, half; the right one with one wrong cell, which
/// the next draw puts right; the right one without a part of its end, which the next draw has. It accepts them with the clear
/// twice.
pub(super) fn refuses(look: &Look, old: &Look, judge: &Judge) -> R {
    let anew = look.anew.as_ref().ok_or("not the first look of a size")?;
    let right = *pictures(&anew.bytes)?.last().ok_or("no picture")?;
    let with = |bytes: Vec<u8>| Anew {
        bytes,
        since: anew.since,
    };
    let end = end_at(look.cursor());
    let cells = right
        .strip_suffix(&*end)
        .ok_or("the draw's end is another")?;
    let cut = cells.len() / 2;
    let cut = cut + cells[cut..].iter().position(|b| *b == 0x1b).unwrap_or(0);
    let mut wrong = vec![
        ("the old size", [&drawn(old), right].concat()),
        ("half of it", [&right[..cut], right].concat()),
    ];
    wrong.extend(unended(cells, look.cursor()));
    for y in [0, look.size().0 - 1] {
        let at = format!("\x1b[{};1H", y + 1).into_bytes();
        let text = look.text(y);
        let was = text.chars().next().unwrap_or(' ').to_string();
        let twice = [cells, &at, b"|", &end, &at, was.as_bytes(), &end].concat();
        wrong.push(("a wrong cell", twice));
    }
    first(&with([CLEAR, right].concat()), look, judge)?;
    // No look has its cursor hidden: the same cells with that end, as far as an end is asked for (T07S3-R-552).
    let hidden = [cells, &end_at(None)].concat();
    if pictures(&hidden)? != [&hidden[..]] {
        return Err("the draw that hides the cursor is another".into());
    }
    for (what, bytes) in unended(cells, None) {
        if pictures(&bytes).is_ok() {
            return Err(format!("accepted with the cursor hidden: {what}").into());
        }
    }
    let due = look.made_of(right)?;
    for (what, bytes) in wrong {
        let screen = look.made_of(&bytes)?;
        if screen.texts(0..look.size().0) != due.texts(0..look.size().0) {
            return Err(format!("{what}: the screen does not end as it was:\n{screen}").into());
        }
        if first(&with(bytes), look, judge).is_ok() {
            return Err(format!("accepted before the right picture: {what}").into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::clauses::{Eyes, SENTINEL_BEFORE, event_line, judge, over, words};
    use super::super::tables::{pieces, wrapped};
    use super::*;
    use serde_json::json;
    use std::path::Path;

    /// S3-29 (T07S3-R-305): a look, or a file, that is good only behind the limit, because looking at it took longer than what was
    /// left, is not in time.
    #[test]
    fn t07s4b2c_judge_negative_a_look_behind_the_limit() -> R {
        let mut accepted = Vec::new();
        for (took, ok) in [(QUIET / 10, true), (QUIET * 10, false)] {
            let end = || Instant::now() + QUIET * 8;
            let slow = |_: &Look| {
                std::thread::sleep(took);
                true
            };
            let mut eyes = Eyes::new(3, 20)?;
            let look = eyes.rest(&|| b"good".to_vec(), &|_| Ok(None), &slow, end());
            let file = until_by(end(), "a file", || {
                std::thread::sleep(took);
                Ok(Some(()))
            });
            if (look.is_ok(), file.is_ok()) != (ok, ok) {
                accepted.push((took, look.is_ok(), file.is_ok()));
            }
        }
        assert!(
            accepted.is_empty(),
            "took, the look, the file: {accepted:?}"
        );
        Ok(())
    }

    #[test]
    fn t07s4b2c_judge_negative_missing_tap() {
        let none = Path::new("t07s3f1-no-tap-file");
        let missing =
            to_the_end("the pane's tap", || Ok(std::fs::read(none)?)).expect_err("no tap");
        assert!(missing.to_string().contains("tap"), "{missing}");
    }

    /// S3-11: hoh has left the screen before the shell above it has said its last word, and both arrive here later than the
    /// shell's `shell-ready`. What is judged ends with that word.
    #[test]
    fn t07s4b2c_the_session_ends_with_the_shell_s_last_word() -> R {
        let dir = tempfile::tempdir()?;
        let tap = dir.path().join("late.tap");
        let left = format!("{SENTINEL_BEFORE}\r\n\x1b[?1049h\x1b[?1049l");
        std::fs::write(&tap, &left)?;
        let rest = format!("\x1b[?2004h{SENTINEL_AFTER}\r\n");
        let late = {
            let (tap, rest) = (tap.clone(), rest.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                std::fs::write(&tap, format!("{left}{rest}"))
            })
        };
        let got = to_the_end("the tap", || Ok(std::fs::read(&tap)?))?;
        late.join().map_err(|_| "the late writer")??;
        let said = String::from_utf8_lossy(&got);
        assert!(said.ends_with(&rest), "judged before the end: {said:?}");
        Ok(())
    }

    /// The host's events of these numbers.
    fn events(seqs: std::ops::RangeInclusive<u64>) -> Vec<Value> {
        let event = |seq| {
            let payload =
                json!({"tracking": "proc", "attempt_id": format!("dev/{seq}"), "reason": "none"});
            json!({"seq": seq, "kind": "attempt.tracking", "payload_json": payload.to_string()})
        };
        seqs.map(event).collect()
    }

    /// The lines of its events from the first row, the composer at the bottom.
    fn listed(look: &Look) -> Result<(), String> {
        let (rows, cols) = look.size();
        let events = look.events.borrow();
        let lines = events.iter().filter_map(event_line);
        let lines = lines.flat_map(|line| wrapped(pieces(&line), cols));
        let mut want: Vec<_> = lines.map(super::super::clauses::Row::Is).collect();
        want.resize_with(usize::from(rows - 1), || words(""));
        want.push(words("> "));
        judge(look, &want, Some((rows - 1, 2)))
    }

    /// One draw of [`listed`] for these events, and the look at a terminal of this size that got it.
    fn made(rows: u16, cols: u16, events: Vec<Value>) -> R<(Vec<u8>, Look)> {
        let mut at = 0;
        let mut bytes = CLEAR.to_vec();
        for row in events
            .iter()
            .filter_map(event_line)
            .flat_map(|line| wrapped(pieces(&line), cols))
        {
            at += 1;
            let text: String = row.iter().map(|(text, _)| text.as_str()).collect();
            bytes.extend(format!("\x1b[{at};1H{text}").into_bytes());
        }
        bytes.extend(format!("\x1b[{rows};1H> ").into_bytes());
        bytes.extend(end_at(Some((rows - 1, 2))));
        let mut eyes = Eyes::new(rows, cols)?;
        eyes.feed(&bytes)?;
        let look = eyes.look(None);
        look.events.replace(events);
        listed(&look)?;
        Ok((bytes, look))
    }

    /// S3-30 (T07S3-R-400): what hoh drew before it came to rest at a new size is judged, picture by picture.
    #[test]
    fn t07s4b2c_judge_negative_a_first_picture() -> R {
        let (right, look) = made(16, 30, events(1..=3))?;
        let (narrow, _) = made(16, 20, events(1..=3))?;
        let (wide, _) = made(16, 60, events(1..=3))?;
        let (low, _) = made(12, 30, events(1..=3))?;
        let (earlier, _) = made(16, 30, events(1..=2))?;
        let (older, _) = made(16, 30, events(1..=1))?;
        let half = &right[..right.len() / 2];
        let cells = right.strip_suffix(&*end_at(look.cursor())).ok_or("end")?;
        let end = end_at(look.cursor());
        let wrong = [cells, b"\x1b[1;1Hx", &end, b"\x1b[1;1H#", &end].concat();
        let late = [&earlier[..], &right[CLEAR.len()..]].concat();
        let blank = [CLEAR, b"\x1b[m", &end].concat();
        let cases: [(&str, Vec<u8>, bool); 14] = [
            ("the right one", right.clone(), true),
            ("two clears", [CLEAR, &right].concat(), true),
            ("the right one twice", [&right[..], &right].concat(), true),
            ("an event came behind it", late.clone(), true),
            (
                "cleared for the event",
                [&earlier[..], &right].concat(),
                true,
            ),
            ("narrower", [&narrow[..], &right].concat(), false),
            ("wider", [&wide[..], &right].concat(), false),
            ("lower", [&low[..], &right].concat(), false),
            ("half", [half, &right].concat(), false),
            ("a wrong cell", wrong, false),
            ("blank", [&blank[..], &right].concat(), false),
            (
                "older than the look before",
                [&older[..], &right].concat(),
                false,
            ),
            ("not finished", cells.to_vec(), false),
            ("none", Vec::new(), false),
        ];
        let mut other = Vec::new();
        for (what, bytes, ok) in cases {
            let said = first(&Anew { bytes, since: 2 }, &look, &listed);
            if said.is_ok() != ok {
                other.push((what, said));
            }
        }
        assert!(other.is_empty(), "not as due: {other:#?}");
        Ok(())
    }

    /// S3-32 (T07S3-R-500): where a draw ends is asked, not searched: what is missing there is not taken from the next draw.
    #[test]
    fn t07s4b2c_judge_negative_an_end_of_a_draw_left_out() -> R {
        let mut other = Vec::new();
        // A place is two numbers (T07S3-R-551).
        for place in ["29;3;", "29", ";3", "29;", ";", "", "29;;3", "29;3m"] {
            let bytes = [
                b"text",
                CELLS_END,
                SHOW,
                format!("\x1b[{place}H").as_bytes(),
            ]
            .concat();
            if draw_end(&bytes).is_ok() {
                other.push((None, format!("the place {place:?}")));
            }
        }
        for cursor in [Some((28, 2)), None] {
            let cells = [CLEAR, b"\x1b[2;3Htext"].concat();
            let right = [&cells[..], &end_at(cursor)].concat();
            // Whole, and whole with a draw behind it that changes nothing: one picture, up to its own end.
            for bytes in [right.clone(), [&right[..], &end_at(cursor)].concat()] {
                if pictures(&bytes) != Ok(vec![&right[..]]) {
                    other.push((cursor, "whole".to_owned()));
                }
            }
            for (what, bytes) in unended(&cells, cursor) {
                if pictures(&bytes).is_ok() {
                    other.push((cursor, what.to_owned()));
                }
            }
            // Cut off anywhere in its end: not finished, and never an end.
            for cut in cells.len()..right.len() {
                let part = &right[CLEAR.len()..cut];
                if draw_end(part) != Ok((None, true)) || pictures(&right[..cut]).is_ok() {
                    other.push((cursor, format!("cut at {cut}")));
                }
            }
        }
        assert!(other.is_empty(), "not as due: {other:?}");
        Ok(())
    }

    /// S3-33 (T07S3-R-502): the tap looked whole at the look, and was not: a picture came into it later, up to the next change of
    /// size or to the end of the session.
    #[test]
    fn t07s4b2c_judge_negative_a_picture_late_in_the_tap() -> R {
        let (right, _) = made(16, 30, events(1..=3))?;
        let old = made(16, 20, events(1..=3))?.0;
        let line = [b"\x1b[3;1Ha line", &end_at(Some((15, 2)))[..]].concat();
        let (n, left) = (right.len(), b"\x1b[?1049l");
        let said = |parts: &[&[u8]], judged: &[(usize, usize)]| {
            let bytes = parts.concat();
            the_rest(&|| Ok(bytes.clone()), judged, Instant::now() + QUIET)
        };
        // Two changes of size, each with its picture and a line drawn later.
        let two = [(1, 1 + n), (1 + n + line.len(), 1 + n + line.len() + n)];
        said(&[b"0", &right, &line, &right, &line, left], &two)?;
        said(&[b"0", &right, &old, left], &[])?;
        for (what, parts, judged) in [
            (
                "before the end",
                &[b"0", &right[..], &old, left][..],
                &two[..1],
            ),
            (
                "before the next change",
                &[b"0", &right, &old, &right, left],
                &[(1, 1 + n), (1 + n + old.len(), 1 + n + old.len() + n)],
            ),
            ("no last word", &[b"0", &right, &line], &two[..1]),
        ] {
            assert!(said(parts, judged).is_err(), "accepted: {what}");
        }
        Ok(())
    }

    /// S3-33 (T07S3-R-550): the tap ended inside the clear of a late picture as the next change of size took its place. Either
    /// the part before it has the picture, or the look of the next size does.
    #[test]
    fn t07s4b2c_judge_negative_a_change_of_size_inside_a_late_clear() -> R {
        let (right, look) = made(16, 30, events(1..=3))?;
        let old = made(16, 20, events(1..=3))?.0;
        let (n, left) = (right.len(), b"\x1b[?1049l");
        let all = [&right[..], &old, &right, left].concat();
        let seen = |from: usize| {
            let bytes = all[from..all.len() - left.len()].to_vec();
            let looked = first(&Anew { bytes, since: 3 }, &look, &listed).is_ok();
            let judged = [(0, n), (from, all.len() - left.len())];
            let rest = the_rest(&|| Ok(all.clone()), &judged, Instant::now() + QUIET).is_ok();
            (looked, rest)
        };
        let accepted: Vec<_> = (0..=CLEAR.len())
            .filter(|cut| seen(n + cut) == (true, true))
            .collect();
        assert!(accepted.is_empty(), "accepted, cut at {accepted:?}");
        assert_eq!(seen(n + old.len()), (true, false), "between the pictures");
        Ok(())
    }

    /// S3-34 (T07S3-R-501): the child has its session, but it is looked at behind the limit.
    #[test]
    fn t07s4b2c_judge_negative_a_session_seen_behind_the_limit() -> R {
        let mut child = std::process::Command::new("setsid")
            .args(["sleep", "30"])
            .spawn()?;
        let what = std::ffi::OsStr::new("sleep");
        let led = |left| world::leads_by(child.id(), what, false, Instant::now() + left);
        let (there, late) = (led(WAIT), led(Duration::ZERO));
        child.kill()?;
        child.wait()?;
        there?;
        assert!(late.is_err(), "a yes behind the limit");
        Ok(())
    }

    /// S3-30: rows a settled look does not have to answer for, in the first look of a size: hoh's own, which the judge
    /// accepts whatever they say.
    #[test]
    fn t07s4b2c_judge_negative_a_first_picture_of_hoh_s_own_rows() -> R {
        let own = |look: &Look| {
            let rows = (0..look.size().0).map(|y| match look.text(y).is_empty() {
                true => words(""),
                false => super::super::clauses::Row::Own,
            });
            judge(look, &rows.collect::<Vec<_>>(), look.cursor())
        };
        let (right, look) = made(16, 30, events(1..=3))?;
        let (low, _) = made(12, 30, events(1..=3))?;
        let end = end_at(look.cursor());
        let cells = right.strip_suffix(&*end).ok_or("end")?;
        let wrong = [cells, b"\x1b[1;1Hx", &end, b"\x1b[1;1H#", &end].concat();
        let mut other = Vec::new();
        for (what, bytes, ok) in [
            ("the right one", right.clone(), true),
            ("lower", [&low[..], &right].concat(), false),
            ("a wrong cell", wrong, false),
        ] {
            if first(&Anew { bytes, since: 3 }, &look, &own).is_ok() != ok {
                other.push(what);
            }
        }
        assert!(other.is_empty(), "not as due: {other:?}");
        Ok(())
    }

    /// S3-30 (a): the tap's writer is behind the terminal. What it has so far is not what is judged, not even where that shows
    /// the same screen already; what never is all is an error at the limit.
    #[test]
    fn t07s4b2c_judge_negative_a_tap_read_too_early() -> R {
        let (right, mut look) = made(16, 30, events(1..=3))?;
        look.pane = Some(look.texts(0..16));
        let old = made(16, 20, events(1..=3))?.0;
        let all = [&right[..], &old, &right].concat();
        let before = b"before the change";
        let from = Instant::now();
        let growing = |parts: Vec<(u64, usize)>| {
            let all = &all;
            move || -> R<Vec<u8>> {
                let here = |(ms, _): &&(u64, usize)| from.elapsed() >= Duration::from_millis(*ms);
                let part = parts.iter().rfind(here).map_or(0, |(_, part)| *part);
                Ok([before, &all[..part]].concat())
            }
        };
        let limit = |n: u32| Instant::now() + QUIET * n;
        // Half of the first picture, then all of that, which looks like the end, then the rest.
        let half = right.len() / 2;
        let late = growing(vec![(0, half), (60, right.len()), (150, all.len())]);
        let got = whole(&late, before.len(), &look, limit(20))?;
        assert_eq!(got.len(), all.len(), "judged before it was whole");
        first(
            &Anew {
                bytes: got,
                since: 3,
            },
            &look,
            &listed,
        )
        .expect_err("the old size in it");
        // An event came, and was drawn, while the tap was read: that is behind the look.
        let more = made(16, 30, events(1..=4))?.0;
        let more = [&before[..], &all, &more[CLEAR.len()..]].concat();
        let got = whole(&|| Ok(more.clone()), before.len(), &look, limit(20))?;
        assert_eq!(got.len(), all.len(), "judged behind the look");
        let never = whole(&growing(vec![(0, half)]), before.len(), &look, limit(4));
        let said = never.err().ok_or("a tap that is never whole")?.to_string();
        assert!(said.contains("not in time"), "{said}");
        Ok(())
    }

    /// S3-31 (T07S3-R-401): a wait that says no until its limit and yes behind it, as [`world::World::wait`] does when the
    /// clock runs out between two looks.
    #[test]
    fn t07s4b2c_judge_negative_a_yes_behind_the_limit() -> R {
        let limit = Duration::from_millis(100);
        let mut accepted = Vec::new();
        for (took, ok) in [(limit / 10, true), (limit * 2, false)] {
            let from = Instant::now();
            let said = in_time("a wait", limit, |_| {
                while from.elapsed() < took {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            });
            if said.is_ok() != ok {
                accepted.push(took);
            }
        }
        assert!(accepted.is_empty(), "limit {limit:?}, took {accepted:?}");
        Ok(())
    }

    /// The same through the clause's own call: the database says no, then it is held until behind the limit, then it says yes.
    #[test]
    fn t07s4b2c_judge_negative_the_host_is_done_behind_the_limit() -> R {
        const HOST: &str = "import sqlite3,sys,time\n\
            c=sqlite3.connect(sys.argv[1],isolation_level=None)\n\
            c.execute('CREATE TABLE events(seq INTEGER, kind TEXT)')\n\
            c.execute(\"INSERT INTO events VALUES(1,'input.rejected')\")\n\
            print('there',flush=True)\n\
            time.sleep(float(sys.argv[2]))\n\
            c.execute('BEGIN EXCLUSIVE')\n\
            time.sleep(float(sys.argv[3]))\n\
            c.execute(\"INSERT INTO events VALUES(2,'supervisor.horizon')\")\n\
            c.execute('COMMIT')\n";
        let mut accepted = Vec::new();
        for (held, limit, ok) in [("0", WAIT, true), ("1.5", Duration::from_secs(1), false)] {
            let world = world::World::in_directory(tempfile::tempdir()?, "p")?;
            let db = world.db();
            std::fs::create_dir_all(db.parent().ok_or("a directory")?)?;
            let mut host = std::process::Command::new("python3")
                .args(["-c", HOST])
                .arg(&db)
                .args(["0.3", held])
                .stdout(std::process::Stdio::piped())
                .spawn()?;
            let mut line = String::new();
            let out = host.stdout.take().ok_or("stdout")?;
            std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut line)?;
            let said = over(&world, limit);
            assert!(host.wait()?.success() && line == "there\n");
            if said.is_ok() != ok {
                accepted.push((held, said.map_err(|e| e.to_string())));
            }
        }
        assert!(accepted.is_empty(), "not as due: {accepted:?}");
        Ok(())
    }

    /// What of `source` is outside every call of [`in_time`], and calls a wait with a limit by its name.
    fn direct(source: &str) -> Vec<&'static str> {
        const NAMES: [&str; 22] = [
            "world.wait(",
            "client.wait_ready(",
            "client.wait_draft(",
            "client.wait_for_input(",
            "client.wait_decoded(",
            "client.bound_count(",
            "client.deliver(",
            "client.leave(",
            "client.send(",
            "client.fence(",
            "client.finish_exit(",
            "client.close(",
            "Client::launch_client(",
            "Client::open",
            "fixture.sent(",
            "fixture.open",
            "Fixture::new(",
            "Fixture::start(",
            ".drained(",
            ".wait_for(",
            "exit_within(",
            ", WAIT)",
        ];
        let mut left = String::new();
        let mut rest = source;
        while let Some(at) = rest.find("in_time(") {
            left.push_str(&rest[..at]);
            let mut deep = 0;
            let end = rest[at..].find(|c| {
                deep += i32::from(c == '(') - i32::from(c == ')');
                c == ')' && deep == 0
            });
            rest = &rest[at + end.map_or(0, |end| end + 1).max(1)..];
        }
        left.push_str(rest);
        let flat: String = left.split_whitespace().collect::<Vec<_>>().join(" ");
        // `over` has its limit from the clause and is one itself.
        let flat = flat.replace(" .", ".").replace("( ", "(");
        let flat = flat.replace("over(&fixture.world, WAIT)", "over");
        NAMES
            .into_iter()
            .filter(|name| flat.contains(name))
            .collect()
    }

    #[test]
    fn t07s4b2c_no_clause_waits_but_in_time() {
        let clauses = include_str!("clauses.rs");
        let here = include_str!("pictures.rs");
        let here = here.split("#[cfg(test)]").next().unwrap_or_default();
        assert_eq!(direct(here), [""; 0]);
        assert_eq!(direct(clauses), [""; 0]);
        // It finds one, alone, over a line break and beside a call that is right.
        for wrong in [
            "fixture.world.wait(OVER, \"1\", WAIT)?;",
            "in_time(\"a\", WAIT, |_| seat.client.close())?; fixture\n    .world\n    .wait(OVER, \"1\", limit)?;",
        ] {
            assert!(direct(wrong).contains(&"world.wait("), "{wrong}");
        }
        assert_eq!(
            direct("in_time(\"a\", WAIT, |limit| world.wait(\"(1)\", \"1\", limit))"),
            [""; 0]
        );
    }
}
