"""M4-T10 S2-A: pure evaluators of the TUI round (AC-064-02, AC-015-05, the M4-T10 done_when; plan P2-L, P3, P5, P11).

rss_phase_ticks: label the VmRSS sampler's ticks (rss_poll.py) by the driver's active and idle windows for
    judge.rss_bounds; the sampler's clock is the driver's (boot_id, time namespace), a tick outside every window is not
    counted, a tick inside one belongs to the round's host and TUI (pid, start_time) and to no gone process.
marker_clause: AC-064-02 "首/中/尾唯一标记 ... 所有标记可达": every marker, with the producer's exact nonce, reached in
    Workspace and in Focus after the action that reached it; first and last also by paging ("末页", "往返滚动").
anchor_clause: AC-064-02 "锚点稳定": every round trip returns to the same anchor (row, text, block), in both views; an
    edit made while events commit leaves the top transcript row where it was.
cache_clause: AC-064-02 "在途页≤2" and "初始不回放百万正文" as a counting proxy on the TUI's host socket observes them
    (lead ruling Q5 (i); the retained "描述≤1000/正文≤4MiB" are the debug half's at S4, Q5 (ii)): at most 2 page
    requests in flight from request start to body end, every body page <= 256 KiB, every descriptor page limit 1-500,
    and attach to the first stable screen reads at most one getRun, <= 1000 descriptors and <= 4 MiB of body pages, with
    no SSE replay that carries a body of an event at or before the attach head (Q6).
detach_clause: done_when "writer忙时脱离≤1s" (lead ruling Q11): 5 samples, each <= 1 s from the Enter on 脱离 to the
    later of the TUI's exit and the outer screen's restore; each with its busy proof (the writer's lock held across the
    sample, a SendInput outstanding at the Enter), else OBSERVATION_INVALID; no command but that SendInput.
start_identity: lead ruling R-106: the reader of each sample's start_mono_ns is the outer timer (input) or the load
    agent on the driver's clock (event: boot_id and time namespace, as derive.evaluate's CLOCK_IDENTITY), never the
    renderer.
record_problems: the shape of m4/tui/record.json's `record` (collect.subrecord(evidence, 'tui', record, raw)).

Facts only: no file, process or clock access. The caller verifies each raw file (collect.checked_file) and passes what
it read. Each evaluator returns derive.result(): PASS only when the facts prove every obligation; a missing or
malformed fact is FAIL (OBSERVATION_INVALID, SAMPLE_INVALID or the clause's own reason), never a PASS on fewer facts.
The numbers the spec states are module constants, not parameters. Nothing here registers an obligation:
derive.REQUIRED keeps TEST-015-05 and TEST-064-02 release None (NOT_DELIVERED), and the detach result is a done_when
fact that never becomes a test row; every result stays inside m4/tui/record.json until S4 wires the clauses.
"""
from __future__ import annotations
import judge
from derive import result

# AC-064-02 When "开Workspace/Focus"; Given "首/中/尾唯一标记"; plan P4: M4T10-FIRST-<nonce>, -MIDDLE-, -LAST-.
VIEWS = ('workspace', 'focus')
MARKERS = ('first', 'middle', 'last')
MARKER_PREFIX = 'M4T10'
VIAS = ('search', 'page')
PAGED_MARKERS = ('first', 'last')   # "末页" reaches the last marker and the round trip the first, by paging

# CR-028 l.96: "新客户端最多缓存 1000 个块描述、4 MiB 正文、2 个在途页面请求；每页正文最多 256 KiB"; "分页 limit 沿用缺省
# 100、合法 1–500" (the client's constants: crates/hoh-client/src/block_action.rs MAX_CACHED_DESCRIPTORS ..).
MAX_DESCRIPTORS = 1000
MAX_BODY_BYTES = 4 * 1024 * 1024
MAX_IN_FLIGHT_PAGES = 2
MAX_PAGE_BYTES = 256 * 1024
MAX_PAGE_LIMIT = 500
PAGE_KINDS = ('descriptors', 'body')   # every page request counts toward the in-flight bound ("2 个在途页面请求")
REQUEST_KINDS = PAGE_KINDS + ('run', 'events', 'command', 'other')

