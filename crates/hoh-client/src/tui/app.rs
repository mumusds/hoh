//! The Workspace shell's state, keys and screen (ADR-014; docs/adr/ADR-031.md decision 13). It is opened with the
//! project's host connected: the top bar shows the project, the mode, the run attached (none at first) and the
//! project's baseline, and the body lists the runs. Enter records the line in the project's history; unattached, text
//! starting with `/` is the Workspace's own (`/resume` opens the selector of the runs not ended, the one `hoh attach`
//! opens; mode commands choose the next run's mode) and other text asks for a new run, which the shell then attaches; attached,
//! Enter sends plain text as input; mode commands and Shift+Tab ask SetMode (ADR-036). What is asked of the host is queued as a [`Request`], which the
//! loop does in order. The Ctrl+C choice offers only "脱离" with no run attached; attached (docs/adr/ADR-021.md decision
//! 10) the run's events are shown and counted on the status bar, and the choice also offers "暂停" and "取消任务".

mod bindings;
pub(crate) mod blocks;
mod click;
mod status_page;
mod timeline_range;
mod timeline_view;
pub(super) mod transcript;
#[cfg(test)]
mod transcript_tests;
mod viewport;

use super::actions::{ACTIONS, Action};
use super::canvas;
use super::editor::{Editor, cells as grapheme_cells};
use super::history::History;
use super::icons::{Icon, IconSet};
use super::style::{Look, Status, marked};
use crate::input_model::guard::{self, Edit, Guard};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

/// What the user chose in the Ctrl+C choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Close the client; accepted runs go on, nothing is sent.
    Detach,
    /// Pause the attached run (PauseRun) and stay.
    Pause,
    /// Cancel the attached run (CancelRun) and stay.
    Cancel,
}

/// What the user asked of the host, done by the loop in the order asked (docs/adr/ADR-031.md decision 13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// StartRun with this goal (Enter, unattached), then attach the new run.
    Start { goal: String, mode: String },
    /// Change the attached run through SetMode.
    SetMode(String),
    /// Cycle when performed, so consecutive keys observe the preceding request.
    CycleMode,
    /// SendInput with this text to the attached run (Enter, attached), or to the run a `Start` before it starts.
    Input(String),
    /// STEER to an explicitly resolved role; the host owns its binding and delivery epoch.
    InputTo { role: String, text: String },
    /// Read the latest team and running task roles before resolving a target.
    ResolveTarget {
        name: String,
        text: String,
        draft: String,
        role_only: bool,
    },
    /// Answer a particular persisted question with an explicitly selected choice.
    Answer { question_id: String, choice: String },
    /// A specification rejection with the user's requested changes.
    RejectDraft { question_id: String, note: String },
    /// Attach this run (chosen in the selector).
    Attach(String),
}

/// Follow-up `GET /v1/runs/{run_id}/inputs` page requested lazily on scroll (CTO Q6, M4T02S3-102).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputsPageRequest {
    pub run_id: String,
    pub watermark: i64,
    pub limit: usize,
    pub cursor: String,
}

/// A run as list_runs gives it (docs/adr/ADR-031.md decision 13).
#[derive(Debug, Clone)]
struct Listed {
    run_id: String,
    state: String,
    label: String,
    blocked_reason: Option<String>,
    goal: Option<String>,
    created_at: String,
    /// A COMPLETED run's candidate accepted last: its commit and the seq it was accepted at.
    accepted: Option<(String, i64)>,
}

impl Listed {
    fn of(item: &Value) -> Listed {
        let text = |key: &str| item[key].as_str().map(str::to_owned);
        let state = text("state").unwrap_or_default();
        Listed {
            run_id: text("run_id").unwrap_or_default(),
            label: text("label").unwrap_or_else(|| state.clone()),
            state,
            blocked_reason: text("blocked_reason"),
            goal: text("goal"),
            created_at: text("created_at").unwrap_or_default(),
            accepted: item["accepted"]["git_commit"]
                .as_str()
                .zip(item["accepted"]["seq"].as_i64())
                .map(|(commit, seq)| (commit.to_owned(), seq)),
        }
    }

    /// In a terminal state: not attachable, listed after the others.
    fn ended(&self) -> bool {
        crate::follow::TERMINAL.contains(&self.state.as_str())
    }

    /// `<short id>  <label>  <blocked reason?>  <goal>`, the label through the status presentation (`BLOCKED [#]`,
    /// ADR-041 decisions 13 and 80). The layout cuts it to the body width.
    fn spans(&self, look: Look) -> Line<'static> {
        let mut spans = vec![Span::raw(self.run_id.chars().take(8).collect::<String>())];
        for (part, label) in [
            (Some(&self.label), true),
            (self.blocked_reason.as_ref(), false),
            (self.goal.as_ref(), false),
        ] {
            let Some(part) = part.filter(|p| !p.trim().is_empty()) else {
                continue;
            };
            spans.push(Span::raw("  "));
            let part: String = part
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            if label {
                spans.extend(look.token(&part));
            } else {
                spans.push(Span::raw(part));
            }
        }
        Line::from(spans)
    }

    /// [`Self::spans`] cut to `width` cells. The run picker uses this; the body layout cuts its own copy.
    fn line(&self, width: usize, look: Look) -> Line<'static> {
        let line = self.spans(look);
        let shown = cut_source(&line.to_string(), width, look.icons);
        clip(line, &shown)
    }
}

/// One typed block of the body (ADR-041 DC-M4T02c). The latest exchange is a
/// [`BodyBlock::Exchange`], identified when it was written, not by where it sits in the list
/// afterwards. Named apart from ratatui's `Block` widget.
#[derive(Clone)]
enum BodyBlock {
    /// Rows kept at the very bottom, under the latest exchange: the neutral `提交中…` marker and
    /// a refused submission's reason (M4T02S4-202 item 5). Later notices cannot push them off.
    Pinned(String),
    /// Run list, anchor, focus and drawer rows. The layout cuts each to one line, keeping its spans' styles.
    Prefix(Line<'static>),
    /// A Focus/Timeline fact remains on its source page until laid out.
    Descriptor {
        source: viewport::Descriptor,
        marked: bool,
        id: Owner,
        prefix: bool,
    },
    /// The live input-state band. Each visible fact takes one line.
    Input,
    /// The attached history, indexed by visual row without copying its text.
    History,
    /// An event or an older message. The layout wraps it.
    Notice(String),
    /// A block with an identity on screen, wrapped like a notice; every row it is laid on carries `id`, so the frame's
    /// hit map can name it (M4-T07 S3c). The Timeline list rows; T05 S5a adds the Workspace and Focus blocks.
    Owned { id: String, text: String },
    /// A row of a block with an identity among the prefix rows, cut to one line like them: the Focus's block rows in
    /// the one pane, which keep their place under the Focus's header and between its Attempt boundaries (T05 S5a).
    OwnedPrefix { id: String, text: String },
    /// Unanswered Plan questions and the selection hint. Reserved with the exchange so an
    /// event flood cannot push them off the frame (every size class that has a body row).
    /// Each row wraps in its line's style: the selected choice in the look's selected style.
    Questions(Vec<Line<'static>>),
    /// The latest exchange. It keeps its own text; nothing here is an index into `messages`.
    Exchange {
        /// The content block of its text, once the host's echo named it (S5B R-101).
        id: Owner,
        user: String,
        answer: Option<String>,
        error_title: Option<String>,
        error: Option<String>,
    },
}

/// One result of a submission (ADR-041 DC-M4T02d). An error names the title the summary keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub text: String,
    pub error_title: Option<String>,
}

/// A submission result normally announces itself. When a committed event
/// owns the result, return the announcement to that event for pricing.
pub enum OutcomeDelivery<'a> {
    Notice(Outcome),
    Event(Outcome, &'a mut Option<String>),
}

impl From<Outcome> for OutcomeDelivery<'_> {
    fn from(outcome: Outcome) -> Self {
        Self::Notice(outcome)
    }
}

impl Outcome {
    pub fn answer(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error_title: None,
        }
    }

    pub fn error(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error_title: Some(title.into()),
        }
    }
}

/// Graphemes kept of the user text on a late result. Display width stays in the layout (`cut`);
/// this only bounds the stored line so a wrapped submission is not copied back (M4A-253).
const LATE_QUOTE_GRAPHEMES: usize = 24;

/// A result that arrived after its exchange left the reserved block. The quote is a short
/// summary so the line still names the submission (M4A-253).
fn attribute_late(user: &str, line: &str, icons: IconSet) -> String {
    let quote = user.strip_prefix("你：").unwrap_or(user);
    format!("答复「{}」：{line}", summarize_quote(quote, icons))
}

/// What a settled exchange keeps of its user line: enough for [`attribute_late`] to quote and to see that there was
/// more, at most 1 KiB.
fn late_quote(user: &str) -> String {
    let starts = user
        .grapheme_indices(true)
        .map(|(at, text)| at + text.len());
    let end = starts.take(LATE_QUOTE_GRAPHEMES + 3);
    let end = end.take_while(|end| *end <= 1024).last().unwrap_or(0);
    user[..end].to_owned()
}

/// At most [`LATE_QUOTE_GRAPHEMES`] graphemes, then `…` when the submission is longer.
fn summarize_quote(quote: &str, icons: IconSet) -> String {
    let mut end = quote.len();
    for (count, (index, _)) in quote.grapheme_indices(true).enumerate() {
        if count == LATE_QUOTE_GRAPHEMES {
            end = index;
            break;
        }
    }
    if end == quote.len() {
        quote.to_owned()
    } else {
        format!("{}{}", &quote[..end], Icon::Ellipsis.glyph(icons))
    }
}

/// One submission. The text lives here, not at an index into [`App::messages`].
#[derive(Debug, Clone)]
struct Exchange {
    id: String,
    aliases: Vec<String>,
    /// The user line, already prefixed with `你：`. Once settled only its start, which a late result quotes: the row has
    /// the text.
    user: String,
    answer: Option<String>,
    error_title: Option<String>,
    error: Option<String>,
    /// Moved into `messages` when a newer submission opened. A result that arrives after that
    /// is one attributed line, not a bare answer (M4A-253).
    settled: bool,
    /// The transcript rows it settled into, by identity: its text, then its results. Empty when none is there.
    rows: std::ops::Range<u64>,
    /// The bytes of its text in that row.
    row_bytes: usize,
}

impl Exchange {
    /// One submission at the bottom of the pane.
    fn new(id: String, aliases: Vec<String>, user: String, answer: Option<String>) -> Self {
        Self {
            id,
            aliases,
            user,
            answer,
            error_title: None,
            error: None,
            settled: false,
            rows: 0..0,
            row_bytes: 0,
        }
    }

    /// The bytes of its text that are in memory, here or in its row.
    fn held(&self) -> usize {
        self.user.len() + self.row_bytes
    }

    /// The ids the content block of its text can have: the host names it by the input's id.
    fn blocks(&self) -> Vec<String> {
        let ids = self.aliases.iter();
        ids.map(|id| hoh_core::ids::child_id(id, "public"))
            .collect()
    }
}

/// Which transcript rows show the texts sent from this terminal ([`App::own_texts`]).
#[derive(Debug, Default, PartialEq, Eq)]
struct OwnTexts {
    /// Event rows of an echo whose text its exchange draws.
    taken: Vec<std::ops::Range<u64>>,
    /// The row of each settled text and the block it shows.
    settled: Vec<(u64, String)>,
}

impl OwnTexts {
    fn takes(&self, row: u64) -> bool {
        self.taken.iter().any(|rows| rows.contains(&row))
    }
}

/// A host-bound submission's state (ADR-041 S4 decisions 35 and 44; DC-M4T02S4b item 1). It changes
/// only in [`App::settle`], by a [`Fact`]. `Accepted` and `Refused` are final for its ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    /// In flight and outside the transcript, until the host's 202 or an event naming one of its ids.
    Pending,
    /// The host accepted a command of this submission. Its exchange is open.
    Accepted,
    /// A pre-acceptance failure of the worker path. The draft and target are the user's; no
    /// exchange, history entry or acceptance fact.
    Refused,
    /// A deterministic local refusal before any POST, recorded as an exchange with an error as
    /// before AC-010-03.
    Discarded,
}

/// What every handler tells the submission state machine (DC-M4T02S4b item 1).
/// [`App::settle`] is the one function that changes a submission's state: no handler decides
/// acceptance or refusal by itself, by body text or by a seq floor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fact {
    /// The draw thread bound `command_id` to the submission before the worker POSTs it.
    Bound { command_id: String },
    /// The worker's 202. `command_id` is the id the host accepted: the bound one, or the new
    /// UUID of a recovered retry; `None` for a StartRun, whose answer names the run.
    Accepted { command_id: Option<String> },
    /// A committed event of the run, with the command id and the input id it carries, if any.
    /// The submission it names is found by these ids, not by the exchange id.
    Event {
        command_id: Option<String>,
        input_id: Option<String>,
    },
    /// A pre-acceptance failure of the worker path: a host error, a 503, transport, a read
    /// error, a panic or a gone worker. `line` says why.
    Failed { line: String },
    /// A deterministic local refusal before any POST: no attached Run, a missing target or
    /// body, an unknown target. `line` says why. Should an attempt have been POSTed after all,
    /// this is a failure: the draft and target are kept.
    LocalRefusal { line: String },
    /// The user withdrew the submission before any POST (the target picker was closed).
    Withdrawn,
    /// PauseRun or CancelRun's result from the worker: its exchange opens with it.
    Control { kind: String, line: String },
}

/// One host-bound submission, from Enter to its final state (ADR-041 S4 decisions 35 and 40).
/// While [`State::Pending`] it is outside the transcript: no `你：`, no `→ role` and no history
/// entry. Effects name it by `exchange_id`, never by `latest_id` (M4T02S4-106).
#[derive(Debug, Clone)]
struct Submission {
    /// The exchange id the accepted submission takes.
    exchange_id: String,
    /// The editor bytes at Enter: the user line and the history entry once accepted.
    draft: String,
    /// `→ role` once the target is resolved, drawn with the accepted exchange.
    answer: Option<String>,
    /// Every attempt: the pre-bound command id, and the new UUID of a recovered retry once its
    /// 202 names it, each with the state of its receipt. An event carrying a command id or its
    /// `input` child id is this submission's acceptance, whatever its text; no other evidence is
    /// (DC-M4T02S4b item 1). The receipt state lives here, with the id: a refused submission
    /// retires its attempts, and an id whose receipt was seen is never awaited again
    /// (M4T02S4-500, 601).
    attempts: Vec<Attempt>,
    state: State,
    /// The newest seq applied at Enter: no event up to it can be of this submission. It keeps blocks
    /// ([`App::hold_texts`]) and is no evidence of an acceptance.
    after: i64,
}

impl Submission {
    /// The attempt a command id or its `input` child id names.
    fn attempt(&self, id: &str) -> Option<&Attempt> {
        self.attempts.iter().find(|attempt| attempt.names(id))
    }

    /// Whether a command id or its `input` child id is one of this submission's attempts.
    fn names(&self, id: &str) -> bool {
        !id.is_empty() && self.attempt(id).is_some()
    }

    /// Whether no command was ever bound: no POST was made for this submission.
    fn unposted(&self) -> bool {
        self.attempts.is_empty()
    }

    /// Every id of every attempt, each with its `input` child id: the exchange's aliases.
    fn aliases(&self) -> Vec<String> {
        self.attempts
            .iter()
            .flat_map(|attempt| [attempt.command_id.clone(), attempt.input_id()])
            .collect()
    }

    /// Add `command_id` as an attempt unless it is known. Its receipt is `Seen` when an event
    /// already carried that id while no submission knew it: the id is then never awaited.
    fn bind(&mut self, command_id: &str, seen: &[String]) {
        if self.names(command_id) {
            return;
        }
        let input = hoh_core::ids::child_id(command_id, "input");
        let receipt = if seen.iter().any(|id| id == command_id || id == &input) {
            Receipt::Seen
        } else {
            Receipt::Unseen
        };
        self.attempts.push(Attempt {
            command_id: command_id.to_owned(),
            receipt,
        });
    }
}

/// One command id of a submission, with the state of its receipt.
#[derive(Debug, Clone)]
struct Attempt {
    command_id: String,
    receipt: Receipt,
}

impl Attempt {
    /// The input child id: the host names an accepted input and an intake rejection by it (M4A-251).
    fn input_id(&self) -> String {
        hoh_core::ids::child_id(&self.command_id, "input")
    }

    /// Whether `id` is this attempt's command id or its `input` child id.
    fn names(&self, id: &str) -> bool {
        id == self.command_id || id == self.input_id()
    }
}

/// Whether a command id's acceptance event has come (M4T02S4-500, 601). The awaited ids are the
/// `Unseen` attempts of the submissions: nothing outside the submissions keeps a set of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Receipt {
    /// No event carried this id yet: its receipt is awaited.
    Unseen,
    /// An event carried this id: the receipt was recorded, and the id is never awaited again.
    Seen,
    /// The host refused this attempt (a 409 on the first POST), the intake, or the whole
    /// submission. No event will name it; one that does is only a host fact.
    Retired,
}

/// One exchange as the state machine's tests compare it: user line, aliases, answer, error.
#[cfg(test)]
pub(crate) type ExchangeSummary = (String, Vec<String>, Option<String>, Option<String>);

/// One row of the transcript (the message area), with the identity it was written under. Rows
/// are removed by that identity, never by their text (M4T02S4-501).
#[derive(Debug, Clone)]
struct Row {
    id: u64,
    // Summaries may themselves fill the byte budget. Keep a single
    // normalized owner and refer to it from the prefix until both are evicted.
    summary_seq: Option<i64>,
    breaks: std::cell::RefCell<viewport::Breaks>,
    text: String,
    /// The public content block this event row belongs to (M4-T05 S5a), when its kind is one.
    block: Option<String>,
}

/// The window [`layout_body`] fills. `scroll_from_end` is how many rows above the tail the window
/// sat when the document was `scroll_doc` rows long. Lines appended after that stay below the
/// window, so a page the user already reached does not slide off.
struct BodyWindow {
    heading: Option<String>,
    width: usize,
    height: usize,
    scroll_from_end: usize,
    scroll_doc: usize,
    icons: IconSet,
}

/// Visible lines, how far that document can scroll, and how many rows one page moves.
/// Painting and paging share these values. `page` is the scrollable window, not the rows the
/// latest exchange keeps.
struct Laid {
    lines: Vec<Line<'static>>,
    /// The block each of `lines` shows, index for index (M4-T07 S3c). Only [`Laid::push`] fills the two, so they
    /// cannot drift apart.
    owners: Vec<Owner>,
    scroll_max: usize,
    page: usize,
    /// Rows in the scrollable document. The next page step shares this length.
    doc_len: usize,
    /// Where the blocks sit in the scrollable document and the window over it.
    reveal: Reveal,
}

/// The block a laid row shows when that block has an identity on screen ([`BodyBlock::Owned`]).
type Owner = Option<String>;

/// One frame's scrollable document as its layout placed it (M4-T05 S5a DC-T05S5A-FIX1 rule 4): a selection change
/// scrolls its block into view from this stored layout, as a page step does (DC-M4T02c).
#[derive(Debug, Clone, Default)]
struct Reveal {
    /// Owned ranges in the scrollable document, including offscreen rows.
    owners: viewport::Owners,
    /// The main pane's measured order, shared with the next frame while reading.
    order: Option<PageOrder>,
    /// Rows of the document the window shows, and how far above the document's end that window ends.
    room: usize,
    from_end: usize,
    /// Original offset when this frame revealed a clipped expansion.
    pinned_parent: Option<usize>,
    /// Question rows above the window, consumed by a scroll before the document, and the ones below it.
    question_overflow: usize,
    question_below: usize,
    /// Rows above the dialogue (e.g. older input states) are not part
    /// of the distance to the oldest loaded Run event.
    before_dialogue: usize,
    /// The block whose notice this frame drew under its first row (S5AF2-R-200): a notice of another block is one row
    /// the next frame adds.
    noticed: Option<String>,
    /// The selected open block's body in this window, and the row of the document after its page.
    body: Option<(blocks::Shown, usize)>,
    /// The rows of the document in this window: an order that was pinned can end where the next one does, over others.
    rows: viewport::Rows,
}

/// The last painted frame: it decides whether a pane is covered, which receipts are old and what V8 keeps (V9, ADR-041
/// decision 45); [`blocks::Blocks`] has its rows of the open block. From `at_end` on it is the Workspace's list, as it
/// was painted last (T05-VIEW-1).
#[derive(Debug, Default)]
struct Painted {
    /// A fullscreen block was the main pane; the list was.
    hidden: bool,
    listed: bool,
    at_end: bool,
    size: (u16, u16),
    doc: usize,
    list: Reveal,
    /// The newest row painted in a window that reached the end of the list.
    newest: Newest,
    /// The receipts of copies after so many are new (V8a).
    receipts: u64,
    /// This block has its first row in the window: the pane went to its end for it, or a renewed attachment did.
    back: Option<String>,
}

/// The newest event, by its seq, which a renewed connection keeps, and the newest row that is none, by its id.
type Newest = (i64, u64);

/// What the reader did, written by their own acts and by no paint (V8, ADR-041 decision 45).
#[derive(Debug, Default)]
struct Reader {
    /// The newest row that had been painted at the end of the list when they selected a block.
    seen: Newest,
    /// A step moved the window to the end of the list since, or they sent a text: no block is kept in it.
    gone: bool,
}

impl Painted {
    /// How many rows of the window were above the first one of the block `id`, when that was in it.
    fn above(&self, id: &str) -> Option<usize> {
        if self.back.as_deref() == Some(id) {
            return Some(0);
        }
        let room = self.list.room;
        let start = self.doc.saturating_sub(self.list.from_end + room);
        let above = self.list.owners.bounds(id)?.0.checked_sub(start);
        above.filter(|above| *above < room)
    }
}

#[derive(Debug, Clone, Copy)]
struct PageOrder {
    split: viewport::Split,
    width: usize,
    prefix: usize,
    inputs: usize,
    extra: usize,
    next_row: u64,
    /// A list selection can pin the page even at zero scroll. A page key
    /// records a new scroll_doc, ending that pin when it reaches the tail.
    selected_tail: Option<usize>,
}

impl Reveal {
    /// Move just far enough to keep a visible selection with its expansion.
    /// Use the measured rows, without following an offscreen selection.
    fn expansion_offset(
        &self,
        app: &App,
        doc: usize,
        from_end: usize,
        previous: Option<&FrameBody>,
    ) -> Option<usize> {
        if app.view != View::Workspace || app.timeline_active() || from_end == 0 {
            return None;
        }
        let id = &app.blocks.anchor()?.block_id;
        if !app.blocks.is_expanded(id) {
            return None;
        }
        let (first, last) = self.owners.bounds(id)?;
        let end = doc.saturating_sub(from_end);
        if (end.saturating_sub(self.room)..end).contains(&first) && last >= end {
            // Appending below an already clipped block is not an open or load.
            // Only growth reconciliation supplies a previous frame. A deliberate
            // page back can still reveal an unchanged expansion.
            if previous.is_some_and(|old| {
                old.doc_len.saturating_sub(old.reveal.from_end) == end
                    && old.reveal.owners.bounds(id) == Some((first, last))
            }) {
                return None;
            }
            Some(doc - (last + 1).min(first + self.room))
        } else {
            None
        }
    }
}

impl Laid {
    fn empty(scroll_max: usize, page: usize, doc_len: usize) -> Self {
        Self {
            lines: Vec::new(),
            owners: Vec::new(),
            scroll_max,
            page,
            doc_len,
            reveal: Reveal::default(),
        }
    }

    /// One more row under the others, with the block it shows. The line keeps its spans; `owner` is
    /// the hit-map id when the row shows an owned block (M4-T07 S3c).
    fn push(&mut self, line: Line<'static>, owner: Owner) {
        self.lines.push(line);
        self.owners.push(owner);
    }
}

/// Which size class [`App::plan_frame`] chose. Painting does not decide again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameClass {
    Tiny,
    Compact,
    Standard,
}

