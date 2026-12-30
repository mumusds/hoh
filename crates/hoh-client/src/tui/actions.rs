//! One client action registry: palette, defaults and dispatch share these Action identities.
//! The first twelve rows retain T02 S5 order (ADR-041 decisions 62 and 79).
use crate::keymap::{Keymap, KeymapError, KeymapSchema, Scope};
use hoh_core::config::{Config, ConfigError, Keybinding};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActionSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub scope: Scope,
    pub defaults: &'static [(Scope, &'static str)],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Workspace,
    Team,
    Focus,
    Split,
    Status,
    TeamSummary,
    BaselineDetail,
    TaskDrawer,
    IssueDrawer,
    EvidenceDrawer,
    FocusSession,
    StatuslineCycle,
    PaletteOpen,
    KeybindingsEdit,
    KeybindingsReset,
    ModeCycle,
    HistorySearch,
    AnchorNext,
    ListSearch,
    Help,
    FocusNext,
    BlockExpand,
    BlockFold,
    BlockFullscreen,
    BlockCopy,
    BlockNext,
    BlockPrev,
    BlockRetry,
    Resume,
    Reconnect,
    Timeline,
}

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
    Action::PaletteOpen,
    Action::KeybindingsEdit,
    Action::KeybindingsReset,
    Action::ModeCycle,
    Action::HistorySearch,
    Action::AnchorNext,
    Action::ListSearch,
    Action::Help,
    Action::FocusNext,
    Action::BlockExpand,
    Action::BlockFold,
    Action::BlockFullscreen,
    Action::BlockCopy,
    Action::BlockNext,
    Action::BlockPrev,
    Action::BlockRetry,
    Action::Resume,
    Action::Reconnect,
    Action::Timeline,
];

impl Action {
    pub(crate) const fn spec(self) -> ActionSpec {
        let (id, label, scope, defaults): (_, _, _, &[(Scope, &str)]) = match self {
            Self::Timeline => ("timeline", "Timeline 时间线", Scope::Global, &[]),
            Self::Workspace => ("workspace", "工作区", Scope::Global, &[]),
            Self::Team => ("team", "团队", Scope::Global, &[]),
            Self::Focus => ("focus", "聚焦", Scope::Global, &[]),
            Self::Split => ("split", "分屏", Scope::Global, &[]),
            Self::Status => ("status", "状态", Scope::Global, &[]),
            Self::TeamSummary => ("team.summary", "团队摘要 收起/展开", Scope::Global, &[]),
            Self::BaselineDetail => ("baseline.detail", "基线详情", Scope::Global, &[]),
            Self::TaskDrawer => ("drawer.task", "Task 清单", Scope::Global, &[]),
            Self::IssueDrawer => ("drawer.issue", "Issue 清单", Scope::Global, &[]),
            Self::EvidenceDrawer => ("drawer.evidence", "Evidence 清单", Scope::Global, &[]),
            Self::FocusSession => ("focus.session", "聚焦 会话筛选", Scope::Global, &[]),
            Self::StatuslineCycle => ("statusline.cycle", "状态行 切换档位", Scope::Global, &[]),
            Self::PaletteOpen => (
                "palette.open",
                "打开命令面板",
                Scope::Global,
                &[(Scope::Global, "Ctrl+P")],
            ),
            Self::KeybindingsEdit => ("keybindings.edit", "键位设置", Scope::Global, &[]),
            Self::KeybindingsReset => ("keybindings.reset", "恢复默认键位", Scope::Global, &[]),
            Self::ModeCycle => (
                "mode.cycle",
                "切换模式",
                Scope::Global,
                &[(Scope::Global, "Shift+Tab")],
            ),
            Self::HistorySearch => (
                "history.search",
                "历史搜索",
                Scope::Editor,
                &[(Scope::Editor, "Ctrl+R")],
            ),
            Self::AnchorNext => (
                "anchor.next",
                "下一个锚点",
                Scope::Editor,
                &[(Scope::Editor, "Ctrl+N")],
            ),
            Self::ListSearch => (
                "list.search",
                "列表搜索",
                Scope::List,
                &[(Scope::List, "/")],
            ),
            Self::Help => ("help", "帮助", Scope::List, &[(Scope::List, "?")]),
            // M4-T05 S5a: the content block actions of CR-028 section 4 (Enter expands and retries: it is reserved).
            Self::BlockExpand => ("list.expand", "展开", Scope::List, &[]),
            Self::BlockFold => ("list.fold", "折叠", Scope::List, &[(Scope::List, "Space")]),
            Self::BlockFullscreen => (
                "list.fullscreen",
                "全屏",
                Scope::List,
                &[(Scope::List, "f")],
            ),
            Self::BlockCopy => (
                "list.copy",
                "复制到文件",
                Scope::List,
                &[(Scope::List, "y")],
            ),
            Self::BlockNext => ("list.next", "下一处", Scope::List, &[(Scope::List, "n")]),
            Self::BlockPrev => ("list.prev", "上一处", Scope::List, &[(Scope::List, "N")]),
            Self::BlockRetry => ("list.retry", "重试", Scope::List, &[]),
            // M4-T08 S3b, CTO ruling G2: `/resume`'s run selector without the command line, so the draft stays; a
            // palette row, no default key, before the two rows the tests keep last (reconnect, then Timeline).
            Self::Resume => ("resume", "附着 Run /resume", Scope::Global, &[]),
            // M4-T05 S5a-2, lead ruling Q2: the stale connection's only way back; a palette row, no default key.
            Self::Reconnect => ("connection.reconnect", "重新连接", Scope::Global, &[]),
            Self::FocusNext => (
                "focus.next",
                "切换焦点",
                Scope::Editor,
                &[
                    (Scope::Editor, "Tab"),
                    (Scope::List, "Tab"),
                    (Scope::Dialog, "Tab"),
                ],
            ),
        };
        ActionSpec {
            id,
            label,
            scope,
            defaults,
        }
    }

