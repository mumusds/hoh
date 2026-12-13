"""The proxy's and the driver's state machines as default-deny transition tables (M4-T10 S2-B; DC-T10S2B-OBS r5 M1,
phase A: the specification, reviewed before an interpreter runs it).

Each producer (`m4_measure proxy`, D/proxy.jsonl; `m4_measure tui`, D/driver.jsonl) writes its log by small state
machines. This module declares them as DATA, written down from the producers' code at the spec commit `AT`:

- MACHINES: each machine's states, its initial state, whether it has one instance per log (`single`) or one per line
  that opens it, the states allowed at the producer's terminator (`ends`) and the guards that must hold there.
- ROUTES: how a line addresses its machine instance: the kinds walked through `of` from the line (`path`), the machine,
  and the instance (`last`: the line at the end of the path; `one`: the machine's only instance).
- ROWS: per (machine, state, kind) the allowed rows: named guards (all must hold), the next state (None: the row
  refuses: the producer can write this line, the evidence is then incomplete), a named effect, the instances the row
  opens (keyed by the line's seq), and the producer code that writes that kind in that state (`writes`: the write
  point; `via`: the call sites that put it in that state). Rows of one (machine, state, kind) differ by their first
  guard (the selector).
- GUARDS and EFFECTS: named stubs, each with a one-sentence contract; calling one raises NotImplementedError (phase B
  binds them).
- WRITE_POINTS: every place in proxy.rs and tui.rs that writes a log line (screen.rs writes none; it computes the
  frame facts tui.rs:1089 logs), its kind and the (machine, state) pairs it can be in there; NO_ROW: those pairs without
  a row, each explained; GUARD_REFUSES: producer-possible sequences a row's guard refuses, each explained.

The interpreter (phase B) is generic: each line in seq order addresses its instance; no row for (state, kind), or a
failing guard on every row, is OBSERVATION_INVALID naming the seq, machine, state and kind; at the terminator (`exit`)
every instance must be in one of its machine's `ends` with its `end_guards` holding, else OBSERVATION_INVALID naming
the instance's opening seq. Cross-log guards read the proxy log's derived output: the proxy's machines run first.

No import of tui_path and no I/O: `markdown()` renders the tables as text (docs/m4-fixture-verification.md, S2-B).
"""
from __future__ import annotations

from dataclasses import dataclass

AT = 'dcc327ed'   # the spec commit the citations name
SOURCES = {'proxy.rs': 'crates/hoh-app/examples/m4_measure/proxy.rs',
           'tui.rs': 'crates/hoh-app/examples/m4_measure/tui.rs',
           'screen.rs': 'crates/hoh-app/examples/m4_measure/screen.rs'}
ANY = '*'         # every state of the machine: refusing rows only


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
    writes: str | None     # 'file:line' of the write point; None only for S3-A's reserved kinds
    via: tuple = ()        # call sites that put the write point in this state
    opens: tuple = ()      # ((machine, initial state), ...) keyed by this line's seq
    note: str = ''


# -- guards ----------------------------------------------------------------------------------------------------------
def _g(name, contract, cross=False):
    return Guard(name, contract, cross)


