"""The proxy's and the driver's state machines as default-deny transition tables (M4-T10 S2-B; DC-T10S2B-OBS r5 M1,
phase A revision 2: the specification, reviewed before an interpreter runs it; design round 1's rulings applied).

Each producer (`m4_measure proxy`, D/proxy.jsonl; `m4_measure tui`, D/driver.jsonl) writes its log by small state
machines. This module declares them as DATA, written down from the producers' code at the spec commit `AT`, for the
producers as phase B leaves them (FIELD_CHANGES, PRODUCER_CHANGES):

- MACHINES: each machine's states, its initial state, whether it has one instance per log (`single`) or one per line
  that opens it, the states allowed at the producer's terminator (`ends`) and the guards that must hold there.
- ROUTES: how a line addresses its machine instance: the kinds walked through `of` from the line (`path`), the machine,
  and the instance (`last`: the line at the end of the path; `one`: the machine's only instance).
- ROWS: per (machine, state, kind) the rows: named guards (all must hold), the next state (None: the row refuses: the
  producer can write this line, the evidence is then incomplete), a named effect, the instances the row opens (keyed by
  the line's seq), and the producer code that writes that kind in that state (`writes`: the write point, `also`: the
  further write points a merged refusing row covers; `via`: the call sites that put it in that state). Allowed rows of
  one (machine, state, kind) differ by their first guard (the selector). DENIED_KINDS: grammar kinds with no row at all.
- GUARDS and EFFECTS: named stubs, each with a one-sentence contract precise enough to implement; calling one raises
  NotImplementedError (phase B binds them). Every guard but a selector is the target of a desk-check negative that it
  refuses at a stated seq; removing that case's targets (one guard, or the few facts one mutation breaks together)
  makes it ACCEPT. A selector only chooses between rows: both of its rows are taken by accepted traces.
- BOUNDS: the producers' physical limits the guards compare against (buffer sizes, caps, minimal encodings).
- FIELD_CHANGES / REMOVED_FIELDS: the logged facts phase B adds to (or drops from) the grammar, each with the guards
  that read it; PRODUCER_CHANGES: every write point (file:line at AT) that must write them, and the behaviour changes.
- WRITE_POINTS: every place in proxy.rs and tui.rs that writes a log line (screen.rs writes none; it computes the
  frame facts tui.rs:1089 logs), its kind and the (machine, state) pairs it can be in there; NO_ROW: those pairs without
  a row, each explained; PRODUCER_REFUSES: producer-possible sequences a guard refuses, each explained.

The interpreter (phase B) is generic: each line in seq order addresses its instance; no row for (state, kind), or a
failing guard on every row, is OBSERVATION_INVALID naming the seq, machine, state and kind; at the terminator (`exit`)
every instance must be in one of its machine's `ends` with its `end_guards` holding, else OBSERVATION_INVALID naming
the instance's opening seq. Cross-log guards read the proxy log's derived output: the proxy's machines run first.
"The connection's previous line" is the last earlier line whose `of` chain reaches the connection's accept; "a feed
line" is a request, request_head, command or invalid line (written by Requests::feed, proxy.rs:583-670).

No import of tui_path and no I/O: `markdown()` renders the tables as text (docs/m4-fixture-verification.md, S2-B).
"""
from __future__ import annotations

from dataclasses import dataclass

AT = 'dcc327ed'   # the spec commit the citations name (proxy.rs, tui.rs, screen.rs are unchanged at the r5 commits)
SOURCES = {'proxy.rs': 'crates/hoh-app/examples/m4_measure/proxy.rs',
           'tui.rs': 'crates/hoh-app/examples/m4_measure/tui.rs',
           'screen.rs': 'crates/hoh-app/examples/m4_measure/screen.rs',
           'parts.rs': 'crates/hoh-app/examples/m4_measure/parts.rs'}
ANY = '*'         # every state of the machine: refusing rows only

# The producers' physical limits (name -> (value, the code that fixes it)).
BOUNDS = {
    'READ_BUF': (65536, 'proxy.rs:984: one client read fills at most `buf` (1 << 16)'),
    'PENDING_MAX': (262144, 'proxy.rs:79, 998: the client is read only while fewer bytes than this wait for the host'),
    'KEEP_BODY': (8388608, 'proxy.rs:77, 821-825: a JSON body is parsed from its first KEEP_BODY decoded bytes'),
    'WRITE_MAX': (65536, 'PRODUCER_CHANGES: one write to the client hands over at most this many bytes (proxy.rs:1073)'),
    'CHUNK_MAX': (65536, 'tui.rs:547, 563-566: one master read fills at most `buf` (1 << 16)'),
    'SETTLE_CAP_NS': (5000000000, 'tui.rs:1213 (settle(5 * SECOND)), 1176-1181: a settle ends as a cap past 5 s'),
    'MIN_COLS': (80, 'screen.rs:44, 63-68: a size narrower than this is refused'),
    'MIN_ROWS': (12, 'screen.rs:45, 63-68: a size lower than this is refused'),
    'MS': (1000000, 'tui.rs:74, 742-743: bound and settle are whole milliseconds'),
    'SECOND': (1000000000, 'tui.rs:75, 844: the first screen\'s bound is whole seconds'),
    'PROMPT': (2, 'screen.rs:37: the editor row starts with "> "'),
    'CSI_MIN': (3, 'screen.rs:204-236: a frame end is the last byte of a CSI sequence of at least 3 bytes (ESC [ H)'),
}


@dataclass(frozen=True)
class Guard:
    """A named guard: its contract is one sentence; phase B implements it (a stub until then)."""
    name: str
    contract: str
    cross: bool = False    # reads the other log's derived output

    def __call__(self, *args, **kwargs):
        raise NotImplementedError(f'guard {self.name}: phase B')


@dataclass(frozen=True)
class Effect:
    """A named effect on the instance's variables or the derived output: one sentence; a stub until phase B."""
    name: str
    contract: str

    def __call__(self, *args, **kwargs):
        raise NotImplementedError(f'effect {self.name}: phase B')


@dataclass(frozen=True)
class Machine:
    name: str
    producer: str
    states: tuple
    initial: str
    single: bool           # one instance per log, in `initial` from the log's start
    ends: tuple            # the states allowed at the producer's terminator
    end_guards: tuple      # guards on every instance at the terminator
    doc: str


@dataclass(frozen=True)
class Route:
    producer: str
    kind: str
    path: tuple            # the kinds walked through `of`, from the line's `of` on
    machine: str
    instance: str          # 'last' (the path's last line) or 'one' (the machine's only instance)


@dataclass(frozen=True)
class Row:
    machine: str
    state: str
    kind: str
    guards: tuple
    next: str | None       # None: the row refuses (OBSERVATION_INVALID at the line)
    effect: str
    writes: str            # 'file:line' of the write point
    via: tuple = ()        # call sites that put the write point in this state
    opens: tuple = ()      # ((machine, initial state), ...) keyed by this line's seq
    note: str = ''
    also: tuple = ()       # further write points a merged refusing row covers


@dataclass(frozen=True)
class NewField:
    """A logged fact phase B adds to a kind (one sentence: what the producer writes)."""
    producer: str
    kind: str
    name: str
    type: str              # int, bool, str, enum
    contract: str
    nullable: bool = False
    values: tuple = ()     # an enum's values


@dataclass(frozen=True)
class ProducerChange:
    """One write point (or code site) phase B changes: the fields its line gains, or a behaviour change."""
    at: str                # 'file:line' at AT
    kind: str              # the kind written there ('' for a behaviour change)
    fields: tuple          # NewField names the line gains
    change: str


# -- guards ----------------------------------------------------------------------------------------------------------
def _g(name, contract, cross=False):
    return Guard(name, contract, cross)


