//! Registry dispatch, focus ownership and the client side of ui_save (ADR-041 decision 79).
use super::*;
use crate::keymap::{Keymap, KeymapError, Scope};
use hoh_core::config::{Config, Keybinding, ui_save};

#[derive(Debug)]
pub(super) struct BindingDialog {
    snapshot: ui_save::ConfigSnapshot,
    input: Editor,
    error: Option<String>,
    save_focus: bool,
}

#[derive(Debug)]
pub(super) struct ListFilter {
    input: Editor,
    rows: Vec<String>,
    selected: usize,
    error: Option<String>,
}

#[derive(Debug)]
pub(super) struct FocusBookmark {
    identity: Option<String>,
    pinned: bool,
    offset: usize,
    scroll: usize,
    doc: usize,
}

/// Why the App refuses a set of overrides. When the palette lost its last global key because an override moved it to
/// another scope, that override is named by action, scope and key (AC-016-02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeyRefusal {
    error: KeymapError,
    moved: Option<Box<Keybinding>>,
}

impl KeyRefusal {
    pub(super) fn of(error: KeymapError, overrides: &[Keybinding]) -> Self {
        let moved = match &error {
            KeymapError::MissingPaletteGlobalKey { action } => overrides
                .iter()
                .find(|own| own.action == *action)
                .cloned()
                .map(Box::new),
            _ => None,
        };
        Self { error, moved }
    }

    /// The keymap's own details; for a palette without a global key also the override that took it. `key` is null when
    /// no override did: then nothing holds a key that could be named.
    #[cfg(test)]
    pub(super) fn details_json(&self) -> serde_json::Value {
        let mut details = self.error.details_json();
        if let KeymapError::MissingPaletteGlobalKey { action } = &self.error {
            details["missing"] =
                serde_json::json!({"action": action, "scope": Scope::Global.as_str()});
            details["key"] = serde_json::Value::Null;
            if let Some(moved) = &self.moved {
                details["scope"] = moved.scope.as_str().into();
                details["key"] = moved.key.as_str().into();
            }
        }
        details
    }
}

impl std::fmt::Display for KeyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)?;
        match &self.moved {
            Some(own) => write!(
                f,
                "; the override ({}, {}, {}) took it away",
                own.action, own.scope, own.key
            ),
            None => Ok(()),
        }
    }
}

impl std::error::Error for KeyRefusal {}

/// The App's own check of the overrides a save would commit.
pub(super) fn accepts(map: &Keymap, overrides: &[Keybinding]) -> Result<(), KeyRefusal> {
    match map.validate_overrides(overrides) {
        Ok(_) => Ok(()),
        Err(error) => Err(KeyRefusal::of(error, overrides)),
    }
}

impl App {
    pub(crate) fn reload_ui(&mut self) -> Result<Config, hoh_core::config::ConfigError> {
        let Some(root) = self.root.as_deref() else {
            return Ok(Config::default());
        };
        let (config, map) = super::super::actions::load(root)?;
        self.keymap = map;
        self.mode_cycle = config.ui.mode_cycle.clone();
        self.statusline = config.ui.statusline.clone();
        self.statusline_fields = config.ui.statusline_fields.clone();
        self.look.icons = super::super::icons::IconSet::of(&config.ui.icons);
        self.configuration_error = None;
        Ok(config)
    }

    /// The style set the client started with: colour unless NO_COLOR was present and not empty when it started
    /// (read once by the caller, never while drawing; ADR-041 decision 80).
    pub(crate) fn set_color(&mut self, color: bool) {
        self.look.color = color;
    }

    /// The whole look at once, for frames drawn without a project configuration (TestBackend).
    #[cfg(test)]
    pub(crate) fn set_look(&mut self, look: super::super::style::Look) {
        self.look = look;
    }

    pub(super) fn active_scope(&self) -> Scope {
        match self.stack.last() {
            None
            | Some(Layer::Slash | Layer::RejectNote | Layer::Search | Layer::Team | Layer::Focus) => {
                Scope::Editor
            }
            Some(Layer::Body | Layer::Drawer) => Scope::List,
            Some(_) => Scope::Dialog,
        }
    }

    /// The visible focus marker, `> 焦点 <scope> · `, once focus has been moved; empty before. The Team and Focus
    /// overlays carry it in their titles because they cover the body's marker (T08S1-R-105).
    pub(super) fn focus_mark(&self) -> String {
        if self.focus_visible {
            format!(
                "> 焦点 {} {} ",
                self.active_scope(),
                self.look.icon(Icon::Dot)
            )
        } else {
            String::new()
        }
    }

