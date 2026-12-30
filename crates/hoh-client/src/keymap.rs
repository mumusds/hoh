//! Scope-aware keymap validation and resolution (REQ-016, CR-028 §4, decisions Q10/Q11).
//!
//! Parametrised by the caller's known action list and palette-open action ID (the final canonical action IDs come
//! from M4-T02 S5). Validates every binding whole before mutating any effective map:
//! - Rejects unknown action, unknown scope, unknown/unproducible key, reserved keys (`Ctrl+C`, `Esc`, `Enter`,
//!   `Ctrl+J`), text input (unmodified or Shift-only printable keys, `Space` included) and editing keys
//!   (`Backspace`, `Delete`, `Left`, `Right`, `Home`, `End`) in `editor` or `global` scope, navigation keys (`Up`,
//!   `Down`, `PageUp`, `PageDown`) in every scope, and any key overlapping a layer's declared intrinsic key
//!   ([`KeymapSchema::with_intrinsic_keys`]; ADR-041 d79).
//! - Rejects same-scope same-key conflicts and any `global` binding overlapping an active scope (`editor`, `list`,
//!   `dialog`), carrying `{ a: { action, scope, key }, b: { action, scope, key } }` details.
//! - Allows the same key in mutually exclusive scopes (`editor`/`list`/`dialog`).
//! - Requires the command palette action to keep a working `global` binding (allowing rebinding to a free global key
//!   such as `Ctrl+O` and rejecting maps that leave the palette without a working global entry).
//! - Any refused map leaves the effective map unchanged field by field.

use crate::keys::KeySpec;
use hoh_core::config::Keybinding;
use ratatui::crossterm::event::{KeyEvent, KeyEventKind};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;

/// The scope in which a keybinding applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Global,
    Editor,
    List,
    Dialog,
}

impl Scope {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "global" => Some(Self::Global),
            "editor" => Some(Self::Editor),
            "list" => Some(Self::List),
            "dialog" => Some(Self::Dialog),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Editor => "editor",
            Self::List => "list",
            Self::Dialog => "dialog",
        }
    }

    /// Whether two scopes can be active at the same time (same scope, or either is `Global`).
    pub const fn overlaps(self, other: Self) -> bool {
        matches!((self, other), (Self::Global, _) | (_, Self::Global))
            || (self as u8) == (other as u8)
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A validated, normalised binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub action: String,
    pub scope: Scope,
    pub key: KeySpec,
}

/// One side of a binding conflict, carrying exact `action`, `scope`, and canonical `key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingDetail {
    pub action: String,
    pub scope: String,
    pub key: String,
}

/// Structured conflict details `{ a: { action, scope, key }, b: { action, scope, key } }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictDetails {
    pub a: BindingDetail,
    pub b: BindingDetail,
}

/// Why a keymap or override set was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeymapError {
    UnknownScope {
        action: String,
        scope: String,
        key: String,
    },
    UnknownAction {
        action: String,
        scope: String,
        key: String,
    },
    UnknownKey {
        action: String,
        scope: String,
        key: String,
        reason: String,
    },
    ReservedKey {
        action: String,
        scope: String,
        key: String,
    },
    ScopeDisallowedKey {
        action: String,
        scope: String,
        key: String,
        reason: String,
    },
    Conflict(Box<ConflictDetails>),
    MissingPaletteGlobalKey {
        action: String,
    },
    PaletteMoved(Box<BindingDetail>),
}

impl KeymapError {
    /// At the load and save boundaries the original spelling and order of the overrides
    /// are available. Replacing an action removes its defaults in *all* scopes.
    pub(crate) fn with_overrides(self, overrides: &[Keybinding]) -> Self {
        if let Self::MissingPaletteGlobalKey { action } = &self
            && let Some(binding) = overrides.iter().find(|b| b.action == *action)
        {
            return Self::PaletteMoved(Box::new(BindingDetail {
                action: binding.action.clone(),
                scope: binding.scope.clone(),
                key: binding.key.clone(),
            }));
        }
        self
    }

    /// Conflict details when this error is a binding conflict.
    pub fn conflict_details(&self) -> Option<&ConflictDetails> {
        match self {
            Self::Conflict(details) => Some(details),
            _ => None,
        }
    }