GUARD_LIST = (
    # proxy: the process
    _g('restored', 'The swap_back line says the socket names were exchanged back (`restored` true).'),
    _g('all_relays_ended', 'Every connection of the log is in `ended`: the relays are joined before the names are '
                           'exchanged back (proxy.rs:313-327).'),
    _g('exit_status_zero', 'The exit line\'s status is 0: the producer found its evidence complete.'),
    # proxy: a connection: offsets (R: client bytes read, W: written to the host; R_prev: R before the last read)
    _g('read_advances', 'The client_read offset is above the connection\'s R.'),
    _g('read_within_buffer', 'The client_read offset minus R is at most READ_BUF (proxy.rs:984, 1040).'),
    _g('read_with_room', 'R minus W is below PENDING_MAX before this read or end of file: the client is read only '
                         'while fewer bytes wait for the host (proxy.rs:998-1000, 1039).'),
    _g('client_not_gone', 'The client is not gone: no client_close with `via` read_error or write_error, and no '
                          'client_close with `via` hangup together with a client_eof (proxy.rs:1039, 1069-1071, '
                          '1124: a gone client is neither read, written nor shut).'),
    _g('upload_open', 'The connection\'s upload region is `open`: no read after the client\'s end of file '
                      '(proxy.rs:1039).'),
    _g('write_within_read', 'The host_write offset is above the connection\'s W and at most R.'),
    _g('in_feed', 'The connection\'s previous line is a client_read or a feed line: a read\'s bytes are parsed right '
                  'after its client_read line, before anything else of the connection (proxy.rs:1048-1054).'),
    _g('previous_request_complete', 'The connection\'s last request, if any, is `uploading`: a request\'s head and a '
                                    'command\'s body are parsed before the next request line (proxy.rs:583-600).'),
    _g('request_line_completed_by_read', 'R_prev < at + line_bytes <= R, with `at` the end of the previous request\'s '
                                         'interval (0 for the first): the line\'s CRLF arrived in this read '
                                         '(proxy.rs:598-611).'),
    _g('request_line_minimal', 'line_bytes >= len(method) + 1 + u(path) + q + 1 + 8 + 2, with u() the UTF-8 length '
                               'counting U+FFFD as 1 and q = 0 without a query, else 1 + sum(u(k) + (1 + u(v) if v '
                               'else 0)) + (keys - 1) over the decoded query (the request line\'s shortest encoding, '
                               'proxy.rs:602-605, 498-512).'),
    _g('query_as_host_reads', 'No query key repeats (Q5), `limit` and `after` when present are the host\'s integers '
                              '(R-308) and a descriptor page\'s limit (default 100) is within 1..=500.'),
    _g('relay_live', 'The request\'s or region\'s connection is `relaying`: connected and its relay not ended.'),
    _g('all_accepted_written', 'W equals R when the client\'s end of file is passed on (proxy.rs:1118).'),
    _g('close_via_consistent', 'A client_close with `via` hangup or write_error has the download not `shut` (no HUP '
                               'is taken for a close after the proxy\'s own shut, proxy.rs:1066; nothing is written '
                               'after the host\'s end of file was passed on, 1072-1079); with `via` read_error the '
                               'upload is `open` and R - W < PENDING_MAX (a read was attempted, proxy.rs:1039, 1057); '
                               'so no client_close follows both shuts (the loop ends at 991).'),
    _g('no_shut_due', 'The connection\'s previous line is not a host_write that brought W to R after the client\'s end '
                      'of file: the shut passing it on follows in the same pass (proxy.rs:1098-1123).'),
    _g('close_end_adjacent', 'If the connection has a response whose framing is close, its body_end is the '
                             'connection\'s previous line: the close-framed end is written right before the shut that '
                             'passes the host\'s end of file on (proxy.rs:1124-1135).'),
    _g('upload_delivered_whole', 'At the relay\'s end R equals W and the end of the last request\'s interval, and no '
                                 'request is in `line` or `awaiting_body`: every accepted byte is in a complete request '
                                 'written to the host (proxy.rs:955-959, 703-707; R-406).'),
    _g('relay_end_cause_consistent', 'The relay_end `cause` agrees with the connection: nonblocking: its previous '
                                     'line is the connect; stop: the proxy\'s stop line precedes it; both_shut: the '
                                     'upload and the download are `shut`; client_gone: the client is gone (see '
                                     'client_not_gone) and W equals R; host_read_error: the download is `open`; '
                                     'host_write_error and host_error: W is below R; poll_error: no condition '
                                     '(proxy.rs:953-961, 991-996, 1029, 1093, 1112, 1115).'),
    _g('shut_obligation_met', 'Unless `cause` is host_read_error, the upload is not in `eof` with W equal to R: the '
                              'pass that empties the upload after the client\'s end of file shuts the host\'s side '
                              'before the loop can end (proxy.rs:1117-1123; only the host read error at 1093 breaks '
                              'between).'),
    _g('cut_tail_closes', 'relay_end `tail` equals the body offset minus the last event\'s `end` (0 without an event) '
                          'of the connection\'s `sse` response still `open`, and is null when none is: an event '
                          'deleted at the end of a cut stream shows in the tail (parts.rs:222-254).'),
    _g('pending_matches', 'relay_end `pending` equals the connection\'s requests with a parsed head whose response has '
                          'no body_end (the exchanges still queued, proxy.rs:665-669, 1160-1166, 1126-1131).'),
    # proxy: a request
    _g('routes_to_command', 'Selector: the request is `POST /v1/commands`.'),
    _g('routes_elsewhere', 'Selector: the request is not `POST /v1/commands`.'),
    _g('head_completed_by_read', 'R_prev < at + head_bytes <= R: the head\'s last byte arrived in this read '
                                 '(proxy.rs:613-645).'),
    _g('head_minimal', 'head_bytes >= line_bytes + 2 and length >= head_bytes, and a declared body '
                       '(length > head_bytes) has head_bytes >= line_bytes + 19 + digits(length - head_bytes) (its '
                       'Content-Length header, proxy.rs:636-639).'),
    _g('body_page_has_range', 'A body page (GET /v1/artifacts/<id>) has its `Range` as [first, last].'),
    _g('command_completed_by_read', 'R_prev < at + length <= R: the body\'s last byte arrived in this read and the '
                                    'command line is written in its parse (proxy.rs:583-595).'),
    _g('command_minimal', 'length - head_bytes >= 27 + u(name) + u(command_id): the shortest JSON object carrying '
                          'both strings (proxy.rs:676-691).'),
    _g('command_id_one_name', 'A command_id already logged by this proxy carries the same name (R-304).'),
    _g('response_has_body', 'Selector: framing is chunked or close, or length with `length` above 0.'),
    _g('response_is_bodiless', 'Selector: framing is empty, or length with `length` 0: the response ends at its head '
                               '(proxy.rs:780-782).'),
    _g('final_status', 'The status is not 100..=199 other than 101: an interim head is skipped, never logged '
                       '(proxy.rs:742-746).'),
    _g('framing_consistent', 'framing is empty exactly when the status is 204 or 304 or the request is HEAD, and '
                             '`length` is non-null exactly when framing is length (proxy.rs:748-759).'),
    _g('head_of_line', 'The request has no response yet and every earlier request of its connection has a response in '
                       '`ended`: a response head goes to the front of the pending queue only (proxy.rs:1142-1170; '
                       'R-601).'),
    _g('client_open', 'The connection\'s client region is `open`: no response or body is forwarded after the client\'s '
                      'full close (a write then fails, proxy.rs:1064-1082; R-600).'),
    _g('download_open', 'The connection\'s download region is not `shut`: nothing reaches the client after the host\'s '
                        'end of file was passed on (proxy.rs:1124-1136).'),
    # proxy: a response
    _g('body_advances', 'The body offset is above the response\'s body bytes so far.'),
    _g('body_increment_within_write', 'The body offset minus the response\'s body bytes so far is at most WRITE_MAX: '
                                      'one forward decodes at most the bytes one client write handed over.'),
    _g('body_within_length', 'A length-framed response\'s body offset is at most its `length` (proxy.rs:790-795).'),
    _g('event_stream', 'The response is `sse`, status 200, on a GET /v1/events request.'),
    _g('event_follows_body', 'The connection\'s previous line is a body or event line of this response: events follow '
                             'the body line of the bytes that completed them (proxy.rs:815-837).'),
    _g('event_completed_by_increment', 'The event\'s `end` is above the response\'s body offset before its last body '
                                       'line and at most its body offset: the bytes of that line completed it.'),
    _g('event_contiguous', 'The event\'s `start` equals the previous event\'s `end` (0 for the first) plus its '
                           '`skipped`: comments and blank lines are the only bytes between events (parts.rs:222-254).'),
    _g('event_minimal', 'end - start >= (4 + u(id) if id is not null else 0) + (6 + data_bytes if data_bytes > 0 else '
                        '0) + 1: the `id:` line, one `data:` line and the blank line at their shortest '
                        '(parts.rs:226-251).'),
    _g('event_id_advances', 'The id is a canonical decimal (digits, no leading zero; the host writes seq.to_string(), '
                            'crates/hoh-app/src/host/http.rs:2123) of at most I63 above the stream\'s previous event '
                            'and its request\'s `after`.'),
    _g('event_json', 'The event\'s data is JSON (`json` true, at least one data byte) and, when text_bytes > 0, '
                     'text_bytes + 23 <= data_bytes (the shortest object holding payload.text: '
                     '{"payload":{"text":""}}; the host\'s events are JSON, crates/hoh-app/src/host/http.rs:1912-1922).'),
    _g('end_as_framed', 'The body_end matches the framing: length: the body offset equals `length`, the client is '
                        '`open` and the download not `shut` (proxy.rs:1160-1165); chunked: the client is `open` and '
                        'the download not `shut` (the zero chunk and the trailer end, proxy.rs:438-446); close: the '
                        'download is in `eof` and the client is not gone (the close-framed end at the host\'s end of '
                        'file, proxy.rs:1124-1131).'),
    _g('json_facts_from_body', 'Items and watermark are null unless the response is `json` and min(offset, KEEP_BODY) '
                               '>= 2 + (10 + max(0, 2 * items - 1) if items is not null) + (12 + digits(watermark) if '
                               'watermark is not null) + (1 if both): the shortest object carrying them '
                               '(proxy.rs:853-869).'),
    _g('sse_tail_closes', 'For an `sse` response `tail` equals the body offset minus the last event\'s `end` (0 '
                          'without an event): comments, blank lines and an unfinished event; for another media `tail` '
                          'is null.'),
    _g('no_json_facts', 'Items, watermark and tail are null: a bodiless response forwarded no byte.'),
    _g('follows_its_head', 'The connection\'s previous line is this response\'s head: an empty body ends at its head '
                           '(proxy.rs:780-782, 1157-1168).'),
    _g('open_only_if_unfinished', 'A response still `open` at the terminator is not length-framed with its body offset '
                                  'at `length` (a complete body always gets its body_end, proxy.rs:1160-1166).'),
    _g('upload_delivered', 'A host_write after the request\'s head reached the end of its interval (its upload '
                           'completion is set).'),
    # driver: the run
    _g('same_clock_as_proxy', 'The driver\'s boot_id and time_ns equal the proxy log\'s begin.', cross=True),
    _g('plan_in_whole_units', 'bound_ns and settle_ns are positive multiples of MS and first_screen_ns a positive '
                              'multiple of SECOND (tui.rs:742-743, 844).'),
    _g('proxy_named', 'The proxy line\'s (pid, start_time) equals the proxy log\'s begin identity.', cross=True),
    _g('proxy_begun_before', 'The driver\'s plan line <= the proxy log\'s begin <= this line: the proxy is started '
                             'after Driver::new (tui.rs:739-746, 829) and writes begin before its ready file '
                             '(proxy.rs:270-282), which the driver reads before this line (tui.rs:950-965).',
       cross=True),
    _g('size_at_least_minimum', 'The phase\'s size is at least MIN_COLS x MIN_ROWS (screen.rs:63-68).'),
    _g('no_connection_before_attach', 'No proxy accept is stamped before this line.', cross=True),
    _g('no_chain_check_due', 'The previous line is not a chain check (a check not right after a settle): a chain '
                             'check is followed by its input or phase line only (tui.rs:1321-1341, 1358-1367).'),
    _g('read_not_after_parse', 'The out line\'s read_ns is at most its mono_ns.'),
    _g('offset_advances', 'The out line\'s offset is above the previous out line\'s (0 for the first).'),
    _g('chunk_within_buffer', 'The out line\'s offset minus the previous out line\'s is at most CHUNK_MAX.'),
    _g('reads_in_order', 'The out line\'s read_ns is at least the previous out line\'s: one reader stamps its reads '
                         'in order and the channel keeps them (tui.rs:545-569).'),
    _g('read_after_attach', 'The out line\'s read_ns is at least the attach line\'s stamp: nothing writes to the '
                            'terminal before the TUI is spawned after it (tui.rs:1028-1033).'),
    _g('wait_not_expired', 'When the first screen or an input is awaited (no outcome or timeout yet), the line before '
                           'this out is stamped before that wait\'s deadline (attach + first_screen_ns; input + '
                           'bound_ns): a chunk is received only by a call made before the deadline '
                           '(tui.rs:1102-1110).'),
    _g('no_hit_pending', 'No awaited first screen or input has a first hit: the wait returns right after the chunk '
                         'that held it (tui.rs:1145-1171).'),
    _g('follows_chain_check', 'The previous line is a chain check: a check of the current expectation (the last '
                              'input, else the attach) whose own previous line is not a settle (a check right after a '
                              'settle closes an input or a phase; key and resize check the chain again right before '
                              'they act, tui.rs:1321-1341, 1358-1367).'),
    _g('previous_phase_closed', 'The current phase is `settled` and the line right after its settle is a check of the '
                                'current expectation (end_phase, tui.rs:921-926).'),
    _g('size_differs_from_previous', 'The phase\'s size differs from the previous phase\'s size: only a resize to '
                                     'the current size is refused (tui.rs:343-345).'),
    _g('draft_is_empty', 'The replayed draft is the empty draft (one empty line): a size other than the last ends '
                         'with an empty draft (tui.rs:380-382).'),
    _g('follows_phase_close', 'The previous line is a check of the current expectation and the line before it is the '
                              'current phase\'s quiet settle: the plan ended (tui.rs:902-917, 764).'),
    _g('master_closed', 'The hangup\'s `master_closed` is true: the driver held the master\'s last reference '
                        '(tui.rs:1394-1406).'),
    _g('follows_hangup', 'The previous line is the hangup (tui.rs:1406-1410).'),
    _g('exit_xor_signal', 'Exactly one of `exit` and `signal` is non-null (Rust ExitStatus: code xor signal, '
                          'tui.rs:1427-1441; R-604).'),
    _g('signal_valid', 'A non-null `signal` is within 1..=64.'),
    _g('not_killed', 'The TUI was not killed: it ended within its bound after the hangup (tui.rs:1427-1441).'),
    _g('follows_tui_exit', 'The previous line is the tui_exit (tui.rs:1409-1420).'),
    _g('proxy_exit_clean', 'The proxy exited 0, no signal, not killed.'),
    _g('proxy_log_within_run', 'The proxy log\'s exit line is stamped at or before this line.', cross=True),
    _g('proxy_stopped_after_tui_exit', 'The proxy log\'s stop line is stamped at or after the run\'s tui_exit line: '
                                       'the driver signals the proxy after reaping the TUI (tui.rs:1409-1418; R-604).',
       cross=True),
    _g('pids_distinct', 'The driver\'s, the TUI child\'s (its child line) and the proxy\'s pids are pairwise distinct: '
                        'the three processes live at once (tui.rs:943-948, 1033, 1407-1419).'),
    # driver: the attach
    _g('follows_attach', 'The previous line is the attach line (tui.rs:1030-1038).'),
    _g('outcome_follows_its_chunk', 'The previous line is a frame of the same owner and the hit frame (`of`) comes '
                                    'after the last out line: the outcome follows its chunk\'s frames '
                                    '(tui.rs:1145-1150, 1284-1293, 876-880).'),
    _g('hit_predicate_holds', 'The waiting point\'s predicate holds at the hit frame: the frame ended `show_cup`, and '
                              'Editor(line): editor == ("> " + line) without trailing blanks and cursor == (rows - 2, '
                              'min(2 + len(line), cols - 1)); TopRow(row, text, line): `target` == text and the editor '
                              'condition for line; Frame(size, line, after_clear): (after_clear is null or clears > '
                              'after_clear), size and rows are the size\'s, top_ok and status_ok, and the editor '
                              'condition for line; the attach waits for Frame(first size, "", null), a resize for '
                              'Frame(its size, the draft line, its after_clear), a page key for TopRow, another key '
                              'for Editor (screen.rs:337-385, tui.rs:262-272, 868-876, 1360-1366; R-602).'),
    _g('is_first_hit', 'No frame of the same wait before the hit frame satisfies the waiting point\'s predicate: the '
                       'wait returns at the first frame end where it holds (tui.rs:1145-1149).'),
    _g('visible_within_first_screen_bound', 'The hit frame is stamped at most first_screen_ns after the attach line '
                                            '(tui.rs:876-886: a late first screen stops the driver).'),
    _g('settle_quiet', 'The settle\'s outcome is `quiet` (cap and eof stop the driver, tui.rs:1209-1222).'),
    _g('settle_start_in_place', 'start_ns is at or after the last line before the settle that is neither an out nor '
                                'a frame, and at most the settle\'s stamp; for the attach\'s or an input\'s settle every '
                                'out after that line is stamped at or after start_ns (only a phase\'s settle follows a '
                                'drain, tui.rs:921-924, 1175, 1301-1310).'),
    _g('quiet_after_last_feed', 'The settle is stamped at least settle_ns after max(start_ns, the last out stamped at '
                                'or after start_ns): no chunk for the full window (tui.rs:1176-1193; R-603).'),
    _g('quiet_within_cap', 'max(start_ns, the last out stamped at or after start_ns) + settle_ns <= start_ns + '
                           'SETTLE_CAP_NS: the last window opened within the cap (tui.rs:1176-1181).'),
    _g('follows_attach_settle', 'The previous line is the attach\'s settle (tui.rs:843-845, 1046-1068).'),
    _g('published_is_child', 'The tui line\'s pid is the child line\'s pid (R-503).'),
    _g('unit_is_scope', 'The tui line\'s unit ends with `.scope` (tui.rs:1056).'),
    _g('follows_tui', 'The previous line is the tui line (tui.rs:845-852).'),
    _g('registered_is_published', 'The registered line\'s (unit, pid, start_time) equals the tui line\'s (R-509).'),
    _g('check_ok', 'The check\'s `ok` is true (a failed check stops the driver: O2, tui.rs:1236-1242).'),
    _g('check_agrees_with_last_frame', 'The check\'s `ok` equals the current expectation\'s predicate (see '
                                       'hit_predicate_holds) at the run\'s last frame line, false without a frame: '
                                       'the driver evaluates it at the screen\'s last frame end (tui.rs:1226-1231, '
                                       'screen.rs:337-341).'),
    _g('is_current_expectation', 'The checked line is the current expectation: the run\'s last input, else the '
                                 'attach.'),
    # driver: a phase
    _g('key_not_resize', 'Selector: the input\'s key is not `resize`.'),
    _g('key_is_resize', 'Selector: the input\'s key is `resize`.'),
    _g('is_current_phase', 'The phase is the run\'s last phase line.'),
    _g('input_replays_draft', 'expected and single_line are the replayed draft\'s after the key: char: "> " + line + '
                              'one printable ASCII character; backspace: the line without its last character, else '
                              'the previous line when the line is empty and the draft has more lines; ctrl_j: a new '
                              'empty line; enter: the empty draft; page_up/page_down: `row <n>: <text>` with the draft '
                              'unchanged; single_line is whether the draft then has one line (tui.rs:262-272, '
                              '452-479, 1323-1341).'),
    _g('key_changes_line', 'A key other than a page key expects an editor line (`expected` without "> ") other than '
                           'the replayed draft\'s line, and a page key\'s (row, text) differs from the phase\'s '
                           'previous page key\'s (validate_plan, tui.rs:356-369).'),
    _g('line_fits_editor', 'The expected editor line is at most cols - 3 characters (tui.rs:346, 357-360).'),
    _g('ctrl_j_then_backspace', 'When the phase\'s previous input is a ctrl_j this key is backspace '
                                '(tui.rs:370-375).'),
    _g('predicate_not_on_screen', 'The key\'s predicate (Editor(expected line), or TopRow(row, text, the replayed '
                                  'draft line) evaluated with the input\'s `pre_text` as that frame\'s row) does not '
                                  'hold at the run\'s last frame line: the driver stops instead of sending '
                                  '(tui.rs:1323-1331).'),
    _g('follows_its_phase_line', 'The previous line is this phase\'s line: resize writes the phase then the input '
                                 '(tui.rs:1367-1372).'),
    _g('expects_phase_frame', 'The resize\'s expected is `frame <the phase\'s size>` and its single_line is true (the '
                              'draft is empty at a resize; screen.rs:387-392).'),
    _g('resize_baseline', 'The resize\'s after_clear is at least the clears of the run\'s last frame line: the count '
                          'of every CSI 2J parsed before the TIOCSWINSZ (tui.rs:1360-1366).'),
    _g('frame_follows_chunk', 'The previous line is an out or a frame line: a chunk\'s frames follow its out line '
                              '(tui.rs:1075-1098).'),
    _g('frame_size_is_phase_size', 'The frame\'s size is its owner\'s phase\'s size: the screen takes the new size '
                                   'before any frame of the resize (tui.rs:1372-1374).'),
    _g('cursor_within_size', 'The cursor row is at most rows - 1 and its column at most cols - 1 at a show_cup end, '
                             'cols at a hide end (a CUP clamps, vt100-0.18.1 grid.rs:177-185, 911-921; '
                             'screen.rs:82-87).'),
    _g('frames_within_chunk', 'The frames after the last out line, this one included, are at most 1 + (b - 1) // '
                              'CSI_MIN with b the chunk\'s bytes (its offset minus the previous out\'s): each frame end '
                              'after the first needs a whole CSI sequence in the chunk (screen.rs:204-236).'),
    _g('target_within_rows', 'The frame\'s `target` is non-null exactly when a page predicate is in force (the '
                             'awaited input\'s, else the current expectation\'s) and its row is below the frame\'s '
                             'rows (screen.rs:362: `rows.get(row)`).'),
    _g('clears_non_decreasing', 'The frame\'s clears is at least the run\'s previous frame\'s (screen.rs:233, '
                                '268-270).'),
    _g('no_input_awaiting', 'No input of the run is `awaiting`: frames are the awaiting input\'s, else the phase\'s '
                            '(tui.rs:1086-1088).'),
    _g('inputs_resolved', 'Every input of the phase is `seen` or `checked`: no outcome pending and every late or '
                          'timed-out input settled and checked (R-603).'),
    _g('attach_registered', 'The attach is `registered` or `checked`.'),
    _g('no_ctrl_j_open', 'The phase\'s last input is not a ctrl_j: its rejoining backspace belongs to the same phase '
                         '(tui.rs:370-375).'),
    _g('phase_close_checked', 'The line right after the phase\'s settle is a check of the expectation current then.'),
    # driver: an input
    _g('read_before_start', 'Selector: the hit chunk\'s read_ns is before the input line (premature, '
                            'tui.rs:1150-1155).'),
    _g('read_at_or_after_start', 'Selector: the hit chunk\'s read_ns is at or after the input line (the complement of '
                                 'read_before_start).'),
    _g('visible_within_bound', 'Selector: the hit frame is stamped at most plan.bound_ns after the input line.'),
    _g('visible_after_bound', 'Selector: the hit frame is stamped more than plan.bound_ns after the input line.'),
    _g('timeout_after_bound', 'The timeout is stamped at least plan.bound_ns after the input line (wait returns at '
                              'its deadline, tui.rs:1101-1110, 1145-1171).'),
    _g('no_hit_seen', 'No frame of the input\'s wait satisfies its predicate: a hit is reported, never a timeout '
                      '(tui.rs:1145-1171).'),
    _g('follows_own_settle', 'The previous line is this input\'s settle (after, tui.rs:1308-1310).'),
)
GUARDS = {g.name: g for g in GUARD_LIST}

