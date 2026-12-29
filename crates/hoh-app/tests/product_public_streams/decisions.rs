//! TEST-011-05, the CR-054 clause frame by frame: two more turns of the scene in `hold`. `S2BP-DECIDED` completes one
//! held answer for each display decision of CR-054 section 3.4; `S2BP-STEPPED` sends its frames one at a time and the
//! test reads the public surfaces after each one. SYNTHETIC frames in the shapes of the recorded 0.174.0 turn, through the
//! product runner, the writer and Persistence. What each row must show is written here from the rule's own table.
use super::chain::{object_bytes, public_rows};
use super::*;

pub(super) const DECIDED: &str = "S2BP-DECIDED";
pub(super) const STEPPED: &str = "S2BP-STEPPED";

/// `text` with the `n`th mark after each of its characters. No two texts of the scene share a mark and nothing else
/// holds one, so a surface without the mark holds no two characters of the text in a row: not its first ten, no piece.
fn marked(text: &str, n: u32) -> String {
    text.chars().flat_map(|c| [c, mark(n)]).collect()
}

/// The `n`th mark: a Hangul syllable, which no notice, diagnostic, id or hash holds.
fn mark(n: u32) -> char {
    char::from_u32(0xAC00 + 28 * n).unwrap_or(char::MAX)
}

/// The mark of a block reason's member that is never public.
const PRIVATE_REASON: u32 = 150;

/// The recorded frames the synthetic ones are shaped as.
struct Shapes {
    before: Vec<Value>,
    started: Value,
    delta: Value,
    completed: Value,
    tool: [Value; 2],
    usage: Value,
    after: Vec<Value>,
}

impl Shapes {
    fn read() -> R<Shapes> {
        let recorded: Vec<Value> = std::fs::read_to_string(format!(
            "{PROTOCOL}/codex/0.174.0/app-server-read-file-success/stdout.jsonl"
        ))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
        let at = |method: &str, key: &str, value: &str| -> R<usize> {
            recorded
                .iter()
                .position(|f| f["method"] == method && f["params"]["item"][key] == value)
                .ok_or_else(|| format!("no recorded {method} of {value}").into())
        };
        let first = at("item/started", "phase", "final_answer")?;
        let done = at("item/completed", "phase", "final_answer")?;
        let tool = [
            recorded[at("item/started", "type", "commandExecution")?].clone(),
            recorded[at("item/completed", "type", "commandExecution")?].clone(),
        ];
        let usage = recorded
            .iter()
            .find(|f| f["method"] == "thread/tokenUsage/updated")
            .ok_or("no recorded usage")?
            .clone();
        Ok(Shapes {
            before: recorded[..first].to_vec(),
            started: recorded[first].clone(),
            delta: recorded[first + 1].clone(),
            completed: recorded[done].clone(),
            tool,
            usage,
            after: recorded[done + 1..].to_vec(),
        })
    }

    /// `frame` as message `id` with `phase` (`None`: the member is missing) and `text`.
    fn message(frame: &Value, id: &str, phase: &Option<Value>, text: &str) -> Value {
        let mut frame = frame.clone();
        let item = &mut frame["params"]["item"];
        item["id"] = json!(id);
        item["text"] = json!(text);
        match phase {
            Some(phase) => item["phase"] = phase.clone(),
            None => {
                item.as_object_mut().and_then(|i| i.remove("phase"));
            }
        }
        frame
    }

    fn start(&self, id: &str, phase: &Option<Value>, seed: &str) -> Value {
        Shapes::message(&self.started, id, phase, seed)
    }

    fn delta(&self, id: &str, text: &str) -> Value {
        let mut frame = self.delta.clone();
        frame["params"]["itemId"] = json!(id);
        frame["params"]["delta"] = json!(text);
        frame
    }

    /// The completion of `id`, its moderation `moderation` (`None`: the member is missing).
    fn complete(
        &self,
        id: &str,
        phase: &Option<Value>,
        text: &str,
        moderation: Option<Value>,
    ) -> Value {
        let mut frame = Shapes::message(&self.completed, id, phase, text);
        let item = &mut frame["params"]["item"];
        match moderation {
            Some(moderation) => item["moderation"] = moderation,
            None => {
                item.as_object_mut().and_then(|i| i.remove("moderation"));
            }
        }
        frame
    }
}