    /// Structured JSON details for diagnostics and error reporting.
    pub fn details_json(&self) -> serde_json::Value {
        match self {
            Self::UnknownScope { action, scope, key } => serde_json::json!({
                "kind": "unknown_scope",
                "action": action,
                "scope": scope,
                "key": key,
                "allowed_scopes": hoh_core::config::KEYBINDING_SCOPES,
            }),
            Self::UnknownAction { action, scope, key } => serde_json::json!({
                "kind": "unknown_action",
                "action": action,
                "scope": scope,
                "key": key,
            }),
            Self::UnknownKey {
                action,
                scope,
                key,
                reason,
            } => serde_json::json!({
                "kind": "unknown_key",
                "action": action,
                "scope": scope,
                "key": key,
                "reason": reason,
            }),
            Self::ReservedKey { action, scope, key } => serde_json::json!({
                "kind": "reserved_key",
                "action": action,
                "scope": scope,
                "key": key,
            }),
            Self::ScopeDisallowedKey {
                action,
                scope,
                key,
                reason,
            } => serde_json::json!({
                "kind": "scope_disallowed_key",
                "action": action,
                "scope": scope,
                "key": key,
                "reason": reason,
            }),
            Self::Conflict(details) => serde_json::json!({
                "a": {
                    "action": details.a.action,
                    "scope": details.a.scope,
                    "key": details.a.key,
                },
                "b": {
                    "action": details.b.action,
                    "scope": details.b.scope,
                    "key": details.b.key,
                },
            }),
            Self::MissingPaletteGlobalKey { action } => serde_json::json!({
                "kind": "missing_palette_global_key",
                "action": action,
                "scope": Scope::Global.as_str(),
                "key": null,
                "missing": {"action": action, "scope": Scope::Global.as_str()},
            }),
            Self::PaletteMoved(binding) => serde_json::json!({
                "kind": "missing_palette_global_key",
                "action": binding.action,
                "scope": binding.scope,
                "key": binding.key,
                "missing": {"action": binding.action, "scope": Scope::Global.as_str()},
            }),
        }
    }
}

impl fmt::Display for KeymapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownScope { action, scope, key } => write!(
                f,
                "unknown scope \"{scope}\" for action \"{action}\" key \"{key}\" (allowed: global, editor, list, dialog)"
            ),
            Self::UnknownAction { action, scope, key } => {
                write!(
                    f,
                    "unknown action \"{action}\" in scope \"{scope}\" key \"{key}\""
                )
            }
            Self::UnknownKey {
                action,
                scope,
                key,
                reason,
            } => write!(
                f,
                "unknown key \"{key}\" for action \"{action}\" in scope \"{scope}\": {reason}"
            ),
            Self::ReservedKey { action, scope, key } => write!(
                f,
                "reserved key \"{key}\" cannot be rebound (action \"{action}\", scope \"{scope}\")"
            ),
            Self::ScopeDisallowedKey {
                action,
                scope,
                key,
                reason,
            } => write!(
                f,
                "key \"{key}\" is disallowed in scope \"{scope}\" for action \"{action}\": {reason}"
            ),
            Self::Conflict(details) => write!(
                f,
                "keybinding conflict: ({}, {}, {}) overlaps ({}, {}, {})",
                details.a.action,
                details.a.scope,
                details.a.key,
                details.b.action,
                details.b.scope,
                details.b.key
            ),
            Self::PaletteMoved(binding) => write!(
                f,
                "command palette action \"{}\" must keep a working global keybinding. The override ({}, {}, {}) took it away",
                binding.action, binding.action, binding.scope, binding.key
            ),
            Self::MissingPaletteGlobalKey { action } => write!(
                f,
                "command palette action \"{action}\" must keep a working global keybinding"
            ),
        }
    }
}

impl std::error::Error for KeymapError {}

/// Parametrised schema of known actions, the command palette open action, and built-in default bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapSchema {
    known_actions: Vec<String>,
    palette_action: String,
    defaults: Vec<Binding>,
    intrinsic: Vec<IntrinsicKey>,
}

/// A key a layer handles itself (for example a dialog's own letter); no binding may overlap its scope.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IntrinsicKey {
    scope: Scope,
    key: KeySpec,
    reason: String,
}

impl KeymapSchema {
    pub fn new<I, S>(
        known_actions: I,
        palette_action: impl Into<String>,
        defaults: &[Keybinding],
    ) -> Result<Self, KeymapError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut known = Vec::new();
        let mut seen = HashSet::new();
        for action in known_actions {
            let action = action.into();
            if seen.insert(action.clone()) {
                known.push(action);
            }
        }
        let palette_action = palette_action.into();
        if !seen.contains(&palette_action) {
            return Err(KeymapError::UnknownAction {
                action: palette_action,
                scope: Scope::Global.as_str().to_owned(),
                key: String::new(),
            });
        }
        let defaults = validate_complete_inner(&known, &palette_action, defaults)?;
        Ok(Self {
            known_actions: known,
            palette_action,
            defaults,
            intrinsic: Vec::new(),
        })
    }

    /// Declares the keys layers handle themselves as `(scope, key, reason)`: a binding whose scope overlaps one is
    /// refused with [`KeymapError::ScopeDisallowedKey`], defaults included.
    pub fn with_intrinsic_keys(
        mut self,
        keys: &[(Scope, &str, &str)],
    ) -> Result<Self, KeymapError> {
        for (scope, key, reason) in keys {
            let spec = KeySpec::parse(key).map_err(|err| KeymapError::UnknownKey {
                action: String::new(),
                scope: scope.as_str().to_owned(),
                key: (*key).to_owned(),
                reason: err.reason,
            })?;
            self.intrinsic.push(IntrinsicKey {
                scope: *scope,
                key: spec,
                reason: (*reason).to_owned(),
            });
        }
        for binding in &self.defaults {
            refuse_intrinsic(&self.intrinsic, binding)?;
        }
        Ok(self)
    }

    pub fn known_actions(&self) -> &[String] {
        &self.known_actions
    }

    pub fn palette_action(&self) -> &str {
        &self.palette_action
    }

    pub fn defaults(&self) -> &[Binding] {
        &self.defaults
    }
}