# -- effects ---------------------------------------------------------------------------------------------------------
EFFECT_LIST = (
    Effect('refuse', 'OBSERVATION_INVALID naming the line\'s seq, machine, state, kind and the row\'s note.'),
    # proxy
    Effect('begin_proxy', 'Record the proxy\'s identity (pid, start_time) and clock (boot_id, time_ns).'),
    Effect('open_connection', 'Open the connection (R = W = R_prev = 0, no request) and its upload, download and '
                              'client regions, keyed by the accept seq.'),
    Effect('connect', 'Record the connection as connected.'),
    Effect('advance_read', 'R_prev := R; R := offset.'),
    Effect('advance_write', 'W := offset; every request of the connection whose interval end <= W and that has no '
                            'upload completion yet gets this line\'s mono_ns as its upload completion.'),
    Effect('open_request', 'Open a request (its line, start = mono_ns, at = the end of the previous request\'s '
                           'interval, line_bytes, method, path, query) keyed by the request seq, last in the '
                           'connection\'s order; when the client is `closed` or the download `shut` its P4 end is set '
                           'to its start (it can get no response).'),
    Effect('set_interval', 'Record head_bytes, length and range: the request owns [at, at + length) and joins the '
                           'pending queue.'),
    Effect('record_command', 'Record the command\'s (name, command_id).'),
    Effect('open_response', 'Open the response (head = mono_ns, status, media, framing, length, body bytes 0, no '
                            'event) keyed by the response seq; the request\'s response is it.'),
    Effect('advance_body', 'The response\'s offset before the line := its body bytes; its body bytes := offset.'),
    Effect('record_event', 'Record the event (its request, id, start, end, text_bytes) as the stream\'s last.'),
    Effect('end_response', 'Record the body\'s end (mono_ns), items, watermark and tail; the request\'s P4 end is this '
                           'line unless it already has one (a P4 end once set never moves); the response leaves the '
                           'queue.'),
    Effect('record_client_eof', 'Record the client\'s end of file.'),
    Effect('record_host_shut', 'Record the end of file passed on to the host.'),
    Effect('record_host_eof', 'Record the host\'s end of file.'),
    Effect('record_client_shut', 'Record the host\'s end of file passed on to the client: a P4 end (host_close) for '
                                 'every request of the connection without one.'),
    Effect('record_client_close', 'Record the client\'s full close and its `via`: a P4 end (client_close) for every '
                                  'request of the connection without one.'),
    Effect('end_relay', 'Record the relay\'s end and cause: a P4 end (relay_end, or proxy_stop after the stop) for '
                        'every request of the connection without one.'),
    Effect('stop_proxy', 'Record the stop\'s seq and instant.'),
    Effect('swap_back', 'Record the names exchanged back.'),
    Effect('exit_proxy', 'Close the proxy log; the model\'s requests and events are read from the instances.'),
    # driver
    Effect('begin_run', 'Record the driver\'s identity and clock.'),
    Effect('record_plan', 'Record bound_ns, settle_ns and first_screen_ns.'),
    Effect('record_proxy', 'Record the proxy\'s identity as the driver started it.'),
    Effect('release', 'Record the release.'),
    Effect('open_first_phase', 'Open the first phase (its size) as the current phase; the draft is empty.'),
    Effect('open_later_phase', 'Open a later phase (its size) as the current phase; samples are keyed by the phase\'s '
                               'seq, so a size measured again is another phase.'),
    Effect('open_attach', 'Open the attach (start = mono_ns, deadline = start + first_screen_ns, no first hit) as the '
                          'current expectation and the awaited point; the run reads chunks from here.'),
    Effect('record_child', 'Record the spawned child\'s pid.'),
    Effect('record_chunk', 'Record the chunk (read_ns, offset, its bytes) as the last out line.'),
    Effect('record_frame', 'Record the frame (its facts, its index over the round, its chunk) as the run\'s last '
                           'frame; when the first screen or an input is awaited without a first hit and its predicate '
                           'holds at this frame, this frame is its first hit.'),
    Effect('record_first_screen', 'Record the first screen (the hit frame, its chunk\'s read); the attach is no longer '
                                  'awaited.'),
    Effect('record_attach_settle', 'Record the attach\'s stable time: the last out or frame line before the settle.'),
    Effect('publish', 'Record the published TUI (unit, pid, start_time).'),
    Effect('register', 'Record the registered TUI: the run\'s renderer.'),
    Effect('open_input', 'Open the input (start = mono_ns, deadline = start + bound_ns, key, expected, single_line, '
                         'its predicate with the replayed draft line and after_clear, no first hit) as sent, the '
                         'awaited point and the current expectation; the draft becomes the replayed draft; a page '
                         'key becomes the phase\'s last page key.'),
    Effect('record_hit', 'Record the hit (frame, visible time, chunk read): the input is a pending sample of its '
                         'phase.'),
    Effect('record_late', 'Record the late hit: the input is sent, not a sample.'),
    Effect('record_timeout', 'Record the timeout: the input is sent, not a sample.'),
    Effect('record_settle', 'Record the settle (start_ns, its quiet instant).'),
    Effect('confirm_if_single_line', 'When the checked line is the attach or a single_line input, every pending '
                                     'sample is confirmed (O2; a multi-line draft\'s check confirms nothing).'),
    Effect('hang_up', 'Record the hangup: no chunk is read after it.'),
    Effect('record_tui_exit', 'Record the TUI\'s exit instant.'),
    Effect('record_proxy_exit', 'Record the proxy\'s reaping.'),
    Effect('exit_run', 'Close the driver log; sent ids and confirmed samples are read from the instances.'),
)
EFFECTS = {e.name: e for e in EFFECT_LIST}

