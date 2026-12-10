//! M4-T07 S3c: click and double-click hit-testing (ADR-014 decision 5; CR-028 section 4 "鼠标单击选择、双击展开").
//! A left press goes to what the last frame painted under it ([`Target`], read from the frame planner's hit map); the
//! routing table ([`App::route`]) says what that target does on a click and on a double click. Every row the table
//! does not list does nothing: no mouse event edits the draft, opens or closes a layer, changes a question's choice,
//! arms the submit guard or asks the host anything.
use super::{App, Layer};
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;
use std::time::{Duration, Instant};

/// The longest gap between the two presses of a double click: the platform convention installed on the reference
/// machine (gsettings-desktop-schemas 50.0, schema `org.gnome.desktop.peripherals.mouse`, key `double-click`, default
/// 400, "Length of a double click in milliseconds"). No spec line names an interval (lead ruling Q4).
pub(super) const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// What the last frame painted under one cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// A row of the body block with this identity.
    Block(String),
    /// A cell inside the cover rectangle while this layer was painted over it.
    Layer(Layer),
    Nothing,
}

/// One left press, as the pair rule reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Click {
    Single,
    Double,
}

/// What the two presses of a double click share: the block (a drift of a cell inside it still counts), else the
/// cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PressKey {
    Block(String),
    Cell(u16, u16),
}

/// The double-click rule. A left press on the same target as the one before, at most [`DOUBLE_CLICK`] after it, is a
/// double click; any other press is a single click and acts at once. The press after a double click starts a new
/// pair, so a triple click never acts twice. A drag or a press of another button ends the pair.
#[derive(Debug, Default)]
pub(super) struct ClickPairs {
    first: Option<(PressKey, Instant)>,
}

impl ClickPairs {
    pub(super) fn press(&mut self, key: PressKey, at: Instant) -> Click {
        let paired = self.first.take().is_some_and(|(first, then)| {
            first == key
                && at
                    .checked_duration_since(then)
                    .is_some_and(|gap| gap <= DOUBLE_CLICK)
        });
        if paired {
            Click::Double
        } else {
            self.first = Some((key, at));
            Click::Single
        }
    }

    pub(super) fn reset(&mut self) {
        self.first = None;
    }
}

impl App {
    /// What the last frame painted at (`column`, `row`): inside the cover rectangle the layer [`App::cover`] painted
    /// over it, else the block whose row is there in the hit map, else nothing.
    pub(super) fn hit(&self, column: u16, row: u16) -> Target {
        let frame = self.frame_body.borrow();
        let at = Position { x: column, y: row };
        if let Some(layer) = frame.covered_by
            && frame.cover.contains(at)
        {
            return Target::Layer(layer);
        }
        frame
            .hits
            .iter()
            .find(|(rect, _)| rect.contains(at))
            .map_or(Target::Nothing, |(_, id)| Target::Block(id.clone()))
    }

    /// A mouse event other than the wheel, delivered at `at`. Only a left press is a click; a drag or a press of
    /// another button ends a pending pair; releases and moves do nothing.
    pub(super) fn click(&mut self, event: MouseEvent, at: Instant) {
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let target = self.hit(event.column, event.row);
                let key = match &target {
                    Target::Block(id) => PressKey::Block(id.clone()),
                    Target::Layer(_) | Target::Nothing => PressKey::Cell(event.column, event.row),
                };
                let click = self.clicks.press(key, at);
                self.route(&target, click);
            }
            MouseEventKind::Down(_) | MouseEventKind::Drag(_) => self.clicks.reset(),
            _ => {}
        }
    }

    /// The routing table of ADR-014 decision 5. Every row not listed here does nothing.
    fn route(&mut self, target: &Target, click: Click) {
        match (target, click) {
            // A row of the read-only Timeline's list, its Body on top: a click is the Select of Up/Down, a double
            // click then Enter's detail (lead ruling Q2 = b).
            (Target::Block(id), _)
                if self.timeline_active() && self.stack.last() == Some(&Layer::Body) =>
            {
                self.timeline_click(id, click == Click::Double);
            }
            // A row of a Workspace or Focus content block, whatever non-covering layer is on top (T05 S5a, lead ruling
            // Q15): a click is its Select and keeps it folded, a double click then its Expand, exactly once (a block
            // already expanded stays so).
            (Target::Block(id), _) if self.block_actions_live() && self.blocks.knows(id) => {
                self.blocks.select(id);
                if click == Click::Double {
                    self.blocks.open();
                }
            }
            (
                Target::Block(_) | Target::Layer(_) | Target::Nothing,
                Click::Single | Click::Double,
            ) => {}
        }
    }
}
