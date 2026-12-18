//! Copilot's own record of a session: `<COPILOT_HOME or ~/.copilot>/session-state/<id>/workspace.yaml`.
//! Its `name` is the title the Copilot app shows in its sidebar, which the app may change at any time,
//! and its `repository` is `owner/repo` (issue 14). Read on every hook, so a rename shows on the next one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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

/// The client the Copilot app runs its sessions as (`workspace.yaml` `last_client_name`).
const APP_CLIENT: &str = "github/autopilot";

/// At most this many sessions are found again at start, the most recently active first: below a
/// reader's 15-session table, so sessions that fire hooks next still fit.
pub(crate) const MAX_OPEN: usize = 12;

/// A Copilot app session that is open now, found again when the daemon starts (issue 14).
#[derive(Debug, PartialEq)]
pub(crate) struct Open {
    pub id: String,
    pub dir: PathBuf,
    pub cwd: Option<String>,
    pub ws: Workspace,
}

/// The app's open sessions under `root`, the most recently active first (at most [`MAX_OPEN`]):
/// run by the app (a terminal `copilot` is left to its own hooks, which carry the tty its replies
/// need), held by a process `alive` says runs (`inuse.<pid>.lock`), and active within `max_idle`
/// (`events.jsonl`).
pub(crate) fn open_app_sessions(
    root: &Path,
    now: SystemTime,
    max_idle: Duration,
    alive: impl Fn(u32) -> bool,
) -> Vec<Open> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<(SystemTime, Open)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let id = e.file_name().to_str()?.to_owned();
            let dir = self::dir(root, &id)?;
            let active = std::fs::metadata(dir.join("events.jsonl"))
                .and_then(|m| m.modified())
                .ok()
                .filter(|t| now.duration_since(*t).map_or(true, |age| age <= max_idle))?;
            let text = std::fs::read_to_string(dir.join("workspace.yaml")).ok()?;
            let fields = top_level(&text);
            let client = fields
                .get("last_client_name")
                .or_else(|| fields.get("client_name"));
            if client.map(String::as_str) != Some(APP_CLIENT) || !held(&dir, &alive) {
                return None;
            }
            let cwd = fields.get("cwd").filter(|c| !c.is_empty()).cloned();
            Some((
                active,
                Open {
                    id,
                    dir,
                    cwd,
                    ws: parse(&text),
                },
            ))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    found.truncate(MAX_OPEN);
    found.into_iter().map(|(_, o)| o).collect()
}

/// Whether a running process holds the session: Copilot keeps `inuse.<pid>.lock` in its directory.
fn held(dir: &Path, alive: &impl Fn(u32) -> bool) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|e| {
            e.file_name()
                .to_str()
                .and_then(lock_pid)
                .is_some_and(|pid: u32| pid != 0 && alive(pid))
        })
    })
}

/// Whether the process that held the session died without letting go: `inuse.<pid>.lock` files
/// are there and none of their processes runs (the app was killed or crashed mid-turn). A session
/// with no lock file at all gets no verdict.
pub(crate) fn abandoned(dir: &Path, alive: impl Fn(u32) -> bool) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let pids: Vec<u32> = entries
        .filter_map(Result::ok)
        .filter_map(|e| lock_pid(e.file_name().to_str()?))
        .collect();
    !pids.is_empty() && !pids.into_iter().any(|pid| pid != 0 && alive(pid))
}

fn lock_pid(name: &str) -> Option<u32> {
    name.strip_prefix("inuse.")?
        .strip_suffix(".lock")?
        .parse()
        .ok()
}

/// What a session was doing when its log was last written, read from the end of `events.jsonl`.
#[derive(Debug, Default, PartialEq)]
pub(crate) enum Doing {
    /// Between turns, or no sign of a turn in the tail.
    #[default]
    Resting,
    Working,
    /// A tool is waiting on the user's permission.
    Approval,
    /// `ask_user` is waiting on the user's answer.
    Question,
}

/// A session's state at the end of its log, with the last tool it ran (and that tool's arguments).
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Activity {
    pub doing: Doing,
    pub tool: Option<String>,
    pub args: serde_json::Value,
    /// When the last turn ended (unix ms), if the tail ends at rest after one.
    pub ended_ms: Option<i64>,
}

/// How much of the end of `events.jsonl` is read: the log can run to many MB.
const TAIL_BYTES: u64 = 512 * 1024;

/// What the session in `dir` was doing at the end of its log (issue 14: a session mid-turn when the
/// daemon restarted is still working). An unreadable log reads as resting.
pub(crate) fn activity(dir: &Path) -> Activity {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(dir.join("events.jsonl")) else {
        return Activity::default();
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let start = len.saturating_sub(TAIL_BYTES);
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut buf).is_err() {
        return Activity::default();
    }
    let text = String::from_utf8_lossy(&buf);
    // a tail that starts mid-file starts mid-line
    let text = if start > 0 {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &text
    };
    activity_of(text)
}

