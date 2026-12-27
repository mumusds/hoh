//! The closed schema of everything a producer seals (DC-T10S2B-OBS r6 Amendment 6 C9.1, C9.2): ONE table for both
//! producers that names every field of every record kind the replay reads ([`RECORDS`], [`END`]) and of every journal
//! line ([`LINES`]), each with its JSON type and its class. The replay refuses (`sealed_record`, INVALID, C7.5) a record
//! or a line with a missing field, a field the table does not name or a value of another type; the dry replay runs the
//! same check before the write-out, so a producer that writes a field without a row here ends its own run INVALID.
//! `m4_measure schema` prints it ([`table`]): tests/m4measure_driver.rs and tests/m4measure_sealed.rs read it there and
//! compare, with a validator of their own, the key sets the producers write on each path with the rows; the unit tests of
//! proxy_env.rs and tui_env.rs do it for the failures no whole run reaches; tests/bundle/test_m4measure_schema.py for the
//! keys of their source, the lines' rows with tui_path.GRAMMAR, and each cited line.
//!
//! The classes ([`Class`]): R, the replay computes the value itself and requires equality; D, another sealed source
//! holds it too and the two must be equal; V, a predicate with every bound the producer's code gives (each `by` cites
//! the line that gives it, as [file:line `its text`]). An unchecked field would be class X, allowed only when nothing
//! published holds it: there is none. Of the end record a valid replay publishes its class R and D fields only
//! (replay.json's `capture`, [`published_end`]; Amendment 7 C12.4): what is only within bounds is held, never published.
//!
//! Beside it the closed DIAGNOSTICS schema (C11.1): every key and every word an INVALID artifact (an INVALID
//! replay.json, `<producer>-invalid.json`, token-verdict.json) may hold ([`DIAGNOSTICS`], [`Reason`], [`Key`]). Such an
//! artifact is built from [`Diag`]s and counts alone, never copied or cut from a sealed record: a [`Diag`] takes a number
//! within its key's bound or a word of its key's closed list (anything else is `other`), so no string of a sealed record
//! can reach it.

use rustix::event::PollFlags;
use serde::de::{Deserialize, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::OnceLock;

use crate::proxy_env::BASE as LINE_BASE;

/// A half of the run: the proxy's records and journal, or the driver's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Half {
    Proxy,
    Driver,
}

/// How a field is constrained (C9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Re-derived: from the replayed code, the capture bytes or other records.
    R,
    /// Equal to another sealed source's.
    D,
    /// Validated: the producer's invariant as a predicate.
    V,
}

/// A field's JSON type.
#[derive(Debug, Clone, Copy)]
pub enum Ty {
    /// An integer from 0.
    U64,
    /// An errno: 1..=4095 (the kernel's range; a call that only returns the kernel's errors).
    Errno,
    /// An errno, or -1: a std call's error without one (a host stream not connected).
    OsError,
    Bool,
    Str,
    /// Exactly this string: the tag of one result of a call.
    Is(&'static str),
    True,
    /// Any value: a JSON file's object as another process wrote it, a decoded query.
    Json,
    /// `[offset, length]`, `[row, column]`: two integers from 0.
    Pair,
    OrNull(&'static Ty),
    Obj(&'static [Field]),
    List(&'static [Field]),
}

#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub name: &'static str,
    pub ty: Ty,
    pub class: Class,
    /// What it equals, or its predicate with the producer's line.
    pub by: &'static str,
}

const fn f(name: &'static str, ty: Ty, class: Class, by: &'static str) -> Field {
    Field {
        name,
        ty,
        class,
        by,
    }
}

use Class::{D, R, V};
use Ty::{Bool, Errno, Is, Json, Obj, OrNull, OsError, Pair, Str, True, U64};

/// The thread a record names by its `c`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum On {
    /// No `c`: the main thread (the driver's outside its section).
    Main,
    /// A connection's relay: any `c`.
    Relay,
    /// `c` 0: the driver's section.
    Section,
    /// `c` 1: the driver's reader.
    Reader,
}

/// A record kind of one thread: the fields every such record holds beside the base ones, then those of exactly one of
/// its results.
#[derive(Debug, Clone, Copy)]
pub struct Record {
    pub half: Half,
    pub on: On,
    pub k: &'static str,
    pub args: &'static [Field],
    pub results: &'static [&'static [Field]],
}

/// The largest clock value and duration a record holds (2^62 ns, 146 years): a monotonic clock read is below it, the
/// options refuse a longer duration, and no sum of two of them overflows the replayed code's arithmetic.
pub const STAMP_MAX: u64 = 1 << 62;

/// Every record's base fields (`c` beside them when the thread has one).
pub const BASE: [Field; 3] = [
    f("g", U64, R, "the record's place: 0..n-1 in physical order"),
    f(
        "ns",
        U64,
        V,
        "not before the record before it, all stamped under one lock [proxy_env.rs:427 `let ns = parts::mono_ns();`], \
         at most STAMP_MAX; a line's is its journal line's mono_ns",
    ),
    f("k", Str, R, "the call the replayed code makes there"),
];
pub const THREAD: Field = f(
    "c",
    U64,
    R,
    "the connection (its accept line's seq) or the driver's thread",
);

const JK: Field = f("jk", Str, R, "the kind of the journal line at its seq");
const J: Field = f("j", U64, R, "the line's seq, one record a seq");
const T: Field = f("t", Str, D, "the live journal's line at its seq");
const PRE: Field = f(
    "pre",
    U64,
    V,
    "the consumer's C3 check: its thread's previous clock value <= pre <= its own ns \
     [proxy_env.rs:573 `let pre = parts::mono_ns();`]",
);
/// A call's result: the replay runs the producer's code on it, and every later record and line must be that run's. A
/// number's own bounds are [`bound_problem`]'s (C13.3), each `by` with the producer's line that gives them.
const RESULT: &str =
    "a result of the call: the code re-run on it makes every later record and line";
const FLAG: Field = f("r", Bool, V, RESULT);
const OK: Field = f("r", Is("ok"), V, RESULT);
const ERR: Field = f("r", Is("err"), V, RESULT);
const E: Field = f(
    "e",
    Errno,
    V,
    "1 <= e <= 4095, the kernel's range; of a read or a write never EAGAIN or EINTR (their own results) \
     [tui_env.rs:380 `fn count(r: &rustix::io::Result<usize>) -> String {`]",
);
const OS_E: Field = f(
    "e",
    OsError,
    V,
    "1 <= e <= 4095, or -1 on the host's side: a stream not connected \
     [proxy_env.rs:628 `None => Err(std::io::Error::from(std::io::ErrorKind::NotConnected)),`]; of a read or a write \
     never EAGAIN or EINTR (their own results) \
     [proxy_env.rs:749 `Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {`]",
);
const WHY: Field = f("t", Str, V, RESULT);
const AGAIN: Field = f("r", Is("again"), V, RESULT);
const INTR: Field = f("r", Is("intr"), V, RESULT);
const COUNT: Field = f(
    "r",
    U64,
    V,
    "the descriptors with an event, at most the polled ones \
     [proxy_env.rs:703 `let r = rustix::event::poll(&mut fds, Some(&TICK));`], \
     [tui_env.rs:834 `let r = rustix::event::poll(&mut fds, Some(&TICK));`]",
);
/// A relay poll's returned events of one side.
/// The proxy's two sides are connected Unix streams: the kernel gives both bits from the one state of the peer's close.
const REVENTS: &str = "events of the asked ones, POLLERR, POLLHUP and POLLNVAL, in 16 bits; POLLIN with POLLHUP when it was asked (a \
     connected stream's hang-up is its end of file too); none of a side not polled or of a failed poll \
     [proxy_env.rs:704 `let mut revents = fds.iter().map(rustix::event::PollFd::revents);`]";
const SOME: Field = f("r", Is("n"), V, RESULT);
const ACCEPTED: Field = f(
    "n",
    U64,
    V,
    "at most the bytes offered [proxy_env.rs:770 `let r = self.with(side, |mut s| s.write(bytes));`], \
     [tui_env.rs:716 `let r = self.with_master(|fd| rustix::io::write(fd, bytes));`]",
);
const READ: Field = f(
    "n",
    U64,
    R,
    "the capture stream's bytes: the reads' counts are the stream's length",
);
const OFF: Field = f("off", U64, R, "the stream's bytes before the call");
const LEN: Field = f("len", U64, R, "the code's buffer");
const SIDE: Field = f("s", Str, R, "the code's side");
const PLAN_LEN: Field = f("plan_len", U64, R, "the plan file's length");
const PLAN_SHA: Field = f("plan_sha256", Str, R, "the plan file's digest");
const FILE: Field = f("file", Str, R, "the code's file name");
const SEND: Field = f(
    "i",
    U64,
    R,
    "the sends (the receives) before it: the channel keeps their order",
);
const UNIT_RESULT: &[&[Field]] = &[&[OK], &[ERR, E]];
const STREAM_RESULT: &[&[Field]] = &[&[OK], &[ERR, OS_E]];
const TEXT_RESULT: &[&[Field]] = &[&[OK], &[ERR, WHY]];
const EOF: Field = f("r", Is("eof"), V, RESULT);
/// The proxy's reads and writes (std), then the driver's (rustix).
const STREAM_READ: &[&[Field]] = &[&[SOME, READ, OFF], &[EOF], &[AGAIN], &[INTR], &[ERR, OS_E]];
const STREAM_WRITE: &[&[Field]] = &[&[SOME, ACCEPTED], &[AGAIN], &[INTR], &[ERR, OS_E]];
const PTY_READ: &[&[Field]] = &[&[SOME, READ, OFF], &[EOF], &[AGAIN], &[INTR], &[ERR, E]];
const PTY_WRITE: &[&[Field]] = &[&[SOME, ACCEPTED], &[AGAIN], &[INTR], &[ERR, E]];
const NONE: &[&[Field]] = &[&[]];

const fn rec(
    half: Half,
    on: On,
    k: &'static str,
    args: &'static [Field],
    results: &'static [&'static [Field]],
) -> Record {
    Record {
        half,
        on,
        k,
        args,
        results,
    }
}

