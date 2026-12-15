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
//! published holds it: there is none. The end record is published whole (replay.json's `capture`): each of its fields
//! is R, D or V.
//!
//! Every message names fields only, never a value.

use serde_json::{Map, Value, json};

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

/// Every record's base fields (`c` beside them when the thread has one).
pub const BASE: [Field; 3] = [
    f("g", U64, R, "the record's place: 0..n-1 in physical order"),
    f(
        "ns",
        U64,
        V,
        "not before the record before it, all stamped under one lock [proxy_env.rs:398 `let ns = parts::mono_ns();`]; \
         a line's is its journal line's mono_ns",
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
     [proxy_env.rs:523 `let pre = parts::mono_ns();`]",
);
/// A call's result: the replay runs the producer's code on it, and every later record and line must be that run's.
const RESULT: &str =
    "a result of the call: the code re-run on it makes every later record and line";
const FLAG: Field = f("r", Bool, V, RESULT);
const OK: Field = f("r", Is("ok"), V, RESULT);
const ERR: Field = f("r", Is("err"), V, RESULT);
const E: Field = f("e", Errno, V, RESULT);
const OS_E: Field = f("e", OsError, V, RESULT);
const WHY: Field = f("t", Str, V, RESULT);
const AGAIN: Field = f("r", Is("again"), V, RESULT);
const INTR: Field = f("r", Is("intr"), V, RESULT);
const COUNT: Field = f("r", U64, V, RESULT);
const SOME: Field = f("r", Is("n"), V, RESULT);
const ACCEPTED: Field = f(
    "n",
    U64,
    V,
    "at most the bytes offered: a result of the call",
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
            f("rc", U64, V, RESULT),
            f("rh", U64, V, RESULT),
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
                 records say [tui.rs:831 `let deadline = start.saturating_add(self.start.first_screen_ns);`]",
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
        &[&[OK, f("pid", U64, V, RESULT)], &[ERR, WHY]],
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
                "the consumer's check: not empty exactly when a descriptor is ready \
                 [tui_env.rs:644 `revents = fds[0].revents().bits();`]",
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
        "1 <= known <= KNOWN_MAX, known <= 1 + the forwarded header values of 16 bytes or more [proxy_env.rs:78 `pub const KNOWN_MAX: usize = 64;`]: the host value \
         [proxy_env.rs:1527 `proof.known.push(token.to_vec());`] and at most one new value a header value that can be \
         one [proxy.rs:730 `.filter(|v| !v.is_empty())`], [proxy_env.rs:1532 `if !token_ok(value) {`]",
    ),
    f(
        "header_values",
        U64,
        R,
        "the X-HoH-Token lines of the request heads the re-run relays forward, over the masked stream (the mask keeps \
         the name and the length): the write-out's own count \
         [proxy_env.rs:1556 `proof.masked.header_values += 1;`]",
    ),
    f(
        "elsewhere",
        U64,
        V,
        "0: any other writes no content [proxy_env.rs:1807 `(\"token_elsewhere\", masked.elsewhere + masked.residual > 0),`]",
    ),
    f(
        "invalid",
        U64,
        V,
        "0: any other writes no content [proxy_env.rs:1809 `(\"token_invalid\", masked.invalid > 0),`]",
    ),
    f(
        "unparsed_heads",
        U64,
        R,
        "the re-run relays' unparsed heads that hold the header's name, 0: any other writes no content \
         [proxy_env.rs:1812 `(\"token_in_unparsed_head\", masked.unparsed_heads > 0),`]",
    ),
    f(
        "set_overflow",
        Bool,
        V,
        "known > KNOWN_MAX [proxy_env.rs:1539 `proof.masked.set_overflow = inner.known_overflow || proof.known.len() > KNOWN_MAX;`], \
         false: an overflow writes no content [proxy_env.rs:1810 `(\"token_set_overflow\", masked.set_overflow),`]",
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
     [proxy.rs:246 `if cap > proxy_env::CAP {`], [tui.rs:1308 `if cap > tui_env::CAP {`]",
);
const END_OPTION: Field = f("cap_option", Bool, D, "the begin line's cap_option");
const END_OVERFLOW: Field = f(
    "overflow",
    OrNull(&U64),
    V,
    "null: an overflow writes no content [proxy_env.rs:1811 `(\"capture_overflow\", inner.overflow.is_some()),`]",
);
const END_WRITE_OUT: Field = f(
    "write_out_ns",
    U64,
    V,
    "a duration that began after the last record and ended before the exit line's stamp: at most the one's mono_ns \
     less the other's ns [proxy_env.rs:1757 `\"write_out_ns\": parts::mono_ns() - started,`]",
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
    line(Half::Proxy, "begin", "proxy.rs:261", D, Of::No, &[("pid", U64), ("start_time", U64), ("boot_id", Str), ("time_ns", Str), ("capture_cap", U64), ("cap_option", Bool)]),
    line(Half::Proxy, "accept", "proxy.rs:295", D, Of::No, &[]),
    line(Half::Proxy, "stop", "proxy.rs:311", D, Of::No, &[]),
    line(Half::Proxy, "swap_back", "proxy.rs:326", D, Of::No, &[("restored", Bool)]),
    line(Half::Proxy, "exit", "proxy.rs:344", D, Of::No, &[("status", U64)]),
    // A relay's.
    line(Half::Proxy, "connect", "proxy.rs:1122", R, Of::Yes, &[]),
    line(Half::Proxy, "connect_failed", "proxy.rs:1118", R, Of::Yes, &[("why", Str)]),
    line(Half::Proxy, "client_read", "proxy.rs:1210", R, Of::Yes, &[("offset", U64)]),
    line(Half::Proxy, "host_write", "proxy.rs:1267", R, Of::Yes, &[("offset", U64)]),
    line(Half::Proxy, "request", "proxy.rs:685", R, Of::Yes, &[("method", Str), ("path", Str), ("query", Json), ("query_repeated", Json)]),
    line(Half::Proxy, "request_head", "proxy.rs:758", R, Of::Yes, &[("length", U64), ("range", Json)]),
    line(Half::Proxy, "command", "proxy.rs:805", R, Of::Yes, &[("name", Str), ("command_id", Str)]),
    line(Half::Proxy, "response", "proxy.rs:940", R, Of::Yes, &[("status", U64), ("media", Str), ("framing", Str), ("declared_len", OrNull(&U64))]),
    line(Half::Proxy, "body", "proxy.rs:993", R, Of::Yes, &[("offset", U64)]),
    line(Half::Proxy, "event", "proxy.rs:1014", R, Of::Yes, &[("id", OrNull(&Str)), ("data_bytes", U64), ("json", Bool), ("text_bytes", U64)]),
    line(Half::Proxy, "body_end", "proxy.rs:1054", R, Of::Yes, &[("items", OrNull(&U64)), ("watermark", OrNull(&U64)), ("wire_bytes", U64), ("decoded_bytes", U64)]),
    line(Half::Proxy, "invalid", "proxy.rs:713", R, Of::Yes, &[("why", Str)]),
    line(Half::Proxy, "stray", "proxy.rs:1312", R, Of::Yes, &[("side", Str), ("bytes", U64)]),
    line(Half::Proxy, "client_eof", "proxy.rs:1206", R, Of::Yes, &[]),
    line(Half::Proxy, "client_close", "proxy.rs:1145", R, Of::Yes, &[]),
    line(Half::Proxy, "host_shut", "proxy.rs:1284", R, Of::Yes, &[]),
    line(Half::Proxy, "host_eof", "proxy.rs:1251", R, Of::Yes, &[]),
    line(Half::Proxy, "client_shut", "proxy.rs:1297", R, Of::Yes, &[]),
    line(Half::Proxy, "relay_end", "proxy.rs:1105", R, Of::Yes, &[("client_read", U64), ("host_written", U64), ("host_read", U64), ("client_written", U64), ("unfinished_response", U64), ("unfinished_request", U64)]),
    // The driver's main thread outside its section.
    line(Half::Driver, "begin", "tui.rs:1372", D, Of::No, &[("pid", U64), ("start_time", U64), ("boot_id", Str), ("time_ns", Str), ("capture_cap", U64), ("cap_option", Bool)]),
    line(Half::Driver, "plan", "tui.rs:1378", D, Of::Yes, &[("bound_ns", U64), ("settle_ns", U64)]),
    line(Half::Driver, "proxy", "tui.rs:1506", D, Of::Yes, &[("pid", U64), ("start_time", U64)]),
    line(Half::Driver, "tui_exit", "tui.rs:1532", D, Of::Maybe, &[("exit", OrNull(&U64)), ("signal", OrNull(&U64)), ("killed", Bool)]),
    line(Half::Driver, "proxy_exit", "tui.rs:1543", D, Of::Maybe, &[("exit", OrNull(&U64)), ("signal", OrNull(&U64)), ("killed", Bool)]),
    line(Half::Driver, "exit", "tui.rs:1413", D, Of::No, &[("status", U64)]),
    // The section's (stop and hangup a driver's that never got its release too, then class D).
    line(Half::Driver, "release", "tui.rs:776", R, Of::Yes, &[]),
    line(Half::Driver, "phase", "tui.rs:815", R, Of::Yes, &[("size", Str)]),
    line(Half::Driver, "attach", "tui.rs:884", R, Of::Yes, &[]),
    line(Half::Driver, "child", "tui.rs:888", R, Of::Yes, &[("pid", U64)]),
    line(Half::Driver, "tui", "tui.rs:897", R, Of::Yes, &[("unit", Str), ("pid", U64), ("start_time", U64)]),
    line(Half::Driver, "registered", "tui.rs:796", R, Of::Yes, &[("unit", Str), ("pid", U64), ("start_time", U64)]),
    line(Half::Driver, "input", "tui.rs:1122", R, Of::Yes, &[("key", Str), ("expected", Str), ("single_line", Bool)]),
    line(Half::Driver, "out", "tui.rs:916", R, Of::No, &[("read_ns", U64), ("offset", U64)]),
    line(Half::Driver, "frame", "tui.rs:922", R, Of::Yes, &[("end", Str), ("size", Str), ("cursor", Pair), ("editor", Str)]),
    line(Half::Driver, "outcome", "tui.rs:834", R, Of::Yes, &[("status", Str)]),
    line(Half::Driver, "timeout", "tui.rs:1141", R, Of::Yes, &[]),
    line(Half::Driver, "settle", "tui.rs:1052", R, Of::Yes, &[("outcome", Str), ("stable_mono_ns", OrNull(&U64))]),
    line(Half::Driver, "check", "tui.rs:1078", R, Of::Yes, &[("ok", Bool)]),
    line(Half::Driver, "stop", "tui.rs:763", R, Of::No, &[("why", Str)]),
    line(Half::Driver, "hangup", "tui.rs:1239", R, Of::Yes, &[("master_closed", Bool)]),
];

/// `v` is of type `ty`: else what is wrong, the field's name in front (`at`).
fn wrong(at: &str, v: &Value, ty: &Ty, out: &mut Vec<String>) {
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
                        None => out.push(format!("{at}: an item of another type")),
                    }
                }
                return;
            }
            None => false,
        },
    };
    if !ok {
        out.push(format!("{at}: another type"));
    }
}