/// How much of the start of `events.jsonl` is searched for the first prompt.
const HEAD_BYTES: u64 = 1024 * 1024;

/// The first prompt of the session in `dir` as the agent got it (`transformedContent`, which keeps
/// the app's blocks), for a session found again after a restart (nested.rs). `None` when the log
/// has none in its first MB or cannot be read.
pub(crate) fn first_prompt(dir: &Path) -> Option<String> {
    use std::io::{BufRead, Read};
    let f = std::fs::File::open(dir.join("events.jsonl")).ok()?;
    let head = std::io::BufReader::new(f.take(HEAD_BYTES));
    first_prompt_of(head.lines().map_while(Result::ok))
}

fn first_prompt_of(lines: impl Iterator<Item = String>) -> Option<String> {
    for line in lines {
        let Ok(e) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if e["type"] == "user.message" {
            let d = &e["data"];
            let text = d["transformedContent"]
                .as_str()
                .or_else(|| d["content"].as_str());
            return text.map(str::to_owned);
        }
    }
    None
}

/// The state the last turn event in `log` leaves the session in, and the last tool started.
fn activity_of(log: &str) -> Activity {
    let mut out = Activity::default();
    let mut decided = false;
    for line in log.lines().rev() {
        let Ok(e) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let data = &e["data"];
        let kind = e["type"].as_str().unwrap_or("");
        if kind == "tool.execution_start" {
            let tool = data["toolName"].as_str().map(str::to_owned);
            if !decided {
                out.doing = match tool.as_deref() {
                    Some("ask_user" | "ask_user_question") => Doing::Question,
                    _ => Doing::Working,
                };
                decided = true;
            }
            out.tool = tool;
            out.args = data["arguments"].clone();
            break;
        }
        if decided {
            continue;
        }
        out.doing = match kind {
            "user.message"
            | "assistant.turn_start"
            | "assistant.message"
            | "tool.execution_complete"
            | "permission.completed"
            | "subagent.started"
            | "subagent.completed" => Doing::Working,
            "permission.requested" => Doing::Approval,
            "assistant.turn_end"
            | "session.task_complete"
            | "abort"
            | "session.shutdown"
            | "session.error" => {
                return Activity {
                    ended_ms: e["timestamp"]
                        .as_str()
                        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                        .map(|t| t.timestamp_millis()),
                    ..Activity::default()
                };
            }
            _ => continue,
        };
        decided = true;
    }
    if !decided {
        return Activity::default();
    }
    out
}

/// Whether process `pid` runs.
#[cfg(unix)]
#[expect(unsafe_code, reason = "kill(2) with signal 0 checks a pid")]
pub(crate) fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists and may be signalled
    let ok = unsafe { libc::kill(pid, 0) } == 0;
    ok || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
