//! The TUI's two style sets and its status vocabulary (REQ-016; CR-028 §4: NO_COLOR non-empty disables only SGR
//! colours; ADR-041 decision 80). Meaning never rests on colour alone: every status the client marks is drawn as its
//! word and a distinct ASCII marker, the selected item of every list as the ASCII focus marker `>` and a non-colour
//! attribute, so with every style stripped each status and the selection stay distinguishable. The colour set adds
//! foreground colours on top; the NO_COLOR set draws no foreground or background colour at all and keeps the
//! non-colour attributes (bold, reverse video) for focus and selection.

use super::icons::{Icon, IconSet};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

/// A status the TUI marks wherever it draws one (AC-016-04's seven).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Fail,
    Blocked,
    Unknown,
    Stale,
    Degraded,
    Reopened,
}

impl Status {
    pub const ALL: [Status; 7] = [
        Status::Pass,
        Status::Fail,
        Status::Blocked,
        Status::Unknown,
        Status::Stale,
        Status::Degraded,
        Status::Reopened,
    ];

    /// The host's token for this status, as the routes and getRun write it.
    pub const fn word(self) -> &'static str {
        match self {
            Status::Pass => "PASS",
            Status::Fail => "FAIL",
            Status::Blocked => "BLOCKED",
            Status::Unknown => "UNKNOWN",
            Status::Stale => "STALE",
            Status::Degraded => "DEGRADED",
            Status::Reopened => "REOPENED",
        }
    }

    /// The status's ASCII marker, distinct from every other status's and drawn in every style set.
    pub const fn marker(self) -> &'static str {
        match self {
            Status::Pass => "[+]",
            Status::Fail => "[x]",
            Status::Blocked => "[#]",
            Status::Unknown => "[?]",
            Status::Stale => "[~]",
            Status::Degraded => "[-]",
            Status::Reopened => "[!]",
        }
    }

    /// The status a host token names, exactly; other tokens are drawn as their text alone.
    pub fn of(token: &str) -> Option<Status> {
        Status::ALL
            .into_iter()
            .find(|status| status.word() == token)
    }

    /// The status drawn inline with every style stripped: `word` (the host's token, or the surface's own words for
    /// the fact: `stale`, `跟踪降级 1`), a space and the status's marker. [`Look::status`] draws the same text.
    pub fn text(self, word: &str) -> String {
        format!("{word} {}", self.marker())
    }

    const fn color(self) -> Color {
        match self {
            Status::Pass => Color::Green,
            Status::Fail => Color::Red,
            Status::Blocked => Color::Magenta,
            Status::Unknown => Color::Blue,
            Status::Stale => Color::Yellow,
            Status::Degraded => Color::Cyan,
            Status::Reopened => Color::LightRed,
        }
    }
}

/// `token` as every surface draws it: through [`Status::text`] when it names one of the seven, else as it is (the
/// surfaces drawn as plain text: the body's events, decisions and answers, the factual status rows, the Status page
/// and the 1×1 diagnosis).
pub fn marked(token: &str) -> String {
    match Status::of(token) {
        Some(status) => status.text(token),
        None => token.to_owned(),
    }
}

/// The client's look: the style set (colour, or none when NO_COLOR is set) and `ui.icons`. NO_COLOR is read once
/// when the client starts ([`Look::color_from`]) and passed down; drawing never reads the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub color: bool,
    pub icons: IconSet,
}

impl Default for Look {
    fn default() -> Self {
        Look {
            color: true,
            icons: IconSet::Auto,
        }
    }
}

impl Look {
    /// Colour unless NO_COLOR is present and not empty (no-color.org, CR-028 §4): the value of the variable is never
    /// looked at beyond being empty.
    pub fn color_from(no_color: Option<&std::ffi::OsStr>) -> bool {
        no_color.is_none_or(std::ffi::OsStr::is_empty)
    }

    /// `icon` in this look's `ui.icons` set.
    pub const fn icon(&self, icon: Icon) -> &'static str {
        icon.glyph(self.icons)
    }

    /// The top bar and the status rows: reverse video in both sets.
    pub fn bar(&self) -> Style {
        Style::new().add_modifier(Modifier::REVERSED)
    }

    /// The selected item of a list, after its `>` marker: bold reverse video in both sets, a colour only in the
    /// colour set.
    pub fn selected(&self) -> Style {
        let style = Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD);
        if self.color {
            style.fg(Color::Cyan)
        } else {
            style
        }
    }

    /// The one status presentation (ADR-041 decision 80): [`Status::text`]'s word and marker, each in the status's
    /// style, for the surfaces drawn as spans (the top bar, the status bar, the Run list and the Run picker).
    pub fn status(&self, status: Status, word: &str) -> Vec<Span<'static>> {
        let style = self.status_style(status);
        vec![
            Span::styled(word.to_owned(), style),
            Span::raw(" "),
            Span::styled(status.marker(), style),
        ]
    }

    /// `token` through [`Self::status`] when it names one of the seven, else as it is.
    pub fn token(&self, token: &str) -> Vec<Span<'static>> {
        match Status::of(token) {
            Some(status) => self.status(status, token),
            None => vec![Span::raw(token.to_owned())],
        }
    }

    /// A status's marker and word: bold in both sets, the status's colour only in the colour set.
    pub fn status_style(&self, status: Status) -> Style {
        let style = Style::new().add_modifier(Modifier::BOLD);
        if self.color {
            style.fg(status.color())
        } else {
            style
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn no_color_present_and_not_empty_turns_colour_off() {
        assert!(Look::color_from(None));
        assert!(Look::color_from(Some(OsStr::new(""))));
        assert!(!Look::color_from(Some(OsStr::new("1"))));
        assert!(!Look::color_from(Some(OsStr::new("0"))));
    }

    #[test]
    fn every_status_has_its_host_word_and_an_ascii_marker() {
        for status in Status::ALL {
            assert_eq!(Status::of(status.word()), Some(status));
            assert!(status.marker().is_ascii(), "{status:?}");
        }
        assert_eq!(Status::of("pass"), None);
        assert_eq!(Status::of("OPEN"), None);
    }

    #[test]
    fn the_spans_and_the_text_are_one_presentation() {
        for look in [
            Look::default(),
            Look {
                color: false,
                icons: IconSet::Ascii,
            },
        ] {
            for status in Status::ALL {
                let drawn: String = look
                    .status(status, "跟踪降级 1")
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect();
                assert_eq!(drawn, status.text("跟踪降级 1"));
                let token: String = look
                    .token(status.word())
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect();
                assert_eq!(token, marked(status.word()));
                assert_eq!(token, format!("{} {}", status.word(), status.marker()));
            }
            assert_eq!(marked("RUNNING"), "RUNNING");
            assert_eq!(look.token("RUNNING").len(), 1);
        }
    }
}