/// One frame's body rectangle, lines and scroll bound (ADR-041 DC-M4T02c).
#[derive(Debug, Clone)]
struct FrameBody {
    class: FrameClass,
    lines: Vec<Line<'static>>,
    main: Rect,
    cover: Rect,
    extras: Vec<(Rect, Vec<Line<'static>>)>,
    scroll_max: usize,
    doc_len: usize,
    /// Rows a PageUp or PageDown moves: the scrollable window of this frame's layout.
    page: usize,
    /// The hit map (M4-T07 S3c): one rectangle per row of `lines` that shows a block with an identity, with that
    /// block's id. Line i is painted on row `main.y + i` across `main`, so that row is its rectangle; a detail pane's
    /// rows (the Focus's, M4-T05 S5a) are laid the same way in their own rectangle.
    hits: Vec<(Rect, String)>,
    /// The top-most layer [`App::cover`] painted over `cover` in this frame. A click inside `cover` goes to it, never
    /// to the body under it.
    covered_by: Option<Layer>,
    /// Where the search layer draws. None on a 1×1 frame.
    search_row: Option<Rect>,
    top: Rect,
    /// The Workspace's team summary under the top bar (standard frames only), with its rows.
    band: Rect,
    band_lines: Vec<String>,
    editor: Rect,
    /// Factual statusline bar above the editor (standard frames with `projection.progress`).
    status_bar: Rect,
    status: Rect,
    /// Factual statusline lines rendered from one getRun H.
    status_lines: Vec<String>,
    /// Optional statusline field names omitted on narrow screens (listed on the Status page).
    status_omitted: Vec<String>,
    /// The main pane's document as this frame laid it out (DC-T05S5A-FIX1 rule 4).
    reveal: Reveal,
}

impl Default for FrameBody {
    fn default() -> Self {
        Self {
            class: FrameClass::Tiny,
            lines: Vec::new(),
            main: Rect::default(),
            cover: Rect::default(),
            extras: Vec::new(),
            scroll_max: 0,
            doc_len: 0,
            page: 0,
            hits: Vec::new(),
            covered_by: None,
            search_row: None,
            top: Rect::default(),
            band: Rect::default(),
            band_lines: Vec::new(),
            editor: Rect::default(),
            status_bar: Rect::default(),
            status: Rect::default(),
            status_lines: Vec::new(),
            status_omitted: Vec::new(),
            reveal: Reveal::default(),
        }
    }
}

/// The latest exchange, copied out of a [`BodyBlock`] so the layout can own it.
#[derive(Debug)]
struct HeldExchange {
    id: Owner,
    user: String,
    answer: Option<String>,
    error_title: Option<String>,
    error: Option<String>,
}

/// One body layout (ADR-041 DC-M4T02c). Every block is cut or wrapped at `width`.
///
/// Runs, drawers, inputs and notices fill the rows left after the latest exchange. That exchange
/// is drawn at the bottom whenever `height` is at least one: the whole block when it fits and still
/// leaves a row for the scrollable document (when `height` is at least two), otherwise a one-line
/// summary. The error title and the answer each keep their own share; the user text yields first.
/// Nothing else can take the reserved row. `scroll_from_end` moves only the other rows, and the
/// returned [`Laid::scroll_max`] is that same document.
fn layout_body(app: &App, main: bool, mut blocks: Vec<BodyBlock>, window: BodyWindow) -> Laid {
    let BodyWindow {
        heading,
        width,
        height,
        scroll_from_end,
        scroll_doc,
        icons,
    } = window;
    if width == 0 || height == 0 {
        return Laid::empty(0, 1, 0);
    }
    // A fixed heading takes the top row. Pinned notices leave the document one of the remaining rows when possible.
    let pinned: Vec<String> = blocks
        .iter()
        .filter_map(|block| match block {
            BodyBlock::Pinned(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    if heading.is_some() || !pinned.is_empty() {
        let height = height - usize::from(heading.is_some());
        let rows = wrap_blocks(&pinned, width);
        let keep = rows
            .len()
            .min(height.saturating_sub(usize::from(height >= 2)));
        blocks.retain(|b| !matches!(b, BodyBlock::Pinned(_)));
        let mut laid = layout_body(
            app,
            main,
            blocks,
            BodyWindow {
                heading: None,
                width,
                height: height - keep,
                scroll_from_end,
                scroll_doc,
                icons,
            },
        );
        #[cfg(any(debug_assertions, test))]
        {
            let extra = viewport::strings(&pinned) + viewport::strings(&rows);
            let mut cost = app.paint_cost.get();
            cost[2] += extra;
            cost[3] = cost[3].max(cost[2]);
            app.paint_cost.set(cost);
        }
        if let Some(line) = heading {
            laid.push(Line::from(cut(&line, width, icons)), None);
            laid.lines.rotate_right(1);
            laid.owners.rotate_right(1);
        }
        for row in rows[rows.len() - keep..].iter().cloned() {
            laid.push(Line::from(row), None);
        }
        return laid;
    }
    #[cfg(test)]
    if main && app.timeline_active() {
        app.note_frame_step(timeline_view::FrameStep::Measure);
    }
    // Each row keeps the block it shows (M4-T07 S3c). Prefix and input rows are styled lines (S2);
    // an owned notice keeps its id on every row it wraps onto.
    let mut prefix = Vec::new();
    let mut prefix_index = viewport::Index::default();
    let mut inputs = 0;
    let mut plain = viewport::Index::default();
    let mut history = None;
    let mut descriptors = 0;
    let mut questions: Vec<Line<'static>> = Vec::new();
    let mut exchange: Option<HeldExchange> = None;
    for (i, block) in blocks.iter().enumerate() {
        match block {
            BodyBlock::Prefix(_) => {
                prefix.push(i);
                prefix_index.prefix(i, None);
            }
            BodyBlock::OwnedPrefix { id, .. } => {
                prefix.push(i);
                prefix_index.prefix(i, Some(id));
            }
            BodyBlock::Descriptor {
                id, prefix: true, ..
            } => {
                prefix.push(i);
                prefix_index.prefix(i, id.as_deref());
            }
            BodyBlock::Descriptor {
                source,
                id,
                marked,
                prefix: false,
            } => {
                let measure = app.page_heights.borrow_mut().measure(
                    app,
                    width,
                    descriptors,
                    *source,
                    *marked,
                );
                plain.descriptor(i, id.as_deref(), measure);
                descriptors += 1;
            }
            BodyBlock::Input => inputs = app.input_count(),
            BodyBlock::Notice(text) => plain.plain(i, text, None, width),
            BodyBlock::Owned { id, text } => plain.plain(i, text, Some(id), width),
            BodyBlock::History => history = Some(app.history_index(width, height)),
            BodyBlock::Questions(lines) => questions.clone_from(lines),
            BodyBlock::Pinned(_) => {}
            BodyBlock::Exchange {
                id,
                user,
                answer,
                error_title,
                error,
            } => {
                let marked = id
                    .as_ref()
                    .is_some_and(|id| app.blocks.anchor().is_some_and(|a| a.block_id == *id));
                exchange = Some(HeldExchange {
                    id: id.clone(),
                    user: format!("{}{user}", if marked { "> " } else { "" }),
                    answer: answer.clone(),
                    error_title: error_title.clone(),
                    error: error.clone(),
                });
            }
        }
    }
    debug_assert!(history.is_none() || plain.len() == 0);
    let notices = history.as_deref().unwrap_or(&plain);
    // The user's text is a block like a transcript row's: its notice and expansion follow it (S5B R-101).
    let mut exchange_blocks = Vec::new();
    if let Some(held) = &exchange {
        let mut shown = vec![held.user.clone()];
        if let Some(id) = &held.id {
            shown.extend(app.blocks.notice_for(id).map(|line| format!("  {line}")));
            shown.extend(app.expansion(id, width, height));
        }
        exchange_blocks.extend(shown.into_iter().map(|text| match &held.id {
            Some(id) => BodyBlock::Owned {
                id: id.clone(),
                text,
            },
            None => BodyBlock::Notice(text),
        }));
        let facts = [&held.error, &held.answer];
        exchange_blocks.extend(facts.into_iter().flatten().cloned().map(BodyBlock::Notice));
    }
    let mut exchange_index = viewport::Index::default();
    for (i, block) in exchange_blocks.iter().enumerate() {
        let (id, text) = match block {
            BodyBlock::Owned { id, text } => (Some(id.as_str()), text),
            BodyBlock::Notice(text) => (None, text),
            _ => unreachable!("an exchange has only text rows"),
        };
        match app.long_breaks(text, width) {
            Some(breaks) => exchange_index.long(i, breaks, id),
            None => exchange_index.plain(i, text, id, width),
        }
    }
    let exchange_rows = exchange_index.len();
    // Questions are protected in every size class that has rows. While an exchange
    // exists they leave it one row (M4T02P-002); the rest of a taller question scrolls
    // with PageUp, tail first so the choices and the hint stay in the follow view.
    // A 1×1 frame never reaches here (`height` is 0).
    let question_rows: Vec<Line<'static>> = questions
        .iter()
        .flat_map(|line| {
            wrap_text(&line.to_string(), width)
                .into_iter()
                .map(|row| Line::from(row).style(line.style))
        })
        .collect();
    let exchange_present = exchange_rows > 0;
    let question_limit = if exchange_present {
        height.saturating_sub(1)
    } else {
        height
    };
    let question_overflow = question_rows.len().saturating_sub(question_limit);
    let q_from_end = scroll_from_end.min(question_overflow);
    let q_end = question_rows.len().saturating_sub(q_from_end);
    let q_start = q_end.saturating_sub(question_limit);
    let question_shown: Vec<Line<'static>> =
        question_rows.get(q_start..q_end).unwrap_or(&[]).to_vec();
    let body_height = height - question_shown.len();
    // A body of two or more rows keeps one for the scrollable document. An exchange that would
    // take every row is summarised instead (M4A-204).
    let leave = usize::from(body_height >= 2);
    let summarized = body_height > 0 && exchange_rows > 0 && exchange_rows + leave > body_height;
    let reserved = if body_height == 0 {
        0
    } else if summarized {
        1
    } else {
        exchange_rows
    };
    let room = body_height.saturating_sub(reserved);
    // No exchange: the newest notice blocks stay in the follow view, so a prefix cannot spend
    // every row. An exchange already owns the bottom, so the rest is not protected by position.
    let protected = if exchange.is_none() {
        notices.tail().take(2).sum()
    } else {
        0
    };
    // The input cap runs only while a question block holds rows (M4A-050). Its
    // budget is the longest notice that still meets the last two pages, counted
    // in full so one PageUp can reach that notice's first row. A notice above
    // the window does not count, and neither does the longest line ever stored
    // (M4T02P-001): that used to zero the input row for the rest of the attach.
    let cap_inputs = !question_shown.is_empty();
    let newest_rows = if cap_inputs {
        let window = room.saturating_mul(2);
        let mut seen = 0usize;
        let mut longest = 0usize;
        for rows in notices.tail() {
            if window == 0 || seen >= window {
                break;
            }

            if rows == 0 {
                continue;
            }
            longest = longest.max(rows);
            seen = seen.saturating_add(rows);
        }
        longest
    } else {
        0
    };
    let groups = [prefix.len(), inputs, notices.len()];
    let shares = viewport_shares(
        groups[0],
        groups[1],
        groups[2],
        room,
        protected,
        newest_rows,
        cap_inputs,
    );
    let extra = if body_height == 0 || summarized {
        exchange_rows
    } else {
        0
    };
    let doc_len = groups.iter().sum::<usize>() + extra;
    let max_from_end = doc_len.saturating_sub(room);
    let doc_scroll = scroll_from_end.saturating_sub(question_overflow);
    let reading = main && app.block_actions_live();
    let selected_tail = (reading
        && scroll_from_end == 0
        && app.stack.contains(&Layer::Body)
        && app.blocks.anchor().is_some())
    .then_some(scroll_doc);
    let [p, i, d] = groups;
    // An opened text ends the document, as the newest row's expansion does: the follow view shows it (S5B R-101).
    let open_exchange = exchange
        .as_ref()
        .and_then(|held| held.id.as_deref())
        .is_some_and(|id| {
            app.blocks.is_expanded(id) && app.blocks.anchor().is_some_and(|a| a.block_id == id)
        });
    let mut split = viewport::Split {
        older: [p - shares.0, i - shares.1, d - shares.2],
        exchange_after: (extra > 0 && (body_height == 0 || p + i + d <= room || open_exchange))
            .then_some(d),
    };
    let mut offset = doc_scroll;
    let mut appended_since = None;
    let mut pinned = false;
    let mut growth = if doc_scroll == 0 {
        0
    } else {
        doc_len.saturating_sub(scroll_doc)
    };
    if reading {
        let frame = app.frame_body.borrow();
        let seen = app.painted.borrow();
        // The list goes on from its own frame when what covered it has left.
        let (reveal, doc) = if !seen.listed && app.shows_list() {
            (&seen.list, seen.doc)
        } else {
            (&frame.reveal, frame.doc_len)
        };
        // A reflow or paging in older input states needs a new measure. For
        // appends the old cuts keep the document prefix in exactly its order.
        if let Some(old) = reveal.order
            && old.width == width
            && reveal.room == room
            && (old.prefix, old.inputs, old.extra) == (p, i, extra)
        {
            pinned = selected_tail.is_some() && old.selected_tail == selected_tail;
            if doc_scroll > 0 || pinned {
                split = old.split;
            }
            if pinned {
                // Keep the prior append offset even on a repaint. A fold
                // still undoes the offset added by the preceding open.
                offset = reveal.from_end.saturating_sub(doc.saturating_sub(doc_len));
                if old.next_row != app.next_row {
                    appended_since = Some(old.next_row);
                    growth = doc_len.saturating_sub(doc);
                }
            }
        }
        // Timeline uses its own marker and chrome, without list expansions.
        split.align(&prefix_index, notices);
    }
    let mut laid = Laid::empty(
        max_from_end.saturating_add(question_overflow),
        room.max(1),
        doc_len,
    );
    laid.reveal = Reveal {
        room,
        question_overflow,
        question_below: q_from_end,
        order: reading.then_some(PageOrder {
            split,
            width,
            prefix: p,
            inputs: i,
            extra,
            next_row: app.next_row,
            selected_tail,
        }),
        before_dialogue: split.older[0] + split.older[1],
        ..Default::default()
    };
    let owners_in = |bands: &[(viewport::Source, std::ops::Range<usize>)]| {
        let mut owners = viewport::Owners::default();
        let mut base = 0;
        for (group, range) in bands {
            let index = match group {
                viewport::Source::Prefix => Some(&prefix_index),
                viewport::Source::Dialogue => Some(notices),
                viewport::Source::Exchange => Some(&exchange_index),
                viewport::Source::Input => None,
            };
            if let Some(index) = index.filter(|_| !range.is_empty()) {
                owners.add(base, range.clone(), index);
            }
            base += range.len();
        }
        owners
    };
    let mut bands = split.bands(groups, extra);
    laid.reveal.owners = owners_in(&bands);
    // A receipt or load can grow the selected block in the same frame
    // as an append. Only the new transcript suffix pins the tail (V7).
    if let Some(next) = appended_since {
        growth = growth.min(app.rows_since(&laid.reveal.owners, next));
    }
    let mut from_end = offset.saturating_add(growth).min(max_from_end);
    // Rows that the reader had not seen are followed. Nothing else moves the selected block's first row out of the
    // window, and nothing at all does while the keys are in the list (V8).
    let painted = app.painted.borrow();
    let kept = (main && scroll_from_end == 0)
        .then(|| app.kept_block(&painted, selected_tail.is_some(), &laid.reveal.owners))
        .flatten();
    let receipt = kept.is_some_and(|id| app.blocks.receipt_since(id, painted.receipts));
    // A new receipt of the reader's own copy in a block taller than the window shows the block's end instead (V8a).
    let keep = |from_end: usize, owners: &viewport::Owners| {
        let Some((first, last)) = kept.and_then(|id| owners.bounds(id)) else {
            return from_end;
        };
        let below = doc_len - last - 1;
        if receipt && last + 1 - first > room && (pinned || below < room) {
            return if pinned { below } else { 0 };
        }
        from_end.max(max_from_end.saturating_sub(first))
    };
    if kept.is_some() {
        // The window goes on from where it was painted.
        let shrunk = painted.doc.saturating_sub(doc_len);
        let before = painted.list.from_end.saturating_sub(shrunk);
        from_end = from_end.max(before).min(max_from_end);
        // What was painted above and below the block stays in that order around it.
        if keep(from_end, &laid.reveal.owners) > 0
            && let Some(old) = painted.list.order
            && painted.list.room == room
            && (old.width, old.prefix, old.inputs, old.extra) == (width, p, i, extra)
            && let Some(order) = &mut laid.reveal.order
        {
            order.split = old.split;
            order.split.align(&prefix_index, notices);
            laid.reveal.before_dialogue = order.split.older[0] + order.split.older[1];
            bands = order.split.bands(groups, extra);
            laid.reveal.owners = owners_in(&bands);
        }
    }
    drop(painted);
    laid.reveal.from_end = from_end;
    // The measure is complete. The Timeline settles its window and anchor on it here, so each frame lays out the rows
    // of one window, once (decision 13, DC-T08ANC-2 D2a).
    let mut inside = None;
    if main && app.timeline_active() {
        (laid.reveal.from_end, inside) = app.reconcile_timeline(&laid.reveal, doc_len, &mut blocks);
    } else if main
        && growth > 0
        && let Some(offset) =
            laid.reveal
                .expansion_offset(app, doc_len, from_end, Some(&app.frame_body.borrow()))
    {
        // Open and load grow the document inside the pinned page. Keep the
        // original position for fold. Explicit paging owns its own offset.
        laid.reveal.pinned_parent = Some(from_end + question_overflow);
        laid.reveal.from_end = offset;
    }
    laid.reveal.from_end = keep(laid.reveal.from_end, &laid.reveal.owners);
    let end = doc_len.saturating_sub(laid.reveal.from_end);
    let start = end.saturating_sub(room);
    if let Some(id) = app.blocks.anchored().filter(|_| !app.timeline_active()) {
        // The open text of the latest exchange is in rows of its own under the document, all in the pane.
        let held = exchange.as_ref().and_then(|e| e.id.as_ref()) == Some(&id);
        let own = laid.reveal.owners.bounds(&id);
        if own.is_some() || held && !summarized {
            laid.reveal.body = app.blocks.cut(width, own, start..end);
        }
    }
    // Prefer the previous page when following the tail. Near the beginning
    // use the remaining prefetch allowance below the viewport instead.
    let above = start.min(room);
    let overscan = [start - above..start, end..doc_len.min(end + room - above)];
    #[cfg(test)]
    if main && app.timeline_active() {
        app.note_frame_step(timeline_view::FrameStep::LayOut);
    }
    let mut base = 0;
    let mut paint = viewport::Paint::default();
    // The exchange's own offsets: the history's index keeps only its own between frames.
    let mut held_paint = viewport::Paint::default();
    for (group, range) in bands {
        use viewport::Source;
        if range.is_empty() {
            continue;
        }
        let intersect = |view: std::ops::Range<usize>| {
            range.start + view.start.saturating_sub(base).min(range.len())
                ..range.start + view.end.saturating_sub(base).min(range.len())
        };
        let visible = intersect(start..end);
        laid.reveal.rows.push((group, visible.clone()));
        match group {
            Source::Prefix => {
                for &i in &prefix[visible] {
                    match &blocks[i] {
                        BodyBlock::Prefix(line) => laid.push(
                            clip(line.clone(), &cut_source(&line.to_string(), width, icons)),
                            None,
                        ),
                        BodyBlock::OwnedPrefix { id, text } => {
                            laid.push(Line::from(cut(text, width, icons)), Some(id.clone()))
                        }
                        BodyBlock::Descriptor {
                            source, id, marked, ..
                        } => {
                            let line = source.line(app, *marked);
                            paint.transient = paint.transient.max(line.capacity());
                            laid.push(Line::from(cut(&line, width, icons)), id.clone());
                        }
                        _ => unreachable!("prefix"),
                    }
                }
            }
            Source::Input => {
                for i in visible {
                    let text = app.input_line(i);
                    paint.transient = paint.transient.max(text.capacity());
                    laid.push(Line::from(cut(&text, width, icons)), None);
                }
            }
            Source::Exchange => {
                exchange_index.render(
                    app,
                    &exchange_blocks,
                    width,
                    visible,
                    &mut held_paint,
                    &mut laid,
                );
            }
            Source::Dialogue => {
                notices.render(app, &blocks, width, visible, &mut paint, &mut laid);
                paint.preview = true;
                for view in &overscan {
                    notices.render(
                        app,
                        &blocks,
                        width,
                        intersect(view.clone()),
                        &mut paint,
                        &mut laid,
                    );
                }
                paint.preview = false;
            }
        }
        base += range.len();
    }
    if let Some(at) = inside {
        app.mark_inside(&mut laid, at, width);
    }
    for line in question_shown {
        laid.push(line, None);
    }
    if let (true, Some(held)) = (summarized, &exchange) {
        let line = exchange_summary(
            &held.user,
            held.answer.as_deref(),
            held.error_title.as_deref(),
            width,
            icons,
        );
        laid.push(Line::from(line), held.id.clone());
    } else {
        exchange_index.render(
            app,
            &exchange_blocks,
            width,
            0..reserved,
            &mut held_paint,
            &mut laid,
        );
    }
    #[cfg(any(debug_assertions, test))]
    {
        let bytes: usize = laid
            .lines
            .iter()
            .flat_map(|l| &l.spans)
            .map(|s| s.content.len())
            .sum();
        let scratch = laid.lines.capacity() * size_of::<Line<'_>>()
            + laid.lines.iter().map(viewport::line_bytes).sum::<usize>()
            + laid.owners.capacity() * size_of::<Owner>()
            + laid
                .owners
                .iter()
                .flatten()
                .map(String::capacity)
                .sum::<usize>()
            + prefix.capacity() * size_of::<usize>()
            + prefix_index.footprint()
            + blocks.capacity() * size_of::<BodyBlock>()
            + blocks.iter().map(viewport::block_bytes).sum::<usize>()
            + notices.footprint()
            + paint.scratch(notices)
            + question_rows.capacity() * size_of::<Line<'_>>()
            + question_rows
                .iter()
                .map(viewport::line_bytes)
                .sum::<usize>()
            + exchange_blocks.capacity() * size_of::<BodyBlock>()
            + exchange_blocks
                .iter()
                .map(viewport::block_bytes)
                .sum::<usize>()
            + exchange_index.footprint()
            + held_paint.scratch(&exchange_index);
        // Charge already materialized strings even if a later pass were to
        // discard them before drawing. A second pane coexists with the main one.
        let eager = blocks
            .iter()
            .filter(|b| matches!(b, BodyBlock::Owned { .. } | BodyBlock::Notice(_)))
            .count();
        let old = app.paint_cost.get();
        let current = if main { scratch } else { old[2] + scratch };
        let mut cost = if main {
            [
                (laid.lines.len() + paint.prepared).max(eager),
                bytes,
                current,
                old[3],
                paint.prepared,
                height,
            ]
        } else {
            old
        };
        cost[2] = current;
        cost[3] = current.max(old[3]);
        app.paint_cost.set(cost);
    }
    paint.finish(notices);
    laid
}

/// Display width of a grapheme in terminal cells.
fn cells(g: &str) -> usize {
    grapheme_cells(g)
}

/// Display width of `text`, in cells.
pub(super) fn text_width(text: &str) -> usize {
    text.graphemes(true).map(cells).sum()
}

/// The width of `text`, read no further than `limit` cells: a long one is not measured to its end for one line.
fn cells_to(text: &str, limit: usize) -> usize {
    let mut used = 0;
    for (_, g) in canvas::heads(text) {
        used += text_width(g);
        if used >= limit {
            break;
        }
    }
    used
}

/// One summary line. Order is the error title, the answer, then the user text. The user text
/// yields first. The title keeps one cell while anything of it remains.
fn exchange_summary(
    user: &str,
    answer: Option<&str>,
    title: Option<&str>,
    width: usize,
    icons: IconSet,
) -> String {
    if width == 0 {
        return String::new();
    }
    let separator = format!(" {} ", Icon::Dot.glyph(icons));
    let sep = text_width(&separator);
    // Shrink rank 0 yields first. The title's floor is one cell.
    let mut items: Vec<(&str, usize, u8)> = Vec::new();
    if let Some(title) = title.filter(|text| !text.is_empty()) {
        items.push((title, 1, 2));
    }
    if let Some(answer) = answer.filter(|text| !text.is_empty()) {
        items.push((answer, 0, 1));
    }
    if !user.is_empty() {
        items.push((user, 0, 0));
    }
    if items.is_empty() {
        return String::new();
    }
    // Nothing wider than the line counts.
    let mut budget: Vec<usize> = items
        .iter()
        .map(|(text, _, _)| cells_to(text, width.saturating_add(1)))
        .collect();
    loop {
        let present: Vec<usize> = (0..items.len())
            .filter(|&index| budget[index] > 0)
            .collect();
        if present.is_empty() {
            return String::new();
        }
        let seps = present.len().saturating_sub(1) * sep;
        let used = present.iter().map(|&index| budget[index]).sum::<usize>() + seps;
        if used <= width {
            break;
        }
        let over = used - width;
        let victim = present
            .iter()
            .copied()
            .filter(|&index| budget[index] > items[index].1)
            .min_by_key(|&index| items[index].2);
        let Some(victim) = victim else {
            let Some(drop) = present.iter().copied().min_by_key(|&index| items[index].2) else {
                return String::new();
            };
            budget[drop] = 0;
            continue;
        };
        let can = budget[victim] - items[victim].1;
        budget[victim] -= can.min(over);
    }
    let shown: Vec<String> = items
        .iter()
        .enumerate()
        .filter_map(|(index, (text, _, _))| {
            if budget[index] == 0 {
                None
            } else {
                let part = cut(text, budget[index], icons);
                if part.is_empty() { None } else { Some(part) }
            }
        })
        .collect();
    shown.join(&separator)
}

/// Wrapped rows of one group.
fn wrap_blocks(blocks: &[String], width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    blocks
        .iter()
        .flat_map(|block| wrap_text(block, width))
        .collect()
}

/// Rows of each group inside the follow-tail view. Shares sum to `min(total, height)`.
///
/// `protected` dialogue rows (the newest blocks) are reserved first. The prefix may spend only
/// the rows that remain, and only up to that budget; spare rows go back to the prefix after
/// inputs and older dialogue have taken their share.
fn viewport_shares(
    prefix: usize,
    inputs: usize,
    dialogue: usize,
    height: usize,
    protected: usize,
    newest_rows: usize,
    cap_inputs: bool,
) -> (usize, usize, usize) {
    let total = prefix + inputs + dialogue;
    if height == 0 || total == 0 {
        return (0, 0, 0);
    }
    if total <= height {
        return (prefix, inputs, dialogue);
    }
    let protect = protected.min(dialogue).min(height);
    let free = height - protect;
    let mut p_show = prefix.min(free);
    let room = free - p_show;
    let extra = dialogue - protect;
    let mut i_show = if inputs + extra <= room {
        inputs
    } else {
        inputs.min(room / 2)
    };
    let mut d_extra = extra.min(room.saturating_sub(i_show));
    let spare = room - i_show - d_extra;
    let added_inputs = (inputs - i_show).min(spare);
    i_show += added_inputs;
    p_show += (prefix - p_show).min(spare - added_inputs);
    // Input rows sit between the newest notice and the dialogue tail. A shorter
    // page (a reserved question block) then leaves that notice's first row more
    // than one PageUp away (M4A-050). Move the extra input rows into the dialogue
    // tail. Prefix rows stay: they are the run-list tail of the follow view.
    // The cap is off when no question holds rows. While it is on, at least one
    // input row stays when the body has a row and an input exists (M4T02P-001).
    if cap_inputs {
        let newest = newest_rows.min(dialogue);
        let mut cap = height
            .saturating_mul(2)
            .saturating_sub(newest)
            .saturating_sub(p_show);
        if inputs > 0 && height > 0 {
            cap = cap.max(1);
        }
        if i_show > cap {
            let give = i_show - cap;
            let dialogue_left = dialogue.saturating_sub(protect + d_extra);
            let take = give.min(dialogue_left);
            i_show -= take;
            d_extra += take;
        }
    }
    (p_show, i_show, protect + d_extra)
}

/// Match the viewport's word wrapping, including breaks within a fallback.
fn wrap_text(text: &str, width: usize) -> Vec<String> {
    canvas::rows(text, width, true)
}

/// [`cut_source`] without what a run of control characters repeats.
fn cut(text: &str, width: usize, icons: IconSet) -> String {
    let source = cut_source(text, width, icons);
    canvas::heads(&source).map(|(_, g)| g).collect()
}

/// `text` within `width` cells: whole graphemes, then the ellipsis icon when some had to go (cut further when the
/// icon's ASCII form is wider than the room left). What is kept is the start of `text` as it stands there.
fn cut_source(text: &str, width: usize, icons: IconSet) -> String {
    if cells_to(text, width.saturating_add(1)) <= width {
        return text.to_owned();
    }
    let ellipsis = Icon::Ellipsis.glyph(icons);
    let mark = text_width(ellipsis);
    let mut used = 0;
    let mut end = text.len();
    for (at, g) in canvas::heads(text) {
        if used + text_width(g) + mark > width {
            end = at;
            break;
        }
        used += text_width(g);
    }
    let mut out = text[..end].to_owned();
    if width >= used + mark {
        out.push_str(ellipsis);
    }
    out
}

/// `line` as [`cut_source`] left its text (`shown`): its spans, with their styles, over the part of its text kept, then
/// the rest of `shown` (the ellipsis) unstyled. The text drawn is `shown` exactly.
fn clip(line: Line<'static>, shown: &str) -> Line<'static> {
    let style = line.style;
    let mut kept = 0usize;
    let mut spans = Vec::new();
    for span in line.spans {
        let rest = &shown[kept..];
        let common: usize = span
            .content
            .chars()
            .zip(rest.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum();
        if common > 0 {
            spans.push(Span::styled(span.content[..common].to_owned(), span.style));
            kept += common;
        }
        if common < span.content.len() {
            break;
        }
    }
    if kept < shown.len() {
        spans.push(Span::raw(shown[kept..].to_owned()));
    }
    Line::from(spans).style(style)
}

/// The selector of the runs not ended (`/resume`, and `hoh attach` with several on a terminal).
#[derive(Debug)]
struct Picker {
    runs: Vec<Listed>,
    selected: usize,
    /// Esc leaves the shell (attach's selector) instead of closing the selector (`/resume`'s).
    leaves: bool,
    /// The `/resume` submission. None for the startup selector, which opens its own exchange.
    exchange_id: Option<String>,
}

const COMMANDS: &[&str] = &[
    "/plan", "/build", "/auto", "/team", "/model", "/status", "/resume", "/help",
];

#[derive(Debug)]
struct TargetPicker {
    roles: Vec<String>,
    selected: usize,
    text: String,
    draft: String,
    exchange_id: String,
}

/// The Ctrl+C choice with no run attached.
const CHOICES: &[(&str, Exit)] = &[("脱离", Exit::Detach)];

/// The Ctrl+C choice of a client attached to a run (REQ-043 behaviour 6).
const RUN_CHOICES: &[(&str, Exit)] = &[
    ("脱离", Exit::Detach),
    ("暂停", Exit::Pause),
    ("取消任务", Exit::Cancel),
];

/// The shortest standard frame that shows the Workspace's team summary (CTO Q14). Below it the
/// body keeps the rows a 24-row terminal had before S5 (ADR-041 decision 63).
const TEAM_BAND_MIN_ROWS: u16 = 30;

/// A list the Run's host keeps behind a read-only route (CR-028 §4: Task/Issue/Evidence drawers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerKind {
    Task,
    Issue,
    Evidence,
}

impl DrawerKind {
    /// The route segment under `/v1/runs/{run_id}/`.
    pub fn route(self) -> &'static str {
        match self {
            DrawerKind::Task => "tasks",
            DrawerKind::Issue => "issues",
            DrawerKind::Evidence => "evidence",
        }
    }

    fn title(self) -> &'static str {
        match self {
            DrawerKind::Task => "Task 清单",
            DrawerKind::Issue => "Issue 清单",
            DrawerKind::Evidence => "Evidence 清单",
        }
    }
}

/// One drawer read the event loop owes after the frame: a GET, never a POST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawerRead {
    pub run_id: String,
    pub kind: DrawerKind,
}

/// The open drawer: its first page as the host answered it, or why it could not be read.
#[derive(Debug, Clone)]
struct Drawer {
    read: DrawerRead,
    page: Option<Result<Value, String>>,
    scroll: usize,
}

/// One drawer item row: the host's id, state and evidence reference of `item`, as the route gave it, in three parts
/// around its state (Task, Issue) or outcome (Evidence) so the status can be drawn in its style.
#[derive(Debug, Clone)]
struct DrawerRow {
    before: String,
    state: String,
    after: String,
    /// The status the state names, when it is one the client marks (ADR-041 decision 80).
    status: Option<Status>,
}

impl DrawerRow {
    /// The row as text: the status marker column first when the state is a marked status, then the fields.
    fn text(&self) -> String {
        match self.status {
            Some(status) => format!(
                "{} {}{}{}",
                status.marker(),
                self.before,
                self.state,
                self.after
            ),
            None => format!("{}{}{}", self.before, self.state, self.after),
        }
    }

    /// The row's spans: the marker and the state in the status's style, the rest as is.
    fn spans(&self, look: Look) -> Vec<Span<'static>> {
        match self.status {
            Some(status) => vec![
                Span::styled(status.marker(), look.status_style(status)),
                Span::raw(format!(" {}", self.before)),
                Span::styled(self.state.clone(), look.status_style(status)),
                Span::raw(self.after.clone()),
            ],
            None => vec![Span::raw(format!(
                "{}{}{}",
                self.before, self.state, self.after
            ))],
        }
    }
}

/// One line of a drawer page: a heading of the page, or an item row.
#[derive(Debug, Clone)]
enum DrawerLine {
    Text(String),
    Item(DrawerRow),
}

impl DrawerLine {
    fn text(&self) -> String {
        match self {
            DrawerLine::Text(text) => text.clone(),
            DrawerLine::Item(row) => row.text(),
        }
    }
}

/// One drawer row: the host's id, state and evidence reference of `item`, as the route gave it.
/// A missing field is `无`; host text goes through [`super::fold::visible`].
fn drawer_row(kind: DrawerKind, item: &Value, icons: IconSet) -> DrawerRow {
    let text = |value: &Value| {
        value
            .as_str()
            .map(super::fold::visible)
            .unwrap_or_else(|| "无".to_owned())
    };
    let dot = Icon::Dot.glyph(icons);
    let (before, state, after) = match kind {
        DrawerKind::Task => (
            format!("{} {dot} ", text(&item["task_id"])),
            text(&item["state"]),
            format!(
                " {dot} {} {dot} lease {}",
                text(&item["role"]),
                text(&item["lease_holder"])
            ),
        ),
        DrawerKind::Issue => (
            format!(
                "{} {dot} {} {dot} ",
                text(&item["issue_id"]),
                text(&item["severity"])
            ),
            text(&item["state"]),
            format!(
                " {dot} 报告 {} {dot} finding {}",
                text(&item["report_id"]),
                text(&item["finding_id"])
            ),
        ),
        DrawerKind::Evidence => (
            format!(
                "{} {dot} {} {dot} {} {dot} ",
                text(&item["evidence_id"]),
                text(&item["candidate_id"]),
                text(&item["check_id"])
            ),
            text(&item["outcome"]),
            format!(
                " {dot} 产物 {} {}",
                text(&item["artifact"]["sha256"]),
                text(&item["artifact"]["path"])
            ),
        ),
    };
    let status = Status::of(&state);
    DrawerRow {
        before,
        state,
        after,
        status,
    }
}

/// A decoded event owns these strings only until admission. Both live
/// and history move the exact same allocations into the transcript.
struct EventRows {
    pending: Option<String>,
    line: Option<String>,
    summary_seq: Option<i64>,
    tasks: Vec<(String, String)>,
    outcome: Option<String>,
}

#[cfg_attr(test, track_caller)]
fn display_field(text: &str) -> std::borrow::Cow<'_, str> {
    super::fold::shown_text(text, super::fold::DISPLAY_LIMIT)
}

impl EventRows {
    fn strings(&mut self) -> impl Iterator<Item = &mut String> {
        self.pending
            .iter_mut()
            .chain(&mut self.line)
            .chain(self.tasks.iter_mut().map(|(_, line)| line))
            .chain(&mut self.outcome)
    }

    /// Finish formatting before pricing. Bound the combined event too:
    /// several individually legal fields may exceed the ledger together.
    fn charge(&mut self, view: &super::fold::SeqView) -> usize {
        let available =
            crate::block_action::MAX_CACHED_BODY_BYTES.saturating_sub(view.text.capacity());
        let limit = if self.strings().map(|s| s.len()).sum::<usize>() > available {
            (available / self.strings().count().max(1)).saturating_sub(64)
        } else {
            available
        };
        view.text.capacity()
            + self
                .strings()
                .map(|s| {
                    if let std::borrow::Cow::Owned(cut) = super::fold::shown_text(s, limit) {
                        *s = cut;
                    }
                    s.shrink_to_fit();
                    s.len()
                })
                .sum::<usize>()
    }
}

/// The single builder for payload-derived transcript rows. Bound each
/// displayed field before joining or escaping, retaining raw routing ids.
/// `said`: a user's message reads as said here (`你：`): it is live, or it was sent from this terminal.
fn event_rows(
    seq: i64,
    view: &super::fold::SeqView,
    payload: &Value,
    icons: IconSet,
    said: bool,
) -> EventRows {
    let kind = view.kind.as_str();
    let summary = &view.text;
    let dot = Icon::Dot.glyph(icons);
    let line = if view.code.is_some() {
        format!("#{seq} {kind} UI_UNKNOWN_EVENT ")
    } else if view.summary_truncated {
        format!("#{seq} {kind} ")
    } else if said && kind == "public.message" && payload["speaker"] == "user" {
        format!("你：{summary}")
    } else if kind == "public.message" && payload["speaker"] == "assistant" {
        let role = super::fold::visible(&display_field(payload["role"].as_str().unwrap_or("无")));
        format!("助手 {role} {dot} #{seq} {kind} {summary}")
    } else if kind == "public.message" {
        format!("#{seq} {kind} {summary}")
    } else if let Some(detail) = activity_detail(kind, payload, icons) {
        format!("#{seq} {kind} {detail}")
    } else if let Some(attempt) = payload["attempt_id"].as_str()
        && kind == "attempt.tracking"
        && payload["tracking"] == "proc"
    {
        let reason = display_field(payload["reason"].as_str().unwrap_or("原因未记录"));
        let attempt = display_field(attempt);
        format!("#{seq} {kind}：{attempt} 的进程跟踪降级为 proc（{reason}）")
    } else if let Some(attempt) = payload["attempt_id"].as_str()
        && payload["holders"].is_array()
    {
        let attempt = display_field(attempt);
        format!(
            "#{seq} {kind}：{attempt} 的终结证明{}",
            holders_line(payload)
        )
    } else {
        format!("#{seq} {kind}")
    };
    let mut tasks = Vec::new();
    if kind == "plan.imported" {
        let ids = crate::block_kinds::block_identities(
            "",
            seq,
            crate::block_action::BlockKind::Task,
            payload,
        );
        for task in payload["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["task_id"].as_str().is_some_and(|s| !s.is_empty()))
        {
            let id = crate::block_kinds::block_identity(
                "",
                seq,
                crate::block_action::BlockKind::Task,
                task,
            );
            if !ids.contains(&id) {
                continue;
            }
            let show =
                |v: &Value| super::fold::visible(&display_field(v.as_str().unwrap_or_default()));
            let text = format!(
                "  任务 {} {dot} {} {dot} {}",
                show(&task["task_id"]),
                show(&task["title"]),
                marked(&show(&task["state"]))
            );
            tasks.push((id, text));
        }
    }
    // One check execution's evidence row gives its test block on its own line under it (CR-060 decision 1,
    // DC-T05-KINDS r4), as a plan's task rows do, with the counts and TEST ids of its observations (S5B12-R-101).
    if let Some(id) = crate::block_kinds::test_block(kind, payload) {
        let show = |v: &Value| super::fold::visible(&display_field(v.as_str().unwrap_or("无")));
        tasks.push((
            id,
            format!(
                "  测试 {} {dot} {} {dot} {}{}",
                show(&payload["evidence_id"]),
                show(&payload["check_id"]),
                marked(&show(&payload["outcome"])),
                blocks::test_summary(payload, dot)
            ),
        ));
    }
    let pending = if kind == "run.mode_change_pending" {
        payload["to"]
            .as_str()
            .map(|s| format!("模式 {} 待当前写任务结束后生效", display_field(s)))
    } else {
        None
    };
    let outcome = match kind {
        "input.applied" => payload["answer"]
            .as_str()
            .map(|s| format!("Commander：{}", display_field(s))),
        "input.rejected" => payload["reason"]
            .as_str()
            .map(|s| format!("输入未应用：{}", display_field(s))),
        _ => None,
    };
    EventRows {
        pending,
        line: Some(line),
        summary_seq: (view.code.is_some() || view.summary_truncated).then_some(seq),
        tasks,
        outcome,
    }
}

/// What a task, attempt, candidate, plan or public activity event says beyond its kind: the ids
/// it names and the state it moves to, as committed. `None` for other kinds.
fn activity_detail(kind: &str, payload: &Value, icons: IconSet) -> Option<String> {
    let text = |value: &Value| {
        value
            .as_str()
            .map(|s| super::fold::visible(&display_field(s)))
    };
    let arrow = Icon::Arrow.glyph(icons);
    // Each state through the status presentation (`RUNNING→BLOCKED [#]`, ADR-041 decision 80).
    let moved = || match (text(&payload["from"]), text(&payload["to"])) {
        (Some(from), Some(to)) => Some(format!("{}{arrow}{}", marked(&from), marked(&to))),
        (None, Some(to)) => Some(format!("{arrow}{}", marked(&to))),
        _ => text(&payload["state"]).map(|state| marked(&state)),
    };
    let parts: Vec<String> =
        if matches!(kind, "attempt.created" | "attempt.moved" | "attempt.ended") {
            [
                text(&payload["attempt_id"]),
                moved(),
                text(&payload["task_id"]).map(|task| format!("task {task}")),
            ]
            .into_iter()
            .flatten()
            .collect()
        } else if kind.starts_with("task.") {
            [text(&payload["task_id"]), moved()]
                .into_iter()
                .flatten()
                .collect()
        } else if kind.starts_with("candidate.") {
            [
                text(&payload["candidate_id"]),
                payload["git_commit"].as_str().map(|s| {
                    let commit = super::fold::visible(&display_field(s));
                    if s.len() > super::fold::DISPLAY_LIMIT {
                        commit
                    } else {
                        commit.chars().take(12).collect()
                    }
                }),
                moved(),
            ]
            .into_iter()
            .flatten()
            .collect()
        } else if kind == "plan.imported" {
            let tasks: Vec<String> = payload["tasks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|task| text(&task["task_id"]))
                .collect();
            vec![format!("Task {}", tasks.join(", "))]
        } else if kind == "public.activity" {
            [
                text(&payload["role"]),
                payload["role_epoch"]
                    .as_i64()
                    .map(|epoch| format!("epoch {epoch}")),
                text(&payload["activity"]),
            ]
            .into_iter()
            .flatten()
            .collect()
        } else {
            return None;
        };
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Which surface the body shows. Workspace is the start; nothing is focused yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Workspace,
    Team,
    Focus,
    Timeline,
}

/// One overlay. Draw order is this stack from bottom to top, and the last entry owns keys
/// (ADR-041 DC-M4T02). Opening pushes; closing pops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    Body,
    Keybindings,
    ListSearch,
    TimelineRange,
    Team,
    Focus,
    RunPicker,
    Slash,
    /// Plan choices. Sits above Slash: Tab and a selected choice own the key before the menu.
    /// A frame with no editor row does not open it.
    Question,
    /// The rejection note. Owns Enter and Esc, including a note that starts with `/`.
    RejectNote,
    Palette,
    Status,
    Target,
    Settings,
    Search,
    Detach,
    /// 1×1 Ctrl+P. One ASCII character of [`App::diagnosis`]; a larger frame draws the text.
    Diagnosis,
    /// The current Run's `run_baseline` (B0) beside the project baseline the top bar shows.
    Baseline,
    /// A Task, Issue or Evidence list read from the host.
    Drawer,
    /// The full-text query of the selected content block (M4-T05 S5a, lead ruling Q5). Takes text like ListSearch.
    BlockSearch,
}

/// One input event. [`App::dispatch`] is the only reader (ADR-041 DC-M4T02b).
enum Input {
    Key(KeyEvent),
    Paste(String),
    PasteRefused(crate::input_model::multiline::InputTooLarge),
    /// A mouse event and when the decoder delivered it: the double-click rule reads that instant (M4-T07 S3c).
    Mouse(MouseEvent, std::time::Instant),
}

/// The hit map of one painted body (M4-T07 S3c): both painters draw line i of `main`'s lines on row `main.y + i`
/// across `main`, so each line that shows an owned block hits that row; a line below `main` is not painted and hits
/// nothing.
fn hit_rows(main: Rect, owners: &[Owner]) -> Vec<(Rect, String)> {
    owners
        .iter()
        .enumerate()
        .filter_map(|(i, owner)| {
            let id = owner.clone()?;
            let y = main.y.checked_add(u16::try_from(i).ok()?)?;
            (y < main.bottom()).then_some((
                Rect {
                    x: main.x,
                    y,
                    width: main.width,
                    height: 1,
                },
                id,
            ))
        })
        .collect()
}

/// `单区` below 100 columns, `主区+详情` for 100–159 when a detail is open, `三列` at 160 or more
/// only after the user picks 分屏 (ADR-041).
fn columns(width: u16, split: bool, detail: bool) -> (&'static str, u8) {
    if width < 100 {
        ("单区", 1)
    } else if width < 160 {
        if detail {
            ("主区+详情", 2)
        } else {
            ("主区", 1)
        }
    } else if split {
        ("三列", 3)
    } else {
        ("主区", 1)
    }
}

/// One role as getRun's `projection.team` gives it, enriched with in-flight attempt tracking from
/// committed SSE events (REQ-011 / AC-011-02).
#[derive(Debug, Clone)]
struct Member {
    role: String,
    agent: String,
    epoch: i64,
    session: String,
    removed: bool,
    /// Pending checkpoint change from `projection.team[i].pending`:
    /// `Some(Some(agent))` = pending rebind to `agent`; `Some(None)` = pending removal.
    pending: Option<Option<String>>,
    /// Currently in-flight attempt (`PREPARED | STARTING | RUNNING`) bound to this role/session.
    active_attempt: Option<String>,
    /// Latest known attempt (active or finished) for this role's current session.
    latest_attempt: Option<String>,
}

/// Attempt lifecycle fact tracked from committed Run events (`plan.imported`, `attempt.created`,
/// `attempt.moved`, `attempt.ended`, `public.*`). Never synthesized from guesses.
#[derive(Debug, Clone)]
struct AttemptTrack {
    epoch: Option<i64>,
    attempt_id: String,
    role: Option<String>,
    session_id: Option<String>,
    state: String,
    last_seq: i64,
}

/// Pinned Focus identity selected by the user (AC-011-02). `projection()` refreshes never overwrite
/// it: when the role's current binding moves to a newer epoch/agent/session, this pinned target
/// stays historical until the user explicitly selects the current binding.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FocusTarget {
    role: String,
    agent: String,
    epoch: i64,
    session: String,
    removed: bool,
    attempt_id: Option<String>,
    session_filter: bool,
}

fn is_focus_display_kind(kind: &str) -> bool {
    matches!(
        kind,
        "public.message"
            | "public.tool_started"
            | "public.tool_completed"
            | "public.diagnostic"
            | "adapter.error"
    ) || hoh_core::kinds::ProducedEventKind::is_public_gap(kind)
        || crate::focus::is_handoff_kind(kind)
}

fn is_focus_display_block(block: &hoh_core::persistence::BlockDescriptor) -> bool {
    if !is_focus_display_kind(&block.kind) {
        return false;
    }
    !(block.kind == "public.diagnostic" && block.summary == "private_or_unmapped_native_frame")
}

/// Pagination cursor state for the attached run's committed input history at watermark H (CTO Q6).
#[derive(Debug, Clone, Default)]
struct InputPaging {
    watermark: Option<i64>,
    generation: Option<i64>,
    invalid: bool,
    limit: usize,
    next_cursor: Option<String>,
    in_flight: bool,
}

/// What a reconnect says once its credentials and snapshot are read ([`App::set_connection`]).
const RENEWED: &str = "已重新连接：凭据已重新读取，快照已更新，事件流已恢复";

/// The run a client is attached to, with how many of its events it received and the latest one's seq, its attempts
/// tracked by the degraded /proc scan (docs/adr/ADR-021.md decision 8d, M2T06R-560), and how many processes hold each
/// of its attempts' termination proof (DC-FLAKE35).
#[derive(Debug)]
struct Attached {
    snapshot: Value,
    /// Of the mode events after the shown answer's watermark the last that took effect and the last after it that waits,
    /// by seq: whether it took effect, and the mode ([`mode_state`]).
    modes: std::collections::BTreeMap<i64, (bool, String)>,
    run_id: String,
    label: String,
    last: i64,
    degraded: std::collections::BTreeSet<String>,
    /// `project_id` from an SSE event. The anchor uses this, not the directory name.
    project_id: Option<String>,
    /// Committed events folded so far (AC-010-04). A projection refresh does not clear it.
    folded: super::fold::Projection,
    /// Active input-history pagination state at `folded.seed_watermark` (CTO Q6).
    input_paging: InputPaging,
    /// The event stream that had been up is down. The editor is not touched.
    stale: bool,
    catching_up: bool,
    /// The reader has an open stream.
    stream_up: bool,
    /// That open stream's host said `: upto H`: every event of this run up to its reconnect
    /// point H has been passed on. Reset by each new stream (ADR-041 S4, decision 31).
    caught: bool,
    /// A run event applied while stale (or while a key waited) still owes its getRun refresh.
    refresh_pending: bool,
    /// The newest getRun watermark seen. Every event committed before it was committed before
    /// a later Enter, so it bounds the echo heuristic (M4T02S4-109). Not used for stale.
    seen_watermark: i64,
    /// How many processes hold each attempt's proof, with the seq of the event that said so (0: an answer did). A count an
    /// event ended stays as 0 until an answer that knows of it comes.
    held: std::collections::BTreeMap<String, (usize, i64)>,
    /// The seq of the event that ended the Run: nothing is held from there on.
    held_ended: i64,
    /// `task_id -> role` recorded from committed `plan.imported` events.
    task_roles: std::collections::BTreeMap<String, String>,
    /// Attempt states and session/role links tracked from committed SSE events.
    attempts: std::collections::BTreeMap<String, AttemptTrack>,
    /// The row that says the connection was renewed, until the window the reconnect asked for is in (FLKE-R-102).
    renewed: Option<u64>,
}

/// The mode in effect and the one that waits, by the host's rule (docs/adr/ADR-036.md): what the shown getRun `answer`
/// says of both at its watermark, then the mode events `after` it in the order of their seq. No mode without an answer
/// that says one or a change after it; a `mode_pending` the answer does not have is not known, and nothing waits.
fn mode_state<'a>(
    answer: &'a Value,
    after: &'a std::collections::BTreeMap<i64, (bool, String)>,
) -> (Option<&'a str>, Option<&'a str>) {
    let told = &answer["projection"];
    let at_answer = (told["mode"].as_str(), told["mode_pending"]["to"].as_str());
    after
        .values()
        .fold(at_answer, |(mode, _), (in_effect, to)| {
            if *in_effect {
                (Some(to), None)
            } else {
                (mode, Some(to))
            }
        })
}