    pub(super) fn bound_action(&self, key: KeyEvent) -> Option<Action> {
        let spec = crate::keys::KeySpec::from_key_event(key);
        // Reserved keys are intrinsic even if a future caller supplies a bad map.
        if spec.is_some_and(|k| k.is_reserved()) {
            return None;
        }
        // Text owners keep their text (T08S1-R-104): the key-settings and list-search fields edit it, the 1x1
        // diagnosis forwards it to the layer beneath, and the Plan question gives it to the editor, whose scope
        // validation keeps free of text and editing keys.
        let text = spec.is_some_and(|k| k.is_text_input() || k.is_editing_key());
        let scope = match self.stack.last() {
            Some(
                Layer::Keybindings | Layer::ListSearch | Layer::BlockSearch | Layer::Diagnosis,
            ) if text => {
                return None;
            }
            Some(Layer::Question) if text => Scope::Editor,
            _ => self.active_scope(),
        };
        self.keymap
            .resolve_event(scope, key)
            .and_then(Action::named)
    }

    /// The effective keys of `action` where `scope` is active (its own bindings and global ones), as every hint
    /// names them (T08S1-R-106).
    pub(super) fn key_hint(&self, action: Action, scope: Scope) -> String {
        let id = action.spec().id;
        let keys: Vec<String> = self
            .keymap
            .effective_bindings()
            .iter()
            .filter(|b| b.action == id && (b.scope == scope || b.scope == Scope::Global))
            .map(|b| b.key.canonical_name())
            .collect();
        if keys.is_empty() {
            "未绑定".to_owned()
        } else {
            keys.join("/")
        }
    }

    pub(super) fn toggle_palette(&mut self) {
        match self.stack.last() {
            Some(Layer::Palette) => {
                self.palette = None;
                self.pop_layer(Layer::Palette);
            }
            Some(Layer::Diagnosis) => self.diag_scroll = self.diag_scroll.saturating_add(1),
            _ if self.tiny_frame()
                && matches!(
                    self.stack.last(),
                    None | Some(Layer::Slash | Layer::Search | Layer::Question | Layer::RejectNote)
                ) =>
            {
                self.diag_scroll = 0;
                self.palette = None;
                self.push_layer(Layer::Diagnosis);
            }
            _ => {
                self.status_page = false;
                self.pop_layer(Layer::Status);
                self.palette = Some(0);
                self.push_layer(Layer::Palette);
            }
        }
    }

    pub(super) fn cycle_mode(&mut self) {
        if self.has_run() {
            let id = self.open_exchange("切换模式");
            self.push_request(id, Request::CycleMode);
        } else {
            self.mode = self.next_mode();
        }
    }

    pub(super) fn history_search(&mut self) {
        if let Some(search) = self.search.as_mut() {
            let before = search.found.unwrap_or(self.history.entries().len());
            if let Some(i) = self.history.search(&search.query, before) {
                search.found = Some(i);
            }
            self.preview_history();
        } else {
            self.slash = None;
            self.pop_layer(Layer::Slash);
            self.search = Some(Search {
                query: String::new(),
                found: None,
                draft: self.editor.text().to_owned(),
            });
            self.push_layer(Layer::Search);
        }
    }

