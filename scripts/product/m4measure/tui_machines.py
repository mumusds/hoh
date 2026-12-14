"""The driver's state machines as default-deny transition tables (M4-T10 S2-B; DC-T10S2B-OBS r5 M1, phase A revision
3: the specification, reviewed before an interpreter runs it; design rounds 1 and 2 applied).

r6 phase A (DC-T10S2B-OBS r6 R6, Amendment 2): the proxy's machines, routes, rows, groups, encoders, new fields and
write points are gone: the proxy's journal is re-executed from its recorded calls (`m4_measure replay`) instead of
checked against a table, so a defect of the proxy's control flow is a replay divergence or a B4 relation, never a
table row (scripts/product/m4measure/proxy_checks.py, crates/hoh-app/tests/m4measure_replay.rs). The driver's table
stays until phase B gives the driver its Env. Its cross-log guards read the proxy's replayed journal.

The driver (`m4_measure tui`, D/driver.jsonl) writes its log by small state machines. This module declares them as
DATA, written down from the driver's code (citations: the r6 phase A tree, tui.rs shifted by B8's proxy arguments), for
the driver as phase B leaves it (FIELD_CHANGES, NEW_KINDS, PRODUCER_CHANGES):

- MACHINES: each machine's states, its initial state, whether it has one instance per log (`single`) or one per line
  that opens it, the states allowed at the producer's terminator (`ends`) and the guards that must hold there.
- ROUTES: how a line addresses its machine instance: the kinds walked through `of` from the line (`path`), the machine,
  and the instance (`last`: the line at the end of the path; `one`: the machine's only instance).
- ROWS: per (machine, state, kind) the rows: named guards (all must hold), the next state (None: the row refuses: the
  producer can write this line, the evidence is then incomplete), a named effect, the instances the row opens (keyed by
  the line's seq), and the producer code that writes that kind in that state (`writes`: the write point, `also`: the
  further write points a merged refusing row covers; `via`: the call sites that put it in that state). Allowed rows of
  one (machine, state, kind) differ by their first guard (the selector). DENIED_KINDS: grammar kinds with no row at all.
- GROUPS (S1): every producer call path that writes more than one line without returning to its poll or read loop is
  an ATOMIC group: its ordered members (kinds, a field filter, a selector, and `when`: must, opt, or a due guard: the
  member is written there exactly when that guard holds), its scope (the connection's lines, or the whole log) and the
  producer lines. After a group's first line the next line of its scope must continue the group (a later member, or the
  same member when it repeats) until it closes; it closes only when no `must` member and no due member whose guard holds
  remains; a cyclic group (the relay's round) then opens its next instance (every earlier member opt or due-not-holding).
  A line that continues no instance and opens none is refused when it is a `bound` member's line (written only inside
  its group) or a due member's line whose guard does not hold (written there only when it holds). PATHS lists every
  multi-write call path with its group, or the poll / read / thread boundary (cited) that separates its writes.
- ENCODERS (S2): one pure function per artifact mirrors the producer's grammar or writer (the screen's CSI sequences)
  and returns its minimal byte count; every size guard names the encoders it calls (`calls`).
  CROSS_CHECKS: the phase B tests that hold each encoder against the producer's own parser or writer.
- GUARDS and EFFECTS: named stubs, each with a one-sentence contract precise enough to implement; calling one raises
  NotImplementedError (phase B binds them). Every guard but a selector is the sole target of a desk-check negative or
  carries a checkable argument why no single-fact mutation reaches it alone (desk evidence, not this module).
- READS (R-761): per (producer, kind, field) of every new logged fact, the guards, effects and group rules that read it.
- BOUNDS: the producers' physical limits the guards and encoders compare against.
- FIELD_CHANGES / NEW_KINDS / REMOVED_FIELDS: the logged facts phase B adds to (or drops from) the grammar;
  PRODUCER_CHANGES: every write point (file:line at AT) that must write them, and the behaviour changes.
- WRITE_POINTS: every place in tui.rs that writes a log line (screen.rs writes none; it computes the
  frame facts tui.rs:1093 logs), its kind and the (machine, state) pairs it can be in there; PLANNED_WRITE_POINTS: the
  write points phase B adds; NO_ROW: pairs without a row, each explained; PRODUCER_REFUSES: producer-possible sequences
  a guard refuses, each explained.

The interpreter (phase B) is generic: each line in seq order is first placed in its groups, then addresses its
instance; a group's refusal, no row for (state, kind), or a failing guard on every row is OBSERVATION_INVALID naming the
seq, machine, state and kind (or the group and member); at the terminator (`exit`) every group instance must be
closable and every machine instance in one of its machine's `ends` with its `end_guards` holding, else
OBSERVATION_INVALID naming the instance's opening seq. Cross-log guards read the proxy's replayed journal.

No import of tui_path and no I/O: `markdown()` renders the tables as text (docs/m4-fixture-verification.md, S2-B).
"""
from __future__ import annotations

from dataclasses import dataclass

AT = 'dcc327ed'   # the r5 spec commit; the citations name the r6 phase A tree (tui.rs: +4 after 934, +5 from 1418)
SOURCES = {'proxy.rs': 'crates/hoh-app/examples/m4_measure/proxy.rs',
           'tui.rs': 'crates/hoh-app/examples/m4_measure/tui.rs',
           'screen.rs': 'crates/hoh-app/examples/m4_measure/screen.rs',
           'parts.rs': 'crates/hoh-app/examples/m4_measure/parts.rs'}
ANY = '*'         # every state of the machine: refusing rows only

# The producers' physical limits (name -> (value, the code that fixes it)).
BOUNDS = {
    'CHUNK_MAX': (65536, 'tui.rs:547, 563-566: one master read fills at most `buf` (1 << 16)'),
    'SETTLE_CAP_NS': (5000000000, 'tui.rs:1217 (settle(5 * SECOND)), 1180-1185: a settle ends as a cap past 5 s'),
    'MIN_COLS': (80, 'screen.rs:44, 63-68: a size narrower than this is refused'),
    'MIN_ROWS': (12, 'screen.rs:45, 63-68: a size lower than this is refused'),
    'MS': (1000000, 'tui.rs:74, 742-743: bound and settle are whole milliseconds'),
    'SECOND': (1000000000, 'tui.rs:75, 844: the first screen\'s bound is whole seconds'),
    'PROMPT': (2, 'screen.rs:37: the editor row starts with "> "'),
    'CSI_SHOW': (6, 'screen.rs:179, 222-224: ESC [ ? 2 5 h, the shown cursor a show_cup end needs'),
    'CSI_HIDE': (6, 'screen.rs:180, 225-228: ESC [ ? 2 5 l, a hide end'),
    'CSI_CUP': (3, 'screen.rs:182, 229-232: ESC [ H at its shortest (digits and `;` only), the show_cup end'),
    'CSI_CLEAR': (4, 'screen.rs:181, 233: ESC [ 2 J, one clear counted'),
}
_B = {name: value for name, (value, _) in BOUNDS.items()}


