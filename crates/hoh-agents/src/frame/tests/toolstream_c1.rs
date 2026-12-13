//! Slice C1 reader tests (C2, C3). Self-test, not acceptance.
//! C2 is new-interface (partner E1). C3 is a guard: green on the stub, and it kills a buffering tracker.

use super::super::{FRAME_LIMIT, Frame, FrameReader, READ_CHUNK, SKIP_LIMIT, Skip, Watched};
use super::{Parts, big, big_frame, item_head, large_item, reads};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, ReadBuf};

fn reduce_rule(watched: Option<Watched>) -> Skip {
    Skip {
        known: item_head,
        max_length: SKIP_LIMIT,
        watched,
    }
}

fn copy_start(frame: &Frame) -> Option<u64> {
    match frame {
        Frame::Reduced { provenance, .. } => provenance.as_ref().map(|p| p.frame_start),
        _ => None,
    }
}

fn sized(len: usize) -> Vec<u8> {
    let bare = large_item("");
    assert!(bare.len() < len, "wrapper {} >= {len}", bare.len());
    large_item(&"a".repeat(len - bare.len()))
}

async fn read_all(input: &[u8], skip_big: bool) -> Vec<Frame> {
    let mut reader = FrameReader::new(
        Parts(reads(input, 64 << 10).into()),
        FRAME_LIMIT,
        READ_CHUNK,
    )
    .reducing(reduce_rule(None));
    if skip_big {
        reader = reader.skipping(Skip {
            known: big,
            max_length: SKIP_LIMIT,
            watched: None,
        });
    }
    let mut out = Vec::new();
    while let Some(frame) = reader.next().await.expect("read") {
        out.push(frame);
    }
    out
}

#[tokio::test]
async fn test_027_06_a_reduced_frame_carries_its_copy_offset() {
    let frame_b = sized((3 << 19) + (1 << 18)); // 1.5 MiB
    assert!(frame_b.len() > FRAME_LIMIT);

    let input = [b"A\n".as_slice(), &frame_b, b"\n"].concat();
    let got = read_all(&input, false).await;
    assert!(matches!(got.first(), Some(Frame::Line(line)) if line == b"A"));
    // Red on the stub: Reduced carries no provenance, so the copy offset is missing.
    assert_eq!(copy_start(&got[1]), Some(2), "frame_start is len(A) + 1");

    let input = [b"a\nb\nc\n".as_slice(), &frame_b, b"\n"].concat();
    let got = read_all(&input, false).await;
    assert_eq!(
        got.len(),
        4,
        "{:?}",
        got.iter().map(std::mem::discriminant).collect::<Vec<_>>()
    );
    assert_eq!(
        copy_start(&got[3]),
        Some(6),
        "B mid-chunk after three small frames"
    );

    let input = [b"A\n".as_slice(), &frame_b, b"\r\n"].concat();
    let got = read_all(&input, false).await;
    assert_eq!(
        copy_start(&got[1]),
        Some(2),
        "CRLF does not move frame_start"
    );
    match &got[1] {
        Frame::Reduced { original, .. } => assert_eq!(original.length, frame_b.len() as u64),
        other => panic!("expected reduced, got {other:?}"),
    }

    let skipped = big_frame(2 << 20);
    let input = [&skipped[..], b"\n", &frame_b, b"\n"].concat();
    let got = read_all(&input, true).await;
    assert!(matches!(got.first(), Some(Frame::Skipped(_))), "{got:?}");
    assert_eq!(
        copy_start(&got[1]),
        Some(skipped.len() as u64 + 1),
        "skipped bytes count toward the copy offset"
    );
}

enum Piece {
    Lit(Vec<u8>),
    As(usize),
}

struct Generated {
    pieces: Vec<Piece>,
    index: usize,
    offset: usize,
}