/// Every record kind but the end record: the proxy's (proxy_env.rs `Live`, `Store`), then the driver's (tui_env.rs
/// `Live`).
pub const RECORDS: &[Record] = &[
    rec(Half::Proxy, On::Main, "line", &[JK, J, T], NONE),
    rec(Half::Proxy, On::Main, "stop_store", &[PRE], NONE),
    rec(Half::Proxy, On::Relay, "line", &[JK, J], NONE),
    rec(Half::Proxy, On::Relay, "stop", &[PRE, FLAG], NONE),
    rec(Half::Proxy, On::Relay, "socket", &[], UNIT_RESULT),
    rec(Half::Proxy, On::Relay, "connect", &[], UNIT_RESULT),
    rec(
        Half::Proxy,
        On::Relay,
        "sleep",
        &[f("req", U64, R, "the code's tick")],
        NONE,
    ),
    rec(Half::Proxy, On::Relay, "nonblock", &[SIDE], STREAM_RESULT),
    rec(
        Half::Proxy,
        On::Relay,
        "poll",
        &[
            f(
                "ec",
                OrNull(&U64),
                R,
                "the events the code asks of the client",
            ),
            f(
                "eh",
                OrNull(&U64),
                R,
                "the events the code asks of the host",
            ),
            f("rc", U64, V, REVENTS),
            f("rh", U64, V, REVENTS),
        ],
        &[&[COUNT], &[E]],
    ),
    rec(Half::Proxy, On::Relay, "read", &[SIDE, LEN], STREAM_READ),
    rec(
        Half::Proxy,
        On::Relay,
        "write",
        &[SIDE, OFF, LEN],
        STREAM_WRITE,
    ),
    rec(Half::Proxy, On::Relay, "shutdown", &[SIDE], STREAM_RESULT),
    rec(Half::Driver, On::Main, "line", &[JK, J, T], NONE),
    rec(
        Half::Driver,
        On::Section,
        "start",
        &[
            f("j", U64, R, "the lifecycle lines before the release"),
            PLAN_LEN,
            PLAN_SHA,
            f("bound_ns", U64, D, "the `plan` line's"),
            f("settle_ns", U64, D, "the `plan` line's"),
            f(
                "first_screen_ns",
                U64,
                V,
                "the first screen's deadline: the section re-run under it sees its first frame, or not, where the \
                 records say [tui.rs:920 `let deadline = start.saturating_add(self.start.first_screen_ns);`]; at most \
                 STAMP_MAX, as every duration option [tui.rs:1392 `Opt::optional(\"first-screen-s\", Takes::Number(STAMP_MAX / NS_OF_S)),`]",
            ),
            f("size", Str, R, "the plan file's first size"),
            f("rx", Bool, R, "the section starts without a receiver"),
            f("master", Bool, R, "it starts with the master"),
            f("slave", Bool, R, "it starts with the slave"),
        ],
        NONE,
    ),
    rec(Half::Driver, On::Section, "clock", &[], NONE),
    rec(Half::Driver, On::Section, "line", &[JK, J], NONE),
    rec(Half::Driver, On::Section, "term", &[FLAG], NONE),
    rec(
        Half::Driver,
        On::Section,
        "plan",
        &[],
        &[&[OK, PLAN_LEN, PLAN_SHA], &[ERR, WHY]],
    ),
    rec(
        Half::Driver,
        On::Section,
        "wait_file",
        &[FILE, f("limit", U64, R, "the code's limit")],
        &[
            &[OK, f("v", Json, V, RESULT)],
            &[f("r", Is("signal"), V, RESULT)],
            &[ERR, WHY],
        ],
    ),
    rec(
        Half::Driver,
        On::Section,
        "write_file",
        &[FILE, f("v", Json, R, "the code's object")],
        TEXT_RESULT,
    ),
    rec(Half::Driver, On::Section, "reader_start", &[], TEXT_RESULT),
    rec(
        Half::Driver,
        On::Section,
        "spawn",
        &[],
        &[
            &[
                OK,
                f(
                    "pid",
                    U64,
                    V,
                    "1 <= pid < 2^31 [tui_env.rs:637 `let pid = child.id();`]",
                ),
            ],
            &[ERR, WHY],
        ],
    ),
    rec(
        Half::Driver,
        On::Section,
        "tui",
        &[f("pid", U64, R, "the spawned pid")],
        &[
            &[
                OK,
                f("unit", Str, V, RESULT),
                f("start_time", U64, V, RESULT),
            ],
            &[ERR, WHY],
        ],
    ),
    rec(Half::Driver, On::Section, "publish", &[], TEXT_RESULT),
    rec(
        Half::Driver,
        On::Section,
        "recv",
        &[PRE, f("wait", U64, R, "the code's wait")],
        &[
            &[f("r", Is("chunk"), V, RESULT), SEND],
            &[f("r", Is("end"), V, RESULT), SEND],
            &[f("r", Is("timeout"), V, RESULT)],
            &[f("r", Is("disconnected"), V, RESULT)],
        ],
    ),
    rec(
        Half::Driver,
        On::Section,
        "try_recv",
        &[PRE],
        &[
            &[f("r", Is("chunk"), V, RESULT), SEND],
            &[f("r", Is("end"), V, RESULT), SEND],
            &[f("r", Is("empty"), V, RESULT)],
            &[f("r", Is("disconnected"), V, RESULT)],
        ],
    ),
    rec(Half::Driver, On::Section, "write", &[OFF, LEN], PTY_WRITE),
    rec(
        Half::Driver,
        On::Section,
        "winsize",
        &[
            f("size", Str, R, "the plan's next size"),
            f("at", U64, R, "the PTY-out bytes parsed before it"),
        ],
        UNIT_RESULT,
    ),
    // A detach's (tui/detach.rs): the lock poller asked, its word, the TUI's own end.
    rec(
        Half::Driver,
        On::Section,
        "arm",
        &[f("who", U64, R, "the spawned pid")],
        TEXT_RESULT,
    ),
    rec(
        Half::Driver,
        On::Section,
        "edge",
        &[f("wait", U64, R, "the code's wait")],
        &[
            &[
                f("r", Is("edge"), V, RESULT),
                f("who", U64, V, RESULT),
                f("poll", U64, V, RESULT),
            ],
            &[f("r", Is("timeout"), V, RESULT)],
            &[ERR, WHY],
        ],
    ),
    rec(
        Half::Driver,
        On::Section,
        "leave",
        &[f("limit", U64, R, "the code's limit")],
        &[
            &[
                OK,
                f(
                    "exit",
                    OrNull(&U64),
                    V,
                    "the kernel's result: 0 to 255, or null when a signal ended it",
                ),
                f(
                    "signal",
                    OrNull(&U64),
                    V,
                    "the kernel's result: 1 to 64, or null when it exited",
                ),
                f("start_time", U64, V, RESULT),
            ],
            &[f("r", Is("timeout"), V, RESULT)],
            &[ERR, WHY],
        ],
    ),
    rec(Half::Driver, On::Section, "stop_store", &[PRE], NONE),
    rec(
        Half::Driver,
        On::Section,
        "join",
        &[f(
            "r",
            Str,
            R,
            "ok when the section started a reader, else none (a panicked reader's run is refused)",
        )],
        NONE,
    ),
    rec(Half::Driver, On::Section, "close", &[FLAG], NONE),
    rec(Half::Driver, On::Reader, "stop", &[PRE, FLAG], NONE),
    rec(
        Half::Driver,
        On::Reader,
        "poll",
        &[
            f("ev", U64, R, "the events the code asks"),
            f(
                "rv",
                U64,
                V,
                "events of the asked ones, POLLERR, POLLHUP and POLLNVAL, in 16 bits, none exactly when no descriptor \
                 is ready [tui_env.rs:835 `revents = fds[0].revents().bits();`]",
            ),
        ],
        &[&[COUNT], &[ERR, E]],
    ),
    rec(Half::Driver, On::Reader, "read", &[LEN], PTY_READ),
    rec(Half::Driver, On::Reader, "clock", &[], NONE),
    rec(
        Half::Driver,
        On::Reader,
        "send",
        &[
            PRE,
            SEND,
            f("at", U64, R, "the reader's clock read before it"),
        ],
        &[
            &[f("n", U64, R, "the read's bytes"), OK],
            &[f("n", U64, R, "the read's bytes"), CLOSED],
            &[f("end", True, R, "the reader's end"), OK],
            &[f("end", True, R, "the reader's end"), CLOSED],
        ],
    ),
];
const CLOSED: Field = f("r", Is("closed"), V, RESULT);

