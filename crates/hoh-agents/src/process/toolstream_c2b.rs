//! Reader/publication tests (TEST-011-05, TEST-027-06). The peer supplies the
//! driver reply only. FrameReader, the handoff and the public queue are real.
use super::*;
use crate::codex::app_server::{REDUCE, SKIP};
use crate::compat::{Transport, admission::testing};
use crate::public_stream::{self, Mode, Publisher, Receiver};
use hoh_core::public_output::{PublicKind, PublicPart};
use toolstream_c2a::{START, v2};

const REDUCED: &str = "native_frame_reduced";
const SHAPE: &str = "unreviewed_native_shape";
const LARGE: usize = 1 << 20;

fn done(output: &str) -> String {
    let output = serde_json::to_string(output).unwrap();
    format!(
        r#"{{"method":"item/completed","params":{{"item":{{"type":"commandExecution","id":"X","command":"ls","status":"completed","exitCode":0,"aggregatedOutput":{output}}},"threadId":"T","turnId":"U"}}}}"#
    )
}

fn grant(seq: u64, start_seq: u64) -> Grant {
    Grant::Eligible {
        seq,
        id: "X".into(),
        start_seq,
    }
}

fn v1() -> (Publisher, Receiver) {
    public_stream::channel(
        Mode::CodexAppServer,
        &testing::admitted(Transport::AppServer),
    )
}

struct Read {
    parts: Vec<PublicPart>,
    asks: Vec<u64>,
    report: StreamReport,
}

impl Read {
    fn has(&self, reason: &str) -> bool {
        self.parts
            .iter()
            .any(|p| p.activity.as_deref() == Some(reason))
    }
    fn ends(&self) -> impl Iterator<Item = &PublicPart> {
        self.parts.iter().filter(|p| p.kind == PublicKind::ToolEnd)
    }
}

async fn read(lines: &[&str], channel: (Publisher, Receiver), copied: bool, answer: Grant) -> Read {
    let input = lines.join("\n") + "\n";
    let copy =
        copied.then(|| Arc::new(MemoryRawCopy::new(&input)) as Arc<dyn RawCopy + Send + Sync>);
    read_copy(&input, channel, copy, answer).await
}

async fn read_copy(
    input: &str,
    (publisher, mut receiver): (Publisher, Receiver),
    copy: Option<Arc<dyn RawCopy + Send + Sync>>,
    answer: Grant,
) -> Read {
    let mut reader = FrameReader::new(
        Tee {
            inner: input.as_bytes(),
            copy: None,
        },
        FRAME_LIMIT,
        READ_CHUNK,
    );
    reader = if publisher.mode == Mode::CodexExec {
        reader.reducing(crate::codex::EXEC_REDUCE)
    } else {
        reader.reducing(REDUCE).skipping(SKIP)
    };
    let (events, mut driver) = mpsc::channel::<Judged>(4);
    let (_keep, abandon) = watch::channel(false);
    let drive = async {
        let mut asks = Vec::new();
        while let Some((event, _, routing)) = driver.recv().await {
            if let Some(ask) = routing.ask {
                assert!(matches!(event, Event::Frame(Frame::Reduced { .. })));
                asks.push(routing.seq.unwrap());
                ask.send(answer.clone()).unwrap();
            }
        }
        asks
    };
    let drain = async {
        let mut parts = Vec::new();
        while let Some(item) = receiver.recv().await {
            receiver.loss.settled();
            parts.push(item.part);
        }
        parts
    };
    let (report, asks, parts) = tokio::time::timeout(Duration::from_secs(90), async {
        tokio::join!(
            read_stdout(reader, events, abandon, Some(publisher), copy),
            drive,
            drain
        )
    })
    .await
    .expect("reader finished");
    assert!(report.eof && report.error.is_none(), "{report:?}");
    Read {
        parts,
        asks,
        report,
    }
}

fn refused(got: Read, asks: &[u64]) {
    assert_eq!(got.asks, asks);
    assert_eq!((got.report.reread_granted, got.report.reread_jobs), (0, 0));
    assert!(got.has(REDUCED) && got.has(SHAPE));
    assert!(got.ends().next().is_none());
}

const MARKER: &str = r#"{"truncated":true,"prefix":"x","original_bytes":9000,"sha256":"0"}"#;

async fn marker_text() {
    let text = read(&[START, &done(MARKER)], v2(), true, grant(1, 0)).await;
    assert!(text.asks.is_empty() && !text.has(REDUCED));
    assert_eq!(text.report.reread_jobs, 0);
    assert!(text.ends().any(|p| p.text == MARKER && p.complete));
}