/// The mode after `current` in `cycle`.
fn mode_after(cycle: &[String], current: &str) -> String {
    let at = cycle.iter().position(|mode| mode == current);
    cycle[at.map_or(0, |at| (at + 1) % cycle.len())].clone()
}

/// What Shift+Tab asks for by the getRun `answer` alone (docs/adr/ADR-036.md): the mode after the one that waits there, or
/// after the one in effect; none when it says no mode, or an empty one.
pub(super) fn next_mode_of(cycle: &[String], answer: &Value) -> Option<String> {
    let no_event = Default::default();
    let (mode, waits) = mode_state(answer, &no_event);
    let mode = mode.filter(|mode| !mode.is_empty())?;
    let from = waits.unwrap_or(mode);
    (!from.is_empty()).then(|| mode_after(cycle, from))
}

impl Attached {
    /// Whether the shown answer is of event `seq` or later and says `field` itself: the event is behind it there.
    fn answered(&self, seq: i64, field: &str) -> bool {
        self.snapshot["watermark"].as_i64() >= Some(seq)
            && !self.snapshot["projection"][field].is_null()
    }

    /// The event `seq` said that the mode is `to`, or that a change to it waits. What the shown answer knows already
    /// changes nothing.
    fn mode_event(&mut self, seq: i64, in_effect: bool, to: &str) {
        if self.snapshot["watermark"].as_i64().is_none_or(|h| seq > h) {
            self.modes.insert(seq, (in_effect, to.to_owned()));
            // At no later H does any other event say anything.
            let last = |kind| self.modes.iter().rfind(|(_, (is, _))| *is == kind);
            let changed = last(true).map(|(seq, _)| *seq);
            let kept = [changed, last(false).map(|(seq, _)| *seq).max(changed)];
            self.modes.retain(|seq, _| kept.contains(&Some(*seq)));
        }
    }

    /// An event at `seq` said how many processes hold the proof of `attempt`.
    fn holds(&mut self, attempt: &str, count: usize, seq: i64) {
        if !self.answered(seq, "proof_held") {
            self.held.insert(attempt.to_owned(), (count, seq));
        }
    }
}

/// A public block id is resolved. An event id is resolved only with a non-empty
/// `project_id` (`event:{project}:{seq}:0`). `event::{seq}:0` is not.
fn block_identity_resolved(block_id: &str) -> bool {
    match block_id.strip_prefix("event:") {
        Some(rest) => !rest.is_empty() && !rest.starts_with(':'),
        None => !block_id.is_empty(),
    }
}

/// Newest folded seq whose block identity is already resolved (for example `run.last`
/// when that event has been folded). The snapshot watermark is not a candidate until
/// that seq is in the folded document.
fn newest_resolved_block(run: &Attached) -> Option<String> {
    run.folded.seqs.iter().rev().find_map(|(_, view)| {
        block_identity_resolved(&view.block_id).then(|| view.block_id.clone())
    })
}

/// The built-in default mode (REQ-001; docs/adr/ADR-022.md decision 6).
const DEFAULT_MODE: &str = "AUTO";

/// How many processes `holders` and `more` of `value` name (DC-FLAKE35).
fn holders_count(value: &Value) -> usize {
    value["holders"].as_array().map_or(0, Vec::len)
        + value["more"]
            .as_u64()
            .and_then(|m| usize::try_from(m).ok())
            .unwrap_or(0)
}

/// What an event's `holders` and `more` say, as its message line shows them: each process's pid, name and reason, the
/// host's cleaned name shown with any control character as `?` all the same (DC-FLAKE35).
fn holders_line(payload: &Value) -> String {
    let shown = |text: &str| -> String {
        display_field(text)
            .chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .collect()
    };
    let holders: Vec<String> = payload["holders"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|h| {
            let reason = shown(h["reason"].as_str().unwrap_or("原因未记录"));
            match h["pid"].as_u64() {
                Some(pid) => format!(
                    "pid {pid} {}（{reason}）",
                    shown(h["comm"].as_str().unwrap_or_default())
                ),
                None => format!("（{reason}）"),
            }
        })
        .collect();
    let more = payload["more"].as_u64().unwrap_or(0);
    match (holders.is_empty(), more) {
        (true, 0) => "不再在等任何进程".to_owned(),
        (_, 0) => format!("在等 {}", holders.join("、")),
        _ => format!("在等 {} 等，另 {more} 个", holders.join("、")),
    }
}

/// The mode the top bar shows for `project`: its configuration's `default_mode`, or the built-in one when it has no
/// configuration file or an invalid one (ADR-014; docs/adr/ADR-022.md decision 6, M2T07R-355).
pub fn mode_of(project: &std::path::Path) -> String {
    hoh_core::config::load(project)
        .map_or_else(|_| DEFAULT_MODE.to_owned(), |c| c.project.default_mode)
}

#[derive(Debug)]
struct Search {
    query: String,
    found: Option<usize>,
    /// The editor's text before the search, given back by Esc.
    draft: String,
}

#[derive(Debug)]
pub struct App {
    pub(super) pages: super::pages::Reads,
    runs_next: Option<String>,
    pub(super) more_runs: bool,
    /// The style set (NO_COLOR, read once at client start) and `ui.icons` (ADR-041 decision 80).
    look: super::style::Look,
    keymap: crate::keymap::Keymap,
    configuration_error: Option<hoh_core::config::ConfigError>,
    binding_dialog: Option<bindings::BindingDialog>,
    list_filter: Option<bindings::ListFilter>,
    focus_bookmark: Option<bindings::FocusBookmark>,
    focus_visible: bool,
    root: Option<std::path::PathBuf>,
    settings: Option<super::settings::Settings>,
    project: String,
    mode: String,
    pub(super) mode_cycle: Vec<String>,
    editor: Editor,
    submit_guard: Guard,
    history: History,
    /// The history entry shown by Up/Down, with the draft from before browsing.
    browsing: Option<(usize, String)>,
    search: Option<Search>,
    /// The Ctrl+C choice is open, with this item selected.
    menu: Option<usize>,
    messages: Vec<Row>,
    transcript: transcript::Transcript,
    history_index: std::cell::RefCell<viewport::Index>,
    page_heights: std::cell::RefCell<viewport::Heights>,
    /// The breaks of the long texts of the last exchange, by digest, length and width.
    long_breaks: std::cell::RefCell<Vec<viewport::LongBreaks>>,
    #[cfg(any(debug_assertions, test))]
    paint_cost: std::cell::Cell<[usize; 6]>,
    #[cfg(test)]
    formatted: std::cell::Cell<[usize; 2]>,
    /// How often the rows of the list, and how often a long text, were measured.
    #[cfg(test)]
    measured: std::cell::Cell<[usize; 2]>,
    #[cfg(debug_assertions)]
    owner_peaks: std::cell::RefCell<Vec<usize>>,
    /// The text read back of the anchored block, and the version it is (T04PRE-R-400).
    transcript_preview: Option<(u64, Row)>,
    run: Option<Attached>,
    /// The project's runs, those not ended first and newest first (list_runs, every page).
    runs: Vec<Listed>,
    picker: Option<Picker>,
    target_picker: Option<TargetPicker>,
    question_choice: Option<(String, String)>,
    reject_note: Option<String>,
    slash: Option<usize>,
    requests: Vec<Request>,
    /// Parallel to `requests`: the exchange each request answers.
    exchange_ids: Vec<String>,
    /// The next transcript row's identity.
    next_row: u64,
    /// Bundle the settings screen diffs against. Production uses the binary's bundle (M3G-54).
    resources: hoh_core::resource_bundle::Bundle,
    global_root: Option<Option<std::path::PathBuf>>,
    view: View,
    timeline: timeline_view::State,
    range_dialog: Option<timeline_range::RangeDialog>,
    /// Three columns only after the user picks 分屏. Returning to the Workspace clears it.
    split: bool,
    /// The pinned Focus target. None until the user picks one. A shared agent never fills this in,
    /// and a `projection()` refresh never overwrites a historical pin with a newer epoch.
    focus_target: Option<FocusTarget>,
    /// The Focus timeline result loaded via `GET /v1/runs/{run_id}/timeline?level=agent&...`.
    focus_view: Option<(
        crate::focus::FocusQuery,
        Result<crate::focus::FocusView, String>,
    )>,
    /// Next read-only Focus timeline query owed after this frame.
    pending_focus_read: Option<crate::focus::FocusQuery>,
    pub(super) focus_seek: Option<crate::focus::Seek>,
    // A split Focus pane has its own height, wrap points and distance from the tail.
    focus_scroll: usize,
    /// The page that came under a fullscreen block, and of what: the Focus goes to it when it is seen again (M3).
    focus_wants: Option<(crate::focus::FocusQuery, crate::focus::Seek)>,
    focus_room: std::cell::Cell<Option<(usize, usize)>>,
    /// The agent whose roles the open Focus picker lists.
    focus_agent: Option<String>,
    /// Selected row while the Focus picker is open.
    focus_at: Option<usize>,
    /// Selected row of the team list.
    team_at: usize,
    /// Selected row while Ctrl+P is open.
    palette: Option<usize>,
    /// The status page (AC-011-04). Scroll requests a displayed row.
    status_page: bool,
    status_scroll: usize,
    status_rows: status_page::ScrollBounds,
    /// Block identity pinned on the first Ctrl+N, frozen from the newest folded seq
    /// whose identity is already resolved. A snapshot watermark that is not folded
    /// is not a pin. Later events do not rewrite it.
    anchor_identity: Option<String>,
    /// The first Ctrl+N has chosen a pin, even when nothing was resolved yet.
    anchor_pinned: bool,
    anchor_offset: usize,
    /// The last frame's size. `(0, 0)` means nothing has been drawn yet, which is not a tiny frame.
    drawn: std::cell::Cell<(u16, u16)>,
    /// How far Ctrl+P has scrolled the ASCII diagnosis, in characters.
    diag_scroll: usize,
    /// Bottom to top. The last layer is drawn last and owns keys.
    stack: Vec<Layer>,
    /// Rows above the tail of the body, measured against [`Self::scroll_doc`]. Zero follows the
    /// newest line.
    body_scroll: usize,
    /// Document length `body_scroll` was counted on. Later appended rows stay below that page.
    scroll_doc: usize,
    /// Every submission still in this shell. Attach clears messages and leaves these.
    exchanges: Vec<Exchange>,
    /// The submission drawn at the bottom. Later events do not move it.
    latest_id: Option<String>,
    /// Local ids for submissions the host has not named (`local-N`).
    local_seq: u64,
    /// The body laid out for the last frame. Paging reads it; the next frame replaces it.
    frame_body: std::cell::RefCell<FrameBody>,
    painted: std::cell::RefCell<Painted>,
    reader: Reader,
    /// Follow-up input-history page queued by body scroll (CTO Q6, not a user exchange).
    pending_inputs_page: Option<InputsPageRequest>,
    /// Every host-bound submission of this shell and its state, oldest first (ADR-041 S4 decisions
    /// 35 and 44); the last is the current one. While it is pending, another Enter is not a new
    /// user command and the editor stays the user's. The awaited ids are the `Unseen` attempts of
    /// these submissions (M4T02S4-500, 601).
    submissions: Vec<Submission>,
    /// Command ids (and input child ids) an event already carried while no submission knew them:
    /// a receipt seen before its id was linked. A 202 linking such an id never awaits it
    /// (M4T02S4-500).
    seen_receipts: Vec<String>,
    /// Role selected by `@` / `/agent`, updated when resolution picks one role.
    input_target: Option<String>,
    /// Why the last submission was refused, drawn pinned under the body until the next Enter.
    refusal: Option<String>,
    /// Why the connection is stale (a request was answered 403; M4-T05 S5a-2, lead ruling Q2), or `None`.
    auth: Option<String>,
    /// `connection.reconnect` was chosen; the event loop takes it.
    reconnect_pending: bool,
    /// A local editor/guard notice, shown only when no submission refusal is pinned.
    input_hint: Option<String>,
    /// A block notice with no fallback block, pinned independently of refusal and local input hints (S5AF3-R-201).
    unplaced_block_notice: Option<String>,
    /// The refused submission's same-read tail is dropped, not typed (M4T02S4-104).
    drop_tail: bool,
    /// The Workspace's team summary shows one row instead of its role rows (CTO Q14).
    team_collapsed: bool,
    /// First visible row of the baseline detail.
    baseline_scroll: usize,
    /// The open drawer, if any.
    drawer: Option<Drawer>,
    /// A drawer read the event loop owes after the frame.
    pending_drawer_read: Option<DrawerRead>,
    /// Active statusline level (`minimal`, `standard`, `custom`), loaded from `.hoh/config.toml`.
    statusline: String,
    /// Custom statusline fields (0-8 distinct items), loaded from `.hoh/config.toml`.
    statusline_fields: Vec<String>,
    /// Epoch-second instant pinned for the active draw cycle so the real draw, any overlaid Status
    /// page, and `HOH_DEBUG_TUI_FRAME`'s `TestBackend` redraw render the same `elapsed` snapshot
    /// (FLAKE-26). `None` outside a draw.
    draw_now: std::cell::Cell<Option<u64>>,
    /// The `.hoh/exports` usage result the last count gave, with the epoch second it was counted at; formatted with
    /// the active icon set when drawn (S5ARB-R-100); whether the Status page asked for a count; whether one is out
    /// (M4-T05 S5a DC-T05S5A-FIX1 rule 5: counted by a job, never by the draw).
    exports_usage: Option<(ExportsUsageResult, u64)>,
    usage_wanted: bool,
    usage_in_flight: bool,
    /// The main pane the last frame laid out: whether it showed the Focus, its width and height (M4-T05 S5a
    /// DC-T05S5A-FIX1 rule 4: the content blocks' windows and the selection's scroll use it).
    pane: std::cell::Cell<Option<(bool, usize, usize)>>,
    /// Test builds: the editor sinks entered while the read-only Timeline is the view (DC-T06S5-RO I1).
    #[cfg(test)]
    closed_sinks: std::cell::RefCell<Vec<&'static str>>,
    /// The first press of a possible double click (M4-T07 S3c).
    clicks: click::ClickPairs,
    /// The Workspace's public content blocks and their bounded list (M4-T05 S5a).
    blocks: blocks::Blocks,
    /// The query field of the open block search ([`Layer::BlockSearch`]).
    block_query: Option<Editor>,
}

struct DrawNowGuard<'a> {
    slot: &'a std::cell::Cell<Option<u64>>,
    previous: Option<u64>,
}

impl Drop for DrawNowGuard<'_> {
    fn drop(&mut self) {
        self.slot.set(self.previous);
    }
}

/// `/agent`, `@role`, plain input and a new-run goal stay in the editor until 202.
/// Other slash commands clear the line immediately, as they did before AC-010-03.
fn keeps_draft_until_accepted(command: &str) -> bool {
    let head = command.split_whitespace().next().unwrap_or("");
    match head {
        "/settings" | "/plan" | "/build" | "/auto" | "/resume" | "/status" | "/help" | "/team"
        | "/model" | "/statusline" => false,
        "/agent" => true,
        _ => !command.starts_with('/'),
    }
}

impl App {
    pub fn new(project: String, history: History) -> App {
        let messages = history
            .notice()
            .map(|text| Row {
                summary_seq: None,
                breaks: Default::default(),
                id: 0,
                text: text.to_owned(),
                block: None,
            })
            .into_iter()
            .collect();
        App {
            pages: Default::default(),
            runs_next: None,
            more_runs: false,
            look: super::style::Look::default(),
            keymap: super::actions::default_keymap(),
            configuration_error: None,
            binding_dialog: None,
            list_filter: None,
            focus_bookmark: None,
            focus_visible: false,
            root: None,
            settings: None,
            project,
            mode: DEFAULT_MODE.to_owned(),
            mode_cycle: hoh_core::config::Config::default().ui.mode_cycle,
            editor: Editor::default(),
            submit_guard: Guard::default(),
            history,
            browsing: None,
            search: None,
            menu: None,
            messages,
            transcript: Default::default(),
            history_index: Default::default(),
            page_heights: Default::default(),
            long_breaks: Default::default(),
            #[cfg(any(debug_assertions, test))]
            paint_cost: Default::default(),
            #[cfg(test)]
            formatted: Default::default(),
            #[cfg(test)]
            measured: Default::default(),
            #[cfg(debug_assertions)]
            owner_peaks: Default::default(),
            transcript_preview: None,
            run: None,
            runs: Vec::new(),
            picker: None,
            target_picker: None,
            question_choice: None,
            reject_note: None,
            slash: None,
            requests: Vec::new(),
            exchange_ids: Vec::new(),
            next_row: 1,
            resources: hoh_core::resource_bundle::Bundle::current(),
            global_root: None,
            view: View::Workspace,
            timeline: timeline_view::State::default(),
            range_dialog: None,
            split: false,
            focus_target: None,
            focus_view: None,
            pending_focus_read: None,
            focus_seek: None,
            focus_scroll: 0,
            focus_wants: None,
            focus_room: std::cell::Cell::new(None),
            focus_agent: None,
            focus_at: None,
            team_at: 0,
            palette: None,
            status_page: false,
            status_scroll: 0,
            status_rows: Default::default(),
            anchor_identity: None,
            anchor_pinned: false,
            anchor_offset: 0,
            drawn: std::cell::Cell::new((0, 0)),
            diag_scroll: 0,
            stack: Vec::new(),
            body_scroll: 0,
            scroll_doc: 0,
            exchanges: Vec::new(),
            latest_id: None,
            local_seq: 0,
            frame_body: std::cell::RefCell::new(FrameBody::default()),
            painted: Default::default(),
            reader: Default::default(),
            pending_inputs_page: None,
            submissions: Vec::new(),
            seen_receipts: Vec::new(),
            input_target: None,
            refusal: None,
            auth: None,
            reconnect_pending: false,
            input_hint: None,
            unplaced_block_notice: None,
            drop_tail: false,
            team_collapsed: false,
            baseline_scroll: 0,
            drawer: None,
            pending_drawer_read: None,
            statusline: hoh_core::config::Config::default().ui.statusline,
            statusline_fields: hoh_core::config::Config::default().ui.statusline_fields,
            draw_now: std::cell::Cell::new(None),
            pane: std::cell::Cell::new(None),
            exports_usage: None,
            usage_wanted: false,
            usage_in_flight: false,
            #[cfg(test)]
            closed_sinks: std::cell::RefCell::default(),
            clicks: click::ClickPairs::default(),
            blocks: blocks::Blocks::default(),
            block_query: None,
        }
    }

    /// Isolate settings tests from the process configuration without changing its environment.
    #[cfg(test)]
    pub fn with_global_root(mut self, root: Option<std::path::PathBuf>) -> Self {
        self.global_root = Some(root);
        self
    }

    /// Settings diffs against `bundle` instead of the binary's bundle (M3G-54).
    #[cfg(test)]
    pub fn set_resource_bundle(&mut self, bundle: hoh_core::resource_bundle::Bundle) {
        self.resources = bundle;
    }