/// A capture file's account in the end record.
const ACCOUNT: &[Field] = &[
    f("len", U64, R, "the capture file's length"),
    f("sha256", Str, R, "the capture file's digest"),
];
/// The end record's token account: the proxy's and the driver's (which knows the host token alone, so 1 and 0).
const TOKEN: &[Field] = &[
    f(
        "known",
        U64,
        V,
        "1 <= known <= KNOWN_MAX, known <= 1 + the forwarded header values of 16 bytes or more [proxy_env.rs:80 `pub const KNOWN_MAX: usize = 64;`]: the host value \
         [proxy_env.rs:1569 `proof.known.push(token.to_vec());`] and at most one new value a header value that can be \
         one [proxy.rs:751 `.filter(|v| !v.is_empty())`], [proxy_env.rs:1574 `if !token_ok(value) {`]",
    ),
    f(
        "header_values",
        U64,
        R,
        "the X-HoH-Token lines of the request heads the re-run relays forward, over the masked stream (the mask keeps \
         the name and the length): the write-out's own count \
         [proxy_env.rs:1606 `proof.masked.header_values += 1;`]",
    ),
    f(
        "elsewhere",
        U64,
        V,
        "0: any other writes no content [proxy_env.rs:1653 `masked.elsewhere + masked.residual > 0,`]",
    ),
    f(
        "invalid",
        U64,
        V,
        "0: any other writes no content [proxy_env.rs:1656 `(Reason::TokenInvalid, masked.invalid > 0),`]",
    ),
    f(
        "unparsed_heads",
        U64,
        R,
        "the re-run relays' unparsed heads that hold the header's name, 0: any other writes no content \
         [proxy_env.rs:1659 `(Reason::TokenInUnparsedHead, masked.unparsed_heads > 0),`]",
    ),
    f(
        "set_overflow",
        Bool,
        V,
        "known > KNOWN_MAX [proxy_env.rs:1586 `proof.masked.set_overflow = inner.known_overflow || proof.known.len() > KNOWN_MAX;`], \
         false: an overflow writes no content [proxy_env.rs:1657 `(Reason::TokenSetOverflow, masked.set_overflow),`]",
    ),
];
const STREAM: Field = f(
    "c",
    U64,
    R,
    "each thread whose reads the records hold, in order",
);
const PLACE: &str =
    "the stream's place: after the one before it, its length the sum of its reads' counts";
const END_RECORDS: Field = f("records", U64, R, "the records before it");
const END_LINES: Field = f("lines", U64, R, "the line records before it");
const END_CAP: Field = f(
    "cap",
    U64,
    D,
    "the begin line's capture_cap; the production cap unless the option was used, never above it \
     [proxy.rs:224 `Opt::optional(\"capture-cap\", Takes::Number(proxy_env::CAP as u64)),`], \
     [tui.rs:1395 `Opt::optional(\"capture-cap\", Takes::Number(tui_env::CAP as u64)),`]",
);
const END_OPTION: Field = f("cap_option", Bool, D, "the begin line's cap_option");
const END_OVERFLOW: Field = f(
    "overflow",
    OrNull(&U64),
    V,
    "null: an overflow writes no content [proxy_env.rs:1658 `(Reason::CaptureOverflow, inner.overflow.is_some()),`]",
);
const END_WRITE_OUT: Field = f(
    "write_out_ns",
    U64,
    V,
    "a duration that began after the last record and ended before the exit line's stamp: at most the one's mono_ns \
     less the other's ns [proxy_env.rs:1908 `\"write_out_ns\": parts::mono_ns() - started,`]",
);
/// The exit line's exact bytes (C5.2): in the sealed record only, the dry replay runs before it.
const END_EXIT: Field = f("exit", Str, D, "the live journal's last line");

/// The end record of each half, the last record: no base field but `k`.
pub const END: [(Half, &[Field]); 2] = [
    (
        Half::Proxy,
        &[
            f("k", Is("end"), R, "the stream's one end"),
            END_RECORDS,
            END_LINES,
            END_CAP,
            END_OPTION,
            END_OVERFLOW,
            f(
                "conns",
                Ty::List(&[STREAM, f("c2h", Pair, R, PLACE), f("h2c", Pair, R, PLACE)]),
                R,
                "the connections the records read from",
            ),
            f("token", Obj(TOKEN), V, "each of its fields"),
            END_WRITE_OUT,
            f("c2h", Obj(ACCOUNT), R, "the capture file"),
            f("h2c", Obj(ACCOUNT), R, "the capture file"),
            END_EXIT,
        ],
    ),
    (
        Half::Driver,
        &[
            f("k", Is("end"), R, "the stream's one end"),
            END_RECORDS,
            END_LINES,
            END_CAP,
            END_OPTION,
            END_OVERFLOW,
            f(
                "conns",
                Ty::List(&[STREAM, f("pty", Pair, R, PLACE)]),
                R,
                "the reader, once it read a byte",
            ),
            f("token", Obj(TOKEN), V, "each of its fields"),
            END_WRITE_OUT,
            f("pty", Obj(ACCOUNT), R, "the capture file"),
            END_EXIT,
        ],
    ),
];

/// Whether a journal line names an earlier one (`of`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Of {
    No,
    Yes,
    /// The line it would name may not have been written.
    Maybe,
}

/// A journal line's kind: the line of the producer's code that writes it (the first), its class (every field's: R, the
/// replayed code writes the line again; D, the line record's bytes and the live journal hold it), its fields beside the
/// base keys seq, mono_ns, kind and `of`.
#[derive(Debug, Clone, Copy)]
pub struct Line {
    pub half: Half,
    pub kind: &'static str,
    pub at: &'static str,
    pub class: Class,
    pub of: Of,
    pub fields: &'static [(&'static str, Ty)],
}

const fn line(
    half: Half,
    kind: &'static str,
    at: &'static str,
    class: Class,
    of: Of,
    fields: &'static [(&'static str, Ty)],
) -> Line {
    Line {
        half,
        kind,
        at,
        class,
        of,
        fields,
    }
}

