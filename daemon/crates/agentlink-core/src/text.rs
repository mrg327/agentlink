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

use agentlink_proto::limits;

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
}