pub(crate) fn pid_alive(_pid: u32) -> bool {
    false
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
    fn the_first_prompt_is_the_first_user_message_as_transformed() {
        let log = [
            r#"{"type":"session.start","data":{}}"#,
            "not json",
            r#"{"type":"user.message","data":{"content":"hi","transformedContent":"hi\n<copilot_coordinated_child>"}}"#,
            r#"{"type":"user.message","data":{"content":"later"}}"#,
        ];
        let first = first_prompt_of(log.iter().map(|l| (*l).to_owned()));
        assert_eq!(first.as_deref(), Some("hi\n<copilot_coordinated_child>"));
        let plain = [r#"{"type":"user.message","data":{"content":"hi"}}"#.to_owned()];
        assert_eq!(first_prompt_of(plain.into_iter()).as_deref(), Some("hi"));
        assert_eq!(first_prompt_of(std::iter::empty()), None);
    }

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

    #[test]
    fn only_open_recent_app_sessions_are_found_again() {
        let root = std::env::temp_dir().join(format!("agentlink-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let session = |id: &str, client: &str, pid: u32| {
            let d = root.join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(
                d.join("workspace.yaml"),
                format!("id: {id}\ncwd: /w/{id}\nname: Name {id}\nlast_client_name: {client}\n"),
            )
            .unwrap();
            std::fs::write(d.join("events.jsonl"), "{}\n").unwrap();
            std::fs::write(d.join(format!("inuse.{pid}.lock")), "").unwrap();
        };
        session("app", "github/autopilot", 7);
        session("cli", "github/cli", 7);
        session("closed", "github/autopilot", 8);
        std::fs::create_dir_all(root.join("bare")).unwrap();
        let alive = |pid: u32| pid == 7;
        let now = SystemTime::now();
        let hour = Duration::from_hours(1);

        let found = open_app_sessions(&root, now, hour, alive);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].id, "app");
        assert_eq!(found[0].cwd.as_deref(), Some("/w/app"));
        assert_eq!(found[0].ws.name.as_deref(), Some("Name app"));
        assert_eq!(found[0].dir, root.join("app"));

        let later = now + 2 * hour;
        assert!(
            open_app_sessions(&root, later, hour, alive).is_empty(),
            "a session resting past the limit is left out"
        );
        assert!(open_app_sessions(&root.join("missing"), now, hour, alive).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn ev(kind: &str, data: &str) -> String {
        format!("{{\"type\":\"{kind}\",\"data\":{data},\"timestamp\":\"t\"}}\n")
    }

    #[test]
    fn the_end_of_the_log_says_whether_a_turn_is_running() {
        let bash = ev(
            "tool.execution_start",
            r#"{"toolName":"bash","arguments":{"command":"make"}}"#,
        );
        let start = ev("assistant.turn_start", "{}");
        let end = ev("assistant.turn_end", "{}");
        let hook = ev("hook.start", "{}");
        let doing = |log: &str| activity_of(log).doing;

        let mid_tool = activity_of(&format!("{start}{bash}{hook}"));
        assert_eq!(
            mid_tool.doing,
            Doing::Working,
            "a long tool call is running"
        );
        assert_eq!(mid_tool.tool.as_deref(), Some("bash"));
        assert_eq!(mid_tool.args["command"], "make");

        let thinking = activity_of(&format!(
            "{bash}{}{end}{start}",
            ev("tool.execution_complete", "{}")
        ));
        assert_eq!(thinking.doing, Doing::Working, "the model is thinking");
        assert_eq!(
            thinking.tool.as_deref(),
            Some("bash"),
            "the last tool it ran"
        );

        assert_eq!(doing(&format!("{start}{bash}{end}{hook}")), Doing::Resting);
        let done = format!("{}{end}", ev("session.task_complete", "{}"));
        assert_eq!(doing(&format!("{start}{done}")), Doing::Resting);
        assert_eq!(
            doing(&format!("{bash}{}", ev("abort", "{}"))),
            Doing::Resting
        );
        assert_eq!(doing(&ev("user.message", "{}")), Doing::Working);
        assert_eq!(
            doing(&format!("{bash}{}", ev("permission.requested", "{}"))),
            Doing::Approval
        );
        let ask = ev("tool.execution_start", r#"{"toolName":"ask_user"}"#);
        assert_eq!(doing(&format!("{start}{ask}")), Doing::Question);
        assert_eq!(doing(&hook), Doing::Resting, "no turn in the tail");
        assert_eq!(activity_of(&end).ended_ms, None, "no readable time");
        let timed =
            r#"{"type":"assistant.turn_end","data":{},"timestamp":"2026-12-07T19:40:08.622Z"}"#;
        assert_eq!(
            activity_of(&format!("{start}{timed}\n{hook}")).ended_ms,
            Some(1_796_672_408_622)
        );
        assert_eq!(activity_of(&format!("{timed}\n{start}")).ended_ms, None);
        assert_eq!(doing("{}\nnot json"), Doing::Resting);
    }

    #[test]
    fn a_long_log_is_read_from_a_whole_line_near_its_end() {
        let root = std::env::temp_dir().join(format!("agentlink-act-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // an old finished turn, then a tool call that is still running
        let pad = "x".repeat(usize::try_from(TAIL_BYTES).unwrap());
        let log = format!(
            "{}{}{}",
            ev("assistant.turn_end", &format!("{{\"pad\":\"{pad}\"}}")),
            ev("assistant.turn_start", "{}"),
            ev(
                "tool.execution_start",
                r#"{"toolName":"bash","arguments":{}}"#
            )
        );
        std::fs::write(root.join("events.jsonl"), log).unwrap();
        assert_eq!(activity(&root).doing, Doing::Working);
        assert_eq!(activity(&root.join("none")), Activity::default());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_session_whose_holder_died_is_abandoned() {
        let root = std::env::temp_dir().join(format!("agentlink-ab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let alive = |pid: u32| pid == 7;
        assert!(!abandoned(&root, alive), "no lock, no verdict");
        std::fs::write(root.join("inuse.8.lock"), "").unwrap();
        std::fs::write(root.join("inuse.7.hold"), "").unwrap();
        assert!(abandoned(&root, alive));
        std::fs::write(root.join("inuse.7.lock"), "").unwrap();
        assert!(!abandoned(&root, alive), "a running process holds it");
        assert!(!abandoned(&root.join("none"), alive));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn this_process_is_alive() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(u32::MAX));
    }
}