/// Every journal line kind of both producers (Amendment 5 C7.2, C9.1).
#[rustfmt::skip]
pub const LINES: &[Line] = &[
    // The proxy's main thread.
    line(Half::Proxy, "begin", "proxy.rs:277", D, Of::No, &[("pid", U64), ("start_time", U64), ("boot_id", Str), ("time_ns", Str), ("capture", Str), ("capture_cap", U64), ("cap_option", Bool)]),
    line(Half::Proxy, "accept", "proxy.rs:313", D, Of::No, &[("peer", OrNull(&U64))]),
    line(Half::Proxy, "stop", "proxy.rs:329", D, Of::No, &[]),
    line(Half::Proxy, "swap_back", "proxy.rs:344", D, Of::No, &[("restored", Bool)]),
    line(Half::Proxy, "exit", "proxy.rs:363", D, Of::No, &[("status", U64)]),
    // A relay's.
    line(Half::Proxy, "connect", "proxy.rs:1143", R, Of::Yes, &[]),
    line(Half::Proxy, "connect_failed", "proxy.rs:1139", R, Of::Yes, &[("why", Str)]),
    line(Half::Proxy, "client_read", "proxy.rs:1231", R, Of::Yes, &[("offset", U64)]),
    line(Half::Proxy, "host_write", "proxy.rs:1288", R, Of::Yes, &[("offset", U64)]),
    line(Half::Proxy, "request", "proxy.rs:706", R, Of::Yes, &[("method", Str), ("path", Str), ("query", Json), ("query_repeated", Json)]),
    line(Half::Proxy, "request_head", "proxy.rs:779", R, Of::Yes, &[("length", U64), ("range", Json)]),
    line(Half::Proxy, "command", "proxy.rs:826", R, Of::Yes, &[("name", Str), ("command_id", Str)]),
    line(Half::Proxy, "response", "proxy.rs:961", R, Of::Yes, &[("status", U64), ("media", Str), ("framing", Str), ("declared_len", OrNull(&U64))]),
    line(Half::Proxy, "body", "proxy.rs:1014", R, Of::Yes, &[("offset", U64)]),
    line(Half::Proxy, "event", "proxy.rs:1035", R, Of::Yes, &[("id", OrNull(&Str)), ("data_bytes", U64), ("data_sha256", Str), ("json", Bool), ("text_bytes", U64), ("event_seq", OrNull(&U64)), ("run", OrNull(&Str)), ("attempt", OrNull(&Str)), ("event", OrNull(&Str)), ("native", OrNull(&Str)), ("marker", OrNull(&Pair)), ("boundary", OrNull(&Str))]),
    line(Half::Proxy, "body_end", "proxy.rs:1075", R, Of::Yes, &[("items", OrNull(&U64)), ("watermark", OrNull(&U64)), ("wire_bytes", U64), ("decoded_bytes", U64)]),
    line(Half::Proxy, "invalid", "proxy.rs:734", R, Of::Yes, &[("why", Str)]),
    line(Half::Proxy, "stray", "proxy.rs:1333", R, Of::Yes, &[("side", Str), ("bytes", U64)]),
    line(Half::Proxy, "client_eof", "proxy.rs:1227", R, Of::Yes, &[]),
    line(Half::Proxy, "client_close", "proxy.rs:1166", R, Of::Yes, &[]),
    line(Half::Proxy, "host_shut", "proxy.rs:1305", R, Of::Yes, &[]),
    line(Half::Proxy, "host_eof", "proxy.rs:1272", R, Of::Yes, &[]),
    line(Half::Proxy, "client_shut", "proxy.rs:1318", R, Of::Yes, &[]),
    line(Half::Proxy, "relay_end", "proxy.rs:1126", R, Of::Yes, &[("client_read", U64), ("host_written", U64), ("host_read", U64), ("client_written", U64), ("unfinished_response", U64), ("unfinished_request", U64)]),
    // The driver's main thread outside its section.
    line(Half::Driver, "begin", "tui.rs:1525", D, Of::No, &[("pid", U64), ("start_time", U64), ("boot_id", Str), ("time_ns", Str), ("capture", Str), ("capture_cap", U64), ("cap_option", Bool)]),
    line(Half::Driver, "plan", "tui.rs:1531", D, Of::Yes, &[("bound_ns", U64), ("settle_ns", U64)]),
    line(Half::Driver, "proxy", "tui.rs:1713", D, Of::Yes, &[("pid", U64), ("start_time", U64)]),
    line(Half::Driver, "tui_exit", "tui.rs:1729", D, Of::Maybe, &[("exit", OrNull(&U64)), ("signal", OrNull(&U64)), ("killed", Bool)]),
    line(Half::Driver, "proxy_exit", "tui.rs:1722", D, Of::Maybe, &[("exit", OrNull(&U64)), ("signal", OrNull(&U64)), ("killed", Bool)]),
    line(Half::Driver, "exit", "tui.rs:1578", D, Of::No, &[("status", U64)]),
    // The section's (stop and hangup a driver's that never got its release too: [`UNRELEASED`]).
    line(Half::Driver, "release", "tui.rs:865", R, Of::Yes, &[]),
    line(Half::Driver, "phase", "tui.rs:904", R, Of::Yes, &[("size", Str)]),
    line(Half::Driver, "attach", "tui.rs:973", R, Of::Yes, &[]),
    line(Half::Driver, "child", "tui.rs:977", R, Of::Yes, &[("pid", U64)]),
    line(Half::Driver, "tui", "tui.rs:986", R, Of::Yes, &[("unit", Str), ("pid", U64), ("start_time", U64)]),
    line(Half::Driver, "registered", "tui.rs:885", R, Of::Yes, &[("unit", Str), ("pid", U64), ("start_time", U64)]),
    line(Half::Driver, "input", "tui.rs:1212", R, Of::Yes, &[("key", Str), ("expected", Str), ("single_line", Bool)]),
    line(Half::Driver, "out", "tui.rs:1005", R, Of::No, &[("read_ns", U64), ("offset", U64)]),
    line(Half::Driver, "frame", "tui.rs:1011", R, Of::Yes, &[("end", Str), ("size", Str), ("cursor", Pair), ("editor", Str), ("event_seq", OrNull(&U64))]),
    line(Half::Driver, "outcome", "tui.rs:923", R, Of::Yes, &[("status", Str)]),
    line(Half::Driver, "timeout", "tui.rs:1231", R, Of::Yes, &[]),
    line(Half::Driver, "settle", "tui.rs:1142", R, Of::Yes, &[("outcome", Str), ("stable_mono_ns", OrNull(&U64))]),
    line(Half::Driver, "check", "tui.rs:1168", R, Of::Yes, &[("ok", Bool)]),
    line(Half::Driver, "sight", "tui/t10.rs:641", R, Of::Yes, &[("what", Str), ("view", Str), ("via", Str), ("name", OrNull(&Str)), ("row", U64), ("text", Str), ("block", Str), ("grapheme_offset", U64), ("event_seq", U64)]),
    line(Half::Driver, "enter", "tui/detach.rs:102", R, Of::Yes, &[("choice", OrNull(&Str)), ("poll", U64)]),
    line(Half::Driver, "entered", "tui/detach.rs:104", R, Of::Yes, &[]),
    line(Half::Driver, "restore", "tui/detach.rs:164", R, Of::Yes, &[]),
    line(Half::Driver, "left", "tui/detach.rs:172", R, Of::Yes, &[("exit", OrNull(&U64)), ("signal", OrNull(&U64)), ("start_time", U64)]),
    line(Half::Driver, "stop", "tui.rs:852", R, Of::No, &[("why", Str)]),
    line(Half::Driver, "hangup", "tui.rs:1329", R, Of::Yes, &[("master_closed", Bool)]),
];

/// The kinds whose class depends on the run (C13.6): a driver that never got its release (no `start` record) writes them
/// itself, outside any replayed section, so their class there is this one: the line record's bytes.
pub const UNRELEASED: [(&str, Class); 2] = [("stop", D), ("hangup", D)];

// ---- the DIAGNOSTICS schema (C11.1) --------------------------------------------------------------------------------

/// Why an artifact is INVALID, or an output is refused: the closed list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    // The sealed sources.
    NotJson,
    SealedRecord,
    NoEndRecord,
    AfterEnd,
    LineRecord,
    LineTwice,
    LineFields,
    StreamOutside,
    // The re-run and the journal's comparison.
    Divergence,
    JournalFraming,
    JournalSeq,
    LineDiffers,
    UnreplayedLine,
    ForeignLine,
    UnrecordedLine,
    MissingLine,
    Relation,
    Metamorphic,
    StartState,
    PlanDigest,
    ForeignThread,
    // The directory.
    RefusalMarker,
    ProxyIncomplete,
    DriverIncomplete,
    OtherHalfInvalid,
    // The producer's own end.
    DryReplayInvalid,
    WriteOutFailed,
    // The token proof and the capture's bound.
    TokenElsewhere,
    TokenDecoded,
    TokenInvalid,
    TokenSetOverflow,
    TokenInUnparsedHead,
    TokenInPlan,
    TokenInProtocolFile,
    CaptureOverflow,
}