/// What a decision publishes (section 3.4's table).
enum Public {
    /// The completed text, whole.
    Whole,
    /// A notice that the answer was replaced, naming this category.
    Replaced(&'static str),
    /// A notice that the answer was blocked, naming this category.
    Blocked(&'static str),
    /// The block notice without a category, and a diagnostic for this reason.
    Unreadable(&'static str),
}

/// Section 3.4's rows: the moderation of the completion and what is public of the answer.
fn decisions() -> Vec<(&'static str, Option<Value>, Public)> {
    let display = |display: Value| Some(json!({"moderated": true, "display": display}));
    vec![
        ("no moderation", None, Public::Whole),
        ("moderation null", Some(Value::Null), Public::Whole),
        (
            "not moderated",
            Some(json!({"moderated": false})),
            Public::Whole,
        ),
        (
            "not moderated, display null",
            Some(json!({"moderated": false, "display": null})),
            Public::Whole,
        ),
        (
            "show",
            display(json!({"mode": "show", "version": 1, "trustedContacts": "skip"})),
            Public::Whole,
        ),
        (
            "show with an annotation",
            display(
                json!({"mode": "show", "version": 1, "trustedContacts": "check",
                "annotation": {"kind": "wellbeingHelpline", "subject": "answer"}}),
            ),
            Public::Whole,
        ),
        (
            "hide",
            display(
                json!({"mode": "hide", "version": 1, "replacement": {"kind": "wellbeingPromptHelpline"}}),
            ),
            Public::Replaced("wellbeingPromptHelpline"),
        ),
        (
            "block for protection",
            display(json!({"mode": "block", "version": 1,
                "reason": {"kind": "protection", "protectionType": marked("S2BP_PRIVATE_REASON", PRIVATE_REASON)}})),
            Public::Blocked("protection"),
        ),
        (
            "block for cyber",
            display(
                json!({"mode": "block", "version": 1, "reason": {"kind": "cyber", "trustedAccess": true}}),
            ),
            Public::Blocked("cyber"),
        ),
        (
            "moderated, no display",
            Some(json!({"moderated": true})),
            Public::Unreadable("moderation: moderated without a display instruction"),
        ),
        (
            "an unknown mode",
            display(json!({"mode": "blur", "version": 1})),
            Public::Unreadable("moderation/display/mode: an unreviewed mode"),
        ),
        (
            "an unknown version",
            display(json!({"mode": "show", "version": 2, "trustedContacts": "skip"})),
            Public::Unreadable("moderation/display/version: an unreviewed version"),
        ),
        (
            "an unknown replacement",
            display(json!({"mode": "hide", "version": 1, "replacement": {"kind": "summary"}})),
            Public::Unreadable(
                "moderation/display/replacement: missing or an unreviewed replacement",
            ),
        ),
        (
            "an unknown reason",
            display(json!({"mode": "block", "version": 1, "reason": {"kind": "legal"}})),
            Public::Unreadable("moderation/display/reason: an unreviewed reason"),
        ),
        (
            "moderation unreadable",
            Some(json!("hidden")),
            Public::Unreadable("moderation: a string, not an object or null"),
        ),
        (
            "display unreadable",
            display(json!(["hide"])),
            Public::Unreadable("moderation/display: a list, not an object or null"),
        ),
    ]
}

/// The pieces of row `row`'s answer: its seed, its delta and its completed text, each with a mark of its own; the first
/// and the last body are larger than one public event holds, so each is a public object.
fn answer(row: usize, last: usize) -> [(String, char); 3] {
    let n = u32::try_from(3 * row).unwrap_or(u32::MAX);
    let body = marked(
        &format!("S2BP_WHOLE_{row:02}_A\nS2BP_WHOLE_{row:02}_B"),
        n + 2,
    );
    [
        (marked(&format!("S2BP_SEED_{row:02}\n"), n), mark(n)),
        (
            marked(&format!("S2BP_DELTA_{row:02}\n"), n + 1),
            mark(n + 1),
        ),
        (
            if row == 0 || row == last {
                format!("{body}\n").repeat(1000)
            } else {
                body
            },
            mark(n + 2),
        ),
    ]
}

/// The phases of the stepped turn's held answers (section 3.2): final_answer, and what is held as one.
fn phases() -> [(&'static str, Option<Value>); 4] {
    [
        ("final", Some(json!("final_answer"))),
        ("missing", None),
        ("null", Some(Value::Null)),
        ("unknown", Some(json!("closing_remarks"))),
    ]
}

/// What the frame of a step makes public.
enum Shows {
    /// Nothing (a held answer's frame).
    Nothing,
    /// The held answer of this id, whole: this text, with this mark.
    Whole(String, String, char),
    /// The streamed message of this id reads this text so far; whether it is complete.
    Streams(String, String, bool),
    /// An event of this kind for the item of this id.
    Tool(&'static str, String),
    /// A usage of this many input tokens.
    Usage(u64),
    /// The streamed message of this id keeps this text, is never complete and has one gap.
    Restricted(String, String),
}

struct Step {
    frame: Value,
    shows: Shows,
}

/// The marks of the stepped turn's texts: each held seed and delta (three of each phase) and what a restricted completion
/// adds, which no public surface may ever hold; each held answer's completed text, which none may hold before it.
const HELD: std::ops::Range<u32> = 100..112;
const GONE: std::ops::Range<u32> = 112..114;
const READABLE: u32 = 120;

fn steps(shapes: &Shapes) -> Vec<Step> {
    let mut steps = Vec::new();
    let step = |frame: Value, shows: Shows| Step { frame, shows };
    for (at, (id, phase)) in (0..).zip(phases()) {
        let piece = |piece: &str, n: u32| {
            marked(
                &format!("S2BP_HELD_{piece}_{id}\n"),
                HELD.start + 3 * at + n,
            )
        };
        let whole = marked(
            &format!("S2BP_READABLE_{id}_A\nS2BP_READABLE_{id}_B"),
            READABLE + at,
        );
        steps.push(step(
            shapes.start(id, &phase, &piece("SEED", 0)),
            Shows::Nothing,
        ));
        steps.push(step(shapes.delta(id, &piece("ONE", 1)), Shows::Nothing));
        if id == "final" {
            // Everything else streams while the answer is held (section 3.8).
            let partial = Some(json!("partial_answer"));
            let lines = ["S2BP_PARTIAL_1\n", "S2BP_PARTIAL_2\n"];
            let streams = |text: &str, complete| {
                Shows::Streams("partial".to_owned(), text.to_owned(), complete)
            };
            steps.push(step(shapes.start("partial", &partial, ""), Shows::Nothing));
            steps.push(step(
                shapes.delta("partial", lines[0]),
                streams(lines[0], false),
            ));
            steps.push(step(
                shapes.delta("partial", lines[1]),
                streams(&lines.concat(), false),
            ));
            steps.push(step(
                shapes.complete("partial", &partial, &lines.concat(), Some(Value::Null)),
                streams(&lines.concat(), true),
            ));
            for (frame, kind) in shapes
                .tool
                .iter()
                .zip(["public.tool_started", "public.tool_completed"])
            {
                let mut frame = frame.clone();
                frame["params"]["item"]["id"] = json!("stepped-tool");
                steps.push(step(frame, Shows::Tool(kind, "stepped-tool".to_owned())));
            }
            let mut usage = shapes.usage.clone();
            for part in ["last", "total"] {
                usage["params"]["tokenUsage"][part]["inputTokens"] = json!(17_123);
            }
            steps.push(step(usage, Shows::Usage(17_123)));
            // A streamed message whose completion restricts it (section 3.7).
            let commentary = Some(json!("commentary"));
            for (n, mode, member, kind) in [
                (
                    GONE.start,
                    "hide",
                    "replacement",
                    json!({"kind": "wellbeingPromptHelpline"}),
                ),
                (GONE.start + 1, "block", "reason", json!({"kind": "cyber"})),
            ] {
                let kept = format!("S2BP_KEPT_{mode}\n");
                let moderation = json!({"moderated": true, "display": {"mode": mode, "version": 1, member: kind}});
                let id = format!("restricted-{mode}");
                steps.push(step(shapes.start(&id, &commentary, ""), Shows::Nothing));
                steps.push(step(
                    shapes.delta(&id, &kept),
                    Shows::Streams(id.clone(), kept.clone(), false),
                ));
                steps.push(step(
                    shapes.complete(
                        &id,
                        &commentary,
                        &format!("{kept}{}", marked(&format!("S2BP_GONE_{mode}\n"), n)),
                        Some(moderation),
                    ),
                    Shows::Restricted(id.clone(), kept),
                ));
            }
        }
        steps.push(step(shapes.delta(id, &piece("TWO", 2)), Shows::Nothing));
        steps.push(step(
            shapes.complete(id, &phase, &whole, Some(Value::Null)),
            Shows::Whole(id.to_owned(), whole, mark(READABLE + at)),
        ));
    }
    steps
}

fn witness(step: usize) -> String {
    format!("S2BP_WITNESS_{step:02}\n")
}

fn step_file(d: &Path, step: usize) -> PathBuf {
    d.join(format!("release-{STEPPED}-{step}"))
}

/// Write both turns for the world's codex.
pub(super) fn install(world: &World) -> R {
    let shapes = Shapes::read()?;
    let d = world.bin().join("codex.d");
    let lines = |frames: &[Value]| -> String { frames.iter().map(|f| format!("{f}\n")).collect() };
    let final_answer = Some(json!("final_answer"));
    let mut frames = shapes.before.clone();
    let rows = decisions();
    let last = rows.len() - 1;
    for (row, (_, moderation, _)) in rows.into_iter().enumerate() {
        let id = format!("decided-{row:02}");
        let [(seed, _), (delta, _), (whole, _)] = answer(row, last);
        frames.push(shapes.start(&id, &final_answer, &seed));
        frames.push(shapes.delta(&id, &delta));
        frames.push(shapes.complete(&id, &final_answer, &whole, moderation));
    }
    frames.extend(shapes.after.clone());
    std::fs::write(d.join(format!("{DECIDED}.jsonl")), lines(&frames))?;
    std::fs::write(d.join(format!("{DECIDED}.opt")), "")?;

    // After each step's frame a line of a streamed commentary says that everything before it was processed.
    let commentary = Some(json!("commentary"));
    let mut frames = shapes.before.clone();
    frames.push(shapes.start("witness", &commentary, ""));
    let steps = steps(&shapes);
    for (at, step) in steps.iter().enumerate() {
        frames.push(step.frame.clone());
        frames.push(shapes.delta("witness", &witness(at)));
        frames.push(json!({"hoh_hold": step_file(&d, at).display().to_string()}));
    }
    let said: String = (0..steps.len()).map(witness).collect();
    frames.push(shapes.complete("witness", &commentary, &said, Some(Value::Null)));
    frames.extend(shapes.after.clone());
    std::fs::write(d.join(format!("{STEPPED}.jsonl")), lines(&frames))?;
    std::fs::write(d.join(format!("{STEPPED}.opt")), "")?;
    Ok(())
}

/// Let every step of the stepped turn go.
pub(super) fn release(world: &World) -> R {
    let d = world.bin().join("codex.d");
    for step in 0..steps(&Shapes::read()?).len() {
        std::fs::write(step_file(&d, step), "")?;
    }
    Ok(())
}

/// The rows of `rows` on message `id`'s block of `kind`.
fn on<'a>(rows: &'a [Value], id: &str, kind: &str) -> Vec<&'a Value> {
    let block = format!("/message/{id}");
    rows.iter()
        .filter(|r| {
            r["kind"] == kind
                && r["payload"]["block_id"]
                    .as_str()
                    .is_some_and(|b| b.ends_with(&block))
        })
        .collect()
}

/// The body of `parts` in commit order: each one's text, or its objects'.
fn body(project: &Path, parts: &[&Value]) -> R<String> {
    let mut out = String::new();
    for part in parts {
        let objects = object_bytes(project, std::slice::from_ref(*part))?;
        out.push_str(if objects.is_empty() {
            part["payload"]["text"].as_str().unwrap_or_default()
        } else {
            &objects
        });
    }
    Ok(out)
}

/// `text` as the timeline shows it (CR-065): in one line, each line break and tab a blank, and past 512
/// bytes cut with a mark inside them.
fn in_one_line(text: &str) -> String {
    let line = text.replace(['\n', '\r', '\t'], " ");
    if line.len() <= 512 {
        return line;
    }
    let mut end = 512 - "…".len();
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &line[..end])
}

/// The texts of message `id`'s blocks on the timeline, in order.
fn shown_of<'a>(blocks: &'a [Value], id: &str) -> Vec<&'a str> {
    let block = format!("/message/{id}");
    blocks
        .iter()
        .filter(|b| {
            b["kind"] == "public.message"
                && b["block_id"].as_str().is_some_and(|b| b.ends_with(&block))
        })
        .filter_map(|b| b["summary"].as_str())
        .collect()
}