    pub(super) fn next_focus(&mut self) {
        match self.stack.last().copied() {
            Some(Layer::Palette) => {
                self.palette = Some((self.palette.unwrap_or(0) + 1) % ACTIONS.len())
            }
            Some(Layer::Keybindings) => {
                if let Some(dialog) = &mut self.binding_dialog {
                    dialog.save_focus = !dialog.save_focus;
                }
            }
            Some(Layer::ListSearch) => {
                if let Some(filter) = &mut self.list_filter {
                    let count = filter
                        .rows
                        .iter()
                        .filter(|r| r.contains(filter.input.text()))
                        .count()
                        .max(1);
                    filter.selected = (filter.selected + 1) % count;
                }
            }
            Some(Layer::Question) => {
                let options = self.question_options();
                if !options.is_empty() {
                    let next = self
                        .question_choice
                        .as_ref()
                        .and_then(|(q, c)| {
                            options
                                .iter()
                                .position(|(id, choice, _)| id == q && choice == c)
                        })
                        .map_or(0, |i| (i + 1) % options.len());
                    self.question_choice = Some((options[next].0.clone(), options[next].1.clone()));
                }
            }
            Some(Layer::Target) => {
                if let Some(p) = &mut self.target_picker {
                    p.selected = (p.selected + 1) % p.roles.len().max(1);
                }
            }
            Some(Layer::RunPicker) => {
                if let Some(p) = &mut self.picker {
                    p.selected = (p.selected + 1) % p.runs.len().max(1);
                }
            }
            Some(Layer::Detach) => {
                self.menu = Some((self.menu.unwrap_or(0) + 1) % self.choices().len().max(1))
            }
            // The read-only Timeline keeps the keyboard until Esc returns to the Workspace: giving
            // it to the editor would let typing and Enter submit from a view with no editor (T06S5-R-001).
            Some(Layer::Body) if self.timeline_active() => {}
            Some(Layer::Body) => self.leave_body_focus(),
            Some(Layer::Team | Layer::Focus) => self.enter_body_focus(),
            Some(Layer::Drawer) => {
                let count = self.drawer_lines().len().max(1);
                if let Some(d) = &mut self.drawer {
                    d.scroll = (d.scroll + 1) % count;
                }
                self.focus_visible = true;
            }
            Some(Layer::Status) => {
                let first = self.status_rows.take_first(self.status_scroll);
                self.status_scroll = self.status_rows.next_from(first);
            }
            Some(Layer::Baseline) => {
                self.baseline_scroll =
                    (self.baseline_scroll + 1) % self.baseline_lines().len().max(1)
            }
            Some(Layer::Settings) => {
                if let Some(s) = &mut self.settings {
                    s.scroll(1);
                }
            }
            Some(Layer::Diagnosis) => self.diag_scroll = self.diag_scroll.saturating_add(1),
            Some(Layer::BlockSearch) => {}
            None | Some(Layer::Slash | Layer::Search | Layer::RejectNote) => {
                let text = self.editor.text();
                let candidates: Vec<_> = COMMANDS
                    .iter()
                    .copied()
                    .filter(|c| c.starts_with(text))
                    .collect();
                if self.search.is_none()
                    && self.reject_note.is_none()
                    && text.starts_with('/')
                    && !text.chars().any(char::is_whitespace)
                    && self.editor.cursor_byte() == text.len()
                    && candidates.len() == 1
                    && candidates[0] != text
                {
                    let before = self.editor.revision();
                    self.editor.set(candidates[0]);
                    self.slash = None;
                    self.pop_layer(Layer::Slash);
                    self.confirm_edit(Edit::PaletteInsert, before);
                    self.focus_visible = true;
                    return;
                }
                if let Some(search) = self.search.take() {
                    self.editor.set(&search.draft);
                }
                self.pop_layer(Layer::Search);
                self.slash = None;
                self.pop_layer(Layer::Slash);
                self.enter_body_focus();
            }
        }
    }

    fn enter_body_focus(&mut self) {
        self.focus_bookmark = Some(FocusBookmark {
            identity: self.anchor_identity.clone(),
            pinned: self.anchor_pinned,
            offset: self.anchor_offset,
            scroll: self.body_scroll,
            doc: self.scroll_doc,
        });
        self.push_layer(Layer::Body);
        self.focus_visible = true;
    }

    pub(super) fn leave_body_focus(&mut self) {
        self.pop_layer(Layer::Body);
        if let Some(saved) = self.focus_bookmark.take() {
            self.anchor_identity = saved.identity;
            self.anchor_pinned = saved.pinned;
            self.anchor_offset = saved.offset;
            // The end of the pane is a place of its own; any other is the row at it, in the document it was recorded with.
            let moves = if saved.scroll == 0 || self.body_scroll == 0 {
                saved.scroll != self.body_scroll
            } else {
                saved.doc.wrapping_sub(saved.scroll)
                    != self.scroll_doc.wrapping_sub(self.body_scroll)
            };
            if moves {
                self.end_opening();
            }
            if saved.scroll == 0 {
                self.go_to_end();
            }
            self.body_scroll = saved.scroll;
            self.scroll_doc = saved.doc;
        }
        self.focus_visible = true;
    }

