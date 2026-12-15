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