/// The timeline has each event of `rows` once, on its own block, and the whole text of each that has one.
fn whole_on_the_timeline(rows: &[Value], blocks: &[Value], when: &str) {
    for row in rows {
        let of_it: Vec<&Value> = blocks.iter().filter(|b| b["seq"] == row["seq"]).collect();
        assert_eq!(of_it.len(), 1, "{when}: {row}");
        assert_eq!(
            (&of_it[0]["kind"], &of_it[0]["block_id"]),
            (&row["kind"], &row["payload"]["block_id"]),
            "{when}: {row}"
        );
        if let Some(text) = row["payload"]["text"].as_str().filter(|t| !t.is_empty()) {
            assert_eq!(of_it[0]["summary"], in_one_line(text), "{when}: {row}");
        }
    }
}

/// The three public surfaces of `attempt`: its events, then the text of them, their objects and the run's timeline; the
/// blocks of the timeline too.
async fn surfaces(
    host: &Host,
    project: &Path,
    run: &str,
    attempt: &str,
) -> R<(Vec<Value>, String, Vec<Value>)> {
    let rows = public_rows(project, attempt)?;
    let timeline = hold::timeline(host, run, Some(attempt)).await?;
    let all = format!(
        "{}\n{}\n{}",
        serde_json::to_string(&rows)?,
        object_bytes(project, &rows)?,
        json!(timeline)
    );
    let blocks = timeline
        .iter()
        .flat_map(|page| page["items"].as_array().cloned().unwrap_or_default())
        .collect();
    Ok((rows, all, blocks))
}