# -- encoders (S2): one pure function per artifact, its minimal bytes as the producer reads or writes it ---------------
def enc_frame_end(end) -> int:
    """The bytes between two frame ends that the scanner needs for this end (screen.rs:178-247: from Ground with no
    shown cursor, as at the start and after every end): CSI ?25h and a CUP for show_cup, CSI ?25l for hide."""
    return _B['CSI_SHOW'] + _B['CSI_CUP'] if end == 'show_cup' else _B['CSI_HIDE']


def enc_screen_floor(prev_floor, prev_clears, end, clears, chunk_start) -> int:
    """The least stream offset of a frame end's last byte: the previous frame end's floor (0 before the first) plus
    this end's bytes and CSI_CLEAR per clear parsed since, and past the chunk's start (each frame end's byte is in its
    chunk; a sequence's prefix may come from an earlier chunk)."""
    return max(prev_floor + enc_frame_end(end) + _B['CSI_CLEAR'] * (clears - prev_clears), chunk_start + 1)


ENCODERS = {
    'enc_frame_end': (enc_frame_end, 'a frame end\'s CSI sequences (screen.rs:178-247)'),
    'enc_screen_floor': (enc_screen_floor, 'the screen stream\'s least offset at a frame end (screen.rs:204-247)'),
}


@dataclass(frozen=True)
class Guard:
    """A named guard: its contract is one sentence; phase B implements it (a stub until then)."""
    name: str
    contract: str
    cross: bool = False    # reads the other log's derived output
    calls: tuple = ()      # the ENCODERS it computes a minimal size with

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
class Member:
    """One member of an atomic group: the kinds it writes, narrowed by a field filter and a selector guard."""
    kinds: tuple
    when: str              # 'must', 'opt', or a due guard: written here exactly when it holds
    at: str                # the producer lines that write it
    repeat: bool = False   # consecutive lines of this member
    where: tuple = ()      # ((field, (values, ...)), ...): the line's own fields
    selector: str = ''     # a selector guard on the line
    terminal: tuple = ()   # the kinds whose line ends the call path (a break): later members are not owed
    bound: bool = False    # its lines occur only inside this group: one outside every open instance is refused


@dataclass(frozen=True)
class Group:
    name: str
    producer: str
    scope: str             # 'connection' (the lines whose `of` chain reaches one accept) or 'log'
    cyclic: bool           # a line that does not continue the open instance closes it and opens the next
    members: tuple
    path: str              # the call path (file:lines)
    doc: str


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
    lo: int = 0            # an int's range (the grammar's default: 0..U64)
    hi: int = 2 ** 64 - 1


@dataclass(frozen=True)
class NewKind:
    """A line kind phase B adds: its producer, the kinds its `of` may name, its fields (NewField names)."""
    producer: str
    kind: str
    of: tuple
    contract: str


@dataclass(frozen=True)
class ProducerChange:
    """One write point (or code site) phase B changes: the fields its line gains, or a behaviour change."""
    at: str                # 'file:line' at AT
    kind: str              # the kind written there ('' for a behaviour change)
    fields: tuple          # NewField names the line gains
    change: str


# -- guards ----------------------------------------------------------------------------------------------------------
def _g(name, contract, cross=False, calls=()):
    return Guard(name, contract, cross, tuple(calls))