# -- machines --------------------------------------------------------------------------------------------------------
MACHINE_LIST = (
    Machine('proxy', 'proxy', ('init', 'listening', 'stopping', 'restored', 'exited'), 'init', True, ('exited',), (),
            'The proxy process: begin, accepts until the stop, the names exchanged back, exit (proxy.rs:229-345).'),
    Machine('connection', 'proxy', ('accepted', 'relaying', 'ended'), 'accepted', False, ('ended',), (),
            'One client connection (its accept seq): connect, byte offsets R (accepted), R_prev (before the last '
            'read) and W (written to the host), requests cut in order in each read\'s parse, the relay\'s end and its '
            'cause (proxy.rs:938-1140).'),
    Machine('upload', 'proxy', ('open', 'eof', 'shut'), 'open', False, ('open', 'eof', 'shut'), (),
            'The client-to-host direction of a connection: the client\'s end of file, then passed on to the host.'),
    Machine('download', 'proxy', ('open', 'eof', 'shut'), 'open', False, ('open', 'eof', 'shut'), (),
            'The host-to-client direction: the host\'s end of file, then passed on to the client (bytes read before '
            'the end of file are still forwarded in `eof`).'),
    Machine('client', 'proxy', ('open', 'closed'), 'open', False, ('open', 'closed'), (),
            'The client\'s full close (hang-up, a failed read or write: its `via`), logged once (proxy.rs:965-971); '
            'after a hang-up the bytes already in the socket are still read and parsed until its end of file.'),
    Machine('request', 'proxy', ('line', 'awaiting_body', 'uploading'), 'line', False, ('uploading',),
            ('upload_delivered',),
            'One request (its request seq): its line, its head (the interval [at, at + length) of the connection\'s '
            'bytes), a command\'s body read to its end, its upload delivered to the host; its P4 end set once.'),
    Machine('response', 'proxy', ('open', 'bodiless', 'ended'), 'open', False, ('open', 'ended'),
            ('open_only_if_unfinished',),
            'One final response head forwarded whole (its response seq) and its framing: its body and SSE events while '
            'open, its body end; open at the terminator only when the relay ended first.'),
    Machine('run', 'driver', ('init', 'begun', 'planned', 'proxy_ready', 'released', 'first_phase', 'attached',
                              'hung_up', 'tui_reaped', 'proxy_reaped', 'exited'), 'init', True, ('exited',), (),
            'The driver process: begin, plan, the proxy ready, the release, the first phase and the attach, chunks '
            'while attached, then hangup, TUI reaped, proxy stopped and reaped, exit (tui.rs:727-766, 1388-1421); the '
            'replayed draft, the last frame and the awaited point are its variables.'),
    Machine('attach', 'driver', ('spawning', 'spawned', 'first_screen', 'stable', 'published', 'registered',
                                 'checked'), 'spawning', False, ('checked',), (),
            'The attach (its attach seq): the child, the first screen (the first frame where its predicate holds), its '
            'quiet settle, the TUI published and registered, then checked as the first expectation '
            '(tui.rs:868-895, 1046-1069).'),
    Machine('phase', 'driver', ('open', 'awaiting_resize', 'settled'), 'open', False, ('settled',),
            ('phase_close_checked',),
            'A size\'s phase (its phase seq): the first opens open, a later one awaits its resize first; its frames '
            'when no input awaits, its inputs, its quiet settle followed by the chain check (tui.rs:902-926).'),
    Machine('input', 'driver', ('awaiting', 'seen', 'late', 'timed_out', 'settled', 'checked'), 'awaiting', False,
            ('checked',), (),
            'One input (its input seq): sent, its frames, its first hit (seen or late) or timeout, the settle a late '
            'or timed-out input owes, the check it owes (tui.rs:1284-1385).'),
)
MACHINES = {m.name: m for m in MACHINE_LIST}

# -- routes ----------------------------------------------------------------------------------------------------------
def _r(producer, kind, path, machine, instance='last'):
    return Route(producer, kind, tuple(path), machine, instance)