# M4-T10 done_when "参考测量含writer忙时脱离≤1s"; CR-028 §5.1 "writer busy期间脱离 ≤1s"; lead ruling Q11: 5 samples, the
# limit applies to each (max, not p95), a sample without busy proof is OBSERVATION_INVALID (FAIL, no retry over it).
DETACH_LIMIT_NS = 1_000_000_000
DETACH_SAMPLES = 5
DETACH_COMMANDS = ['SendInput']   # the one command a detach sample carries: its outstanding SendInput

START_KINDS = ('input', 'event')

# m4/tui/record.json: the record collect.subrecord(evidence, 'tui', record, raw) binds with the raw sample files.
TUI_CLAUSES = ('input', 'event', 'windows', 'start_identity', 'rss', 'markers', 'anchors', 'cache')
RECORD_KEYS = ('gate', 'mode', 'clauses', 'detach', 'identities', 'clocks', 'seconds', 'failures')
RECORD_IDENTITIES = ('timer', 'renderer', 'host')
DECISION_STATUSES = ('PASS', 'FAIL', 'NOT_RUN')

_INVALID = (KeyError, TypeError, ValueError, AttributeError, IndexError)


def rss_phase_ticks(ticks: list[dict], windows: list[dict], clocks: dict, processes: dict) -> dict:
    """The sampler's ticks {t_mono_ns, slot, source, host, tui} labelled for judge.rss_bounds.

    `windows`: the driver's [{phase, start_mono_ns, end_mono_ns}], exactly one per phase of judge.RSS_PHASE_NS (active,
    idle), start < end, not overlapping (else WINDOWS_INVALID). `clocks`: {'sampler', 'driver'} clock identities; both
    present and equal, else CLOCK_IDENTITY (the windows are on the driver's clock, the ticks on the sampler's).
    `processes`: {'host', 'tui'} the round's (pid, start_time). A tick in [start, end] (both inclusive) gets that phase;
    a tick outside every window is not counted (`outside`). Inside a window a role whose process is gone fails
    RSS_PROCESS_GONE and a role of another identity fails RSS_IDENTITY (a reused pid is another process). PASS carries
    `ticks` (each tick with its phase, in order), `counted` per phase and `outside`."""
    raise NotImplementedError


def marker_text(marker: str, nonce: str) -> str:
    """The exact text of a marker the block producer wrote (plan P4): M4T10-FIRST-<nonce>, -MIDDLE-, -LAST-."""
    raise NotImplementedError


def marker_clause(facts: dict) -> dict:
    """AC-064-02 "所有标记可达" from the driver's reach facts {nonce, reaches: [{marker, view, via, action_mono_ns,
    frame_mono_ns, row, text}]} (one clock, the driver's). A reach counts only when its frame came after its action
    (frame_mono_ns > action_mono_ns: a sighting before the action does not count) and its text is exactly the marker
    with the producer's nonce (an older block's marker does not count). Every marker needs a counted reach in Workspace
    and in Focus, and first and last a counted reach by paging in each view; else MARKER_UNREACHED naming the marker,
    view and (for paging) via. A malformed reach is OBSERVATION_INVALID."""
    raise NotImplementedError


def anchor_clause(facts: dict) -> dict:
    """AC-064-02 "锚点稳定" from the driver's facts {round_trips: [{view, before, after}], edits: [{before, after,
    committed}]}; an anchor is {row, text, block} as the outer screen showed it. Every round trip returns to the same
    anchor (row, text and block, not a row count), else ANCHOR_LOST; every edit leaves the top transcript row as it
    was, also while events commit, else ANCHOR_MOVED. Observed, not vacuous: each view needs a round trip and at least
    one edit needs committed >= 1 (ANCHOR_UNOBSERVED)."""
    raise NotImplementedError