GUARD_LIST = (
    # driver: the run
    _g('exit_status_zero', 'The exit line\'s status is 0: the producer found its evidence complete.'),
    _g('same_clock_as_proxy', 'The driver\'s boot_id and time_ns equal the proxy log\'s begin.', cross=True),
    _g('plan_in_whole_units', 'bound_ns and settle_ns are positive multiples of MS and first_screen_ns a positive '
                              'multiple of SECOND (tui.rs:742-743, 844).'),
    _g('proxy_named', 'The proxy line\'s (pid, start_time) equals the proxy log\'s begin identity.', cross=True),
    _g('proxy_begun_before', 'The driver\'s plan line <= the proxy log\'s begin <= this line: the proxy is started '
                             'after Driver::new (tui.rs:739-746, 829) and writes begin before its ready file '
                             '(proxy.rs:246-261), which the driver reads before this line (tui.rs:954-969).',
       cross=True),
    _g('size_at_least_minimum', 'The phase\'s size is at least MIN_COLS x MIN_ROWS (screen.rs:63-68).'),
    _g('no_connection_before_attach', 'No proxy accept is stamped before this line.', cross=True),
    _g('read_not_after_parse', 'The out line\'s read_ns is at most its mono_ns.'),
    _g('offset_advances', 'The out line\'s offset is above the previous out line\'s (0 for the first).'),
    _g('chunk_within_buffer', 'The out line\'s offset minus the previous out line\'s is at most CHUNK_MAX.'),
    _g('reads_in_order', 'The out line\'s read_ns is at least the previous out line\'s: one reader stamps its reads '
                         'in order and the channel keeps them (tui.rs:545-569).'),
    _g('read_after_attach', 'The out line\'s read_ns is at least the attach line\'s stamp: nothing writes to the '
                            'terminal before the TUI is spawned after it (tui.rs:1032-1037).'),
    _g('wait_not_expired', 'When the first screen or an input is awaited (no outcome or timeout yet), the line before '
                           'this out is stamped before that wait\'s deadline (attach + first_screen_ns; input + '
                           'bound_ns): a chunk is received only by a call made before the deadline '
                           '(tui.rs:1106-1114).'),
    _g('previous_phase_closed', 'The current phase is `settled` and the line right after its settle is a check of the '
                                'current expectation (end_phase, tui.rs:921-926).'),
    _g('size_differs_from_previous', 'The phase\'s size differs from the previous phase\'s size: only a resize to '
                                     'the current size is refused (tui.rs:343-345).'),
    _g('draft_is_empty', 'The replayed draft is the empty draft (one empty line): a size other than the last ends '
                         'with an empty draft (tui.rs:380-382).'),
    _g('follows_phase_close', 'The previous line is a check of the current expectation and the line before it is the '
                              'current phase\'s quiet settle: the plan ended (tui.rs:902-917, 764).'),
    _g('master_closed', 'The hangup\'s `master_closed` is true: the driver held the master\'s last reference '
                        '(tui.rs:1398-1410).'),
    _g('exit_xor_signal', 'Exactly one of `exit` and `signal` is non-null (Rust ExitStatus: code xor signal, '
                          'tui.rs:1432-1446; R-604).'),
    _g('signal_valid', 'A non-null `signal` is within 1..=64.'),
    _g('not_killed', 'The TUI was not killed: it ended within its bound after the hangup (tui.rs:1432-1446).'),
    _g('proxy_exit_clean', 'The proxy exited 0, no signal, not killed.'),
    _g('proxy_log_within_run', 'The proxy log\'s exit line is stamped at or before this line.', cross=True),
    _g('proxy_stopped_after_tui_exit', 'The proxy log\'s stop line is stamped at or after the run\'s tui_exit line: '
                                       'the driver signals the proxy after reaping the TUI (tui.rs:1413-1423; R-604).',
       cross=True),
    _g('pids_distinct', 'The driver\'s, the TUI child\'s (its child line) and the proxy\'s pids are pairwise distinct: '
                        'the three processes live at once (tui.rs:947-952, 1037, 1411-1424).'),
    # driver: the attach
    _g('hit_predicate_holds', 'The waiting point\'s predicate holds at the hit frame: the frame ended `show_cup`, and '
                              'Editor(line): editor == ("> " + line) without trailing blanks and cursor == (rows - 2, '
                              'min(2 + len(line), cols - 1)); TopRow(row, text, line): `target` == text and the editor '
                              'condition for line; Frame(size, line, after_clear): (after_clear is null or clears > '
                              'after_clear), size and rows are the size\'s, top_ok and status_ok, and the editor '
                              'condition for line; the attach waits for Frame(first size, "", null), a resize for '
                              'Frame(its size, the draft line, its after_clear), a page key for TopRow, another key '
                              'for Editor (screen.rs:337-385, tui.rs:262-272, 868-876, 1364-1370; R-602).'),
    _g('is_first_hit', 'No frame of the same wait before the hit frame satisfies the waiting point\'s predicate: the '
                       'wait returns at the first frame end where it holds (tui.rs:1149-1153).'),
    _g('visible_within_first_screen_bound', 'The hit frame is stamped at most first_screen_ns after the attach line '
                                            '(tui.rs:876-886: a late first screen stops the driver).'),
    _g('settle_quiet', 'The settle\'s outcome is `quiet` (cap and eof stop the driver, tui.rs:1213-1226).'),
    _g('settle_start_in_place', 'start_ns is at or after the last line before the settle that is neither an out nor '
                                'a frame, and at most the settle\'s stamp; for the attach\'s or an input\'s settle every '
                                'out after that line is stamped at or after start_ns (only a phase\'s settle follows a '
                                'drain, tui.rs:921-924, 1179, 1305-1314).'),
    _g('quiet_after_last_feed', 'With Q = max(start_ns, every out and frame line after that last other line stamped '
                                'at or after start_ns), the settle is stamped at least settle_ns after Q: the next '
                                'window opens after the feed wrote its frames (tui.rs:1180-1197; R-603, R-755).'),
    _g('quiet_within_cap', 'Q + settle_ns <= start_ns + SETTLE_CAP_NS, Q as in quiet_after_last_feed: the last window '
                           'opened within the cap (tui.rs:1180-1185; R-755).'),
    _g('published_is_child', 'The tui line\'s pid is the child line\'s pid (R-503).'),
    _g('unit_is_scope', 'The tui line\'s unit ends with `.scope` (tui.rs:1060).'),
    _g('registered_is_published', 'The registered line\'s (unit, pid, start_time) equals the tui line\'s (R-509).'),
    _g('check_ok', 'The check\'s `ok` is true (a failed check stops the driver: O2, tui.rs:1240-1246).'),
    _g('check_agrees_with_last_frame', 'The check\'s `ok` equals the current expectation\'s predicate (see '
                                       'hit_predicate_holds) at the run\'s last frame line, false without a frame: '
                                       'the driver evaluates it at the screen\'s last frame end (tui.rs:1230-1235, '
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
                                  '(tui.rs:1327-1335).'),
    _g('input_facts_by_key', 'One snapshot (R-757): `after_clear` is non-null exactly for a resize; `pre_text` is '
                             'non-null exactly for a page key whose row is below the last frame\'s rows, has no '
                             'trailing blank and at most cols characters, and agrees with that frame\'s facts of the '
                             'same row: the editor row (rows - 2) equals its `editor`, a row its `target` names equals '
                             'that `target`, row 0 holds the TOP tokens exactly when top_ok, the last row the STATUS '
                             'tokens exactly when status_ok (tui.rs:1327-1335, screen.rs:257-264, 355-380).'),
    _g('expects_phase_frame', 'The resize\'s expected is `frame <the phase\'s size>` and its single_line is true (the '
                              'draft is empty at a resize; screen.rs:387-392).'),
    _g('resize_baseline', 'The resize\'s after_clear is at least the clears of the run\'s last frame line, and at most '
                          'that plus the CSI_CLEAR sequences the bytes parsed after that frame\'s floor can hold (the '
                          'count of every CSI 2J parsed before the TIOCSWINSZ, tui.rs:1364-1370; screen.rs:233).',
       calls=('enc_screen_floor',)),
    _g('frame_size_is_phase_size', 'The frame\'s size is its owner\'s phase\'s size: the screen takes the new size '
                                   'before any frame of the resize (tui.rs:1376-1378).'),
    _g('cursor_within_size', 'The cursor row is at most rows - 1 and its column at most cols - 1 at a show_cup end, '
                             'cols at a hide end (a CUP clamps, vt100-0.18.1 grid.rs:177-185, 911-921; '
                             'screen.rs:82-87).'),
    _g('frame_end_encodable', 'enc_screen_floor(the previous frame\'s floor, its clears, end, clears, the previous out '
                              'line\'s offset) <= the chunk\'s offset: the frame ends of the stream so far need their '
                              'CSI sequences and clears in the bytes parsed (screen.rs:178-247; R-756).',
       calls=('enc_screen_floor', 'enc_frame_end')),
    _g('frame_snapshot_consistent', 'One snapshot (R-757): rows equals the size\'s row count (screen.rs:257-264), '
                                    '`editor` and a non-null `target` have no trailing blank and at most cols '
                                    'characters, and a `target` naming the editor row (rows - 2) equals `editor`, row '
                                    '0 holds the TOP tokens exactly when top_ok, the last row the STATUS tokens '
                                    'exactly when status_ok (screen.rs:130-134, 288-292, 355-380).'),
    _g('target_within_rows', 'The frame\'s `target` is non-null exactly when a page predicate is in force (the '
                             'awaited input\'s, else the current expectation\'s) and its row is below the frame\'s '
                             'rows (screen.rs:362: `rows.get(row)`).'),
    _g('clears_non_decreasing', 'The frame\'s clears is at least the run\'s previous frame\'s (screen.rs:233, '
                                '268-270).'),
    _g('no_input_awaiting', 'No input of the run is `awaiting`: frames are the awaiting input\'s, else the phase\'s '
                            '(tui.rs:1090-1092).'),
    _g('inputs_resolved', 'Every input of the phase is `seen` or `checked`: no outcome pending and every late or '
                          'timed-out input settled and checked (R-603).'),
    _g('attach_registered', 'The attach is `registered` or `checked`.'),
    _g('no_ctrl_j_open', 'The phase\'s last input is not a ctrl_j: its rejoining backspace belongs to the same phase '
                         '(tui.rs:370-375).'),
    _g('phase_close_checked', 'The line right after the phase\'s settle is a check of the expectation current then.'),
    # driver: the groups' selectors and due rule (GROUPS)
    _g('settle_of_attach', 'Selector: the settle\'s `of` is the attach.'),
    _g('settle_not_of_attach', 'Selector: the settle\'s `of` is an input or a phase.'),
    _g('hit_in_chunk', 'The awaited first screen or input has its first hit at a frame of the current chunk: wait '
                       'returns right after the chunk that held it (tui.rs:1149-1175).'),
    # driver: an input
    _g('read_before_start', 'Selector: the hit chunk\'s read_ns is before the input line (premature, '
                            'tui.rs:1154-1159).'),
    _g('read_at_or_after_start', 'Selector: the hit chunk\'s read_ns is at or after the input line (the complement of '
                                 'read_before_start).'),
    _g('visible_within_bound', 'Selector: the hit frame is stamped at most plan.bound_ns after the input line.'),
    _g('visible_after_bound', 'Selector: the hit frame is stamped more than plan.bound_ns after the input line.'),
    _g('timeout_after_bound', 'The timeout is stamped at least plan.bound_ns after the input line (wait returns at '
                              'its deadline, tui.rs:1105-1114, 1149-1175).'),
    _g('no_hit_seen', 'No frame of the input\'s wait satisfies its predicate: a hit is reported, never a timeout '
                      '(tui.rs:1149-1175).'),
)
GUARDS = {g.name: g for g in GUARD_LIST}