ROUTE_LIST = (
    _r('proxy', 'begin', (), 'proxy', 'one'),
    _r('proxy', 'accept', (), 'proxy', 'one'),
    _r('proxy', 'connect', ('accept',), 'connection'),
    _r('proxy', 'connect_failed', ('accept',), 'connection'),
    _r('proxy', 'client_read', ('accept',), 'connection'),
    _r('proxy', 'host_write', ('accept',), 'connection'),
    _r('proxy', 'request', ('accept',), 'connection'),
    _r('proxy', 'stray', ('accept',), 'connection'),
    _r('proxy', 'relay_end', ('accept',), 'connection'),
    _r('proxy', 'invalid', ('accept',), 'connection'),
    _r('proxy', 'client_eof', ('accept',), 'upload'),
    _r('proxy', 'host_shut', ('accept',), 'upload'),
    _r('proxy', 'host_eof', ('accept',), 'download'),
    _r('proxy', 'client_shut', ('accept',), 'download'),
    _r('proxy', 'client_close', ('accept',), 'client'),
    _r('proxy', 'request_head', ('request',), 'request'),
    _r('proxy', 'command', ('request',), 'request'),
    _r('proxy', 'response', ('request',), 'request'),
    _r('proxy', 'invalid', ('request',), 'request'),
    _r('proxy', 'body', ('response',), 'response'),
    _r('proxy', 'event', ('response',), 'response'),
    _r('proxy', 'body_end', ('response',), 'response'),
    _r('proxy', 'invalid', ('response',), 'response'),
    _r('proxy', 'stop', (), 'proxy', 'one'),
    _r('proxy', 'swap_back', (), 'proxy', 'one'),
    _r('proxy', 'exit', (), 'proxy', 'one'),
    _r('driver', 'begin', (), 'run', 'one'),
    _r('driver', 'plan', ('begin',), 'run', 'one'),
    _r('driver', 'proxy', ('begin',), 'run', 'one'),
    _r('driver', 'release', ('begin',), 'run', 'one'),
    _r('driver', 'phase', ('begin',), 'run', 'one'),
    _r('driver', 'attach', ('release',), 'run', 'one'),
    _r('driver', 'out', (), 'run', 'one'),
    _r('driver', 'hangup', ('begin',), 'run', 'one'),
    _r('driver', 'tui_exit', ('child', 'attach'), 'run', 'one'),
    _r('driver', 'proxy_exit', ('proxy',), 'run', 'one'),
    _r('driver', 'stop', (), 'run', 'one'),
    _r('driver', 'exit', (), 'run', 'one'),
    _r('driver', 'child', ('attach',), 'attach'),
    _r('driver', 'tui', ('child', 'attach'), 'attach'),
    _r('driver', 'registered', ('tui', 'child', 'attach'), 'attach'),
    _r('driver', 'outcome', ('frame', 'phase'), 'attach', 'one'),
    _r('driver', 'settle', ('attach',), 'attach'),
    _r('driver', 'check', ('attach',), 'attach'),
    _r('driver', 'input', ('phase',), 'phase'),
    _r('driver', 'frame', ('phase',), 'phase'),
    _r('driver', 'settle', ('phase',), 'phase'),
    _r('driver', 'frame', ('input',), 'input'),
    _r('driver', 'outcome', ('frame', 'input'), 'input'),
    _r('driver', 'timeout', ('input',), 'input'),
    _r('driver', 'settle', ('input',), 'input'),
    _r('driver', 'check', ('input',), 'input'),
    # S3-A's kinds: routed to the run, no row (DENIED_KINDS): refused in S2-B wherever they appear (Q9).
    _r('driver', 'enter', ('phase',), 'run', 'one'),
    _r('driver', 'restore', ('child', 'attach'), 'run', 'one'),
    _r('driver', 'lock_held', ('begin',), 'run', 'one'),
    _r('driver', 'lock_free', ('lock_held',), 'run', 'one'),
)

# Grammar kinds with no row in S2-B: default deny wherever they are routed.
DENIED_KINDS = {
    ('driver', 'enter'): 'S3-A\'s detach Enter: no write point at the spec commit (Q9)',
    ('driver', 'restore'): 'S3-A\'s restore of the TUI\'s screen: no write point at the spec commit (Q9)',
    ('driver', 'lock_held'): 'S3-A\'s lock-window poller: no write point at the spec commit (Q9)',
    ('driver', 'lock_free'): 'S3-A\'s lock-window poller: no write point at the spec commit (Q9)',
}

# -- rows ------------------------------------------------------------------------------------------------------------
P, T = 'proxy.rs', 'tui.rs'


def _row(machine, state, kind, guards, nxt, effect, writes, via=(), opens=(), note='', also=()):
    return Row(machine, state, kind, tuple(guards), nxt, effect, writes, tuple(via), tuple(opens), note, tuple(also))


def _refuse(machine, kind, writes, via, note, also=()):
    return _row(machine, ANY, kind, (), None, 'refuse', writes, via, note=note, also=also)


LIVE = ('relay_live',)
SETTLE = ('settle_quiet', 'settle_start_in_place', 'quiet_after_last_feed', 'quiet_within_cap')
FRAME = ('frame_follows_chunk', 'frame_size_is_phase_size', 'cursor_within_size', 'frames_within_chunk',
         'clears_non_decreasing', 'target_within_rows')