    /// The shell of `project`: its name, its input history and its configured mode (see [`mode_of`]).
    pub fn open(project: &std::path::Path) -> App {
        let name = project.file_name().map_or_else(
            || project.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let mut app = App::new(name, History::load(project));
        app.mode = mode_of(project);
        app.root = Some(project.to_path_buf());
        match app.reload_ui() {
            Ok(config) if config.ui.view == "timeline" => app.enter_timeline(),
            Ok(_) => {}
            Err(error) => {
                app.say(format!("REQ-018 配置无效：{error}"));
                app.configuration_error = Some(error);
            }
        }
        app
    }

    /// The mode new runs start in: the applied mode.
    pub fn mode(&self) -> &str {
        self.modes().0
    }

    /// The mode in effect, and the one that waits for its safe point.
    fn modes(&self) -> (&str, Option<&str>) {
        let (mode, waits) = self
            .run
            .as_ref()
            .map_or((None, None), |run| mode_state(&run.snapshot, &run.modes));
        (mode.unwrap_or(&self.mode), waits)
    }

    fn question_options(&self) -> Vec<(String, String, String)> {
        self.run
            .as_ref()
            .into_iter()
            .flat_map(|r| {
                r.snapshot["projection"]["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
            })
            .flat_map(|q| {
                q["choices"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| {
                        Some((
                            q["question_id"].as_str()?.to_owned(),
                            c["choice_id"].as_str()?.to_owned(),
                            c["label"].as_str()?.to_owned(),
                        ))
                    })
            })
            .collect()
    }

    /// Applied mode, plus `待 {pending}` while a requested mode has not taken effect (AC-010-02).
    fn mode_label(&self) -> String {
        let (mode, waits) = self.modes();
        match waits {
            Some(pending) if pending != mode => {
                format!("{mode} {} 待 {pending}", self.look.icon(Icon::Dot))
            }
            _ => mode.to_owned(),
        }
    }

    /// Replace the transcript only after the full, pinned bootstrap has arrived. Neither
    /// a failed read nor a generation change clears the editor or its local exchanges.
    pub(super) fn install_window(&mut self, window: super::feed::Window) {
        let super::feed::Window {
            events,
            bindings,
            older,
            inputs,
            snapshot,
        } = window;
        let newer_inputs = self.inputs_watermark() > snapshot["watermark"].as_i64();
        if newer_inputs && let Some((req, _)) = self.pages.input_query.take() {
            // The read of its next page ends with the reads below: its cursor is there to be asked again.
            self.inputs_page_failed(&req, false);
        }
        let Some(run) = self.run.as_mut().filter(|r| snapshot["run_id"] == r.run_id) else {
            return;
        };
        let run_id = run.run_id.clone();
        let renewed = run.renewed.take();
        let h = snapshot["watermark"].as_i64().unwrap_or_default();
        if run.last != 0 {
            run.last = 0;
            // Inputs of a later watermark than this window's stay; its events come again.
            if newer_inputs {
                run.folded.seqs.clear();
            } else {
                run.folded = super::fold::Projection::default();
                run.input_paging = InputPaging::default();
            }
            run.attempts.clear();
            run.task_roles.clear();
            self.clear_rows();
            self.pages = Default::default();
            self.reset_blocks();
        }
        self.transcript.reset(h, older);
        self.account();
        self.mark_stale();
        if let Some(run) = self.run.as_mut() {
            run.catching_up = true;
        }
        for event in events {
            self.timeline_fact(&event);
            self.event(&event);
        }
        // The window is the history the stream goes on from, also when an answer newer than its own is shown.
        self.projection(&snapshot);
        if let Some(run) = self.run.as_mut() {
            // Snapshot identities are resolved by same-H E and T, even when
            // there was a creation or a message in the tail. A session alone
            // cannot prove which epoch an active attempt belongs to.
            run.attempts
                .retain(|_, a| !matches!(a.state.as_str(), "PREPARED" | "STARTING" | "RUNNING"));
            for b in bindings {
                run.track(
                    &b.id,
                    b.seq,
                    Some(b.role),
                    Some(b.epoch),
                    b.session,
                    Some(&b.state),
                );
            }
        }
        if let Some((limit, page)) = inputs {
            self.apply_inputs_first_page(&run_id, h, limit, &page);
        }
        // The reconnect's own window: its notice is the newest row, not one the window replaced or put its events below.
        if let Some(id) = renewed {
            self.messages.retain(|row| row.id != id);
            self.note(RENEWED.to_owned());
        }
        self.transcript.installed = self.next_row;
    }

    /// A getRun answer, whoever read it: the one way in for all that it replaces (the snapshot, the mode, the label, the
    /// proofs held). The ways of reading one are ordered by nothing else, so one that is older than the answer shown, or
    /// of another Run, replaces nothing (false); what an event after its watermark wrote stays. One without a watermark
    /// counts as new.
    pub fn projection(&mut self, value: &Value) -> bool {
        let watermark = value["watermark"].as_i64();
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        if value["run_id"].as_str().is_some_and(|id| id != run.run_id) {
            return false;
        }
        self.tracking(&value["projection"]["degraded_tracking"]);
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        if watermark
            .zip(run.snapshot["watermark"].as_i64())
            .is_some_and(|(h, shown)| h < shown)
        {
            return false;
        }
        run.snapshot = value.clone();
        // The answer says the mode at its watermark: only what came after it is still to be added.
        run.modes
            .retain(|seq, _| watermark.is_some_and(|h| *seq > h));
        if let Some(watermark) = watermark {
            run.seen_watermark = run.seen_watermark.max(watermark);
        }
        if let Some(label) = value["projection"]["label"].as_str() {
            run.label = label.to_owned();
        }
        self.proof_held(&value["projection"]["proof_held"]);
        if self.question_choice.as_ref().is_some_and(|selected| {
            !self
                .question_options()
                .iter()
                .any(|(q, c, _)| q == &selected.0 && c == &selected.1)
        }) {
            self.question_choice = None;
        }
        true
    }

    /// Seed committed input history from `GET /v1/runs/{run_id}/inputs` at snapshot watermark H
    /// (CR-028 C3 / Q6).
    #[cfg(test)]
    pub fn seed_inputs(&mut self, watermark: i64, items: &[hoh_core::persistence::InputStateItem]) {
        if let Some(run) = self.run.as_mut() {
            run.folded.seed_inputs(watermark, items);
        }
    }

    /// The run id currently attached, if any.
    pub fn attached_run_id(&self) -> Option<&str> {
        self.run.as_ref().map(|r| r.run_id.as_str())
    }

    /// Snapshot watermark H for which the first input-history page is currently seeded.
    pub fn inputs_watermark(&self) -> Option<i64> {
        self.run.as_ref().and_then(|r| {
            let paging = &r.input_paging;
            let generation = r.snapshot["projection"]["ui"]["index_status"]["generation"].as_i64();
            if paging.invalid || paging.generation != generation {
                None
            } else {
                paging.watermark
            }
        })
    }

    /// Apply the first `GET /v1/runs/{run_id}/inputs` page at `requested_watermark` (CTO Q6).
    /// Pages whose `page.watermark != requested_watermark`, or older than the one taken in, are ignored.
    pub fn apply_inputs_first_page(
        &mut self,
        run_id: &str,
        requested_watermark: i64,
        limit: usize,
        page: &hoh_core::persistence::InputsPage,
    ) -> bool {
        if self.inputs_watermark() > Some(requested_watermark) {
            return false;
        }
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        if run.run_id != run_id || !run.folded.seed_inputs_page(requested_watermark, page) {
            return false;
        }
        run.input_paging = InputPaging {
            watermark: Some(requested_watermark),
            generation: run.snapshot["projection"]["ui"]["index_status"]["generation"].as_i64(),
            invalid: false,
            limit: limit.clamp(1, 500),
            next_cursor: page.next_cursor.clone(),
            in_flight: false,
        };
        self.pending_inputs_page = None;
        #[cfg(debug_assertions)]
        crate::debug_hold::inputs(requested_watermark, page);
        true
    }

    /// Append a follow-up page loaded on scroll for `req` (CTO Q6).
    /// Pages whose `page.watermark != req.watermark` are ignored without advancing the cursor.
    pub fn apply_inputs_next_page(
        &mut self,
        req: &InputsPageRequest,
        page: &hoh_core::persistence::InputsPage,
    ) -> bool {
        let before = self.input_count();
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        if run.run_id != req.run_id || run.input_paging.watermark != Some(req.watermark) {
            return false;
        }
        run.input_paging.in_flight = false;
        if !run.folded.append_inputs_page(req.watermark, page) {
            run.input_paging.next_cursor = Some(req.cursor.clone());
            return false;
        }
        run.input_paging.next_cursor = page
            .next_cursor
            .clone()
            .filter(|next| next.as_str() != req.cursor.as_str());
        #[cfg(debug_assertions)]
        crate::debug_hold::inputs(req.watermark, page);
        // PageUp admitted older inputs *above* an already visible
        // dialogue. Only new events below that dialogue should shift
        // its distance from the tail. Keep any unapplied SSE growth.
        if self.body_scroll > 0 && self.transcript.h > 0 {
            let frame = self.frame_body.borrow();
            if frame.scroll_max.saturating_sub(self.body_scroll) >= frame.reveal.before_dialogue {
                let growth = self.input_count().saturating_sub(before);
                self.scroll_doc = self.scroll_doc.saturating_add(growth);
            }
        }
        true
    }

    /// Say that a scrolled inputs page expired, naming the top-level `snapshot_watermark`
    /// (ADR-041 S4). The editor, the anchor and any held draft stay as they are.
    pub fn note_expired_snapshot(&mut self, watermark: Option<i64>) {
        match watermark {
            Some(watermark) => self.say(format!("分页已过期，快照水位 {watermark}")),
            None => self.say("分页已过期，410 未带快照水位".to_owned()),
        }
    }

    /// Record a failed scroll-triggered page load without fabricating empty history.
    /// On 410 `CURSOR_EXPIRED`, stop reusing the expired cursor until the next snapshot refresh;
    /// on transient errors (e.g. 503), retain the cursor so a later scroll can retry.
    pub fn inputs_page_failed(&mut self, req: &InputsPageRequest, expired: bool) {
        let Some(run) = self.run.as_mut() else {
            return;
        };
        if run.run_id != req.run_id || run.input_paging.watermark != Some(req.watermark) {
            return;
        }
        run.input_paging.in_flight = false;
        if expired {
            run.input_paging.invalid = true;
            run.input_paging.next_cursor = None;
        } else if run.input_paging.next_cursor.is_none() {
            run.input_paging.next_cursor = Some(req.cursor.clone());
        }
    }

    /// Take the next scroll-triggered input-history page request, if any.
    pub fn take_pending_inputs_page(&mut self) -> Option<InputsPageRequest> {
        self.pending_inputs_page.take()
    }

    pub fn next_mode(&self) -> String {
        let (mode, waits) = self.modes();
        mode_after(&self.mode_cycle, waits.unwrap_or(mode))
    }

    fn has_run(&self) -> bool {
        self.run.is_some()
            || self
                .requests
                .iter()
                .any(|r| matches!(r, Request::Start { .. }))
    }

    fn choose_mode(&mut self, exchange_id: &str, mode: &str) {
        if self.has_run() {
            self.push_request(exchange_id.to_owned(), Request::SetMode(mode.to_owned()));
        } else {
            self.mode = mode.to_owned();
        }
    }

    /// The stream that had been up is down. The draft stays in the editor.
    pub fn mark_stale(&mut self) {
        if let Some(run) = self.run.as_mut() {
            run.catching_up = false;
            run.stale = true;
            run.stream_up = false;
            run.caught = false;
        }
    }

    /// The reader has an open stream again. Stale stays until that stream is caught up.
    pub fn mark_stream_up(&mut self) {
        if let Some(run) = self.run.as_mut() {
            run.stream_up = true;
            run.caught = false;
        }
    }

    /// The open stream's `: upto H`. Its events up to H were passed on before this, in order,
    /// so they are already applied. H is the host's reconnect point for this run's stream, not
    /// getRun's project-wide watermark.
    pub fn stream_caught_up(&mut self, upto: i64) {
        if let Some(run) = self.run.as_mut()
            && run.stream_up
        {
            run.caught = true;
            self.transcript.synced = Some(upto);
        }
    }

    /// The pending re-check: drop stale once the stream is up and has caught up. Local, no HTTP,
    /// so every turn may call it. True when stale was dropped.
    pub fn maybe_clear_stale(&mut self) -> bool {
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        if run.stale && run.stream_up && run.caught {
            run.catching_up = false;
            run.stale = false;
            return true;
        }
        false
    }

    /// A run event's getRun waits until stale has ended and no key is waiting.
    pub fn defer_snapshot_refresh(&mut self) {
        if let Some(run) = self.run.as_mut() {
            run.refresh_pending = true;
        }
    }

    /// The deferred refresh is owed now. Taking it clears it.
    pub fn take_snapshot_refresh(&mut self) -> bool {
        self.run
            .as_mut()
            .is_some_and(|run| std::mem::take(&mut run.refresh_pending))
    }

    pub fn is_stale(&self) -> bool {
        self.run.as_ref().is_some_and(|run| run.stale)
    }

    /// Bind the shell to run `run_id`, shown as `label`.
    pub fn attach(&mut self, run_id: &str, label: &str) {
        self.pages = Default::default();
        let again = self.attached_run_id() == Some(run_id);
        self.run = Some(Attached {
            snapshot: Value::Null,
            modes: std::collections::BTreeMap::new(),
            run_id: run_id.to_owned(),
            label: label.to_owned(),
            last: 0,
            degraded: std::collections::BTreeSet::new(),
            project_id: None,
            folded: super::fold::Projection::default(),
            input_paging: InputPaging::default(),
            stale: false,
            catching_up: false,
            stream_up: false,
            caught: false,
            refresh_pending: false,
            seen_watermark: 0,
            held: std::collections::BTreeMap::new(),
            held_ended: 0,
            task_roles: std::collections::BTreeMap::new(),
            attempts: std::collections::BTreeMap::new(),
            renewed: None,
        });
        self.bind_timeline(run_id, again);
        self.pending_inputs_page = None;
        self.focus_target = None;
        self.focus_view = None;
        self.pending_focus_read = None;
        // A text whose block is of the run left behind leaves with that run's blocks and rows.
        if self.pinned_block().is_some() {
            self.settle_latest();
        }
        self.clear_rows();
        // A refusal pinned on the run left behind answers nothing on this one (M4T02S4-404).
        self.refusal = None;
        self.input_hint = None;
        self.drop_tail = false;
        self.picker = None;
        self.withdraw_target_picker();
        self.pop_layer(Layer::RunPicker);
        self.go_to_end();
        self.transcript.echoes.clear();
        // Another Run: none of the former's blocks, layers, search or jobs (DC-T05S5A-FIX1 rule 2). The same one again
        // is a renewed attachment: the bookmark waits on, and may be read once more (T04PRE-R-155).
        self.reset_blocks();
        if !again {
            (self.painted, self.reader) = Default::default();
        }
        self.transcript.attach(again);
        self.account();
    }

    /// The content block state starts again (another Run attached, or the connection renewed: DC-T05S5A-FIX1 rule 2):
    /// list, facts, selection, expansion, fullscreen, the block search layer and the queued jobs; the answers of the
    /// older generation are dropped when they come. The draft is untouched.
    pub(crate) fn reset_blocks(&mut self) {
        self.remember_anchor();
        self.hold_texts();
        self.transcript.h = 0;
        self.transcript_preview = None;
        self.blocks.reset();
        self.unplaced_block_notice = None;
        self.block_query = None;
        self.pop_layer(Layer::BlockSearch);
    }

    pub(super) fn runs_cursor(&self) -> Option<String> {
        self.runs_next.clone()
    }

    pub(super) fn list_page(&mut self, page: crate::client::RunsPage, append: bool) {
        self.runs_next = page.cursor;
        if append {
            for run in page.items.iter().map(Listed::of) {
                if self.runs.iter().any(|r| r.run_id == run.run_id) {
                    continue;
                }
                if let Some(picker) = self.picker.as_mut()
                    && !run.ended()
                {
                    picker.runs.push(run.clone());
                }
                self.runs.push(run);
            }
        } else {
            self.list(&page.items);
        }
    }

    /// The project's runs as list_runs gives them: listed those not ended first, each group newest first.
    pub fn list(&mut self, items: &[Value]) {
        let mut runs: Vec<Listed> = items.iter().map(Listed::of).collect();
        runs.sort_by(|a, b| {
            a.ended()
                .cmp(&b.ended())
                .then_with(|| b.created_at.cmp(&a.created_at))
        });
        self.runs = runs;
    }

    /// The project's baseline (docs/adr/ADR-031.md decision 13, CR-028 §2): when attached and
    /// `projection.ui.baseline` is present at the same watermark H, read it directly (never
    /// replaced by `run_baseline` or a stale `list_runs`); otherwise compute from `self.runs`.
    fn baseline(&self) -> String {
        if self.run.as_ref().is_some_and(|r| {
            r.snapshot["projection"]["ui"]["index_status"]["state"].as_str() == Some("rebuilding")
        }) {
            return "重建中".to_owned();
        }
        if let Some(ui_baseline) = self
            .run
            .as_ref()
            .and_then(|r| r.snapshot["projection"]["ui"]["baseline"].as_object())
        {
            return ui_baseline
                .get("commit")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .map_or_else(|| "无".to_owned(), |c| c.chars().take(12).collect());
        }
        self.runs
            .iter()
            .filter(|r| r.state == "COMPLETED")
            .filter_map(|r| r.accepted.as_ref())
            .max_by_key(|(_, seq)| *seq)
            .map_or_else(
                || "无".to_owned(),
                |(commit, _)| commit.chars().take(12).collect(),
            )
    }

    /// Open the selector of the runs not ended; false when there is none.
    fn open_picker(&mut self, leaves: bool, exchange_id: Option<String>) -> bool {
        let runs: Vec<Listed> = self.runs.iter().filter(|r| !r.ended()).cloned().collect();
        if runs.is_empty() {
            if self.runs_next.is_none() {
                return false;
            }
            self.more_runs = true;
        }
        self.picker = Some(Picker {
            runs,
            selected: 0,
            leaves,
            exchange_id,
        });
        self.push_layer(Layer::RunPicker);
        true
    }

    fn push_layer(&mut self, layer: Layer) {
        self.stack.retain(|open| *open != layer);
        self.stack.push(layer);
    }

    fn pop_layer(&mut self, layer: Layer) {
        self.stack.retain(|open| *open != layer);
    }

    /// `/resume`'s selector of the runs not ended for the submission `id`: Esc closes it, Enter attaches the run chosen.
    /// The slash command and the palette's `resume` row (CTO ruling G2) open it the same way; neither edits the draft.
    fn open_resume(&mut self, id: &str) {
        if !self.open_picker(false, Some(id.to_owned())) {
            self.outcome(id, Outcome::error("没有可附着的 Run", "没有可附着的 Run。"));
        }
    }

    /// Open attach's selector (docs/adr/ADR-031.md decision 12): Esc leaves the shell.
    pub fn pick(&mut self) {
        if !self.open_picker(true, None) {
            self.note("没有可附着的 Run。".to_owned());
        }
    }

    fn push_request(&mut self, exchange_id: String, request: Request) {
        self.exchange_ids.push(exchange_id);
        self.requests.push(request);
    }

    /// What was asked of the host since the last call, in order, each with its exchange.
    ///
    /// Test builds only. The product loop drains with [`Self::take_held_requests`] and keeps a
    /// host-bound submission pending until the worker's effect.
    /// Library tests that do not model the worker drain the queue here instead; only those builds
    /// accept the drained host submission here, through the product's [`Self::settle`].
    /// Tests of the pending state itself use [`Self::take_held_requests`].
    #[cfg(test)]
    pub fn take_bound_requests(&mut self) -> Vec<(String, Request)> {
        let taken = self.take_held_requests();
        self.accept_taken_for_tests(&taken);
        taken
    }

    /// Drain the queue without any acceptance: the product loop's view of it.
    pub(crate) fn take_held_requests(&mut self) -> Vec<(String, Request)> {
        let requests = std::mem::take(&mut self.requests);
        let ids = std::mem::take(&mut self.exchange_ids);
        ids.into_iter().zip(requests).collect()
    }

    /// What was asked of the host since the last call, in order.
    ///
    /// Tests compare [`Request`] values. The loop uses [`Self::take_bound_requests`] so each
    /// request keeps its exchange id.
    #[cfg(test)]
    pub fn take_requests(&mut self) -> Vec<Request> {
        self.take_bound_requests()
            .into_iter()
            .map(|(_, request)| request)
            .collect()
    }

    /// The library stand-in for a 202: a drained Input, InputTo or Start of the pending
    /// submission is accepted. A target resolution is not a POST and accepts nothing. The
    /// `hoh` binary is built without `cfg(test)`; there only the worker's effect accepts.
    #[cfg(test)]
    fn accept_taken_for_tests(&mut self, taken: &[(String, Request)]) {
        for (exchange_id, request) in taken {
            if matches!(
                request,
                Request::Input(_) | Request::InputTo { .. } | Request::Start { .. }
            ) {
                self.settle(exchange_id, Fact::Accepted { command_id: None });
            }
        }
    }

    fn exchange_index(&self, key: &str) -> Option<usize> {
        if key.is_empty() {
            return None;
        }
        self.exchanges.iter().position(|exchange| {
            exchange.id == key || exchange.aliases.iter().any(|alias| alias == key)
        })
    }

    /// Remember `extra` as another name of the exchange `known` already names.
    pub fn alias(&mut self, known: &str, extra: &str) {
        if known.is_empty() || extra.is_empty() || known == extra {
            return;
        }
        let Some(index) = self.exchange_index(known) else {
            return;
        };
        let exchange = &mut self.exchanges[index];
        if exchange.id != extra && !exchange.aliases.iter().any(|alias| alias == extra) {
            exchange.aliases.push(extra.to_owned());
            self.hold_texts();
        }
    }

    /// The host's command id answers this submission, and its acceptance is still outstanding.
    ///
    /// An intake rejection names only `child_id(command_id, "input")`, not the command
    /// (M4A-251), so that id is an alias from the moment the command is bound. The id joins the
    /// submission's ids through the state machine, which also decides whether its acceptance
    /// event is still awaited (DC-M4T02S4b item 1; M4T02S4-401).
    pub fn bind_command(&mut self, exchange_id: &str, command_id: &str) {
        self.settle(
            exchange_id,
            Fact::Bound {
                command_id: command_id.to_owned(),
            },
        );
    }

    /// The submission with this exchange id, if any.
    fn submission_at(&self, exchange_id: &str) -> Option<usize> {
        self.submissions
            .iter()
            .position(|submission| submission.exchange_id == exchange_id)
    }

    /// The submission of `exchange_id` while it is pending: found by its identity, not as the
    /// newest pending one (S4 observation B).
    fn pending_at(&self, exchange_id: &str) -> Option<usize> {
        self.submissions.iter().position(|submission| {
            submission.state == State::Pending && submission.exchange_id == exchange_id
        })
    }

    /// The pending submission: only the newest one can be pending.
    fn pending(&self) -> Option<usize> {
        self.submissions
            .iter()
            .rposition(|submission| submission.state == State::Pending)
    }

    /// `command_id` is bound to `exchange_id` before the worker POSTs it. While the submission
    /// is pending the id joins its attempts (its receipt is awaited, unless an event already
    /// carried it while no submission knew it). On a final state the fact only records the
    /// alias of the open exchange: nothing is awaited after `Accepted`, `Refused` or
    /// `Discarded` (M4T02S4-500, 601).
    fn bound(&mut self, exchange_id: &str, command_id: &str) {
        if command_id.is_empty() {
            return;
        }
        let input = hoh_core::ids::child_id(command_id, "input");
        if let Some(submission) = self.submissions.iter_mut().find(|submission| {
            submission.exchange_id == exchange_id && submission.state == State::Pending
        }) {
            submission.bind(command_id, &self.seen_receipts);
            return;
        }
        self.alias(exchange_id, command_id);
        self.alias(exchange_id, &input);
    }

    /// The intake of the exchange `exchange_id` was rejected (M4A-251): no acceptance of its
    /// attempts will follow, so none is awaited.
    fn retire_receipts(&mut self, exchange_id: &str) {
        for submission in self
            .submissions
            .iter_mut()
            .filter(|submission| submission.exchange_id == exchange_id)
        {
            for attempt in &mut submission.attempts {
                attempt.receipt = Receipt::Retired;
            }
        }
    }

    /// Move the latest exchange into the notice list once, so a newer submission can take the bottom.
    fn settle_latest(&mut self) {
        let Some(exchange) = self.pinned_exchange() else {
            return;
        };
        // Its event left the window before it: a text that is no longer the latest one leaves too, as every other
        // user's does (decision 45). Paging back brings it.
        let gone = self.known_block(exchange).is_some() && self.without_echo(exchange);
        let id = exchange.id.clone();
        let Some(index) = self.exchange_index(&id) else {
            return;
        };
        let exchange = &mut self.exchanges[index];
        exchange.settled = true;
        let quote = late_quote(&exchange.user);
        let text = std::mem::replace(&mut exchange.user, quote);
        if !gone {
            exchange.row_bytes = text.len();
            let results = [exchange.error.clone(), exchange.answer.clone()];
            let first = self.next_row;
            self.note(text);
            for line in results.into_iter().flatten() {
                self.note(line);
            }
            self.exchanges[index].rows = first..self.next_row;
        }
    }

    /// The rows of a settled text leave the window.
    fn drop_settled(&mut self, index: usize) {
        let exchange = &mut self.exchanges[index];
        let rows = std::mem::replace(&mut exchange.rows, 0..0);
        exchange.row_bytes = 0;
        self.messages.retain(|row| !rows.contains(&row.id));
    }

    /// `exchange` takes the bottom of the pane from the latest one, in one step for what stays known. The window gives
    /// way before its text comes in.
    fn pin(&mut self, mut exchange: Exchange) {
        self.settle_latest();
        let text = std::mem::take(&mut exchange.user);
        self.latest_id = Some(exchange.id.clone());
        self.exchanges.push(exchange);
        self.reserve_text(text.len());
        if let Some(latest) = self.exchanges.last_mut() {
            latest.user = text;
        }
        self.account();
    }

    /// The blocks that stay known although their event leaves the window (ADR-041 decision 45): the latest text's,
    /// which is still drawn, and while a submission is pending those of the echoes that came after its Enter: its 202
    /// may name any of them. So does a settled text's that stands without its event, until its row leaves. Asked again
    /// wherever a block could be forgotten.
    fn hold_texts(&mut self) {
        let mut ids = self
            .pinned_exchange()
            .map(Exchange::blocks)
            .unwrap_or_default();
        let alone = self.exchanges.iter();
        let alone = alone.filter(|e| !e.rows.is_empty() && self.without_echo(e));
        ids.extend(alone.filter_map(|e| self.known_block(e).map(str::to_owned)));
        if let Some(at) = self.pending() {
            let after = self.submissions[at].after;
            let echoes = self.transcript.echoes.iter();
            ids.extend(
                echoes
                    .filter(|(_, seq)| *seq > after)
                    .map(|(input, _)| hoh_core::ids::child_id(input, "public")),
            );
            ids.extend(self.blocks.held_after(self.attached_run_id(), after));
        }
        ids.sort_unstable();
        ids.dedup();
        let released = self.blocks.hold(ids);
        self.forget_unseen(released);
    }

    /// Drop every transcript row.
    fn clear_rows(&mut self) {
        self.messages.clear();
        for exchange in &mut self.exchanges {
            exchange.rows = 0..0;
            exchange.row_bytes = 0;
        }
    }

    /// Open a submission. Its id is local until the host names the command.
    fn open_exchange(&mut self, text: &str) -> String {
        self.local_seq = self.local_seq.saturating_add(1);
        let id = format!("local-{}", self.local_seq);
        self.pin(Exchange::new(
            id.clone(),
            Vec::new(),
            format!("你：{text}"),
            None,
        ));
        id
    }

    /// Pause or Cancel from the Ctrl+C menu (M4A-254). `label` is the user line, `暂停` or `取消任务`.
    pub(crate) fn open_control(&mut self, label: &str) -> String {
        self.open_exchange(label)
    }

    /// Record one result of the submission `exchange_id`. An unknown id is a notice: it answers nothing.
    pub fn outcome<'a>(&mut self, exchange_id: &str, delivery: impl Into<OutcomeDelivery<'a>>) {
        match delivery.into() {
            OutcomeDelivery::Notice(outcome) => self.record_outcome(exchange_id, outcome, true),
            OutcomeDelivery::Event(outcome, row) => {
                *row = self.outcome_notice(exchange_id, outcome, true);
            }
        }
    }

    /// Store `outcome` on the exchange. `announce` writes a settled or non-latest result back into
    /// the follow view. A settled acceptance receipt passes `announce` false: the receipt stays on
    /// the exchange and is not quoted onto the tail (M4A-250).
    fn record_outcome(&mut self, exchange_id: &str, outcome: Outcome, announce: bool) {
        if let Some(line) = self.outcome_notice(exchange_id, outcome, announce) {
            self.note(line);
        }
    }

    fn outcome_notice(
        &mut self,
        exchange_id: &str,
        outcome: Outcome,
        announce: bool,
    ) -> Option<String> {
        let Some(index) = self.exchange_index(exchange_id) else {
            return Some(outcome.text);
        };
        let latest = self.latest_id.clone();
        let dot = self.look.icon(Icon::Dot);
        let exchange = &mut self.exchanges[index];
        let line = if let Some(title) = outcome.error_title {
            exchange.error_title = Some(title);
            exchange.error = Some(outcome.text.clone());
            outcome.text
        } else if exchange.answer.as_deref() == Some(outcome.text.as_str()) {
            return None;
        } else if let Some(existing) = exchange.answer.clone() {
            let line = outcome.text;
            exchange.answer = Some(format!("{existing} {dot} {line}"));
            line
        } else {
            exchange.answer = Some(outcome.text.clone());
            outcome.text
        };
        let exchange = &self.exchanges[index];
        if announce && (latest.as_deref() != Some(exchange.id.as_str()) || exchange.settled) {
            Some(attribute_late(&exchange.user, &line, self.look.icons))
        } else {
            None
        }
    }

    /// The editor row is on this frame. Before the first draw the size is unset, so a layer may
    /// still forward into the editor. A drawn frame shorter than three rows has no editor row:
    /// Team and Focus then keep the character and the paste (M4A-205). Slash stays closed, so
    /// the draft keeps what was typed and Enter does not run an undrawn item (M4A-252). The
    /// editor itself still keeps the draft, including on a 1×1 cell that only shows `!`.
    fn editor_on_screen(&self) -> bool {
        let (width, height) = self.drawn.get();
        width == 0 || height == 0 || (width >= 2 && height >= 3)
    }

    /// An event of the attached run: shown and counted once (its seq past the latest one's); the acceptance of an
    /// input sent says whether it answered a question. True for a new `run.*` event (the run's label may change).
    pub fn event(&mut self, event: &Value) -> bool {
        let versions = crate::client::versions([event]);
        self.received(versions.map(|(_, id, seq)| (id, seq)));
        let Some((applied_seq, ordinal, reading)) = self.begin_event(event) else {
            return false;
        };
        let kind = {
            let Some(run) = self.run.as_mut() else {
                return false;
            };
            // One event through the pure fold, then merged. A repeated seq keeps the first write.
            if let Some(project_id) = event["project_id"].as_str().filter(|id| !id.is_empty()) {
                run.project_id = Some(project_id.to_owned());
            }
            let Some(seq) = event["seq"].as_i64().filter(|seq| *seq > run.last) else {
                // A replayed event (the stream read again from its start after a reconnect) adds no row; its block
                // comes back to the block state the reset emptied (DC-T05S5A-FIX1 rule 2).
                if let Some(seq) = event["seq"].as_i64() {
                    let project = event["project_id"]
                        .as_str()
                        .filter(|p| !p.is_empty())
                        .map(str::to_owned)
                        .or_else(|| run.project_id.clone())
                        .unwrap_or_default();
                    let own_run = event["run_id"].as_str().filter(|r| !r.is_empty());
                    let run_id = own_run.unwrap_or(&run.run_id).to_owned();
                    let kind = event["kind"].as_str().unwrap_or_default();
                    self.room_for_replay(event);
                    if kind == "plan.imported" {
                        self.blocks
                            .observe_plan(&project, Some(&run_id), seq, &event["payload"]);
                    } else {
                        self.blocks.observe_event(
                            &project,
                            Some(&run_id),
                            own_run,
                            seq,
                            kind,
                            &event["payload"],
                        );
                    }
                }
                return false;
            };
            run.last = seq;
            if self.transcript.synced.is_some() {
                self.transcript.synced = Some(seq);
            }
            let kind = event["kind"].as_str().unwrap_or_default();
            let payload = &event["payload"];
            if kind == "plan.imported"
                && let Some(tasks) = payload["tasks"].as_array()
            {
                for task in tasks {
                    if let (Some(tid), Some(role)) =
                        (task["task_id"].as_str(), task["role"].as_str())
                    {
                        if run.task_roles.len() >= crate::block_action::MAX_CACHED_DESCRIPTORS {
                            run.task_roles.pop_first();
                        }
                        run.task_roles.insert(tid.to_owned(), role.to_owned());
                    }
                }
            }
            if let Some(aid) = payload["attempt_id"].as_str().filter(|s| !s.is_empty()) {
                let task_role = payload["task_id"]
                    .as_str()
                    .and_then(|tid| run.task_roles.get(tid))
                    .cloned();
                let payload_role = payload["role"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let payload_session = payload["session_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let state = match kind {
                    "attempt.created" => payload["state"].as_str(),
                    "attempt.moved" => payload["to"].as_str(),
                    "attempt.ended" => Some("ENDED"),
                    _ => None,
                };
                run.track(
                    aid,
                    seq,
                    payload_role.or(task_role),
                    payload["role_epoch"].as_i64(),
                    payload_session,
                    state,
                );
            }
            if let Some(mode) = payload["to"].as_str()
                && matches!(kind, "run.mode_changed" | "run.mode_change_pending")
            {
                run.mode_event(seq, kind == "run.mode_changed", mode);
            }
            if let Some(attempt) = payload["attempt_id"].as_str() {
                if kind == "attempt.tracking" && payload["tracking"] == "proc" {
                    run.degraded.insert(attempt.to_owned());
                } else if payload["holders"].is_array() {
                    run.holds(attempt, holders_count(payload), seq);
                }
            }
            // An attempt's proof ended (proven, or its end recorded without holders), or an unreaped record of it names
            // no holder (DCF35I-202: kept incomplete by no unreadable process), or the run ended: nothing waits.
            if let Some(attempt) = payload["attempt_id"].as_str()
                && (matches!(
                    kind,
                    "cancel.reaped" | "runner.outside" | "runner.reaped" | "runner.cgroup_reaped"
                ) || (matches!(kind, "reconcile.attempt" | "runner.unreaped")
                    && !payload["holders"].is_array()))
            {
                run.holds(attempt, 0, seq);
            }
            if kind == "run.cancelled"
                || (kind == "run.result"
                    && serde_json::from_value::<hoh_core::protocol::RunState>(
                        payload["state"].clone(),
                    )
                    .is_ok_and(hoh_core::lifecycle::Lifecycle::is_terminal))
            {
                run.held.clear();
                run.held_ended = seq;
            }
            kind
        };
        let payload = &event["payload"];
        let view = super::fold::view_of(event);
        let mut rows = event_rows(applied_seq, &view, payload, self.look.icons, true);
        let command_id = payload["command_id"].as_str();
        let input_id = payload["input_id"].as_str();
        let question = payload["question_id"].as_str();
        let ev_attempt_id = payload["attempt_id"].as_str();
        let ev_session_id = payload["session_id"].as_str();
        let ev_role = payload["role"].as_str();
        // A committed event that carries one of the submission's ids is its acceptance, whatever
        // its text; any other event changes nothing (DC-M4T02S4b item 1).
        self.settle(
            "",
            Fact::Event {
                command_id: command_id.map(str::to_owned),
                input_id: input_id.map(str::to_owned),
            },
        );
        // An acceptance goes to the end of the pane: nothing is read there any more.
        let reading = reading.filter(|_| self.reads_history());
        if kind == "public.message"
            && let Some(index) = self.own_text(payload)
        {
            self.fold_user_public_message(index);
        }
        if let (Some(command_id), Some(input_id)) = (command_id, input_id) {
            self.alias(command_id, input_id);
        }
        let key = input_id.or(command_id).unwrap_or("");
        // An intake result of an id a refusal retired is only a host fact, on its own event row
        // above: the submission has no exchange for it, and `outcome` would say it as an
        // unattributed notice beside the pinned refusal (the rule of `receipt` below; M4T02S4-601,
        // ADR-041 decision 49). The id of a pending or accepted submission has its exchange,
        // and an id nobody linked is a host fact said with its reason, as before.
        let retired = self.submissions.iter().any(|submission| {
            submission
                .attempt(key)
                .is_some_and(|attempt| attempt.receipt == Receipt::Retired)
        });
        if let Some(text) = rows.outcome.take()
            && !retired
        {
            let outcome = if kind == "input.applied" {
                Outcome::answer(text)
            } else {
                Outcome::error("输入未应用", text)
            };
            self.outcome(key, OutcomeDelivery::Event(outcome, &mut rows.outcome));
        }
        self.store_live(event, view, rows, ordinal, reading);
        self.flush_block_notes();
        if kind == "input.rejected"
            && let Some(index) = self.exchange_index(key)
        {
            let id = self.exchanges[index].id.clone();
            self.retire_receipts(&id);
        }
        if kind != "run.result"
            && let Some(command) = command_id.filter(|id| !id.is_empty())
        {
            let text = match question {
                Some(question) => format!("已答复 {question}"),
                None => "已排队".to_owned(),
            };
            self.receipt(command, &text);
        }
        // S5B-F1: a text accepted earlier is a block of the pinned Attempt from its delivery on: a steer's own event, or
        // the start of the Attempt whose prompt carries it.
        let delivery = kind == "input.delivered"
            || (kind == "attempt.moved" && event["payload"]["to"] == "RUNNING");
        if self.view == View::Focus
            && (is_focus_display_kind(kind) || delivery)
            && let Some(target) = &self.focus_target
        {
            let matches = if target.session_filter {
                ev_session_id == Some(target.session.as_str())
                    || ev_attempt_id.is_some_and(|aid| {
                        self.run
                            .as_ref()
                            .and_then(|r| r.attempts.get(aid))
                            .and_then(|t| t.session_id.as_deref())
                            == Some(target.session.as_str())
                    })
            } else if let Some(aid) = &target.attempt_id {
                ev_attempt_id == Some(aid.as_str())
            } else {
                ev_role == Some(target.role.as_str())
                    && ev_session_id == Some(target.session.as_str())
            };
            if matches {
                self.request_focus_read();
            }
        }
        self.reanchor(reading);
        kind.starts_with("question.")
            || kind.starts_with("run.")
            || kind.starts_with("team.")
            || kind.starts_with("candidate.")
            || kind.starts_with("issue.")
            || kind.starts_with("spec.")
            || kind.starts_with("budget.")
            || matches!(
                kind,
                "attempt.created"
                    | "attempt.moved"
                    | "attempt.ended"
                    | "attempt.provider_reset"
                    | "public.tool_started"
                    | "public.tool_completed"
                    | "public.activity"
                    | "public.usage"
                    | "schedule.round"
                    | "task.moved"
                    | "task.retry_scheduled"
            )
            || (kind == "public.message" && ev_attempt_id.is_some())
    }

    /// The first event carrying `command_id` is its receipt (M4A-250). The id belongs to a
    /// submission's attempt, or nobody linked it yet (M4T02S4-500, 601):
    /// - an `Unseen` attempt takes the receipt: recorded on the submission's exchange as every
    ///   result is. A live exchange keeps it in the reserved block; once the submission has
    ///   settled, restating it would quote the user text back onto the tail (M4A-250);
    /// - a `Seen` or `Retired` attempt records nothing: never a second receipt, and never an
    ///   unattributed notice for an id a refusal retired;
    /// - an id no submission knows is remembered as seen, so that a 202 linking it later never
    ///   awaits the receipt that came already.
    fn receipt(&mut self, command_id: &str, text: &str) {
        let owner = self
            .submissions
            .iter()
            .position(|submission| submission.names(command_id));
        let Some(owner) = owner else {
            for id in [
                command_id.to_owned(),
                hoh_core::ids::child_id(command_id, "input"),
            ] {
                if !self.seen_receipts.contains(&id) {
                    self.seen_receipts.push(id);
                }
            }
            return;
        };
        let unseen = self.submissions[owner]
            .attempt(command_id)
            .is_some_and(|attempt| attempt.receipt == Receipt::Unseen);
        if !unseen {
            return;
        }
        if let Some(k) = self.submissions[owner]
            .attempts
            .iter()
            .position(|attempt| attempt.names(command_id))
        {
            self.submissions[owner].attempts[k].receipt = Receipt::Seen;
        }
        let announce = match self.exchange_index(command_id) {
            Some(index) => {
                let exchange = &self.exchanges[index];
                !exchange.settled && self.latest_id.as_deref() == Some(exchange.id.as_str())
            }
            None => false,
        };
        if announce || self.exchange_index(command_id).is_some() {
            self.record_outcome(command_id, Outcome::answer(text), announce);
        }
    }

    /// The attached run's attempts tracked by the degraded /proc scan, as getRun's `projection.degraded_tracking`
    /// lists them (with those its events said since).
    pub fn tracking(&mut self, degraded: &Value) {
        if let Some(run) = self.run.as_mut() {
            run.degraded.extend(
                degraded
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|d| d["attempt_id"].as_str().map(str::to_owned)),
            );
        }
    }

    /// What holds the attached run's attempts' termination proofs, as getRun's `projection.proof_held` lists them
    /// (DC-FLAKE35); its events replace them from then on. The list is every attempt held now, so it replaces the
    /// counts: one it omits is no longer counted, `[]` clears them (DCF35I-200). A reply without it changes nothing. What
    /// an event past the shown answer's watermark said stays. Of an answer only [`Self::projection`] hands it on.
    pub fn proof_held(&mut self, held: &Value) {
        if let Some(run) = self.run.as_mut()
            && let Some(entries) = held.as_array()
        {
            let h = run.snapshot["watermark"].as_i64().unwrap_or(i64::MAX);
            if run.held_ended > h {
                return;
            }
            run.held.retain(|_, (_, seq)| *seq > h);
            for entry in entries {
                if let Some(attempt) = entry["attempt_id"].as_str() {
                    let said = (holders_count(entry), 0);
                    run.held.entry(attempt.to_owned()).or_insert(said);
                }
            }
        }
    }

    /// Fold one accepted user `public.message` (M4T02P-106).
    ///
    /// The host writes `speaker=user` for every accepted SendInput. When its `input_id` names a
    /// local exchange, that message is the exchange's accepted fact. The match is the input id,
    /// never the text: an echo whose id no submission knows (another client's input, an old one
    /// replayed now, or a retry's echo that beat its 202) is the host fact it is. Which row draws
    /// the text is [`Self::own_texts`]' (DC-M4T02S4b items 1 and 2; M4T02S4-109, 300, 302).
    fn fold_user_public_message(&mut self, index: usize) {
        let already = self.exchanges[index]
            .answer
            .as_deref()
            .is_some_and(|answer| {
                // Either form of the separator: the answer may predate a change of ui.icons.
                [Icon::Dot.auto(), Icon::Dot.ascii()].iter().any(|dot| {
                    answer
                        .split(&format!(" {dot} "))
                        .any(|part| part == "已接受")
                })
            });
        if !already {
            // Settled receipts stay on the exchange. Announcing would quote the user text again.
            let id = self.exchanges[index].id.clone();
            self.record_outcome(&id, Outcome::answer("已接受"), false);
        }
    }

    /// The submission state machine's one transition (DC-M4T02S4b item 1). Every handler calls
    /// it: `bind_command` (`Bound`), `deliver_input` and `apply_start` (`Accepted`, `Failed`,
    /// `LocalRefusal`), the target resolution (`Failed`, `LocalRefusal`, `Withdrawn`), a worker
    /// that panicked or is gone (`Failed`), `control` (`Control`) and the SSE fold (`Event`).
    ///
    /// - `Pending -> Accepted` only by the 202 for one of its command ids, or by an event that
    ///   carries one of them. A 202 naming an id not bound yet (a recovered retry) adds that id
    ///   and its input child id; an echo that was drawn as a host fact under it is then its own.
    /// - `Pending -> Refused` by any pre-acceptance failure of the worker path. The draft and the
    ///   target stay as the user left them.
    /// - `Pending -> Discarded` by a local refusal, only while no command was POSTed.
    /// - `Accepted` and `Refused` are final: a later fact adds an alias to an open exchange or
    ///   records its result. The receipt state of every id lives in the submission: a refusal
    ///   retires its attempts, a `Bound` fact after a final state only records the alias, and an
    ///   id whose receipt was seen is never awaited again (M4T02S4-401, 500, 601).
    /// - A refusal's text is written here only: a pending submission pins it, a discarded one's
    ///   exchange takes its error, and no caller writes it a second time (M4T02S4-600).
    pub(crate) fn settle(&mut self, exchange_id: &str, fact: Fact) {
        match fact {
            Fact::Bound { command_id } => self.bound(exchange_id, &command_id),
            Fact::Control { kind, line } => {
                let label = match kind.as_str() {
                    "PauseRun" => "暂停",
                    "CancelRun" => "取消任务",
                    other => other,
                };
                let id = self.open_control(label);
                self.outcome(&id, super::said_outcome(line));
            }
            Fact::Event {
                command_id,
                input_id,
            } => {
                // The pending submission one of the event's ids names, by identity: never the
                // newest pending one because some pending one is named (S4 observation B).
                let named = self.submissions.iter().position(|submission| {
                    submission.state == State::Pending
                        && command_id
                            .iter()
                            .chain(input_id.iter())
                            .any(|id| submission.names(id))
                });
                if let Some(at) = named {
                    self.accept_submission(at, None);
                }
            }
            Fact::Accepted { command_id } => {
                if let Some(at) = self.submission_at(exchange_id) {
                    self.accept(at, command_id.as_deref());
                }
            }
            Fact::Failed { line } => {
                if let Some(at) = self.pending_at(exchange_id) {
                    let submission = &mut self.submissions[at];
                    submission.state = State::Refused;
                    // The editor has it.
                    submission.draft = String::new();
                    // Retired with it: a later receipt under such an id is a host fact on its
                    // own event row, never a notice (M4T02S4-601).
                    for attempt in &mut submission.attempts {
                        attempt.receipt = Receipt::Retired;
                    }
                    self.refusal = Some(line);
                    self.drop_tail = true;
                    self.hold_texts();
                } else {
                    // An open exchange's result, or a notice when it answers no submission.
                    self.outcome(exchange_id, super::said_outcome(line));
                }
            }
            Fact::LocalRefusal { line } => {
                // (where, pending, posted)
                let found = self.submission_at(exchange_id).map(|at| {
                    (
                        at,
                        self.submissions[at].state == State::Pending,
                        !self.submissions[at].unposted(),
                    )
                });
                match found {
                    // Never POSTed: discarded, and the machine writes the exchange's error once
                    // (M4T02S4-600).
                    Some((at, true, false)) => {
                        self.discard(at);
                        self.outcome(exchange_id, super::said_outcome(line));
                    }
                    // A POST was made after all: a failure, the draft kept.
                    Some((_, true, true)) => self.settle(exchange_id, Fact::Failed { line }),
                    _ => self.outcome(exchange_id, super::said_outcome(line)),
                }
            }
            Fact::Withdrawn => {
                // Only before any POST: once a command was sent, its effect must still find
                // the submission, or an accepted input would never be shown.
                if let Some(at) = self
                    .pending_at(exchange_id)
                    .filter(|at| self.submissions[*at].unposted())
                {
                    self.submissions.remove(at);
                    self.hold_texts();
                }
            }
        }
    }

    /// A line in the message area that answers no submission.
    pub fn say(&mut self, line: String) {
        self.note(line);
    }

    /// The answers of the content blocks' reader (M4-T05 S5a): bodies loaded or failed. True when the frame changed.
    pub(crate) fn poll_blocks(&mut self) -> bool {
        let changed = self.blocks.poll();
        let changed = self.room_for_open() || changed;
        self.flush_block_notes();
        changed
    }

    /// Segments of the content blocks are read through `fetch` (the connected host's Range route).
    pub(crate) fn set_block_fetch(&mut self, fetch: std::sync::Arc<dyn blocks::SegmentFetch>) {
        self.blocks.set_fetch(fetch);
    }

    /// The content blocks' page reads run in the event loop's one queue (DC-T05S5A-FIX1 rule 1).
    pub(crate) fn set_block_queue(&mut self, queue: super::block_queue::BlockQueue) {
        self.blocks.set_queue(queue);
    }

    /// The read-only jobs the content blocks owe (evidence and task reads, copies), taken once.
    pub(crate) fn take_block_jobs(&mut self) -> Vec<blocks::Job> {
        self.blocks.take_jobs()
    }

    /// A content block job's result.
    pub(crate) fn block_job_done(&mut self, done: blocks::JobDone) {
        self.blocks.done(done);
        self.flush_block_notes();
    }

    /// The project directory copies are exported under (`.hoh/exports`).
    pub(crate) fn project_root(&self) -> Option<&std::path::Path> {
        self.root.as_deref()
    }

    /// The content blocks' notices (a clamped offset, an unrecoverable block) as transcript rows.
    fn flush_block_notes(&mut self) {
        // What answered may have ended the fullscreen block.
        self.uncover();
        for line in self.blocks.take_notes() {
            self.note(line);
        }
        // The block a notice names comes into view: its notice is drawn under its first row (FIX1-Q-NOTICE).
        if let Some(id) = self.blocks.take_reveal() {
            self.reveal_block(&id);
        }
        // A notice that names no block is pinned by the editor, in view whatever the scroll (S5AF2-R-200).
        if let Some(line) = self.blocks.take_unplaced() {
            self.unplaced_block_notice = Some(line);
        }
    }

    /// The content blocks of the current view, in the order its rows show them (M4-T05 S5a).
    pub(crate) fn block_view_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        // The Focus's blocks in its own order while it shows its slice (S5A1-002).
        if self.view == View::Focus && self.focus_target.is_some() && self.focus_at.is_none() {
            for id in self.focus_items().into_iter().filter_map(|(_, id)| id) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            return ids;
        }
        let own = self.own_texts();
        for id in self.transcript_blocks(&own) {
            if !ids.iter().any(|known| known == id) {
                ids.push(id.to_owned());
            }
        }
        ids
    }

    /// The one answer to who draws a text sent from this terminal (ADR-041 decision 45), from what is resident now and
    /// by input id only: the latest exchange draws its own, a settled one the row it settled into. While one of them
    /// does, the event row of its echo is not drawn, however that event came; else the event row is the text.
    fn own_texts(&self) -> OwnTexts {
        let mut own = OwnTexts::default();
        let latest = self.pinned_exchange().map(|exchange| &exchange.id);
        let shown = |exchange: &&Exchange| {
            Some(&exchange.id) == latest || exchange.settled && !exchange.rows.is_empty()
        };
        for exchange in self.exchanges.iter().filter(shown) {
            let echo = self.transcript.echo(&exchange.aliases);
            own.taken.extend(echo.map(|(_, rows)| rows));
            if exchange.settled
                && let Some(block) = self.known_block(exchange)
            {
                own.settled.push((exchange.rows.start, block.to_owned()));
            }
        }
        own
    }