/// Each reason's word.
pub const REASONS: [(Reason, &str); 35] = [
    (Reason::NotJson, "not_json"),
    (Reason::SealedRecord, "sealed_record"),
    (Reason::NoEndRecord, "no_end_record"),
    (Reason::AfterEnd, "after_end"),
    (Reason::LineRecord, "line_record"),
    (Reason::LineTwice, "line_twice"),
    (Reason::LineFields, "line_fields"),
    (Reason::StreamOutside, "stream_outside"),
    (Reason::Divergence, "DIVERGENCE"),
    (Reason::JournalFraming, "journal_framing"),
    (Reason::JournalSeq, "journal_seq"),
    (Reason::LineDiffers, "line_differs"),
    (Reason::UnreplayedLine, "unreplayed_line"),
    (Reason::ForeignLine, "foreign_line"),
    (Reason::UnrecordedLine, "unrecorded_line"),
    (Reason::MissingLine, "missing_line"),
    (Reason::Relation, "relation_iv"),
    (Reason::Metamorphic, "metamorphic_difference"),
    (Reason::StartState, "start_state"),
    (Reason::PlanDigest, "plan_digest"),
    (Reason::ForeignThread, "foreign_thread"),
    (Reason::RefusalMarker, "refusal_marker"),
    (Reason::ProxyIncomplete, "proxy_incomplete"),
    (Reason::DriverIncomplete, "driver_incomplete"),
    (Reason::OtherHalfInvalid, "other_half_invalid"),
    (Reason::DryReplayInvalid, "dry_replay_invalid"),
    (Reason::WriteOutFailed, "write_out_failed"),
    (Reason::TokenElsewhere, "token_elsewhere"),
    (Reason::TokenDecoded, "token_decoded"),
    (Reason::TokenInvalid, "token_invalid"),
    (Reason::TokenSetOverflow, "token_set_overflow"),
    (Reason::TokenInUnparsedHead, "token_in_unparsed_head"),
    (Reason::TokenInPlan, "token_in_plan"),
    (Reason::TokenInProtocolFile, "token_in_protocol_file"),
    (Reason::CaptureOverflow, "capture_overflow"),
];

impl Reason {
    pub fn tag(self) -> &'static str {
        REASONS
            .iter()
            .find(|(r, _)| *r == self)
            .map_or(OTHER, |(_, tag)| tag)
    }

    pub fn of(tag: &str) -> Option<Reason> {
        REASONS.iter().find(|(_, t)| *t == tag).map(|(r, _)| *r)
    }
}

/// The word for anything its key's list does not hold.
pub const OTHER: &str = "other";

/// A scalar of a [`Diag`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A call record's place (its `g`), a line's place in its file, a journal line's seq.
    Record,
    Line,
    Seq,
    /// A connection (its accept line's seq) or a driver's thread; the line a decoded value belongs to.
    C,
    Of,
    /// A place in a file or a stream, a length there, a count, a frame end's index.
    Offset,
    Length,
    Count,
    Frame,
    /// A field or a kind of the tables above, the kind the replayed code called.
    Field,
    Kind,
    Called,
    /// What is wrong, where.
    What,
    Thread,
    Chunking,
    /// A file of a producer's, an output buffer or a decoder; an I/O error's kind.
    File,
    In,
    Error,
}

/// The largest number a diagnostic holds (a capture is at most 2^30 bytes): a larger one is this.
pub const COUNT_MAX: u64 = 1 << 40;