def cache_clause(facts: dict) -> dict:
    """AC-064-02 "在途页≤2" and "初始不回放百万正文" (lead rulings Q5 (i), Q6) from the counting proxy's facts:
    requests [{kind, start_mono_ns, headers_mono_ns, end_mono_ns (body end; null: never ended), bytes, limit, items,
    range: [first, last]}], attach {start_mono_ns, stable_mono_ns, head_seq}, sse_frames [{seq, body_bytes}].

    Pages (kind descriptors or body): at no instant more than 2 in flight, each from its request start to its body end
    (an unended page stays in flight), CACHE_IN_FLIGHT; a body page's range is bounded and <= 256 KiB, as are its bytes,
    CACHE_PAGE_BYTES; a descriptor page's limit is 1-500 and its items <= limit, CACHE_PAGE_LIMIT. Attach to the first
    stable screen (requests that start in [attach.start, attach.stable]): at most one getRun, at most 1000 descriptors,
    at most 4 MiB of body pages, else ATTACH_READS; an SSE frame of seq <= head_seq that carries a body is a replay of
    a body, INITIAL_REPLAY. No body page at all is CACHE_UNOBSERVED. The retained descriptors and body bytes are not
    observable from outside the TUI: the debug half's (Q5 (ii)), with the release RSS as corroboration (Q5 (iii))."""
    raise NotImplementedError


def detach_clause(samples: list[dict], clocks: dict) -> dict:
    """The done_when "writer忙时脱离≤1s" reference samples (lead ruling Q11), each {enter_mono_ns (the Enter on 脱离),
    exit_mono_ns (the TUI's exit), restore_mono_ns (the outer screen's ESC[?1049l), lock {held_from_mono_ns,
    held_until_mono_ns} (the lock poller's contiguous span of the host's write lock), send_input {start_mono_ns,
    response_mono_ns or null}, commands [the command names the TUI sent during the sample]}. `clocks`: the clock
    identity of every source of these times ('driver' and the others), all equal, else CLOCK_IDENTITY.

    The end is the later of exit and restore. Busy proof, else OBSERVATION_INVALID (FAIL; never skipped or retried
    over): the lock held from at or before the Enter to at or after the end, and the SendInput started at or before
    the Enter and not answered by then. Its commands are exactly that SendInput, else DETACH_COMMAND (a PauseRun or
    CancelRun from a detach fails). Each sample's end - Enter <= 1 s (inclusive), else DETACH_LATENCY. Exactly
    DETACH_SAMPLES samples, else DETACH_SAMPLE_COUNT. A reference sample of the release run only: a debug run is never
    judged against the 1 s (done_when "普通debug不以1s抖动判失败")."""
    raise NotImplementedError


def start_identity(kind: str, samples: list[dict], readers: dict, clocks: dict) -> dict:
    """Lead ruling R-106: every sample's start_reader {pid, start_time} is the process that read its start_mono_ns.
    input: the outer timer itself (readers['timer']; it reads both ends on one clock), else START_READER. event: the
    load agent (readers['agent']), whose clock is the driver's: clocks['agent'] and clocks['driver'] both present and
    equal (boot_id, time namespace; derive.evaluate's CLOCK_IDENTITY), else CLOCK_IDENTITY. The renderer
    (readers['renderer']) is never a start reader (RENDERER_CLOCK). No samples is OBSERVATION_INVALID."""
    raise NotImplementedError


def record_problems(record) -> list[str]:
    """What is wrong with the `record` of m4/tui/record.json (collect.subrecord(evidence, 'tui', record, raw)); [] when
    it has the shape: exactly RECORD_KEYS; gate (bool) and the matching mode (collect.check_mode); clauses: exactly
    TUI_CLAUSES, each a decision (derive.result: status PASS with no reason, or FAIL/NOT_RUN with a reason; a clause
    not yet delivered is NOT_RUN with its reason); detach: a decision (done_when, never a test row); identities: timer,
    renderer and host, each {pid, start_time} or null; clocks: name -> {boot_id, time_ns} or null, 'driver' included;
    seconds: step -> non-negative number; failures: a list of strings."""
    raise NotImplementedError