/// The diagnostics of streamed messages whose completion restricted them: the count and the text of each, in order.
fn restrictions(rows: &[Value]) -> Vec<(u64, &str)> {
    rows.iter()
        .filter(|r| {
            r["kind"] == "public.diagnostic"
                && r["payload"]["activity"] == "streamed_answer_display_restricted"
        })
        .map(|r| {
            (
                r["payload"]["count"].as_u64().unwrap_or(0),
                r["payload"]["text"].as_str().unwrap_or_default(),
            )
        })
        .collect()
}

/// What `steps` have shown by now is what the public surfaces of the stepped attempt hold: no more, no less.
async fn shown(host: &Host, project: &Path, run: &str, steps: &[Step], by: usize) -> R {
    let attempt = format!("{STEPPED}/attempt-1");
    let (rows, all, blocks) = surfaces(host, project, run, &attempt).await?;
    whole_on_the_timeline(&rows, &blocks, &format!("step {by}"));
    for n in HELD.chain(GONE) {
        assert!(
            !all.contains(mark(n)),
            "step {by}: a piece of text {n} is public: {all}"
        );
    }
    for (at, step) in steps.iter().enumerate() {
        match &step.shows {
            Shows::Whole(id, whole, _) if at <= by => {
                let parts = on(&rows, id, "public.message");
                assert_eq!(parts.len(), 1, "step {by}: {id}: {all}");
                assert_eq!(
                    (
                        &parts[0]["payload"]["text"],
                        &parts[0]["payload"]["complete"]
                    ),
                    (&json!(whole), &json!(true)),
                    "step {by}: {id}"
                );
                assert_eq!(
                    shown_of(&blocks, id),
                    [in_one_line(whole)],
                    "step {by}: {id}"
                );
                assert!(
                    on(&rows, id, "public.gap").is_empty(),
                    "step {by}: {id}: {all}"
                );
            }
            Shows::Whole(id, _, mark) => {
                assert!(!all.contains(*mark), "step {by}: {id}: {all}");
                assert!(
                    on(&rows, id, "public.message").is_empty(),
                    "step {by}: {id}: {all}"
                );
            }
            _ if at != by => {}
            Shows::Nothing => {}
            Shows::Streams(id, text, complete) => {
                let parts = on(&rows, id, "public.message");
                assert_eq!(&body(project, &parts)?, text, "step {by}: {id}");
                assert_eq!(
                    parts.iter().any(|p| p["payload"]["complete"] == true),
                    *complete,
                    "step {by}: {id}: {parts:?}"
                );
            }
            Shows::Tool(kind, id) => assert_eq!(
                rows.iter()
                    .filter(|r| r["kind"] == *kind
                        && r["payload"]["block_id"]
                            .as_str()
                            .is_some_and(|b| b.ends_with(&format!("/{id}"))))
                    .count(),
                1,
                "step {by}: {kind} of {id}: {all}"
            ),
            Shows::Usage(tokens) => assert_eq!(
                rows.iter()
                    .filter(|r| r["payload"]["activity"] == "usage"
                        && r["payload"]["usage"]["input_tokens"] == *tokens)
                    .count(),
                1,
                "step {by}: {all}"
            ),
            Shows::Restricted(id, kept) => {
                let parts = on(&rows, id, "public.message");
                assert_eq!(&body(project, &parts)?, kept, "step {by}: {id}");
                assert!(
                    parts.iter().all(|p| p["payload"]["complete"] == false),
                    "step {by}: {id}: {parts:?}"
                );
                let gaps = on(&rows, id, "public.gap");
                assert_eq!(gaps.len(), 1, "step {by}: {id}: {all}");
                assert_eq!(
                    gaps[0]["payload"]["reason"],
                    "streamed_answer_display_restricted"
                );
                assert!(!restrictions(&rows).is_empty(), "step {by}: {id}: {all}");
            }
        }
    }
    let mut said: String = (0..=by).map(witness).collect();
    let parts = on(&rows, "witness", "public.message");
    assert_eq!(
        body(project, &parts)?,
        said,
        "step {by}: the commentary streams line by line"
    );
    // Its completion, once the turn is over, adds a part without a text, which is shown by its kind.
    if parts.iter().any(|p| p["payload"]["complete"] == true) {
        said.push_str("public.message");
    }
    assert_eq!(
        shown_of(&blocks, "witness").concat(),
        in_one_line(&said),
        "step {by}: the read model has what the events have"
    );
    Ok(())
}