/// What a key of an INVALID artifact holds.
#[derive(Debug, Clone, Copy)]
pub enum Holds {
    /// An integer from 0 to this.
    Count(u64),
    OrNull(&'static Holds),
    /// `false` only; true or false.
    False,
    Flag,
    /// One of these words, or [`OTHER`].
    Words(&'static [&'static str]),
    /// A reason's word; a field's, a kind's name of the tables above.
    Reasons,
    Fields,
    Kinds,
    /// A file of [`FILES`] or a hold file's name ([`hold_name`]); those and an output buffer's or a decoder's.
    Files,
    Places,
    List(&'static Holds),
    /// An object of these same keys.
    Object,
}

const NUMBER: Holds = Holds::Count(COUNT_MAX);
/// What is wrong with a record, a line, a file: the words [`Key::What`] takes.
pub const WHATS: &[&str] = &[
    // A sealed record's field.
    "missing",
    "type",
    "undeclared",
    "no_such_kind",
    "bounds",
    "order",
    "repeated_key",
    "not_json",
    "not_an_object",
    "differs",
    "more",
    // A divergence.
    "another_call",
    "another_argument",
    "no_record",
    "not_consumed",
    "no_stamp",
    "no_count",
    "beyond_capture",
    "read_size",
    "accepted_size",
    "no_such_result",
    "another_send",
    "not_usable",
    // The journal's framing.
    "no_final_newline",
    "carriage_return",
    "empty_line",
    // A journal line against its source.
    "no_line_record",
    "another_kind",
    "another_stamp",
    "no_source_bytes",
    "beyond_the_records",
    "no_exit_line",
];
const THREADS: &[&str] = &["connection", "main", "section", "reader"];
const CHUNKINGS: &[&str] = &["whole", "split", "resize", "consumed"];
const ERRORS: &[&str] = &[
    "not_found",
    "permission_denied",
    "already_exists",
    "not_a_directory",
    "is_a_directory",
    "storage_full",
    "read_only",
    "broken_pipe",
    "invalid_input",
    "interrupted",
];

/// Every key of a [`Diag`] beside its `reason`.
pub const KEYS: [(Key, &str, Holds); 18] = [
    (Key::Record, "record", NUMBER),
    (Key::Line, "line", NUMBER),
    (Key::Seq, "seq", NUMBER),
    (Key::C, "c", NUMBER),
    (Key::Of, "of", NUMBER),
    (Key::Offset, "offset", NUMBER),
    (Key::Length, "length", NUMBER),
    (Key::Count, "count", NUMBER),
    (Key::Frame, "frame", NUMBER),
    (Key::Field, "field", Holds::Fields),
    (Key::Kind, "kind", Holds::Kinds),
    (Key::Called, "called", Holds::Kinds),
    (Key::What, "what", Holds::Words(WHATS)),
    (Key::Thread, "thread", Holds::Words(THREADS)),
    (Key::Chunking, "chunking", Holds::Words(CHUNKINGS)),
    (Key::File, "file", Holds::Files),
    (Key::In, "in", Holds::Places),
    (Key::Error, "error", Holds::Words(ERRORS)),
];

/// Every other key of an INVALID artifact: replay.json's ([`crate::proxy_replay::Replayed`]), `<producer>-invalid.json`'s
/// (proxy_env.rs `unsealed`), token-verdict.json's (proxy_env.rs `Verdict`). With [`KEYS`] and `reason`: the whole
/// DIAGNOSTICS schema.
pub const DIAGNOSTICS: &[(&str, Holds)] = &[
    (
        "schema",
        Holds::Words(&[
            "m4_measure.proxy_replay/1",
            "m4_measure.driver_replay/1",
            "m4_measure.write_out_invalid/1",
            "m4_measure.token_verdict/1",
        ]),
    ),
    ("valid", Holds::False),
    ("reason", Holds::Reasons),
    ("reasons", Holds::List(&Holds::Reasons)),
    // replay.json.
    ("verdict", Holds::Object),
    ("problems", Holds::List(&Holds::Object)),
    ("divergences", Holds::List(&Holds::Object)),
    ("journal_equal", Holds::Flag),
    ("journal_problems", Holds::List(&Holds::Object)),
    ("metamorphic", Holds::Object),
    ("seed", Holds::Count(u64::MAX)),
    ("differences", Holds::List(&Holds::Object)),
    ("driver", Holds::Object),
    // <producer>-invalid.json.
    ("status", Holds::Count(255)),
    ("diagnostics", Holds::List(&Holds::Object)),
    // token-verdict.json.
    ("producer", Holds::Words(&["driver"])),
    ("proxy", Holds::OrNull(&Holds::Object)),
    ("counts", Holds::Object),
    ("known", NUMBER),
    ("header_values", NUMBER),
    ("elsewhere", NUMBER),
    ("decoded", NUMBER),
    ("invalid", NUMBER),
    ("unparsed_heads", NUMBER),
    ("residual", NUMBER),
    ("protocol", NUMBER),
    ("set_overflow", Holds::Flag),
    ("capture", Holds::Object),
    ("recorded", Holds::Flag),
    ("cap", NUMBER),
    ("cap_option", Holds::Flag),
    ("overflow", Holds::OrNull(&NUMBER)),
    ("hits", Holds::List(&Holds::Object)),
];

/// The files a diagnostic names: both producers' own.
pub const FILES: &[&str] = &[
    crate::proxy_env::CALLS,
    crate::proxy_env::C2H,
    crate::proxy_env::H2C,
    crate::proxy_env::JOURNAL,
    crate::proxy_env::REPLAY,
    crate::proxy_env::TOKEN_VERDICT,
    crate::proxy_env::PROXY_INVALID,
    crate::proxy_env::DRIVER_INVALID,
    crate::tui_env::CALLS,
    crate::tui_env::PTY,
    crate::tui_env::JOURNAL,
    crate::tui_env::PLAN,
    crate::tui_env::READY,
    crate::tui_env::RELEASE,
    crate::tui_env::TUI,
    crate::tui_env::REGISTERED,
    crate::tui_env::TURN,
    crate::tui_env::PROXY_READY,
];
/// The output buffers and the decoders a token hit names beside the files.
const PLACES: &[&str] = &[
    "header",
    "journal",
    "report",
    "exit line",
    "query",
    "json",
    "body",
    "sse",
    "pty text",
    "screen rows",
    "journal strings",
];

/// The names of the tables' fields (a nested one as `token.known`), and of their kinds.
fn table_words() -> &'static (BTreeSet<String>, BTreeSet<&'static str>) {
    static WORDS: OnceLock<(BTreeSet<String>, BTreeSet<&'static str>)> = OnceLock::new();
    fn nested(within: &str, fields: &[Field], out: &mut BTreeSet<String>) {
        for field in fields {
            let name = format!("{within}{}", field.name);
            if let Ty::Obj(inner) | Ty::List(inner) = field.ty {
                nested(&format!("{name}."), inner, out);
            }
            out.insert(name);
        }
    }
    WORDS.get_or_init(|| {
        let mut fields = BTreeSet::new();
        nested("", &BASE, &mut fields);
        nested("", &[THREAD], &mut fields);
        for r in RECORDS {
            nested("", r.args, &mut fields);
            r.results.iter().for_each(|x| nested("", x, &mut fields));
        }
        END.iter().for_each(|(_, end)| nested("", end, &mut fields));
        fields.extend(LINE_BASE.map(str::to_owned));
        for l in LINES {
            fields.extend(l.fields.iter().map(|(name, _)| (*name).to_owned()));
        }
        let kinds = RECORDS
            .iter()
            .map(|r| r.k)
            .chain(LINES.iter().map(|l| l.kind))
            .chain(["end"]);
        (fields, kinds.collect())
    })
}

/// `name` is a hold file's or a burst's as the driver names them (tui_env.rs `hold_file`, `burst_file`), rebuilt from its
/// numbers (each of at most six digits).
fn hold_name(name: &str) -> Option<String> {
    let number = |s: &str| s.parse::<u32>().ok().filter(|n| *n < 1_000_000);
    let known = |ext: &str| ["json", "on", "off"].into_iter().find(|e| *e == ext);
    if let Some((size, ext)) = name.strip_prefix("burst-").and_then(|r| r.split_once('.')) {
        let (cols, rows) = size.split_once('x')?;
        return Some(format!(
            "burst-{}x{}.{}",
            number(cols)?,
            number(rows)?,
            known(ext)?
        ));
    }
    let (stem, ext) = name.strip_prefix("hold-")?.split_once('.')?;
    let ext = known(ext)?;
    let (size, n) = stem.split_once('-')?;
    let (cols, rows) = size.split_once('x')?;
    let k = format!("{}x{}-{}", number(cols)?, number(rows)?, number(n)?);
    Some(crate::tui_env::hold_file(&k, ext))
}

impl Holds {
    /// The key's own word for `text`: never the text itself, unless it is one of the list's.
    fn word(&self, text: &str) -> Cow<'static, str> {
        let one = |words: &[&'static str]| words.iter().find(|w| **w == text).copied();
        let (fields, kinds) = table_words();
        let found = match self {
            Holds::Words(words) => one(words).map(Cow::Borrowed),
            Holds::Reasons => Reason::of(text).map(|r| Cow::Borrowed(r.tag())),
            Holds::Fields => fields.get(text).map(|w| Cow::Borrowed(w.as_str())),
            Holds::Kinds => kinds.get(text).map(|w| Cow::Borrowed(*w)),
            Holds::Files => one(FILES)
                .map(Cow::Borrowed)
                .or_else(|| hold_name(text).map(Cow::Owned)),
            Holds::Places => one(PLACES)
                .or_else(|| one(FILES))
                .map(Cow::Borrowed)
                .or_else(|| hold_name(text).map(Cow::Owned)),
            _ => None,
        };
        found.unwrap_or(Cow::Borrowed(OTHER))
    }

    fn table(&self) -> Value {
        let words = |words: &mut dyn Iterator<Item = &str>| {
            let words: Vec<&str> = words.chain([OTHER]).collect();
            json!({ "words": words })
        };
        let (fields, kinds) = table_words();
        match self {
            Holds::Count(most) => json!({ "count": most }),
            Holds::OrNull(holds) => json!({ "or_null": holds.table() }),
            Holds::False => json!("false"),
            Holds::Flag => json!("flag"),
            Holds::Words(list) => words(&mut list.iter().copied()),
            Holds::Reasons => words(&mut REASONS.iter().map(|(_, tag)| *tag)),
            Holds::Fields => words(&mut fields.iter().map(String::as_str)),
            Holds::Kinds => words(&mut kinds.iter().copied()),
            Holds::Files => {
                let mut t = words(&mut FILES.iter().copied());
                t["hold"] = json!(true);
                t
            }
            Holds::Places => {
                let mut t = words(&mut PLACES.iter().chain(FILES).copied());
                t["hold"] = json!(true);
                t
            }
            Holds::List(holds) => json!({ "list": holds.table() }),
            Holds::Object => json!("object"),
        }
    }
}

/// A scalar's value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Scalar {
    Number(u64),
    Word(Cow<'static, str>),
}

/// One diagnostic: a reason with its scalars, each within its key's bound or of its key's closed list.
#[derive(Clone, PartialEq, Eq)]
pub struct Diag {
    reason: Reason,
    scalars: Vec<(Key, Scalar)>,
}

impl Key {
    fn row(self) -> (&'static str, Holds) {
        KEYS.iter()
            .find(|(k, ..)| *k == self)
            .map_or((OTHER, Holds::Words(&[])), |(_, name, holds)| {
                (*name, *holds)
            })
    }
}

impl Diag {
    pub fn new(reason: Reason) -> Diag {
        Diag {
            reason,
            scalars: Vec::new(),
        }
    }

    pub fn reason(&self) -> Reason {
        self.reason
    }

    fn put(mut self, key: Key, scalar: Scalar) -> Diag {
        self.scalars.retain(|(k, _)| *k != key);
        self.scalars.push((key, scalar));
        self
    }

    /// A number, at most the key's bound.
    pub fn at(self, key: Key, n: u64) -> Diag {
        match key.row().1 {
            Holds::Count(most) => self.put(key, Scalar::Number(n.min(most))),
            _ => self,
        }
    }

    /// [`Diag::at`] of an index or a length.
    pub fn index(self, key: Key, n: usize) -> Diag {
        self.at(key, u64::try_from(n).unwrap_or(u64::MAX))
    }

    /// The key's own word for `text` ([`OTHER`] for anything its list does not hold).
    pub fn word(self, key: Key, text: &str) -> Diag {
        match key.row().1 {
            Holds::Count(_) => self,
            holds => self.put(key, Scalar::Word(holds.word(text))),
        }
    }

    /// The record at `g` (its place in the whole order, when it names one).
    pub fn record(self, rec: &Value) -> Diag {
        let kind = rec["k"].as_str().unwrap_or("");
        let diag = match rec["g"].as_u64() {
            Some(g) => self.at(Key::Record, g),
            None => self,
        };
        diag.word(Key::Kind, kind)
    }

    pub fn value(&self) -> Value {
        let mut map = Map::new();
        map.insert("reason".to_owned(), json!(self.reason.tag()));
        for (key, scalar) in &self.scalars {
            let v = match scalar {
                Scalar::Number(n) => json!(n),
                Scalar::Word(w) => json!(w),
            };
            map.insert(key.row().0.to_owned(), v);
        }
        Value::Object(map)
    }

    /// A diagnostic another producer wrote, read back key by key: None unless it is one.
    pub fn parsed(v: &Value) -> Option<Diag> {
        let map = v.as_object()?;
        let mut diag = Diag::new(Reason::of(map.get("reason")?.as_str()?)?);
        for (name, v) in map.iter().filter(|(name, _)| *name != "reason") {
            let (key, _, holds) = KEYS.iter().find(|(_, n, _)| n == name)?;
            diag = match (holds, v) {
                (Holds::Count(most), v) => diag.at(*key, v.as_u64().filter(|n| n <= most)?),
                (_, Value::String(text)) => diag.word(*key, text),
                _ => return None,
            };
        }
        Some(diag)
    }
}

/// A diagnostic as a line of text (stderr): its reason, then its scalars.
impl std::fmt::Display for Diag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason.tag())?;
        for (key, scalar) in &self.scalars {
            match scalar {
                Scalar::Number(n) => write!(f, " {} {n}", key.row().0)?,
                Scalar::Word(w) => write!(f, " {} {w}", key.row().0)?,
            }
        }
        Ok(())
    }
}