    pub(crate) fn named(id: &str) -> Option<Self> {
        ACTIONS.iter().copied().find(|a| a.spec().id == id)
    }
}

pub(crate) fn keymap(overrides: &[Keybinding]) -> Result<Keymap, KeymapError> {
    let defaults: Vec<Keybinding> = ACTIONS
        .iter()
        .flat_map(|action| {
            let spec = action.spec();
            spec.defaults.iter().map(move |(scope, key)| Keybinding {
                action: spec.id.to_owned(),
                scope: scope.as_str().to_owned(),
                key: (*key).to_owned(),
            })
        })
        .collect();
    let schema = KeymapSchema::new(
        ACTIONS.iter().map(|a| a.spec().id),
        Action::PaletteOpen.spec().id,
        &defaults,
    )?
    .with_intrinsic_keys(INTRINSIC)?;
    Keymap::from_schema_with_overrides(schema, overrides)
}

/// Keys a layer handles itself beyond the reserved, text, editing and navigation keys validation already refuses
/// (ADR-041 d79): the Settings dialog's `r` restores the default Prompt; the history search (an editor-scope layer)
/// cancels with Ctrl+G.
const INTRINSIC: &[(Scope, &str, &str)] = &[
    (
        Scope::Dialog,
        "r",
        "the Settings dialog's own key (restore the default Prompt)",
    ),
    (
        Scope::Editor,
        "Ctrl+G",
        "the history search's own key (cancel the search)",
    ),
];

/// Semantic key validation belongs to the client which owns this registry (REQ-018).
pub(crate) fn load(root: &Path) -> Result<(Config, Keymap), ConfigError> {
    let config = hoh_core::config::load(root)?;
    let map = keymap(&config.ui.keybindings).map_err(|error| {
        let error = error.with_overrides(&config.ui.keybindings);
        let details = error.details_json();
        let at = config.ui.keybindings.iter().position(|b| {
            details["action"].as_str() == Some(b.action.as_str())
                && details["key"].as_str() == Some(b.key.as_str())
        });
        let field = match error {
            KeymapError::UnknownAction { .. } => "action",
            KeymapError::UnknownScope { .. } => "scope",
            _ => "key",
        };
        ConfigError {
            file: Some(root.join(hoh_core::config::FILE)),
            key: Some(at.map_or_else(
                || "ui.keybindings".to_owned(),
                |i| format!("ui.keybindings[{i}].{field}"),
            )),
            line: None,
            column: None,
            message: error.to_string(),
        }
    })?;
    Ok((config, map))
}

pub(crate) fn palette_labels(map: &Keymap, icons: super::icons::IconSet) -> Vec<String> {
    let dot = super::icons::Icon::Dot.glyph(icons);
    ACTIONS
        .iter()
        .map(|action| {
            let spec = action.spec();
            let keys: Vec<String> = map
                .effective_bindings()
                .iter()
                .filter(|b| b.action == spec.id)
                .map(|b| format!("{} {}", b.scope, b.key.canonical_name()))
                .collect();
            format!(
                "{}  [{}]",
                spec.label,
                if keys.is_empty() {
                    format!("{} {dot} 未绑定", spec.scope)
                } else {
                    keys.join(&format!(" {dot} "))
                }
            )
        })
        .collect()
}

/// Only compile-time registry entries are involved; a programmer error is fatal, never a user-config fallback.
pub(crate) fn default_keymap() -> Keymap {
    match keymap(&[]) {
        Ok(map) => map,
        Err(error) => panic!("invalid built-in action registry: {error}"),
    }
}
