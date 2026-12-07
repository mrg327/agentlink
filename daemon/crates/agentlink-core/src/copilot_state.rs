//! Copilot's own record of a session: `<COPILOT_HOME or ~/.copilot>/session-state/<id>/workspace.yaml`.
//! Its `name` is the title the Copilot app shows in its sidebar, which the app may change at any time,
//! and its `repository` is `owner/repo` (issue 14). Read on every hook, so a rename shows on the next one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What the watch shows of a Copilot session, from `workspace.yaml`.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Workspace {
    pub name: Option<String>,
    /// The repository's short name (`repo` of `owner/repo`).
    pub repo: Option<String>,
}

/// `session-state` under the session's `COPILOT_HOME` (as its hook saw it), else the daemon's, else
/// `~/.copilot`.
pub(crate) fn root(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(h) = env.get("COPILOT_HOME").filter(|h| !h.is_empty()) {
        return Some(Path::new(h).join("session-state"));
    }
    if let Some(h) = std::env::var_os("COPILOT_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(h).join("session-state"));
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".copilot").join("session-state"))
}

/// The session's own directory; `None` for an id that is not a plain directory name.
pub(crate) fn dir(root: &Path, sid: &str) -> Option<PathBuf> {
    let plain =
        !sid.is_empty() && sid != "." && sid != ".." && !sid.contains(['/', '\\', '#', ':']);
    plain.then(|| root.join(sid))
}

/// The record in a session's directory.
pub(crate) fn read(dir: &Path) -> Option<Workspace> {
    let text = std::fs::read_to_string(dir.join("workspace.yaml")).ok()?;
    Some(parse(&text))
}

/// Whether Copilot has dropped the session: its directory is gone while `session-state` is there.
pub(crate) fn gone(dir: &Path) -> bool {
    dir.parent().is_some_and(Path::is_dir) && !dir.exists()
}

fn parse(text: &str) -> Workspace {
    let fields = top_level(text);
    let get = |k: &str| fields.get(k).filter(|v| !v.is_empty()).cloned();
    Workspace {
        name: get("name"),
        repo: get("repository").and_then(|r| {
            let short = r.rsplit('/').next().unwrap_or(&r).trim();
            (!short.is_empty()).then(|| short.to_owned())
        }),
    }
}

/// The top-level scalars of a flat YAML map, each cut to its first line: plain, `'…'`, `"…"` and
/// block (`|`, `|-`, `>`) values. Enough for `workspace.yaml`; anything else is skipped.
fn top_level(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with([' ', '\t', '#', '-']) {
            continue;
        }
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let rest = rest.trim();
        let value = if rest.starts_with(['|', '>']) {
            let mut first = None;
            while let Some(next) = lines.peek() {
                if !next.is_empty() && !next.starts_with([' ', '\t']) {
                    break;
                }
                let next = lines.next().unwrap_or_default().trim();
                if first.is_none() && !next.is_empty() {
                    first = Some(next.to_owned());
                }
            }
            first.unwrap_or_default()
        } else if let Some(q) = rest.strip_prefix(['\'', '"']) {
            let quote = rest.chars().next().unwrap_or('\'');
            let mut s = q.to_owned();
            // a long quoted value may go on over indented lines
            while !closed(&s, quote) {
                match lines.peek() {
                    Some(n) if n.starts_with([' ', '\t']) => {
                        s.push(' ');
                        s.push_str(lines.next().unwrap_or_default().trim());
                    }
                    _ => break,
                }
            }
            unquote(&s, quote)
        } else {
            rest.split(" #").next().unwrap_or("").trim().to_owned()
        };
        let first = value.lines().next().unwrap_or("").trim().to_owned();
        out.insert(key.trim().to_owned(), first);
    }
    out
}

/// Whether `s` (after its opening quote) holds the closing one.
fn closed(s: &str, quote: char) -> bool {
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            ('"', '\\') => {
                chars.next();
            }
            ('\'', '\'') if chars.peek() == Some(&'\'') => {
                chars.next();
            }
            (q, c) if q == c => return true,
            _ => {}
        }
    }
    false
}

fn unquote(s: &str, quote: char) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            ('"', '\\') => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(e) => out.push(e),
                None => {}
            },
            ('\'', '\'') if chars.peek() == Some(&'\'') => {
                chars.next();
                out.push('\'');
            }
            (q, c) if q == c => break,
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_name_and_repository_are_read() {
        let w = parse(
            "id: x\ncwd: /w/crosspoint-agentlink/matthew-ghere-vwusa-legendary-eureka\n\
             name: Capture agent screens\nuser_named: true\nrepository: mrg327/crosspoint-agentlink\n",
        );
        assert_eq!(w.name.as_deref(), Some("Capture agent screens"));
        assert_eq!(w.repo.as_deref(), Some("crosspoint-agentlink"));
        assert_eq!(parse("id: x\n"), Workspace::default());
    }

    #[test]
    fn quoted_and_block_names_give_their_first_line() {
        let name = |t: &str| parse(t).name;
        assert_eq!(
            name("name: 'Run: it''s done'\n").as_deref(),
            Some("Run: it's done")
        );
        assert_eq!(
            name("name: \"say \\\"hi\\\"\"\n").as_deref(),
            Some("say \"hi\"")
        );
        assert_eq!(
            name("name: |-\n  First line\n  second\nuser_named: false\n").as_deref(),
            Some("First line")
        );
        assert_eq!(
            name("name: 'a long\n  name'\n").as_deref(),
            Some("a long name")
        );
        assert_eq!(name("name: ''\n"), None);
    }

    #[test]
    fn a_session_is_gone_only_when_its_directory_is() {
        let root = std::env::temp_dir().join(format!("agentlink-cs-{}", std::process::id()));
        std::fs::create_dir_all(root.join("live")).unwrap();
        std::fs::write(root.join("live/workspace.yaml"), "name: Live one\n").unwrap();
        let live = dir(&root, "live").unwrap();
        assert_eq!(read(&live).unwrap().name.as_deref(), Some("Live one"));
        assert!(!gone(&live));
        assert!(gone(&root.join("dead")));
        assert!(
            dir(&root, "/p#12").is_none(),
            "a fallback key is never Copilot's id"
        );
        assert!(dir(&root, "..").is_none());
        assert!(
            !gone(&root.join("nonexistent/dead")),
            "no session-state, no verdict"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