DUE = ('no_shut_due',)
CHECK = ('check_ok', 'is_current_expectation', 'no_chain_check_due', 'check_agrees_with_last_frame')
HIT = ('outcome_follows_its_chunk', 'hit_predicate_holds', 'is_first_hit')
ROW_LIST = (
    # ---- proxy: the process --------------------------------------------------------------------------------------
    _row('proxy', 'init', 'begin', (), 'listening', 'begin_proxy', f'{P}:270', (f'{P}:266-269',)),
    _row('proxy', 'listening', 'accept', (), 'listening', 'open_connection', f'{P}:297', (f'{P}:285-307',),
         opens=(('connection', 'accepted'), ('upload', 'open'), ('download', 'open'), ('client', 'open'))),
    _row('proxy', 'listening', 'stop', (), 'stopping', 'stop_proxy', f'{P}:314', (f'{P}:285, 313-315',)),
    _row('proxy', 'stopping', 'swap_back', ('restored', 'all_relays_ended'), 'restored', 'swap_back', f'{P}:328',
         (f'{P}:316-327',)),
    _row('proxy', 'restored', 'exit', ('exit_status_zero',), 'exited', 'exit_proxy', f'{P}:337', (f'{P}:333-337',)),
    # ---- proxy: a connection -------------------------------------------------------------------------------------
    _row('connection', 'accepted', 'connect', (), 'relaying', 'connect', f'{P}:949', (f'{P}:939-949',)),
    _refuse('connection', 'connect_failed', f'{P}:944', (f'{P}:941-946',),
            'the connect to the host failed (also `proxy_stop`): the producer exits 1'),
    _row('connection', 'relaying', 'client_read',
         ('read_advances', 'read_within_buffer', 'read_with_room', 'upload_open', 'client_not_gone'), 'relaying',
         'advance_read', f'{P}:1048', (f'{P}:1039-1055',)),
    _row('connection', 'relaying', 'host_write', ('write_within_read',), 'relaying', 'advance_write', f'{P}:1105',
         (f'{P}:1098-1112',)),
    _row('connection', 'relaying', 'request',
         ('in_feed', 'previous_request_complete', 'request_line_completed_by_read', 'request_line_minimal',
          'query_as_host_reads'),
         'relaying', 'open_request', f'{P}:607', (f'{P}:1053 -> 583-611',), opens=(('request', 'line'),)),
    _refuse('connection', 'stray', f'{P}:1150', (f'{P}:1076 -> 1142-1155',),
            'host bytes with no request waiting'),
    _refuse('connection', 'invalid', f'{P}:622', (f'{P}:1053 -> 618-628',),
            'a request head the proxy could not parse (before its request line)'),
    _row('connection', 'relaying', 'relay_end',
         ('upload_delivered_whole', 'relay_end_cause_consistent', 'shut_obligation_met', 'pending_matches',
          'cut_tail_closes') + DUE,
         'ended', 'end_relay', f'{P}:961', (f'{P}:952-961',)),
    # ---- proxy: the regions --------------------------------------------------------------------------------------
    _row('upload', 'open', 'client_eof', LIVE + ('read_with_room', 'client_not_gone'), 'eof', 'record_client_eof',
         f'{P}:1044', (f'{P}:1039-1046',)),
    _row('upload', 'eof', 'host_shut', LIVE + ('all_accepted_written',), 'shut', 'record_host_shut', f'{P}:1122',
         (f'{P}:1117-1123',)),
    _row('download', 'open', 'host_eof', LIVE + DUE, 'eof', 'record_host_eof', f'{P}:1089', (f'{P}:1084-1094',)),
    _row('download', 'eof', 'client_shut', LIVE + ('client_not_gone', 'close_end_adjacent') + DUE, 'shut',
         'record_client_shut', f'{P}:1135', (f'{P}:1124-1136',)),
    _row('client', 'open', 'client_close', LIVE + ('close_via_consistent',) + DUE, 'closed',
         'record_client_close', f'{P}:968',
         (f'{P}:1058 (read error), 1067 (hang-up), 1079 (write error) -> 965-971',)),
    # ---- proxy: a request ----------------------------------------------------------------------------------------
    _row('request', 'line', 'request_head',
         ('routes_elsewhere', 'in_feed', 'head_completed_by_read', 'head_minimal', 'body_page_has_range'),
         'uploading', 'set_interval', f'{P}:645', (f'{P}:1053 -> 630-669',)),
    _row('request', 'line', 'request_head', ('routes_to_command', 'in_feed', 'head_completed_by_read', 'head_minimal'),
         'awaiting_body', 'set_interval', f'{P}:645', (f'{P}:1053 -> 630-669',)),
    _row('request', 'awaiting_body', 'command',
         ('in_feed', 'command_completed_by_read', 'command_minimal', 'command_id_one_name'),
         'uploading', 'record_command', f'{P}:686', (f'{P}:594 -> 676-691',)),
    _refuse('request', 'invalid', f'{P}:622', (f'{P}:618-628', f'{P}:650-655', f'{P}:594, 664 -> 692-697',
                                                f'{P}:727-735'),
            'a request head, a Range, a command body or a response head the proxy could not parse',
            also=(f'{P}:651', f'{P}:693', f'{P}:731')),
    *[_row('request', state, 'response',
           (sel, 'relay_live', 'final_status', 'framing_consistent', 'head_of_line', 'client_open', 'download_open')
           + DUE,
           state, 'open_response', f'{P}:770', (f'{P}:1076 -> 1157 -> 713-786', 'early response: before its upload or '
                                                'command body ended (R-410)'),
           opens=(('response', 'open' if sel == 'response_has_body' else 'bodiless'),))
      for state in ('awaiting_body', 'uploading') for sel in ('response_has_body', 'response_is_bodiless')],
    # ---- proxy: a response ---------------------------------------------------------------------------------------
    _row('response', 'open', 'body',
         LIVE + ('body_advances', 'body_increment_within_write', 'body_within_length', 'client_open', 'download_open')
         + DUE,
         'open', 'advance_body', f'{P}:819', (f'{P}:720 -> 788-822',)),
    _row('response', 'open', 'event',
         ('event_stream', 'event_follows_body', 'event_completed_by_increment', 'event_contiguous', 'event_minimal',
          'event_id_advances', 'event_json'),
         'open', 'record_event', f'{P}:831', (f'{P}:720 -> 826-837',)),
    _row('response', 'open', 'body_end', LIVE + ('end_as_framed', 'json_facts_from_body', 'sse_tail_closes') + DUE,
         'ended',
         'end_response', f'{P}:865',
         (f'{P}:1165 (framed end), 1130 (close-framed end at the host\'s EOF) -> 853-869',)),
    _row('response', 'bodiless', 'body_end', ('follows_its_head', 'no_json_facts'), 'ended', 'end_response',
         f'{P}:865', (f'{P}:780-782 -> 1157-1165 -> 853-869',)),
    _refuse('response', 'invalid', f'{P}:800', (f'{P}:797-804', f'{P}:839-844'),
            'chunk framing the proxy could not read, or an SSE stream that does not decode', also=(f'{P}:840',)),
    # ---- driver: the run -----------------------------------------------------------------------------------------
    _row('run', 'init', 'begin', ('same_clock_as_proxy',), 'begun', 'begin_run', f'{T}:780', (f'{T}:739 -> 770-785',)),
    _row('run', 'begun', 'plan', ('plan_in_whole_units',), 'planned', 'record_plan', f'{T}:786',
         (f'{T}:786-790',)),
    _row('run', 'planned', 'proxy', ('proxy_named', 'proxy_begun_before'), 'proxy_ready', 'record_proxy', f'{T}:957',
         (f'{T}:829 -> 928-965',)),
    _row('run', 'proxy_ready', 'release', (), 'released', 'release', f'{T}:841', (f'{T}:835-841',)),
    _row('run', 'released', 'phase', ('size_at_least_minimum',), 'first_phase', 'open_first_phase',
         f'{T}:860', (f'{T}:842 -> 857-865',), opens=(('phase', 'open'),)),
    _row('run', 'first_phase', 'attach', ('no_connection_before_attach',), 'attached',
         'open_attach', f'{T}:1030', (f'{T}:843 -> 992-1033',), opens=(('attach', 'spawning'),)),
    _row('run', 'attached', 'out',
         ('no_chain_check_due', 'read_not_after_parse', 'offset_advances', 'chunk_within_buffer', 'reads_in_order',
          'read_after_attach', 'wait_not_expired', 'no_hit_pending'),
         'attached', 'record_chunk', f'{T}:1084', (f'{T}:1125 (drain), 1147 (wait), 1184 (settle) -> 1075-1086',)),
    _row('run', 'attached', 'phase',
         ('follows_chain_check', 'previous_phase_closed', 'size_differs_from_previous', 'size_at_least_minimum',
          'draft_is_empty'),
         'attached', 'open_later_phase', f'{T}:860', (f'{T}:908 -> 1356-1367 -> 857-865',),
         opens=(('phase', 'awaiting_resize'),)),
    _row('run', 'attached', 'hangup', ('follows_phase_close', 'master_closed'), 'hung_up', 'hang_up', f'{T}:1406',
         (f'{T}:764 -> 1388-1406',)),
    _row('run', 'hung_up', 'tui_exit', ('follows_hangup', 'exit_xor_signal', 'signal_valid', 'not_killed'),
         'tui_reaped', 'record_tui_exit', f'{T}:1409', (f'{T}:1407-1410',)),
    _row('run', 'tui_reaped', 'proxy_exit',
         ('follows_tui_exit', 'proxy_exit_clean', 'proxy_log_within_run', 'proxy_stopped_after_tui_exit'),
         'proxy_reaped', 'record_proxy_exit', f'{T}:1419', (f'{T}:1411-1420',)),
    _row('run', 'proxy_reaped', 'exit', ('exit_status_zero', 'pids_distinct'), 'exited', 'exit_run', f'{T}:765',
         (f'{T}:764-766',)),
    _refuse('run', 'stop', f'{T}:756', (f'{T}:744-762',),
            'the driver stopped before its plan\'s end (signal, a required input, an invalid chain, an error)'),
    # ---- driver: the attach --------------------------------------------------------------------------------------
    _row('attach', 'spawning', 'child', ('follows_attach',), 'spawned', 'record_child', f'{T}:1037',
         (f'{T}:1034-1040',)),
    _row('attach', 'spawned', 'outcome', HIT + ('visible_within_first_screen_bound',), 'first_screen',
         'record_first_screen', f'{T}:879', (f'{T}:844 -> 868-880',)),
    _row('attach', 'first_screen', 'settle', SETTLE, 'stable', 'record_attach_settle', f'{T}:1205',
         (f'{T}:886 -> 1197-1206',)),
    _row('attach', 'stable', 'tui', ('follows_attach_settle', 'published_is_child', 'unit_is_scope'), 'published',
         'publish', f'{T}:1063', (f'{T}:845 -> 1046-1068',)),
    _row('attach', 'published', 'registered', ('follows_tui', 'registered_is_published'), 'registered', 'register',
         f'{T}:852', (f'{T}:846-852',)),
    _row('attach', 'registered', 'check', CHECK, 'checked', 'confirm_if_single_line', f'{T}:1232',
         (f'{T}:1322 (first key), 925 (end of a first phase without inputs) -> 1226-1233',)),
    _row('attach', 'checked', 'check', CHECK, 'checked', 'confirm_if_single_line', f'{T}:1232',
         (f'{T}:1359 (the resize after an input-less first phase) -> 1226-1233',)),
    # ---- driver: a phase -----------------------------------------------------------------------------------------
    _row('phase', 'open', 'frame', FRAME + ('is_current_phase', 'no_input_awaiting'), 'open', 'record_frame',
         f'{T}:1089', (f'{T}:1125 (drain), 1147 (first screen), 1184 (settle) -> 1086-1097',)),
    _row('phase', 'open', 'input',
         ('key_not_resize', 'follows_chain_check', 'is_current_phase', 'input_replays_draft', 'key_changes_line',
          'line_fits_editor', 'ctrl_j_then_backspace', 'predicate_not_on_screen'),
         'open', 'open_input', f'{T}:1274', (f'{T}:912 -> 1319-1341 -> 1273-1281',), opens=(('input', 'awaiting'),)),
    _row('phase', 'awaiting_resize', 'input',
         ('key_is_resize', 'follows_its_phase_line', 'expects_phase_frame', 'resize_baseline'),
         'open', 'open_input', f'{T}:1274', (f'{T}:908 -> 1356-1372 -> 1273-1281',), opens=(('input', 'awaiting'),)),
    _row('phase', 'open', 'settle',
         ('no_chain_check_due',) + SETTLE + ('is_current_phase', 'inputs_resolved', 'attach_registered',
                                             'no_ctrl_j_open'),
         'settled', 'record_settle', f'{T}:1205', (f'{T}:915 -> 921-924 -> 1211-1213 -> 1197-1206',)),
    _row('phase', 'settled', 'frame', FRAME + ('is_current_phase', 'phase_close_checked'), 'settled', 'record_frame',
         f'{T}:1089', (f'{T}:1358 (the next size\'s drain) -> 1123-1126 -> 1086-1097',)),
    # ---- driver: an input ----------------------------------------------------------------------------------------
    _row('input', 'awaiting', 'frame', FRAME, 'awaiting', 'record_frame', f'{T}:1089',
         (f'{T}:1285 -> 1145-1147 -> 1086-1097',)),
    _row('input', 'awaiting', 'outcome', ('read_before_start',) + HIT, None, 'refuse', f'{T}:1289',
         (f'{T}:1284-1290, then 1302-1306',),
         note='the expected state was on screen from bytes read before the input: the driver stops'),
    _row('input', 'awaiting', 'outcome', ('visible_within_bound', 'read_at_or_after_start') + HIT, 'seen',
         'record_hit', f'{T}:1289', (f'{T}:1343, 1375 -> 1284-1290',)),
    _row('input', 'awaiting', 'outcome', ('visible_after_bound', 'read_at_or_after_start') + HIT, 'late',
         'record_late', f'{T}:1289', (f'{T}:1343, 1375 -> 1284-1290',)),
    _row('input', 'awaiting', 'timeout', ('timeout_after_bound', 'no_hit_seen'), 'timed_out', 'record_timeout',
         f'{T}:1292', (f'{T}:1343, 1375 -> 1284-1293',)),
    *[_row('input', state, 'settle', SETTLE, 'settled', 'record_settle', f'{T}:1205',
           (f'{T}:1309 -> 1211-1213 -> 1197-1206',))
      for state in ('late', 'timed_out')],
    _row('input', 'settled', 'check', ('check_ok', 'follows_own_settle', 'check_agrees_with_last_frame'), 'checked',
         'confirm_if_single_line', f'{T}:1232', (f'{T}:1310 -> 1226-1233',)),
    _row('input', 'seen', 'check', CHECK, 'checked', 'confirm_if_single_line', f'{T}:1232',
         (f'{T}:1322 (next key), 1359 (next resize), 925 (end of its phase) -> 1226-1233',)),
    _row('input', 'checked', 'check', CHECK, 'checked', 'confirm_if_single_line', f'{T}:1232',
         (f'{T}:1322, 1359, 925 (the chain check after its own) -> 1226-1233',)),
)


# -- the logged facts phase B adds (Q1-Q3, Q7, R-611, R-713) and every write point that must write them ----------------
def _f(producer, kind, name, type_, contract, nullable=False, values=()):
    return NewField(producer, kind, name, type_, contract, nullable, tuple(values))