impl std::fmt::Debug for Diag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

/// The word for an I/O error ([`Key::Error`]).
pub fn io_word(kind: std::io::ErrorKind) -> &'static str {
    use std::io::ErrorKind as K;
    match kind {
        K::NotFound => "not_found",
        K::PermissionDenied => "permission_denied",
        K::AlreadyExists => "already_exists",
        K::NotADirectory => "not_a_directory",
        K::IsADirectory => "is_a_directory",
        K::StorageFull => "storage_full",
        K::ReadOnlyFilesystem => "read_only",
        K::BrokenPipe => "broken_pipe",
        K::InvalidInput => "invalid_input",
        K::Interrupted => "interrupted",
        _ => OTHER,
    }
}

/// The diagnostics' values, and their distinct reasons in their order.
pub fn values(diags: &[Diag]) -> Vec<Value> {
    diags.iter().map(Diag::value).collect()
}

/// The reasons' words.
pub fn tags(reasons: &[Reason]) -> Vec<&'static str> {
    reasons.iter().map(|r| r.tag()).collect()
}

pub fn reasons<'a>(diags: impl IntoIterator<Item = &'a Diag>) -> Vec<Reason> {
    let mut out: Vec<Reason> = Vec::new();
    for d in diags {
        if !out.contains(&d.reason) {
            out.push(d.reason);
        }
    }
    out
}

// ---- reading a sealed JSON text ------------------------------------------------------------------------------------

/// Why a sealed JSON text is no object to judge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    NotJson,
    /// An object, at any depth, with one key twice (C13.2): a parser that kept one of them would hide the other.
    RepeatedKey,
}

impl Unread {
    /// The word of [`Key::What`].
    pub fn what(self) -> &'static str {
        match self {
            Unread::NotJson => "not_json",
            Unread::RepeatedKey => "repeated_key",
        }
    }
}

/// A JSON value whose objects hold each key once.
struct Closed(Value);

impl<'de> Deserialize<'de> for Closed {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Closed, D::Error> {
        struct Once;
        impl<'de> Visitor<'de> for Once {
            type Value = Value;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }
            fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
                Ok(json!(v))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
                Ok(json!(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
                Ok(json!(v))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
                Ok(json!(v))
            }
            fn visit_str<E>(self, v: &str) -> Result<Value, E> {
                Ok(json!(v))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
                let mut out = Vec::new();
                while let Some(Closed(v)) = seq.next_element()? {
                    out.push(v);
                }
                Ok(Value::Array(out))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
                let mut out = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    let Closed(v) = map.next_value()?;
                    if out.insert(key, v).is_some() {
                        return Err(A::Error::custom("a repeated key"));
                    }
                }
                Ok(Value::Object(out))
            }
        }
        de.deserialize_any(Once).map(Closed)
    }
}

/// The value of a sealed JSON text (a call record, a journal line, the lines a record carries).
pub fn closed(text: &[u8]) -> Result<Value, Unread> {
    match serde_json::from_slice::<Closed>(text) {
        Ok(Closed(v)) => Ok(v),
        // The visitor takes every value: the one error of the data itself is the repeated key.
        Err(e) if e.is_data() => Err(Unread::RepeatedKey),
        Err(_) => Err(Unread::NotJson),
    }
}

// ---- the checks ----------------------------------------------------------------------------------------------------

/// What is wrong with one field: its name ([`Key::Field`]; none: the object itself), the word of [`Key::What`].
type Wrong = (String, &'static str);

/// `v` is of type `ty`: else what is wrong, the field's name in front (`at`).
fn wrong(at: &str, v: &Value, ty: &Ty, out: &mut Vec<Wrong>) {
    let pair = |v: &Value| {
        v.as_array()
            .is_some_and(|a| a.len() == 2 && a.iter().all(Value::is_u64))
    };
    let errno = |v: &Value| v.as_u64().is_some_and(|e| (1..=4095).contains(&e));
    let ok = match ty {
        Ty::U64 => v.is_u64(),
        Ty::Errno => errno(v),
        Ty::OsError => errno(v) || v.as_i64() == Some(-1),
        Ty::Bool => v.is_boolean(),
        Ty::Str => v.is_string(),
        Ty::Is(s) => v.as_str() == Some(s),
        Ty::True => *v == Value::Bool(true),
        Ty::Json => true,
        Ty::Pair => pair(v),
        Ty::OrNull(ty) => {
            if !v.is_null() {
                wrong(at, v, ty, out);
            }
            return;
        }
        Ty::Obj(fields) => match v.as_object() {
            Some(map) => {
                out.extend(apart(at, map, fields.iter()));
                return;
            }
            None => false,
        },
        Ty::List(fields) => match v.as_array() {
            Some(items) => {
                for item in items {
                    match item.as_object() {
                        Some(map) => out.extend(apart(at, map, fields.iter())),
                        None => out.push((at.to_owned(), "type")),
                    }
                }
                return;
            }
            None => false,
        },
    };
    if !ok {
        out.push((at.to_owned(), "type"));
    }
}

/// Where `map`'s key set or types are not exactly `fields`'; `within`: the object's own name.
fn apart<'a>(
    within: &str,
    map: &Map<String, Value>,
    fields: impl Iterator<Item = &'a Field> + Clone,
) -> Vec<Wrong> {
    let name = |n: &str| {
        if within.is_empty() {
            n.to_owned()
        } else {
            format!("{within}.{n}")
        }
    };
    let mut out = Vec::new();
    for field in fields.clone() {
        match map.get(field.name) {
            None => out.push((name(field.name), "missing")),
            Some(v) => wrong(&name(field.name), v, &field.ty, &mut out),
        }
    }
    if map
        .keys()
        .any(|k| !fields.clone().any(|f| f.name == k.as_str()))
    {
        out.push((within.to_owned(), "undeclared"));
    }
    out
}

/// The diagnostic of what is wrong with an object: the first field, and how many there are.
fn said(reason: Reason, found: &[Wrong]) -> Option<Diag> {
    let (field, what) = found.first()?;
    let mut diag = Diag::new(reason).word(Key::What, what);
    if !field.is_empty() {
        diag = diag.word(Key::Field, field);
    }
    Some(if found.len() > 1 {
        diag.index(Key::Count, found.len())
    } else {
        diag
    })
}

/// The thread a record of `half` names.
fn on(half: Half, rec: &Map<String, Value>) -> Option<On> {
    match (half, rec.get("c")) {
        (_, None) => Some(On::Main),
        (Half::Proxy, Some(c)) if c.is_u64() => Some(On::Relay),
        (Half::Driver, Some(c)) if c.as_u64() == Some(0) => Some(On::Section),
        (Half::Driver, Some(c)) if c.as_u64() == Some(1) => Some(On::Reader),
        _ => None,
    }
}

/// C9.1, C13.3: what is wrong with a call record of `half` (None: nothing): its key set and types are exactly one of its
/// kind's row's results', and its numbers are within their bounds ([`out_of_bounds`]).
pub fn record_problem(half: Half, rec: &Value) -> Option<Diag> {
    let sealed = |what: &str| Diag::new(Reason::SealedRecord).word(Key::What, what);
    let Some(map) = rec.as_object() else {
        return Some(sealed("not_an_object"));
    };
    let k = map.get("k").and_then(Value::as_str);
    let row = on(half, map).and_then(|on| {
        RECORDS
            .iter()
            .find(|r| r.half == half && r.on == on && Some(r.k) == k)
    });
    let Some(row) = row else {
        return Some(sealed("no_such_kind"));
    };
    let thread = (row.on != On::Main).then_some(&THREAD);
    let mut closest: Option<Vec<Wrong>> = None;
    for result in row.results {
        let fields = BASE.iter().chain(thread).chain(row.args).chain(*result);
        let found = apart("", map, fields);
        if found.is_empty() {
            return out_of_bounds(half, rec).map(|field| {
                sealed("bounds")
                    .word(Key::Kind, row.k)
                    .word(Key::Field, field)
            });
        }
        if closest.as_ref().is_none_or(|c| found.len() < c.len()) {
            closest = Some(found);
        }
    }
    said(Reason::SealedRecord, &closest.unwrap_or_default()).map(|d| d.word(Key::Kind, row.k))
}

/// The events a poll returns without being asked for them.
const UNASKED: u64 = 0x8 | 0x10 | 0x20;