GUARD_LIST = (
    # proxy: the process
    _g('restored', 'The swap_back line says the socket names were exchanged back (`restored` true).'),
    _g('all_relays_ended', 'Every connection of the log is in `ended`: the relays are joined before the names are '
                           'exchanged back (proxy.rs:313-327).'),
    _g('exit_status_zero', 'The exit line\'s status is 0: the producer found its evidence complete.'),
    # proxy: a connection and its regions
    _g('read_advances', 'The client_read offset is above the connection\'s accepted offset R.'),
    _g('write_within_read', 'The host_write offset is above the connection\'s written offset W and at most R.'),
    _g('command_bodies_logged', 'No request of the connection in `awaiting_body` ends (at + length) at or before the '
                                'new W: a body is read, and its command line written, before its bytes go to the host '
                                '(proxy.rs:583-600, 1048-1054).'),
    _g('previous_request_has_head', 'The connection\'s last request, if any, is past `line` (its head was parsed): '
                                    'requests are cut in order (proxy.rs:583-670).'),
    _g('request_bytes_read', 'R is above the end of the previous request\'s interval (0 for the first): the request '
                             'line was parsed from bytes the connection accepted.'),
    _g('query_as_host_reads', 'No query key repeats (Q5), `limit` and `after` when present are the host\'s integers '
                              '(R-308) and a descriptor page\'s limit (default 100) is within 1..=500.'),
    _g('relay_live', 'The request\'s or region\'s connection is `relaying`: connected and its relay not ended.'),
    _g('upload_open', 'The connection\'s upload region is `open`: no client_eof yet (no read after it, '
                      'proxy.rs:1039-1046).'),
    _g('upload_not_shut', 'The connection\'s upload region is not `shut`: nothing is written after the end of file '
                          'was passed on (proxy.rs:1117-1123).'),
    _g('client_open', 'The connection\'s client region is `open`: no response, body, event or body end is forwarded '
                      'after the client\'s full close (a write then fails, proxy.rs:1071-1082; R-600).'),
    _g('download_open', 'The connection\'s download region is not `shut`: nothing reaches the client after the host\'s '
                        'end of file was passed on (proxy.rs:1124-1136).'),
    _g('all_accepted_written', 'W equals R when the client\'s end of file is passed on (proxy.rs:1118).'),
    _g('client_not_gone', 'Not both the client\'s full close and its end of file were logged: a gone client gets no '
                          'shutdown (proxy.rs:1070, 1124).'),
    _g('upload_delivered_whole', 'At the relay\'s end R equals W and the end of the last request\'s interval, and no '
                                 'request is in `line`: every accepted byte is in a complete request written to the '
                                 'host (proxy.rs:955-959, 703-707; R-406).'),
    # proxy: a request
    _g('routes_to_command', 'Selector: the request is `POST /v1/commands`.'),
    _g('routes_elsewhere', 'Selector: the request is not `POST /v1/commands`.'),
    _g('head_before_upload_end', 'W is below at + length when the head is logged: bytes written before a request\'s '
                                 'head are never its own (R-601; proxy.rs:1048-1054 logs before it forwards).'),
    _g('body_page_has_range', 'A body page (GET /v1/artifacts/<id>) has its `Range` as [first, last].'),
    _g('command_body_read', 'R is at least at + length: the command line is written once the body was read to its '
                            'end (proxy.rs:583-595, 664).'),
    _g('command_id_one_name', 'A command_id already logged by this proxy carries the same name (R-304).'),
    _g('response_has_body', 'Selector: the status is not 204 or 304 and the method is not HEAD.'),
    _g('response_is_bodiless', 'Selector: the status is 204 or 304, or the method is HEAD: Framing::Empty '
                               '(proxy.rs:748-749).'),
    _g('head_of_line', 'The request has no response yet and every earlier request of its connection has a response in '
                       '`ended`: a response head goes to the front of the pending queue only (proxy.rs:1142-1170; '
                       'R-601).'),
    # proxy: a response
    _g('body_advances', 'The body offset is above the response\'s body bytes so far.'),
    _g('event_stream', 'The response is `sse`, status 200, on a GET /v1/events request.'),
    _g('event_follows_body', 'The connection\'s previous line is a body or event line of this response: events follow '
                             'the body line of the bytes that completed them (proxy.rs:815-837).'),
    _g('event_within_body', 'The events\' cumulative data bytes stay within the response\'s body bytes.'),
    _g('event_id_advances', 'The id is a decimal seq of at most I63 above the stream\'s previous event and its '
                            'request\'s `after`.'),
    _g('event_json', 'The event\'s data is JSON (`json` true, at least one data byte) and text_bytes <= data_bytes '
                     '(the host\'s events are JSON: crates/hoh-app/src/host/http.rs:1912-1922).'),
    _g('json_facts_from_body', 'Items and watermark are null unless the response is `json` and its body bytes can '
                               'carry them: at least 12 + max(0, 2 * items - 1) bytes for items, 15 for a watermark '
                               '(R-600; proxy.rs:853-869 parses only the forwarded body).'),
    _g('no_json_facts', 'Items and watermark are null: a bodiless response forwarded no byte.'),
    _g('follows_its_head', 'The connection\'s previous line is this response\'s head: an empty body ends at its head '
                           '(proxy.rs:780-782, 1157-1168).'),
    # driver: the run
    _g('same_clock_as_proxy', 'The driver\'s boot_id and time_ns equal the proxy log\'s begin.', cross=True),
    _g('follows_begin', 'The previous line is the begin line (Driver::new writes begin then plan, tui.rs:780-790).'),
    _g('proxy_named', 'The proxy line\'s (pid, start_time) equals the proxy log\'s begin identity.', cross=True),
    _g('proxy_begun_before', 'The driver\'s begin <= the proxy log\'s begin <= this line: the proxy writes begin then '
                             'its ready file (proxy.rs:270-282), the driver logs the proxy after reading it '
                             '(tui.rs:950-965; R-604).', cross=True),
    _g('follows_release', 'The previous line is the release line (tui.rs:841-842).'),
    _g('follows_its_phase', 'The previous line is the first phase line (tui.rs:842-843, 1029-1030).'),
    _g('no_connection_before_attach', 'No proxy accept is stamped before this line.', cross=True),
    _g('follows_chain_check', 'The previous line is a chain check: a check of the current expectation (the last '
                              'input, else the attach) whose own previous line is not a settle (a check right after a '
                              'settle closes an input or a phase; key and resize check the chain again right before '
                              'they act, tui.rs:1321-1341, 1358-1367).'),
    _g('previous_phase_closed', 'The current phase is `settled` and the line right after its settle is a check of the '
                                'current expectation (end_phase, tui.rs:921-926).'),
    _g('size_not_measured_before', 'The phase\'s size differs from every earlier phase\'s size.'),
    _g('run_attached', 'The run is `attached`: the TUI was spawned and the master not yet hung up (no chunk before '
                       'the attach or after the hangup; R-604).'),
    _g('read_not_after_parse', 'The out line\'s read_ns is at most its mono_ns.'),
    _g('offset_advances', 'The out line\'s offset is above the previous out line\'s.'),
    _g('follows_phase_close', 'The last line before this one that is not an S3-A line (enter, restore, lock_held, '
                              'lock_free) is a check of the current expectation and the line before that check is the '
                              'current phase\'s quiet settle: the plan ended (tui.rs:902-917, 764).'),
    _g('follows_hangup', 'The last line before this one that is not an S3-A line is the hangup (tui.rs:1406-1410).'),
    _g('follows_tui_exit', 'The last line before this one that is not an S3-A line is the tui_exit '
                           '(tui.rs:1409-1420).'),
    _g('no_chain_check_due', 'The previous line is not a chain check (a check not right after a settle): a chain '
                             'check is followed by its input or phase line only (tui.rs:1321-1341, 1358-1367).'),
    _g('exit_xor_signal', 'Exactly one of `exit` and `signal` is non-null (Rust ExitStatus: code xor signal, '
                          'tui.rs:1427-1441; R-604).'),
    _g('proxy_exit_clean', 'The proxy exited 0, no signal, not killed.'),
    _g('proxy_log_within_run', 'The proxy log\'s exit line is stamped at or before this line.', cross=True),
    _g('proxy_stopped_after_tui_exit', 'The proxy log\'s stop line is stamped at or after the run\'s tui_exit line: '
                                       'the driver signals the proxy after reaping the TUI (tui.rs:1409-1418; R-604).',
       cross=True),
    _g('three_processes', 'The driver, the registered TUI and the proxy are three distinct (pid, start_time).'),
    # driver: the attach
    _g('follows_attach', 'The previous line is the attach line (tui.rs:1030-1038).'),
    _g('status_seen', 'Selector: the outcome\'s status is `seen`.'),
    _g('status_late', 'Selector: the outcome\'s status is `late`.'),
    _g('status_premature', 'Selector: the outcome\'s status is `premature`.'),
    _g('outcome_follows_its_chunk', 'The previous line is a frame of the same owner and the hit frame (`of`) comes '
                                    'after the last out line: the outcome follows its chunk\'s frames '
                                    '(tui.rs:1145-1150, 1284-1293, 876-880).'),
    _g('hit_frame_of_first_phase', 'The hit frame belongs to the first phase.'),
    _g('first_screen_holds', 'The hit frame ended `show_cup`, its size is the first phase\'s, its editor row is `>` '
                             'and its cursor (rows - 2, 2) (screen.rs:355-380 Frame with an empty line).'),
    _g('read_at_or_after_attach', 'The hit chunk\'s read_ns is at or after the attach line.'),
    _g('settle_quiet', 'The settle\'s outcome is `quiet` (cap and eof stop the driver, tui.rs:1209-1222).'),
    _g('quiet_for_settle_ns', 'The settle line is at least plan.settle_ns after the previous line: no chunk for the '
                              'full window (tui.rs:1175-1193; R-603).'),
    _g('settle_ns_within_cap', 'plan.settle_ns is at most 5 s: a longer window always ends as a cap '
                               '(tui.rs:1175-1181, 1197-1199; R-603).'),
    _g('follows_attach_settle', 'The previous line is the attach\'s settle (tui.rs:843-845, 1046-1068).'),
    _g('published_is_child', 'The tui line\'s pid is the child line\'s pid (R-503).'),
    _g('follows_tui', 'The previous line is the tui line (tui.rs:845-852).'),
    _g('registered_is_published', 'The registered line\'s (unit, pid, start_time) equals the tui line\'s (R-509).'),
    _g('check_ok', 'The check\'s `ok` is true (a failed check stops the driver: O2, tui.rs:1236-1242).'),
    _g('is_current_expectation', 'The checked line is the current expectation: the run\'s last input, else the '
                                 'attach.'),
    # driver: a phase
    _g('key_not_resize', 'Selector: the input\'s key is not `resize`.'),
    _g('key_is_resize', 'Selector: the input\'s key is `resize`.'),
    _g('expectation_matches_key', 'A char, backspace, ctrl_j or enter input expects `> <line>` (printable ASCII); a '
                                  'page_up or page_down input expects `row <n>: <text>` (tui.rs:262-272, '
                                  'screen.rs:387-392).'),
    _g('is_current_phase', 'The phase is the run\'s last phase line.'),
    _g('follows_its_phase_line', 'The previous line is this phase\'s line: resize writes the phase then the input '
                                 '(tui.rs:1367-1372).'),
    _g('expects_phase_frame', 'The resize\'s expected is `frame <the phase\'s size>` (screen.rs:387-392).'),
    _g('frame_follows_chunk', 'The previous line is an out or a frame line: a chunk\'s frames follow its out line '
                              '(tui.rs:1075-1098).'),
    _g('frame_size_is_phase_size', 'The frame\'s size is its owner\'s phase\'s size: the screen takes the new size '
                                   'before any frame of the resize (tui.rs:1372-1374).'),
    _g('cursor_within_size', 'The cursor row is at most rows - 1 and its column at most cols - 1 at a show_cup end, '
                             'cols at a hide end (a CUP clamps, vt100-0.18.1 grid.rs:177-185, 911-921; '
                             'screen.rs:82-87).'),
    _g('no_input_awaiting', 'No input of the run is `awaiting`: frames are the awaiting input\'s, else the phase\'s '
                            '(tui.rs:1086-1088).'),
    _g('inputs_resolved', 'Every input of the phase is `seen` or `checked`: no outcome pending and every late or '
                          'timed-out input settled and checked (R-603).'),
    _g('attach_registered', 'The attach is `registered` or `checked`.'),
    _g('phase_close_checked', 'The line right after the phase\'s settle is a check of the expectation current then.'),
    # driver: an input
    _g('hit_predicate_holds', 'The hit frame ended `show_cup` and its logged facts satisfy the input\'s predicate '
                              '(screen.rs:355-380): an editor key\'s editor row equals `expected` without trailing '
                              'blanks and its cursor is (rows - 2, min(len(expected), cols - 1)); a resize\'s frame '
                              'has the expected size, editor `>` and cursor (rows - 2, 2) (a size starts with an '
                              'empty draft, tui.rs:383-385); a page key\'s editor row and cursor are those of the '
                              'run\'s current draft line (R-602).'),
    _g('read_at_or_after_start', 'The hit chunk\'s read_ns is at or after the input line.'),
    _g('visible_within_bound', 'The hit frame is stamped at most plan.bound_ns after the input line.'),
    _g('visible_after_bound', 'The hit frame is stamped more than plan.bound_ns after the input line.'),
    _g('timeout_after_bound', 'The timeout is stamped at least plan.bound_ns after the input line (wait returns at '
                              'its deadline, tui.rs:1101-1110, 1145-1171).'),
    _g('follows_own_settle', 'The previous line is this input\'s settle (after, tui.rs:1308-1310).'),
    # end guards (on an instance at the terminator)
    _g('upload_delivered', 'A host_write after the request\'s head reached the end of its interval (its upload '
                           'completion is set).'),
    # driver: S3-A (reserved, no write point at AT)
    _g('enter_of_current_phase', 'The Enter names the run\'s current phase (R-604).'),
    _g('after_enter_before_hangup', 'The restore follows the Enter and the run is still `attached`.'),
)
GUARDS = {g.name: g for g in GUARD_LIST}