// C8 Guard. (d) also rules out asking without a copy (TS-C2A-R-104).
#[tokio::test]
async fn test_011_05_reread_is_refused_without_exact_provenance() {
    let big = done(&"x".repeat(LARGE));
    let two = big.replace(
        r#""command":"ls""#,
        &format!(r#""command":"{}""#, "y".repeat(5120)),
    );
    let duplicate = big.replace(
        r#""aggregatedOutput":"#,
        r#""aggregatedOutput":"short","aggregatedOutput":"#,
    );
    for line in [&two, &duplicate] {
        refused(read(&[START, line], v2(), true, grant(1, 0)).await, &[]);
    }
    refused(read(&[START, &big], v1(), true, grant(1, 0)).await, &[]);
    refused(read(&[START, &big], v2(), false, grant(1, 0)).await, &[]);
    refused(read(&[&big], v2(), true, grant(0, 0)).await, &[]);
    for answer in [
        Grant::Refused {
            seq: 1,
            why: "not_this_turn",
        },
        grant(2, 0),
        grant(1, 1),
    ] {
        refused(read(&[START, &big], v2(), true, answer).await, &[1]);
    }
    let fake = done("").replace(
        r#""aggregatedOutput":"""#,
        &format!(r#""aggregatedOutput":{MARKER}"#),
    );
    let got = read(&[START, &fake], v2(), true, grant(1, 0)).await;
    assert!(got.asks.is_empty() && got.has(SHAPE) && !got.has(REDUCED));
    assert_eq!(got.report.reread_jobs, 0);
    assert!(got.ends().next().is_none());
    marker_text().await;
}

// C9 Red. A reduced ignored cwd leaves a guard-clean short output.
#[tokio::test]
async fn test_011_05_a_reduced_frame_not_accepted_never_completes_a_tool() {
    let line = done("short").replace(
        r#""command":"ls""#,
        &format!(r#""command":"ls","cwd":"{}""#, "x".repeat(LARGE)),
    );
    for channel in [v2(), v1()] {
        let got = read(&[START, &line], channel, true, grant(1, 0)).await;
        assert!(got.asks.is_empty() && got.has(REDUCED));
        let end = got.ends().next().expect("short output retained");
        assert_eq!(end.text, "short");
        assert!(!end.complete, "unaccepted reduced ToolEnd was complete");
    }
}

// C9 Guard (exec).
#[tokio::test]
async fn test_011_05_a_reduced_exec_completion_has_no_complete_tool_end() {
    let line = format!(
        r#"{{"type":"item.completed","item":{{"id":"X","type":"command_execution","command":"ls","aggregated_output":"{}","exit_code":0,"status":"completed"}}}}"#,
        "x".repeat(LARGE)
    );
    let channel = public_stream::channel(Mode::CodexExec, &testing::admitted(Transport::Exec));
    let got = read(&[&line], channel, true, grant(0, 0)).await;
    assert!(got.asks.is_empty() && got.has(REDUCED));
    assert!(got.ends().all(|p| !p.complete));
}

const MESSAGE: &str = r#"{"method":"item/started","params":{"item":{"type":"agentMessage","id":"M","text":"","phase":"commentary","moderation":null},"threadId":"T","turnId":"U"}}"#;
fn delta(text: &str) -> String {
    format!(
        r#"{{"method":"item/agentMessage/delta","params":{{"itemId":"M","delta":{},"threadId":"T","turnId":"U"}}}}"#,
        serde_json::to_string(text).unwrap()
    )
}

// C11b Guard. A held no-LF tail remains behind the completion in both streams.
#[tokio::test]
async fn test_011_05_a_no_lf_delta_is_ordered_as_with_a_small_completion() {
    for line in [done("ok"), done(&"ok\n".repeat(400_000))] {
        let got = read(
            &[START, MESSAGE, &delta("pending"), &line],
            v2(),
            true,
            grant(3, 0),
        )
        .await;
        let tail = got
            .parts
            .iter()
            .position(|p| p.text == "pending")
            .expect("tail");
        let last = got
            .parts
            .iter()
            .rposition(|p| {
                p.received_offset == 3
                    && (p.kind == PublicKind::ToolEnd || p.activity.as_deref() == Some(REDUCED))
            })
            .expect("completion");
        assert!(last < tail, "pending tail must not overtake the tool");
    }
}

// C17 Guard (R301-3, R301-4). The driver refuses a duplicate start.
#[tokio::test]
async fn test_011_05_repeated_start_and_plain_marker_string_keep_their_meaning() {
    let big = done(&"x".repeat(LARGE));
    let got = read(
        &[START, START, &big],
        v2(),
        true,
        Grant::Refused {
            seq: 2,
            why: "no_unique_start",
        },
    )
    .await;
    assert_eq!(
        got.report.reread_refused_by_reason.get("no_unique_start"),
        Some(&1)
    );
    refused(got, &[2]);
    marker_text().await;
}

const CAP: usize = 262_144;
const MISMATCH: &str = "native_tool_output_mismatch";
const WITHHELD: &str = "native_tool_output_line_withheld";

fn line(n: usize) -> String {
    "a".repeat(n - 1) + "\n"
}

fn output(got: &Read) -> Vec<&PublicPart> {
    assert_eq!(got.report.reread_jobs, 1);
    assert!(!got.has(REDUCED));
    let parts: Vec<_> = got
        .parts
        .iter()
        .filter(|p| p.block_key == "tool/X" && p.kind != PublicKind::ToolStart)
        .collect();
    let mut offset = 0;
    for (i, p) in parts.iter().enumerate() {
        assert_eq!(p.native_stream, "codex-app-server");
        assert_eq!(p.native_item_id, "item/completed/X");
        assert_eq!(p.stream, "output");
        assert_eq!(p.part, i as u64 + 1);
        assert_eq!(p.received_offset, got.asks[0]);
        assert_eq!(p.first_offset, offset);
        offset += p.text.len() as u64;
    }
    parts
}

// C5 New-interface, partner E1 (also C9's publication path). An escape
// inside the first raw prefix distinguishes the pipe hash from a text hash.
#[tokio::test]
async fn test_011_05_reread_publishes_a_large_output_whole_in_line_parts() {
    let mut text = line(64).repeat(81_920);
    text.replace_range(..5, "BEGIN");
    text.replace_range(64..127, &format!("{:<63}", "Authorization: Bearer S5"));
    text.push_str(&format!("{:->40}", "END"));
    assert_eq!(text.len(), 5_242_920);
    let got = read(
        &[
            r#"{"id":1,"result":{"thread":{"id":"T"}}}"#,
            r#"{"id":2,"result":{"turn":{"id":"U"}}}"#,
            r#"{"method":"turn/started","params":{"threadId":"T","turn":{"id":"U"}}}"#,
            START,
            &done(&text),
        ],
        v2(),
        true,
        grant(4, 3),
    )
    .await;
    assert_eq!(got.asks, [4]);
    assert_eq!(
        got.parts
            .iter()
            .filter(|p| p.kind == PublicKind::ToolStart && p.text == "ls")
            .count(),
        1
    );
    let parts = output(&got);
    assert_eq!(parts.len(), 21);
    let mut expected = text.clone();
    expected.replace_range(64..127, "[redacted]");
    let mut joined = String::new();
    for (i, p) in parts.iter().enumerate() {
        assert_eq!(p.kind, PublicKind::ToolEnd);
        assert_eq!(p.name.as_deref(), Some("command"));
        assert_eq!(p.complete, i == 20);
        assert_eq!(p.redacted, i == 0);
        assert!(!p.text.contains("S5"));
        assert_eq!(
            p.text.len(),
            match i {
                0 => CAP - 53,
                20 => 40,
                _ => CAP,
            }
        );
        assert_eq!(p.text.ends_with('\n'), i != 20);
        joined.push_str(&p.text);
    }
    assert!(joined == expected);
    assert!((1..=936_237).contains(&got.report.reread_peak));
}

// C6 New-interface, partner E3. LF belongs to the decoded line. The two
// gaps advance the ordinal but not the public byte offset.
#[tokio::test]
async fn test_011_05_reread_withholds_each_overlong_line_with_its_exact_count() {
    let text = format!(
        "one\n{}two\n{}{}",
        line(307_201),
        line(CAP),
        "z".repeat(716_800)
    );
    let got = read(&[START, &done(&text)], v2(), true, grant(1, 0)).await;
    let parts = output(&got);
    assert_eq!(parts.len(), 5);
    assert!(parts.iter().all(|p| !p.complete));
    assert_eq!(parts[0].text, "one\n");
    assert_eq!(parts[2].text, "two\n");
    assert!(parts[3].text == line(CAP));
    for (i, len) in [(1, 307_201), (4, 716_800)] {
        assert_eq!(parts[i].kind, PublicKind::Gap);
        assert_eq!(parts[i].activity.as_deref(), Some(WITHHELD));
        assert_eq!(parts[i].withheld_bytes, Some(len));
        assert!(parts[i].text.is_empty());
    }
}

// Alter one byte when its position is read on the specified pass.
struct Changed {
    bytes: MemoryRawCopy,
    at: u64,
    pass: usize,
    visits: std::sync::atomic::AtomicUsize,
}

impl RawCopy for Changed {
    fn len(&self) -> io::Result<u64> {
        self.bytes.len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.bytes.read_at(off, buf)?;
        if (off..off + n as u64).contains(&self.at)
            && self
                .visits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1
                == self.pass
        {
            buf[(self.at - off) as usize] ^= 1;
        }
        Ok(n)
    }
}

fn changed(input: &str, at: usize, pass: usize) -> Arc<dyn RawCopy + Send + Sync> {
    Arc::new(Changed {
        bytes: MemoryRawCopy::new(input),
        at: (input.find(r#""aggregatedOutput":""#).unwrap() + r#""aggregatedOutput":""#.len() + at)
            as u64,
        pass,
        visits: Default::default(),
    })
}

// C7 New-interface, partner E3. The fourth entry is withheld.
#[tokio::test]
async fn test_011_05_reread_refuses_a_changed_copy() {
    let text = line(CAP).repeat(3) + &line(CAP + 3) + "last";
    let input = format!("{START}\n{}\n", done(&text));
    for (before, copy) in [
        (0, changed(&input, 1, 1)),
        (2, changed(&input, 2 * (CAP + 1) + 10, 2)),
        (0, Arc::new(MemoryRawCopy::new(&input[..100]))),
        (3, changed(&input, 3 * (CAP + 1) + 50, 2)),
    ] {
        let got = read_copy(&input, v2(), Some(copy), grant(1, 0)).await;
        let parts = output(&got);
        assert!(parts.iter().all(|p| !p.complete));
        assert_eq!(parts.len(), before + 1 + usize::from(before == 0));
        assert!(
            parts[..before]
                .iter()
                .all(|p| p.kind == PublicKind::ToolEnd && p.text == line(CAP))
        );
        assert_eq!(parts[before].kind, PublicKind::Gap);
        assert_eq!(parts[before].activity.as_deref(), Some(MISMATCH));
        assert_eq!(
            parts[before].withheld_bytes,
            Some((text.len() - before * CAP) as u64)
        );
        if before == 0 {
            assert_eq!(parts[1].kind, PublicKind::ToolEnd);
            assert!(parts[1].text.is_empty());
        }
    }
}

// C7(a). Both passes see the same altered byte, beyond the raw 4 KiB
// prefix. Only the first pass's whole-member digest can detect it.
#[tokio::test]
async fn test_011_05_reread_refuses_a_copy_changed_after_the_prefix() {
    let mut text = line(CAP).repeat(4);
    let input = format!("{START}\n{}\n", done(&text));
    text.replace_range(8192..8193, "b");
    let copy = MemoryRawCopy::new(format!("{START}\n{}\n", done(&text)));
    let got = read_copy(&input, v2(), Some(Arc::new(copy)), grant(1, 0)).await;
    let parts = output(&got);
    assert_eq!(parts.len(), 2, "pass one must reject the entire member");
    assert_eq!(parts[0].kind, PublicKind::Gap);
    assert_eq!(parts[0].activity.as_deref(), Some(MISMATCH));
    assert_eq!(parts[0].withheld_bytes, Some(text.len() as u64));
    assert_eq!(parts[1].kind, PublicKind::ToolEnd);
    assert!(parts.iter().all(|p| p.text.is_empty() && !p.complete));
}

// C11a New-interface, partner E1.
#[tokio::test]
async fn test_011_05_reread_parts_keep_the_stream_order() {
    let big = done(&line(1024).repeat(1025));
    let got = read(
        &[START, MESSAGE, &delta("before\n"), &big, &delta("after\n")],
        v2(),
        true,
        grant(3, 0),
    )
    .await;
    let parts = output(&got);
    assert_eq!(parts.len(), 5);
    let before = got.parts.iter().position(|p| p.text == "before\n").unwrap();
    let after = got.parts.iter().position(|p| p.text == "after\n").unwrap();
    assert_eq!(after - before, parts.len() + 1);
    assert!(
        got.parts[before + 1..after]
            .iter()
            .all(|p| p.kind == PublicKind::ToolEnd)
    );
    assert!(
        got.parts
            .windows(2)
            .all(|w| w[0].received_offset <= w[1].received_offset)
    );
}

// C17 New-interface (R301-1, -2, -5), partner E1. R301-3 and -4 run separately as Guards.
#[tokio::test]
async fn test_011_05_reread_replays_follow_the_delivered_digest() {
    let big = done(&line(CAP).repeat(4));
    let other = big.replacen("aaaa", "bbbb", 1);
    for (second, tamper, reuse) in [
        (&big, false, false),
        (&other, false, true),
        (&big, true, false),
    ] {
        let input = format!("{START}\n{big}\n{second}\n");
        let copy: Arc<dyn RawCopy + Send + Sync> = if tamper {
            changed(&input, 3, 1)
        } else {
            Arc::new(MemoryRawCopy::new(&input))
        };
        let got = read_copy(&input, v2(), Some(copy), grant(1, 0)).await;
        assert_eq!(got.asks, [1]);
        assert_eq!(got.report.reread_jobs, 1);
        assert_eq!(got.has(MISMATCH), tamper);
        assert_eq!(got.has(public_stream::hold::ID_REUSED), reuse);
        let replay: Vec<_> = got
            .parts
            .iter()
            .filter(|p| p.received_offset == 2)
            .collect();
        assert!(
            replay
                .iter()
                .any(|p| p.activity.as_deref() == Some(REDUCED))
        );
        if !reuse {
            assert_eq!(replay.len(), 1);
        }
        assert!(!got.has(SHAPE));
    }
}

// C19 New-interface, partner C9 (non-acceptance) and E1.
#[tokio::test]
async fn test_011_05_a_granted_frame_with_a_guard_finding_takes_todays_reject() {
    let bad = done(&"unsafe".repeat(180_000)).replace(r#""command":"#, r#""future":42,"command":"#);
    let got = read(&[START, &bad], v2(), true, grant(1, 0)).await;
    let old = read(&[START, &bad], v2(), false, grant(1, 0)).await;
    assert_eq!(got.report.reread_granted, 1);
    assert_eq!(got.report.reread_jobs, 0);
    assert!(got.has(SHAPE) && got.has(REDUCED));
    assert_eq!(got.parts, old.parts);
    assert!(got.parts.iter().all(|p| !p.text.contains("unsafe")));
}

struct StopOnRead {
    bytes: MemoryRawCopy,
    stop: watch::Sender<bool>,
}
impl RawCopy for StopOnRead {
    fn len(&self) -> io::Result<u64> {
        self.bytes.len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.stop.send_replace(true);
        self.bytes.read_at(off, buf)
    }
}

fn reader(input: &str) -> FrameReader<Tee<&[u8]>> {
    FrameReader::new(
        Tee {
            inner: input.as_bytes(),
            copy: None,
        },
        FRAME_LIMIT,
        READ_CHUNK,
    )
    .reducing(REDUCE)
    .skipping(SKIP)
}

async fn blocked(pressure: public_stream::Backpressure) {
    tokio::time::timeout(Duration::from_secs(60), async {
        while !pressure.snapshot().1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("send is backpressured");
}

// Exactly 256 KiB of raw bytes per line, including the escaped LF.
// Even an immediately ready send on a read boundary must yield before
// the next positioned read.
async fn check_read_boundaries() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Count(MemoryRawCopy, AtomicUsize);
    impl RawCopy for Count {
        fn len(&self) -> io::Result<u64> {
            self.0.len()
        }
        fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.read_at(off, buf)
        }
    }
    let input = format!("{START}\n{}\n", done(&line(CAP - 1).repeat(4)));
    let copy = Arc::new(Count(MemoryRawCopy::new(&input), AtomicUsize::new(0)));
    let mut future = std::pin::pin!(read_copy(&input, v2(), Some(copy.clone()), grant(1, 0)));
    let result = std::future::poll_fn(|cx| {
        let before = copy.1.load(Ordering::Relaxed);
        let result = future.as_mut().poll(cx);
        assert!(
            copy.1.load(Ordering::Relaxed) - before <= 1,
            "multiple positioned reads in a poll"
        );
        result
    })
    .await;
    assert_eq!(output(&result).len(), 4);
    assert_eq!(copy.1.load(Ordering::Relaxed), 2 * 4 * CAP / READ_CHUNK);
}

// C10(a-c) New-interface, partner E3.
#[tokio::test]
async fn test_011_05_reread_stops_on_abandon_and_close() {
    check_read_boundaries().await;
    let text = line(CAP).repeat(5);
    let input = format!("{START}\n{}\n", done(&text));
    for how in ["planning", "sending", "closed"] {
        let (stop, abandon) = watch::channel(false);
        let (publisher, receiver) = v2();
        let pressure = publisher.backpressure();
        let loss = publisher.loss();
        let (events, mut driver) = mpsc::channel::<Judged>(4);
        let bytes = MemoryRawCopy::new(&input);
        let copy: Arc<dyn RawCopy + Send + Sync> = if how == "planning" {
            Arc::new(StopOnRead {
                bytes,
                stop: stop.clone(),
            })
        } else {
            Arc::new(bytes)
        };
        let interrupt = async {
            let mut queue = Some(receiver);
            driver.recv().await.unwrap();
            let (_, _, routing) = driver.recv().await.unwrap();
            routing.ask.unwrap().send(grant(1, 0)).unwrap();
            if how != "planning" {
                // The undrained start uses two bytes, so body four blocks.
                blocked(pressure).await;
                if how == "closed" {
                    // Account for the delivered prefix before closing with
                    // the fourth body suspended, without yielding to send.
                    let mut drained = queue.take().unwrap();
                    for _ in 0..4 {
                        drained.try_recv().unwrap();
                        drained.loss.settled();
                    }
                } else {
                    stop.send_replace(true);
                }
            }
            queue
        };
        let (report, queue) = tokio::time::timeout(Duration::from_secs(80), async {
            tokio::join!(
                read_stdout(reader(&input), events, abandon, Some(publisher), Some(copy)),
                interrupt
            )
        })
        .await
        .expect("bounded job");
        assert_eq!(report.reread_jobs, 1);
        let Some(mut queue) = queue else {
            assert_eq!(report.public_gap, Some(1));
            assert_eq!(report.reread_unnamed_bytes, (2 * CAP) as u64);
            assert_eq!(loss.summary().unrecorded, 1);
            assert_eq!(loss.summary().bytes, CAP as u64);
            assert!(loss.unsettled_facts().iter().all(|p| p.part < 5));
            continue;
        };
        let mut parts = Vec::new();
        while let Some(item) = queue.try_recv() {
            queue.loss.settled();
            if item.part.block_key == "tool/X" && item.part.part > 0 {
                parts.push(item.part);
            }
        }
        assert!(!report.eof);
        assert_eq!(report.public_gap, None);
        let planning = how == "planning";
        let sent = if planning { 0 } else { 3 };
        assert_eq!(parts.len(), sent + 1 + usize::from(planning));
        assert_eq!(
            parts[sent].activity.as_deref(),
            Some("native_tool_output_unfinished")
        );
        assert_eq!(parts[sent].part, if planning { 1 } else { 5 });
        assert_eq!(parts[sent].withheld_bytes, Some(((5 - sent) * CAP) as u64));
        assert!(parts.iter().all(|p| !p.complete));
        if planning {
            assert_eq!(parts[1].kind, PublicKind::ToolEnd);
            assert!(parts[1].text.is_empty());
        } else {
            assert_eq!(
                (loss.summary().unrecorded, loss.summary().bytes),
                (1, CAP as u64)
            );
        }
    }
}

// C10. The two starts fill the last slots. With the coalescing timer
// paused, the completion itself flushes the pending commentary, so its
// own batch blocks after the grant but before the first positioned read.
async fn interrupted_batch(close: bool) -> (StreamReport, Vec<PublicPart>) {
    let input = [
        START,
        MESSAGE,
        &delta("before\n"),
        &done(&line(CAP).repeat(4)),
    ]
    .join("\n")
        + "\n";
    let copy = Arc::new(MemoryRawCopy::new(&input));
    let (publisher, receiver) = v2();
    let filler = public_stream::gap(Mode::CodexAppServer, 0, "fixture");
    public_stream::try_publish(&publisher, vec![filler; 62]);
    let pressure = publisher.backpressure();
    let loss = publisher.loss();
    let (stop, abandon) = watch::channel(false);
    let (events, mut driver) = mpsc::channel::<Judged>(4);
    let interrupt = async {
        for seq in 0..=3 {
            let (_, _, routing) = driver.recv().await.unwrap();
            assert_eq!(routing.seq, Some(seq));
            if seq == 3 {
                routing.ask.unwrap().send(grant(seq, 0)).unwrap();
            }
        }
        blocked(pressure).await;
        if close {
            drop(receiver);
            None
        } else {
            stop.send_replace(true);
            Some(receiver)
        }
    };
    let (report, queue) = tokio::time::timeout(Duration::from_secs(80), async {
        tokio::join!(
            read_stdout(reader(&input), events, abandon, Some(publisher), Some(copy)),
            interrupt
        )
    })
    .await
    .expect("the interrupted batch must not wait for room");
    drop(queue);
    assert_eq!(report.reread_granted, 1);
    assert_eq!(report.reread_jobs, 0);
    assert_eq!(report.reread_peak, 0);
    let facts = loss.unsettled_facts();
    assert!(!facts.iter().any(|p| p.activity.as_deref() == Some(REDUCED)));
    let tool = facts
        .into_iter()
        .filter(|p| p.block_key == "tool/X" && p.received_offset == 3)
        .collect();
    (report, tool)
}

#[tokio::test(start_paused = true)]
async fn test_011_05_abandon_while_the_granted_frames_batch_waits_names_the_output() {
    let (report, tool) = interrupted_batch(false).await;
    assert!(!report.eof);
    assert_eq!(report.public_gap, None);
    assert_eq!(report.reread_unnamed_bytes, 0);
    assert_eq!(tool.len(), 2, "missing unfinished gap and empty tool end");
    assert_eq!((tool[0].kind, tool[0].part), (PublicKind::Gap, 1));
    assert_eq!(
        tool[0].activity.as_deref(),
        Some("native_tool_output_unfinished")
    );
    assert_eq!(tool[0].withheld_bytes, Some((4 * CAP) as u64));
    assert_eq!((tool[1].kind, tool[1].part), (PublicKind::ToolEnd, 2));
    assert_eq!(tool[1].withheld_bytes, None);
    for part in tool {
        assert_eq!(part.native_item_id, "item/completed/X");
        assert_eq!(part.stream, "output");
        assert_eq!(part.first_offset, 0);
        assert!(part.text.is_empty() && !part.complete);
    }
}

#[tokio::test(start_paused = true)]
async fn test_011_05_close_while_the_granted_frames_batch_waits_counts_the_output() {
    let (report, tool) = interrupted_batch(true).await;
    assert_eq!(report.public_gap, Some(3));
    assert_eq!(report.reread_unnamed_bytes, (4 * CAP) as u64);
    assert!(tool.is_empty());
}

// C10b. Supervised events and the real driver, without a child process.
// The grant is valid but the guard rejects a different key. Block the
// first of frame N's own parts to make the abandon point deterministic.
pub(crate) async fn drive_abandoned(
    publisher: Publisher,
    stdin: pipe::Sender,
    drive: impl AsyncFnOnce(Process),
) {
    let bad = done(&"x".repeat(LARGE)).replace(r#""command":"#, r#""future":0,"command":"#);
    let input = [
        r#"{"id":0,"result":{}}"#,
        r#"{"id":1,"result":{"thread":{"id":"T"}}}"#,
        r#"{"id":2,"result":{"turn":{"id":"U"}}}"#,
        START,
        &bad,
    ]
    .join("\n")
        + "\n";
    // One diagnostic for the response class, and the command start.
    let filler = public_stream::gap(Mode::CodexAppServer, 0, "fixture");
    public_stream::try_publish(&publisher, vec![filler; 62]);
    let pressure = publisher.backpressure();
    let (events, rx) = mpsc::channel::<Judged>(4);
    let (stop, abandon) = watch::channel(false);
    let (slot, _) = watch::channel(None);
    let (leader, _) = mpsc::unbounded_channel();
    let process = Process {
        pid: 0,
        stdin: Some(stdin),
        events: Events::Supervised(rx),
        control: Control {
            slot: Arc::new(slot),
            leader,
        },
    };
    let read = async {
        let copy = Arc::new(MemoryRawCopy::new(&input));
        let report = read_stdout(
            reader(&input),
            events.clone(),
            abandon,
            Some(publisher),
            Some(copy),
        )
        .await;
        let mut exit = crate::adapter::replayed_exit();
        assert_eq!(report.reread_granted, 1);
        assert!(!report.eof);
        exit.stdout = report;
        send_exit(events, exit).await;
    };
    let interrupt = async {
        blocked(pressure).await;
        stop.send_replace(true);
    };
    tokio::time::timeout(Duration::from_secs(75), async {
        tokio::join!(drive(process), read, interrupt)
    })
    .await
    .expect("bounded driver");
}

#[derive(Default, Debug)]
struct Windows(std::sync::Mutex<Vec<public_stream::MergeWindow>>);
impl public_stream::WindowSink for Windows {
    fn record(&self, window: public_stream::MergeWindow) {
        self.0.lock().unwrap().push(window);
    }
}

/// What meets a window that the timer closes while the reader waits for the driver's answer about a Tool's completion.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Meets {
    /// The answer comes at once, before any timer; the public queue is closed behind it.
    ClosedNoTimer,
    /// The answer comes while the window's part waits for room in the public queue, then that queue is closed.
    Closed,
    /// The public queue is closed while the window's part waits for room in it, then the answer comes.
    ClosedFirst,
    /// Room in the queue; the answer comes a second after its time was over.
    Late,
    /// No room in the queue until a second after the answer's time was over; then the answer comes.
    LateNoRoom,
    /// No room; the answer comes in time, then there is room.
    NoRoom,
    /// No room; the answer comes in time, then the reader is abandoned.
    Abandoned,
}

/// (the report, offsets of the public parts in their order, [`Loss`]'s summary, the frames the driver got afterwards).
/// Each in a runtime of its own: a clock that was moved on for one would be ahead of the next one's windows.
fn window_meets(what: Meets) -> (StreamReport, Vec<u64>, public_stream::LossSummary, usize) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(window_met(what))
}

async fn window_met(what: Meets) -> (StreamReport, Vec<u64>, public_stream::LossSummary, usize) {
    let text = "before\n";
    let end = r#"{"method":"item/completed","params":{"threadId":"T","turnId":"U","item":{"type":"agentMessage","phase":"commentary","text":"before\n","id":"M"}}}"#;
    let input = [
        START,
        MESSAGE,
        &delta(text),
        &done(&line(CAP).repeat(4)),
        end,
    ]
    .join("\n")
        + "\n";
    let copy = Arc::new(MemoryRawCopy::new(&input));
    let (mut publisher, receiver) = v2();
    let windows = Arc::new(Windows::default());
    publisher.observe_windows(windows.clone());
    let (pressure, loss) = (publisher.backpressure(), publisher.loss());
    if what != Meets::Late {
        let full = public_stream::gap(Mode::CodexAppServer, 0, "fixture");
        public_stream::try_publish(&publisher, vec![full; 62]);
    }
    let (events, mut driver) = mpsc::channel::<Judged>(4);
    let (stop, abandon) = watch::channel(false);
    let settle = async || {
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
    };
    let mut receiver = Some(receiver);
    let drive = async {
        for seq in 0..3 {
            assert_eq!(driver.recv().await.unwrap().2.seq, Some(seq));
        }
        let (_, verdict, routing) = driver.recv().await.expect("the reduced frame");
        assert_eq!((routing.seq, verdict), (Some(3), None));
        let ask = routing.ask.unwrap();
        assert!(windows.0.lock().unwrap().is_empty());
        if what == Meets::ClosedNoTimer {
            ask.send(grant(3, 0)).unwrap();
            blocked(pressure.clone()).await;
        } else {
            // The window's clock is the system's, the waits' clock tokio's: both go past the window's end.
            std::thread::sleep(Duration::from_millis(55));
            tokio::time::advance(Duration::from_secs(1)).await;
            settle().await;
            assert_eq!(windows.0.lock().unwrap()[0].reason, "time");
            assert_eq!(pressure.snapshot().1, what != Meets::Late, "waits for room");
            if matches!(what, Meets::Late | Meets::LateNoRoom) {
                tokio::time::advance(VERDICT_WAIT).await;
                settle().await;
            }
            if what == Meets::ClosedFirst {
                drop(receiver.take());
                settle().await;
                assert!(!pressure.snapshot().1);
            }
            // A reader whose time was over has dropped the question.
            assert_eq!(
                ask.send(grant(3, 0)).is_err(),
                matches!(what, Meets::Late | Meets::LateNoRoom)
            );
            settle().await;
            if what == Meets::Abandoned {
                stop.send_replace(true);
                settle().await;
            }
        }
        let mut offsets = Vec::new();
        if matches!(what, Meets::ClosedNoTimer | Meets::Closed) {
            drop(receiver.take());
        }
        if let Some(mut receiver) = receiver {
            while let Some(pending) = receiver.recv().await {
                receiver.loss.settled();
                if pending.part.activity.as_deref() != Some("fixture") {
                    offsets.push(pending.part.received_offset);
                }
            }
        }
        let mut rest = 0;
        while let Some((_, verdict, routing)) = driver.recv().await {
            assert_eq!((routing.seq, verdict.is_some()), (Some(4), true));
            rest += 1;
        }
        (offsets, rest)
    };
    let (report, (offsets, rest)) = tokio::join!(
        biased;
        read_stdout(reader(&input), events, abandon, Some(publisher), Some(copy)),
        drive
    );
    (report, offsets, loss.summary(), rest)
}

/// T10S3P2-R-301: the answer's time runs, and its answer is taken, also while a window's part waits for room.
#[test]
fn test_015_05_the_answer_is_waited_for_while_a_windows_part_waits_for_room() {
    for (what, timeouts, granted) in [
        (Meets::Late, 1, 0),
        (Meets::LateNoRoom, 1, 0),
        (Meets::NoRoom, 0, 1),
    ] {
        let (report, offsets, loss, rest) = window_meets(what);
        assert_eq!(
            (
                report.reread_timeouts,
                report.reread_granted,
                report.reread_jobs
            ),
            (timeouts, granted, granted),
            "{what:?}"
        );
        assert!(
            offsets.is_sorted() && offsets.contains(&2),
            "{what:?}: {offsets:?}"
        );
        assert_eq!((rest, loss.unrecorded), (1, 0), "{what:?}: {loss:?}");
    }
    // The answer that came first stands when the reader is abandoned afterwards; its job does not start (R-403).
    let (report, ..) = window_meets(Meets::Abandoned);
    assert_eq!((report.reread_granted, report.reread_timeouts), (1, 0));
    assert_eq!((report.reread_jobs, report.reread_peak), (0, 0));
}

/// T10S3P2-R-303: a queue that the timer found closed is as closed to the frame's own job as one its parts find closed.
#[test]
fn test_015_05_a_queue_the_timer_finds_closed_starts_no_reread() {
    let of =
        |(report, _, loss, rest): (StreamReport, Vec<u64>, public_stream::LossSummary, usize)| {
            let r = report;
            (
                (
                    r.public_gap,
                    r.reread_granted,
                    r.reread_jobs,
                    r.reread_unnamed_bytes,
                ),
                (loss.unrecorded, loss.bytes, loss.frames_after_close, rest),
            )
        };
    let by_its_parts = of(window_meets(Meets::ClosedNoTimer));
    assert_eq!(by_its_parts.0, (Some(3), 1, 0, 4 * CAP as u64));
    assert_eq!(of(window_meets(Meets::Closed)), by_its_parts);
    assert_eq!(of(window_meets(Meets::ClosedFirst)), by_its_parts);
}

/// T10S3P2-R-302: a window that ends after the reader was abandoned, while its driver is waited for, is still offered to
/// a queue that has room; the parts are those of a driver that did not let it wait. So is one that is open when a large frame comes after abandon.
#[tokio::test]
async fn test_015_05_a_window_that_ends_after_abandon_is_offered() {
    use tokio::io::AsyncWriteExt as _;
    let mut seen = Vec::new();
    let large = format!("{{\"large\":\"{}\"}}", "x".repeat(LONG_LINE));
    for (waits, large) in [(false, ""), (true, ""), (false, large.as_str())] {
        let (mut write, read) = tokio::io::duplex(2 * LONG_LINE);
        let input = format!("{MESSAGE}\n{}\n{large}", delta("line\npassword tail"));
        write.write_all(input.as_bytes()).await.unwrap();
        let (mut publisher, mut receiver) = v2();
        let windows = Arc::new(Windows::default());
        publisher.observe_windows(windows.clone());
        let loss = publisher.loss();
        let (events, mut driver) = mpsc::channel::<Judged>(1);
        let (stop, abandon) = watch::channel(false);
        let tee = Tee {
            inner: read,
            copy: None,
        };
        let reader = FrameReader::new(tee, FRAME_LIMIT, READ_CHUNK);
        let drive = async {
            // The message's start holds the one place of the driver's queue.
            let first = receiver.recv().await.unwrap();
            receiver.loss.settled();
            assert_eq!(first.part.received_offset, 0);
            tokio::task::yield_now().await;
            assert!(windows.0.lock().unwrap().is_empty());
            let mut seqs = Vec::new();
            if !large.is_empty() {
                for _ in 0..2 {
                    seqs.push(driver.recv().await.unwrap().2.seq);
                }
                for _ in 0..10 {
                    tokio::task::yield_now().await;
                }
                // Between the read of the line's end and the frame.
                write.write_all(b"\n").await.unwrap();
                tokio::task::yield_now().await;
            }
            stop.send_replace(true);
            while waits && windows.0.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            while let Some((_, _, routing)) = driver.recv().await {
                seqs.push(routing.seq);
            }
            assert_eq!(seqs[..2], [Some(0), Some(1)]);
            assert_eq!(seqs.get(2), (!large.is_empty()).then_some(&Some(2)));
            let mut parts = Vec::new();
            while let Some(pending) = receiver.recv().await {
                receiver.loss.settled();
                let p = pending.part;
                parts.push((
                    p.received_offset,
                    p.kind,
                    p.first_offset,
                    p.text,
                    p.activity,
                ));
            }
            parts
        };
        let (report, parts) = tokio::join!(
            biased;
            read_stdout(reader, events, abandon, Some(publisher), None),
            drive
        );
        assert!(!report.eof);
        assert!(parts.iter().any(|p| p.3 == "line\n"), "{parts:?}");
        if large.is_empty() {
            assert_eq!(loss.summary().unrecorded, 0, "{parts:?}");
            seen.push(parts);
        }
    }
    assert_eq!(seen[0], seen[1]);
}

/// T10S3P2-R-401: a frame may close one message's window and open the next one's. While the first one's part waits for room
/// in the public queue the second is still taken, and goes out after it.
#[tokio::test]
async fn test_015_05_a_window_closes_in_time_while_the_part_before_it_waits_for_room() {
    let other = |line: &str| line.replace("\"M\"", "\"N\"");
    let mut lines = Vec::new();
    for id in 0..31 {
        let key = format!("\"X{id}\"");
        lines.push(START.replace("\"X\"", &key));
        lines.push(done("ok\n").replace("\"X\"", &key));
    }
    // With the last start the public queue is full: nobody takes from it yet.
    lines.extend([START.into(), MESSAGE.into(), other(MESSAGE), delta("m\n")]);
    lines.push(other(&delta("n\n")));
    let input = lines.join("\n") + "\n";
    let (mut publisher, mut receiver) = v2();
    let windows = Arc::new(Windows::default());
    publisher.observe_windows(windows.clone());
    let (pressure, loss) = (publisher.backpressure(), publisher.loss());
    let (events, mut driver) = mpsc::channel::<Judged>(8);
    let (_stop, abandon) = watch::channel(false);
    let drive = async {
        let mut seqs = Vec::new();
        while let Some((_, _, routing)) = driver.recv().await {
            seqs.push(routing.seq.unwrap());
        }
        seqs
    };
    let drain = async {
        blocked(pressure.clone()).await;
        let taken = || -> Vec<_> { windows.0.lock().unwrap().iter().map(|w| w.reason).collect() };
        assert_eq!(taken(), ["boundary"]);
        let before = public_stream::tests::waited();
        // Room comes only once the second window was taken.
        tokio::time::timeout(Duration::from_secs(10), async {
            while taken().len() < 2 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the second window is taken while the first one's part waits");
        assert!(pressure.snapshot().1);
        assert_eq!(taken(), ["boundary", "time"]);
        // Each within its bound, but for the time this thread had no CPU (T10S3P2-R-502).
        let bound = Duration::from_millis(50) + (public_stream::tests::waited() - before);
        for window in windows.0.lock().unwrap().iter() {
            let open = Duration::from_nanos(window.closed_ns - window.opened_ns);
            assert!(open <= bound, "{open:?} of {bound:?}: {window:?}");
        }
        let mut said = Vec::new();
        while let Some(pending) = receiver.recv().await {
            receiver.loss.settled();
            let part = pending.part;
            if part.kind == PublicKind::Message && !part.text.is_empty() {
                said.push((part.block_key, part.received_offset, part.text));
            }
        }
        said
    };
    let (report, seqs, said) = tokio::join!(
        biased;
        read_stdout(reader(&input), events, abandon, Some(publisher), None),
        drive,
        drain
    );
    assert!(report.eof && report.public_gap.is_none());
    assert_eq!(seqs, (0..lines.len() as u64).collect::<Vec<_>>());
    assert_eq!(
        said,
        [
            ("message/M".into(), 65, "m\n".into()),
            ("message/N".into(), 66, "n\n".to_string())
        ]
    );
    assert_eq!(loss.summary().unrecorded, 0);
}

/// T10S3P2-R-501: a frame is parsed in one go, and one near the limit with 100,000 fields takes longer than what is left
/// of an open window's time. The window is taken before it: as early beside such a frame as beside one of the same length
/// with one field, whenever its line end comes.
#[tokio::test]
async fn test_015_05_a_window_closes_in_time_beside_a_large_frame_of_many_fields() {
    use tokio::io::AsyncWriteExt as _;
    let fields = (0..100_000)
        .map(|i| format!("\"{i}\":1"))
        .collect::<Vec<_>>()
        .join(",");
    let one = format!("\"0\":\"{}\"", "x".repeat(fields.len() - 6));
    assert_eq!(one.len(), fields.len());
    for (data, many) in [(&one, false), (&fields, true)] {
        for hold in [0, 37, 80] {
            let large = format!(
                r#"{{"method":"item/started","params":{{"item":{{"type":"mcpToolCall","id":"Y","server":"records","tool":"import","status":"inProgress","arguments":{{"data":{{{data}}}}},"result":null,"error":null,"durationMs":null}},"threadId":"T","turnId":"U"}}}}"#
            );
            assert!((900_000..FRAME_LIMIT).contains(&large.len()));
            let (mut write, read) = tokio::io::duplex(2 * FRAME_LIMIT);
            let input = format!("{MESSAGE}\n{}\n{large}", delta("line\n"));
            write.write_all(input.as_bytes()).await.unwrap();
            let (mut publisher, mut receiver) = v2();
            let windows = Arc::new(Windows::default());
            publisher.observe_windows(windows.clone());
            let loss = publisher.loss();
            let (events, mut driver) = mpsc::channel::<Judged>(8);
            let (_stop, abandon) = watch::channel(false);
            let tee = Tee {
                inner: read,
                copy: None,
            };
            let reader = FrameReader::new(tee, FRAME_LIMIT, READ_CHUNK)
                .reducing(REDUCE)
                .skipping(SKIP);
            let before = public_stream::tests::waited();
            let drive = async {
                for seq in [0, 1] {
                    assert_eq!(driver.recv().await.unwrap().2.seq, Some(seq));
                }
                tokio::time::sleep(Duration::from_millis(hold)).await;
                write.write_all(b"\n").await.unwrap();
                drop(write);
                let (event, _, routing) = driver.recv().await.unwrap();
                assert!(matches!(event, Event::Frame(Frame::Line(_))));
                assert_eq!(routing.seq, Some(2));
                assert!(driver.recv().await.is_none());
            };
            let drain = async {
                let mut said = Vec::new();
                while let Some(pending) = receiver.recv().await {
                    receiver.loss.settled();
                    said.push((pending.part.received_offset, pending.part.kind));
                }
                said
            };
            let (report, (), said) = tokio::join!(
                biased;
                read_stdout(reader, events, abandon, Some(publisher), None),
                drive,
                drain
            );
            let bound = Duration::from_millis(50) + (public_stream::tests::waited() - before);
            assert!(report.eof && report.error.is_none() && report.public_gap.is_none());
            assert_eq!(loss.summary().unrecorded, 0);
            let at = |kind| said.iter().position(|(_, k)| *k == kind);
            assert_eq!(said[1], (1, PublicKind::Message), "{said:?}");
            assert_eq!(at(PublicKind::ToolStart), Some(2), "{said:?}");
            let windows = windows.0.lock().unwrap();
            let [window] = windows.as_slice() else {
                panic!("{windows:?}");
            };
            let open = Duration::from_nanos(window.closed_ns - window.opened_ns);
            assert!(
                open <= bound,
                "many={many} hold={hold}: {open:?} of {bound:?}"
            );
        }
    }
}

/// T10S3P2-R-402: a queue found closed after abandon is as closed as before it: the place of the gap, the end of the
/// observation and the count of the frames after it are the same.
#[tokio::test]
async fn test_015_05_a_closed_queue_is_found_closed_after_abandon_too() {
    use tokio::io::AsyncWriteExt as _;
    for (abandoned, driver_goes) in [(false, true), (true, true), (false, false), (true, false)] {
        let (mut write, read) = tokio::io::duplex(8192);
        let input = format!("{MESSAGE}\n{}\n{}\n", delta("one\n"), delta("two\n"));
        write.write_all(input.as_bytes()).await.unwrap();
        let (mut publisher, mut receiver) = v2();
        let windows = Arc::new(Windows::default());
        publisher.observe_windows(windows.clone());
        let loss = publisher.loss();
        // One place: the message's start holds it, so the first delta's frame waits and the second stays unread.
        let (events, mut driver) = mpsc::channel::<Judged>(1);
        let (stop, abandon) = watch::channel(false);
        let tee = Tee {
            inner: read,
            copy: None,
        };
        let reader = FrameReader::new(tee, FRAME_LIMIT, READ_CHUNK);
        let drive = async {
            drop(receiver.recv().await.unwrap());
            receiver.loss.settled();
            assert!(windows.0.lock().unwrap().is_empty());
            drop(receiver);
            if abandoned {
                stop.send_replace(true);
            }
            while windows.0.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            drop(write);
            if driver_goes {
                drop(driver);
                return;
            }
            let mut seqs = Vec::new();
            while let Some((_, _, routing)) = driver.recv().await {
                seqs.push(routing.seq);
            }
            assert_eq!(seqs, [Some(0), Some(1), Some(2)]);
        };
        let (report, ()) = tokio::join!(
            biased;
            read_stdout(reader, events, abandon, Some(publisher), None),
            drive
        );
        assert_eq!(
            (
                report.public_gap,
                windows.0.lock().unwrap().len(),
                loss.summary().frames_after_close
            ),
            (Some(2), 1, u64::from(!driver_goes)),
            "abandoned {abandoned}, driver goes {driver_goes}"
        );
    }
}