    pub(super) fn body_key(&mut self, key: KeyEvent) {
        if self.timeline_active() {
            self.timeline_key(key);
            return;
        }
        let below = self.stack.iter().rev().nth(1).copied();
        if matches!(key.code, KeyCode::Up | KeyCode::Down | KeyCode::Enter)
            && matches!(below, Some(Layer::Team | Layer::Focus))
        {
            if key.code == KeyCode::Enter {
                self.leave_body_focus();
            }
            if below == Some(Layer::Team) {
                self.team_key(key);
            } else {
                self.focus_key(key);
            }
            return;
        }
        let has_blocks = self.block_actions_live() && !self.block_view_ids().is_empty();
        match key.code {
            // Esc leaves one content block layer first, then the list (CR-028 section 4: one layer per Esc).
            KeyCode::Esc => {
                if !self.blocks.back() {
                    self.leave_body_focus();
                }
            }
            // Up/Down select the view's content blocks (lead ruling Q11); without blocks they scroll as before.
            KeyCode::Up | KeyCode::Down if has_blocks => self.step_block(key.code == KeyCode::Down),
            // Enter opens the selected block; on a failed one it retries (lead ruling Q4).
            KeyCode::Enter if has_blocks => self.open_block(),
            KeyCode::PageUp | KeyCode::PageDown
                if self.block_actions_live() && self.blocks.page(key.code == KeyCode::PageDown) => {
            }
            // Home/End: the selected open block's first or last page (M4-T05 S5b-2: any offset of a body above the
            // 4 MiB bound is reachable, after any eviction).
            KeyCode::Home | KeyCode::End
                if self.block_actions_live() && self.blocks.jump(key.code == KeyCode::End) => {}
            KeyCode::Up | KeyCode::PageUp => self.scroll_body(true),
            KeyCode::Down | KeyCode::PageDown => self.scroll_body(false),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.leave_body_focus();
                self.ctrl_c();
            }
            _ => {}
        }
    }

    pub(super) fn open_keybindings(&mut self) {
        let Some(root) = self.root.as_ref() else {
            self.input_notice("没有项目，无法保存键位");
            return;
        };
        match ui_save::read_snapshot::<KeymapError>(root) {
            Ok(snapshot) => {
                self.binding_dialog = Some(BindingDialog {
                    snapshot,
                    input: Editor::default(),
                    error: None,
                    save_focus: false,
                });
                self.push_layer(Layer::Keybindings);
            }
            Err(error) => self.input_notice(&error.to_string()),
        }
    }

    pub(super) fn binding_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.binding_dialog = None;
                self.pop_layer(Layer::Keybindings);
            }
            KeyCode::Enter => self.save_binding(),
            _ => {
                if let Some(dialog) = &mut self.binding_dialog
                    && !dialog.save_focus
                {
                    dialog.error = edit_field(&mut dialog.input, key);
                }
            }
        }
    }

    fn save_binding(&mut self) {
        let (Some(root), Some(dialog)) = (self.root.as_ref(), self.binding_dialog.as_mut()) else {
            return;
        };
        let parts: Vec<_> = dialog.input.text().split_whitespace().collect();
        if parts.len() != 3 {
            dialog.error = Some("格式：action scope key；例如 palette.open global Ctrl+O".into());
            return;
        }
        let mut overrides = dialog.snapshot.config().ui.keybindings.clone();
        overrides.retain(|b| b.action != parts[0]);
        overrides.push(Keybinding {
            action: parts[0].into(),
            scope: parts[1].into(),
            key: parts[2].into(),
        });
        let result =
            ui_save::save_keybindings_cas(root, &dialog.snapshot, &overrides, |bindings| {
                accepts(&self.keymap, bindings)
            });
        self.finish_key_save(result);
    }

    pub(super) fn reset_keybindings(&mut self) {
        let Some(root) = self.root.as_ref() else {
            self.input_notice("没有项目，无法恢复键位");
            return;
        };
        let result =
            ui_save::restore_default_keybindings(root, |bindings| accepts(&self.keymap, bindings));
        self.finish_key_save(result);
    }

    pub(super) fn finish_key_save(
        &mut self,
        result: Result<ui_save::SaveOutcome, ui_save::UiSaveError<KeyRefusal>>,
    ) {
        let (outcome, warning) = match result {
            Ok(outcome) => (outcome, None),
            Err(ui_save::UiSaveError::CommittedDirSyncFailed { outcome, source }) => {
                (*outcome, Some(format!("目录 fsync 失败：{source}")))
            }
            Err(error) => {
                let message = error.to_string();
                if let Some(dialog) = &mut self.binding_dialog {
                    dialog.error = Some(message);
                } else {
                    self.input_notice(&message);
                }
                return;
            }
        };
        // A directory-fsync warning is already committed: apply its outcome, then reload, never retry d0.
        if let Err(error) = self.keymap.apply_overrides(&outcome.config.ui.keybindings) {
            self.input_notice(&format!("已保存但键位无法应用：{error}"));
            return;
        }
        self.binding_dialog = None;
        self.pop_layer(Layer::Keybindings);
        match self.reload_ui() {
            Ok(_) => self.input_notice(&warning.map_or_else(
                || "键位已保存并重新加载".into(),
                |w| format!("键位已保存并重新加载；{w}"),
            )),
            Err(error) => {
                self.input_notice(&format!("键位已保存，重新加载失败：{error}"));
                self.configuration_error = Some(error);
            }
        }
    }

    pub(super) fn binding_paste(&mut self, text: &str) {
        if let Some(dialog) = &mut self.binding_dialog
            && !dialog.save_focus
        {
            dialog.input.insert(text);
            dialog.error = dialog.input.take_error().map(|e| e.message().to_owned());
        }
    }

    /// The key settings: the focused control, the input or Save, after its `>` in the look's selected style so the
    /// focus keeps a non-colour attribute under NO_COLOR too (ADR-041 decision 80).
    pub(super) fn draw_bindings(&self, frame: &mut Frame, body: Rect) {
        if let Some(dialog) = &self.binding_dialog {
            let mut lines = vec![
                Line::from("action scope key（global / editor / list / dialog）"),
                Line::from("例如 palette.open global Ctrl+O；每次保存替换该 action 的覆盖"),
                selected_line(
                    format!(
                        "{} 输入：{}",
                        if dialog.save_focus { " " } else { ">" },
                        super::super::fold::visible(dialog.input.text())
                    ),
                    !dialog.save_focus,
                    self.look,
                ),
                selected_line(
                    format!(
                        "{} 保存 {dot} Enter 保存 {dot} {} 移焦 {dot} Esc 返回",
                        if dialog.save_focus { ">" } else { " " },
                        self.key_hint(Action::FocusNext, Scope::Dialog),
                        dot = self.look.icon(Icon::Dot),
                    ),
                    dialog.save_focus,
                    self.look,
                ),
            ];
            if let Some(error) = &dialog.error {
                lines.push(Line::from(super::super::fold::visible(error)));
            }
            Self::draw_lines_page(frame, body, " 键位设置 ", lines, 0);
        }
    }

    pub(super) fn open_list_search(&mut self) {
        let rows = if self.drawer.is_some() {
            self.drawer_lines()
        } else if self.view == View::Team {
            self.members()
                .iter()
                .map(|m| Self::member_line(m, self.look.icons))
                .collect()
        } else {
            self.frame_body
                .borrow()
                .lines
                .iter()
                .map(ToString::to_string)
                .collect()
        };
        self.list_filter = Some(ListFilter {
            input: Editor::default(),
            rows,
            selected: 0,
            error: None,
        });
        self.push_layer(Layer::ListSearch);
    }

    pub(super) fn list_search_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            self.list_filter = None;
            self.pop_layer(Layer::ListSearch);
        } else if let Some(filter) = &mut self.list_filter {
            filter.error = edit_field(&mut filter.input, key);
            filter.selected = 0;
        }
    }

    pub(super) fn list_search_paste(&mut self, text: &str) {
        if let Some(filter) = &mut self.list_filter {
            filter.input.insert(text);
            filter.error = filter.input.take_error().map(|e| e.message().to_owned());
            filter.selected = 0;
        }
    }

    pub(super) fn draw_list_search(&self, frame: &mut Frame, body: Rect) {
        if let Some(filter) = &self.list_filter {
            let mut rows: Vec<String> = filter
                .rows
                .iter()
                .filter(|r| r.contains(filter.input.text()))
                .cloned()
                .collect();
            if let Some(error) = &filter.error {
                rows.insert(0, error.clone());
            }
            if rows.is_empty() {
                rows.push("无匹配".into());
            }
            let dot = self.look.icon(Icon::Dot);
            Self::draw_options(
                frame,
                body,
                &format!(
                    " 列表搜索 {dot} 当前已加载行 {dot} {} {dot} Esc 返回 ",
                    super::super::fold::visible(filter.input.text())
                ),
                &rows,
                filter.selected,
                self.look,
            );
        }
    }
}

pub(super) fn edit_field(editor: &mut Editor, key: KeyEvent) -> Option<String> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('c') if ctrl => editor.clear(),
        KeyCode::Char('j') if ctrl => editor.insert("\n"),
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            editor.insert(c.encode_utf8(&mut [0; 4]))
        }
        KeyCode::Backspace => editor.backspace(),
        KeyCode::Delete => editor.delete(),
        KeyCode::Left => editor.left(),
        KeyCode::Right => editor.right(),
        KeyCode::Home => editor.home(),
        KeyCode::End => editor.end(),
        _ => {}
    }
    editor.take_error().map(|e| e.message().to_owned())
}

#[cfg(test)]
impl BindingDialog {
    pub(super) fn field(&self) -> &str {
        self.input.text()
    }

    pub(super) fn error_text(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

#[cfg(test)]
impl ListFilter {
    pub(super) fn field(&self) -> &str {
        self.input.text()
    }
}