# -- effects ---------------------------------------------------------------------------------------------------------
EFFECT_LIST = (
    Effect('refuse', 'OBSERVATION_INVALID naming the line\'s seq, machine, state, kind and the row\'s note.'),
    # proxy
    Effect('begin_proxy', 'Record the proxy\'s identity (pid, start_time) and clock (boot_id, time_ns).'),
    Effect('open_connection', 'Open the connection (R = W = 0, no request) and its upload, download and client '
                              'regions, keyed by the accept seq.'),
    Effect('connect', 'Record the connection as connected.'),
    Effect('advance_read', 'R := offset.'),
    Effect('advance_write', 'W := offset; every request of the connection whose interval end <= W and that has no '
                            'upload completion yet gets this line\'s mono_ns as its upload completion.'),
    Effect('open_request', 'Open a request (its line, start = mono_ns, at = the end of the previous request\'s '
                           'interval, method, path, query) keyed by the request seq, last in the connection\'s order.'),
    Effect('set_interval', 'Record length and range: the request owns [at, at + length) and joins the pending queue.'),
    Effect('record_command', 'Record the command\'s (name, command_id).'),
    Effect('open_response', 'Open the response (head = mono_ns, status, media, body bytes 0) keyed by the response '
                            'seq; the request\'s response is it.'),
    Effect('advance_body', 'The response\'s body bytes := offset.'),
    Effect('record_event', 'Add data_bytes to the stream\'s data, record the event (its request, id, text_bytes).'),
    Effect('end_response', 'Record the body\'s end (mono_ns), items and watermark; the request ends here (P4, ended by '
                           'body); the next pending request is at the head of the line.'),
    Effect('record_client_eof', 'Record the client\'s end of file.'),
    Effect('record_host_shut', 'Record the end of file passed on to the host.'),
    Effect('record_host_eof', 'Record the host\'s end of file.'),
    Effect('record_client_shut', 'Record the host\'s end of file passed on to the client: a P4 end (host_close) for '
                                 'every request of the connection without a body end.'),
    Effect('record_client_close', 'Record the client\'s full close: a P4 end (client_close) for every request of the '
                                  'connection without a body end.'),
    Effect('end_relay', 'Record the relay\'s end: a P4 end (relay_end, or proxy_stop after the stop) for every request '
                        'of the connection without a body end.'),
    Effect('stop_proxy', 'Record the stop\'s seq and instant.'),
    Effect('swap_back', 'Record the names exchanged back.'),
    Effect('exit_proxy', 'Close the proxy log; the model\'s requests and events are read from the instances.'),
    # driver
    Effect('begin_run', 'Record the driver\'s identity and clock.'),
    Effect('record_plan', 'Record bound_ns and settle_ns.'),
    Effect('record_proxy', 'Record the proxy\'s identity as the driver started it.'),
    Effect('release', 'Record the release.'),
    Effect('open_first_phase', 'Open the first phase (its size) as the current phase.'),
    Effect('open_later_phase', 'Open a later phase (its size) as the current phase.'),
    Effect('open_attach', 'Open the attach (start = mono_ns) as the current expectation; the run reads chunks from '
                          'here.'),
    Effect('record_child', 'Record the spawned child\'s pid.'),
    Effect('record_chunk', 'Record the chunk (read_ns, offset) as the last out line.'),
    Effect('record_frame', 'Record the frame with its index over the whole round (R-504) and its chunk.'),
    Effect('record_first_screen', 'Record the first screen (the hit frame, its chunk\'s read).'),
    Effect('record_attach_settle', 'Record the attach\'s stable time: the last out or frame line before the settle.'),
    Effect('publish', 'Record the published TUI (unit, pid, start_time).'),
    Effect('register', 'Record the registered TUI: the run\'s renderer.'),
    Effect('open_input', 'Open the input (start = mono_ns, key, expected, single_line, its id <size>/<k>) as sent and '
                         'as the current expectation.'),
    Effect('record_hit', 'Record the hit (frame, visible time, chunk read): the input is a pending sample.'),
    Effect('record_late', 'Record the late hit: the input is sent, not a sample.'),
    Effect('record_timeout', 'Record the timeout: the input is sent, not a sample.'),
    Effect('record_settle', 'Record the settle (its quiet instant).'),
    Effect('confirm_if_single_line', 'When the checked line is the attach or a single_line input, every pending '
                                     'sample is confirmed (O2; a multi-line draft\'s check confirms nothing).'),
    Effect('hang_up', 'Record the hangup: no chunk is read after it.'),
    Effect('record_tui_exit', 'Record the TUI\'s exit instant.'),
    Effect('record_proxy_exit', 'Record the proxy\'s reaping.'),
    Effect('exit_run', 'Close the driver log; sent ids and confirmed samples are read from the instances.'),
    Effect('record_enter', 'Record the Enter (S3-A).'),
    Effect('record_restore', 'Record the restore (S3-A).'),
    Effect('record_lock_held', 'Record the lock window\'s start (S3-A).'),
    Effect('record_lock_free', 'Record the lock window\'s end (S3-A).'),
)
EFFECTS = {e.name: e for e in EFFECT_LIST}

