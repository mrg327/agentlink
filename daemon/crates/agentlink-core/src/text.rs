//! Text as a device can show it (PROTOCOL.md §2a).
//!
//! The watch's fonts draw ASCII, Latin-1 and a few punctuation marks (the device's font tools); the
//! daemon sends every string in that set, so nothing reaches a device as empty boxes or cut inside a
//! character.
//!
//! - Common symbols get a stand-in ("→" is "->"), and Latin letters with marks outside Latin-1 lose
//!   their marks ("Zażółć" is "Zazółc").
//! - A run of letters the watch cannot draw (Cyrillic, Greek, CJK …) becomes one [`HIDDEN`] mark,
//!   which the watch draws as a glyph: text was here that it cannot show.
//! - Other symbols (emoji, joiners, variation selectors) are dropped with the space they leave.
//! - [`fit`] also cuts the result to the field's byte limit ([`agentlink_proto::limits::cut`]).
//!
//! ```
//! use agentlink_core::text::{fit, HIDDEN};
//! assert_eq!(fit("✨ feat: login → done", 40), "feat: login -> done");
//! assert_eq!(fit("Привет мир!", 40), format!("{HIDDEN}!"));
//! ```

use agentlink_proto::{limits, Charset, TextCaps};

/// Stands for a run of text the watch cannot draw: U+FFFD on the wire, drawn by the watch as a glyph.
pub const HIDDEN: char = '\u{fffd}';

/// Latin Extended-A (U+0100..U+017F) without its marks, one letter each.
const LATIN_EXT_A: &[u8; 128] = b"AaAaAaCcCcCcCcDdDdEeEeEeEeEeGgGgGgGgHhHhIiIiIiIiIiIiJjKkkLlLlLlLlLlNnNnNnnNnOoOoOoOoRrRrRrSsSsSsSsTtTtTtUuUuUuUuUuUuWwYyYZzZzZzs";

/// A stand-in for a symbol the watch cannot draw.
fn stand_in(c: char) -> Option<&'static str> {
    Some(match c {
        '\n' => "\n",
        '\t' => "    ",
        '\u{a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' => " ",
        '\u{2192}' | '\u{27f6}' | '\u{279c}' | '\u{2794}' => "->",
        '\u{2190}' | '\u{27f5}' => "<-",
        '\u{2194}' => "<->",
        '\u{21d2}' | '\u{27f9}' => "=>",
        '\u{2265}' => ">=",
        '\u{2264}' => "<=",
        '\u{2260}' => "!=",
        '\u{2248}' => "~",
        '\u{2212}' | '\u{2010}' | '\u{2011}' => "-",
        '\u{2032}' => "'",
        '\u{2033}' => "\"",
        '\u{2713}' | '\u{2714}' | '\u{2705}' | '\u{2611}' => "[x]",
        '\u{274c}' | '\u{2717}' | '\u{2718}' | '\u{274e}' => "[ ]",
        '\u{25e6}' | '\u{2023}' | '\u{25aa}' | '\u{25b8}' | '\u{2219}' => "•",
        _ => return None,
    })
}

/// A Latin letter outside Latin-1 without its marks: Polish, Czech, Turkish, Romanian …
fn fold(c: char) -> Option<char> {
    match c {
        '\u{100}'..='\u{17f}' => Some(char::from(LATIN_EXT_A[c as usize - 0x100])),
        '\u{218}' => Some('S'),
        '\u{219}' => Some('s'),
        '\u{21a}' => Some('T'),
        '\u{21b}' => Some('t'),
        _ => None,
    }
}

/// The watch's glyph set, as `broker::detail_text` reads it.
fn shown(c: char) -> bool {
    matches!(c,
        '\u{20}'..='\u{7e}' | '\u{a1}'..='\u{ac}' | '\u{ae}'..='\u{ff}'
        | '\u{2013}' | '\u{2014}' | '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}'
        | '\u{2022}' | '\u{2026}' | HIDDEN)
}

/// Only what the watch can draw (see the module docs). Line breaks are kept; "" stays "", and so does
/// text with nothing readable in it ("🎉").
pub fn drawable(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut dropped = false;
    for c in s.chars() {
        if let Some(t) = stand_in(c) {
            out.push_str(t);
        } else if let Some(f) = fold(c) {
            out.push(f);
        } else if shown(c) {
            // "✨ Done" reads "Done", not " Done"
            if !(dropped && c == ' ' && (out.is_empty() || out.ends_with([' ', '\n']))) {
                out.push(c);
            }
        } else if c.is_alphanumeric() {
            // one mark for the run, the spaces between its words included: "Привет мир" is "�"
            let tail = out.trim_end_matches(' ').len();
            if out[..tail].ends_with(HIDDEN) {
                out.truncate(tail);
            } else {
                out.push(HIDDEN);
            }
        } else {
            dropped = true;
            continue;
        }
        dropped = false;
    }
    out
}