FIELD_CHANGES = (
    _f('proxy', 'request', 'line_bytes', 'int', 'Bytes from the request\'s start through its request line\'s CRLF '
       '(`end + 2` at proxy.rs:601).'),
    _f('proxy', 'request_head', 'head_bytes', 'int', 'The head\'s bytes (`len` at proxy.rs:617); `length` stays the '
       'head and the declared body.'),
    _f('proxy', 'client_close', 'via', 'enum', 'The call site that saw the close: hangup (proxy.rs:1067), read_error '
       '(1058) or write_error (1079).', values=('hangup', 'read_error', 'write_error')),
    _f('proxy', 'response', 'framing', 'enum', 'The body framing chosen at proxy.rs:748-759.',
       values=('empty', 'length', 'chunked', 'close')),
    _f('proxy', 'response', 'length', 'int', 'The Content-Length of a length framing, else null.', nullable=True),
    _f('proxy', 'event', 'start', 'int', 'The decoded body offset of the event\'s first field line (Q1).'),
    _f('proxy', 'event', 'end', 'int', 'The decoded body offset just after the blank line that completed it (Q1).'),
    _f('proxy', 'event', 'skipped', 'int', 'The bytes of comment and blank lines the parser skipped between the '
       'previous event\'s end (the body\'s start for the first) and this event\'s start (Q1, heartbeats).'),
    _f('proxy', 'body_end', 'tail', 'int', 'For an `sse` response the decoded bytes after the last event\'s end '
       '(comments, blank lines, an unfinished event), else null (Q1).', nullable=True),
    _f('proxy', 'relay_end', 'cause', 'enum', 'Why the relay ended (Q2): connect_failed (proxy.rs:945), nonblocking '
       '(953: relay not run), stop (991), both_shut (991), client_gone (994), poll_error (1029), host_read_error '
       '(1093), host_write_error (1112), host_error (1115).',
       values=('connect_failed', 'nonblocking', 'stop', 'both_shut', 'client_gone', 'poll_error', 'host_read_error',
               'host_write_error', 'host_error')),
    _f('proxy', 'relay_end', 'pending', 'int', 'The exchanges still queued at the end: requests with a parsed head '
       'whose response did not end (`pending.len()`, Q3).'),
    _f('proxy', 'relay_end', 'tail', 'int', 'For an `sse` response still open at the relay\'s end the decoded bytes '
       'after its last event\'s end, else null (Q1: a cut stream).', nullable=True),
    _f('driver', 'plan', 'first_screen_ns', 'int', 'The first screen\'s bound: first-screen-s * SECOND '
       '(tui.rs:844, Q4).'),
    _f('driver', 'input', 'pre_text', 'str', 'For a page key the text of its row at the screen\'s last frame before '
       'the input (null without a frame or for another key; tui.rs:1326).', nullable=True),
    _f('driver', 'input', 'after_clear', 'int', 'For a resize the CSI 2J count at the TIOCSWINSZ (tui.rs:1365, Q7), '
       'else null.', nullable=True),
    _f('driver', 'frame', 'rows', 'int', 'The frame\'s row count (screen.rs:369, Q7).'),
    _f('driver', 'frame', 'clears', 'int', 'The CSI 2J parsed through this frame end (screen.rs:233, Q7).'),
    _f('driver', 'frame', 'top_ok', 'bool', 'Row 0 holds every TOP_TOKENS text (screen.rs:371-375, Q7).'),
    _f('driver', 'frame', 'status_ok', 'bool', 'The last row holds every STATUS_TOKENS text (screen.rs:376-379, Q7).'),
    _f('driver', 'frame', 'target', 'str', 'The text of the row a page predicate in force names (the awaited input\'s '
       'TopRow, else the current expectation\'s), null when the row is off the screen or no page predicate is in '
       'force (screen.rs:362, Q7).', nullable=True),
    _f('driver', 'settle', 'start_ns', 'int', 'The settle\'s start (`end - limit` at tui.rs:1176, R-713).'),
)
REMOVED_FIELDS = (
    ('driver', 'outcome', 'status', 'R-611/Q4: derived from the hit chunk\'s read_ns, the hit frame\'s stamp and the '
                                    'bound; never written'),
)

PRODUCER_CHANGES = (
    ProducerChange(f'{P}:607', 'request', ('line_bytes',), 'add `line_bytes` (end + 2) to the request line.'),
    ProducerChange(f'{P}:645', 'request_head', ('head_bytes',), 'add `head_bytes` (len) to the request_head line.'),
    ProducerChange(f'{P}:968', 'client_close', ('via',),
                   'Relay::closed takes the call site (1058 read_error, 1067 hangup, 1079 write_error) and logs it.'),
    ProducerChange(f'{P}:770', 'response', ('framing', 'length'),
                   'compute the framing before the line and log it with the Content-Length of a length framing.'),
    ProducerChange(f'{P}:831', 'event', ('start', 'end', 'skipped'),
                   'parts.rs SseParser::feed (222-254) counts decoded offsets: a frame\'s first field line, its end '
                   'after the blank line, and the comment and blank lines skipped before it; the event line logs '
                   'them.'),
    ProducerChange(f'{P}:865', 'body_end', ('tail',),
                   'for an `sse` response log the decoded bytes after the last event\'s end, else null.'),
    ProducerChange(f'{P}:945', 'relay_end', ('cause', 'pending', 'tail'),
                   'log cause connect_failed, pending 0 and tail null.'),
    ProducerChange(f'{P}:961', 'relay_end', ('cause', 'pending', 'tail'),
                   'Relay::relay returns its exit cause (nonblocking when it did not run); log it with pending.len() '
                   'and the in-flight `sse` response\'s parser tail (Relay::run holds `response`).'),
    ProducerChange(f'{P}:1073', '', (),
                   'behaviour: one client write hands over at most WRITE_MAX bytes (`&down.pending[..min(len, '
                   'WRITE_MAX)]`), so a body line\'s increment is bounded.'),
    ProducerChange(f'{T}:786', 'plan', ('first_screen_ns',),
                   'Driver::new takes first-screen-s and logs first_screen_ns.'),
    ProducerChange(f'{T}:1274', 'input', ('pre_text', 'after_clear'),
                   'input_line logs a page key\'s row text at the last frame and a resize\'s after_clear.'),
    ProducerChange(f'{T}:1089', 'frame', ('rows', 'clears', 'top_ok', 'status_ok', 'target'),
                   'feed logs the frame\'s row count, clears, the TOP/STATUS token checks and the page predicate\'s '
                   'row text (the awaited predicate kept on the Driver beside `awaiting`).'),
    ProducerChange(f'{T}:879', 'outcome', (), 'drop `status` (R-611).'),
    ProducerChange(f'{T}:1289', 'outcome', (), 'drop `status` (R-611).'),
    ProducerChange(f'{T}:1205', 'settle', ('start_ns',), 'settle returns its start; settle_logged logs it.'),
)


# -- the conformance table: every write point, its kind, the (machine, state) it can be in there ----------------------
@dataclass(frozen=True)
class WritePoint:
    at: str                # 'file:line' of the `.line(` call
    kind: str
    states: tuple          # ((machine, state), ...) the producer can be in when it writes here
    context: str


WRITE_POINTS = (
    WritePoint(f'{P}:270', 'begin', (('proxy', 'init'),), 'run: after the bind and exchange, first line'),
    WritePoint(f'{P}:297', 'accept', (('proxy', 'listening'),), 'the accept loop until the stop flag'),
    WritePoint(f'{P}:314', 'stop', (('proxy', 'listening'),), 'after the accept loop'),
    WritePoint(f'{P}:328', 'swap_back', (('proxy', 'stopping'),), 'after the relays are joined or timed out'),
    WritePoint(f'{P}:337', 'exit', (('proxy', 'restored'),), 'last line'),
    WritePoint(f'{P}:607', 'request', (('connection', 'relaying'),),
               'Requests::feed on a client_read, a request line\'s CRLF found'),
    WritePoint(f'{P}:622', 'invalid', (('connection', 'relaying'), ('request', 'line')),
               'an unparsed request head: of its request line when parsed, else of the connection'),
    WritePoint(f'{P}:645', 'request_head', (('request', 'line'),), 'a complete head'),
    WritePoint(f'{P}:651', 'invalid', (('request', 'awaiting_body'), ('request', 'uploading')),
               'a Range that is not bytes=first-last, right after its head'),
    WritePoint(f'{P}:686', 'command', (('request', 'awaiting_body'),), 'a command body read to its end'),
    WritePoint(f'{P}:693', 'invalid', (('request', 'awaiting_body'),), 'a command body without kind and command_id'),
    WritePoint(f'{P}:731', 'invalid', (('request', 'awaiting_body'), ('request', 'uploading')),
               'an unparsed response head (its request at the head of the line)'),
    WritePoint(f'{P}:770', 'response', (('request', 'awaiting_body'), ('request', 'uploading')),
               'a final response head forwarded whole, for the pending queue\'s front'),
    WritePoint(f'{P}:800', 'invalid', (('response', 'open'),), 'chunk framing'),
    WritePoint(f'{P}:819', 'body', (('response', 'open'),), 'decoded body bytes forwarded'),
    WritePoint(f'{P}:831', 'event', (('response', 'open'),), 'an SSE event completed by them'),
    WritePoint(f'{P}:840', 'invalid', (('response', 'open'),), 'an SSE stream that does not decode'),
    WritePoint(f'{P}:865', 'body_end', (('response', 'open'), ('response', 'bodiless')),
               'Response::end from forwarded (framed end) or the close-framed end at the host\'s EOF'),
    WritePoint(f'{P}:944', 'connect_failed', (('connection', 'accepted'),), 'connect failed or the stop'),
    WritePoint(f'{P}:945', 'relay_end', (('connection', 'accepted'),), 'right after connect_failed'),
    WritePoint(f'{P}:949', 'connect', (('connection', 'accepted'),), 'connected'),
    WritePoint(f'{P}:961', 'relay_end', (('connection', 'relaying'),), 'the relay loop ended'),
    WritePoint(f'{P}:968', 'client_close', (('client', 'open'),), 'hang-up, failed read or failed write, once'),
    WritePoint(f'{P}:1044', 'client_eof', (('upload', 'open'),), 'a read of 0'),
    WritePoint(f'{P}:1048', 'client_read', (('connection', 'relaying'),), 'bytes read from the client'),
    WritePoint(f'{P}:1089', 'host_eof', (('download', 'open'),), 'a read of 0 from the host'),
    WritePoint(f'{P}:1105', 'host_write', (('connection', 'relaying'),), 'bytes written to the host'),
    WritePoint(f'{P}:1122', 'host_shut', (('upload', 'eof'),), 'the client\'s EOF passed on'),
    WritePoint(f'{P}:1135', 'client_shut', (('download', 'eof'),), 'the host\'s EOF passed on'),
    WritePoint(f'{P}:1150', 'stray', (('connection', 'relaying'),), 'host bytes with no request pending'),
    WritePoint(f'{T}:756', 'stop', tuple(('run', s) for s in ('planned', 'proxy_ready', 'released', 'first_phase',
                                                               'attached')),
               'body returned an error: any state after plan'),
    WritePoint(f'{T}:765', 'exit', (('run', 'proxy_reaped'), ('run', 'hung_up')),
               'last line (also after a stop: refused there; hung_up: no child was started)'),
    WritePoint(f'{T}:780', 'begin', (('run', 'init'),), 'Driver::new'),
    WritePoint(f'{T}:786', 'plan', (('run', 'begun'),), 'Driver::new'),
    WritePoint(f'{T}:841', 'release', (('run', 'proxy_ready'),), 'body, after D/release'),
    WritePoint(f'{T}:852', 'registered', (('attach', 'published'),), 'body, after D/tui-registered.json'),
    WritePoint(f'{T}:860', 'phase', (('run', 'released'), ('run', 'attached')),
               'the first size (842), a resize (1367)'),
    WritePoint(f'{T}:879', 'outcome', (('attach', 'spawned'),), 'first_screen: a seen first screen only'),
    WritePoint(f'{T}:957', 'proxy', (('run', 'planned'),), 'start_proxy after the ready file'),
    WritePoint(f'{T}:1030', 'attach', (('run', 'first_phase'),), 'start_tui, before the spawn'),
    WritePoint(f'{T}:1037', 'child', (('attach', 'spawning'),), 'start_tui, after the spawn'),
    WritePoint(f'{T}:1063', 'tui', (('attach', 'stable'),), 'publish_tui'),
    WritePoint(f'{T}:1084', 'out', (('run', 'attached'),), 'feed from drain, wait or settle'),
    WritePoint(f'{T}:1089', 'frame', (('phase', 'open'), ('phase', 'settled'), ('input', 'awaiting')),
               'feed: of the awaiting input, else the current phase'),
    WritePoint(f'{T}:1205', 'settle', (('attach', 'first_screen'), ('phase', 'open'), ('input', 'late'),
                                       ('input', 'timed_out')),
               'settle_logged: the attach (886), a phase end (924), a late or unseen input (1309)'),
    WritePoint(f'{T}:1232', 'check', (('attach', 'registered'), ('attach', 'checked'), ('input', 'seen'),
                                      ('input', 'settled'), ('input', 'checked')),
               'check_chain: key (1322), resize (1359), end_phase (925), after (1310)'),
    WritePoint(f'{T}:1274', 'input', (('phase', 'open'), ('phase', 'awaiting_resize')), 'input_line: key, resize'),
    WritePoint(f'{T}:1289', 'outcome', (('input', 'awaiting'),), 'outcome: seen, late or premature'),
    WritePoint(f'{T}:1292', 'timeout', (('input', 'awaiting'),), 'outcome: unseen'),
    WritePoint(f'{T}:1406', 'hangup', tuple(('run', s) for s in ('planned', 'proxy_ready', 'released',
                                                                  'first_phase', 'attached')),
               'finish: on every path (after a stop: refused there)'),
    WritePoint(f'{T}:1409', 'tui_exit', (('run', 'hung_up'),), 'finish, when the TUI was spawned'),
    WritePoint(f'{T}:1419', 'proxy_exit', (('run', 'hung_up'), ('run', 'tui_reaped')),
               'finish, when the proxy was started (hung_up: no TUI spawned, after a stop only)'),
)

