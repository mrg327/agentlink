//! Quick-reply tiles for a device keyboard (issue 20261207-82c5, PROTOCOL §6a, proto 0.28).
//!
//! The daemon owns the list. When a keyboard opens it sends the tiles for the session's agent
//! (`kb_replies`); a tap on tile i is `cmd kb_reply` with `arg` i, which puts that tile's text into
//! the keyboard's line like a typed word (keys.rs). The device never sends the text, and the line
//! is sent only by `kb_send`'s hold.
//!
//! `~/.agentlink/tiles.txt`, read each time a keyboard opens, so an edit applies to the next one.
//! One tile per line: its glyph id, then the text it puts into the line (the id alone when the
//! text is left out). The id is also the word drawn under the glyph, so an id the device has no
//! glyph for still reads. Lines before any `[agent]` header are the list for every agent; a
//! `[claude]`, `[copilot]`, `[pi]`, ... section replaces it for that agent. `#` starts a comment.
//!
//! ```text
//! yes       yes
//! tests     run the tests
//! undo      undo your last change
//! [copilot]
//! yes
//! ```
//!
//! No file, or no tile before the first header: [`DEFAULTS`]. At most [`MAX_TILES`] per list; a
//! line with a bad id or a text over [`TILE_TEXT`] bytes is skipped.

use agentlink_proto::limits::{TILE_GLYPH, TILE_TEXT};
use agentlink_proto::{Agent, KbTile};

/// The file under the daemon's home.
pub const FILE: &str = "tiles.txt";
/// `kb_replies.tiles` holds at most this many (ext/keys.cddl).
pub const MAX_TILES: usize = 8;

/// The tiles without a file: two columns by four rows on the reader.
pub const DEFAULTS: [(&str, &str); MAX_TILES] = [
    ("yes", "yes"),
    ("no", "no"),
    ("continue", "continue"),
    ("stop", "stop"),
    ("tests", "run the tests"),
    ("commit", "commit"),
    ("explain", "explain"),
    ("undo", "undo that"),
];

/// The default list.
pub fn defaults() -> Vec<KbTile> {
    DEFAULTS
        .iter()
        .map(|(g, text)| KbTile {
            g: (*g).to_owned(),
            text: (*text).to_owned(),
        })
        .collect()
}

/// The tiles for a session of agent `ag`, from the file as it is now.
pub fn load(ag: Option<Agent>) -> Vec<KbTile> {
    let text = std::fs::read_to_string(crate::paths::home().join(FILE)).unwrap_or_default();
    parse(&text, ag)
}

/// The list for agent `ag` in a tiles file.
pub fn parse(text: &str, ag: Option<Agent>) -> Vec<KbTile> {
    let want = ag.and_then(agent_name);
    let mut global = Vec::new();
    let mut own: Option<Vec<KbTile>> = None;
    let mut section: Option<String> = None;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let name = name.trim().to_ascii_lowercase();
            if want.as_deref() == Some(name.as_str()) {
                own.get_or_insert_with(Vec::new);
            }
            section = Some(name);
            continue;
        }
        let list = match &section {
            None => &mut global,
            Some(s) if want.as_deref() == Some(s.as_str()) => own.get_or_insert_with(Vec::new),
            Some(_) => continue,
        };
        match tile(line) {
            Some(t) if list.len() < MAX_TILES => list.push(t),
            Some(_) => {}
            None => {
                tracing::warn!("{FILE}: a line with a bad glyph id or too long a text is skipped");
            }
        }
    }
    match own {
        Some(list) => list,
        None if global.is_empty() => defaults(),
        None => global,
    }
}

/// One line: the glyph id, then the text (the id when there is none).
fn tile(line: &str) -> Option<KbTile> {
    let (g, rest) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(g, r)| (g, r.trim()));
    let g = g.to_ascii_lowercase();
    let ok_id = !g.is_empty()
        && g.len() <= TILE_GLYPH
        && g.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    // the text is typed into a terminal: never a control character
    let text: String = if rest.is_empty() { g.as_str() } else { rest }
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (ok_id && !text.is_empty() && text.len() <= TILE_TEXT).then_some(KbTile { g, text })
}

/// The CDDL name of an agent (`claude`, `copilot`, ...), as a section header spells it.
fn agent_name(ag: Agent) -> Option<String> {
    match serde_json::to_value(ag).ok()? {
        serde_json::Value::String(s) => Some(s),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(t: &[KbTile]) -> Vec<(&str, &str)> {
        t.iter().map(|t| (t.g.as_str(), t.text.as_str())).collect()
    }

    #[test]
    fn no_file_gives_the_eight_defaults() {
        let t = parse("", Some(Agent::Claude));
        assert_eq!(t.len(), MAX_TILES);
        assert_eq!(pairs(&t)[4], ("tests", "run the tests"));
        assert_eq!(parse("# only a comment\n\n", None), defaults());
    }

    #[test]
    fn a_line_is_a_glyph_id_and_its_text() {
        let t = parse(
            "yes\nTests   run   the tests  # mine\ndeploy run make deploy\n",
            None,
        );
        assert_eq!(
            pairs(&t),
            [
                ("yes", "yes"),
                ("tests", "run the tests"),
                ("deploy", "run make deploy")
            ]
        );
    }

    #[test]
    fn an_agent_section_replaces_the_list_for_that_agent() {
        let file = "yes\nno\n[copilot]\ncontinue\n[claude]\nstop halt\n";
        assert_eq!(
            pairs(&parse(file, Some(Agent::Copilot))),
            [("continue", "continue")]
        );
        assert_eq!(pairs(&parse(file, Some(Agent::Claude))), [("stop", "halt")]);
        assert_eq!(
            pairs(&parse(file, Some(Agent::Pi))),
            [("yes", "yes"), ("no", "no")]
        );
        assert_eq!(pairs(&parse(file, None)), [("yes", "yes"), ("no", "no")]);
        // only sections: everyone else gets the defaults; an empty section means no tiles
        assert_eq!(parse("[pi]\nyes\n", Some(Agent::Claude)), defaults());
        assert!(parse("[pi]\n", Some(Agent::Pi)).is_empty());
    }

    #[test]
    fn bad_lines_are_skipped_and_the_list_is_bounded() {
        let long = "x".repeat(TILE_TEXT + 1);
        let file = format!(
            "way_too_long_id yes\nbad!id yes\nbell ring\x07 it\nlong {long}\n{}",
            "a\n".repeat(12)
        );
        let t = parse(&file, None);
        assert_eq!(t.len(), MAX_TILES);
        assert_eq!(pairs(&t)[0], ("bell", "ring it"));
        assert!(t[1..].iter().all(|t| t.g == "a"));
    }
}
