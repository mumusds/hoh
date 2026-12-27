//! `m4_measure slow --dir D --project P --run RUN --host-pid N --host-start T --exec E --count K --rate R`: the measuring
//! client of the slow-client pair (M4-T10 S3-A R6; plan section 5; AC-064-01's nonblocking clause).
//!
//! Two independent unfiltered TCP subscriptions of the host's events after A (RUN's watermark), `fast` and `slow`. Ten
//! seconds after the first complete marker on the fast one the slow one stops all reading for thirty, on the absolute clock.
//! Every read of a stream is a row of `<name>.jsonl`, failures included, and its bytes are `<name>.bin`; meanwhile the
//! kernel's own evidence of the pressure is sampled (`pressure.jsonl`: both ends' /proc/net/tcp rows, the descriptors of
//! both processes that hold them, FIONREAD). After the load H and E are read from the host, both streams read on to E, and a
//! fresh third one, `reference`, replays after A to its own replay mark. Then reference, fast and slow are closed in this
//! order, each with the one host.log `sse.stream_ended` line that came of it (`result.json`).
//!
//! It decides nothing: scripts/product/m4measure/slow_judge.py recomputes every number from these files.

#![allow(dead_code, unused_imports)]
use super::{R, SECOND, identity, parts, wait_until};
use serde_json::{Value, json};
use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

const RCVBUF: usize = 32768;

fn tcp_row(_table: &str, _local: SocketAddrV4, _remote: SocketAddrV4) -> Option<&str> {
    None
}

fn inode_of(_row: &str) -> Option<u64> {
    None
}

#[derive(Default)]
struct Wire {
    upto: Option<i64>,
}

impl Wire {
    fn feed(&mut self, _raw: &[u8]) -> Result<Vec<parts::Frame>, String> {
        Ok(Vec::new())
    }
}

#[derive(Default)]
struct Seen {
    first_marker_ns: AtomicI64,
}

impl Seen {
    fn broken(&self) -> Option<String> {
        None
    }
}

struct Pause {
    from: Arc<Seen>,
    after_ns: i64,
    hold_ns: i64,
}

struct Stream {
    seen: Arc<Seen>,
}

impl Stream {
    fn open(_: &Path, _: &str, _: u16, _: &str, _: Option<usize>, _: Option<Pause>) -> R<Self> {
        Err("not written".into())
    }
    fn find_server_end(&mut self, _host: &Value) -> R {
        Err("not written".into())
    }
    fn close(&mut self) {}
}