# -- machines --------------------------------------------------------------------------------------------------------
MACHINE_LIST = (
    Machine('proxy', 'proxy', ('init', 'listening', 'stopping', 'restored', 'exited'), 'init', True, ('exited',), (),
            'The proxy process: begin, accepts until the stop, the names exchanged back, exit (proxy.rs:229-345).'),
    Machine('connection', 'proxy', ('accepted', 'relaying', 'ended'), 'accepted', False, ('ended',), (),
            'One client connection (its accept seq): connect, byte offsets R (accepted) and W (written to the host), '
            'requests cut in order, the relay\'s end (proxy.rs:938-1140).'),
    Machine('upload', 'proxy', ('open', 'eof', 'shut'), 'open', False, ('open', 'eof', 'shut'), (),
            'The client-to-host direction of a connection: the client\'s end of file, then passed on to the host.'),
    Machine('download', 'proxy', ('open', 'eof', 'shut'), 'open', False, ('open', 'eof', 'shut'), (),
            'The host-to-client direction: the host\'s end of file, then passed on to the client.'),
    Machine('client', 'proxy', ('open', 'closed'), 'open', False, ('open', 'closed'), (),
            'The client\'s full close (hang-up or a failed read or write), logged once (proxy.rs:965-971).'),
    Machine('request', 'proxy', ('line', 'awaiting_body', 'uploading'), 'line', False, ('uploading',),
            ('upload_delivered',),
            'One request (its request seq): its line, its head (the interval [at, at + length) of the connection\'s '
            'bytes), a command\'s body read to its end, its upload delivered to the host.'),
    Machine('response', 'proxy', ('open', 'bodiless', 'ended'), 'open', False, ('open', 'ended'), (),
            'One response head forwarded whole (its response seq): its body, SSE events and body end while open; '
            'open at the terminator only when cut (the client\'s close, the host\'s end passed on, the stop).'),
    Machine('run', 'driver', ('init', 'begun', 'planned', 'proxy_ready', 'released', 'first_phase', 'attached',
                              'hung_up', 'tui_reaped', 'proxy_reaped', 'exited'), 'init', True, ('exited',), (),
            'The driver process: begin, plan, the proxy ready, the release, the first phase and the attach, chunks '
            'while attached, then hangup, TUI reaped, proxy stopped and reaped, exit (tui.rs:727-766, 1388-1421).'),
    Machine('attach', 'driver', ('spawning', 'spawned', 'first_screen', 'stable', 'published', 'registered',
                                 'checked'), 'spawning', False, ('checked',), (),
            'The attach (its attach seq): the child, the first screen, its quiet settle, the TUI published and '
            'registered, then checked as the first expectation (tui.rs:868-895, 1046-1069).'),
    Machine('phase', 'driver', ('open', 'awaiting_resize', 'settled'), 'open', False, ('settled',),
            ('phase_close_checked',),
            'A size\'s phase (its phase seq): the first opens open, a later one awaits its resize first; its frames '
            'when no input awaits, its inputs, its quiet settle followed by the chain check (tui.rs:902-926).'),
    Machine('input', 'driver', ('awaiting', 'seen', 'late', 'timed_out', 'settled', 'checked'), 'awaiting', False,
            ('checked',), (),
            'One input (its input seq): sent, its frames, hit (seen or late) or timeout, the settle a late or '
            'timed-out input owes, the check it owes (tui.rs:1284-1385).'),
    Machine('detach', 'driver', ('idle', 'entered', 'restored'), 'idle', True, ('idle', 'restored'), (),
            'S3-A (reserved: no write point at the spec commit): the detach\'s Enter and the TUI\'s restore.'),
    Machine('lock', 'driver', ('idle', 'held', 'free'), 'idle', True, ('idle', 'free'), (),
            'S3-A (reserved: no write point at the spec commit): the host\'s write lock seen held, then free.'),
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
    _r('driver', 'enter', ('phase',), 'detach', 'one'),
    _r('driver', 'restore', ('child', 'attach'), 'detach', 'one'),
    _r('driver', 'lock_held', ('begin',), 'lock', 'one'),
    _r('driver', 'lock_free', ('lock_held',), 'lock', 'one'),
)