/// `s` as the watch shows it in a field of `max` bytes: drawable, cut, and never empty when `s` was
/// not (an all-emoji branch name is one [`HIDDEN`] mark, not a blank).
pub fn fit(s: &str, max: usize) -> String {
    let d = drawable(s);
    if d.trim().is_empty() && !s.trim().is_empty() {
        return HIDDEN.to_string();
    }
    limits::cut(&d, max)
}

/// A text field a device sizes with `caps.tc` (proto 0.33), in `text_caps` key order (1..=11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// `attention.title` (`tc.title`).
    Title,
    /// `attention.text`, the preview (`tc.text`).
    Text,
    /// Each of `attention.opts` (`tc.opt`).
    Opt,
    /// `ask_q.h` (`tc.ah`).
    AskHeader,
    /// `ask_q.q` (`tc.aq`).
    AskQuestion,
    /// `ask_opt.l` (`tc.al`).
    AskLabel,
    /// `ask_opt.d` (`tc.ad`).
    AskDesc,
    /// `session.repo` (`tc.repo`).
    Repo,
    /// `session.br` (`tc.br`).
    Branch,
    /// `session.sum` (`tc.sum`).
    Summary,
    /// `session.q`, the closing question (`tc.sq`).
    Question,
}

impl Field {
    /// The field's limit for a device that does not size it: UTF-8 bytes for an attention field,
    /// characters for a session one (the registry clips those by character, as before 0.33).
    pub const fn default(self) -> usize {
        match self {
            Field::Title => limits::TITLE,
            Field::Text => limits::TEXT,
            Field::Opt => limits::OPTION,
            Field::AskHeader => limits::ASK_HEADER,
            Field::AskQuestion => limits::ASK_QUESTION,
            Field::AskLabel => limits::ASK_LABEL,
            Field::AskDesc => limits::ASK_DESC,
            Field::Repo => limits::REPO,
            Field::Branch => limits::BRANCH,
            Field::Summary => limits::SUMMARY,
            Field::Question => limits::QUESTION,
        }
    }

    /// The most a device may raise the field to (`text_caps` ranges).
    pub const fn ceiling(self) -> usize {
        self.default() * limits::CEILING
    }
}

/// How a device shows text: its charset and the limits it declared (`caps.tc`, proto 0.33).
/// [`TextProfile::DEFAULT`] is every device before 0.33, and one without `tc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextProfile {
    unicode: bool,
    lim: [Option<usize>; 11],
}

impl Default for TextProfile {
    fn default() -> Self {
        TextProfile::DEFAULT
    }
}

impl TextProfile {
    /// Latin-1 and every default limit.
    pub const DEFAULT: TextProfile = TextProfile {
        unicode: false,
        lim: [None; 11],
    };

    /// The profile `tc` declares; each limit is clamped to 1..=its ceiling.
    pub fn of(tc: &TextCaps) -> Self {
        let keys = [
            (Field::Title, tc.title),
            (Field::Text, tc.text),
            (Field::Opt, tc.opt),
            (Field::AskHeader, tc.ah),
            (Field::AskQuestion, tc.aq),
            (Field::AskLabel, tc.al),
            (Field::AskDesc, tc.ad),
            (Field::Repo, tc.repo),
            (Field::Branch, tc.br),
            (Field::Summary, tc.sum),
            (Field::Question, tc.sq),
        ];
        let mut lim = [None; 11];
        for (f, v) in keys {
            lim[f as usize] = v.map(|n| (n.max(1) as usize).min(f.ceiling()));
        }
        TextProfile {
            unicode: tc.cs == Charset::Unicode,
            lim,
        }
    }

    /// Text as before 0.33: nothing to redo.
    pub fn is_default(&self) -> bool {
        *self == TextProfile::DEFAULT
    }

    /// The device draws any Unicode text (`cs = unicode`).
    pub fn unicode(&self) -> bool {
        self.unicode
    }

    /// The field's limit in bytes: declared, or its default.
    pub fn limit(&self, f: Field) -> usize {
        self.lim[f as usize].unwrap_or(f.default())
    }

    /// `s` (already tidied) as this device shows it in field `f` of an attention or question: as
    /// [`fit`] for latin1, or only cut for unicode.
    pub fn fit(&self, s: &str, f: Field) -> String {
        if self.unicode {
            limits::cut(s, self.limit(f))
        } else {
            fit(s, self.limit(f))
        }
    }