/// Validated effective keymap with atomic override application and `(scope, key)` lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    schema: KeymapSchema,
    overrides: Vec<Binding>,
    effective: Vec<Binding>,
    index: HashMap<(Scope, KeySpec), String>,
}

impl Keymap {
    pub fn from_schema(schema: KeymapSchema) -> Self {
        let effective = schema.defaults.clone();
        let index = build_index(&effective);
        Self {
            schema,
            overrides: Vec::new(),
            effective,
            index,
        }
    }

    pub fn from_schema_with_overrides(
        schema: KeymapSchema,
        overrides: &[Keybinding],
    ) -> Result<Self, KeymapError> {
        let mut map = Self::from_schema(schema);
        map.apply_overrides(overrides)?;
        Ok(map)
    }

    /// Validate `overrides` over the schema defaults without mutating `self`.
    /// Suitable for passing into `ui_save`'s validation callback before the atomic commit completes;
    /// callers apply the returned outcome after `Ok` or `CommittedDirSyncFailed` (already renamed),
    /// then reload the client configuration. A pre-commit error leaves the live map unchanged.
    pub fn validate_overrides(
        &self,
        overrides: &[Keybinding],
    ) -> Result<Vec<Binding>, KeymapError> {
        let (_, effective) = self.compute_overrides(overrides)?;
        Ok(effective)
    }

    /// Validate `overrides` over the schema defaults; only replaces the effective map on `Ok`.
    pub fn apply_overrides(&mut self, overrides: &[Keybinding]) -> Result<(), KeymapError> {
        let (parsed_overrides, candidate) = self.compute_overrides(overrides)?;
        let index = build_index(&candidate);

        self.overrides = parsed_overrides;
        self.effective = candidate;
        self.index = index;
        Ok(())
    }

    fn compute_overrides(
        &self,
        overrides: &[Keybinding],
    ) -> Result<(Vec<Binding>, Vec<Binding>), KeymapError> {
        let known: HashSet<&str> = self
            .schema
            .known_actions
            .iter()
            .map(String::as_str)
            .collect();
        let mut parsed_overrides = Vec::with_capacity(overrides.len());
        for raw in overrides {
            let binding = parse_binding(&known, raw)?;
            refuse_intrinsic(&self.schema.intrinsic, &binding)?;
            parsed_overrides.push(binding);
        }

        let overridden_actions: HashSet<&str> =
            parsed_overrides.iter().map(|b| b.action.as_str()).collect();
        let mut candidate = Vec::with_capacity(self.schema.defaults.len() + parsed_overrides.len());
        for default_binding in &self.schema.defaults {
            if !overridden_actions.contains(default_binding.action.as_str()) {
                candidate.push(default_binding.clone());
            }
        }
        candidate.extend(parsed_overrides.iter().cloned());

        validate_effective_bindings(&candidate, &self.schema.palette_action)?;
        Ok((parsed_overrides, candidate))
    }

    /// Validate a complete list of bindings directly against a known action list and palette action.
    pub fn validate_complete<I, S>(
        known_actions: I,
        palette_action: &str,
        bindings: &[Keybinding],
    ) -> Result<Vec<Binding>, KeymapError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let known: Vec<String> = known_actions.into_iter().map(Into::into).collect();
        validate_complete_inner(&known, palette_action, bindings)
    }

    /// Restore the effective map to the schema defaults (clearing all overrides).
    pub fn reset_to_defaults(&mut self) {
        self.overrides.clear();
        self.effective = self.schema.defaults.clone();
        self.index = build_index(&self.effective);
    }

    /// Look up the action bound to `key` in `scope`, falling back to `Scope::Global`.
    pub fn resolve(&self, scope: Scope, key: KeySpec) -> Option<&str> {
        if key.is_reserved() {
            return None;
        }
        self.index
            .get(&(scope, key))
            .or_else(|| {
                (scope != Scope::Global)
                    .then(|| self.index.get(&(Scope::Global, key)))
                    .flatten()
            })
            .map(String::as_str)
    }

    /// Convenience lookup from a decoded `KeyEvent`; resolves `KeyEventKind::Press` only.
    pub fn resolve_event(&self, scope: Scope, event: KeyEvent) -> Option<&str> {
        if event.kind != KeyEventKind::Press {
            return None;
        }
        let spec = KeySpec::from_key_event(event)?;
        self.resolve(scope, spec)
    }

    pub fn effective_bindings(&self) -> &[Binding] {
        &self.effective
    }

    pub fn overrides(&self) -> &[Binding] {
        &self.overrides
    }

    pub fn known_actions(&self) -> &[String] {
        self.schema.known_actions()
    }

    /// All active global keys currently bound to the command palette action.
    pub fn palette_global_keys(&self) -> Vec<KeySpec> {
        self.effective
            .iter()
            .filter(|b| b.action == self.schema.palette_action && b.scope == Scope::Global)
            .map(|b| b.key)
            .collect()
    }
}