# -- rows ------------------------------------------------------------------------------------------------------------
P, T = 'proxy.rs', 'tui.rs'


def _row(machine, state, kind, guards, nxt, effect, writes, via=(), opens=(), note=''):
    return Row(machine, state, kind, tuple(guards), nxt, effect, writes, tuple(via), tuple(opens), note)


def _refuse(machine, kind, writes, via, note):
    return _row(machine, ANY, kind, (), None, 'refuse', writes, via, note=note)


LIVE = ('relay_live',)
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
    _row('connection', 'relaying', 'client_read', ('read_advances', 'upload_open'), 'relaying', 'advance_read',
         f'{P}:1048', (f'{P}:1039-1055',)),
    _row('connection', 'relaying', 'host_write', ('write_within_read', 'upload_not_shut', 'command_bodies_logged'),
         'relaying', 'advance_write', f'{P}:1105', (f'{P}:1098-1112',)),
    _row('connection', 'relaying', 'request',
         ('previous_request_has_head', 'request_bytes_read', 'upload_open', 'client_open', 'download_open',
          'query_as_host_reads'),
         'relaying', 'open_request', f'{P}:607', (f'{P}:1053 -> 583-611',), opens=(('request', 'line'),)),
    _refuse('connection', 'stray', f'{P}:1150', (f'{P}:1076 -> 1142-1155',),
            'host bytes with no request waiting'),
    _refuse('connection', 'invalid', f'{P}:622', (f'{P}:1053 -> 618-628',),
            'a request head the proxy could not parse (before its request line)'),
    _row('connection', 'relaying', 'relay_end', ('upload_delivered_whole',), 'ended', 'end_relay', f'{P}:961',
         (f'{P}:952-961',)),
    # ---- proxy: the regions --------------------------------------------------------------------------------------
    _row('upload', 'open', 'client_eof', LIVE, 'eof', 'record_client_eof', f'{P}:1044', (f'{P}:1039-1046',)),
    _row('upload', 'eof', 'host_shut', LIVE + ('all_accepted_written',), 'shut', 'record_host_shut', f'{P}:1122',
         (f'{P}:1117-1123',)),
    _row('download', 'open', 'host_eof', LIVE, 'eof', 'record_host_eof', f'{P}:1089', (f'{P}:1084-1094',)),
    _row('download', 'eof', 'client_shut', LIVE + ('client_not_gone',), 'shut', 'record_client_shut', f'{P}:1135',
         (f'{P}:1124-1136',)),
    _row('client', 'open', 'client_close', LIVE, 'closed', 'record_client_close', f'{P}:968',
         (f'{P}:1058 (read error), 1067 (hang-up), 1079 (write error) -> 965-971',)),
    # ---- proxy: a request ----------------------------------------------------------------------------------------
    _row('request', 'line', 'request_head',
         ('routes_elsewhere', 'relay_live', 'head_before_upload_end', 'body_page_has_range'),
         'uploading', 'set_interval', f'{P}:645', (f'{P}:1053 -> 630-669',)),
    _row('request', 'line', 'request_head', ('routes_to_command', 'relay_live', 'head_before_upload_end'),
         'awaiting_body', 'set_interval', f'{P}:645', (f'{P}:1053 -> 630-669',)),
    _row('request', 'awaiting_body', 'command', ('relay_live', 'command_body_read', 'command_id_one_name'),
         'uploading', 'record_command', f'{P}:686', (f'{P}:594, 664 -> 676-691',)),
    _refuse('request', 'invalid', f'{P}:622', (f'{P}:618-628',), 'a request head the proxy could not parse'),
    _refuse('request', 'invalid', f'{P}:651', (f'{P}:650-655',), 'a Range that is not bytes=first-last'),
    _refuse('request', 'invalid', f'{P}:693', (f'{P}:692-697',), 'a command body without kind and command_id'),
    _refuse('request', 'invalid', f'{P}:731', (f'{P}:727-735',), 'a response head the proxy could not parse'),
    *[_row('request', state, 'response', (sel, 'relay_live', 'head_of_line', 'client_open', 'download_open'), state,
           'open_response', f'{P}:770', (f'{P}:1076 -> 1157 -> 713-786', 'early response: before its upload or '
                                         'command body ended (R-410)'),
           opens=(('response', 'open' if sel == 'response_has_body' else 'bodiless'),))
      for state in ('awaiting_body', 'uploading') for sel in ('response_has_body', 'response_is_bodiless')],
    # ---- proxy: a response ---------------------------------------------------------------------------------------
    _row('response', 'open', 'body', LIVE + ('body_advances', 'client_open', 'download_open'), 'open',
         'advance_body', f'{P}:819', (f'{P}:720 -> 788-822',)),
    _row('response', 'open', 'event',
         LIVE + ('event_stream', 'event_follows_body', 'event_within_body', 'event_id_advances', 'event_json',
                 'client_open', 'download_open'),
         'open', 'record_event', f'{P}:831', (f'{P}:720 -> 826-837',)),
    _row('response', 'open', 'body_end', LIVE + ('client_open', 'download_open', 'json_facts_from_body'), 'ended',
         'end_response', f'{P}:865',
         (f'{P}:1165 (framed end), 1130 (close-framed end at the host\'s EOF) -> 853-869',)),
    _row('response', 'bodiless', 'body_end', LIVE + ('follows_its_head', 'client_open', 'no_json_facts'), 'ended',
         'end_response', f'{P}:865', (f'{P}:780-782 -> 1157-1165 -> 853-869',)),
    _refuse('response', 'invalid', f'{P}:800', (f'{P}:797-804',), 'chunk framing the proxy could not read'),
    _refuse('response', 'invalid', f'{P}:840', (f'{P}:839-844',), 'an SSE stream that does not decode'),
    # ---- driver: the run -----------------------------------------------------------------------------------------
    _row('run', 'init', 'begin', ('same_clock_as_proxy',), 'begun', 'begin_run', f'{T}:780', (f'{T}:739 -> 770-785',)),
    _row('run', 'begun', 'plan', ('follows_begin',), 'planned', 'record_plan', f'{T}:786', (f'{T}:786-790',)),
    _row('run', 'planned', 'proxy', ('proxy_named', 'proxy_begun_before'), 'proxy_ready', 'record_proxy', f'{T}:957',
         (f'{T}:829 -> 928-965',)),
    _row('run', 'proxy_ready', 'release', (), 'released', 'release', f'{T}:841', (f'{T}:835-841',)),
    _row('run', 'released', 'phase', ('follows_release',), 'first_phase', 'open_first_phase', f'{T}:860',
         (f'{T}:842 -> 857-865',), opens=(('phase', 'open'),)),
    _row('run', 'first_phase', 'attach', ('follows_its_phase', 'no_connection_before_attach'), 'attached',
         'open_attach', f'{T}:1030', (f'{T}:843 -> 992-1033',), opens=(('attach', 'spawning'),)),
    _row('run', 'attached', 'out', ('no_chain_check_due', 'read_not_after_parse', 'offset_advances'), 'attached',
         'record_chunk', f'{T}:1084', (f'{T}:1125 (drain), 1147 (wait), 1184 (settle) -> 1075-1086',)),
    _row('run', 'attached', 'phase',
         ('follows_chain_check', 'previous_phase_closed', 'size_not_measured_before'), 'attached',
         'open_later_phase', f'{T}:860', (f'{T}:908 -> 1356-1367 -> 857-865',), opens=(('phase', 'awaiting_resize'),)),
    _row('run', 'attached', 'hangup', ('follows_phase_close',), 'hung_up', 'hang_up', f'{T}:1406',
         (f'{T}:764 -> 1388-1406',)),
    _row('run', 'hung_up', 'tui_exit', ('follows_hangup', 'exit_xor_signal'), 'tui_reaped', 'record_tui_exit',
         f'{T}:1409', (f'{T}:1407-1410',)),
    _row('run', 'tui_reaped', 'proxy_exit',
         ('follows_tui_exit', 'exit_xor_signal', 'proxy_exit_clean', 'proxy_log_within_run',
          'proxy_stopped_after_tui_exit'),
         'proxy_reaped', 'record_proxy_exit', f'{T}:1419', (f'{T}:1411-1420',)),
    _row('run', 'proxy_reaped', 'exit', ('exit_status_zero', 'three_processes'), 'exited', 'exit_run', f'{T}:765',
         (f'{T}:764-766',)),
    _refuse('run', 'stop', f'{T}:756', (f'{T}:744-762',),
            'the driver stopped before its plan\'s end (signal, a required input, an invalid chain, an error)'),
    # ---- driver: the attach --------------------------------------------------------------------------------------
    _row('attach', 'spawning', 'child', ('follows_attach',), 'spawned', 'record_child', f'{T}:1037',
         (f'{T}:1034-1040',)),
    _row('attach', 'spawned', 'outcome',
         ('status_seen', 'outcome_follows_its_chunk', 'hit_frame_of_first_phase', 'first_screen_holds',
          'read_at_or_after_attach'),
         'first_screen', 'record_first_screen', f'{T}:879', (f'{T}:844 -> 868-880',)),
    _row('attach', 'first_screen', 'settle',
         ('settle_quiet', 'quiet_for_settle_ns', 'settle_ns_within_cap'), 'stable', 'record_attach_settle',
         f'{T}:1205', (f'{T}:886 -> 1197-1206',)),
    _row('attach', 'stable', 'tui', ('follows_attach_settle', 'published_is_child'), 'published', 'publish',
         f'{T}:1063', (f'{T}:845 -> 1046-1068',)),
    _row('attach', 'published', 'registered', ('follows_tui', 'registered_is_published'), 'registered', 'register',
         f'{T}:852', (f'{T}:846-852',)),
    _row('attach', 'registered', 'check', ('check_ok', 'is_current_expectation', 'no_chain_check_due'), 'checked',
         'confirm_if_single_line', f'{T}:1232',
         (f'{T}:1322 (first key), 925 (end of a first phase without inputs) -> 1226-1233',)),
    _row('attach', 'checked', 'check', ('check_ok', 'is_current_expectation', 'no_chain_check_due'), 'checked',
         'confirm_if_single_line', f'{T}:1232',
         (f'{T}:1359 (the resize after an input-less first phase) -> 1226-1233',)),
    # ---- driver: a phase -----------------------------------------------------------------------------------------
    _row('phase', 'open', 'frame',
         ('frame_follows_chunk', 'run_attached', 'frame_size_is_phase_size', 'cursor_within_size',
          'is_current_phase', 'no_input_awaiting'),
         'open', 'record_frame', f'{T}:1089',
         (f'{T}:1125 (drain), 1147 (first screen), 1184 (settle) -> 1086-1097',)),
    _row('phase', 'open', 'input',
         ('key_not_resize', 'follows_chain_check', 'is_current_phase', 'expectation_matches_key'),
         'open', 'open_input', f'{T}:1274', (f'{T}:912 -> 1319-1341 -> 1273-1281',), opens=(('input', 'awaiting'),)),
    _row('phase', 'awaiting_resize', 'input', ('key_is_resize', 'follows_its_phase_line', 'expects_phase_frame'),
         'open', 'open_input', f'{T}:1274', (f'{T}:908 -> 1356-1372 -> 1273-1281',), opens=(('input', 'awaiting'),)),
    _row('phase', 'open', 'settle',
         ('no_chain_check_due', 'settle_quiet', 'quiet_for_settle_ns', 'settle_ns_within_cap', 'is_current_phase',
          'inputs_resolved', 'attach_registered'),
         'settled', 'record_settle', f'{T}:1205', (f'{T}:915 -> 921-924 -> 1211-1213 -> 1197-1206',)),
    _row('phase', 'settled', 'frame',
         ('frame_follows_chunk', 'run_attached', 'frame_size_is_phase_size', 'cursor_within_size',
          'is_current_phase', 'no_input_awaiting', 'phase_close_checked'),
         'settled', 'record_frame', f'{T}:1089', (f'{T}:1358 (the next size\'s drain) -> 1123-1126 -> 1086-1097',)),
    # ---- driver: an input ----------------------------------------------------------------------------------------
    _row('input', 'awaiting', 'frame',
         ('frame_follows_chunk', 'run_attached', 'frame_size_is_phase_size', 'cursor_within_size'),
         'awaiting', 'record_frame', f'{T}:1089', (f'{T}:1285 -> 1145-1147 -> 1086-1097',)),
    _row('input', 'awaiting', 'outcome',
         ('status_seen', 'outcome_follows_its_chunk', 'hit_predicate_holds', 'read_at_or_after_start',
          'visible_within_bound'),
         'seen', 'record_hit', f'{T}:1289', (f'{T}:1343, 1375 -> 1284-1290',)),
    _row('input', 'awaiting', 'outcome',
         ('status_late', 'outcome_follows_its_chunk', 'hit_predicate_holds', 'read_at_or_after_start',
          'visible_after_bound'),
         'late', 'record_late', f'{T}:1289', (f'{T}:1343, 1375 -> 1284-1290',)),
    _row('input', 'awaiting', 'outcome', ('status_premature',), None, 'refuse', f'{T}:1289',
         (f'{T}:1284-1290, then 1302-1306',),
         note='the expected state was on screen from bytes read before the input: the driver stops'),
    _row('input', 'awaiting', 'timeout', ('timeout_after_bound',), 'timed_out', 'record_timeout', f'{T}:1292',
         (f'{T}:1343, 1375 -> 1284-1293',)),
    *[_row('input', state, 'settle', ('settle_quiet', 'quiet_for_settle_ns', 'settle_ns_within_cap'), 'settled',
           'record_settle', f'{T}:1205', (f'{T}:1309 -> 1211-1213 -> 1197-1206',))
      for state in ('late', 'timed_out')],
    _row('input', 'settled', 'check', ('check_ok', 'follows_own_settle'), 'checked', 'confirm_if_single_line',
         f'{T}:1232', (f'{T}:1310 -> 1226-1233',)),
    _row('input', 'seen', 'check', ('check_ok', 'is_current_expectation', 'no_chain_check_due'), 'checked',
         'confirm_if_single_line', f'{T}:1232',
         (f'{T}:1322 (next key), 1359 (next resize), 925 (end of its phase) -> 1226-1233',)),
    _row('input', 'checked', 'check', ('check_ok', 'is_current_expectation', 'no_chain_check_due'), 'checked',
         'confirm_if_single_line', f'{T}:1232', (f'{T}:1322, 1359, 925 (the chain check after its own) -> 1226-1233',)),
    # ---- driver: S3-A (reserved kinds, no write point at AT) -------------------------------------------------------
    _row('detach', 'idle', 'enter', ('enter_of_current_phase', 'run_attached'), 'entered', 'record_enter', None,
         note='S3-A: no write point at the spec commit; provisional until S3-A\'s spec'),
    _row('detach', 'entered', 'restore', ('after_enter_before_hangup',), 'restored', 'record_restore', None,
         note='S3-A: no write point at the spec commit; provisional until S3-A\'s spec'),
    _row('lock', 'idle', 'lock_held', ('run_attached',), 'held', 'record_lock_held', None,
         note='S3-A: no write point at the spec commit; provisional until S3-A\'s spec'),
    _row('lock', 'held', 'lock_free', (), 'free', 'record_lock_free', None,
         note='S3-A: no write point at the spec commit; provisional until S3-A\'s spec'),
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
    WritePoint(f'{T}:765', 'exit', (('run', 'proxy_reaped'),), 'last line (also after a stop: refused there)'),
    WritePoint(f'{T}:780', 'begin', (('run', 'init'),), 'Driver::new'),
    WritePoint(f'{T}:786', 'plan', (('run', 'begun'),), 'Driver::new'),
    WritePoint(f'{T}:841', 'release', (('run', 'proxy_ready'),), 'body, after D/release'),
    WritePoint(f'{T}:852', 'registered', (('attach', 'published'),), 'body, after D/tui-registered.json'),
    WritePoint(f'{T}:860', 'phase', (('run', 'released'), ('run', 'attached')),
               'the first size (842), a resize (1367)'),
    WritePoint(f'{T}:879', 'outcome', (('attach', 'spawned'),), 'first_screen: seen only'),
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
    (f'{T}:1419', 'run', 'hung_up'): _AFTER_STOP + ' (no TUI was spawned)',
}