/// C13.3: the field of a call record (of its row's shape) whose number is outside the bounds its row's `by` states: what
/// no call of the producer's code returns. A read's count is class R, but the replay must not run on one past its buffer.
fn out_of_bounds(half: Half, rec: &Value) -> Option<&'static str> {
    let n = |name: &str| rec[name].as_u64();
    let k = rec["k"].as_str().unwrap_or("");
    let r = rec["r"].as_str();
    let stamps = ["ns", "pre", "first_screen_ns", "bound_ns", "settle_ns"];
    if let Some(name) = stamps
        .into_iter()
        .find(|name| n(name).is_some_and(|v| v > STAMP_MAX))
    {
        return Some(name);
    }
    if k == "leave" && r == Some("ok") {
        // A wait status is an exit code or a signal's number, never both (T10S3P3-R-102).
        let held = |name: &str, most: std::ops::RangeInclusive<u64>| {
            rec[name].is_null() || n(name).is_some_and(|v| most.contains(&v))
        };
        if !held("exit", 0..=255) {
            return Some("exit");
        }
        if !held("signal", 1..=64) || rec["exit"].is_null() == rec["signal"].is_null() {
            return Some("signal");
        }
    }
    let transfer = k == "read" || k == "write";
    if transfer && r == Some("n") {
        let least = u64::from(k == "read");
        let within = n("n")
            .zip(n("len"))
            .is_some_and(|(n, len)| (least..=len).contains(&n));
        return (!within).then_some("n");
    }
    if rec["e"].is_number() {
        let is = |e: rustix::io::Errno| rec["e"] == json!(e.raw_os_error());
        let own = transfer && (is(rustix::io::Errno::AGAIN) || is(rustix::io::Errno::INTR));
        let unconnected = rec["e"] == json!(-1) && rec["s"] != "h";
        if own || unconnected {
            return Some("e");
        }
    }
    if k == "poll" {
        let sides: &[(&str, &'static str)] = match half {
            Half::Proxy => &[("ec", "rc"), ("eh", "rh")],
            Half::Driver => &[("ev", "rv")],
        };
        let mut ready = 0;
        for (asked, got) in sides {
            let events = n(got).unwrap_or(0);
            let of = if n("r").is_none() {
                // A failed poll returns no events.
                0
            } else {
                n(asked).map_or(0, |asked| (asked | UNASKED) & 0xffff)
            };
            let has = |flag: PollFlags, of: u64| of & u64::from(flag.bits()) != 0;
            let unread = half == Half::Proxy
                && has(PollFlags::HUP, events)
                && has(PollFlags::IN, of)
                && !has(PollFlags::IN, events);
            if events & !of != 0 || unread {
                return Some(*got);
            }
            ready += u64::from(events != 0);
        }
        return n("r").is_some_and(|r| r != ready).then_some("r");
    }
    let pid = k == "spawn" && n("pid").is_some_and(|p| !(1..1 << 31).contains(&p));
    pid.then_some("pid")
}

/// C9.1: what is wrong with the end record of `half` (None: nothing); `sealed`: it holds the exit line (the written
/// one; the dry replay's does not yet).
pub fn end_problem(half: Half, end: &Value, sealed: bool) -> Option<Diag> {
    let Some(map) = end.as_object() else {
        return Some(Diag::new(Reason::SealedRecord).word(Key::What, "not_an_object"));
    };
    let found = apart(
        "",
        map,
        end_fields(half)
            .iter()
            .filter(|f| sealed || f.name != "exit"),
    );
    said(Reason::SealedRecord, &found).map(|d| d.word(Key::Kind, "end"))
}

fn end_fields(half: Half) -> &'static [Field] {
    END.iter()
        .find(|(h, _)| *h == half)
        .map_or(&[][..], |e| e.1)
}

/// C12.4: what a valid replay publishes of the end record: its class R and D fields, an object's by its own fields'
/// classes; a class V field is held to its bounds and not published.
pub fn published_end(half: Half, end: &Value) -> Value {
    fn of(fields: &[Field], v: &Value) -> Value {
        let mut out = Map::new();
        for field in fields {
            match field.ty {
                Ty::Obj(inner) => {
                    out.insert(field.name.to_owned(), of(inner, &v[field.name]));
                }
                _ if field.class != V => {
                    out.insert(field.name.to_owned(), v[field.name].clone());
                }
                _ => {}
            }
        }
        Value::Object(out)
    }
    of(end_fields(half), end)
}

/// C7.2, C9.1: what is wrong with a journal line of `half` against its kind's row (None: nothing).
pub fn line_problem(half: Half, journal_line: &Value) -> Option<Diag> {
    let fields = |what: &str| Diag::new(Reason::LineFields).word(Key::What, what);
    let Some(map) = journal_line.as_object() else {
        return Some(fields("not_an_object"));
    };
    let kind = map.get("kind").and_then(Value::as_str);
    let Some(row) = LINES
        .iter()
        .find(|l| l.half == half && Some(l.kind) == kind)
    else {
        return Some(fields("no_such_kind"));
    };
    let mut found: Vec<Wrong> = Vec::new();
    for base in ["seq", "mono_ns"] {
        if !map.get(base).is_some_and(Value::is_u64) {
            found.push((base.to_owned(), "type"));
        }
    }
    match (row.of, map.get("of")) {
        (Of::No, None) | (Of::Maybe, None) => {}
        (Of::Yes | Of::Maybe, Some(of)) if of.is_u64() => {}
        (Of::No, Some(_)) => found.push(("of".to_owned(), "undeclared")),
        _ => found.push(("of".to_owned(), "type")),
    }
    for (name, ty) in row.fields {
        match map.get(*name) {
            None => found.push(((*name).to_owned(), "missing")),
            Some(v) => wrong(name, v, ty, &mut found),
        }
    }
    if map
        .keys()
        .any(|k| !LINE_BASE.contains(&k.as_str()) && !row.fields.iter().any(|(n, _)| n == k))
    {
        found.push((String::new(), "undeclared"));
    }
    said(Reason::LineFields, &found).map(|d| d.word(Key::Kind, row.kind))
}

impl Ty {
    fn table(&self) -> Value {
        match self {
            Ty::U64 => json!("u64"),
            Ty::Errno => json!("errno"),
            Ty::OsError => json!("os_error"),
            Ty::Bool => json!("bool"),
            Ty::Str => json!("str"),
            Ty::Is(tag) => json!({"is": tag}),
            Ty::True => json!("true"),
            Ty::Json => json!("json"),
            Ty::Pair => json!("pair"),
            Ty::OrNull(ty) => json!({"or_null": ty.table()}),
            Ty::Obj(fields) => json!({"obj": fields_table(fields)}),
            Ty::List(fields) => json!({"list": fields_table(fields)}),
        }
    }
}

fn fields_table(fields: &[Field]) -> Value {
    fields
        .iter()
        .map(|f| {
            json!({
                "name": f.name, "type": f.ty.table(), "class": format!("{:?}", f.class), "by": f.by,
            })
        })
        .collect()
}

/// The whole table as JSON (`m4_measure schema`): the one list, for the tests and for a reader.
pub fn table() -> Value {
    let lower = |v: &dyn std::fmt::Debug| format!("{v:?}").to_lowercase();
    let records: Vec<Value> = RECORDS
        .iter()
        .map(|r| {
            let results: Vec<Value> = r.results.iter().map(|x| fields_table(x)).collect();
            json!({
                "half": lower(&r.half), "on": lower(&r.on), "k": r.k, "args": fields_table(r.args),
                "results": results,
            })
        })
        .collect();
    let lines: Vec<Value> = LINES
        .iter()
        .map(|l| {
            let fields: Vec<Value> = l
                .fields
                .iter()
                .map(|(name, ty)| json!({"name": name, "type": ty.table()}))
                .collect();
            let unreleased = UNRELEASED
                .iter()
                .find(|(kind, _)| l.half == Half::Driver && *kind == l.kind)
                .map(|(_, class)| format!("{class:?}"));
            json!({
                "half": lower(&l.half), "kind": l.kind, "at": l.at, "class": format!("{:?}", l.class),
                "unreleased": unreleased, "of": lower(&l.of), "fields": fields,
            })
        })
        .collect();
    let end: Map<String, Value> = END
        .iter()
        .map(|(half, fields)| (lower(half), fields_table(fields)))
        .collect();
    let diagnostics: Map<String, Value> = KEYS
        .iter()
        .map(|(_, name, holds)| (*name, holds))
        .chain(DIAGNOSTICS.iter().map(|(name, holds)| (*name, holds)))
        .map(|(name, holds)| (name.to_owned(), holds.table()))
        .collect();
    json!({
        "base": fields_table(&BASE), "thread": fields_table(&[THREAD]), "records": records, "end": end,
        "lines": lines, "diagnostics": diagnostics,
    })
}