# -- effects ---------------------------------------------------------------------------------------------------------
EFFECT_LIST = (
    Effect('refuse', 'OBSERVATION_INVALID naming the line\'s seq, machine, state, kind and the row\'s note.'),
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
    Machine('run', 'driver', ('init', 'begun', 'planned', 'proxy_ready', 'released', 'first_phase', 'attached',
                              'hung_up', 'tui_reaped', 'proxy_reaped', 'exited'), 'init', True, ('exited',), (),
            'The driver process: begin, plan, the proxy ready, the release, the first phase and the attach, chunks '
            'while attached, then hangup, TUI reaped, proxy stopped and reaped, exit (tui.rs:727-766, 1392-1426); the '
            'replayed draft, the last frame and the awaited point are its variables.'),
    Machine('attach', 'driver', ('spawning', 'spawned', 'first_screen', 'stable', 'published', 'registered',
                                 'checked'), 'spawning', False, ('checked',), (),
            'The attach (its attach seq): the child, the first screen (the first frame where its predicate holds), its '
            'quiet settle, the TUI published and registered, then checked as the first expectation '
            '(tui.rs:868-895, 1050-1073).'),
    Machine('phase', 'driver', ('open', 'awaiting_resize', 'settled'), 'open', False, ('settled',),
            ('phase_close_checked',),
            'A size\'s phase (its phase seq): the first opens open, a later one awaits its resize first; its frames '
            'when no input awaits, its inputs, its quiet settle followed by the chain check (tui.rs:902-926).'),
    Machine('input', 'driver', ('awaiting', 'seen', 'late', 'timed_out', 'settled', 'checked'), 'awaiting', False,
            ('checked',), (),
            'One input (its input seq): sent, its frames, its first hit (seen or late) or timeout, the settle a late '
            'or timed-out input owes, the check it owes (tui.rs:1288-1389).'),
)
MACHINES = {m.name: m for m in MACHINE_LIST}

# -- routes ----------------------------------------------------------------------------------------------------------
def _r(producer, kind, path, machine, instance='last'):
    return Route(producer, kind, tuple(path), machine, instance)