# Producer-possible sequences that a row's guard refuses (default deny inside a row), each explained.
GUARD_REFUSES = (
    (f'{P}:865 via 1130', 'client_open on body_end',
     'the close-framed end at the host\'s EOF while the client\'s full close is logged and its end of file not yet '
     'read: no byte reached the client and the request already ended at the close (P4): refused (conservative: '
     'OBSERVATION_INVALID, never an end after the close, R-600)'),
    (f'{P}:607', 'client_open, download_open on request',
     'a request line read from bytes still in the socket after the client\'s full close or after the host\'s end '
     'was passed on can get no response: refused (conservative)'),
    (f'{P}:961', 'upload_delivered_whole',
     'an upload not delivered whole at the relay\'s end (the stop, a host error, a client gone with bytes unwritten): '
     'the proxy counts it truncated and exits 1 (proxy.rs:955-959, 333-336), refused here at its seq'),
    (f'{P}:328', 'all_relays_ended',
     'a relay not joined within the stop bound: the proxy exits 1 (proxy.rs:318-325, 333-336), refused here'),
    (f'{T}:1232', 'check_ok', 'O2: a failed check stops the driver'),
    (f'{T}:1205', 'settle_quiet', 'a cap or eof settle stops the driver'),
    (f'{T}:860', 'size_not_measured_before',
     'the producer refuses only consecutive equal sizes (tui.rs:330-335); the judge counts one phase per size'),
    (f'{P}:831, 607', 'event_stream, event_json, query_as_host_reads',
     'stricter than the proxy, which logs what it forwards: the host serves no other (R-308, Q5, http.rs:1912-1922)'),
    (f'{T}:1419, {P}:337, {T}:765', 'proxy_exit_clean, exit_status_zero',
     'a non-zero exit is the producer\'s own statement that its evidence is incomplete'),
)