fn validate_complete_inner(
    known_actions: &[String],
    palette_action: &str,
    bindings: &[Keybinding],
) -> Result<Vec<Binding>, KeymapError> {
    let known: HashSet<&str> = known_actions.iter().map(String::as_str).collect();
    let mut parsed = Vec::with_capacity(bindings.len());
    for raw in bindings {
        parsed.push(parse_binding(&known, raw)?);
    }
    validate_effective_bindings(&parsed, palette_action)?;
    Ok(parsed)
}

fn parse_binding(known_actions: &HashSet<&str>, raw: &Keybinding) -> Result<Binding, KeymapError> {
    let Some(scope) = Scope::parse(&raw.scope) else {
        return Err(KeymapError::UnknownScope {
            action: raw.action.clone(),
            scope: raw.scope.clone(),
            key: raw.key.clone(),
        });
    };
    if !known_actions.contains(raw.action.as_str()) {
        return Err(KeymapError::UnknownAction {
            action: raw.action.clone(),
            scope: scope.as_str().to_owned(),
            key: raw.key.clone(),
        });
    }
    let key = KeySpec::parse(&raw.key).map_err(|err| KeymapError::UnknownKey {
        action: raw.action.clone(),
        scope: scope.as_str().to_owned(),
        key: raw.key.clone(),
        reason: err.reason,
    })?;
    if key.is_reserved() {
        return Err(KeymapError::ReservedKey {
            action: raw.action.clone(),
            scope: scope.as_str().to_owned(),
            key: key.canonical_name(),
        });
    }
    let disallowed = |reason: &str| KeymapError::ScopeDisallowedKey {
        action: raw.action.clone(),
        scope: scope.as_str().to_owned(),
        key: key.canonical_name(),
        reason: reason.to_owned(),
    };
    if matches!(scope, Scope::Editor | Scope::Global) {
        if key.is_text_input() {
            return Err(disallowed(
                "printable keys are editor text; they are only allowed outside editor and global scopes",
            ));
        }
        if key.is_editing_key() {
            return Err(disallowed(
                "editing keys (Backspace, Delete, Left, Right, Home, End) belong to the editor; they are only \
                 allowed outside editor and global scopes",
            ));
        }
    }
    if key.is_navigation_key() {
        return Err(disallowed(
            "navigation keys (Up, Down, PageUp, PageDown) belong to every layer and cannot be bound",
        ));
    }
    Ok(Binding {
        action: raw.action.clone(),
        scope,
        key,
    })
}

fn refuse_intrinsic(intrinsic: &[IntrinsicKey], binding: &Binding) -> Result<(), KeymapError> {
    match intrinsic
        .iter()
        .find(|own| own.key == binding.key && own.scope.overlaps(binding.scope))
    {
        Some(own) => Err(KeymapError::ScopeDisallowedKey {
            action: binding.action.clone(),
            scope: binding.scope.as_str().to_owned(),
            key: binding.key.canonical_name(),
            reason: own.reason.clone(),
        }),
        None => Ok(()),
    }
}

fn validate_effective_bindings(
    bindings: &[Binding],
    palette_action: &str,
) -> Result<(), KeymapError> {
    for (i, a) in bindings.iter().enumerate() {
        for b in &bindings[i + 1..] {
            if a.key == b.key && a.scope.overlaps(b.scope) {
                return Err(KeymapError::Conflict(Box::new(ConflictDetails {
                    a: BindingDetail {
                        action: a.action.clone(),
                        scope: a.scope.as_str().to_owned(),
                        key: a.key.canonical_name(),
                    },
                    b: BindingDetail {
                        action: b.action.clone(),
                        scope: b.scope.as_str().to_owned(),
                        key: b.key.canonical_name(),
                    },
                })));
            }
        }
    }
    let has_palette_global = bindings
        .iter()
        .any(|b| b.action == palette_action && b.scope == Scope::Global);
    if !has_palette_global {
        return Err(KeymapError::MissingPaletteGlobalKey {
            action: palette_action.to_owned(),
        });
    }
    Ok(())
}