    /// A session's `repo` / `br` / `sum` / `q` as the registry keeps it (up to the ceiling), cut to
    /// what this device shows: its declared bytes, or by character as before 0.33.
    pub fn session(&self, s: String, f: Field) -> String {
        match self.lim[f as usize] {
            Some(n) => limits::cut(&s, n),
            None => crate::registry::clip(&s, f.default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_ends_in_an_ellipsis_within_the_byte_limit() {
        let opt = "Yes, don't ask again for this command";
        assert_eq!(fit(opt, limits::OPTION), "Yes, don't ask again…");
        assert_eq!(fit("Yes", limits::OPTION), "Yes");
        // 2-byte letters: never half a character, and the mark still fits
        let e = "é".repeat(30);
        let f = fit(&e, 24);
        assert!(f.len() <= 24 && f.ends_with('…'), "{f}");
        assert_eq!(f, format!("{}…", "é".repeat(10)));
        let f = fit(&"x".repeat(40), 16);
        assert_eq!((f.len(), f.ends_with('…')), (16, true));
    }

    #[test]
    fn letters_the_watch_cannot_draw_become_one_mark_per_run() {
        assert_eq!(fit("сервер-сборки", 16), "\u{fffd}-\u{fffd}");
        assert_eq!(fit("Привет мир!", 40), "\u{fffd}!");
        assert_eq!(fit("fix 登录页面 bug", 40), "fix \u{fffd} bug");
        assert_eq!(fit("Αθήνα", 40), "\u{fffd}");
    }

    #[test]
    fn latin_letters_lose_marks_the_watch_cannot_draw() {
        assert_eq!(fit("Zażółć gęślą jaźń", 40), "Zazólc gesla jazn");
        assert_eq!(fit("Příliš žluťoučký", 40), "Prílis zlutoucký");
        assert_eq!(fit("İstanbul ığdır şehir", 40), "Istanbul igdir sehir");
        assert_eq!(fit("Œuvre ştiinţă ș ț", 40), "Ouvre stiinta s t");
        assert_eq!(LATIN_EXT_A[0x142 - 0x100], b'l'); // ł
        assert_eq!(LATIN_EXT_A[0x17e - 0x100], b'z'); // ž
    }

    #[test]
    fn symbols_get_stand_ins_or_go_and_never_leave_a_blank() {
        assert_eq!(fit("✨ feat: login → done", 40), "feat: login -> done");
        assert_eq!(fit(&"🚀".repeat(26), 32), "\u{fffd}");
        assert_eq!(fit("", 32), "", "empty clears a field");
        assert_eq!(drawable("🎉"), "", "the reader's nothing-left rule");
    }

    #[test]
    fn fitting_twice_changes_nothing() {
        for s in [
            "Yes, don't ask again for this command",
            "сервер-сборки",
            "Zażółć",
            "🚀🚀",
        ] {
            let once = fit(s, 16);
            assert_eq!(fit(&once, 16), once, "{s}");
        }
    }

    fn caps(cs: Charset) -> TextCaps {
        TextCaps {
            cs,
            title: None,
            text: None,
            opt: None,
            ah: None,
            aq: None,
            al: None,
            ad: None,
            repo: None,
            br: None,
            sum: None,
            sq: None,
        }
    }

    #[test]
    fn a_profile_clamps_its_limits_and_keeps_the_rest_default() {
        let mut tc = caps(Charset::Latin1);
        (tc.title, tc.text, tc.repo) = (Some(10_000), Some(0), Some(64));
        let p = TextProfile::of(&tc);
        assert_eq!(p.limit(Field::Title), 160);
        assert_eq!(p.limit(Field::Text), 1);
        assert_eq!(p.limit(Field::Opt), limits::OPTION);
        assert!(!p.is_default());
        assert!(TextProfile::of(&caps(Charset::Latin1)).is_default());
    }

    #[test]
    fn unicode_text_is_cut_but_not_folded() {
        let p = TextProfile::of(&caps(Charset::Unicode));
        assert_eq!(p.fit("Привет мир → 🎉", Field::Title), "Привет мир → 🎉");
        assert_eq!(
            TextProfile::DEFAULT.fit("Привет мир", Field::Title),
            "\u{fffd}"
        );
        let long = "я".repeat(100);
        let f = p.fit(&long, Field::Title);
        assert!(f.len() <= limits::TITLE && f.ends_with('…'), "{f}");
    }

    #[test]
    fn a_session_field_is_clipped_by_character_unless_declared() {
        let repo = "r".repeat(100);
        assert_eq!(
            TextProfile::DEFAULT
                .session(repo.clone(), Field::Repo)
                .chars()
                .count(),
            32
        );
        let mut tc = caps(Charset::Unicode);
        tc.repo = Some(64);
        let r = TextProfile::of(&tc).session(repo, Field::Repo);
        assert_eq!(r.len(), 64);
        assert!(r.ends_with('…'));
    }
}