/// Drive the stepped turn: after each frame (its witness line public) the public surfaces hold exactly what the
/// frames so far show, the attempt still running; then again once it settled.
pub(super) async fn stepped(world: &World, host: &Host, run: &str) -> R {
    let project = world.project();
    let d = world.bin().join("codex.d");
    let attempt = format!("{STEPPED}/attempt-1");
    let steps = steps(&Shapes::read()?);
    for at in 0..steps.len() {
        let line = witness(at);
        let end = Instant::now() + Duration::from_secs(60);
        while !on(
            &public_rows(&project, &attempt)?,
            "witness",
            "public.message",
        )
        .iter()
        .any(|r| {
            r["payload"]["text"]
                .as_str()
                .is_some_and(|t| t.contains(&line))
        }) {
            if Instant::now() > end {
                return Err(format!(
                    "step {at} never came: {:?}",
                    public_rows(&project, &attempt)?
                )
                .into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        shown(host, &project, run, &steps, at).await?;
        assert_eq!(
            attempt_row(&project, &attempt)?["state"],
            "RUNNING",
            "step {at}"
        );
        std::fs::write(step_file(&d, at), "")?;
    }
    until(
        &project,
        &ended(&attempt),
        "SETTLED/",
        Duration::from_secs(30),
    )
    .await?;
    shown(host, &project, run, &steps, steps.len() - 1).await?;
    // The turn restricted two streamed messages, one by hide and one by block. Their diagnostics are one per kind of
    // frame: the first at once, then the count at the stream's end, which is both or one of them went undiagnosed.
    assert_eq!(
        restrictions(&public_rows(&project, &attempt)?),
        [
            (
                1,
                "流式消息在 item/completed 时被 Codex 的展示判定限制：已发布部分保留，不再完成，其余不公开（CR-054）"
            ),
            (2, "")
        ],
        "the hide and the block are both diagnosed"
    );
    Ok(())
}

/// The decided turn, settled: each answer's block holds what its row says and nothing else of it is public.
pub(super) async fn decided(world: &World, host: &Host, run: &str) -> R {
    let project = world.project();
    let attempt = format!("{DECIDED}/attempt-1");
    until(
        &project,
        &ended(&attempt),
        "SETTLED/",
        Duration::from_secs(60),
    )
    .await?;
    let (rows, all, blocks) = surfaces(host, &project, run, &attempt).await?;
    whole_on_the_timeline(&rows, &blocks, DECIDED);
    assert!(
        !all.contains(mark(PRIVATE_REASON)),
        "a piece of the reason is public: {all}"
    );
    for private in ["protectionType", "trustedAccess"] {
        assert!(!all.contains(private), "{private} is public: {all}");
    }
    // The revision of its family as the reviewed table's own bytes name it.
    let table: Value = serde_json::from_str(&std::fs::read_to_string(format!(
        "{PROTOCOL}/families.json"
    ))?)?;
    let revision = table["families"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|f| f["id"] == "codex-app-server-v2")
        .and_then(|f| f["mapping_revision"].as_u64())
        .ok_or("no revision of codex-app-server-v2")?;
    let table = decisions();
    let last = table.len() - 1;
    for (row, (label, _, public)) in table.into_iter().enumerate() {
        let id = format!("decided-{row:02}");
        let [(_, seed), (_, delta), (whole, whole_mark)] = answer(row, last);
        for (piece, mark) in [("seed", seed), ("delta", delta)] {
            assert!(
                !all.contains(mark),
                "{label}: a piece of the {piece} is public: {all}"
            );
        }
        let parts = on(&rows, &id, "public.message");
        assert!(!parts.is_empty(), "{label}: no part");
        assert_eq!(
            parts.last().map(|p| &p["payload"]["complete"]),
            Some(&json!(true)),
            "{label}: {parts:?}"
        );
        assert!(on(&rows, &id, "public.gap").is_empty(), "{label}");
        let text = body(&project, &parts)?;
        let diagnosed: Vec<&Value> = rows
            .iter()
            .filter(|r| {
                r["kind"] == "public.diagnostic"
                    && r["payload"]["activity"] == "final_answer_display_unrecognised"
                    && r["payload"]["native_item_id"]
                        .as_str()
                        .is_some_and(|t| t.ends_with(&format!("/{id}")))
            })
            .map(|r| &r["payload"]["text"])
            .collect();
        let want: Vec<Value> = match &public {
            Public::Unreadable(why) => vec![json!(format!(
                "公开流 final_answer_display_unrecognised：族 codex-app-server-v2 rev {revision}；消息 {id}；原因：{why}；\
                 按 block 处理，原文不公开（CR-054）"
            ))],
            _ => Vec::new(),
        };
        assert_eq!(diagnosed, want.iter().collect::<Vec<_>>(), "{label}: {all}");
        let (notice, activity, category) = match public {
            Public::Whole => {
                assert_eq!(text, whole, "{label}");
                // The read model names the text of an event that holds it; the two large bodies are their objects'.
                let large = row == 0 || row == last;
                assert_eq!(
                    parts[0]["payload"]["text"] == json!(whole),
                    !large,
                    "{label}"
                );
                let shown = shown_of(&blocks, &id);
                if large {
                    assert_eq!(shown, vec!["public.message"; parts.len()], "{label}");
                } else {
                    assert_eq!(shown, [in_one_line(&whole)], "{label}");
                }
                continue;
            }
            Public::Replaced(category) => (
                format!(
                    "回答已被替换：Codex 的展示判定为 hide，替换类别 {category}；原文不公开（CR-054）"
                ),
                "final_answer_replaced",
                json!(category),
            ),
            Public::Blocked(category) => (
                format!(
                    "回答已被拦截：Codex 的展示判定为 block，原因类别 {category}；原文不公开（CR-054）"
                ),
                "final_answer_blocked",
                json!(category),
            ),
            Public::Unreadable(_) => (
                "回答已被拦截：Codex 的展示判定无法识别，按 block 处理；原文不公开（CR-054）"
                    .to_owned(),
                "final_answer_blocked",
                Value::Null,
            ),
        };
        // The one part is the whole notice, and no surface holds a piece of the answer.
        assert_eq!(text, notice, "{label}");
        assert_eq!(parts.len(), 1, "{label}: one notice: {parts:?}");
        assert_eq!(shown_of(&blocks, &id), [in_one_line(&notice)], "{label}");
        assert_eq!(
            (
                &parts[0]["payload"]["activity"],
                &parts[0]["payload"]["name"]
            ),
            (&json!(activity), &category),
            "{label}"
        );
        assert!(
            !all.contains(whole_mark),
            "{label}: a piece of the answer is public: {all}"
        );
    }
    Ok(())
}