    /// The known block that the transcript row `row` shows; `None` too for the echo of a text drawn elsewhere.
    fn row_block<'a>(&'a self, own: &'a OwnTexts, row: &'a Row) -> Option<&'a str> {
        if own.takes(row.id) {
            return None;
        }
        let settled = own.settled.iter().find(|(id, _)| *id == row.id);
        settled
            .map(|(_, block)| block)
            .or(row.block.as_ref())
            .map(String::as_str)
            .filter(|id| self.blocks.knows(id))
    }

    /// The blocks the transcript draws, in its order: its rows', the anchor's view, the latest exchange's.
    fn transcript_blocks<'a>(&'a self, own: &'a OwnTexts) -> impl Iterator<Item = &'a str> {
        let rows = self.messages.iter();
        rows.filter_map(|row| self.row_block(own, row))
            .chain(self.preview(own).and_then(|row| row.block.as_deref()))
            .chain(self.pinned_block())
    }

    /// The anchored block's own view, while nothing else of the transcript draws that block.
    fn preview<'a>(&'a self, own: &'a OwnTexts) -> Option<&'a Row> {
        let (_, row) = self.transcript_preview.as_ref()?;
        let id = row.block.as_deref()?;
        let anchored = self.blocks.anchored().as_deref() == Some(id);
        let mut rows = self.messages.iter();
        (anchored
            && self.pinned_block() != Some(id)
            && !rows.any(|r| self.row_block(own, r) == Some(id)))
        .then_some(row)
    }

    /// The latest exchange while it holds the bottom of the pane, not yet a transcript row.
    fn pinned_exchange(&self) -> Option<&Exchange> {
        let id = self.latest_id.as_ref()?;
        let mut exchanges = self.exchanges.iter().rev();
        exchanges.find(|exchange| &exchange.id == id && !exchange.settled)
    }

    /// The known content block of the text the latest exchange shows (S5B R-101).
    fn pinned_block(&self) -> Option<&str> {
        self.known_block(self.pinned_exchange()?)
    }

    /// The content block of `exchange`'s text, once an event or a Focus row gave it.
    fn known_block(&self, exchange: &Exchange) -> Option<&str> {
        exchange
            .blocks()
            .iter()
            .find_map(|id| self.blocks.known(id))
    }

    /// The exchange of a user message's input, when `payload` is one.
    fn own_text(&self, payload: &Value) -> Option<usize> {
        if payload["speaker"] != "user" {
            return None;
        }
        self.exchange_index(payload["input_id"].as_str()?)
    }

    /// The content block actions act in the Workspace and Focus views, never in the read-only Timeline (T-inv).
    fn block_actions_live(&self) -> bool {
        !self.timeline_active() && matches!(self.view, View::Workspace | View::Focus)
    }

    /// Up/Down in the list: the next or previous block of the view, the first or last when none is selected.
    fn step_block(&mut self, forward: bool) {
        let ids = self.block_view_ids();
        let at = self
            .blocks
            .anchored()
            .and_then(|id| ids.iter().position(|known| *known == id));
        let next = match (at, forward) {
            (None, true) => ids.first(),
            (None, false) => ids.last(),
            (Some(i), true) => ids.get((i + 1).min(ids.len().saturating_sub(1))),
            (Some(i), false) => ids.get(i.saturating_sub(1)),
        };
        if let Some(id) = next.cloned() {
            let go = |app: &mut Self| {
                app.select_block(&id);
                app.reveal_block(&id);
            };
            if self.blocks.anchored().as_ref() == Some(&id) {
                return self.step(go);
            }
            // Another block ends the opening whether the window moves or not: no layout is needed to know it.
            go(self);
            self.blocks.stepped.set(true);
        }
    }

    /// Scroll the main pane so `block_id`'s rows are in its window, laid out as the last frame was (DC-T05S5A-FIX1
    /// rule 4): its first row at the top when it is above, its last row at the bottom when it is below (its first
    /// when it is taller than the window). A notice of the block that frame did not draw yet is counted: one more row
    /// under its first, so the next frame shows it (S5AF2-R-200). The draft is untouched; a block the main pane does
    /// not show changes nothing.
    fn reveal_block(&mut self, block_id: &str) {
        let frame = self.frame_body.borrow();
        let (reveal, doc) = (&frame.reveal, frame.doc_len);
        let Some((first, last)) = reveal.owners.bounds(block_id) else {
            return;
        };
        let added = usize::from(
            self.blocks.notice_for(block_id).is_some()
                && reveal.noticed.as_deref() != Some(block_id),
        );
        let (room, shown_from_end, overflow) =
            (reveal.room, reveal.from_end, reveal.question_overflow);
        drop(frame);
        if room == 0 {
            return;
        }
        // The window as that frame showed it; the notice row goes inside the block, so its rows and the document
        // grow by it while the window keeps its place.
        let end = doc.saturating_sub(shown_from_end);
        let start = end.saturating_sub(room);
        let (last, doc) = (last + added, doc + added);
        let max_from_end = doc.saturating_sub(room);
        let from_end = if first < start || last + 1 - first > room {
            doc.saturating_sub(first + room)
        } else if last >= end {
            doc.saturating_sub(last + 1)
        } else {
            return;
        }
        .min(max_from_end);
        if from_end == 0 {
            self.go_to_end();
            if self.view == View::Workspace {
                self.block_at_end(block_id);
            }
        } else {
            self.body_scroll = from_end + overflow;
        }
        self.scroll_doc = doc;
    }

    /// `/` with a selected block of the Workspace or Focus: its full-text query (lead ruling Q5).
    fn open_block_search(&mut self) {
        self.block_query = Some(Editor::default());
        self.push_layer(Layer::BlockSearch);
    }

    fn block_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.block_query = None;
                self.pop_layer(Layer::BlockSearch);
            }
            KeyCode::Enter => {
                let query = self
                    .block_query
                    .take()
                    .map(|q| q.text().to_owned())
                    .unwrap_or_default();
                self.pop_layer(Layer::BlockSearch);
                self.blocks.search_for(&query);
            }
            _ => {
                if let Some(query) = &mut self.block_query
                    && let Some(error) = bindings::edit_field(query, key)
                {
                    self.input_notice(&error);
                }
            }
        }
    }

    /// Append one notice. Submission, response and control paths do not call this.
    fn note(&mut self, line: String) {
        self.note_row(line);
    }

    /// Append one transcript row under the next identity, and return that identity: a row is
    /// removed by it, never by its text (M4T02S4-501).
    fn note_row(&mut self, text: String) -> u64 {
        let id = self.next_row;
        self.next_row += 1;
        self.messages.push(Row {
            summary_seq: None,
            breaks: Default::default(),
            id,
            text,
            block: None,
        });
        id
    }

    fn choices(&self) -> &'static [(&'static str, Exit)] {
        if self.run.is_some() {
            RUN_CHOICES
        } else {
            CHOICES
        }
    }

    /// The connection's state as the event loop found it (M4-T05 S5a-2, lead ruling Q2): why it is stale, or `None`.
    /// The change is said once; the draft and the last snapshot stay as they are.
    pub(crate) fn set_connection(&mut self, refused: Option<&str>) {
        if self.auth.as_deref() == refused {
            return;
        }
        let mut renewed = None;
        match refused {
            Some(why) => self.note(format!(
                "{}：草稿与上次快照保留，不再发送任何请求；在命令面板中选「重新连接」（connection.reconnect）重新读取凭据", Status::Stale.text(&format!("连接认证失效（{why}）"))
            )),
            None => renewed = Some(self.note_row(RENEWED.to_owned())),
        }
        if let Some(run) = self.run.as_mut() {
            run.renewed = renewed;
        }
        self.auth = refused.map(str::to_owned);
    }

    /// Whether `connection.reconnect` was chosen since the last look (M4-T05 S5a-2).
    pub(crate) fn take_pending_reconnect(&mut self) -> bool {
        std::mem::take(&mut self.reconnect_pending)
    }

    #[cfg(test)]
    pub fn editor_text(&self) -> &str {
        self.editor.text()
    }

    /// Editor bytes for `HOH_DEBUG_TUI_DRAFT`. The product loop writes them; tests do not.
    /// Release builds do not compile the hook, so the accessor is debug-only too.
    #[cfg(debug_assertions)]
    pub(crate) fn draft_debug(&self) -> &str {
        self.editor.text()
    }

    /// Selected target for `HOH_DEBUG_TUI_DRAFT`. Empty when the draft names none.
    #[cfg(debug_assertions)]
    pub(crate) fn target_debug(&self) -> &str {
        self.input_target.as_deref().unwrap_or("")
    }

    /// The editor's cursor (a byte offset into the draft) for `HOH_DEBUG_TUI_DRAFT` (M4-T05 S5a, ruling Q10).
    #[cfg(debug_assertions)]
    pub(crate) fn cursor_debug(&self) -> usize {
        self.editor.cursor_byte()
    }

    /// Runs the exports usage count the Status page asked for, as counted at `at` (epoch seconds; tests).
    #[cfg(test)]
    pub(crate) fn settle_exports_usage(&mut self, at: u64) {
        if let Some(root) = self.take_usage_request() {
            let usage = count_exports_usage(&root);
            self.exports_usage_done(usage, at);
        }
    }

    /// The project directory whose `.hoh/exports` the Status page asked to count, taken once; none while a count is
    /// out (one job at a time, DC-T05S5A-FIX1 rule 5).
    pub(crate) fn take_usage_request(&mut self) -> Option<std::path::PathBuf> {
        if !self.usage_wanted || self.usage_in_flight {
            return None;
        }
        let root = self.root.clone()?;
        self.usage_wanted = false;
        self.usage_in_flight = true;
        Some(root)
    }

    /// A count of `.hoh/exports` came back, counted at epoch second `at`.
    pub(crate) fn exports_usage_done(&mut self, usage: ExportsUsageResult, at: u64) {
        self.exports_usage = Some((usage, at));
        self.usage_in_flight = false;
    }

    /// The content blocks (tests outside this module).
    #[cfg(test)]
    pub(crate) fn blocks(&self) -> &blocks::Blocks {
        &self.blocks
    }

    /// The content block anchor `(block_id, grapheme_offset)` for `HOH_DEBUG_TUI_DRAFT`, empty when none is selected.
    #[cfg(debug_assertions)]
    pub(crate) fn block_anchor_debug(&self) -> (String, usize) {
        self.blocks
            .anchor()
            .map(|a| (a.block_id.clone(), a.grapheme_offset))
            .unwrap_or_default()
    }

    /// The content block action layers, bottom first (`expand`, `search`, `fullscreen`), for `HOH_DEBUG_TUI_DRAFT`.
    #[cfg(debug_assertions)]
    pub(crate) fn block_layers_debug(&self) -> Vec<&'static str> {
        self.blocks
            .layers()
            .iter()
            .map(|layer| match layer {
                crate::block_action::ActionLayer::Expand => "expand",
                crate::block_action::ActionLayer::Search => "search",
                crate::block_action::ActionLayer::Fullscreen => "fullscreen",
            })
            .collect()
    }

    /// The selected block's read (`failed`, `waiting`, `resolving`, `loading`, `loaded`, `idle`, empty when none is
    /// selected) and how many reads, resolutions and copies have finished, for `HOH_DEBUG_TUI_DRAFT`: completion
    /// evidence a PTY test waits for without reading the screen (DC-T05S5A-FIX1 rule 8).
    #[cfg(debug_assertions)]
    pub(crate) fn block_load_debug(&self) -> (&'static str, u64) {
        (self.blocks.load_word(), self.blocks.settled())
    }

    /// The Workspace's own anchor (`Ctrl+N`), separate from the block anchor, for `HOH_DEBUG_TUI_DRAFT`.
    #[cfg(debug_assertions)]
    pub(crate) fn legacy_anchor_debug(&self) -> String {
        format!(
            "{}/{}",
            self.anchor_identity.as_deref().unwrap_or(""),
            self.anchor_offset
        )
    }

    /// The selected target, empty when the draft names none (the tests, in every profile).
    #[cfg(test)]
    pub(crate) fn selected_target(&self) -> &str {
        self.input_target.as_deref().unwrap_or("")
    }

    /// The state of the last host-bound submission, if any (tests of the state machine).
    #[cfg(test)]
    pub(crate) fn submission_state(&self) -> Option<State> {
        self.submissions.last().map(|submission| submission.state)
    }

    /// Every submission's exchange id and state, oldest first (tests of the state machine).
    #[cfg(test)]
    pub(crate) fn submission_states(&self) -> Vec<(String, State)> {
        self.submissions
            .iter()
            .map(|submission| (submission.exchange_id.clone(), submission.state))
            .collect()
    }

    /// A second pending submission bound to `command_id`, which no handler makes (Enter while
    /// one is pending is not a new command): only for the test that an event accepts the
    /// submission its ids name, not the newest pending one (S4 observation B).
    #[cfg(test)]
    pub(crate) fn push_second_pending_for_tests(
        &mut self,
        draft: &str,
        command_id: &str,
    ) -> String {
        self.local_seq = self.local_seq.saturating_add(1);
        let id = format!("local-{}", self.local_seq);
        let mut submission = Submission {
            exchange_id: id.clone(),
            draft: draft.to_owned(),
            answer: None,
            attempts: Vec::new(),
            state: State::Pending,
            after: self.run.as_ref().map_or(0, |run| run.last),
        };
        submission.bind(command_id, &[]);
        self.submissions.push(submission);
        id
    }

    /// The command ids whose acceptance event has not come yet: the `Unseen` attempts of the
    /// submissions, oldest first (tests of the state machine).
    #[cfg(test)]
    pub(crate) fn awaiting_ids(&self) -> Vec<String> {
        self.submissions
            .iter()
            .flat_map(|submission| submission.attempts.iter())
            .filter(|attempt| attempt.receipt == Receipt::Unseen)
            .map(|attempt| attempt.command_id.clone())
            .collect()
    }

    /// The pinned refusal of the last submission (tests of the state machine).
    #[cfg(test)]
    pub(crate) fn refusal_line(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// Whether the last refusal still asks for its same-read tail to be dropped, without taking
    /// it (tests of the state machine).
    #[cfg(test)]
    pub(crate) fn drop_tail_pending(&self) -> bool {
        self.drop_tail
    }

    #[cfg(test)]
    fn row_text(&self, row: &Row) -> String {
        let mut line = row.text.clone();
        if let Some(seq) = row.summary_seq
            && let Some(view) = self.run.as_ref().and_then(|r| r.folded.seqs.get(&seq))
        {
            line.push_str(&view.text);
        }
        line
    }

    /// The transcript's notices, oldest first (tests of the state machine: a refusal written a
    /// second time into the transcript is seen here, M4T02S4-602).
    #[cfg(test)]
    pub(crate) fn notices(&self) -> Vec<String> {
        let own = self.own_texts();
        let drawn = self.messages.iter().filter(|row| !own.takes(row.id));
        drawn.map(|row| self.row_text(row)).collect()
    }

    /// Every exchange's user line, aliases, answer and error, oldest first (tests of the state
    /// machine).
    #[cfg(test)]
    pub(crate) fn exchange_aliases(&self) -> Vec<ExchangeSummary> {
        self.exchanges
            .iter()
            .map(|exchange| {
                (
                    exchange.user.clone(),
                    exchange.aliases.clone(),
                    exchange.answer.clone(),
                    exchange.error.clone(),
                )
            })
            .collect()
    }

    /// A host-bound submit is waiting on the worker. The draw thread uses this to tell a
    /// same-read burst from a later keystroke (ADR-041 S4 decision 35).
    pub(crate) fn submit_is_in_flight(&self) -> bool {
        self.submissions
            .last()
            .is_some_and(|submission| submission.state == State::Pending)
    }

    /// Open the accepted exchange of `submission`: its user line, the resolved `→ role`, the
    /// history entry, and only the accepted bytes leave the editor (M4T02S4-103). An echo that
    /// was drawn as a host fact under one of its ids is the exchange's from now on, so no second
    /// user block is drawn ([`Self::own_texts`]; DC-M4T02S4b item 2).
    fn open_accepted(&mut self, submission: &Submission) {
        match self.history.append(&submission.draft) {
            Err(e) => self.note(format!("输入历史未能保存：{e}")),
            Ok(Some(diagnostic)) => self.note(format!("项目状态目录的权限未能收紧：{diagnostic}")),
            Ok(None) => {}
        }
        let aliases = submission.aliases();
        let bound = self.transcript.echo(&aliases).next().is_some();
        // An echo the host already published is the exchange's accepted fact, as it is when it arrives after the 202.
        let answer = match (&submission.answer, bound) {
            (answer, false) => answer.clone(),
            (None, true) => Some("已接受".to_owned()),
            (Some(answer), true) => Some(format!("{answer} {} 已接受", self.look.icon(Icon::Dot))),
        };
        self.return_to_end();
        self.pin(Exchange::new(
            submission.exchange_id.clone(),
            aliases,
            format!("你：{}", submission.draft),
            answer,
        ));
        let text = self.editor.text().to_owned();
        if text == submission.draft {
            self.editor.clear();
        } else if let Some(rest) = text.strip_prefix(submission.draft.as_str()) {
            let rest = rest.to_owned();
            self.editor.set(&rest);
        }
        self.input_target = None;
    }

    /// The submission at `at` as it was; it keeps no draft, which its exchange has from now on.
    fn take_draft(&mut self, at: usize) -> Submission {
        let submission = self.submissions[at].clone();
        self.submissions[at].draft = String::new();
        submission
    }

    /// `Pending -> Accepted`: the exchange opens with every id of the submission as its alias.
    /// `new` is a command id the 202 named that was not bound yet: its input child id joins,
    /// the other attempts were refused by the host (a stale revision's first POST) and are
    /// retired with their receipts, and this one is awaited once, unless its receipt was seen
    /// already while nobody knew the id (M4T02S4-401, 500).
    fn accept_submission(&mut self, at: usize, new: Option<&str>) {
        if let Some(command_id) = new.filter(|id| !id.is_empty()) {
            // Every other command id of this submission was refused (409 `STALE_REVISION` on the
            // first POST): no event will name it, so its receipt is not awaited. The named id
            // itself keeps its state, or joins.
            for attempt in &mut self.submissions[at].attempts {
                if attempt.command_id != command_id {
                    attempt.receipt = Receipt::Retired;
                }
            }
            self.submissions[at].bind(command_id, &self.seen_receipts);
        }
        self.submissions[at].state = State::Accepted;
        let submission = self.take_draft(at);
        self.open_accepted(&submission);
    }

    /// The 202 of `exchange_id`'s submission (DC-M4T02S4b item 1). A pending submission opens
    /// its exchange; an exchange an event already opened only takes a new id as an alias and as
    /// an attempt whose receipt is awaited (`M4T02S4-401`: an id the event consumed is not
    /// awaited again). On `Refused` and `Discarded` the 202 changes nothing.
    fn accept(&mut self, at: usize, command_id: Option<&str>) {
        match self.submissions[at].state {
            State::Pending => self.accept_submission(at, command_id),
            State::Accepted => {
                let Some(command_id) = command_id.filter(|id| !id.is_empty()) else {
                    return;
                };
                let exchange_id = self.submissions[at].exchange_id.clone();
                let input = hoh_core::ids::child_id(command_id, "input");
                self.alias(&exchange_id, command_id);
                self.alias(&exchange_id, &input);
                self.submissions[at].bind(command_id, &self.seen_receipts);
            }
            State::Refused | State::Discarded => {}
        }
    }

    /// `Pending -> Discarded`: a local refusal before any POST (no run, no or unknown target).
    /// Nothing reached the host. The submission is recorded as an exchange, as before AC-010-03,
    /// and [`Self::settle`] records its error there. An unchanged editor is cleared so the next
    /// key does not extend a command never sent.
    fn discard(&mut self, at: usize) {
        self.submissions[at].state = State::Discarded;
        let submission = self.take_draft(at);
        match self.history.append(&submission.draft) {
            Err(e) => self.note(format!("输入历史未能保存：{e}")),
            Ok(Some(diagnostic)) => self.note(format!("项目状态目录的权限未能收紧：{diagnostic}")),
            Ok(None) => {}
        }
        self.pin(Exchange::new(
            submission.exchange_id.clone(),
            Vec::new(),
            format!("你：{}", submission.draft),
            None,
        ));
        if self.editor.text() == submission.draft {
            self.editor.clear();
        }
        self.input_target = None;
    }

    /// The last refusal asked for its same-read tail to be dropped. Taking it clears it.
    pub(crate) fn take_drop_tail(&mut self) -> bool {
        std::mem::take(&mut self.drop_tail)
    }

    /// The worker is gone: the pending submission's result is unknown and cannot come.
    pub(crate) fn lose_pending(&mut self, line: String) {
        if let Some(id) = self
            .pending()
            .map(|at| self.submissions[at].exchange_id.clone())
        {
            self.settle(&id, Fact::Failed { line });
        } else {
            self.refusal = Some(line);
        }
    }

    fn note_selected_target(&mut self, command: &str) {
        let target = if let Some(rest) = command.trim().strip_prefix("/agent") {
            rest.split_whitespace().next()
        } else if let Some(rest) = command.trim().strip_prefix('@') {
            rest.split_whitespace().next()
        } else {
            None
        };
        self.input_target = target.filter(|name| !name.is_empty()).map(str::to_owned);
    }

    /// Handle one key; `Some` when the user leaves.
    ///
    /// Every key goes through [`Self::dispatch`]. The top of [`Self::stack`] owns it, and draw
    /// uses the same stack (ADR-041 DC-M4T02b).
    pub fn key(&mut self, key: KeyEvent) -> Option<Exit> {
        self.dispatch(Input::Key(key))
    }

    /// The only input entry. Keys, pastes and mouse events all arrive here.
    fn dispatch(&mut self, input: Input) -> Option<Exit> {
        self.sync_question_layer();
        self.seat_timeline_body();
        let layer = self.stack.last().copied();
        let before = self.editor.revision();
        // History previews are not edits of the accepted draft. Its Enter below explicitly
        // compares with the draft from before the search; cancellations always end disarmed.
        let edit = match &input {
            Input::Paste(_) | Input::PasteRefused(_) => Some(Edit::Paste),
            Input::Key(key) => match key.code {
                KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    Some(Edit::NewLine)
                }
                KeyCode::Char(_)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    Some(Edit::Insert)
                }
                KeyCode::Backspace | KeyCode::Delete => Some(Edit::Delete),
                KeyCode::Up | KeyCode::Down => Some(Edit::HistoryReplace),
                _ => None,
            },
            Input::Mouse(..) => None,
        };
        let escape = matches!(&input, Input::Key(key) if key.code == KeyCode::Esc);
        let cancelled = matches!(&input, Input::Key(key) if
            key.code == KeyCode::Esc || (key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!((layer, key.code),
                    (Some(Layer::Search), KeyCode::Char('c' | 'g'))
                    | (Some(Layer::Detach | Layer::Target | Layer::RunPicker), KeyCode::Char('c'))
                    | (Some(Layer::Palette), KeyCode::Char('c'))))
                || (layer == Some(Layer::Palette) && self.bound_action(*key) == Some(Action::PaletteOpen)));
        // A key or a paste ends a pending double-click pair (ADR-014 decision 5). A release or a move does not:
        // those reach `App::click` and leave the pair as it is.
        if matches!(&input, Input::Key(_) | Input::Paste(_)) {
            self.clicks.reset();
        }
        let exit = match input {
            Input::Key(key)
                if key.code == KeyCode::Enter && key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.guard_step(guard::Input::AltEnter);
                // Router gate (DC-T06S5-RO): the read-only Timeline has no editor to return to. Alt+Enter only
                // disarms there (CR-028 §4) and its Body stays (T06S5-R-100).
                if !self.timeline_active() {
                    self.not_sent();
                }
                None
            }
            Input::Key(key)
                if key.code == KeyCode::Enter && key.modifiers.contains(KeyModifiers::SHIFT) =>
            {
                self.guard_step(guard::Input::ShiftEnter);
                None
            }
            Input::Key(key) => self.dispatch_top(key),
            Input::Paste(text) => {
                self.paste_top(&text);
                None
            }
            Input::PasteRefused(error) => {
                self.input_notice(error.message());
                None
            }
            Input::Mouse(event, at) => {
                self.mouse_top(event, at);
                None
            }
        };
        self.uncover();
        if escape {
            self.guard_step(guard::Input::Esc {
                layer: layer.is_some(),
            });
        } else if cancelled {
            self.guard_step(guard::Input::LayerCancelled);
        } else if let Some(kind) = edit
            && self.search.is_none()
            && !self.timeline_active()
        {
            // The read-only Timeline takes no edit of the draft (router gate, DC-T06S5-RO I1).
            self.confirm_edit(kind, before);
        }
        if let Some(error) = self.editor.take_error() {
            self.input_notice(error.message());
        }
        exit
    }

    /// Every step of the submit guard goes through here. Sink gate (DC-T06S5-RO I1): while the read-only Timeline is
    /// the view the guard takes only CR-028 §4's unconditional disarms (a standalone Esc, Alt+Enter, a cancelled
    /// layer) and its no-ops; an Enter, an edit or a Ctrl+C step could arm or send, and has no effect there.
    fn guard_step(&mut self, input: guard::Input) -> guard::Output {
        let arms_or_sends = matches!(
            input,
            guard::Input::Enter { .. } | guard::Input::Edit { .. } | guard::Input::CtrlC { .. }
        );
        #[cfg(test)]
        if arms_or_sends {
            self.probe_sink("guard");
        }
        if arms_or_sends && self.timeline_active() {
            return guard::Output::Nothing;
        }
        self.submit_guard.step(input)
    }

    /// Test builds: record that an editor sink was entered while the read-only Timeline is the view. The router must
    /// never let an input get here (DC-T06S5-RO I1).
    #[cfg(test)]
    fn probe_sink(&self, sink: &'static str) {
        if self.timeline_active() {
            self.closed_sinks.borrow_mut().push(sink);
        }
    }

    fn confirm_edit(&mut self, kind: Edit, before: u64) {
        self.guard_step(guard::Input::Edit {
            kind,
            changed: self.editor.revision() != before,
        });
    }

    /// A refused Enter returns keyboard ownership to the editor without changing its text.
    /// Closing an overlay here is local UI state: no action or control command is invoked.
    fn not_sent(&mut self) {
        #[cfg(test)]
        self.probe_sink("not_sent");
        // Sink gate (DC-T06S5-RO I3): the read-only Timeline has no editor to return to, and keeps its Body.
        if self.timeline_active() {
            return;
        }
        self.withdraw_target_picker();
        self.stack.clear();
        self.search = None;
        self.binding_dialog = None;
        self.list_filter = None;
        self.focus_bookmark = None;
        self.slash = None;
        self.palette = None;
        self.menu = None;
        self.picker = None;
        self.question_choice = None;
        self.reject_note = None;
        self.settings = None;
        self.status_page = false;
        self.focus_at = None;
        self.drawer = None;
        self.pending_drawer_read = None;
        self.input_notice(guard::NOT_SENT_HINT);
    }

    fn input_notice(&mut self, line: &str) {
        self.input_hint = Some(line.to_owned());
    }

    /// A drawn frame smaller than 2×2. The unset size `(0, 0)` is not tiny, so Ctrl+P still
    /// opens the palette before the first frame.
    fn tiny_frame(&self) -> bool {
        let (width, height) = self.drawn.get();
        width > 0 && height > 0 && (width < 2 || height < 2)
    }

    /// Give `key` to the top layer, or to the editor when the stack is empty.
    fn dispatch_top(&mut self, key: KeyEvent) -> Option<Exit> {
        if let Some(action) = self.bound_action(key) {
            self.apply_action(action);
            return None;
        }
        let Some(layer) = self.stack.last().copied() else {
            return self.editor_key(key);
        };
        match layer {
            Layer::Body => {
                self.body_key(key);
                None
            }
            Layer::Keybindings => {
                self.binding_key(key);
                None
            }
            Layer::TimelineRange => {
                self.range_key(key);
                None
            }
            Layer::ListSearch => {
                self.list_search_key(key);
                None
            }
            Layer::Detach => self.menu_key(key),
            Layer::Settings => {
                self.settings_key(key);
                None
            }
            Layer::Search => self.search_dispatch(key),
            Layer::Target => {
                self.target_key(key);
                None
            }
            Layer::RejectNote => self.reject_note_key(key),
            Layer::Question => self.question_key(key),
            Layer::Slash => self.slash_dispatch(key),
            Layer::Status => {
                self.status_key(key);
                None
            }
            Layer::Palette => self.palette_key(key),
            Layer::Focus => self.focus_dispatch(key),
            Layer::Team => {
                if self.team_key(key) || self.keep_off_hidden_editor(&key) {
                    None
                } else {
                    self.editor_key(key)
                }
            }
            Layer::RunPicker => self.picker_key(key),
            Layer::Diagnosis => self.diagnosis_key(key),
            Layer::Baseline => {
                self.baseline_key(key);
                None
            }
            Layer::Drawer => {
                self.drawer_key(key);
                None
            }
            Layer::BlockSearch => {
                self.block_search_key(key);
                None
            }
        }
    }

    /// Keys of the baseline detail: arrows scroll, Esc returns to the layer below, Ctrl+P opens
    /// the palette over it and Ctrl+C leaves through the detach choice.
    fn baseline_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.pop_layer(Layer::Baseline),
            KeyCode::Down => {
                let last = self.baseline_lines().len().saturating_sub(1);
                self.baseline_scroll = (self.baseline_scroll + 1).min(last);
            }
            KeyCode::Up => self.baseline_scroll = self.baseline_scroll.saturating_sub(1),
            KeyCode::Char('c') if ctrl => {
                self.pop_layer(Layer::Baseline);
                self.ctrl_c();
            }

            _ => {}
        }
    }

    /// Keys of an open drawer: the same as the baseline detail. Esc closes it.
    fn drawer_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.drawer = None;
                self.pending_drawer_read = None;
                self.pop_layer(Layer::Drawer);
            }
            KeyCode::Down => {
                let last = self.drawer_lines().len().saturating_sub(1);
                if let Some(drawer) = self.drawer.as_mut() {
                    drawer.scroll = (drawer.scroll + 1).min(last);
                }
            }
            KeyCode::Up => {
                if let Some(drawer) = self.drawer.as_mut() {
                    drawer.scroll = drawer.scroll.saturating_sub(1);
                }
            }
            KeyCode::Char('c') if ctrl => {
                self.drawer = None;
                self.pending_drawer_read = None;
                self.pop_layer(Layer::Drawer);
                self.ctrl_c();
            }

            _ => {}
        }
    }

    /// Keep Question above Slash, and RejectNote above both, without covering a modal overlay.
    fn sync_question_layer(&mut self) {
        if self.reject_note.is_some() {
            self.pop_layer(Layer::Question);
            self.place_above_slash(Layer::RejectNote);
            return;
        }
        self.pop_layer(Layer::RejectNote);
        let show = !self.timeline_active()
            && !self.question_options().is_empty()
            && self.editor_on_screen();
        if show {
            self.place_above_slash(Layer::Question);
        } else {
            self.pop_layer(Layer::Question);
        }
    }

    /// Insert `layer` just above Slash, or at the bottom when Slash is closed.
    fn place_above_slash(&mut self, layer: Layer) {
        self.stack.retain(|open| *open != layer);
        let at = self
            .stack
            .iter()
            .position(|open| *open == Layer::Slash)
            .map_or(0, |index| index + 1);
        self.stack.insert(at, layer);
    }

    /// Tab, arrows, Enter and Esc for an open Plan question. Other keys clear a selection and
    /// fall through, so the editor and Slash still see them. A frame with no editor row closes
    /// the layer instead of taking the key.
    fn question_key(&mut self, key: KeyEvent) -> Option<Exit> {
        if !self.editor_on_screen() || self.question_options().is_empty() {
            self.pop_layer(Layer::Question);
            return self.dispatch_top(key);
        }
        let options = self.question_options();
        if let Some((q, c)) = self.question_choice.clone() {
            let selected = options
                .iter()
                .position(|(id, choice, _)| id == &q && choice == &c);
            match (key.code, selected) {
                (KeyCode::Enter, Some(_)) => {
                    if c == "reject"
                        && self.run.as_ref().is_some_and(|r| {
                            r.snapshot["projection"]["questions"]
                                .as_array()
                                .is_some_and(|qs| {
                                    qs.iter().any(|v| {
                                        v["question_id"] == q && v["reason"] == "spec_approval"
                                    })
                                })
                        })
                    {
                        self.reject_note = Some(q);
                        self.question_choice = None;
                        self.editor.clear();
                        self.say("请输入修改意见；Enter 提交，Esc 返回".into());
                        self.pop_layer(Layer::Question);
                        self.place_above_slash(Layer::RejectNote);
                        return None;
                    }
                    let label = options
                        .iter()
                        .find(|(id, choice, _)| id == &q && choice == &c)
                        .map(|(_, _, label)| label.clone())
                        .unwrap_or_else(|| c.clone());
                    let id = self.open_exchange(&format!("答复 {label}"));
                    self.push_request(
                        id,
                        Request::Answer {
                            question_id: q,
                            choice: c,
                        },
                    );
                    self.question_choice = None;
                    return None;
                }
                (KeyCode::Up | KeyCode::Down, Some(i)) => {
                    let next = if key.code == KeyCode::Up {
                        i.saturating_sub(1)
                    } else {
                        (i + 1).min(options.len() - 1)
                    };
                    self.question_choice = Some((options[next].0.clone(), options[next].1.clone()));
                    return None;
                }
                _ => self.question_choice = None,
            }
            if key.code == KeyCode::Esc {
                return None;
            }
        }
        self.pop_layer(Layer::Question);
        let exit = self.dispatch_top(key);
        self.sync_question_layer();
        exit
    }

    /// Enter submits a non-empty note; Esc returns. A slash-shaped note stays in this layer.
    fn reject_note_key(&mut self, key: KeyEvent) -> Option<Exit> {
        let Some(q) = self.reject_note.clone() else {
            self.pop_layer(Layer::RejectNote);
            return self.dispatch_top(key);
        };
        if !self
            .question_options()
            .iter()
            .any(|(id, choice, _)| id == &q && choice == "reject")
        {
            self.reject_note = None;
            self.pop_layer(Layer::RejectNote);
            self.say("问题已更新，请重新选择".into());
            self.sync_question_layer();
            return None;
        }
        match key.code {
            KeyCode::Esc => {
                self.reject_note = None;
                self.pop_layer(Layer::RejectNote);
                self.sync_question_layer();
                None
            }
            KeyCode::Enter => {
                let note = self.editor.text().trim().to_owned();
                if !note.is_empty() {
                    let id = self.open_exchange(&note);
                    self.push_request(
                        id,
                        Request::RejectDraft {
                            question_id: q,
                            note,
                        },
                    );
                    self.reject_note = None;
                    self.editor.clear();
                    self.pop_layer(Layer::RejectNote);
                    self.sync_question_layer();
                }
                None
            }
            _ => self.editor_key(key),
        }
    }

    /// Keys of the 1×1 diagnosis. Anything else is given to the layer underneath, then this
    /// layer is put back unless that key opened the detach menu.
    fn diagnosis_key(&mut self, key: KeyEvent) -> Option<Exit> {
        match key.code {
            KeyCode::Down => {
                self.diag_scroll = self.diag_scroll.saturating_add(1);
                None
            }
            KeyCode::Up => {
                self.diag_scroll = self.diag_scroll.saturating_sub(1);
                None
            }
            KeyCode::Esc => {
                self.pop_layer(Layer::Diagnosis);
                None
            }
            _ => self.forward_under(key),
        }
    }

    fn forward_under(&mut self, key: KeyEvent) -> Option<Exit> {
        self.pop_layer(Layer::Diagnosis);
        let exit = self.dispatch_top(key);
        if self.stack.last() != Some(&Layer::Detach) {
            self.push_layer(Layer::Diagnosis);
        }
        exit
    }

    fn menu_key(&mut self, key: KeyEvent) -> Option<Exit> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(selected) = self.menu else {
            self.pop_layer(Layer::Detach);
            return self.dispatch_top(key);
        };
        let choices = self.choices();
        match key.code {
            KeyCode::Enter => {
                self.menu = None;
                self.pop_layer(Layer::Detach);
                choices.get(selected).map(|(_, exit)| *exit)
            }
            KeyCode::Up => {
                self.menu = Some(selected.saturating_sub(1));
                None
            }
            KeyCode::Down => {
                self.menu = Some((selected + 1).min(choices.len() - 1));
                None
            }
            KeyCode::Esc => {
                self.menu = None;
                self.pop_layer(Layer::Detach);
                None
            }
            KeyCode::Char('c') if ctrl => {
                self.menu = None;
                self.pop_layer(Layer::Detach);
                None
            }
            _ => None,
        }
    }

    fn settings_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(settings) = self.settings.as_mut() else {
            self.pop_layer(Layer::Settings);
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.settings = None;
                self.pop_layer(Layer::Settings);
            }
            KeyCode::Char('c') if ctrl => {
                // Settings stays open. Ctrl+C always offers detach, even when the editor has text.
                self.menu = Some(0);
                self.push_layer(Layer::Detach);
            }
            // Intrinsic to this layer: validation refuses a dialog binding of `r` (ADR-041 d79).
            KeyCode::Char('r') if key.modifiers.is_empty() => {
                if let Some(root) = &self.root {
                    settings.restore(root);
                }
            }
            KeyCode::Down => settings.scroll(1),
            KeyCode::Up => settings.scroll(-1),
            KeyCode::PageDown => settings.scroll(20),
            KeyCode::PageUp => settings.scroll(-20),
            _ => (),
        }
    }

    fn slash_dispatch(&mut self, key: KeyEvent) -> Option<Exit> {
        // The selection is not drawn when the editor row is absent. Close the layer and let the
        // editor keep the key, so Enter submits the draft (M4A-252).
        if !self.editor_on_screen() {
            self.slash = None;
            self.pop_layer(Layer::Slash);
            return self.dispatch_top(key);
        }
        let Some(selected) = self.slash else {
            self.pop_layer(Layer::Slash);
            return self.dispatch_top(key);
        };
        match key.code {
            KeyCode::Up => self.slash = Some(selected.saturating_sub(1)),
            KeyCode::Down => {
                self.slash = Some((selected + 1).min(self.slash_items().len().saturating_sub(1)));
            }
            KeyCode::Esc => {
                self.slash = None;
                self.pop_layer(Layer::Slash);
            }
            KeyCode::Enter => {
                let before = self.editor.revision();
                if let Some(command) = self.slash_items().get(selected) {
                    self.editor.set(command);
                }
                self.confirm_edit(Edit::PaletteInsert, before);
                self.slash = None;
                self.pop_layer(Layer::Slash);
                self.submit();
            }
            _ => return self.editor_key(key),
        }
        None
    }

    fn focus_dispatch(&mut self, key: KeyEvent) -> Option<Exit> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Up | KeyCode::Down | KeyCode::Enter | KeyCode::Esc => self.focus_key(key),
            KeyCode::Char('c') if ctrl => self.focus_key(key),
            _ if self.keep_off_hidden_editor(&key) => None,
            _ => self.editor_key(key),
        }
    }

    /// Team and Focus forward a plain character only while the editor row is on screen.
    fn keep_off_hidden_editor(&self, key: &KeyEvent) -> bool {
        let plain = matches!(key.code, KeyCode::Char(_))
            && !key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        plain && !self.editor_on_screen()
    }

    fn search_dispatch(&mut self, key: KeyEvent) -> Option<Exit> {
        if self.search_key(key) {
            if self.search.is_none() {
                self.pop_layer(Layer::Search);
            }
            return None;
        }
        self.pop_layer(Layer::Search);
        self.dispatch_top(key)
    }

    /// Keys of the editor, the bottom layer. PageUp and PageDown scroll the body.
    fn editor_key(&mut self, key: KeyEvent) -> Option<Exit> {
        #[cfg(test)]
        self.probe_sink("editor_key");
        // Sink gate (DC-T06S5-RO I1): the read-only Timeline's hidden editor takes no key.
        if self.timeline_active() {
            return None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let plain = !ctrl && !key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('c') if ctrl => self.ctrl_c(),

            KeyCode::Char('j') if ctrl => {
                self.editor.insert("\n");
                self.browsing = None;
                self.update_slash();
            }

            KeyCode::Char(c) if plain => {
                self.editor.insert(c.encode_utf8(&mut [0; 4]));
                self.browsing = None;
                self.update_slash();
            }

            KeyCode::Enter => self.submit(),
            KeyCode::Backspace => {
                self.editor.backspace();
                self.update_slash();
            }
            KeyCode::Delete => {
                self.editor.delete();
                self.update_slash();
            }
            KeyCode::Left => self.editor.left(),
            KeyCode::Right => self.editor.right(),
            KeyCode::Home => self.editor.home(),
            KeyCode::End => self.editor.end(),
            KeyCode::Up => self.older(),
            KeyCode::Down => self.newer(),
            KeyCode::PageUp => self.scroll_body(true),
            KeyCode::PageDown => self.scroll_body(false),
            _ => {}
        }
        None
    }

    /// Page toward older rows when `older` is set, otherwise toward the tail.
    fn scroll_body(&mut self, older: bool) {
        let max = self.frame_body.borrow().scroll_max;
        self.step(|app| app.page_step(older, max));
    }

    /// Did it move (P4')? The window of the pane: rows above the tail, rows of a question below it, and its own rows.
    fn seen(&self) -> (usize, usize, viewport::Rows) {
        match self.history_layout() {
            Some(Laid { reveal, .. }) => (reveal.from_end, reveal.question_below, reveal.rows),
            None if self.place_beneath().is_some() => (usize::MAX, usize::MAX, vec![]),
            // The Timeline shares the place. The end is one place.
            None if self.body_scroll == 0 => (0, 0, vec![]),
            None => (self.body_scroll, self.scroll_doc, vec![]),
        }
    }

    /// One whole step of the reader: when it moved the window, what the opening of a block protects ends. When it did
    /// not, it led nowhere, to the end of the list neither (R-801).
    fn step(&mut self, act: impl FnOnce(&mut Self)) {
        let (before, gone) = (self.seen(), self.reader.gone);
        act(self);
        let moved = self.seen() != before;
        self.reader.gone &= moved || gone;
        if moved {
            self.end_opening();
            self.blocks.stepped.set(true);
        }
    }

    /// A key of the open block, false when it is the list's. Away from the end of the pane the window's place stays,
    /// however long the page is now; after End (`last`) the body's last row is in the window, wherever that was (W2).
    fn block_key(&mut self, last: bool, key: impl FnOnce(&mut blocks::Blocks) -> bool) -> bool {
        let end = |pane: &Laid| pane.doc_len.saturating_sub(pane.reveal.from_end);
        let seen = self.seen();
        let before = self.history_layout();
        let before = before.filter(|_| last || self.place() > 0);
        if !key(&mut self.blocks) {
            return false;
        }
        if let Some((was, pane)) = before.zip(self.history_layout()) {
            let row = match pane.reveal.body {
                Some((shown, own)) if last && !shown.ended() => own,
                _ if self.body_scroll > 0 => end(&was),
                _ => end(&pane),
            };
            if row != end(&pane) {
                self.body_scroll = pane.doc_len.saturating_sub(row) + pane.reveal.question_overflow;
                self.scroll_doc = pane.doc_len;
                self.reader.gone |= self.body_scroll == 0;
            }
        }
        // The last page may be shorter: the window went to the end by itself (R-852).
        let now = self.seen();
        self.reader.gone |= last && self.body_scroll == 0 && now.0 == 0 && now != seen;
        true
    }

    /// What names the end of the pane where a key of the reader leads now: not what a pinned window is held by.
    fn tail_doc(&self) -> usize {
        let frame = self.frame_body.borrow();
        let pin = frame.reveal.order.and_then(|order| order.selected_tail);
        if pin == Some(frame.doc_len) {
            0
        } else {
            frame.doc_len
        }
    }

    /// The place the reader has in the pane, in rows above its tail, also in a window kept over the end (V8).
    fn place(&self) -> usize {
        let frame = self.frame_body.borrow();
        let painted = self.painted.borrow();
        let list = self.view == View::Workspace && !self.timeline_active();
        let held = painted.at_end && painted.list.from_end > 0 && !self.reader.gone;
        if list && held && self.body_scroll == 0 {
            return painted.list.from_end + frame.reveal.question_overflow;
        }
        // Keys can repeat before the next draw, so the step accumulates on the stored offset.
        // Lines appended since that offset was recorded are added first; otherwise a page already
        // reached slides back toward the new tail.
        let growth = if self.body_scroll == 0 {
            0
        } else {
            frame.doc_len.saturating_sub(self.scroll_doc)
        };
        let current = self.body_scroll.saturating_add(growth);
        let current = current.min(frame.scroll_max);
        // Only the first scroll from the pinned parent adopts the visible
        // window. Repeated keys before the next draw accumulate as usual.
        if frame.reveal.pinned_parent == Some(current)
            || (self.body_scroll == 0
                && frame
                    .reveal
                    .order
                    .is_some_and(|o| o.selected_tail == Some(self.scroll_doc)))
        {
            frame.reveal.from_end + frame.reveal.question_overflow
        } else {
            current
        }
    }

    /// One page of at most `max` rows above the tail; what it ends is its caller's (M1). A pane that the last frame hid
    /// does not move, the Focus beside it does (P3).
    /// The page and the bound are the last frame's layout. Nothing here measures width.
    fn page_step(&mut self, older: bool, max: usize) {
        let hidden = self.painted.borrow().hidden;
        if hidden && !(self.view == View::Focus && self.focus_room.get().is_some()) {
            return;
        }
        let current = self.place();
        let frame = self.frame_body.borrow();
        let page = frame.page.max(1);
        let leading = frame.reveal.before_dialogue;
        let doc = frame.doc_len;
        drop(frame);
        let next = if older {
            current.saturating_add(page)
        } else {
            current.saturating_sub(page)
        };
        let (next, at_gap) = if self.view != View::Focus && !self.timeline_active() {
            self.history_scroll(older, current, next.min(max))
        } else {
            (next.min(max), false)
        };
        // Returning from below may land on just the heading. A full page
        // can overlap the previous one by less than a page, but must never
        // skip rows going down or pull us away from the top or a history gap.
        let next = if older && !at_gap && next < max && next.saturating_sub(current) == page {
            let frame = self.frame_body.borrow();
            let overflow = frame.reveal.question_overflow;
            frame
                .reveal
                .expansion_offset(self, doc, next.saturating_sub(overflow), None)
                .map_or(next, |offset| offset + overflow)
        } else {
            next
        };
        let at_end = next == 0 && self.view == View::Workspace && !self.timeline_active();
        // Another pane that shares the place and moved nothing leaves it as the list recorded it.
        if !hidden && (next != current || at_end || self.body_scroll == 0) {
            self.body_scroll = next;
            self.scroll_doc = if next == 0 { self.tail_doc() } else { doc };
        }
        self.reader.gone |= at_end && !older && !hidden;
        let near_edge = if older {
            max.saturating_sub(next).saturating_sub(leading) <= page * 2
        } else {
            next <= page * 2
        };
        if self.view == View::Focus {
            let edge = if let Some((room, limit)) = self.focus_room.get() {
                let current = self.focus_scroll.min(limit);
                self.focus_scroll = if older {
                    current.saturating_add(room).min(limit)
                } else {
                    current.saturating_sub(room)
                };
                if older {
                    current == limit
                } else {
                    current == 0
                }
            } else if older {
                current == max
            } else {
                current == 0
            };
            if let Some((query, Ok(slice))) = &self.focus_view
                && (edge || !slice.blocks.iter().any(is_focus_display_block))
                && let Some(edge) = slice.seek(older)
            {
                self.focus_seek = Some(edge);
                self.pending_focus_read = Some(query.clone());
            }
        } else if !self.timeline_active() {
            // A key can supersede a queued seek while the worker is busy.
            self.transcript.demand = (at_gap || near_edge).then_some(older);
            // PageDown goes on in its own steps until nothing newer is missing.
            self.transcript.away = older || next > 0 || self.lacks_newest();
            self.transcript.jumped = false;
        }
        // CTO Q6 (M4T02S3-102): scrolling through history lazily fetches the next inputs page at H.
        if older
            && !self.timeline_active()
            && self.pending_inputs_page.is_none()
            && let Some(run) = self.run.as_mut()
            && !run.input_paging.in_flight
            && let Some(watermark) = run.input_paging.watermark
            && let Some(cursor) = run.input_paging.next_cursor.take()
        {
            run.input_paging.in_flight = true;
            self.pending_inputs_page = Some(InputsPageRequest {
                run_id: run.run_id.clone(),
                watermark,
                limit: run.input_paging.limit.clamp(1, 500),
                cursor,
            });
        }
    }

    /// A key while the selector is open: Up and Down choose, Enter attaches the run chosen, Esc closes the selector (or
    /// leaves, attach's), Ctrl+C opens the choice to leave.
    fn picker_key(&mut self, key: KeyEvent) -> Option<Exit> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let picker = self.picker.as_mut()?;
        match key.code {
            KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
            KeyCode::Down => {
                if picker.selected + 1 >= picker.runs.len() && self.runs_next.is_some() {
                    self.more_runs = true;
                }
                picker.selected = (picker.selected + 1).min(picker.runs.len().saturating_sub(1));
            }
            KeyCode::Enter => {
                let run = picker.runs.get(picker.selected).map(|r| r.run_id.clone());
                let exchange_id = picker.exchange_id.clone();
                self.picker = None;
                self.pop_layer(Layer::RunPicker);
                if let Some(run) = run {
                    let id = exchange_id.unwrap_or_else(|| self.open_exchange("附着"));
                    self.push_request(id, Request::Attach(run));
                }
            }
            KeyCode::Esc if picker.leaves => return Some(Exit::Detach),
            KeyCode::Esc => {
                self.picker = None;
                self.pop_layer(Layer::RunPicker);
            }
            KeyCode::Char('c') if ctrl => {
                self.menu = Some(0);
                self.push_layer(Layer::Detach);
            }
            _ => {}
        }
        None
    }

    /// A key during Ctrl+R; `false` if it ended the search and is to be handled as a normal key.
    fn search_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(search) = self.search.as_mut() else {
            return false;
        };
        let total = self.history.entries().len();
        match key.code {
            KeyCode::Esc => {
                let draft = std::mem::take(&mut search.draft);
                self.editor.set(&draft);
                self.search = None;
                return true;
            }
            KeyCode::Char('c' | 'g') if ctrl => {
                let draft = std::mem::take(&mut search.draft);
                self.editor.set(&draft);
                self.search = None;
                return true;
            }
            KeyCode::Enter => {
                let changed = search.found.is_some() && self.editor.text() != search.draft;
                self.guard_step(guard::Input::Edit {
                    kind: Edit::HistoryAccept,
                    changed,
                });
                self.search = None;
                return true;
            }
            KeyCode::Backspace => {
                search.query.pop();
                search.found = self
                    .history
                    .search(&search.query, Self::from(search.found, total));
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                search.query.push(c);
                search.found = self
                    .history
                    .search(&search.query, Self::from(search.found, total));
            }
            _ => {
                self.search = None;
                return false;
            }
        }
        self.preview_history();
        true
    }

    /// A refused history replacement is not a match the user can accept. The previous
    /// preview stays intact, but accepting this failed search must not re-arm that preview.
    fn preview_history(&mut self) {
        let found = self.search.as_ref().and_then(|search| search.found);
        if let Some(text) = found.and_then(|i| self.history.entries().get(i)) {
            self.editor.set(text);
            if let Some(error) = self.editor.take_error() {
                if let Some(search) = self.search.as_mut() {
                    search.found = None;
                }
                self.input_notice(error.message());
            }
        }
    }

    /// Where a changed query searches from: the current match itself if it still matches, else older ones.
    fn from(found: Option<usize>, total: usize) -> usize {
        found.map_or(total, |i| i + 1)
    }

    pub fn paste(&mut self, text: &str) {
        self.dispatch(Input::Paste(text.to_owned()));
    }

    /// One mouse event, routed through the same stack. Mouse reporting is on by default
    /// (AC-015-04); the wheel scrolls and a click is hit-tested ([`Self::mouse_top`]). It never changes the editor.
    /// The event carries the instant it reached the shell, which the double-click rule reads; tests give their own
    /// instant through the same [`Input::Mouse`] (M4-T07 S3c).
    pub fn mouse(&mut self, event: MouseEvent) {
        self.dispatch(Input::Mouse(event, std::time::Instant::now()));
    }

    pub(crate) fn paste_refused(&mut self, error: crate::input_model::multiline::InputTooLarge) {
        self.dispatch(Input::PasteRefused(error));
    }

    fn paste_top(&mut self, text: &str) {
        let Some(layer) = self.stack.last().copied() else {
            self.paste_into_editor(text);
            return;
        };
        match layer {
            // The read-only Timeline takes no text: the paste is dropped as in the other non-text
            // layers below, and the Timeline keeps the keyboard (T06S5-R-001).
            Layer::Body if self.timeline_active() => {}
            // A paste is text for the editor: list focus gives focus back to it first (T08S1-R-108).
            Layer::Body => {
                self.leave_body_focus();
                self.paste_top(text);
            }
            Layer::Diagnosis
            | Layer::Detach
            | Layer::RunPicker
            | Layer::Palette
            | Layer::Status
            | Layer::Target
            | Layer::Settings
            | Layer::Baseline
            | Layer::Drawer => {}
            Layer::Keybindings => self.binding_paste(text),
            Layer::ListSearch => self.list_search_paste(text),
            Layer::TimelineRange => self.range_paste(text),
            Layer::BlockSearch => {
                if let Some(query) = &mut self.block_query {
                    query.insert(text);
                    if let Some(error) = query.take_error() {
                        self.input_notice(error.message());
                    }
                }
            }
            Layer::Search => self.paste_into_search(text),
            Layer::Question | Layer::RejectNote | Layer::Slash | Layer::Team | Layer::Focus => {
                if self.editor_on_screen() {
                    self.paste_into_editor(text);
                }
            }
        }
    }

    fn paste_into_editor(&mut self, text: &str) {
        #[cfg(test)]
        self.probe_sink("paste_into_editor");
        // Sink gate (DC-T06S5-RO I1): the read-only Timeline's hidden editor takes no text.
        if self.timeline_active() {
            return;
        }
        self.browsing = None;
        self.editor.insert(text);
        self.update_slash();
    }

    fn paste_into_search(&mut self, text: &str) {
        let total = self.history.entries().len();
        let Some(search) = self.search.as_mut() else {
            self.pop_layer(Layer::Search);
            return;
        };
        let flat = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
        search.query.push_str(&flat);
        let query = search.query.clone();
        let from = Self::from(search.found, total);
        let found = self.history.search(&query, from);
        if let Some(search) = self.search.as_mut() {
            search.found = found;
        }
        self.preview_history();
    }

    /// The wheel runs the scroll PageUp/PageDown run (REQ-012: keyboard and mouse invoke one action; CR-028
    /// section 4): the body's under the editor and the layers that hand those keys to it (Team, Focus, the slash
    /// menu, a question, a reject note), and the settings page's own. Anywhere else it does nothing; it closes no
    /// layer and changes no choice. Every other event is a click's ([`Self::click`], M4-T07 S3c); no mouse event
    /// edits, arms, disarms or asks the host anything.
    fn mouse_top(&mut self, event: MouseEvent, at: std::time::Instant) {
        let older = match event.kind {
            MouseEventKind::ScrollUp => true,
            MouseEventKind::ScrollDown => false,
            _ => {
                self.click(event, at);
                return;
            }
        };
        match self.stack.last().copied() {
            None
            | Some(
                Layer::Body
                | Layer::Team
                | Layer::Focus
                | Layer::Slash
                | Layer::Question
                | Layer::RejectNote,
            ) => {
                // Over the selected expanded or fullscreen block the wheel is its PageUp/PageDown (DC-T05S5A-FIX1
                // rule 4); elsewhere it scrolls the body.
                let over_selected = self.block_actions_live()
                    && self.blocks.anchored().is_some_and(|id| {
                        self.hit(event.column, event.row) == click::Target::Block(id)
                    });
                if !(over_selected && self.block_key(false, |blocks| blocks.page(!older))) {
                    if self.timeline_active() {
                        self.scroll_timeline(older);
                    } else {
                        self.scroll_body(older);
                    }
                }
            }
            Some(Layer::Settings) => {
                if let Some(settings) = self.settings.as_mut() {
                    settings.scroll(if older { -20 } else { 20 });
                }
            }
            Some(_) => {}
        }
    }

    fn submit(&mut self) {
        match self.guard_step(guard::Input::Enter {
            draft_empty: self.editor.text().trim().is_empty(),
        }) {
            guard::Output::Submit => (),
            guard::Output::NotSent => {
                self.not_sent();
                return;
            }
            _ => return,
        }
        if self.editor.text().trim().is_empty() || self.submit_is_in_flight() {
            return;
        }
        let raw = self.editor.text().to_owned();
        // Slash commands that never POST a user input still clear the line. Host-bound text
        // (`/agent`, `@`, plain input, a new run) is a pending submission until its 202.
        if keeps_draft_until_accepted(raw.trim()) {
            // A stale connection sends nothing; the draft stays for after the reconnect (M4-T05 S5a-2).
            if self.auth.is_some() {
                self.refusal = Some(format!(
                    "未发送：{}，草稿保留；在命令面板中选「重新连接」后再按 Enter",
                    Status::Stale.text("连接认证失效（stale）")
                ));
                return;
            }
            self.submit_pending(raw);
            return;
        }
        let text = self.editor.take();
        self.slash = None;
        self.pop_layer(Layer::Slash);
        self.browsing = None;
        self.leave_for_end(true);
        match self.history.append(&text) {
            Err(e) => self.note(format!("输入历史未能保存：{e}")),
            Ok(Some(diagnostic)) => self.note(format!("项目状态目录的权限未能收紧：{diagnostic}")),
            Ok(None) => {}
        }
        let id = self.open_exchange(&text);
        let mut words = text.split_whitespace();
        if words.next() == Some("/settings") {
            let role = words.next().unwrap_or("developer");
            if let Some(root) = &self.root {
                match super::settings::Settings::open(
                    root,
                    self.run.as_ref().map_or("settings", |r| r.run_id.as_str()),
                    role,
                    &self.resources,
                    self.global_root
                        .clone()
                        .unwrap_or_else(hoh_core::prompt_files::global_root),
                ) {
                    Ok(settings) => {
                        self.settings = Some(settings);
                        self.push_layer(Layer::Settings);
                    }
                    Err(e) => self.outcome(
                        &id,
                        Outcome::error("设置无法打开", format!("设置无法打开：{e}")),
                    ),
                }
            }
            return;
        }
        let command = text.trim();
        match command {
            "/plan" => self.choose_mode(&id, "PLAN"),
            "/build" => self.choose_mode(&id, "BUILD"),
            "/auto" => self.choose_mode(&id, "AUTO"),
            "/resume" => self.open_resume(&id),
            "/status" | "/help" | "/team" | "/model" => self.information(&id, command),
            _ if command.split_whitespace().next() == Some("/statusline") => {
                self.apply_statusline_command(&id, command);
            }
            _ if command.split_whitespace().next() == Some("/agent") => {
                let rest = command.strip_prefix("/agent").unwrap_or_default().trim();
                let (role, body) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                self.push_request(
                    id,
                    Request::ResolveTarget {
                        name: role.into(),
                        text: body.trim().into(),
                        draft: text.clone(),
                        role_only: true,
                    },
                );
            }
            _ if command.starts_with('/') => {
                self.outcome(
                    &id,
                    Outcome::error(
                        "未知命令",
                        format!("未知命令（unknown command）：{command}，未发送。"),
                    ),
                );
            }
            _ if command.starts_with('@') => {
                let (name, body) = command[1..]
                    .split_once(char::is_whitespace)
                    .unwrap_or((&command[1..], ""));
                self.push_request(
                    id,
                    Request::ResolveTarget {
                        name: name.into(),
                        text: body.trim().into(),
                        draft: text,
                        role_only: false,
                    },
                );
            }
            _ if self.has_run() => self.push_request(id, Request::Input(text)),
            _ => self.push_request(
                id,
                Request::Start {
                    goal: text,
                    mode: self.mode.clone(),
                },
            ),
        }
    }

    /// Enter on host-bound text. The editor keeps the bytes; nothing enters the transcript or
    /// the history until the host accepts (ADR-041 S4 decision 35; M4T02S4-202).
    fn submit_pending(&mut self, raw: String) {
        self.refusal = None;
        self.input_hint = None;
        self.unplaced_block_notice = None;
        self.drop_tail = false;
        self.slash = None;
        self.pop_layer(Layer::Slash);
        self.browsing = None;
        self.leave_for_end(true);
        self.local_seq = self.local_seq.saturating_add(1);
        let id = format!("local-{}", self.local_seq);
        let command = raw.trim().to_owned();
        self.note_selected_target(&command);
        self.seen_receipts.clear();
        self.submissions.push(Submission {
            exchange_id: id.clone(),
            draft: raw.clone(),
            answer: None,
            attempts: Vec::new(),
            state: State::Pending,
            after: self.run.as_ref().map_or(0, |run| run.last),
        });
        if command.split_whitespace().next() == Some("/agent") {
            let rest = command.strip_prefix("/agent").unwrap_or_default().trim();
            let (role, body) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            self.push_request(
                id,
                Request::ResolveTarget {
                    name: role.into(),
                    text: body.trim().into(),
                    draft: raw,
                    role_only: true,
                },
            );
        } else if let Some(target) = command.strip_prefix('@') {
            let (name, body) = target
                .split_once(char::is_whitespace)
                .unwrap_or((target, ""));
            self.push_request(
                id,
                Request::ResolveTarget {
                    name: name.into(),
                    text: body.trim().into(),
                    draft: raw,
                    role_only: false,
                },
            );
        } else if self.has_run() {
            self.push_request(id, Request::Input(raw));
        } else {
            self.push_request(
                id,
                Request::Start {
                    goal: raw,
                    mode: self.mode.clone(),
                },
            );
        }
    }

    fn slash_items(&self) -> Vec<&'static str> {
        let Some(query) = self.editor.text().strip_prefix('/') else {
            return Vec::new();
        };
        if query.chars().any(char::is_whitespace) {
            return Vec::new();
        }
        COMMANDS
            .iter()
            .copied()
            .filter(|command| {
                let mut chars = command[1..].chars();
                query.chars().all(|wanted| chars.any(|c| c == wanted))
            })
            .collect()
    }

    fn update_slash(&mut self) {
        // A rejection note owns Enter. A leading `/` must not open Slash over that layer.
        if self.reject_note.is_some() {
            self.slash = None;
            self.pop_layer(Layer::Slash);
            return;
        }
        if !self.editor_on_screen() {
            self.slash = None;
            self.pop_layer(Layer::Slash);
            return;
        }
        if self.slash_items().is_empty() {
            self.slash = None;
            self.pop_layer(Layer::Slash);
        } else {
            self.slash = Some(0);
            self.push_layer(Layer::Slash);
        }
    }

    pub fn target(
        &mut self,
        exchange_id: &str,
        name: &str,
        text: &str,
        draft: &str,
        role_only: bool,
    ) {
        // Each local refusal is the machine's to write (M4T02S4-600): `settle` discards the
        // unposted submission with its error, or refuses a posted one with the reason pinned.
        let Some(snapshot) = self.run.as_ref().map(|run| run.snapshot.clone()) else {
            self.settle(
                exchange_id,
                Fact::LocalRefusal {
                    line: "输入未发送：没有附着的 Run".to_owned(),
                },
            );
            return;
        };
        if name.is_empty() || text.is_empty() {
            let line =
                "输入未发送：请指定目标和正文（@role 正文 或 /agent <role> <text>）".to_owned();
            self.settle(exchange_id, Fact::LocalRefusal { line });
            return;
        }
        let members: Vec<_> = snapshot["projection"]["team"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["removed"] != true && m["agent"].is_string())
            .cloned()
            .collect();
        let explicit = members.iter().any(|m| m["role"] == name);
        let mut roles: Vec<String> = if explicit {
            vec![name.to_owned()]
        } else if role_only {
            Vec::new()
        } else {
            members
                .iter()
                .filter(|m| m["agent"] == name)
                .filter_map(|m| m["role"].as_str().map(str::to_owned))
                .collect()
        };
        roles.sort();
        roles.dedup();
        if roles.len() > 1 {
            let active: Vec<_> = roles
                .iter()
                .filter(|r| {
                    snapshot["projection"]["active_roles"]
                        .as_array()
                        .is_some_and(|active| active.iter().any(|a| a.as_str() == Some(r.as_str())))
                })
                .cloned()
                .collect();
            if active.len() == 1 {
                roles = active;
            }
        }
        match roles.as_slice() {
            [] => {
                let line = format!("输入未发送：未知目标 {name}");
                self.settle(exchange_id, Fact::LocalRefusal { line });
            }
            [role] => self.send_to(exchange_id, role.clone(), text.to_owned()),
            _ => {
                self.target_picker = Some(TargetPicker {
                    roles,
                    selected: 0,
                    text: text.to_owned(),
                    draft: draft.to_owned(),
                    exchange_id: exchange_id.to_owned(),
                });
                self.push_layer(Layer::Target);
            }
        }
    }

    fn send_to(&mut self, exchange_id: &str, role: String, text: String) {
        // The body stays in the editor and the command. `→ role` is drawn with the accepted
        // exchange, not before the 202 (M4T02S4-202).
        self.input_target = Some(role.clone());
        let arrow = self.look.icon(Icon::Arrow);
        if let Some(submission) = self
            .submissions
            .iter_mut()
            .find(|submission| submission.exchange_id == exchange_id)
        {
            submission.answer = Some(format!("{arrow} {role}"));
        } else {
            self.outcome(exchange_id, Outcome::answer(format!("{arrow} {role}")));
        }
        self.push_request(exchange_id.to_owned(), Request::InputTo { role, text });
    }

    /// Closing the picker withdraws its unposted submission. Posted commands remain owned by
    /// the submission machine until their host facts arrive.
    fn withdraw_target_picker(&mut self) -> Option<TargetPicker> {
        let picker = self.target_picker.take();
        self.pop_layer(Layer::Target);
        if let Some(picker) = &picker {
            self.settle(&picker.exchange_id, Fact::Withdrawn);
        }
        picker
    }

    fn target_key(&mut self, key: KeyEvent) {
        let Some(picker) = self.target_picker.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
            KeyCode::Down => {
                picker.selected = (picker.selected + 1).min(picker.roles.len().saturating_sub(1))
            }
            KeyCode::Enter => {
                if let Some(picker) = self.target_picker.take() {
                    let TargetPicker {
                        roles,
                        selected,
                        text,
                        exchange_id,
                        ..
                    } = picker;
                    self.pop_layer(Layer::Target);
                    if let Some(role) = roles.get(selected) {
                        self.send_to(&exchange_id, role.clone(), text);
                    }
                } else {
                    self.pop_layer(Layer::Target);
                }
            }
            KeyCode::Esc => {
                if let Some(picker) = self.withdraw_target_picker() {
                    self.editor.set(&picker.draft);
                }
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.withdraw_target_picker();
                self.editor.clear();
            }
            _ => {}
        }
    }

    fn information(&mut self, exchange_id: &str, command: &str) {
        let mode = self.mode().to_owned();
        let (dot, ud, arrow) = (
            self.look.icon(Icon::Dot),
            self.look.icon(Icon::UpDown),
            self.look.icon(Icon::Arrow),
        );
        let text = if command == "/help" {
            format!(
                "键位：Enter 发送 {dot} {} 切换模式 {dot} {ud} 选择/历史 {dot} PgUp/PgDn 翻阅正文 {dot} Esc 返回 {dot} {} 搜索 {dot} Ctrl+C 清空/退出 命令：{}；/agent <role> <text> 显式转发；@role 正文指定职位",
                self.key_hint(Action::ModeCycle, crate::keymap::Scope::Editor),
                self.key_hint(Action::HistorySearch, crate::keymap::Scope::Editor),
                COMMANDS.join(" ")
            )
        } else if let Some(run) = &self.run {
            if command == "/status" {
                let mut status = format!(
                    "Run {} {dot} 状态 {} {dot} 模式 {} {dot} revision {}",
                    run.run_id,
                    marked(run.snapshot["state"].as_str().unwrap_or(&run.label)),
                    mode,
                    run.snapshot["revision"]
                );
                if let Some(line) =
                    trace_summary_in(&run.snapshot["projection"]["trace"], self.look.icons)
                {
                    status.push_str(&format!(" {dot} "));
                    status.push_str(&line);
                }
                status
            } else {
                let mut lines: Vec<_> = run.snapshot["projection"]["team"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|m| {
                        format!(
                            "{} {arrow} {} {dot} model {}{}",
                            m["role"].as_str().unwrap_or("?"),
                            m["agent"].as_str().unwrap_or("未绑定"),
                            m["model"].as_str().unwrap_or("底座默认"),
                            if m["removed"] == true {
                                "（已移除）"
                            } else {
                                ""
                            }
                        )
                    })
                    .collect();
                lines.push(
                    "以上为当前 Run 的职位绑定与模型；项目团队/模型设置在 checkpoint 生效。TUI 编辑属后续任务。"
                        .to_owned(),
                );
                lines.join(&format!(" {dot} "))
            }
        } else {
            format!("当前没有附着的 Run；下次启动模式 {mode}。")
        };
        self.outcome(exchange_id, Outcome::answer(text));
    }

    fn older(&mut self) {
        let entries = self.history.entries();
        let index = match &self.browsing {
            Some((i, _)) => i.saturating_sub(1),
            None if !entries.is_empty() => entries.len() - 1,
            None => return,
        };
        let draft = match self.browsing.take() {
            Some((_, draft)) => draft,
            None => self.editor.text().to_owned(),
        };
        if let Some(text) = entries.get(index) {
            self.editor.set(text);
        }
        self.browsing = Some((index, draft));
    }

    fn newer(&mut self) {
        let Some((i, draft)) = self.browsing.take() else {
            return;
        };
        match self.history.entries().get(i + 1) {
            Some(text) => {
                self.editor.set(text);
                self.browsing = Some((i + 1, draft));
            }
            None => self.editor.set(&draft),
        }
    }

    fn members(&self) -> Vec<Member> {
        let Some(run) = &self.run else {
            return Vec::new();
        };
        let is_active = |state: &str| matches!(state, "PREPARED" | "STARTING" | "RUNNING");
        run.snapshot["projection"]["team"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|member| {
                let role = member["role"].as_str()?.to_owned();
                let session = member["session_id"].as_str().unwrap_or("无").to_owned();
                let pending = member.get("pending").and_then(|p| {
                    let obj = p.as_object()?;
                    if obj.get("remove") == Some(&Value::Bool(true))
                        || obj.get("agent").is_none_or(Value::is_null)
                    {
                        Some(None)
                    } else {
                        Some(obj.get("agent").and_then(Value::as_str).map(str::to_owned))
                    }
                });
                let active_attempt = run
                    .attempts
                    .values()
                    .filter(|t| is_active(&t.state))
                    .filter(|t| {
                        t.epoch.is_none_or(|n| member["role_epoch"] == n)
                            && t.role.as_deref().is_none_or(|r| r == role)
                            && match (session.as_str(), t.session_id.as_deref()) {
                                ("无", _) | (_, None) => t.role.is_some(),
                                (want, Some(found)) => want == found,
                            }
                    })
                    .max_by_key(|t| {
                        (
                            session != "无" && t.session_id.as_deref() == Some(session.as_str()),
                            t.last_seq,
                        )
                    })
                    .map(|t| t.attempt_id.clone());
                let latest_attempt = active_attempt.clone().or_else(|| {
                    // A missing binding for an active role must never fall back to a
                    // previous attempt from its reused session.
                    let unresolved = run.snapshot["projection"]["active_roles"]
                        .as_array()
                        .is_some_and(|roles| {
                            roles.iter().any(|r| r.as_str() == Some(role.as_str()))
                        });
                    (session != "无" && !unresolved)
                        .then(|| {
                            run.attempts
                                .values()
                                .filter(|t| {
                                    t.session_id.as_deref() == Some(session.as_str())
                                        && t.role.as_ref().is_none_or(|r| r == &role)
                                        && t.epoch.is_none_or(|n| member["role_epoch"] == n)
                                })
                                .max_by_key(|t| t.last_seq)
                                .map(|t| t.attempt_id.clone())
                        })
                        .flatten()
                });
                Some(Member {
                    role,
                    agent: member["agent"].as_str().unwrap_or("未绑定").to_owned(),
                    epoch: member["role_epoch"].as_i64().unwrap_or(0),
                    session,
                    removed: member["removed"] == true,
                    pending,
                    active_attempt,
                    latest_attempt,
                })
            })
            .collect()
    }

    fn member_line(member: &Member, icons: IconSet) -> String {
        let dot = Icon::Dot.glyph(icons);
        format!(
            "{} {dot} {} {dot} epoch {} {dot} session {}{}",
            member.role,
            member.agent,
            member.epoch,
            member.session,
            if member.removed { " 已移除" } else { "" }
        )
    }

    /// Pending rebind/remove line for a Team card, shown right beneath the role's primary row
    /// when a checkpoint change is waiting (AC-011-02). Keeps the in-flight attempt id and the
    /// pending target visible without clipping the primary row at 120 columns.
    fn member_pending_line(member: &Member, icons: IconSet) -> Option<String> {
        let pending = member.pending.as_ref()?;
        let target = match pending {
            Some(agent) => format!("待换绑 {agent}"),
            None => "待移除".to_owned(),
        };
        match &member.active_attempt {
            Some(attempt) => Some(format!(
                "在途 {attempt} {} {target}",
                Icon::Dot.glyph(icons)
            )),
            None => Some(target),
        }
    }

    fn focus_members(&self) -> Vec<Member> {
        let members = self.members();
        match &self.focus_agent {
            Some(agent) => members
                .into_iter()
                .filter(|member| &member.agent == agent)
                .collect(),
            None => members,
        }
    }

    /// The attempt a new Focus on `member` shows (AC-011-02, FLAKE-129). The events here may be behind the snapshot or
    /// ahead of it, a move names no binding and a session is used again: what they suggest counts when the snapshot lists
    /// it too, or when they have reached the snapshot and the attempt under way names the member's binding itself. Else
    /// it is the one that the snapshot lists under this binding, from the same read as the binding.
    fn focus_attempt(&self, member: &Member) -> Option<String> {
        let suggested = member.latest_attempt.as_deref();
        let run = self.run.as_ref()?;
        let listed: Vec<_> = run.snapshot["projection"]["active_attempts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["role"] == member.role.as_str() && a["role_epoch"] == member.epoch)
            .filter_map(|a| a["attempt_id"].as_str())
            .collect();
        let named = |a: &AttemptTrack| {
            (member.session != "无" && a.session_id.as_deref() == Some(&member.session))
                || (a.role.is_some() && a.epoch.is_some())
        };
        let proven = run.last >= run.snapshot["watermark"].as_i64().unwrap_or_default()
            && member
                .active_attempt
                .as_ref()
                .and_then(|id| run.attempts.get(id))
                .is_some_and(named);
        if proven || suggested.is_some_and(|id| listed.contains(&id)) {
            return suggested.map(str::to_owned);
        }
        listed.last().copied().or(suggested).map(str::to_owned)
    }

    fn pin_focus(&mut self, member: Member) {
        let attempt_id = self.focus_attempt(&member);
        self.focus_target = Some(FocusTarget {
            role: member.role,
            agent: member.agent,
            epoch: member.epoch,
            session: member.session,
            removed: member.removed,
            attempt_id,
            session_filter: false,
        });
        self.focus_view = None;
        self.focus_wants = None;
        self.request_focus_read();
    }

    fn unresolved_focus(&self, target: &FocusTarget) -> bool {
        !target.session_filter
            && target.attempt_id.is_none()
            && self.run.as_ref().is_some_and(|r| {
                r.snapshot["projection"]["active_roles"]
                    .as_array()
                    .is_some_and(|roles| {
                        roles
                            .iter()
                            .any(|role| role.as_str() == Some(target.role.as_str()))
                    })
            })
    }

    fn focus_query(&self) -> Option<crate::focus::FocusQuery> {
        let run_id = self.run.as_ref()?.run_id.as_str();
        let target = self.focus_target.as_ref()?;
        if target.session_filter && target.session != "无" {
            Some(crate::focus::FocusQuery::for_session(
                run_id,
                &target.session,
            ))
        } else if let Some(aid) = &target.attempt_id {
            Some(crate::focus::FocusQuery::for_attempt(
                run_id,
                &target.role,
                target.epoch,
                aid,
                (target.session != "无").then(|| target.session.clone()),
            ))
        } else if self.unresolved_focus(target) {
            None
        } else if target.epoch > 0 {
            Some(crate::focus::FocusQuery::for_role_epoch(
                run_id,
                &target.role,
                target.epoch,
            ))
        } else if target.session != "无" {
            Some(crate::focus::FocusQuery::for_session(
                run_id,
                &target.session,
            ))
        } else {
            None
        }
    }

    fn request_focus_read(&mut self) {
        self.focus_seek = None;
        self.focus_scroll = 0;
        self.pending_focus_read = self.focus_query();
    }

    /// The Focus, when it is open, reads its slice again (a renewed connection reset the block state: S5AF-R-209).
    pub(crate) fn read_focus_again(&mut self) {
        self.request_focus_read();
    }

    /// The read-only Focus timeline query owed after this frame, taken once.
    pub fn take_pending_focus_read(&mut self) -> Option<crate::focus::FocusQuery> {
        self.pending_focus_read.take()
    }

    pub(in crate::tui) fn accept_focus_page(
        &mut self,
        query: &crate::focus::FocusQuery,
        seek: Option<&crate::focus::Seek>,
        view: Result<crate::focus::FocusView, String>,
    ) {
        if self.focus_query().as_ref() != Some(query) {
            return;
        }
        if let Some(edge) = seek {
            if self.focus_room.get().is_some() {
                self.focus_scroll = if edge.older { 0 } else { usize::MAX };
            } else if self.covered() {
                self.focus_wants = Some((query.clone(), edge.clone()));
            } else {
                self.place_focus(query, edge);
            }
        }
        self.apply_focus_view(query, view);
    }

    /// The Focus alone in the pane goes to its page, while it shows what that is a page of.
    fn place_focus(&mut self, query: &crate::focus::FocusQuery, edge: &crate::focus::Seek) {
        let shown = self.view == View::Focus && self.focus_room.get().is_none();
        if !shown || self.focus_query().as_ref() != Some(query) {
            return;
        }
        let scroll = if edge.older { 0 } else { usize::MAX };
        if self.body_scroll != scroll {
            self.end_opening();
        }
        self.body_scroll = scroll;
        self.scroll_doc = usize::MAX;
    }

    /// Apply the host's answer to `query`. Ignored when the pinned Focus target has moved on.
    pub fn apply_focus_view(
        &mut self,
        query: &crate::focus::FocusQuery,
        view: Result<crate::focus::FocusView, String>,
    ) {
        if self.focus_query().as_ref() == Some(query) {
            self.focus_view = None;
            // The slice's blocks are the content blocks' too (M4-T05 S5a, S5A1-002): its rows carry their identity.
            if let Ok(view) = &view {
                self.reserve_descriptors(view.blocks.len());
                for block in view
                    .groups
                    .iter()
                    .flat_map(|group| group.blocks.iter())
                    .filter(|block| is_focus_display_block(block))
                {
                    self.blocks.observe_descriptor(block);
                }
            }
            self.page_heights.get_mut().reset();
            self.focus_view = Some((query.clone(), view));
        }
    }

    /// Lines of the Focus detail. Empty until a role is chosen, pinned to the selected
    /// `(role, agent, epoch, session, attempt)` until the user explicitly chooses another binding
    /// or toggles `Action::FocusSession` (AC-011-02). A displayed block's row names its block when the content blocks
    /// know it (M4-T05 S5a): its identity, else `None` (headers, boundaries, a kind that is no block).
    fn focus_items(&self) -> Vec<(viewport::Caption, Owner)> {
        use viewport::Caption::{Header, Summary};
        let headers = |lines: Vec<(String, Owner)>| {
            lines
                .into_iter()
                .map(|(text, id)| (Header(text), id))
                .collect::<Vec<_>>()
        };
        if self.view != View::Focus {
            return Vec::new();
        }
        let Some(target) = self
            .focus_target
            .as_ref()
            .filter(|_| self.focus_at.is_none())
        else {
            return headers(vec![
                ("聚焦内容为空".to_owned(), None),
                (
                    format!("选择聚焦 {} 未选择", self.look.icon(Icon::Dot)),
                    None,
                ),
            ]);
        };
        let current = self.members().into_iter().find(|m| m.role == target.role);
        let historical = current.as_ref().is_some_and(|cur| {
            cur.epoch != target.epoch || cur.agent != target.agent || cur.session != target.session
        });
        let dot = self.look.icon(Icon::Dot);
        let mut title = format!("聚焦 {}", target.role);
        if historical {
            title.push_str(&format!(" {dot} 历史"));
        }
        if target.session_filter {
            title.push_str(&format!(" {dot} 会话筛选"));
        }
        // The session and attempt ids each keep their own line so a 56-column detail pane shows
        // them unbroken.
        let mut lines = vec![
            (title, None),
            (target.session.clone(), None),
            (
                format!("epoch {} {dot} {}", target.epoch, target.agent),
                None,
            ),
        ];
        if !target.session_filter
            && let Some(aid) = &target.attempt_id
        {
            lines.push((aid.clone(), None));
        }
        if target.removed {
            lines.push(("已移除".to_owned(), None));
        }
        let snapshot = self.run.as_ref().map(|r| &r.snapshot);
        lines.extend(
            super::statusline::focus_header_lines(
                snapshot,
                super::statusline::FocusId {
                    role: &target.role,
                    agent: &target.agent,
                    epoch: target.epoch,
                    historical,
                },
            )
            .into_iter()
            .map(|line| (line, None)),
        );
        if self.unresolved_focus(target) {
            lines.push(("当前 Attempt 未解析".to_owned(), None));
            return headers(lines);
        }
        let mut lines = headers(lines);
        match &self.focus_view {
            Some((_, Ok(view))) => {
                let groups: Vec<_> = view
                    .groups
                    .iter()
                    .enumerate()
                    .filter_map(|(gi, group)| {
                        let shown: Vec<_> = group
                            .blocks
                            .iter()
                            .enumerate()
                            .filter(|(_, b)| is_focus_display_block(b))
                            .collect();
                        (!shown.is_empty()).then_some((gi, group.attempt_id.as_deref(), shown))
                    })
                    .collect();
                let attempt_groups = groups.iter().filter(|(_, aid, _)| aid.is_some()).count();
                if groups.is_empty() {
                    if view.seek(true).is_some() {
                        lines.push((Header("更早内容未载入 · PageUp".to_owned()), None));
                    }
                    if view.seek(false).is_some() {
                        lines.push((Header("较新内容未载入 · PageDown".to_owned()), None));
                    }
                }
                let show_boundaries = target.session_filter || attempt_groups > 1;
                for (gi, aid, blocks) in groups {
                    if show_boundaries {
                        if let Some(aid) = aid {
                            lines.push((Header("Attempt 边界".to_owned()), None));
                            lines.push((Header(format!("边界 {aid}")), None));
                        } else {
                            lines.push((Header("会话交接".to_owned()), None));
                        }
                    }
                    for (bi, block) in blocks {
                        if target.session_filter {
                            lines.push((
                                Header(format!(
                                    "块 {}",
                                    block.attempt_id.as_deref().unwrap_or("无")
                                )),
                                None,
                            ));
                        }
                        lines.push((
                            Summary(viewport::Descriptor::Focus(gi, bi)),
                            self.blocks
                                .knows(&block.block_id)
                                .then(|| block.block_id.clone()),
                        ));
                    }
                }
            }
            Some((_, Err(why))) => {
                lines.push((
                    Header(format!("未能读取：{}", super::fold::visible(why))),
                    None,
                ));
            }
            None => {}
        }
        lines
    }

    #[cfg(test)]
    fn focus_rows(&self) -> Vec<(String, Owner)> {
        self.focus_items()
            .into_iter()
            .map(|(item, id)| {
                let text = match item {
                    viewport::Caption::Header(text) => text,
                    viewport::Caption::Summary(row) => row.line(self, false),
                };
                (text, id)
            })
            .collect()
    }

    /// The Focus's rows as body blocks (M4-T05 S5a, S5A1-002): a row that names a block carries its identity, marked
    /// when that block is selected, and its expansion follows the block's last row when `expand` says so; every other
    /// row is plain. In the one pane (`single_pane`) they keep their place among the prefix rows; in the detail pane
    /// they wrap like its other rows.
    fn focus_body(&self, single_pane: bool, expand: impl Fn(&str) -> bool) -> Vec<BodyBlock> {
        let rows = self.focus_items();
        let anchored = self.blocks.anchored();
        let mut last = std::collections::BTreeMap::<&str, usize>::new();
        for (i, (_, id)) in rows.iter().enumerate() {
            if let Some(id) = id.as_deref() {
                last.insert(id, i);
            }
        }
        let owned = |id: &str, text: String| {
            if single_pane {
                BodyBlock::OwnedPrefix {
                    id: id.to_owned(),
                    text,
                }
            } else {
                BodyBlock::Owned {
                    id: id.to_owned(),
                    text,
                }
            }
        };
        let mut out = Vec::new();
        let mut first = std::collections::BTreeSet::<&str>::new();
        for (i, (item, id)) in rows.iter().enumerate() {
            let marked = id.is_some() && id.as_deref() == anchored.as_deref();
            if let viewport::Caption::Summary(source) = item {
                out.push(BodyBlock::Descriptor {
                    source: *source,
                    id: id.clone(),
                    marked,
                    prefix: single_pane,
                });
            }
            match id.as_deref() {
                Some(id) => {
                    // The notice naming this block is under its first row, as in the Workspace (FIX1-Q-NOTICE,
                    // S5AF2-R-200).
                    if first.insert(id)
                        && let Some(notice) = self.blocks.notice_for(id)
                    {
                        out.push(owned(id, format!("  {notice}")));
                    }
                    if last.get(id) == Some(&i) && expand(id) {
                        // The main pane's width, or the detail pane's (56 columns, plan_frame).
                        let width = match self.pane.get() {
                            Some((_, width, _)) if single_pane && width > 0 => width,
                            _ => 56,
                        };
                        let room = blocks::Room {
                            width,
                            rows: blocks::EXPANDED_LINES,
                        };
                        out.extend(
                            self.blocks
                                .rows_in(id, room, self.look.icons)
                                .into_iter()
                                .map(|row| owned(id, row)),
                        );
                    }
                }
                None => {
                    if let viewport::Caption::Header(text) = item {
                        out.push(if single_pane {
                            BodyBlock::Prefix(Line::from(text.clone()))
                        } else {
                            BodyBlock::Notice(text.clone())
                        });
                    }
                }
            }
        }
        out
    }

    fn anchor_line(&self) -> Option<String> {
        if self.anchor_offset == 0 {
            return None;
        }
        // The identity was resolved in the folded document at the pin. It is not
        // recomputed from the snapshot watermark or from `project_id` that arrives later,
        // so an event id with an empty project id is never shown.
        let identity = self.anchor_identity.as_deref()?;
        Some(format!("锚 {identity}/{}", self.anchor_offset))
    }

    fn bump_anchor(&mut self) {
        if self.run.is_none() {
            return;
        }
        if !self.anchor_pinned {
            self.anchor_pinned = true;
            if let Some(identity) = self.run.as_ref().and_then(newest_resolved_block) {
                self.anchor_identity = Some(identity);
            }
        }
        self.anchor_offset = self.anchor_offset.saturating_add(1);
    }

    /// Run the palette's row by its registry Action. Host actions queue the existing typed
    /// request for the event loop; drawers only ask for read-only pages.
    fn apply_palette(&mut self, selected: usize) {
        self.pop_layer(Layer::Palette);
        self.palette = None;
        self.status_page = false;
        self.pop_layer(Layer::Status);
        let Some(action) = ACTIONS.get(selected).copied() else {
            return;
        };
        self.apply_action(action);
    }

    /// One action of the registry. No wildcard arm: every variant is handled here.
    fn apply_action(&mut self, action: Action) {
        if self.timeline_active()
            && matches!(
                action,
                Action::Workspace | Action::Team | Action::Focus | Action::FocusSession
            )
        {
            self.close_range();
            self.pop_layer(Layer::Body);
        }
        match action {
            Action::Timeline => self.enter_timeline(),
            Action::Workspace => {
                self.view = View::Workspace;
                self.split = false;
                self.focus_at = None;
                self.pop_layer(Layer::Focus);
                self.pop_layer(Layer::Team);
            }
            Action::Team => {
                self.view = View::Team;
                self.focus_at = None;
                self.pop_layer(Layer::Focus);
                self.push_layer(Layer::Team);
            }
            Action::Focus => {
                self.view = View::Focus;
                self.pop_layer(Layer::Team);
                if self.focus_target.is_none() {
                    self.focus_at = Some(0);
                    self.push_layer(Layer::Focus);
                } else {
                    self.focus_at = None;
                    self.pop_layer(Layer::Focus);
                    self.focus_wants = None;
                    self.request_focus_read();
                }
            }
            Action::Split => self.split = true,
            Action::Status => {
                self.status_page = true;
                self.status_scroll = 0;
                self.status_rows = Default::default();
                self.push_layer(Layer::Status);
                // The exports' usage is counted again off the draw; the page shows the last count meanwhile.
                self.usage_wanted = true;
            }
            Action::TeamSummary => self.team_collapsed = !self.team_collapsed,
            Action::BaselineDetail => {
                self.baseline_scroll = 0;
                self.push_layer(Layer::Baseline);
            }
            Action::TaskDrawer => self.open_drawer(DrawerKind::Task),
            Action::IssueDrawer => self.open_drawer(DrawerKind::Issue),
            Action::EvidenceDrawer => self.open_drawer(DrawerKind::Evidence),
            Action::FocusSession => {
                self.view = View::Focus;
                self.pop_layer(Layer::Team);
                if let Some(target) = self.focus_target.as_mut() {
                    if target.session != "无" {
                        target.session_filter = !target.session_filter;
                    }
                    self.focus_at = None;
                    self.pop_layer(Layer::Focus);
                    self.focus_view = None;
                    self.focus_wants = None;
                    self.request_focus_read();
                } else {
                    self.focus_at = Some(0);
                    self.push_layer(Layer::Focus);
                }
            }
            Action::StatuslineCycle => self.cycle_statusline(),
            Action::PaletteOpen => self.toggle_palette(),
            Action::KeybindingsEdit => self.open_keybindings(),
            Action::KeybindingsReset => self.reset_keybindings(),
            Action::ModeCycle => self.cycle_mode(),
            // The history search edits the draft: unavailable in the read-only Timeline, whose row says why
            // (T06S5-R-102).
            Action::HistorySearch if self.timeline_active() => {
                self.input_notice(timeline_view::NO_HISTORY_SEARCH)
            }
            Action::HistorySearch => self.history_search(),
            Action::AnchorNext => self.bump_anchor(),
            Action::ListSearch
                if self.block_actions_live()
                    && self.stack.last() != Some(&Layer::Drawer)
                    && self.blocks.anchored().is_some() =>
            {
                self.open_block_search()
            }
            Action::ListSearch => self.open_list_search(),
            Action::BlockExpand
            | Action::BlockFold
            | Action::BlockFullscreen
            | Action::BlockCopy
            | Action::BlockNext
            | Action::BlockPrev
            | Action::BlockRetry
                if !self.block_actions_live() => {}
            Action::BlockExpand => self.open_block(),
            Action::BlockFold => self.blocks.fold(),
            Action::BlockFullscreen => self.full_block(),
            Action::BlockCopy => self.blocks.copy(),
            Action::BlockNext => self.blocks.next_match(true),
            Action::BlockPrev => self.blocks.next_match(false),
            Action::BlockRetry => self.blocks.retry(),
            Action::Resume => {
                let id = self.open_exchange("/resume");
                self.open_resume(&id);
            }
            Action::Reconnect => self.reconnect_pending = true,
            Action::Help => {
                let id = self.open_exchange("/help");
                self.information(&id, "/help");
            }
            Action::FocusNext => self.next_focus(),
        }
    }

    fn apply_statusline_command(&mut self, id: &str, command: &str) {
        let rest = command
            .strip_prefix("/statusline")
            .unwrap_or_default()
            .trim();
        let mut tokens = rest.split_whitespace();
        let Some(level) = tokens.next() else {
            self.outcome(
                id,
                Outcome::error(
                    "statusline 参数无效",
                    "statusline 拒绝：需要 minimal、standard 或 custom。",
                ),
            );
            return;
        };
        let extra: Vec<String> = tokens
            .flat_map(|t| t.split(','))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if level != "custom" && !extra.is_empty() {
            self.outcome(
                id,
                Outcome::error(
                    "statusline 参数无效",
                    format!("statusline 拒绝：{level} 不接受字段列表。"),
                ),
            );
            return;
        }
        let fields_to_check = if level == "custom" && !extra.is_empty() {
            extra.clone()
        } else {
            self.statusline_fields.clone()
        };
        if let Err(err) = hoh_core::config::validate_statusline(level, Some(&fields_to_check)) {
            self.outcome(
                id,
                Outcome::error("statusline 参数无效", format!("statusline 拒绝：{err}")),
            );
            return;
        }
        let persist_fields = (level == "custom" && !extra.is_empty()).then_some(extra.as_slice());
        let saved = self.root.as_ref().map(|root| {
            hoh_core::config::ui_save::update_statusline::<String>(root, level, persist_fields)
        });
        let warning = match saved {
            Some(result) => match self.statusline_saved(result) {
                Ok(warning) => warning,
                Err(err) => {
                    self.outcome(
                        id,
                        Outcome::error("无法保存状态行配置", format!("statusline 拒绝：{err}")),
                    );
                    return;
                }
            },
            None => {
                self.statusline = level.to_owned();
                if let Some(new_fields) = persist_fields {
                    self.statusline_fields = new_fields.to_vec();
                }
                None
            }
        };
        self.outcome(
            id,
            Outcome::answer(warning.map_or_else(
                || format!("状态行已切换：{level}"),
                |w| format!("状态行已切换：{level}；{w}"),
            )),
        );
    }

    fn cycle_statusline(&mut self) {
        let next = match self.statusline.as_str() {
            "minimal" => "standard",
            "standard" => "custom",
            _ => "minimal",
        };
        if let Err(err) = hoh_core::config::validate_statusline(next, Some(&self.statusline_fields))
        {
            self.note(format!("statusline 拒绝：{err}"));
            return;
        }
        let saved = self
            .root
            .as_ref()
            .map(|root| hoh_core::config::ui_save::update_statusline::<String>(root, next, None));
        let warning = match saved {
            Some(result) => match self.statusline_saved(result) {
                Ok(warning) => warning,
                Err(err) => {
                    self.note(format!("无法保存状态行配置：{err}"));
                    return;
                }
            },
            None => {
                self.statusline = next.to_owned();
                None
            }
        };
        self.note(warning.map_or_else(
            || format!("状态行已切换：{next}"),
            |w| format!("状态行已切换：{next}；{w}"),
        ));
    }

    /// The result of a statusline save through `ui_save`: a committed save (a failed directory fsync included, which
    /// is said as a warning and never retried) sets the in-memory statusline from its outcome (T08S1-R-204).
    pub(super) fn statusline_saved(
        &mut self,
        result: Result<
            hoh_core::config::ui_save::SaveOutcome,
            hoh_core::config::ui_save::UiSaveError<String>,
        >,
    ) -> Result<Option<String>, String> {
        let (outcome, warning) = match result {
            Ok(outcome) => (outcome, None),
            Err(hoh_core::config::ui_save::UiSaveError::CommittedDirSyncFailed {
                outcome,
                source,
            }) => (*outcome, Some(format!("目录 fsync 失败：{source}"))),
            Err(err) => return Err(err.to_string()),
        };
        self.statusline = outcome.config.ui.statusline;
        self.statusline_fields = outcome.config.ui.statusline_fields;
        Ok(warning)
    }

    /// Open `kind`'s drawer over the body and ask the event loop for its first page. Without an
    /// attached Run there is nothing to read: the drawer says so.
    fn open_drawer(&mut self, kind: DrawerKind) {
        let run_id = self.run.as_ref().map(|run| run.run_id.clone());
        let read = DrawerRead {
            run_id: run_id.clone().unwrap_or_default(),
            kind,
        };
        self.drawer = Some(Drawer {
            read: read.clone(),
            page: run_id.is_none().then(|| Err("没有附着的 Run".to_owned())),
            scroll: 0,
        });
        self.pending_drawer_read = run_id.is_some().then_some(read);
        self.push_layer(Layer::Drawer);
    }

    /// The drawer read owed after this frame, taken once.
    pub fn take_pending_drawer_read(&mut self) -> Option<DrawerRead> {
        self.pending_drawer_read.take()
    }

    /// The host's answer to `read`. Ignored when that drawer was closed or another one opened.
    pub fn apply_drawer_page(&mut self, read: &DrawerRead, page: Result<Value, String>) {
        if let Some(drawer) = self.drawer.as_mut()
            && &drawer.read == read
        {
            drawer.page = Some(page);
        }
    }

    fn palette_key(&mut self, key: KeyEvent) -> Option<Exit> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let selected = self.palette.unwrap_or(0);
        match key.code {
            KeyCode::Up => self.palette = Some(selected.saturating_sub(1)),
            KeyCode::Down => {
                self.palette = Some((selected + 1).min(ACTIONS.len().saturating_sub(1)));
            }
            KeyCode::Enter => {
                self.palette = None;
                self.apply_palette(selected);
            }
            KeyCode::Esc => {
                self.palette = None;
                self.pop_layer(Layer::Palette);
            }
            KeyCode::Char('c') if ctrl => {
                self.palette = None;
                self.pop_layer(Layer::Palette);
                self.ctrl_c();
            }
            _ => {}
        }
        None
    }

    fn ctrl_c(&mut self) {
        // The read-only Timeline's Ctrl+C only offers to leave, as with an empty draft: the hidden draft and the guard
        // stay (DC-T06S5-RO I1, T06S5-R-102).
        if self.timeline_active() {
            self.menu = Some(0);
            self.push_layer(Layer::Detach);
            return;
        }
        self.guard_step(guard::Input::CtrlC {
            draft_empty: self.editor.is_empty(),
        });
        if self.editor.is_empty() {
            self.menu = Some(0);
            self.push_layer(Layer::Detach);
        } else {
            self.editor.clear();
            self.browsing = None;
            self.slash = None;
            self.pop_layer(Layer::Slash);
        }
    }

    fn focus_key(&mut self, key: KeyEvent) -> Option<Exit> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let selected = self.focus_at.unwrap_or(0);
        let last = self.focus_members().len().saturating_sub(1);
        match key.code {
            KeyCode::Up => self.focus_at = Some(selected.saturating_sub(1)),
            KeyCode::Down => self.focus_at = Some((selected + 1).min(last)),
            KeyCode::Enter => {
                if let Some(member) = self.focus_members().get(selected).cloned() {
                    self.pin_focus(member);
                }
                self.focus_at = None;
                self.pop_layer(Layer::Focus);
                self.pop_layer(Layer::Team);
            }
            KeyCode::Esc => {
                self.focus_at = None;
                self.focus_target = None;
                self.focus_view = None;
                self.pending_focus_read = None;
                self.pop_layer(Layer::Focus);
                self.view = View::Team;
                self.push_layer(Layer::Team);
            }
            KeyCode::Char('c') if ctrl => {
                self.focus_at = None;
                self.pop_layer(Layer::Focus);
                self.ctrl_c();
            }

            _ => {}
        }
        None
    }

    /// Keys of the team list. False when the key belongs to the editor.
    fn team_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let last = self.members().len().saturating_sub(1);
        match key.code {
            KeyCode::Up => self.team_at = self.team_at.saturating_sub(1),
            KeyCode::Down => self.team_at = (self.team_at + 1).min(last),
            KeyCode::Enter => self.choose_member(),
            KeyCode::Esc => {
                self.view = View::Workspace;
                self.split = false;
                self.focus_at = None;
                self.pop_layer(Layer::Focus);
                self.pop_layer(Layer::Team);
            }
            KeyCode::Char('c') if ctrl => self.ctrl_c(),

            _ => return false,
        }
        true
    }

    fn choose_member(&mut self) {
        let members = self.members();
        let Some(member) = members.get(self.team_at).cloned() else {
            return;
        };
        let shared = members
            .iter()
            .filter(|other| other.agent == member.agent && other.agent != "未绑定")
            .count();
        self.focus_agent = Some(member.agent.clone());
        self.view = View::Focus;
        if shared > 1 {
            self.focus_target = None;
            self.focus_view = None;
            self.pending_focus_read = None;
            self.focus_at = Some(0);
            self.push_layer(Layer::Focus);
        } else {
            self.pin_focus(member);
            self.focus_at = None;
            self.pop_layer(Layer::Focus);
            self.pop_layer(Layer::Team);
        }
    }

    fn status_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.status_page = false;
                self.pop_layer(Layer::Status);
            }
            KeyCode::Down | KeyCode::Up => {
                let first = self.status_rows.take_first(self.status_scroll);
                self.status_scroll = if key.code == KeyCode::Down {
                    self.status_rows.down_from(first)
                } else {
                    first.saturating_sub(1)
                };
            }
            KeyCode::Char('c') if ctrl => {
                self.status_page = false;
                self.pop_layer(Layer::Status);
                self.ctrl_c();
            }

            _ => {}
        }
    }

    /// Input rows, oldest first. Order is the last committed seq of each id. The layout cuts them.
    fn input_count(&self) -> usize {
        let Some(run) = &self.run else {
            return 0;
        };
        run.folded.inputs.len()
            + usize::from(
                run.input_paging.next_cursor.is_some()
                    || run.input_paging.in_flight
                    || run.folded.evicted_inputs > 0,
            )
    }

    fn input_line(&self, i: usize) -> String {
        #[cfg(test)]
        {
            let [a, b] = self.formatted.get();
            self.formatted.set([a + 1, b]);
        }
        let Some(run) = &self.run else {
            return String::new();
        };
        if let Some(id) = run.folded.input_at(i) {
            let mut line = run.folded.inputs[id].line_in(id, self.look.icons);
            if run.folded.needs_base(id) {
                line.push_str(" 更早状态载入中");
            }
            return line;
        }
        let count = run.folded.inputs.len();
        let evicted = run.folded.evicted_inputs;
        let more = run.input_paging.next_cursor.is_some() || run.input_paging.in_flight;
        if more && evicted > 0 {
            format!("输入历史缓存 {count} 条（已淘汰更早 {evicted} 条，保留最新；PageUp 续页）")
        } else if more {
            format!("输入历史已加载 {count} 条（PageUp 加载更多）")
        } else {
            format!("输入历史缓存已达上限 {count} 条（已淘汰更早 {evicted} 条，保留最新）")
        }
    }

    #[cfg(test)]
    fn input_texts(&self) -> Vec<String> {
        (0..self.input_count())
            .map(|i| self.input_line(i))
            .collect()
    }

    /// Unanswered rows for [`BodyBlock::Questions`]. Same text the Plan choice used to draw in
    /// the body: the question, each choice, then the key hint. The selected choice is drawn in the
    /// look's selected style after its `>` (ADR-041 decision 80). An empty list leaves the exchange
    /// reservation unchanged.
    fn question_lines(&self) -> Vec<Line<'static>> {
        let Some(run) = &self.run else {
            return Vec::new();
        };
        let mut lines = Vec::new();
        for question in run.snapshot["projection"]["questions"]
            .as_array()
            .into_iter()
            .flatten()
        {
            lines.push(Line::from(format!(
                "问题：{}",
                question["text"].as_str().unwrap_or_default()
            )));
            for choice in question["choices"].as_array().into_iter().flatten() {
                let selected = self.question_choice.as_ref().is_some_and(|(id, chosen)| {
                    question["question_id"] == *id && choice["choice_id"] == *chosen
                });
                lines.push(selected_line(
                    format!(
                        "{} {}",
                        if selected { ">" } else { " " },
                        choice["label"].as_str().unwrap_or_default()
                    ),
                    selected,
                    self.look,
                ));
            }
        }
        if !lines.is_empty() {
            let (dot, ud) = (self.look.icon(Icon::Dot), self.look.icon(Icon::UpDown));
            lines.push(Line::from(format!(
                "{} 选择答复 {dot} {ud} 选项 {dot} Enter 确认 {dot} Esc 返回输入",
                self.key_hint(Action::FocusNext, crate::keymap::Scope::Dialog)
            )));
        }
        lines
    }

    /// The attached Run's decision rows with their basis and effects (C2, CR-051), from the
    /// committed events folded so far.
    fn decision_lines(&self, seqs: &[i64], unloaded: bool, later: bool) -> Vec<String> {
        #[cfg(test)]
        {
            let [a, b] = self.formatted.get();
            self.formatted.set([a, b + 1]);
        }
        let Some(run) = &self.run else {
            return Vec::new();
        };
        let icons = self.look.icons;
        let facts = seqs.iter().filter_map(|&seq| {
            run.folded
                .seqs
                .get(&seq)?
                .decision
                .as_ref()
                .map(|d| (seq, d))
        });
        let rows = super::decisions::rows_in(facts.clone(), icons);
        let mut out = Vec::new();
        for row in &rows {
            let mut lines = super::decisions::lines_in(row, icons);
            // An absent field on the decision event itself is still unknown.
            // Only a missing *source* outside the loaded window is unloaded.
            if later
                && row.effects.is_empty()
                && row.note.is_none()
                && let Some(line) = lines.last_mut()
            {
                *line = "  影响 未载入".into();
            }
            out.extend(lines);
        }
        if unloaded {
            let mut named = rows
                .iter()
                .map(|r| r.decision_id.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            for (_, fact) in facts {
                if !fact.kind.starts_with("decision.")
                    && let Some(id) = fact.payload["decision_id"].as_str()
                    && named.insert(id)
                {
                    out.push(format!("决策 {} 依据 未载入", super::fold::visible(id)));
                }
            }
        }
        out
    }

    /// Typed blocks for the main pane. Run, anchor, focus and drawer rows are prefixes. The
    /// latest unsettled exchange is one block of its own text, not a pair of message indexes.
    fn frame_blocks(&self, with_focus: bool) -> Vec<BodyBlock> {
        if self.timeline_active() {
            return self.timeline_blocks();
        }
        // The content blocks' windows fit the pane laid out now (DC-T05S5A-FIX1 rule 4); before any, a default.
        let (width, height) = match self.pane.get() {
            Some((_, width, height)) if width > 0 && height > 0 => (width, height),
            _ => (usize::MAX / 4, blocks::EXPANDED_LINES + 2),
        };
        // A fullscreen content block is the whole pane (M4-T05 S5a).
        let full = blocks::Room {
            width,
            rows: height.saturating_sub(usize::from(self.focus_visible)),
        };
        if let Some((id, rows)) = self.blocks.fullscreen_rows(full, self.look.icons) {
            let mut blocks: Vec<BodyBlock> = rows
                .into_iter()
                .map(|text| BodyBlock::Owned {
                    id: id.clone(),
                    text,
                })
                .collect();
            if self.focus_visible {
                blocks.push(BodyBlock::Pinned(format!("> 焦点 {}", self.active_scope())));
            }
            return blocks;
        }
        let mut blocks = Vec::new();
        if self.run.is_none() {
            if self.runs.is_empty() {
                blocks.push(BodyBlock::Prefix(Line::from(
                    "还没有 Run：输入目标并回车新建一个。",
                )));
            }
            // Drawers join this prefix. This slice has none.
            blocks.extend(
                self.runs
                    .iter()
                    .map(|run| BodyBlock::Prefix(run.spans(self.look))),
            );
        }
        if let Some(anchor) = self.anchor_line() {
            blocks.push(BodyBlock::Prefix(Line::from(anchor)));
        }
        if with_focus && self.view == View::Focus {
            // A block the transcript below also shows expands after its last row there, once in the pane.
            let own = self.own_texts();
            let in_transcript: std::collections::BTreeSet<&str> =
                self.transcript_blocks(&own).collect();
            blocks.extend(self.focus_body(true, |id| !in_transcript.contains(id)));
        }
        blocks.push(BodyBlock::Input);
        let questions = self.question_lines();
        if !questions.is_empty() {
            blocks.push(BodyBlock::Questions(questions));
        }
        blocks.push(BodyBlock::History);
        if let Some(exchange) = self.pinned_exchange() {
            blocks.push(BodyBlock::Exchange {
                id: self.pinned_block().map(str::to_owned),
                user: exchange.user.clone(),
                answer: exchange.answer.clone(),
                error_title: exchange.error_title.clone(),
                error: exchange.error.clone(),
            });
        }
        // Not a user block: the pending submission has no `你：` before its 202 (M4T02S4-202).
        if self.submit_is_in_flight() {
            blocks.push(BodyBlock::Pinned(format!(
                "提交中{}",
                self.look.icon(Icon::Ellipsis)
            )));
        }
        if let Some(notice) = &self.unplaced_block_notice {
            blocks.push(BodyBlock::Pinned(notice.clone()));
        }
        if let Some(refusal) = self.refusal.as_ref().or(self.input_hint.as_ref()) {
            blocks.push(BodyBlock::Pinned(refusal.clone()));
        }
        if self.focus_visible {
            blocks.push(BodyBlock::Pinned(format!("> 焦点 {}", self.active_scope())));
        }
        blocks
    }

    /// Resolve the same indexed rows for the block-level test assertions.
    #[cfg(test)]
    fn body_blocks(&self, with_focus: bool) -> Vec<BodyBlock> {
        let mut out = Vec::new();
        for block in self.frame_blocks(with_focus) {
            if let BodyBlock::Descriptor {
                source,
                id,
                marked,
                prefix,
            } = block
            {
                let text = source.line(self, marked);
                out.push(match (id, prefix) {
                    (Some(id), true) => BodyBlock::OwnedPrefix { id, text },
                    (Some(id), false) => BodyBlock::Owned { id, text },
                    (None, true) => BodyBlock::Prefix(Line::from(text)),
                    (None, false) => BodyBlock::Notice(text),
                });
            } else if matches!(block, BodyBlock::History) {
                let (_, width, height) = self
                    .pane
                    .get()
                    .filter(|(_, w, h)| *w > 0 && *h > 0)
                    .unwrap_or((false, usize::MAX / 4, blocks::EXPANDED_LINES + 2));
                out.extend(self.history_index(width, height).test_blocks(self));
            } else {
                out.push(block);
            }
        }
        out
    }

    /// The main pane through the one body layout. `body_scroll` is rows above the tail.
    fn pane_lines(&self, with_focus: bool, width: usize, height: usize) -> Laid {
        self.pane.set(Some((with_focus, width, height)));
        #[cfg(test)]
        self.formatted.set([0, 0]);
        let (scroll_from_end, scroll_doc) = if self.timeline_active() {
            self.timeline_window()
        } else {
            (self.body_scroll, self.scroll_doc)
        };
        let mut blocks = self.frame_blocks(with_focus);
        let heading = if self.timeline_active() && height > 0 {
            self.range_heading(width, &mut blocks)
        } else {
            None
        };
        layout_body(
            self,
            true,
            blocks,
            BodyWindow {
                heading,
                width,
                height,
                scroll_from_end,
                scroll_doc,
                icons: self.look.icons,
            },
        )
    }

    /// The body rectangle and its lines, once. Compact uses the full frame width. Standard splits
    /// columns from that same rectangle, so the scroll bound cannot use a different width.
    fn plan_frame(&self, area: Rect) -> FrameBody {
        // Only the pane that this frame has beside the list leaves its room (W4).
        self.focus_room.set(None);
        if area.width < 2 || area.height < 2 {
            let laid = self.pane_lines(true, usize::from(area.width), 0);
            return FrameBody {
                class: FrameClass::Tiny,
                lines: laid.lines,
                main: area,
                cover: area,
                extras: Vec::new(),
                scroll_max: laid.scroll_max,
                doc_len: laid.doc_len,
                page: laid.page,
                // paint_tiny paints no body row.
                hits: Vec::new(),
                covered_by: None,
                search_row: None,
                top: area,
                band: Rect::default(),
                band_lines: Vec::new(),
                editor: Rect::default(),
                status_bar: Rect::default(),
                status: Rect::default(),
                status_lines: Vec::new(),
                status_omitted: Vec::new(),
                reveal: laid.reveal,
            };
        }
        if area.width < 80 || area.height < 12 {
            let body = Rect {
                x: area.x,
                y: area.y.saturating_add(1),
                width: area.width,
                height: area.height.saturating_sub(3),
            };
            let laid = self.pane_lines(true, usize::from(body.width), usize::from(body.height));
            let top = Rect {
                x: area.x,
                y: area.y,
                width: area.width,
                height: 1,
            };
            let status = if area.height >= 2 {
                Rect {
                    x: area.x,
                    y: area.bottom().saturating_sub(1),
                    width: area.width,
                    height: 1,
                }
            } else {
                Rect::default()
            };
            let editor = if area.height >= 3 {
                Rect {
                    x: area.x,
                    y: area.bottom().saturating_sub(2),
                    width: area.width,
                    height: 1,
                }
            } else {
                Rect::default()
            };
            // The cover is the top bar plus the body. The editor row stays outside it (M4A-205).
            let cover = if editor.height > 0 {
                Rect {
                    x: area.x,
                    y: area.y,
                    width: area.width,
                    height: editor.y.saturating_sub(area.y),
                }
            } else {
                area
            };
            return FrameBody {
                class: FrameClass::Compact,
                lines: laid.lines,
                main: body,
                cover,
                extras: Vec::new(),
                scroll_max: laid.scroll_max,
                doc_len: laid.doc_len,
                page: laid.page,
                hits: hit_rows(body, &laid.owners),
                covered_by: None,
                search_row: (editor.height > 0).then_some(editor),
                top,
                band: Rect::default(),
                band_lines: Vec::new(),
                editor,
                status_bar: Rect::default(),
                status,
                status_lines: Vec::new(),
                status_omitted: Vec::new(),
                reveal: laid.reveal,
            };
        }
        // The team summary takes rows only on a frame of at least TEAM_BAND_MIN_ROWS: a shorter
        // standard frame keeps every body row for the transcript (decisions 8, 12, 22).
        let band_lines = if area.height >= TEAM_BAND_MIN_ROWS {
            self.team_band_lines()
        } else {
            Vec::new()
        };
        let has_progress = self
            .run
            .as_ref()
            .is_some_and(|r| r.snapshot["projection"]["progress"].is_object());
        let (status_lines, status_omitted) = if self.picker.is_some() || !has_progress {
            (Vec::new(), Vec::new())
        } else {
            self.render_statusline_rows(usize::from(area.width))
        };
        let [top, band, body, status_bar, editor, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(u16::try_from(band_lines.len()).unwrap_or(0)),
            Constraint::Min(0),
            Constraint::Length(u16::try_from(status_lines.len()).unwrap_or(0)),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let (_, panes) = columns(
            area.width,
            self.split,
            matches!(self.view, View::Team | View::Focus),
        );
        // The detail pane is wide enough for a session id (`world-<uuid>-<role>`).
        let areas: Vec<Rect> = match panes {
            1 => vec![body],
            2 => Layout::horizontal([Constraint::Min(0), Constraint::Length(56)])
                .split(body)
                .to_vec(),
            _ => Layout::horizontal([
                Constraint::Min(0),
                Constraint::Length(56),
                Constraint::Length(8),
            ])
            .split(body)
            .to_vec(),
        };
        let main = areas[0];
        let mut laid = self.pane_lines(
            panes == 1,
            usize::from(main.width),
            usize::from(main.height),
        );
        let mut extras = Vec::new();
        let mut hits = hit_rows(main, &laid.owners);
        if let Some(detail) = areas.get(1).copied() {
            // The Focus's rows name their blocks here too (M4-T05 S5a): the same routing rows act on them.
            let focus = self.focus_body(false, |_| true);
            let detail_lines = layout_body(
                self,
                false,
                focus,
                BodyWindow {
                    heading: None,
                    width: usize::from(detail.width),
                    height: usize::from(detail.height),
                    scroll_from_end: self.focus_scroll,
                    scroll_doc: usize::MAX,
                    icons: self.look.icons,
                },
            );
            self.focus_room
                .set(Some((detail_lines.page.max(1), detail_lines.scroll_max)));
            laid.reveal.body = detail_lines.reveal.body.or(laid.reveal.body);
            hits.extend(hit_rows(detail, &detail_lines.owners));
            extras.push((detail, detail_lines.lines));
        }
        if let Some(third) = areas.get(2).copied() {
            let column = vec![BodyBlock::Notice("第三列".to_owned())];
            let third_lines = layout_body(
                self,
                false,
                column,
                BodyWindow {
                    heading: None,
                    width: usize::from(third.width),
                    height: usize::from(third.height),
                    scroll_from_end: 0,
                    scroll_doc: 0,
                    icons: self.look.icons,
                },
            );
            extras.push((third, third_lines.lines));
        }
        FrameBody {
            class: FrameClass::Standard,
            lines: laid.lines,
            main,
            cover: body,
            extras,
            scroll_max: laid.scroll_max,
            doc_len: laid.doc_len,
            page: laid.page,
            hits,
            covered_by: None,
            search_row: Some(status),
            top,
            band,
            band_lines,
            editor,
            status_bar,
            status,
            status_lines,
            status_omitted,
            reveal: laid.reveal,
        }
    }

    fn pin_draw_now(&self, explicit: Option<u64>) -> DrawNowGuard<'_> {
        let previous = self.draw_now.get();
        let pinned = explicit
            .or(previous)
            .unwrap_or_else(super::statusline::now_epoch_secs);
        self.draw_now.set(Some(pinned));
        DrawNowGuard {
            slot: &self.draw_now,
            previous,
        }
    }

    /// Render one frame with the caller-captured draw instant so the real draw and
    /// `HOH_DEBUG_TUI_FRAME`'s `TestBackend` redraw cannot straddle a second boundary (FLAKE-26).
    pub(super) fn draw_at(&self, frame: &mut Frame, now_epoch_secs: u64) {
        let _pin = self.pin_draw_now(Some(now_epoch_secs));
        self.draw(frame);
    }

    pub fn draw(&self, frame: &mut Frame) {
        self.layout(frame);
    }

    /// Classify the frame, lay the body out once, then paint that result.
    fn layout(&self, frame: &mut Frame) {
        let _pin = self.pin_draw_now(None);
        let area = frame.area();
        self.drawn.set((area.width, area.height));
        let mut planned = self.plan_frame(area);
        planned.reveal.noticed = self.blocks.notice_named().map(str::to_owned);
        *self.frame_body.borrow_mut() = planned;
        let class = self.frame_body.borrow().class;
        match class {
            FrameClass::Tiny => self.paint_tiny(frame),
            FrameClass::Compact => self.paint_compact(frame),
            FrameClass::Standard => self.paint_standard(frame),
        }
        self.note_painted();
    }

    /// The top bar's and the status line's word for the connection (M4-T05 S5a-2).
    fn host_state(&self) -> &'static str {
        if self.auth.is_some() {
            "认证失效"
        } else {
            "已连接"
        }
    }

    fn paint_standard(&self, frame: &mut Frame) {
        let planned = self.frame_body.borrow().clone();
        let look = self.look;
        let bar = look.bar();
        let (sep, dot, ud) = (
            look.icon(Icon::Bar),
            look.icon(Icon::Dot),
            look.icon(Icon::UpDown),
        );
        // Timeline is not a detail pane (main): only Team and Focus open one. The bar glyph comes
        // from the icon set (S2). The Run label goes through the status presentation.
        let layout = if planned.top.width >= 80 {
            let (label, _) = columns(
                planned.top.width,
                self.split,
                matches!(self.view, View::Team | View::Focus),
            );
            format!("布局 {label} {sep}")
        } else {
            String::new()
        };
        let mut head = vec![Span::raw(format!(
            "{layout} HoH {sep} {} {sep} 模式 {} {sep} run ",
            self.project,
            self.mode_label()
        ))];
        // The Run's label through the status presentation (`run R BLOCKED [#]`, ADR-041 decision 80).
        match &self.run {
            Some(run) => {
                head.push(Span::raw(format!("{} ", run.run_id)));
                head.extend(look.token(&run.label));
            }
            None => head.push(Span::raw("无")),
        }
        head.push(Span::raw(format!(
            " {sep} baseline {} {sep} host ",
            self.baseline()
        )));
        if self.auth.is_some() {
            head.extend(look.status(Status::Stale, self.host_state()));
        } else {
            head.push(Span::raw(self.host_state()));
        }
        head.push(Span::raw(" "));
        canvas::lines(frame, planned.top, &[Line::from(head)], bar);
        if planned.band.height > 0 {
            // One row per line, clipped at the band's width like the top bar: no second layout.
            let rows: Vec<Line> = planned
                .band_lines
                .iter()
                .map(|row| Line::from(row.clone()))
                .collect();
            canvas::lines(frame, planned.band, &rows, Default::default());
        }
        // Lines are already wrapped or cut to the pane width. A second wrap would clip the tail.
        canvas::lines(frame, planned.main, &planned.lines, Default::default());
        for (area, lines) in &planned.extras {
            canvas::lines(frame, *area, lines, Default::default());
        }
        let prompt = "> ";
        let room = usize::from(planned.editor.width).saturating_sub(text_width(prompt));
        let (visible, column) = self.editor.view(room);
        // Two spans: the canvas splits each into graphemes on its own, so the text's first character never joins the
        // prompt's space (a halfwidth sound mark would, three cells wide; M1T08R-38).
        canvas::line(
            frame,
            planned.editor,
            Line::from(vec![Span::raw(prompt), Span::raw(visible)]),
        );
        // Main's timeline-aware words; the ↑↓ and · glyphs go through the icon set (S2), so auto
        // still draws the same characters and ascii draws `Up/Down` and `-`.
        let navigation_hint = if self.timeline_active() {
            format!(
                "{ud} 选择 {dot} Esc 工作区 {dot} {} 命令面板",
                self.key_hint(Action::PaletteOpen, crate::keymap::Scope::List)
            )
        } else {
            format!(
                "Enter 发送 {dot} {ud} 历史 {dot} {} 搜索",
                self.key_hint(Action::HistorySearch, crate::keymap::Scope::Editor)
            )
        };
        let ctrl_c_hint = if self.timeline_active() {
            "Ctrl+C 脱离/退出"
        } else {
            "Ctrl+C 清空/退出"
        };
        let line = match (&self.picker, &self.run) {
            (Some(picker), _) => Line::from(format!(
                " 选择 Run {sep} {ud} 选择 {dot} Enter 附着 {dot} Esc {}",
                if picker.leaves { "脱离" } else { "返回" }
            )),
            (None, Some(run)) => {
                let (prefix, count) = self.transcript.status_count();
                let mut spans = vec![Span::raw(format!(
                    " {} {sep} {prefix}事件 {count} {dot} #{}",
                    self.mode(),
                    run.last
                ))];
                // The link's stale and the degraded tracking are the bar's own facts of STALE and DEGRADED, drawn
                // through the status presentation (`stale [~]`, `跟踪降级 1 [-]`, ADR-041 decision 80).
                if self.auth.is_some() || run.stale {
                    spans.push(Span::raw(format!(" {dot} ")));
                    let word = if self.auth.is_some() {
                        "认证失效 stale"
                    } else if run.catching_up {
                        "载入中"
                    } else {
                        "stale"
                    };
                    spans.extend(look.status(Status::Stale, word));
                }
                if !run.degraded.is_empty() {
                    spans.push(Span::raw(format!(" {dot} ")));
                    spans.extend(look.status(
                        Status::Degraded,
                        &format!("跟踪降级 {}", run.degraded.len()),
                    ));
                }
                // What holds its attempts' termination proofs (DC-FLAKE35).
                let held = match run.held.values().map(|(count, _)| count).sum::<usize>() {
                    0 => String::new(),
                    waiting => format!(" {dot} 证明等待 {waiting}"),
                };
                if let Some(upto) = self.transcript.synced {
                    spans.push(Span::raw(format!(" {dot} 已跟到 {upto}")));
                }
                spans.push(Span::raw(format!(
                    "{held} {sep} {navigation_hint} {dot} {ctrl_c_hint}"
                )));
                Line::from(spans)
            }
            (None, None) => {
                let mut spans = vec![Span::raw(format!(" {} {sep} host ", self.mode()))];
                if self.auth.is_some() {
                    spans.extend(
                        look.status(Status::Stale, &format!("{} stale", self.host_state())),
                    );
                } else {
                    spans.push(Span::raw(self.host_state()));
                }
                spans.push(Span::raw(format!(
                    " {sep} {navigation_hint} {dot} {ctrl_c_hint}"
                )));
                Line::from(spans)
            }
        };
        if planned.status_bar.height > 0 {
            let fact_rows: Vec<Line> = planned
                .status_lines
                .iter()
                .map(|row| Line::from(row.clone()))
                .collect();
            canvas::lines(frame, planned.status_bar, &fact_rows, bar);
        }
        canvas::lines(frame, planned.status, &[line], bar);
        self.cover(frame, planned.cover);
        if !self.covers() {
            let x = planned
                .editor
                .x
                .saturating_add(u16::try_from(text_width(prompt) + column).unwrap_or(u16::MAX));
            frame.set_cursor_position((
                x.min(planned.editor.right().saturating_sub(1)),
                planned.editor.y,
            ));
        }
    }

    /// Width under 80 or height under 12 (AC-011-04). The body is the frame [`Self::plan_frame`]
    /// stored. The editor row stays, and the menu is drawn over the whole frame.
    fn paint_compact(&self, frame: &mut Frame) {
        let planned = self.frame_body.borrow().clone();
        if planned.main.width > 0 && planned.main.height > 0 {
            canvas::lines(frame, planned.main, &planned.lines, Default::default());
        }
        if planned.top.height > 0 {
            canvas::line(frame, planned.top, "窗口过小");
        }
        if planned.status.height > 0 {
            canvas::line(frame, planned.status, "输入 / Ctrl+C退出");
        }
        let prompt = "> ";
        let room = usize::from(planned.editor.width).saturating_sub(text_width(prompt));
        let (visible, column) = self.editor.view(room);
        if planned.editor.height > 0 {
            canvas::line(
                frame,
                planned.editor,
                Line::from(vec![Span::raw(prompt), Span::raw(visible)]),
            );
        }
        self.cover(frame, planned.cover);
        if !self.covers() {
            if planned.editor.height > 0 {
                let x = planned
                    .editor
                    .x
                    .saturating_add(u16::try_from(text_width(prompt) + column).unwrap_or(u16::MAX));
                frame.set_cursor_position((
                    x.min(planned.editor.right().saturating_sub(1)),
                    planned.editor.y,
                ));
            } else {
                frame.set_cursor_position((planned.cover.x, planned.cover.y));
            }
        }
    }

    /// One ASCII cell. A diagnosis layer replaces `!` with one character. The overlay is not drawn
    /// here: a cursor outside this cell panics. [`Self::plan_frame`] already laid the body out.
    fn paint_tiny(&self, frame: &mut Frame) {
        let area = frame.area();
        let ch = if self.stack.contains(&Layer::Diagnosis) {
            self.diagnosis()
                .chars()
                .nth(self.diag_scroll)
                .unwrap_or(' ')
        } else {
            '!'
        };
        let cell = Rect {
            x: area.x,
            y: area.y,
            width: 1.min(area.width),
            height: 1.min(area.height),
        };
        canvas::line(frame, cell, ch.to_string());
        frame.set_cursor_position((cell.x, cell.y));
    }

    /// True when the editor cursor must stay off the input row. Slash, search and settings keep
    /// it: the first two are typed in the editor, and settings draws no cursor of its own.
    fn covers(&self) -> bool {
        self.stack.iter().any(|layer| {
            matches!(
                layer,
                Layer::Body
                    | Layer::Keybindings
                    | Layer::ListSearch
                    | Layer::TimelineRange
                    | Layer::Team
                    | Layer::Focus
                    | Layer::RunPicker
                    | Layer::Palette
                    | Layer::Status
                    | Layer::Target
                    | Layer::Detach
                    | Layer::Diagnosis
                    | Layer::Baseline
                    | Layer::Drawer
            )
        })
    }

    /// The search layer's own row: the status line on a standard frame, the editor row when compact.
    /// A 1×1 frame has no row, so this draws nothing there.
    fn draw_search(&self, frame: &mut Frame) {
        let rect = self.frame_body.borrow().search_row;
        let Some(rect) = rect else {
            return;
        };
        let Some(search) = &self.search else {
            return;
        };
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        let (sep, dot) = (self.look.icon(Icon::Bar), self.look.icon(Icon::Dot));
        let line = format!(
            " 反向搜索：{}{} {sep} Enter 选定 {dot} Esc 取消 {dot} {} 更早",
            search.query,
            if search.found.is_none() && !search.query.is_empty() {
                "（无匹配）"
            } else {
                ""
            },
            self.key_hint(Action::HistorySearch, crate::keymap::Scope::Editor)
        );
        canvas::line(frame, rect, line);
    }

    /// Popups over `body`, bottom to top. [`Self::dispatch_top`] reads keys from the same stack. The top-most layer
    /// painted over `body` is the frame's `covered_by`: the hit map gives it every click inside `body` (M4-T07 S3c).
    fn cover(&self, frame: &mut Frame, body: Rect) {
        let look = self.look;
        let (dot, ud) = (look.icon(Icon::Dot), look.icon(Icon::UpDown));
        let mut covered_by = None;
        for layer in &self.stack {
            // Drawing side of DC-T06S5-RO I3 (T06S5-R-200, R-204): while the read-only Timeline is
            // the view, skip editor and other-view layers (`!over_timeline`) rather than drawing
            // them over the Timeline; keeping them in the stack preserves Workspace draft and
            // in-flight target-picker state when Esc returns there.
            if self.timeline_active() && !timeline_view::over_timeline(*layer) {
                continue;
            }
            let painted = match layer {
                Layer::Body => false,
                Layer::BlockSearch => {
                    if let Some(query) = &self.block_query {
                        Self::draw_options(
                            frame,
                            body,
                            &format!(
                                " 块内搜索 {dot} {} {dot} Enter 搜索 {dot} Esc 返回 ",
                                super::fold::visible(query.text())
                            ),
                            &["在所选块的全文中查找（只读）".to_owned()],
                            0,
                            look,
                        );
                    }
                    self.block_query.is_some()
                }
                Layer::Keybindings => {
                    self.draw_bindings(frame, body);
                    self.binding_dialog.is_some()
                }
                Layer::TimelineRange => {
                    self.draw_range(frame, body);
                    self.range_dialog.is_some()
                }
                Layer::ListSearch => {
                    self.draw_list_search(frame, body);
                    self.list_filter.is_some()
                }
                Layer::RunPicker => {
                    if let Some(picker) = &self.picker {
                        Self::draw_picker(frame, body, picker, look);
                    }
                    self.picker.is_some()
                }
                Layer::Team => {
                    let members = self.members();
                    let title = format!(
                        " {}团队 {dot} {ud} 选择 {dot} Enter 聚焦 {dot} Esc 工作区 ",
                        self.focus_mark()
                    );
                    Self::draw_team(frame, body, &title, &members, self.team_at, look);
                    true
                }
                Layer::Focus => {
                    if let Some(selected) = self.focus_at {
                        let options: Vec<String> = self
                            .focus_members()
                            .iter()
                            .map(|m| Self::member_line(m, self.look.icons))
                            .collect();
                        Self::draw_options(
                            frame,
                            body,
                            &format!(
                                " {}聚焦内容为空 {dot} 选择聚焦 {dot} 未选择 ",
                                self.focus_mark()
                            ),
                            &options,
                            selected,
                            look,
                        );
                    }
                    self.focus_at.is_some()
                }
                Layer::Palette => {
                    if let Some(selected) = self.palette {
                        Self::draw_options(
                            frame,
                            body,
                            &format!(" 命令面板 {dot} {ud} 选择 {dot} Enter 执行 {dot} Esc 返回 "),
                            &super::actions::palette_labels(&self.keymap, look.icons),
                            selected,
                            look,
                        );
                    }
                    self.palette.is_some()
                }
                Layer::Baseline => {
                    Self::draw_page(
                        frame,
                        body,
                        &format!(" 基线详情 {dot} {ud} 滚动 {dot} Esc 返回 "),
                        &self.baseline_lines(),
                        self.baseline_scroll,
                    );
                    true
                }
                Layer::Drawer => {
                    if let Some(drawer) = &self.drawer {
                        Self::draw_lines_page(
                            frame,
                            body,
                            &format!(
                                " {} {dot} {ud} 滚动 {dot} Esc 返回 ",
                                drawer.read.kind.title()
                            ),
                            self.drawer_view(drawer.scroll),
                            drawer.scroll,
                        );
                    }
                    self.drawer.is_some()
                }
                Layer::Status => {
                    if self.status_page {
                        self.draw_status_page(frame, body);
                    }
                    self.status_page
                }
                Layer::Target => {
                    if let Some(picker) = &self.target_picker {
                        Self::draw_options(
                            frame,
                            body,
                            &format!(
                                " 选择目标职位 {dot} {ud} 选择 {dot} Enter 发送 {dot} Esc 返回 "
                            ),
                            &picker.roles,
                            picker.selected,
                            look,
                        );
                    }
                    self.target_picker.is_some()
                }
                Layer::Slash => {
                    if let Some(selected) = self.slash {
                        Self::draw_options(
                            frame,
                            body,
                            &format!(
                                " 命令 {dot} 输入筛选 {dot} {ud} 选择 {dot} Enter 执行 {dot} Esc 返回 "
                            ),
                            &self.slash_items(),
                            selected,
                            look,
                        );
                    }
                    self.slash.is_some()
                }
                Layer::Settings => {
                    if let Some(settings) = &self.settings {
                        settings.draw(frame, body, look.icons);
                    }
                    self.settings.is_some()
                }
                // The search row is outside `body`.
                Layer::Search => {
                    self.draw_search(frame);
                    false
                }
                Layer::Question | Layer::RejectNote => false,
                Layer::Diagnosis => {
                    let text = self.diagnosis();
                    let start = self.diag_scroll.min(text.chars().count().saturating_sub(1));
                    let visible: String = text.chars().skip(start).collect();
                    canvas::clear(frame, body);
                    canvas::line(frame, body, visible);
                    frame
                        .set_cursor_position((body.x, body.y.min(body.bottom().saturating_sub(1))));
                    true
                }
                Layer::Detach => {
                    if let Some(selected) = self.menu {
                        self.draw_menu(frame, body, selected);
                    }
                    self.menu.is_some()
                }
            };
            if painted {
                covered_by = Some(*layer);
            }
        }
        self.frame_body.borrow_mut().covered_by = covered_by;
    }

    /// Continue on the status row without covering the compact editor (M4A-205).
    fn draw_status_overflow(&self, frame: &mut Frame, covered: Rect, overflow: &[String]) {
        let status = self.frame_body.borrow().status;
        if overflow.is_empty() || status.height == 0 || status.y < covered.bottom() {
            return;
        }
        let lines: Vec<Line> = overflow
            .iter()
            .take(usize::from(status.height))
            .map(String::as_str)
            .map(Line::from)
            .collect();
        // The status row belongs to this page. Clear it even when the fact fits, so a
        // hint from the layer below does not stay on the same row (T06S4201-R-102).
        canvas::clear(frame, status);
        canvas::lines(frame, status, &lines, Default::default());
    }

    /// The Workspace's team summary (CTO Q14), one row per role as getRun's `projection.team`
    /// gives it (the Team list's own rows): up to three rows, or two and the count of the rest.
    /// Collapsed, one row. Nothing without an attached Run, a team, or outside the Workspace.
    fn team_band_lines(&self) -> Vec<String> {
        if self.view != View::Workspace || self.run.is_none() {
            return Vec::new();
        }
        let members = self.members();
        if members.is_empty() {
            return Vec::new();
        }
        if self.team_collapsed {
            return vec![format!(
                "团队 {} 个职位 {} 已收起",
                members.len(),
                self.look.icon(Icon::Dot)
            )];
        }
        if members.len() <= 3 {
            return members
                .iter()
                .map(|m| Self::member_line(m, self.look.icons))
                .collect();
        }
        let mut rows: Vec<String> = members
            .iter()
            .take(2)
            .map(|m| Self::member_line(m, self.look.icons))
            .collect();
        rows.push(format!(
            "另 {} 个职位 {} 团队视图查看全部",
            members.len() - 2,
            self.look.icon(Icon::Dot)
        ));
        rows
    }

    /// The baseline detail: the project baseline the top bar shows (B, with its source) and this
    /// Run's `run_baseline` (B0, M3 discovery) key by key as getRun gave it at H. B0 never
    /// replaces the top bar's B (CR-028 §2; ADR-031 decision 13).
    fn baseline_lines(&self) -> Vec<String> {
        let Some(run) = &self.run else {
            return vec!["没有附着的 Run".to_owned()];
        };
        let ui = &run.snapshot["projection"]["ui"];
        let watermark = run.snapshot["watermark"]
            .as_i64()
            .map_or_else(|| "无".to_owned(), |h| h.to_string());
        if ui["index_status"]["state"].as_str() == Some("rebuilding") {
            return vec![
                "项目基线（顶部）：重建中".to_owned(),
                format!("本 Run 的 run.baseline（@H{watermark}）：重建中"),
            ];
        }
        let text = |value: &Value| {
            value
                .as_str()
                .map(super::fold::visible)
                .unwrap_or_else(|| "无".to_owned())
        };
        let mut lines = vec![format!(
            "项目基线（顶部）：{} {} 来源 {}",
            text(&ui["baseline"]["commit"]),
            self.look.icon(Icon::Dot),
            text(&ui["baseline"]["source"])
        )];
        match ui["run_baseline"].as_object() {
            Some(fields) => {
                lines.push(format!("本 Run 的 run.baseline（@H{watermark}）："));
                lines.push(format!("head {}", text(&ui["run_baseline"]["head"])));
                for (key, value) in fields.iter().filter(|(key, _)| *key != "head") {
                    let shown = match value {
                        Value::String(value) => super::fold::visible(value),
                        other => super::fold::visible(&other.to_string()),
                    };
                    lines.push(format!("{} {shown}", super::fold::visible(key)));
                }
            }
            None => lines.push(format!("本 Run 的 run.baseline（@H{watermark}）：无")),
        }
        lines
    }

    /// The open drawer's rows: for Tasks first `ui.task` at getRun's H (or 无 with no RUNNING
    /// Task), then the page the route gave, each item with its host id, state and evidence
    /// reference. A failed read says why; nothing is invented.
    fn drawer_lines(&self) -> Vec<String> {
        self.drawer_content().iter().map(DrawerLine::text).collect()
    }

    /// The open drawer's lines as drawn: each with the focus column (`> ` on the reading position, the line `scroll`
    /// the page starts at, which ↑↓ and Tab move; two spaces elsewhere), the selected line in the selected style, an
    /// item's status marker and state in the status's style (ADR-041 decision 80).
    fn drawer_view(&self, scroll: usize) -> Vec<Line<'static>> {
        let look = self.look;
        let content = self.drawer_content();
        let at = scroll.min(content.len().saturating_sub(1));
        content
            .into_iter()
            .enumerate()
            .map(|(i, line)| {
                let selected = i == at;
                let mut spans = vec![Span::raw(if selected { "> " } else { "  " })];
                match line {
                    DrawerLine::Text(text) => spans.push(Span::raw(text)),
                    DrawerLine::Item(row) => spans.extend(row.spans(look)),
                }
                let line = Line::from(spans);
                if selected {
                    line.style(look.selected())
                } else {
                    line
                }
            })
            .collect()
    }

    fn drawer_content(&self) -> Vec<DrawerLine> {
        let Some(drawer) = &self.drawer else {
            return Vec::new();
        };
        let icons = self.look.icons;
        let mut lines = Vec::new();
        if drawer.read.kind == DrawerKind::Task
            && let Some(run) = &self.run
        {
            let ui = &run.snapshot["projection"]["ui"];
            let watermark = run.snapshot["watermark"]
                .as_i64()
                .map_or_else(|| "无".to_owned(), |h| h.to_string());
            let current = if ui["index_status"]["state"].as_str() == Some("rebuilding") {
                "重建中".to_owned()
            } else if let Some(task) = ui["task"]["task_id"].as_str() {
                format!(
                    "{} {} {}",
                    super::fold::visible(task),
                    Icon::Dot.glyph(icons),
                    ui["task"]["phase"]
                        .as_str()
                        .map_or_else(|| "无".to_owned(), super::fold::visible)
                )
            } else if ui.is_object() {
                "无".to_owned()
            } else {
                "unknown".to_owned()
            };
            lines.push(DrawerLine::Text(format!(
                "当前 Task（ui.task @H{watermark}）：{current}"
            )));
        }
        match &drawer.page {
            None => lines.push(DrawerLine::Text(format!(
                "读取中{}",
                Icon::Ellipsis.glyph(icons)
            ))),
            Some(Err(why)) => lines.push(DrawerLine::Text(format!(
                "未能读取：{}",
                super::fold::visible(why)
            ))),
            Some(Ok(page)) => {
                let items = page["items"].as_array().cloned().unwrap_or_default();
                lines.push(DrawerLine::Text(format!(
                    "{} {} 条 @H{}",
                    drawer.read.kind.title(),
                    items.len(),
                    page["watermark"]
                )));
                lines.extend(
                    items
                        .iter()
                        .map(|item| DrawerLine::Item(drawer_row(drawer.read.kind, item, icons))),
                );
                if page["next_cursor"].is_string() {
                    lines.push(DrawerLine::Text("更多条目未显示".to_owned()));
                }
            }
        }
        lines
    }

    /// A bordered page of `lines` over `body`, from line `scroll`. A line wider than the block
    /// wraps onto the rows below it (S5b): a drawer row's ids, state and evidence reference are
    /// all on the screen at 120 columns, never cut at the border. Rows past the block's height are
    /// clipped by the canvas; ↑↓ moves by line, so every line can be brought to the top.
    fn draw_page(frame: &mut Frame, body: Rect, title: &str, lines: &[String], scroll: usize) {
        let lines = lines.iter().map(|line| Line::from(line.clone())).collect();
        Self::draw_lines_page(frame, body, title, lines, scroll);
    }

    /// [`Self::draw_page`] of lines already styled.
    fn draw_lines_page(
        frame: &mut Frame,
        body: Rect,
        title: &str,
        lines: Vec<Line<'static>>,
        scroll: usize,
    ) {
        let inner = canvas::panel(frame, body, title);
        let first = scroll.min(lines.len().saturating_sub(1));
        canvas::page(frame, inner, &lines[first..]);
        frame.set_cursor_position((inner.x, inner.y.min(body.bottom().saturating_sub(1))));
    }

    fn draw_status_page(&self, frame: &mut Frame, area: Rect) {
        let facts = self.status_facts();
        let rows = status_page::rows(&facts, usize::from(area.width));
        let first = self.status_rows.layout(self.status_scroll, rows.len());
        let visible = &rows[first..];
        let (page, overflow) = visible.split_at(visible.len().min(usize::from(area.height)));
        let lines: Vec<Line> = page.iter().map(String::as_str).map(Line::from).collect();
        canvas::clear(frame, area);
        canvas::lines(frame, area, &lines, Default::default());
        self.draw_status_overflow(frame, area, overflow);
        frame.set_cursor_position((area.x, area.y.min(area.bottom().saturating_sub(1))));
    }

    fn focus_identity(&self) -> Option<(String, String, i64, bool)> {
        if self.view != View::Focus || self.focus_at.is_some() {
            return None;
        }
        let target = self.focus_target.as_ref()?;
        let current = self.members().into_iter().find(|m| m.role == target.role);
        let historical = current.as_ref().is_some_and(|cur| {
            cur.epoch != target.epoch || cur.agent != target.agent || cur.session != target.session
        });
        Some((
            target.role.clone(),
            target.agent.clone(),
            target.epoch,
            historical,
        ))
    }

    fn render_statusline_rows(&self, width: usize) -> (Vec<String>, Vec<String>) {
        let mode_label = self.mode_label();
        let focus = self.focus_identity();
        let input = super::statusline::StatusInput {
            mode_label: &mode_label,
            mode_plain: self.mode(),
            level: &self.statusline,
            fields: &self.statusline_fields,
            snapshot: self.run.as_ref().map(|r| &r.snapshot),
            run_label: self.run.as_ref().map(|r| r.label.as_str()),
            last_applied_seq: self.run.as_ref().map(|r| r.last),
            focused: focus
                .as_ref()
                .map(|(r, a, e, h)| super::statusline::FocusId {
                    role: r,
                    agent: a,
                    epoch: *e,
                    historical: *h,
                }),
            now_epoch_secs: self.draw_now.get(),
            icons: self.look.icons,
        };
        super::statusline::render_factual_lines(&input, width)
    }

    /// Real status page facts from one getRun H (`projection.progress`, `projection.status`,
    /// `projection.activity`) plus any fields omitted from the narrow statusline (AC-011-04, AC-014-01, AC-014-03).
    pub(super) fn status_facts(&self) -> Vec<String> {
        let mode_label = self.mode_label();
        let focus = self.focus_identity();
        let omitted = self.frame_body.borrow().status_omitted.clone();
        let input = super::statusline::StatusInput {
            mode_label: &mode_label,
            mode_plain: self.mode(),
            level: &self.statusline,
            fields: &self.statusline_fields,
            snapshot: self.run.as_ref().map(|r| &r.snapshot),
            run_label: self.run.as_ref().map(|r| r.label.as_str()),
            last_applied_seq: self.run.as_ref().map(|r| r.last),
            focused: focus
                .as_ref()
                .map(|(r, a, e, h)| super::statusline::FocusId {
                    role: r,
                    agent: a,
                    epoch: *e,
                    historical: *h,
                }),
            now_epoch_secs: self.draw_now.get(),
            icons: self.look.icons,
        };
        let mut facts = super::statusline::status_page_facts(&input, &omitted);
        // Read-only accounting of `.hoh/exports` (M4-T05 done_when "占用诊断"; lead ruling Q6): never deletes. The
        // count is a job's (DC-T05S5A-FIX1 rule 5); the page shows the last one and its age.
        if self.root.is_some() {
            facts.push(match &self.exports_usage {
                Some((usage, at)) => {
                    let now = self
                        .draw_now
                        .get()
                        .unwrap_or_else(super::statusline::now_epoch_secs);
                    let line = format_exports_usage(usage, self.look.icons);
                    format!("{line}（{} 秒前）", now.saturating_sub(*at))
                }
                None => "导出 .hoh/exports 统计中".to_owned(),
            });
        }
        facts
    }

    /// The 1×1 ASCII diagnosis carrying real `projection.progress` and `projection.status` facts.
    pub(super) fn diagnosis(&self) -> String {
        let mode_label = self.mode_label();
        let focus = self.focus_identity();
        let input = super::statusline::StatusInput {
            mode_label: &mode_label,
            mode_plain: self.mode(),
            level: &self.statusline,
            fields: &self.statusline_fields,
            snapshot: self.run.as_ref().map(|r| &r.snapshot),
            run_label: self.run.as_ref().map(|r| r.label.as_str()),
            last_applied_seq: self.run.as_ref().map(|r| r.last),
            focused: focus
                .as_ref()
                .map(|(r, a, e, h)| super::statusline::FocusId {
                    role: r,
                    agent: a,
                    epoch: *e,
                    historical: *h,
                }),
            now_epoch_secs: self.draw_now.get(),
            icons: self.look.icons,
        };
        super::statusline::diagnosis_line(&input)
    }

    fn draw_team(
        frame: &mut Frame,
        body: Rect,
        title: &str,
        members: &[Member],
        selected: usize,
        look: Look,
    ) {
        let inner = canvas::panel(frame, body, title);
        let mut rows: Vec<(usize, String)> = Vec::new();
        let mut cursor_row = 0usize;
        for (i, member) in members.iter().enumerate() {
            if i == selected {
                cursor_row = rows.len();
            }
            rows.push((
                i,
                format!(
                    "{} {}",
                    if i == selected { ">" } else { " " },
                    Self::member_line(member, look.icons)
                ),
            ));
            if let Some(detail) = Self::member_pending_line(member, look.icons) {
                rows.push((i, format!("    {detail}")));
            }
        }
        let first = cursor_row.saturating_sub(usize::from(inner.height).saturating_sub(1));
        let lines: Vec<Line> = rows
            .iter()
            .skip(first)
            .take(usize::from(inner.height))
            .map(|(i, text)| selected_line(text.clone(), *i == selected, look))
            .collect();
        canvas::lines(frame, inner, &lines, Default::default());
        frame.set_cursor_position((
            inner.x,
            inner
                .y
                .saturating_add(u16::try_from(cursor_row.saturating_sub(first)).unwrap_or(0))
                .min(body.bottom().saturating_sub(1)),
        ));
    }

    fn draw_options(
        frame: &mut Frame,
        body: Rect,
        title: &str,
        options: &[impl AsRef<str>],
        selected: usize,
        look: Look,
    ) {
        let inner = canvas::panel(frame, body, title);
        let first = selected.saturating_sub(usize::from(inner.height).saturating_sub(1));
        let lines: Vec<Line> = options
            .iter()
            .enumerate()
            .skip(first)
            .take(usize::from(inner.height))
            .map(|(i, option)| {
                selected_line(
                    format!(
                        "{} {}",
                        if i == selected { ">" } else { " " },
                        option.as_ref()
                    ),
                    i == selected,
                    look,
                )
            })
            .collect();
        canvas::lines(frame, inner, &lines, Default::default());
        frame.set_cursor_position((
            inner.x,
            inner
                .y
                .saturating_add(u16::try_from(selected - first).unwrap_or(0))
                .min(body.bottom().saturating_sub(1)),
        ));
    }

    /// The selector over the whole body, the cursor on the run chosen (every frame sets one, M1T08R-10).
    fn draw_picker(frame: &mut Frame, body: Rect, picker: &Picker, look: Look) {
        let dot = look.icon(Icon::Dot);
        let title = format!(
            " 选择 Run {dot} Enter 附着 {dot} Esc {} ",
            if picker.leaves { "脱离" } else { "返回" }
        );
        let inner = canvas::panel(frame, body, &title);
        let (height, width) = (
            usize::from(inner.height).max(1),
            usize::from(inner.width).saturating_sub(text_width("> ")),
        );
        let first = picker.selected.saturating_sub(height - 1);
        let items: Vec<Line> = picker
            .runs
            .iter()
            .enumerate()
            .skip(first)
            .take(height)
            .map(|(i, r)| {
                let mut spans = vec![Span::raw(if i == picker.selected { "> " } else { "  " })];
                spans.extend(r.line(width, look).spans);
                selected_line(spans, i == picker.selected, look)
            })
            .collect();
        canvas::lines(frame, inner, &items, Default::default());
        let row = u16::try_from(picker.selected - first).unwrap_or(0);
        frame.set_cursor_position((
            inner.x,
            inner
                .y
                .saturating_add(row)
                .min(body.bottom().saturating_sub(1)),
        ));
    }

    fn draw_menu(&self, frame: &mut Frame, body: Rect, selected: usize) {
        let choices = self.choices();
        let height = u16::try_from(choices.len()).unwrap_or(1).saturating_add(2);
        let area = Rect {
            x: body.x + body.width.saturating_sub(24) / 2,
            y: body.y + body.height.saturating_sub(height) / 2,
            width: body.width.min(24),
            height: body.height.min(height),
        };
        let items: Vec<Line> = choices
            .iter()
            .enumerate()
            .map(|(i, (label, _))| {
                selected_line(
                    format!("{} {label}", if i == selected { ">" } else { " " }),
                    i == selected,
                    self.look,
                )
            })
            .collect();
        // The cursor on the selected choice: every frame sets one, so ratatui never hides the cursor (M1T08R-10).
        let row = u16::try_from(selected).unwrap_or(0).saturating_add(1);
        frame.set_cursor_position((
            area.x.saturating_add(1),
            area.y
                .saturating_add(row)
                .min(area.bottom().saturating_sub(1)),
        ));
        let inner = canvas::panel(
            frame,
            area,
            &format!(" Enter 选择 {} Esc 返回 ", self.look.icon(Icon::Dot)),
        );
        canvas::lines(frame, inner, &items, Default::default());
    }
}