/// Where `map`'s key set or types are not exactly `fields`' (names only); `within`: the object's own name.
fn apart<'a>(
    within: &str,
    map: &Map<String, Value>,
    fields: impl Iterator<Item = &'a Field> + Clone,
) -> Vec<String> {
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
            None => out.push(format!("{}: missing", name(field.name))),
            Some(v) => wrong(&name(field.name), v, &field.ty, &mut out),
        }
    }
    let unknown = map
        .keys()
        .filter(|k| !fields.clone().any(|f| f.name == k.as_str()))
        .count();
    if unknown > 0 {
        out.push(format!("{unknown} field(s) the schema does not name"));
    }
    out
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

/// C9.1: what is wrong with a call record of `half` against its kind's row: None, its key set and types are exactly one
/// of the row's results'.
pub fn record_problem(half: Half, rec: &Value) -> Option<String> {
    let Some(map) = rec.as_object() else {
        return Some("not an object".to_owned());
    };
    let k = map.get("k").and_then(Value::as_str);
    let row = on(half, map).and_then(|on| {
        RECORDS
            .iter()
            .find(|r| r.half == half && r.on == on && Some(r.k) == k)
    });
    let Some(row) = row else {
        return Some("no such record kind of its thread".to_owned());
    };
    let thread = (row.on != On::Main).then_some(&THREAD);
    let mut closest: Option<Vec<String>> = None;
    for result in row.results {
        let fields = BASE.iter().chain(thread).chain(row.args).chain(*result);
        let found = apart("", map, fields);
        if found.is_empty() {
            return None;
        }
        if closest.as_ref().is_none_or(|c| found.len() < c.len()) {
            closest = Some(found);
        }
    }
    Some(format!(
        "a {} record: {}",
        row.k,
        closest.unwrap_or_default().join(", ")
    ))
}