# Write-point states with no row (default deny), each explained: the producer reaches them only after the evidence was
# already refused at an earlier seq.
_AFTER_STOP = 'only after a stop line, which refuses the run at its own seq: the teardown lines are never placed'
NO_ROW = {
    (f'{P}:945', 'connection', 'accepted'): 'only right after connect_failed, which refuses the connection',
    **{(f'{T}:1406', 'run', s): _AFTER_STOP for s in ('planned', 'proxy_ready', 'released', 'first_phase')},
    (f'{T}:1419', 'run', 'hung_up'): _AFTER_STOP + ' (no TUI was spawned; when start_proxy failed after the spawn '
                                                   'the line\'s `of` is null, tui.rs:943-957)',
    (f'{T}:765', 'run', 'hung_up'): _AFTER_STOP + ' (no proxy and no TUI: the project or the PTY failed before them, '
                                                  'tui.rs:827-828, 1407-1420)',
}

# Producer-possible sequences that a row's guard refuses (default deny inside a row), each explained.
PRODUCER_REFUSES = (
    (f'{P}:961', 'upload_delivered_whole, relay_end_cause_consistent',
     'an upload not delivered whole at the relay\'s end (the stop, a host error, a client gone with bytes unwritten): '
     'the proxy counts it truncated and exits 1 (proxy.rs:955-959, 333-336), refused here at its seq'),
    (f'{P}:328', 'all_relays_ended',
     'a relay not joined within the stop bound: the proxy exits 1 (proxy.rs:318-325, 333-336), refused here'),
    (f'{T}:1232', 'check_ok', 'O2: a failed check stops the driver'),
    (f'{T}:1205', 'settle_quiet', 'a cap or eof settle stops the driver'),
    (f'{T}:1292', 'timeout_after_bound',
     'a timeout before the deadline when the TUI ended (tui.rs:1108): the settle that follows ends in eof and stops '
     'the driver, so the run is refused either way'),
    (f'{P}:831, 607', 'event_stream, event_json, query_as_host_reads',
     'stricter than the proxy, which logs what it forwards: the host serves no other (R-308, Q5, http.rs:1912-1922)'),
    (f'{T}:1419, {P}:337, {T}:765', 'proxy_exit_clean, exit_status_zero',
     'a non-zero exit is the producer\'s own statement that its evidence is incomplete'),
    (f'{T}:1409', 'not_killed, signal_valid, master_closed',
     'a TUI killed after its bound or a master not closed: the run did not end by the normal hangup (Q5); the normal '
     'hangup\'s exit code (129 observed) is accepted'),
)


def rows_of(machine: str, state: str, kind: str) -> tuple:
    """The rows for (machine, state, kind), with the ANY rows of the kind last; empty: no row (deny)."""
    exact = tuple(r for r in ROW_LIST if (r.machine, r.state, r.kind) == (machine, state, kind))
    return exact + tuple(r for r in ROW_LIST if (r.machine, r.state, r.kind) == (machine, ANY, kind))


def routes_of(producer: str, kind: str) -> tuple:
    return tuple(r for r in ROUTE_LIST if (r.producer, r.kind) == (producer, kind))


def conformance() -> tuple:
    """The conformance table: per write point and each (machine, state) it can be in, the indices of the rows that
    place its line there (rows of that kind citing this write point in `writes` or `also`), else 'NO_ROW' when NO_ROW
    explains the pair, else 'MISSING'; then the rows citing an undeclared write point."""
    points = []
    for w in WRITE_POINTS:
        cells = []
        for machine, state in w.states:
            idx = tuple(ROW_LIST.index(r) for r in rows_of(machine, state, w.kind) if w.at in (r.writes,) + r.also)
            cells.append((machine, state, idx or ('NO_ROW' if (w.at, machine, state) in NO_ROW else 'MISSING')))
        points.append((w.at, w.kind, tuple(cells)))
    declared = {w.at for w in WRITE_POINTS}
    undeclared = tuple(i for i, r in enumerate(ROW_LIST) if not {r.writes, *r.also} <= declared)
    return tuple(points), undeclared


# -- the Markdown view -------------------------------------------------------------------------------------------------
def _cell(text) -> str:
    return str(text).replace('|', '\\|').replace('\n', ' ')


def markdown() -> str:
    """The tables as the Markdown docs/m4-fixture-verification.md carries (generated: a test compares the two)."""
    out = [f'<!-- generated from scripts/product/m4measure/tui_machines.py (AT {AT}); do not edit by hand -->', '']
    out += ['| 机器 | 生产者 | 状态 | 初始 | 实例 | 终止时允许 | 终止守卫 | 说明 |', '| --- | --- | --- | --- | --- | --- | --- | --- |']
    for m in MACHINE_LIST:
        out.append(f'| `{m.name}` | {m.producer} | {", ".join(m.states)} | {m.initial} | '
                   f'{"每份日志一个" if m.single else "每个打开行一个"} | {", ".join(m.ends)} | '
                   f'{", ".join(m.end_guards) or "—"} | {_cell(m.doc)} |')
    out += ['', '| 生产者 | 种类 | `of` 路径 | 机器 | 实例 |', '| --- | --- | --- | --- | --- |']
    for r in ROUTE_LIST:
        out.append(f'| {r.producer} | `{r.kind}` | {" → ".join(r.path) or "—"} | `{r.machine}` | {r.instance} |')
    out += ['', '| 生产者 | 无行的种类（默认拒绝） | 说明 |', '| --- | --- | --- |']
    for (producer, kind), why in DENIED_KINDS.items():
        out.append(f'| {producer} | `{kind}` | {_cell(why)} |')
    out += ['', '| # | 机器 | 状态 | 种类 | 守卫 | 下一状态 | 效果 | 打开 | 写入点 | 经由 |',
            '| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |']
    for i, r in enumerate(ROW_LIST):
        opens = ', '.join(f'{m}:{s}' for m, s in r.opens) or '—'
        nxt = r.next if r.next is not None else '拒绝'
        via = _cell('; '.join(r.via) + (' — ' + r.note if r.note else ''))
        writes = ', '.join((r.writes,) + r.also)
        out.append(f'| {i} | `{r.machine}` | {r.state} | `{r.kind}` | {", ".join(r.guards) or "—"} | {nxt} | '
                   f'{r.effect} | {opens} | {writes} | {via} |')
    out += ['', '| 守卫 | 跨日志 | 契约 |', '| --- | --- | --- |']
    for g in GUARD_LIST:
        out.append(f'| `{g.name}` | {"是" if g.cross else ""} | {_cell(g.contract)} |')
    out += ['', '| 效果 | 契约 |', '| --- | --- |']
    for e in EFFECT_LIST:
        out.append(f'| `{e.name}` | {_cell(e.contract)} |')
    out += ['', '| 物理上界 | 值 | 依据 |', '| --- | --- | --- |']
    for name, (value, why) in BOUNDS.items():
        out.append(f'| `{name}` | {value} | {_cell(why)} |')
    out += ['', '| 生产者 | 种类 | 新字段 | 类型 | 契约 |', '| --- | --- | --- | --- | --- |']
    for f in FIELD_CHANGES:
        typ = f.type + (' 或 null' if f.nullable else '') + (f'（{", ".join(f.values)}）' if f.values else '')
        out.append(f'| {f.producer} | `{f.kind}` | `{f.name}` | {typ} | {_cell(f.contract)} |')
    for producer, kind, name, why in REMOVED_FIELDS:
        out.append(f'| {producer} | `{kind}` | ~~`{name}`~~（删除） | — | {_cell(why)} |')
    out += ['', '| 生产者改动（阶段 B） | 种类 | 新增字段 | 改动 |', '| --- | --- | --- | --- |']
    for c in PRODUCER_CHANGES:
        out.append(f'| {c.at} | {f"`{c.kind}`" if c.kind else "（行为）"} | {", ".join(c.fields) or "—"} | '
                   f'{_cell(c.change)} |')
    points, undeclared = conformance()
    out += ['', '| 写入点 | 种类 | 该处可能的（机器, 状态） → 行 | 上下文 |', '| --- | --- | --- | --- |']
    for w, (_, _, cells) in zip(WRITE_POINTS, points):
        placed = ', '.join(f'{m}:{s} → {" ".join(f"#{i}" for i in idx) if isinstance(idx, tuple) else idx}'
                           for m, s, idx in cells)
        out.append(f'| {w.at} | `{w.kind}` | {placed} | {_cell(w.context)} |')
    out += ['', f'引用未声明写入点的行：{", ".join(f"#{i}" for i in undeclared) or "无"}。']
    out += ['', '| 写入点 | 无行的（机器, 状态） | 说明 |', '| --- | --- | --- |']
    for (at, machine, state), why in NO_ROW.items():
        out.append(f'| {at} | {machine}:{state} | {_cell(why)} |')
    out += ['', '| 写入点 | 拒绝的守卫 | 说明 |', '| --- | --- | --- |']
    for at, what, why in PRODUCER_REFUSES:
        out.append(f'| {at} | {_cell(what)} | {_cell(why)} |')
    return '\n'.join(out) + '\n'