/// A list row: the selected one (its `>` marker already in `text`) in the look's selected style, so the selection
/// shows by the marker and a non-colour attribute in both style sets (ADR-041 decision 80).
fn selected_line(text: impl Into<Line<'static>>, selected: bool, look: Look) -> Line<'static> {
    let line = text.into();
    if selected {
        line.style(look.selected())
    } else {
        line
    }
}

/// The `/status` line of a run's requirement trace (REQ-032 decision 2, docs/adr/ADR-039.md decision 2): the host's
/// `projection.trace` counted, never computed here. None without one.
/// [`trace_summary_in`] with the auto icons, as the trace test reads it.
#[cfg(test)]
pub(crate) fn trace_summary(trace: &Value) -> Option<String> {
    trace_summary_in(trace, IconSet::Auto)
}

/// The `/status` trace line with the `icons` separator.
pub(crate) fn trace_summary_in(trace: &Value, icons: IconSet) -> Option<String> {
    let count = |key: &str| trace[key].as_array().map_or(0, Vec::len);
    trace.as_object()?;
    let dot = Icon::Dot.glyph(icons);
    Some(format!(
        "追踪 {dot} 规格修订 {} {dot} broken {} {dot} orphan {} {dot} stale {}",
        trace["spec_revision"]
            .as_i64()
            .map_or("无".to_owned(), |r| r.to_string()),
        count("broken"),
        count("orphan"),
        count("stale")
    ))
}

/// Structured result of counting `.hoh/exports` off the draw thread (S5ARB-R-100).
pub(crate) type ExportsUsageResult = Result<crate::block_export::ExportsUsage, String>;

/// Counts `.hoh/exports` off the draw thread: read-only accounting, never a deletion (M4-T05 done_when
/// "占用诊断"; lead ruling Q6; DC-T05S5A-FIX1 rule 5). Returns structured data so the Status page formats
/// with the active [`IconSet`] at draw time (S5ARB-R-100).
pub(crate) fn count_exports_usage(root: &std::path::Path) -> ExportsUsageResult {
    crate::block_export::exports_usage(root).map_err(|error| error.to_string())
}

/// Formats a cached `.hoh/exports` usage result with the active icon set when drawn (S5ARB-R-100).
fn format_exports_usage(usage: &ExportsUsageResult, icons: IconSet) -> String {
    let dot = Icon::Dot.glyph(icons);
    match usage {
        Ok(usage) if usage.temp_files > 0 => format!(
            "导出 .hoh/exports {} 个文件 {} 字节 {dot} 临时文件 {} 个 {} 字节",
            usage.file_count, usage.total_bytes, usage.temp_files, usage.temp_bytes
        ),
        Ok(usage) => format!(
            "导出 .hoh/exports {} 个文件 {} 字节",
            usage.file_count, usage.total_bytes
        ),
        Err(error) => format!(
            "导出 .hoh/exports 无法统计：{}",
            super::fold::visible(error)
        ),
    }
}

#[cfg(test)]
mod input_store_tests;

#[cfg(test)]
mod m4t04_pre_tests;

#[cfg(test)]
mod keyboard_tests;

#[cfg(test)]
mod wheel_tests;

#[cfg(test)]
mod keybinding_tests;

#[cfg(test)]
mod timeline_input_tests;

#[cfg(test)]
mod click_tests;

#[cfg(test)]
mod blocks_tests;

#[cfg(test)]
mod canvas_tests;

#[cfg(test)]
mod own_text_tests;

#[cfg(test)]
mod gate_tests;