/// C9.1: what is wrong with the end record of `half` (empty: nothing); `sealed`: it holds the exit line (the written
/// one; the dry replay's does not yet).
pub fn end_problems(half: Half, end: &Value, sealed: bool) -> Vec<String> {
    let Some(map) = end.as_object() else {
        return vec!["not an object".to_owned()];
    };
    let fields = END
        .iter()
        .find(|(h, _)| *h == half)
        .map_or(&[][..], |e| e.1);
    apart(
        "",
        map,
        fields.iter().filter(|f| sealed || f.name != "exit"),
    )
}

/// C7.2, C9.1: what is wrong with a journal line of `half` against its kind's row.
pub fn line_problem(half: Half, journal_line: &Value) -> Option<String> {
    let Some(map) = journal_line.as_object() else {
        return Some("not an object".to_owned());
    };
    let kind = map.get("kind").and_then(Value::as_str);
    let Some(row) = LINES
        .iter()
        .find(|l| l.half == half && Some(l.kind) == kind)
    else {
        return Some("no such kind".to_owned());
    };
    let mut found = Vec::new();
    for base in ["seq", "mono_ns"] {
        if !map.get(base).is_some_and(Value::is_u64) {
            found.push(format!("{base}: missing or another type"));
        }
    }
    match (row.of, map.get("of")) {
        (Of::No, None) | (Of::Maybe, None) => {}
        (Of::Yes | Of::Maybe, Some(of)) if of.is_u64() => {}
        _ => found.push("of: missing, another type or not the kind's".to_owned()),
    }
    for (name, ty) in row.fields {
        match map.get(*name) {
            None => found.push(format!("{name}: missing")),
            Some(v) => wrong(name, v, ty, &mut found),
        }
    }
    let unknown = map
        .keys()
        .filter(|k| {
            !["seq", "mono_ns", "kind", "of"].contains(&k.as_str())
                && !row.fields.iter().any(|(n, _)| n == k)
        })
        .count();
    if unknown > 0 {
        found.push(format!("{unknown} field(s) its kind does not list"));
    }
    (!found.is_empty()).then(|| found.join(", "))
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
            json!({
                "half": lower(&l.half), "kind": l.kind, "at": l.at, "class": format!("{:?}", l.class),
                "of": lower(&l.of), "fields": fields,
            })
        })
        .collect();
    let end: Map<String, Value> = END
        .iter()
        .map(|(half, fields)| (lower(half), fields_table(fields)))
        .collect();
    json!({
        "base": fields_table(&BASE), "thread": fields_table(&[THREAD]), "records": records, "end": end,
        "lines": lines,
    })
}
