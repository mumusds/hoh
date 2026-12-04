//! The client's action registry (CR-028 §4, CTO Q13): one table of the actions a user can take
//! on the client's own state. The Ctrl+P palette lists every implemented action from this table,
//! in this order, and runs it by its variant, never by its label. Nothing here is posted.
//!
//! Later slices plug in here: M4-T08 binds keys to an [`Action`] (the palette shows the binding next
//! to the label), and M4-T05 adds block actions as new variants of [`Scope::Block`]. A new variant
//! fails to compile until [`Action::spec`] and the palette's `apply` name it.

/// Where an action applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// Anywhere the palette opens.
    Global,
}

/// What the palette shows of an action: its stable id, its label and its scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActionSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub scope: Scope,
}

/// Every implemented client action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Workspace,
    Team,
    Focus,
    Split,
    Status,
    /// Collapse or expand the Workspace's team summary (CTO Q14). Client state only.
    TeamSummary,
    /// The current Run's `run_baseline` (M3 discovery, B0); the top bar keeps the project baseline.
    BaselineDetail,
    /// The Run's tasks from the tasks route, with `ui.task` at getRun's H.
    TaskDrawer,
    /// The Run's issues from the issues route.
    IssueDrawer,
    /// The Run's evidence records from the evidence route.
    EvidenceDrawer,
    /// Toggle reused-session Focus filter across Attempts (REQ-011 / AC-011-02).
    FocusSession,
    /// Cycle statusline level minimal -> standard -> custom and persist atomically (REQ-014 / AC-014-03).
    StatuslineCycle,
}

/// The palette, in order. The first five keep the order of ADR-041 decision 2: users and tests
/// reach them by position.
pub(crate) const ACTIONS: &[Action] = &[
    Action::Workspace,
    Action::Team,
    Action::Focus,
    Action::Split,
    Action::Status,
    Action::TeamSummary,
    Action::BaselineDetail,
    Action::TaskDrawer,
    Action::IssueDrawer,
    Action::EvidenceDrawer,
    Action::FocusSession,
    Action::StatuslineCycle,
];

impl Action {
    /// The id, label and scope of this action. No wildcard arm: a new variant has to be named.
    pub(crate) const fn spec(self) -> ActionSpec {
        let (id, label) = match self {
            Action::Workspace => ("workspace", "工作区"),
            Action::Team => ("team", "团队"),
            Action::Focus => ("focus", "聚焦"),
            Action::Split => ("split", "分屏"),
            Action::Status => ("status", "状态"),
            Action::TeamSummary => ("team.summary", "团队摘要 收起/展开"),
            Action::BaselineDetail => ("baseline.detail", "基线详情"),
            Action::TaskDrawer => ("drawer.task", "Task 清单"),
            Action::IssueDrawer => ("drawer.issue", "Issue 清单"),
            Action::EvidenceDrawer => ("drawer.evidence", "Evidence 清单"),
            Action::FocusSession => ("focus.session", "聚焦 会话筛选"),
            Action::StatuslineCycle => ("statusline.cycle", "状态行 切换档位"),
        };
        ActionSpec {
            id,
            label,
            scope: Scope::Global,
        }
    }
}

/// The palette's rows: every action's label, in [`ACTIONS`] order.
pub(crate) fn palette_labels() -> Vec<&'static str> {
    ACTIONS.iter().map(|action| action.spec().label).collect()
}