ROUTE_LIST = (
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
T = 'tui.rs'


def _row(machine, state, kind, guards, nxt, effect, writes, via=(), opens=(), note='', also=()):
    return Row(machine, state, kind, tuple(guards), nxt, effect, writes, tuple(via), tuple(opens), note, tuple(also))


def _refuse(machine, kind, writes, via, note, also=()):
    return _row(machine, ANY, kind, (), None, 'refuse', writes, via, note=note, also=also)


SETTLE = ('settle_quiet', 'settle_start_in_place', 'quiet_after_last_feed', 'quiet_within_cap')
FRAME = ('frame_size_is_phase_size', 'cursor_within_size', 'frame_end_encodable', 'clears_non_decreasing',
         'target_within_rows', 'frame_snapshot_consistent')
CHECK = ('check_ok', 'is_current_expectation', 'check_agrees_with_last_frame')
HIT = ('hit_predicate_holds', 'is_first_hit')
ROW_LIST = (
    # ---- driver: the run -----------------------------------------------------------------------------------------
    _row('run', 'init', 'begin', ('same_clock_as_proxy',), 'begun', 'begin_run', f'{T}:780', (f'{T}:739 -> 770-785',)),
    _row('run', 'begun', 'plan', ('plan_in_whole_units',), 'planned', 'record_plan', f'{T}:786',
         (f'{T}:786-790',)),
    _row('run', 'planned', 'proxy', ('proxy_named', 'proxy_begun_before'), 'proxy_ready', 'record_proxy', f'{T}:961',
         (f'{T}:829 -> 928-969',)),
    _row('run', 'proxy_ready', 'release', (), 'released', 'release', f'{T}:841', (f'{T}:835-841',)),
    _row('run', 'released', 'phase', ('size_at_least_minimum',), 'first_phase', 'open_first_phase',
         f'{T}:860', (f'{T}:842 -> 857-865',), opens=(('phase', 'open'),)),
    _row('run', 'first_phase', 'attach', ('no_connection_before_attach',), 'attached',
         'open_attach', f'{T}:1034', (f'{T}:843 -> 996-1037',), opens=(('attach', 'spawning'),)),
    _row('run', 'attached', 'out',
         ('read_not_after_parse', 'offset_advances', 'chunk_within_buffer', 'reads_in_order', 'read_after_attach',
          'wait_not_expired'),
         'attached', 'record_chunk', f'{T}:1088', (f'{T}:1129 (drain), 1147 (wait), 1184 (settle) -> 1075-1086',)),
    _row('run', 'attached', 'phase',
         ('previous_phase_closed', 'size_differs_from_previous', 'size_at_least_minimum', 'draft_is_empty'),
         'attached', 'open_later_phase', f'{T}:860', (f'{T}:908 -> 1360-1371 -> 857-865',),
         opens=(('phase', 'awaiting_resize'),)),
    _row('run', 'attached', 'hangup', ('follows_phase_close', 'master_closed'), 'hung_up', 'hang_up', f'{T}:1410',
         (f'{T}:764 -> 1392-1410',)),
    _row('run', 'hung_up', 'tui_exit', ('exit_xor_signal', 'signal_valid', 'not_killed'),
         'tui_reaped', 'record_tui_exit', f'{T}:1413', (f'{T}:1411-1414',)),
    _row('run', 'tui_reaped', 'proxy_exit',
         ('proxy_exit_clean', 'proxy_log_within_run', 'proxy_stopped_after_tui_exit'),
         'proxy_reaped', 'record_proxy_exit', f'{T}:1424', (f'{T}:1415-1425',)),
    _row('run', 'proxy_reaped', 'exit', ('exit_status_zero', 'pids_distinct'), 'exited', 'exit_run', f'{T}:765',
         (f'{T}:764-766',)),
    _refuse('run', 'stop', f'{T}:756', (f'{T}:744-762',),
            'the driver stopped before its plan\'s end (signal, a required input, an invalid chain, an error)'),
    # ---- driver: the attach --------------------------------------------------------------------------------------
    _row('attach', 'spawning', 'child', (), 'spawned', 'record_child', f'{T}:1041', (f'{T}:1038-1044',)),
    _row('attach', 'spawned', 'outcome', HIT + ('visible_within_first_screen_bound',), 'first_screen',
         'record_first_screen', f'{T}:879', (f'{T}:844 -> 868-880',)),
    _row('attach', 'first_screen', 'settle', SETTLE, 'stable', 'record_attach_settle', f'{T}:1209',
         (f'{T}:886 -> 1201-1210',)),
    _row('attach', 'stable', 'tui', ('published_is_child', 'unit_is_scope'), 'published', 'publish', f'{T}:1067',
         (f'{T}:845 -> 1050-1072',)),
    _row('attach', 'published', 'registered', ('registered_is_published',), 'registered', 'register', f'{T}:852',
         (f'{T}:846-852',)),
    _row('attach', 'registered', 'check', CHECK, 'checked', 'confirm_if_single_line', f'{T}:1236',
         (f'{T}:1326 (first key), 925 (end of a first phase without inputs) -> 1226-1233',)),
    _row('attach', 'checked', 'check', CHECK, 'checked', 'confirm_if_single_line', f'{T}:1236',
         (f'{T}:1363 (the resize after an input-less first phase) -> 1226-1233',)),
    # ---- driver: a phase -----------------------------------------------------------------------------------------
    _row('phase', 'open', 'frame', FRAME + ('is_current_phase', 'no_input_awaiting'), 'open', 'record_frame',
         f'{T}:1093', (f'{T}:1129 (drain), 1147 (first screen), 1184 (settle) -> 1086-1097',)),
    _row('phase', 'open', 'input',
         ('key_not_resize', 'is_current_phase', 'input_replays_draft', 'key_changes_line', 'line_fits_editor',
          'ctrl_j_then_backspace', 'predicate_not_on_screen', 'input_facts_by_key'),
         'open', 'open_input', f'{T}:1278', (f'{T}:912 -> 1323-1345 -> 1277-1285',), opens=(('input', 'awaiting'),)),
    _row('phase', 'awaiting_resize', 'input', ('key_is_resize', 'expects_phase_frame', 'resize_baseline',
                                                'input_facts_by_key'),
         'open', 'open_input', f'{T}:1278', (f'{T}:908 -> 1360-1376 -> 1277-1285',), opens=(('input', 'awaiting'),)),
    _row('phase', 'open', 'settle',
         SETTLE + ('is_current_phase', 'inputs_resolved', 'attach_registered', 'no_ctrl_j_open'),
         'settled', 'record_settle', f'{T}:1209', (f'{T}:915 -> 921-924 -> 1215-1217 -> 1201-1210',)),
    _row('phase', 'settled', 'frame', FRAME + ('is_current_phase', 'phase_close_checked'), 'settled', 'record_frame',
         f'{T}:1093', (f'{T}:1362 (the next size\'s drain) -> 1123-1126 -> 1086-1097',)),
    # ---- driver: an input ----------------------------------------------------------------------------------------
    _row('input', 'awaiting', 'frame', FRAME, 'awaiting', 'record_frame', f'{T}:1093',
         (f'{T}:1289 -> 1149-1151 -> 1090-1101',)),
    _row('input', 'awaiting', 'outcome', ('read_before_start',) + HIT, None, 'refuse', f'{T}:1293',
         (f'{T}:1288-1294, then 1302-1306',),
         note='the expected state was on screen from bytes read before the input: the driver stops'),
    _row('input', 'awaiting', 'outcome', ('visible_within_bound', 'read_at_or_after_start') + HIT, 'seen',
         'record_hit', f'{T}:1293', (f'{T}:1347, 1379 -> 1288-1294',)),
    _row('input', 'awaiting', 'outcome', ('visible_after_bound', 'read_at_or_after_start') + HIT, 'late',
         'record_late', f'{T}:1293', (f'{T}:1347, 1379 -> 1288-1294',)),
    _row('input', 'awaiting', 'timeout', ('timeout_after_bound', 'no_hit_seen'), 'timed_out', 'record_timeout',
         f'{T}:1296', (f'{T}:1347, 1379 -> 1288-1297',)),
    *[_row('input', state, 'settle', SETTLE, 'settled', 'record_settle', f'{T}:1209',
           (f'{T}:1313 -> 1215-1217 -> 1201-1210',))
      for state in ('late', 'timed_out')],
    _row('input', 'settled', 'check', ('check_ok', 'check_agrees_with_last_frame'), 'checked',
         'confirm_if_single_line', f'{T}:1236', (f'{T}:1314 -> 1230-1237',)),
    _row('input', 'seen', 'check', CHECK, 'checked', 'confirm_if_single_line', f'{T}:1236',
         (f'{T}:1326 (next key), 1359 (next resize), 925 (end of its phase) -> 1226-1233',)),
    _row('input', 'checked', 'check', CHECK, 'checked', 'confirm_if_single_line', f'{T}:1236',
         (f'{T}:1326, 1363, 925 (the chain check after its own) -> 1226-1233',)),
)


# -- atomic groups (S1): the call paths that write more than one line without returning to their poll / read loop ----
def _m(kinds, when, at, repeat=False, where=(), selector='', terminal=(), bound=False):
    kinds = (kinds,) if isinstance(kinds, str) else tuple(kinds)
    return Member(kinds, when, at, repeat, tuple(where), selector, terminal, bound)


_TOP = ('cause', ('stop', 'both_shut', 'client_gone'))
_FEED = ('request', 'request_head', 'command', 'invalid')
_FORWARD = ('response', 'body', 'event', 'body_end', 'invalid', 'stray')
GROUP_LIST = (
    Group('driver_start', 'driver', 'log', False, (
        _m('begin', 'must', f'{T}:780'),
        _m('plan', 'must', f'{T}:786', bound=True),
        _m('proxy', 'must', f'{T}:961', bound=True),
        _m('release', 'must', f'{T}:841', bound=True),
        _m('phase', 'must', f'{T}:842 -> 860', bound=True),
        _m('attach', 'must', f'{T}:843 -> 1034', bound=True),
        _m('child', 'must', f'{T}:1041', bound=True),
    ), f'{T}:739-746 -> 770-791, 825-843 -> 928-969, 857-865, 996-1044',
        'Driver::new, the proxy started, the release, the first phase and the spawn: no chunk is read before the '
        'first screen\'s wait (the file waits at tui.rs:836-840, 954-969 poll files, not the reader).'),
    Group('chunk', 'driver', 'log', False, (
        _m('out', 'must', f'{T}:1088'),
        _m('frame', 'opt', f'{T}:1093', repeat=True, bound=True),
        _m('outcome', 'hit_in_chunk', f'{T}:1151-1175 -> 879, 1293', bound=True),
    ), f'{T}:1079-1102 -> 1149-1175 -> 876-880, 1288-1294',
        'One chunk applied: its out line, a frame line per frame end, then the outcome when a frame of it is the '
        'awaited point\'s first hit (wait returns there).'),
    Group('attach_end', 'driver', 'log', False, (
        _m('settle', 'must', f'{T}:886 -> 1209', selector='settle_of_attach'),
        _m('tui', 'must', f'{T}:845 -> 1067', bound=True),
        _m('registered', 'must', f'{T}:852', bound=True),
    ), f'{T}:886-895 -> 845-852 -> 1050-1072',
        'The first screen\'s quiet settle, the TUI published, the registration read (tui.rs:846-851 polls a file).'),
    Group('settle_check', 'driver', 'log', False, (
        _m('settle', 'must', f'{T}:924, 1313 -> 1209', selector='settle_not_of_attach'),
        _m('check', 'must', f'{T}:925, 1314 -> 1236'),
    ), f'{T}:921-926, 1305-1315 -> 1201-1210, 1230-1237',
        'A phase\'s or a late or unseen input\'s quiet settle, then the chain check at once.'),
    Group('chain', 'driver', 'log', False, (
        _m('check', 'must', f'{T}:1326, 1363 -> 1236'),
        _m('phase', 'opt', f'{T}:1371 -> 860', bound=True),
        _m('input', 'must', f'{T}:1344, 1375 -> 1278', bound=True),
    ), f'{T}:1323-1345, 1360-1376', 'A key\'s or a resize\'s chain check, the resize\'s phase, the input line '
                                     '(tui.rs:1247-1258 polls the hold files only).'),
    Group('finish', 'driver', 'log', False, (
        _m('stop', 'opt', f'{T}:756'),
        _m('hangup', 'must', f'{T}:1410'),
        _m('tui_exit', 'opt', f'{T}:1413', bound=True),
        _m('proxy_exit', 'opt', f'{T}:1424', bound=True),
        _m('exit', 'must', f'{T}:765', bound=True),
    ), f'{T}:747-766 -> 1392-1426', 'The end: the stop (on an error), the hangup, the TUI and the proxy reaped, the '
                                     'exit line; no other line between (R-758).'),
)
GROUPS = {g.name: g for g in GROUP_LIST}

# Every call path of a producer that writes more than one line: its group, or the boundary that separates its writes.
PATHS = (
    ('driver: start to the spawn', f'{T}:780, 786, 961, 841, 860, 1034, 1041', 'driver_start', ''),
    ('driver: the spawn and the first chunk', f'{T}:1041, 1088', None, f'the first screen\'s read loop ({T}:1106-1114)'),
    ('driver: a chunk, its frames, its outcome', f'{T}:1088, 1093, 879, 1293', 'chunk', ''),
    ('driver: an outcome and its settle', f'{T}:879, 1293, 1296, 1209', None,
     f'the settle\'s read loop ({T}:1179-1197)'),
    ('driver: the attach\'s settle, the TUI published, registered', f'{T}:1209, 1067, 852', 'attach_end', ''),
    ('driver: registered and the first chain check', f'{T}:852, 1236', None, f'the drain\'s reads ({T}:1127-1130)'),
    ('driver: a settle and its check', f'{T}:1209, 1236', 'settle_check', ''),
    ('driver: a chain check, the resize\'s phase, the input', f'{T}:1236, 860, 1278', 'chain', ''),
    ('driver: an input and its first chunk', f'{T}:1278, 1088', None, f'the wait\'s read loop ({T}:1149-1151)'),
    ('driver: a phase\'s closing check and the next size', f'{T}:1236, 1236', None,
     f'the resize\'s drain ({T}:1360-1362 -> 1127-1130)'),
    ('driver: the last closing check, the end', f'{T}:1236, 1410', None,
     f'follows_phase_close (the hangup\'s previous line is the closing check, {T}:902-917, 764); then the group '
     'finish'),
    ('driver: the stop or the hangup to the exit', f'{T}:756, 1410, 1413, 1424, 765', 'finish', ''),
)


# -- the logged facts phase B adds (Q1-Q3, Q7, R-611, R-713) and every write point that must write them ----------------
def _f(producer, kind, name, type_, contract, nullable=False, values=(), lo=0, hi=2 ** 64 - 1):
    return NewField(producer, kind, name, type_, contract, nullable, tuple(values), lo, hi)


NEW_KINDS = ()
FIELD_CHANGES = (
    _f('driver', 'plan', 'first_screen_ns', 'int', 'The first screen\'s bound: first-screen-s * SECOND '
       '(tui.rs:844, Q4).', lo=1),
    _f('driver', 'input', 'pre_text', 'str', 'For a page key the text of its row at the screen\'s last frame before '
       'the input (null without a frame, when the row is off that frame, or for another key; tui.rs:1330).',
       nullable=True),
    _f('driver', 'input', 'after_clear', 'int', 'For a resize the CSI 2J count at the TIOCSWINSZ (tui.rs:1369, Q7), '
       'else null.', nullable=True),
    _f('driver', 'frame', 'rows', 'int', 'The frame\'s row count (screen.rs:369, Q7).', lo=1),
    _f('driver', 'frame', 'clears', 'int', 'The CSI 2J parsed through this frame end (screen.rs:233, Q7).'),
    _f('driver', 'frame', 'top_ok', 'bool', 'Row 0 holds every TOP_TOKENS text (screen.rs:371-375, Q7).'),
    _f('driver', 'frame', 'status_ok', 'bool', 'The last row holds every STATUS_TOKENS text (screen.rs:376-379, Q7).'),
    _f('driver', 'frame', 'target', 'str', 'The text of the row a page predicate in force names (the awaited input\'s '
       'TopRow, else the current expectation\'s), null when the row is off the screen or no page predicate is in '
       'force (screen.rs:362, Q7).', nullable=True),
    _f('driver', 'settle', 'start_ns', 'int', 'The settle\'s start (`end - limit` at tui.rs:1180, R-713).'),
)
REMOVED_FIELDS = (
    ('driver', 'outcome', 'status', 'R-611/Q4: derived from the hit chunk\'s read_ns, the hit frame\'s stamp and the '
                                    'bound; never written'),
)

PRODUCER_CHANGES = (
    ProducerChange(f'{T}:786', 'plan', ('first_screen_ns',),
                   'Driver::new takes first-screen-s and logs first_screen_ns.'),
    ProducerChange(f'{T}:1278', 'input', ('pre_text', 'after_clear'),
                   'input_line logs a page key\'s row text at the last frame and a resize\'s after_clear.'),
    ProducerChange(f'{T}:1093', 'frame', ('rows', 'clears', 'top_ok', 'status_ok', 'target'),
                   'feed logs the frame\'s row count, clears, the TOP/STATUS token checks and the page predicate\'s '
                   'row text (the awaited predicate kept on the Driver beside `awaiting`).'),
    ProducerChange(f'{T}:879', 'outcome', (), 'drop `status` (R-611).'),
    ProducerChange(f'{T}:1293', 'outcome', (), 'drop `status` (R-611).'),
    ProducerChange(f'{T}:1209', 'settle', ('start_ns',), 'settle returns its start; settle_logged logs it.'),
    ProducerChange(f'{T}:1112', '', (),
                   'behaviour (Q3): next() tells the reader\'s end (End, Disconnected, ended_at; also 1115-1117) from '
                   'the deadline; outcome() (1284-1293) writes `timeout` only when the deadline passed and an early '
                   'end stops the driver with its own cause (stop line), never a timeout before the bound.'),
)

# The phase B cross-checks (S2): each encoder against the producer's own parser or writer on generated inputs.
CROSS_CHECKS = (
    ('enc_frame_end', 'screen.rs:204-247 Screen::feed', 'generated byte streams of Show, Hide, CUP, 2J and text, cut '
     'into chunks: every frame end lies at or after the floor enc_screen_floor computes from the frames before it'),
    ('enc_screen_floor', 'screen.rs:204-247 Screen::feed', 'the same streams: the shortest stream with a given '
     'sequence of ends and clears reaches each floor exactly'),
)

# The read relation (R-761): every new logged fact, the guards, effects and group rules that read it from its line.
READS = {
    ('driver', 'plan', 'first_screen_ns'): ('plan_in_whole_units', 'visible_within_first_screen_bound', 'open_attach'),
    ('driver', 'input', 'pre_text'): ('predicate_not_on_screen', 'input_facts_by_key', 'open_input'),
    ('driver', 'input', 'after_clear'): ('resize_baseline', 'input_facts_by_key', 'open_input'),
    ('driver', 'frame', 'rows'): ('hit_predicate_holds', 'is_first_hit', 'check_agrees_with_last_frame',
                                  'predicate_not_on_screen', 'target_within_rows', 'frame_snapshot_consistent',
                                  'input_facts_by_key', 'no_hit_seen', 'record_frame'),
    ('driver', 'frame', 'clears'): ('hit_predicate_holds', 'is_first_hit', 'check_agrees_with_last_frame',
                                    'predicate_not_on_screen', 'clears_non_decreasing', 'resize_baseline',
                                    'frame_end_encodable', 'no_hit_seen', 'record_frame'),
    ('driver', 'frame', 'top_ok'): ('hit_predicate_holds', 'is_first_hit', 'check_agrees_with_last_frame',
                                    'predicate_not_on_screen', 'frame_snapshot_consistent', 'input_facts_by_key',
                                    'no_hit_seen', 'record_frame'),
    ('driver', 'frame', 'status_ok'): ('hit_predicate_holds', 'is_first_hit', 'check_agrees_with_last_frame',
                                       'predicate_not_on_screen', 'frame_snapshot_consistent', 'input_facts_by_key',
                                       'no_hit_seen', 'record_frame'),
    ('driver', 'frame', 'target'): ('hit_predicate_holds', 'is_first_hit', 'check_agrees_with_last_frame',
                                    'target_within_rows', 'frame_snapshot_consistent', 'input_facts_by_key',
                                    'no_hit_seen', 'record_frame'),
    ('driver', 'settle', 'start_ns'): ('settle_start_in_place', 'quiet_after_last_feed', 'quiet_within_cap'),
}


# -- the conformance table: every write point, its kind, the (machine, state) it can be in there ----------------------
@dataclass(frozen=True)
class WritePoint:
    at: str                # 'file:line' of the `.line(` call
    kind: str
    states: tuple          # ((machine, state), ...) the producer can be in when it writes here
    context: str


WRITE_POINTS = (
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
    WritePoint(f'{T}:961', 'proxy', (('run', 'planned'),), 'start_proxy after the ready file'),
    WritePoint(f'{T}:1034', 'attach', (('run', 'first_phase'),), 'start_tui, before the spawn'),
    WritePoint(f'{T}:1041', 'child', (('attach', 'spawning'),), 'start_tui, after the spawn'),
    WritePoint(f'{T}:1067', 'tui', (('attach', 'stable'),), 'publish_tui'),
    WritePoint(f'{T}:1088', 'out', (('run', 'attached'),), 'feed from drain, wait or settle'),
    WritePoint(f'{T}:1093', 'frame', (('phase', 'open'), ('phase', 'settled'), ('input', 'awaiting')),
               'feed: of the awaiting input, else the current phase'),
    WritePoint(f'{T}:1209', 'settle', (('attach', 'first_screen'), ('phase', 'open'), ('input', 'late'),
                                       ('input', 'timed_out')),
               'settle_logged: the attach (886), a phase end (924), a late or unseen input (1309)'),
    WritePoint(f'{T}:1236', 'check', (('attach', 'registered'), ('attach', 'checked'), ('input', 'seen'),
                                      ('input', 'settled'), ('input', 'checked')),
               'check_chain: key (1322), resize (1359), end_phase (925), after (1310)'),
    WritePoint(f'{T}:1278', 'input', (('phase', 'open'), ('phase', 'awaiting_resize')), 'input_line: key, resize'),
    WritePoint(f'{T}:1293', 'outcome', (('input', 'awaiting'),), 'outcome: seen, late or premature'),
    WritePoint(f'{T}:1296', 'timeout', (('input', 'awaiting'),), 'outcome: unseen'),
    WritePoint(f'{T}:1410', 'hangup', tuple(('run', s) for s in ('planned', 'proxy_ready', 'released',
                                                                  'first_phase', 'attached')),
               'finish: on every path (after a stop: refused there)'),
    WritePoint(f'{T}:1413', 'tui_exit', (('run', 'hung_up'),), 'finish, when the TUI was spawned'),
    WritePoint(f'{T}:1424', 'proxy_exit', (('run', 'hung_up'), ('run', 'tui_reaped')),
               'finish, when the proxy was started (hung_up: no TUI spawned, after a stop only)'),
)

# The write points phase B adds (PRODUCER_CHANGES): each with its states, placed like WRITE_POINTS.
PLANNED_WRITE_POINTS = ()

# Write-point states with no row (default deny), each explained: the producer reaches them only after the evidence was
# already refused at an earlier seq.
_AFTER_STOP = 'only after a stop line, which refuses the run at its own seq: the teardown lines are never placed'
NO_ROW = {
    **{(f'{T}:1410', 'run', s): _AFTER_STOP for s in ('planned', 'proxy_ready', 'released', 'first_phase')},
    (f'{T}:1424', 'run', 'hung_up'): _AFTER_STOP + ' (no TUI was spawned; when start_proxy failed after the spawn '
                                                   'the line\'s `of` is null, tui.rs:947-961)',
    (f'{T}:765', 'run', 'hung_up'): _AFTER_STOP + ' (no proxy and no TUI: the project or the PTY failed before them, '
                                                  'tui.rs:827-828, 1411-1425)',
}

# Producer-possible sequences that a row's guard refuses (default deny inside a row), each explained.
PRODUCER_REFUSES = (
    (f'{T}:1236', 'check_ok', 'O2: a failed check stops the driver'),
    (f'{T}:1209', 'settle_quiet', 'a cap or eof settle stops the driver'),
    (f'{T}:1296', 'timeout_after_bound',
     'at AT a timeout before the deadline when the TUI ended (tui.rs:1112): no normal measured run reaches it (the '
     'settle that follows ends in eof and stops the driver); phase B writes the early end as its own stop cause '
     '(PRODUCER_CHANGES tui.rs:1112, Q3)'),
    (f'{T}:1424, {T}:765', 'proxy_exit_clean, exit_status_zero',
     'a non-zero exit is the producer\'s own statement that its evidence is incomplete'),
    (f'{T}:1413', 'not_killed, signal_valid, master_closed',
     'a TUI killed after its bound or a master not closed: the run did not end by the normal hangup (Q5); the normal '
     'hangup\'s exit code (129 observed) is accepted'),
)


def rows_of(machine: str, state: str, kind: str) -> tuple:
    """The rows for (machine, state, kind), with the ANY rows of the kind last; empty: no row (deny)."""
    exact = tuple(r for r in ROW_LIST if (r.machine, r.state, r.kind) == (machine, state, kind))
    return exact + tuple(r for r in ROW_LIST if (r.machine, r.state, r.kind) == (machine, ANY, kind))


def routes_of(producer: str, kind: str) -> tuple:
    return tuple(r for r in ROUTE_LIST if (r.producer, r.kind) == (producer, kind))


def kinds_of(producer: str) -> set:
    """The kinds a producer's log may carry in phase B: its routed kinds (the grammar's and NEW_KINDS)."""
    return {r.kind for r in ROUTE_LIST if r.producer == producer}


def group_guards() -> set:
    """Every guard the groups name: due rules and selectors."""
    names = set()
    for g in GROUP_LIST:
        for m in g.members:
            if m.when not in ('must', 'opt'):
                names.add(m.when)
            if m.selector:
                names.add(m.selector)
    return names


def conformance() -> tuple:
    """The conformance table: per write point (and planned write point) and each (machine, state) it can be in, the
    indices of the rows that place its line there (rows of that kind citing this write point in `writes` or `also`),
    else 'NO_ROW' when NO_ROW explains the pair, else 'MISSING'; then the rows citing an undeclared write point."""
    points = []
    for w in WRITE_POINTS + PLANNED_WRITE_POINTS:
        cells = []
        for machine, state in w.states:
            idx = tuple(ROW_LIST.index(r) for r in rows_of(machine, state, w.kind) if w.at in (r.writes,) + r.also)
            cells.append((machine, state, idx or ('NO_ROW' if (w.at, machine, state) in NO_ROW else 'MISSING')))
        points.append((w.at, w.kind, tuple(cells)))
    declared = {w.at for w in WRITE_POINTS + PLANNED_WRITE_POINTS}
    undeclared = tuple(i for i, r in enumerate(ROW_LIST) if not {r.writes, *r.also} <= declared)
    return tuple(points), undeclared


# -- the Markdown view -------------------------------------------------------------------------------------------------
def _cell(text) -> str:
    return str(text).replace('|', '\\|').replace('\n', ' ')


def _member(m) -> str:
    text = '/'.join(m.kinds)
    if m.where:
        text += '[' + '; '.join(f'{f}∈{",".join("—" if v is None else v for v in vs)}' for f, vs in m.where) + ']'
    if m.selector:
        text += f'⟨{m.selector}⟩'
    marks = [m.when] + (['repeat'] if m.repeat else []) + \
        ([f'ends at {"/".join(m.terminal)}'] if m.terminal else []) + (['bound'] if m.bound else [])
    return f'{text} ({", ".join(marks)}; {m.at})'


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
    out += ['', '| 原子组 | 生产者 | 范围 | 循环 | 成员（按序） | 调用路径 | 说明 |',
            '| --- | --- | --- | --- | --- | --- | --- |']
    for g in GROUP_LIST:
        members = '<br>'.join(f'{i}. {_cell(_member(m))}' for i, m in enumerate(g.members))
        out.append(f'| `{g.name}` | {g.producer} | {g.scope} | {"是" if g.cyclic else ""} | {members} | '
                   f'{_cell(g.path)} | {_cell(g.doc)} |')
    out += ['', '| 多行写入路径 | 写入点 | 原子组 | 分隔（轮询、读循环或线程） |', '| --- | --- | --- | --- |']
    for name, points, group, why in PATHS:
        out.append(f'| {_cell(name)} | {_cell(points)} | {f"`{group}`" if group else "—"} | {_cell(why) or "—"} |')
    out += ['', '| 守卫 | 跨日志 | 调用的编码器 | 契约 |', '| --- | --- | --- | --- |']
    for g in GUARD_LIST:
        out.append(f'| `{g.name}` | {"是" if g.cross else ""} | {", ".join(g.calls) or ""} | {_cell(g.contract)} |')
    out += ['', '| 效果 | 契约 |', '| --- | --- |']
    for e in EFFECT_LIST:
        out.append(f'| `{e.name}` | {_cell(e.contract)} |')
    out += ['', '| 编码器 | 产物 | 阶段 B 交叉检查 |', '| --- | --- | --- |']
    checks = {name: (code, what) for name, code, what in CROSS_CHECKS}
    for name, (_, artifact) in ENCODERS.items():
        code, what = checks[name]
        out.append(f'| `{name}` | {_cell(artifact)} | {_cell(code)}：{_cell(what)} |')
    out += ['', '| 物理上界 | 值 | 依据 |', '| --- | --- | --- |']
    for name, (value, why) in BOUNDS.items():
        out.append(f'| `{name}` | {value} | {_cell(why)} |')
    out += ['', '| 生产者 | 新种类 | `of` | 契约 |', '| --- | --- | --- | --- |']
    for k in NEW_KINDS:
        out.append(f'| {k.producer} | `{k.kind}` | {", ".join(k.of)} | {_cell(k.contract)} |')
    out += ['', '| 生产者 | 种类 | 新字段 | 类型 | 契约 | 读取者 |', '| --- | --- | --- | --- | --- | --- |']
    for f in FIELD_CHANGES:
        typ = f.type + (' 或 null' if f.nullable else '') + (f'（{", ".join(f.values)}）' if f.values else '') + \
            (f'（{f.lo}..）' if f.type == 'int' and f.lo else '')
        readers = ', '.join(READS[(f.producer, f.kind, f.name)])
        out.append(f'| {f.producer} | `{f.kind}` | `{f.name}` | {typ} | {_cell(f.contract)} | {readers} |')
    for producer, kind, name, why in REMOVED_FIELDS:
        out.append(f'| {producer} | `{kind}` | ~~`{name}`~~（删除） | — | {_cell(why)} | — |')
    out += ['', '| 生产者改动（阶段 B） | 种类 | 新增字段 | 改动 |', '| --- | --- | --- | --- |']
    for c in PRODUCER_CHANGES:
        out.append(f'| {c.at} | {f"`{c.kind}`" if c.kind else "（行为）"} | {", ".join(c.fields) or "—"} | '
                   f'{_cell(c.change)} |')
    points, undeclared = conformance()
    out += ['', '| 写入点 | 种类 | 该处可能的（机器, 状态） → 行 | 上下文 |', '| --- | --- | --- | --- |']
    for w, (_, _, cells) in zip(WRITE_POINTS + PLANNED_WRITE_POINTS, points):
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