fn sample(_n: usize, _host: &Value, _fast: &Stream, _slow: &Stream) -> R<Value> {
    Err("not written".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const TABLE: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11 1 0 100 0 0 10 0
   1: 0100007F:1F90 0100007F:9C40 01 00012000:00000000 04:0000001E 00000000  1000        0 22 3 0 20 4 0 10 -1
   2: 0100007F:9C40 0100007F:1F90 01 00000000:00010000 00:00000000 00000000  1000        0 33 1 0 20 4 0 10 -1
   3: 0100007F:1F90 0100007F:9C41 01 00000000:00000000 00:00000000 00000000  1000        0 44 1 0 20 4 0 10 -1
";

    fn at(port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)
    }

    /// A row is one exact pair of ends: not the listener's, not another connection's, not the same one from the other side.
    #[test]
    fn t10s3a_slow_a_kernel_row_is_of_one_exact_pair_of_ends() {
        let server = tcp_row(TABLE, at(8080), at(40000)).unwrap();
        assert!(server.starts_with("1: ") && server.contains(" 04:0000001E "));
        assert_eq!(inode_of(server), Some(22));
        let client = tcp_row(TABLE, at(40000), at(8080)).unwrap();
        assert_eq!(inode_of(client), Some(33));
        assert_eq!(tcp_row(TABLE, at(8080), at(40002)), None);
        assert_eq!(tcp_row(TABLE, at(40001), at(8080)), None);
    }

    /// Head, chunks and frames cut anywhere give the same frames; the replay's mark is read, and no comment is a frame.
    #[test]
    fn t10s3a_slow_the_wire_is_decoded_however_it_is_cut() {
        let events = "id: 7\ndata: {\"seq\":7}\n\n: upto 7\n\nid: 9\ndata: {\"seq\":9}\n\n:\n\n";
        let (one, two) = events.split_at(17);
        let text = format!(
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n{one}\r\n{:x}\r\n{two}\r\n",
            one.len(),
            two.len()
        );
        for step in [1, 2, 7, 64, text.len()] {
            let (mut wire, mut ids, mut marks) = (Wire::default(), Vec::new(), Vec::new());
            for piece in text.as_bytes().chunks(step) {
                for frame in wire.feed(piece).unwrap() {
                    ids.push(frame.id.unwrap());
                }
                marks.extend(wire.upto);
            }
            assert_eq!(ids, ["7", "9"], "in pieces of {step}");
            assert_eq!((marks.first(), marks.last()), (Some(&7), Some(&7)));
        }
        for bad in [
            "HTTP/1.1 403 Forbidden\r\ntransfer-encoding: chunked\r\n\r\n",
            "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\n",
        ] {
            assert!(Wire::default().feed(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    /// One marker line of 8 KiB each 5 ms on each of two connections, with a small send buffer, until both peers have gone.
    fn serve(listener: TcpListener) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut each = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                rustix::net::sockopt::set_socket_send_buffer_size(&stream, 32768).unwrap();
                each.push(std::thread::spawn(move || {
                    let (mut asked, mut piece) = (Vec::new(), [0u8; 1024]);
                    while !asked.ends_with(b"\r\n\r\n") {
                        let n = stream.read(&mut piece).unwrap();
                        asked.extend_from_slice(&piece[..n]);
                    }
                    let mut said =
                        stream.write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n");
                    let mut k = 0u64;
                    while said.is_ok() {
                        k += 1;
                        let text = parts::marked_text(k, parts::mono_ns(), 8192);
                        let data = json!({"seq": k, "payload": {"text": text}});
                        let event = format!("id: {k}\ndata: {data}\n\n");
                        said = stream
                            .write_all(format!("{:x}\r\n{event}\r\n", event.len()).as_bytes());
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }));
            }
            for one in each {
                one.join().unwrap();
            }
        })
    }

    fn rows(path: &Path) -> Vec<Value> {
        let text = std::fs::read_to_string(path).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// On a real pair of connections: no read of the slow one touches its pause, whose length is the clock's; the kernel shows
    /// its sender's zero-window probe and bytes that nobody reads, on the sockets this process holds, while the fast one
    /// goes on; then the same connection is read again. Every byte is in the raw file and in one read's row.
    #[test]
    fn t10s3a_slow_the_paused_reader_reads_nothing_and_the_kernel_shows_it() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = serve(listener);
        let asked = "GET /v1/events?after=1 HTTP/1.1\r\n\r\n";
        let open = |name, rcvbuf, pause| {
            Stream::open(dir.path(), name, port, asked, rcvbuf, pause).unwrap()
        };
        let mut fast = open("fast", None, None);
        let pause = Pause {
            from: fast.seen.clone(),
            after_ns: SECOND / 2,
            hold_ns: 3 * SECOND / 2,
        };
        let mut slow = open("slow", Some(RCVBUF), Some(pause));
        let host = identity(std::process::id()).unwrap();
        for stream in [&mut fast, &mut slow] {
            stream.find_server_end(&host).unwrap();
        }
        let mut samples = Vec::new();
        wait_until(|| fast.seen.first_marker_ns.load(Ordering::SeqCst) > 0, 10).unwrap();
        let end = parts::mono_ns() + 3 * SECOND;
        while parts::mono_ns() < end {
            samples.push(sample(samples.len(), &host, &fast, &slow).unwrap());
            std::thread::sleep(Duration::from_millis(50));
        }
        for stream in [&mut fast, &mut slow] {
            stream.close();
            assert_eq!(stream.seen.broken(), None);
        }
        server.join().unwrap();

        let log = rows(&dir.path().join("slow.jsonl"));
        assert_eq!(log[0]["rcvbuf_asked"], RCVBUF);
        assert_eq!(log[0]["rcvbuf"], 2 * RCVBUF);
        let paused: Vec<_> = log.iter().filter(|r| r[0] == "p").collect();
        assert_eq!(paused.len(), 1);
        let ns = |v: &Value| v.as_i64().unwrap();
        let (from, to) = (ns(&paused[0][1]), ns(&paused[0][2]));
        assert!(to - from >= 3 * SECOND / 2);
        assert!(from >= fast.seen.first_marker_ns.load(Ordering::SeqCst) + SECOND / 2);
        let reads: Vec<_> = log.iter().filter(|r| r[0] == "r").collect();
        assert!(reads.iter().all(|r| ns(&r[2]) <= from || ns(&r[1]) >= to));
        let after: i64 = reads
            .iter()
            .filter(|r| ns(&r[1]) >= to)
            .map(|r| ns(&r[3]).max(0))
            .sum();
        assert!(after > 0, "nothing was read after the pause");
        for name in ["fast", "slow"] {
            let got: i64 = rows(&dir.path().join(format!("{name}.jsonl")))
                .iter()
                .filter(|r| r[0] == "r")
                .map(|r| ns(&r[3]).max(0))
                .sum();
            let raw = std::fs::metadata(dir.path().join(format!("{name}.bin"))).unwrap();
            assert_eq!(u64::try_from(got).unwrap(), raw.len(), "{name}");
        }
        let held: Vec<_> = samples
            .iter()
            .filter(|s| ns(&s["begin"]) >= from && ns(&s["end"]) <= to)
            .collect();
        let pressed = |s: &Value| {
            let row: Vec<&str> = s["slow"]["server"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .collect();
            row[3] == "01" && row[5].starts_with("04:") && !row[4].starts_with("00000000:")
        };
        assert!(
            held.windows(2).any(|two| pressed(two[0])
                && pressed(two[1])
                && ns(&two[0]["slow"]["unread"]) > 0
                && two[0]["slow"]["unread"] == two[1]["slow"]["unread"]),
            "{held:?}"
        );
        for s in &samples {
            for name in ["fast", "slow"] {
                for (row, link) in [("client", "client_link"), ("server", "server_link")] {
                    let inode = inode_of(s[name][row].as_str().unwrap()).unwrap();
                    assert_eq!(s[name][link], format!("socket:[{inode}]"));
                }
            }
            assert_eq!(s["host"], host);
        }
        let fast_in_pause = rows(&dir.path().join("fast.jsonl"))
            .iter()
            .filter(|r| r[0] == "f" && ns(&r[4]) > from && ns(&r[4]) < to)
            .count();
        assert!(fast_in_pause > 50, "{fast_in_pause}");
    }
}