S3A_RESERVED = ('enter', 'restore', 'lock_held', 'lock_free')   # GRAMMAR kinds S3-A writes: rows without a write point


def rows_of(machine: str, state: str, kind: str) -> tuple:
    """The rows for (machine, state, kind), with the ANY rows of the kind last; empty: no row (deny)."""
    exact = tuple(r for r in ROW_LIST if (r.machine, r.state, r.kind) == (machine, state, kind))
    return exact + tuple(r for r in ROW_LIST if (r.machine, r.state, r.kind) == (machine, ANY, kind))


def routes_of(producer: str, kind: str) -> tuple:
    return tuple(r for r in ROUTE_LIST if (r.producer, r.kind) == (producer, kind))


def conformance() -> tuple:
    """The conformance table: per write point and each (machine, state) it can be in, the indices of the rows that
    place its line there (rows of that kind citing this write point), else 'NO_ROW' when NO_ROW explains the pair,
    else 'MISSING'; then the rows citing no write point (S3-A's reserved kinds) and the rows citing an undeclared
    one."""
    points = []
    for w in WRITE_POINTS:
        cells = []
        for machine, state in w.states:
            idx = tuple(ROW_LIST.index(r) for r in rows_of(machine, state, w.kind) if r.writes == w.at)
            cells.append((machine, state, idx or ('NO_ROW' if (w.at, machine, state) in NO_ROW else 'MISSING')))
        points.append((w.at, w.kind, tuple(cells)))
    declared = {w.at for w in WRITE_POINTS}
    unwritten = tuple(i for i, r in enumerate(ROW_LIST) if r.writes is None)
    undeclared = tuple(i for i, r in enumerate(ROW_LIST) if r.writes is not None and r.writes not in declared)
    return tuple(points), unwritten, undeclared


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
    out += ['', '| # | 机器 | 状态 | 种类 | 守卫 | 下一状态 | 效果 | 打开 | 写入点 | 经由 |',
            '| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |']
    for i, r in enumerate(ROW_LIST):
        opens = ', '.join(f'{m}:{s}' for m, s in r.opens) or '—'
        nxt = r.next if r.next is not None else '拒绝'
        via = _cell('; '.join(r.via) + (' — ' + r.note if r.note else ''))
        out.append(f'| {i} | `{r.machine}` | {r.state} | `{r.kind}` | {", ".join(r.guards) or "—"} | {nxt} | '
                   f'{r.effect} | {opens} | {r.writes or "（无：S3-A）"} | {via} |')
    out += ['', '| 守卫 | 跨日志 | 契约 |', '| --- | --- | --- |']
    for g in GUARD_LIST:
        out.append(f'| `{g.name}` | {"是" if g.cross else ""} | {_cell(g.contract)} |')
    out += ['', '| 效果 | 契约 |', '| --- | --- |']
    for e in EFFECT_LIST:
        out.append(f'| `{e.name}` | {_cell(e.contract)} |')
    points, unwritten, undeclared = conformance()
    out += ['', '| 写入点 | 种类 | 该处可能的（机器, 状态） → 行 | 上下文 |', '| --- | --- | --- | --- |']
    for w, (_, _, cells) in zip(WRITE_POINTS, points):
        placed = ', '.join(f'{m}:{s} → {" ".join(f"#{i}" for i in idx) if isinstance(idx, tuple) else idx}'
                           for m, s, idx in cells)
        out.append(f'| {w.at} | `{w.kind}` | {placed} | {_cell(w.context)} |')
    out += ['', f'无写入点的行：{", ".join(f"#{i} `{ROW_LIST[i].kind}`" for i in unwritten) or "无"}'
                f'（S3-A 保留的种类 {", ".join(S3A_RESERVED)}）；引用未声明写入点的行：'
                f'{", ".join(f"#{i}" for i in undeclared) or "无"}。']
    out += ['', '| 写入点 | 无行的（机器, 状态） | 说明 |', '| --- | --- | --- |']
    for (at, machine, state), why in NO_ROW.items():
        out.append(f'| {at} | {machine}:{state} | {_cell(why)} |')
    out += ['', '| 写入点 | 拒绝的守卫 | 说明 |', '| --- | --- | --- |']
    for at, what, why in GUARD_REFUSES:
        out.append(f'| {at} | {_cell(what)} | {_cell(why)} |')
    return '\n'.join(out) + '\n'