impl Generated {
    fn stream() -> Self {
        let mut pieces = Vec::new();
        pieces.push(Piece::Lit(
            br#"{"method":"item/completed","params":{"item":{"type":"commandExecution","id":"i","aggregatedOutput":""#
                .to_vec(),
        ));
        let string = 10 * 1024 * 1024;
        pieces.push(Piece::As(string));
        pieces.push(Piece::Lit(b"\"".to_vec()));
        for i in 1..20 {
            pieces.push(Piece::Lit(format!(r#","s{i}":""#).into_bytes()));
            pieces.push(Piece::As(string));
            pieces.push(Piece::Lit(b"\"".to_vec()));
        }
        let mut tail = br#","deep":"#.to_vec();
        for _ in 0..100 {
            tail.extend_from_slice(br#"{"d":"#);
        }
        tail.push(b'0');
        tail.extend(std::iter::repeat_n(b'}', 100));
        tail.extend_from_slice(br#","x_future":{"n":7}},"threadId":"t","turnId":"u"}}"#);
        tail.push(b'\n');
        pieces.push(Piece::Lit(tail));
        Self {
            pieces,
            index: 0,
            offset: 0,
        }
    }
}

impl AsyncRead for Generated {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let chunk = [b'a'; 8192];
        while buf.remaining() > 0 {
            if self.index >= self.pieces.len() {
                break;
            }
            let lit = match &self.pieces[self.index] {
                Piece::Lit(bytes) => Some(bytes.clone()),
                Piece::As(_) => None,
            };
            if let Some(bytes) = lit {
                if self.offset >= bytes.len() {
                    self.index += 1;
                    self.offset = 0;
                    continue;
                }
                let n = (bytes.len() - self.offset).min(buf.remaining());
                buf.put_slice(&bytes[self.offset..self.offset + n]);
                self.offset += n;
                if self.offset == bytes.len() {
                    self.index += 1;
                    self.offset = 0;
                }
                continue;
            }
            let len = match &self.pieces[self.index] {
                Piece::As(len) => *len,
                Piece::Lit(_) => break,
            };
            if self.offset >= len {
                self.index += 1;
                self.offset = 0;
                continue;
            }
            let n = (len - self.offset).min(buf.remaining()).min(chunk.len());
            buf.put_slice(&chunk[..n]);
            self.offset += n;
            if self.offset == len {
                self.index += 1;
                self.offset = 0;
            }
        }
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn test_027_06_reader_peak_stays_bounded_with_provenance() {
    let mut reader = FrameReader::new(Generated::stream(), FRAME_LIMIT, READ_CHUNK).reducing(
        reduce_rule(Some(Watched {
            kind: "commandExecution",
            path: ["params", "item", "aggregatedOutput"],
        })),
    );
    let frame = reader.next().await.expect("read");
    assert!(
        matches!(frame, Some(Frame::Reduced { .. })),
        "the 200 MiB frame reduces, got {frame:?}"
    );
    assert!(reader.next().await.expect("read").is_none());
    assert!(
        reader.max_buffered() <= FRAME_LIMIT + READ_CHUNK,
        "max_buffered {} exceeds 1,114,112",
        reader.max_buffered()
    );
}

/// TSC1-R-101. `app_server::REDUCE` watches `commandExecution` only. A `fileChange` item that
/// carries `aggregatedOutput` still reduces, and the member is not the watched candidate.
/// Green while the kind filter is in place; dropping `watched.kind == kind` records the member.
#[tokio::test]
async fn test_027_06_file_change_aggregated_output_is_not_watched() {
    let pad = "a".repeat(FRAME_LIMIT);
    let frame = format!(
        r#"{{"method":"item/completed","params":{{"item":{{"type":"fileChange","id":"i","aggregatedOutput":"{pad}","x_future":{{"n":7}}}},"threadId":"t","turnId":"u"}}}}"#
    );
    assert!(frame.len() > FRAME_LIMIT, "frame {}", frame.len());
    let input = format!("{frame}\n");
    let mut reader = FrameReader::new(input.as_bytes(), FRAME_LIMIT, READ_CHUNK)
        .reducing(crate::codex::app_server::REDUCE);
    let got = reader.next().await.expect("read").expect("a frame");
    let Frame::Reduced { provenance, .. } = got else {
        panic!(
            "expected a reduced fileChange, got {:?}",
            std::mem::discriminant(&got)
        );
    };
    let prov = provenance.expect("provenance");
    assert!(
        prov.watched.is_none(),
        "fileChange must not hit watched: reductions={} keys={:?}",
        prov.reductions,
        prov.watched_keys
    );
    assert_eq!(prov.watched_keys, [0, 0, 0]);
}