fn build_index(effective: &[Binding]) -> HashMap<(Scope, KeySpec), String> {
    effective
        .iter()
        .map(|b| ((b.scope, b.key), b.action.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const TEST_ACTIONS: [&str; 5] = [
        "list.copy",
        "list.search",
        "mode.cycle",
        "palette.open",
        "keybindings.reset",
    ];

    fn kb(action: &str, scope: &str, key: &str) -> Keybinding {
        Keybinding {
            action: action.to_owned(),
            scope: scope.to_owned(),
            key: key.to_owned(),
        }
    }

    fn test_schema() -> R<KeymapSchema> {
        let defaults = [
            kb("list.copy", "list", "y"),
            kb("list.search", "list", "/"),
            kb("mode.cycle", "global", "Shift+Tab"),
            kb("palette.open", "global", "Ctrl+P"),
        ];
        Ok(KeymapSchema::new(TEST_ACTIONS, "palette.open", &defaults)?)
    }

    #[test]
    fn defaults_resolve_in_their_scope_and_global_applies_to_all_active_scopes() -> R {
        let map = Keymap::from_schema(test_schema()?);
        let y = KeySpec::parse("y")?;
        let slash = KeySpec::parse("/")?;
        let ctrl_p = KeySpec::parse("Ctrl+P")?;
        let shift_tab = KeySpec::parse("Shift+Tab")?;

        assert_eq!(map.resolve(Scope::List, y), Some("list.copy"));
        assert_eq!(map.resolve(Scope::Editor, y), None);
        assert_eq!(map.resolve(Scope::Dialog, y), None);
        assert_eq!(map.resolve(Scope::List, slash), Some("list.search"));
        assert_eq!(map.resolve(Scope::Editor, slash), None);

        for scope in [Scope::Global, Scope::Editor, Scope::List, Scope::Dialog] {
            assert_eq!(map.resolve(scope, ctrl_p), Some("palette.open"));
            assert_eq!(map.resolve(scope, shift_tab), Some("mode.cycle"));
        }
        assert_eq!(map.palette_global_keys(), vec![ctrl_p]);
        assert_eq!(map.known_actions().len(), TEST_ACTIONS.len());
        Ok(())
    }

    #[test]
    fn rebinding_action_replaces_default_and_reset_restores_defaults() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        map.apply_overrides(&[kb("list.copy", "list", "c")])?;

        assert_eq!(
            map.resolve(Scope::List, KeySpec::parse("c")?),
            Some("list.copy")
        );
        assert_eq!(map.resolve(Scope::List, KeySpec::parse("y")?), None);

        map.reset_to_defaults();
        assert_eq!(
            map.resolve(Scope::List, KeySpec::parse("y")?),
            Some("list.copy")
        );
        assert_eq!(map.resolve(Scope::List, KeySpec::parse("c")?), None);
        Ok(())
    }

    #[test]
    fn moving_palette_to_free_ctrl_o_is_allowed_and_frees_ctrl_p() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        map.apply_overrides(&[
            kb("palette.open", "global", "Ctrl+O"),
            kb("list.search", "list", "Ctrl+F"),
        ])?;

        let ctrl_o = KeySpec::parse("Ctrl+O")?;
        let ctrl_p = KeySpec::parse("Ctrl+P")?;
        let ctrl_f = KeySpec::parse("Ctrl+F")?;

        assert_eq!(map.resolve(Scope::Global, ctrl_o), Some("palette.open"));
        assert_eq!(map.resolve(Scope::Editor, ctrl_o), Some("palette.open"));
        assert_eq!(map.resolve(Scope::Global, ctrl_p), None);
        assert_eq!(map.resolve(Scope::List, ctrl_f), Some("list.search"));
        assert_eq!(map.resolve(Scope::List, KeySpec::parse("/")?), None);
        assert_eq!(map.palette_global_keys(), vec![ctrl_o]);

        // Reusing now-freed Ctrl+P for another action is also valid.
        map.apply_overrides(&[
            kb("palette.open", "global", "Ctrl+O"),
            kb("keybindings.reset", "dialog", "Ctrl+P"),
        ])?;
        assert_eq!(
            map.resolve(Scope::Dialog, ctrl_p),
            Some("keybindings.reset")
        );
        Ok(())
    }

    #[test]
    fn same_key_in_mutually_exclusive_scopes_is_allowed() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        map.apply_overrides(&[
            kb("list.copy", "list", "Ctrl+K"),
            kb("list.search", "editor", "Ctrl+K"),
            kb("keybindings.reset", "dialog", "Ctrl+K"),
        ])?;

        let ctrl_k = KeySpec::parse("Ctrl+K")?;
        assert_eq!(map.resolve(Scope::List, ctrl_k), Some("list.copy"));
        assert_eq!(map.resolve(Scope::Editor, ctrl_k), Some("list.search"));
        assert_eq!(
            map.resolve(Scope::Dialog, ctrl_k),
            Some("keybindings.reset")
        );
        assert_eq!(map.resolve(Scope::Global, ctrl_k), None);
        Ok(())
    }

    #[test]
    fn same_scope_same_key_conflict_is_refused_with_exact_details_and_leaves_map_unchanged() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        // Apply a valid override first so we verify non-default state stays field-for-field identical.
        map.apply_overrides(&[kb("list.copy", "list", "c")])?;
        let before = map.clone();

        let err = match map
            .apply_overrides(&[kb("list.copy", "list", "c"), kb("list.search", "list", "c")])
        {
            Ok(()) => panic!("expected same-scope conflict to fail"),
            Err(e) => e,
        };
        assert_eq!(
            err.conflict_details(),
            Some(&ConflictDetails {
                a: BindingDetail {
                    action: "list.copy".to_owned(),
                    scope: "list".to_owned(),
                    key: "c".to_owned(),
                },
                b: BindingDetail {
                    action: "list.search".to_owned(),
                    scope: "list".to_owned(),
                    key: "c".to_owned(),
                },
            })
        );
        assert_eq!(
            err.details_json(),
            serde_json::json!({
                "a": { "action": "list.copy", "scope": "list", "key": "c" },
                "b": { "action": "list.search", "scope": "list", "key": "c" },
            })
        );
        assert_eq!(
            map, before,
            "refused map must leave effective map unchanged"
        );

        // Normalised equivalent keys (Shift+n vs N) also collide in the same scope.
        let norm_err = match map.apply_overrides(&[
            kb("list.copy", "list", "Shift+n"),
            kb("list.search", "list", "N"),
        ]) {
            Ok(()) => panic!("expected normalised Shift+n vs N conflict"),
            Err(e) => e,
        };
        assert_eq!(
            norm_err.conflict_details(),
            Some(&ConflictDetails {
                a: BindingDetail {
                    action: "list.copy".to_owned(),
                    scope: "list".to_owned(),
                    key: "N".to_owned(),
                },
                b: BindingDetail {
                    action: "list.search".to_owned(),
                    scope: "list".to_owned(),
                    key: "N".to_owned(),
                },
            })
        );
        assert_eq!(map, before);
        Ok(())
    }

    #[test]
    fn global_overlapping_active_scope_is_refused_with_exact_details() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        let before = map.clone();

        for active_scope in ["editor", "list", "dialog"] {
            let err = match map.apply_overrides(&[kb("list.copy", active_scope, "Ctrl+P")]) {
                Ok(()) => panic!("expected global/{active_scope} overlap to fail"),
                Err(e) => e,
            };
            assert_eq!(
                err.conflict_details(),
                Some(&ConflictDetails {
                    a: BindingDetail {
                        action: "palette.open".to_owned(),
                        scope: "global".to_owned(),
                        key: "Ctrl+P".to_owned(),
                    },
                    b: BindingDetail {
                        action: "list.copy".to_owned(),
                        scope: active_scope.to_owned(),
                        key: "Ctrl+P".to_owned(),
                    },
                })
            );
            assert_eq!(map, before);
        }
        Ok(())
    }

    #[test]
    fn unknown_key_action_scope_and_editor_punctuation_are_refused() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        let before = map.clone();

        let bad_scope = map.apply_overrides(&[kb("list.copy", "sidebar", "c")]);
        assert!(matches!(
            bad_scope,
            Err(KeymapError::UnknownScope { ref action, ref scope, ref key })
                if action == "list.copy" && scope == "sidebar" && key == "c"
        ));
        assert_eq!(map, before);

        let bad_action = map.apply_overrides(&[kb("unknown.action", "list", "c")]);
        assert!(matches!(
            bad_action,
            Err(KeymapError::UnknownAction { ref action, ref scope, ref key })
                if action == "unknown.action" && scope == "list" && key == "c"
        ));
        assert_eq!(map, before);

        for bad_key in ["Ctrl+Shift+O", "Super+K", "Alt+Enter", "F5", "NotAKey"] {
            let res = map.apply_overrides(&[kb("list.copy", "list", bad_key)]);
            assert!(
                matches!(
                    res,
                    Err(KeymapError::UnknownKey { ref action, ref scope, ref key, .. })
                        if action == "list.copy" && scope == "list" && key == bad_key
                ),
                "expected UnknownKey for {bad_key}: {res:?}"
            );
            assert_eq!(map, before);
        }

        for punct in ["/", "?", ".", ","] {
            for disallowed_scope in ["editor", "global"] {
                let res = map.apply_overrides(&[kb("list.search", disallowed_scope, punct)]);
                assert!(
                    matches!(
                        res,
                        Err(KeymapError::ScopeDisallowedKey { ref action, ref scope, ref key, .. })
                            if action == "list.search" && scope == disallowed_scope && key == punct
                    ),
                    "expected ScopeDisallowedKey for {punct} in {disallowed_scope}: {res:?}"
                );
                assert_eq!(map, before);
            }
        }
        Ok(())
    }

    /// T08S1-R-103: text belongs to its owner. Unmodified printable keys (letters, Shift+letters, digits,
    /// punctuation, Space) and editing keys (Backspace, Delete, Left, Right, Home, End, with any modifier) are refused
    /// in the editor and global scopes; the list and dialog scopes keep their letter hotkeys.
    #[test]
    fn s1_103_editor_text_and_editing_keys_are_refused_in_editor_and_global() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        let before = map.clone();
        for key in [
            "n",
            "Q",
            "Shift+q",
            "7",
            "Space",
            "/",
            "Backspace",
            "Delete",
            "Ctrl+Delete",
            "Left",
            "Shift+Right",
            "Home",
            "Ctrl+End",
        ] {
            for in_scope in ["editor", "global"] {
                let res = map.apply_overrides(&[kb("list.copy", in_scope, key)]);
                assert!(
                    matches!(res, Err(KeymapError::ScopeDisallowedKey { ref scope, .. }) if scope == in_scope),
                    "{key} in {in_scope}: {res:?}"
                );
                assert_eq!(map, before);
            }
        }
        for key in ["n", "Q", "7", "Space", "Left", "Home", "Delete"] {
            map.apply_overrides(&[kb("list.copy", "list", key)])?;
            map.apply_overrides(&[kb("list.copy", "dialog", key)])?;
        }
        Ok(())
    }

    /// T08S1-R-107: Up, Down, PageUp and PageDown are every layer's own navigation (history and paging in the
    /// editor, scrolling in lists, selection in dialogs); a binding of one is refused in every scope.
    #[test]
    fn s1_107_navigation_keys_are_refused_in_every_scope() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        let before = map.clone();
        for key in [
            "Up",
            "Down",
            "PageUp",
            "PageDown",
            "Ctrl+Up",
            "Shift+PageDown",
        ] {
            for scope in ["global", "editor", "list", "dialog"] {
                let res = map.apply_overrides(&[kb("list.copy", scope, key)]);
                assert!(
                    matches!(res, Err(KeymapError::ScopeDisallowedKey { .. })),
                    "{key} in {scope}: {res:?}"
                );
                assert_eq!(map, before);
            }
        }
        Ok(())
    }

    #[test]
    fn rebinding_reserved_keys_is_refused() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        let before = map.clone();

        for (raw, canonical) in [
            ("Ctrl+C", "Ctrl+C"),
            ("ctrl+c", "Ctrl+C"),
            ("Esc", "Esc"),
            ("Enter", "Enter"),
            ("Ctrl+J", "Ctrl+J"),
        ] {
            let res = map.apply_overrides(&[kb("list.copy", "list", raw)]);
            assert_eq!(
                res,
                Err(KeymapError::ReservedKey {
                    action: "list.copy".to_owned(),
                    scope: "list".to_owned(),
                    key: canonical.to_owned(),
                })
            );
            assert_eq!(map, before);
        }
        Ok(())
    }

    #[test]
    fn leaving_palette_without_working_global_key_is_refused() -> R {
        let mut map = Keymap::from_schema(test_schema()?);
        let before = map.clone();

        // Moving palette.open out of global scope leaves no working global entry.
        for non_global in ["editor", "list", "dialog"] {
            let res = map.apply_overrides(&[kb("palette.open", non_global, "Ctrl+O")]);
            assert_eq!(
                res,
                Err(KeymapError::MissingPaletteGlobalKey {
                    action: "palette.open".to_owned(),
                }),
                "moving palette to {non_global} must be refused"
            );
            assert_eq!(map, before);
        }

        // Complete map with no palette.open entry at all is also refused.
        let complete = Keymap::validate_complete(
            TEST_ACTIONS,
            "palette.open",
            &[
                kb("list.copy", "list", "y"),
                kb("mode.cycle", "global", "Shift+Tab"),
            ],
        );
        assert_eq!(
            complete,
            Err(KeymapError::MissingPaletteGlobalKey {
                action: "palette.open".to_owned(),
            })
        );
        Ok(())
    }

    #[test]
    fn keymap_validation_integrates_with_atomic_ui_save_and_refuses_conflicts_byte_identically() -> R
    {
        use hoh_core::config::{FILE, ui_save};

        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join(".hoh"))?;
        let initial = concat!(
            "# keep header\n",
            "config_version = \"1.0\"\n",
            "[ui]\n",
            "mode_cycle = [\"PLAN\", \"AUTO\"]\n",
            "icons = \"ascii\"\n",
        );
        let path = dir.path().join(FILE);
        std::fs::write(&path, initial)?;

        let schema = test_schema()?;
        let mut map = Keymap::from_schema(schema.clone());

        // Validate without mutating the live map; a post-rename warning also carries a committed outcome.
        let valid_overrides = vec![
            kb("list.copy", "list", "c"),
            kb("palette.open", "global", "Ctrl+O"),
        ];
        let outcome = match ui_save::update_keybindings(dir.path(), &valid_overrides, |kbs| {
            map.validate_overrides(kbs).map(|_| ())
        }) {
            Ok(outcome) => outcome,
            Err(ui_save::UiSaveError::CommittedDirSyncFailed { outcome, .. }) => *outcome,
            Err(error) => return Err(error.into()),
        };
        map.apply_overrides(&outcome.config.ui.keybindings)?;
        assert_eq!(outcome.config.ui.keybindings, valid_overrides);
        assert_eq!(
            map.resolve(Scope::List, KeySpec::parse("c")?),
            Some("list.copy")
        );
        assert_eq!(
            map.resolve(Scope::Global, KeySpec::parse("Ctrl+O")?),
            Some("palette.open")
        );

        let saved_bytes = std::fs::read(&path)?;
        let map_before_conflict = map.clone();

        // Conflicting save is refused with exact {a, b} details, leaving file and map unchanged.
        let conflicting = vec![kb("list.copy", "list", "c"), kb("list.search", "list", "c")];
        let err = match ui_save::update_keybindings(dir.path(), &conflicting, |kbs| {
            map.validate_overrides(kbs).map(|_| ())
        }) {
            Ok(out) => panic!("expected conflict refusal, got {out:?}"),
            Err(e) => e,
        };
        match err {
            ui_save::UiSaveError::InvalidKeymap(ref km_err) => {
                assert_eq!(
                    km_err.conflict_details(),
                    Some(&ConflictDetails {
                        a: BindingDetail {
                            action: "list.copy".to_owned(),
                            scope: "list".to_owned(),
                            key: "c".to_owned(),
                        },
                        b: BindingDetail {
                            action: "list.search".to_owned(),
                            scope: "list".to_owned(),
                            key: "c".to_owned(),
                        },
                    })
                );
            }
            other => panic!("expected InvalidKeymap, got {other:?}"),
        }
        assert_eq!(std::fs::read(&path)?, saved_bytes);
        assert_eq!(map, map_before_conflict);

        // Restore defaults clears only ui.keybindings, preserving mode_cycle/icons/comments;
        // apply to the live map after a committed outcome, including a directory-fsync warning.
        let restored = match ui_save::restore_default_keybindings(dir.path(), |kbs| {
            map.validate_overrides(kbs).map(|_| ())
        }) {
            Ok(outcome) => outcome,
            Err(ui_save::UiSaveError::CommittedDirSyncFailed { outcome, .. }) => *outcome,
            Err(error) => return Err(error.into()),
        };
        map.apply_overrides(&restored.config.ui.keybindings)?;
        assert!(restored.config.ui.keybindings.is_empty());
        assert_eq!(restored.config.ui.mode_cycle, vec!["PLAN", "AUTO"]);
        assert_eq!(restored.config.ui.icons, "ascii");
        assert_eq!(
            map.resolve(Scope::Global, KeySpec::parse("Ctrl+P")?),
            Some("palette.open")
        );
        assert_eq!(
            map.resolve(Scope::List, KeySpec::parse("y")?),
            Some("list.copy")
        );
        assert_eq!(map.resolve(Scope::List, KeySpec::parse("c")?), None);
        assert!(std::fs::read_to_string(&path)?.contains("# keep header"));
        Ok(())
    }

    #[test]
    fn cas_conflict_after_validation_leaves_live_keymap_unchanged() -> R {
        use hoh_core::config::{FILE, ui_save};

        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join(".hoh"))?;
        let initial = "config_version = \"1.0\"\n[ui]\nicons = \"ascii\"\n";
        let path = dir.path().join(FILE);
        std::fs::write(&path, initial)?;

        let snapshot = ui_save::read_snapshot::<KeymapError>(dir.path())?;
        let mut map = Keymap::from_schema(test_schema()?);
        let before = map.clone();

        // Simulate concurrent disk edit after snapshot d0 was captured.
        let concurrent = "config_version = \"1.0\"\n# external edit\n[ui]\nicons = \"unicode\"\n";
        std::fs::write(&path, concurrent)?;

        let valid_overrides = vec![
            kb("list.copy", "list", "c"),
            kb("palette.open", "global", "Ctrl+O"),
        ];
        let mut validated = false;
        let res = ui_save::save_keybindings_cas(dir.path(), &snapshot, &valid_overrides, |kbs| {
            map.validate_overrides(kbs)?;
            validated = true;
            Ok::<(), KeymapError>(())
        });
        if let Ok(outcome) = &res {
            map.apply_overrides(&outcome.config.ui.keybindings)?;
        }
        assert!(
            validated,
            "validation callback must have succeeded before CAS check"
        );
        assert!(
            matches!(res, Err(ui_save::UiSaveError::CasConflict { .. })),
            "expected CasConflict, got {res:?}"
        );
        assert_eq!(
            map, before,
            "live Keymap must remain unchanged when save fails with CasConflict after validation"
        );
        assert_eq!(std::fs::read_to_string(&path)?, concurrent);
        Ok(())
    }

    #[test]
    fn resolve_event_ignores_release_and_repeat_events_and_resolves_press_only() -> R {
        use ratatui::crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};

        let map = Keymap::from_schema(test_schema()?);

        // Scope-local binding: y -> list.copy in Scope::List.
        let y_press =
            KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Press);
        let y_repeat =
            KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat);
        let y_release = KeyEvent::new_with_kind(
            KeyCode::Char('y'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert_eq!(map.resolve_event(Scope::List, y_press), Some("list.copy"));
        assert_eq!(map.resolve_event(Scope::List, y_repeat), None);
        assert_eq!(map.resolve_event(Scope::List, y_release), None);

        // Global binding: Ctrl+P -> palette.open.
        let ctrl_p_press = KeyEvent::new_with_kind(
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
            KeyEventKind::Press,
        );
        let ctrl_p_repeat = KeyEvent::new_with_kind(
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
            KeyEventKind::Repeat,
        );
        let ctrl_p_release = KeyEvent::new_with_kind(
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
            KeyEventKind::Release,
        );
        assert_eq!(
            map.resolve_event(Scope::Editor, ctrl_p_press),
            Some("palette.open")
        );
        assert_eq!(map.resolve_event(Scope::Editor, ctrl_p_repeat), None);
        assert_eq!(map.resolve_event(Scope::Editor, ctrl_p_release), None);
        Ok(())
    }
}
