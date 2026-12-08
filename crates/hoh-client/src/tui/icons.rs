//! The UI's icons and their ASCII fallback (REQ-016; CR-028 §4 `ui.icons`; ADR-041 decision 80). Every icon the TUI
//! draws in its own chrome (bars, titles, hints, list rows) is one [`Icon`]: `ui.icons = "auto"` draws its glyph,
//! `"ascii"` its printable ASCII form. Box borders are not icons (they stay in the measured safe set), and body text,
//! user text and Agent text are never replaced. The glyphs here are what `tests/fixtures/terminal-width/ui-glyphs.json`
//! lists for hoh-client (the inventory test reads them from this crate's MIR).

/// `ui.icons`: which form every [`Icon`] is drawn in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IconSet {
    /// The icon's own glyph (the default).
    #[default]
    Auto,
    /// The icon's printable ASCII form.
    Ascii,
}

impl IconSet {
    /// The set a validated `ui.icons` value names (`hoh_core::config::UI_ICONS`): `ascii`, else `auto`.
    pub fn of(value: &str) -> IconSet {
        if value == "ascii" {
            IconSet::Ascii
        } else {
            IconSet::Auto
        }
    }
}

/// One icon of the TUI's chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// The ↑↓ keys of a select/scroll/history hint; always followed by the action's label.
    UpDown,
    /// A transition or a forward: `QUEUED→APPLIED`, `→ developer`.
    Arrow,
    /// The separator between the facts of one row or hint.
    Dot,
    /// What was cut, or a fact still coming.
    Ellipsis,
    /// The separator between the sections of a bar.
    Bar,
}

impl Icon {
    /// Every icon, for the tests that check both forms of each.
    #[cfg(test)]
    pub const ALL: [Icon; 5] = [
        Icon::UpDown,
        Icon::Arrow,
        Icon::Dot,
        Icon::Ellipsis,
        Icon::Bar,
    ];

    /// The glyph `ui.icons = "auto"` draws.
    pub const fn auto(self) -> &'static str {
        match self {
            Icon::UpDown => "↑↓",
            Icon::Arrow => "→",
            Icon::Dot => "·",
            Icon::Ellipsis => "…",
            Icon::Bar => "│",
        }
    }

    /// The printable ASCII `ui.icons = "ascii"` draws.
    pub const fn ascii(self) -> &'static str {
        match self {
            Icon::UpDown => "Up/Down",
            Icon::Arrow => "->",
            Icon::Dot => "-",
            Icon::Ellipsis => "...",
            Icon::Bar => "|",
        }
    }

    /// This icon in `set`.
    pub const fn glyph(self, set: IconSet) -> &'static str {
        match set {
            IconSet::Auto => self.auto(),
            IconSet::Ascii => self.ascii(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ascii_form_is_printable_ascii_and_differs_from_its_glyph() {
        for icon in Icon::ALL {
            let ascii = icon.ascii();
            assert!(!ascii.is_empty(), "{icon:?}");
            assert!(
                ascii.bytes().all(|b| (0x20..0x7f).contains(&b)),
                "{icon:?}: {ascii:?}"
            );
            assert!(!icon.auto().is_ascii(), "{icon:?}");
            assert_eq!(icon.glyph(IconSet::Auto), icon.auto());
            assert_eq!(icon.glyph(IconSet::Ascii), ascii);
        }
        assert_eq!(IconSet::of("ascii"), IconSet::Ascii);
        assert_eq!(IconSet::of("auto"), IconSet::Auto);
        assert_eq!(IconSet::default(), IconSet::Auto);
    }
}
