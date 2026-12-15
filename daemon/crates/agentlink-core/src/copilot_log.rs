//! The gauges and the done summary of a Copilot session (issue 22), from Copilot's own event log:
//! `<session-state>/<id>/events.jsonl`, which the Copilot CLI and the Copilot app both write.
//!
//! - `ctx`: the last main-agent `session.usage_record`'s `inputTokens` over its `maxPromptTokens`;
//!   unknown after a `session.compaction_complete` until the next record.
//! - `mdl`: that record's `modelDisplayName`, else the model id of the last `session.model_change`,
//!   `session.start` or `session.resume`.
//! - `pm`: `session.mode_changed` `newMode` with `session.permissions_changed`
//!   `allowAllPermissions` (see [`perm_mode`]).
//! - The done summary (DONE-SUMMARY.md): the turn starts at the last main-agent `user.message`;
//!   files and lines come from each `tool.execution_complete`'s `fileEdits` and its diff
//!   (`result.detailedContent`), the test verdict from a recognised `bash` command's
//!   `shellExecution.exitCode` (turn.rs). Files in the session's own directory (its `plan.md`) are
//!   not the user's code and are left out.
//!
//! A sub-agent's records carry a top-level `agentId`; its usage, model and prompts are its own, but
//! its edits and test runs count towards the turn. The log can run to many MB, so each session's is
//! read once and then only what was appended since (a log that shrank is read again).

use crate::turn::{DoneSummary, Effect, Tally};
use crate::usage::Readout;
use agentlink_proto::{PermMode, CTX_UNKNOWN};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// The most of a log read the first time: a longer one is read from this far before its end.
const MAX_FIRST_READ: u64 = 64 * 1024 * 1024;
/// Logs kept folded at once; the least recently read goes first.
const MAX_LOGS: usize = 64;
/// Test commands remembered between their start and their end.
const MAX_PENDING: usize = 64;

/// What a session's log says now.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Gauges {
    /// `ctx` and `mdl` (`pr` is not in the log: `None`).
    pub readout: Readout,
    pub pm: Option<PermMode>,
}

/// The running turn: its prompt's time (unix ms) and what its tools did.
#[derive(Debug, Clone)]
struct Turn {
    start_ms: Option<i64>,
    tally: Tally,
}

/// Everything read from one log so far.
#[derive(Debug, Default)]
pub(crate) struct Fold {
    ctx: Option<u64>,
    model_id: Option<String>,
    model_name: Option<String>,
    mode: Option<String>,
    allow_all: bool,
    turn: Option<Turn>,
    /// Running `bash` calls that are test runs, by `toolCallId`.
    tests: HashMap<String, crate::turn::Found>,
}

/// The permission mode the watch shows for Copilot's mode and its allow-all switch (`/yolo`,
/// `--allow-all`): plan is plan; otherwise allow-all asks for nothing (bypass), autopilot works on
/// its own (auto), and interactive asks as it goes (default).
pub(crate) fn perm_mode(mode: Option<&str>, allow_all: bool) -> Option<PermMode> {
    Some(match mode {
        Some("plan") => PermMode::Plan,
        _ if allow_all => PermMode::Bypass,
        Some("autopilot") => PermMode::Auto,
        Some("interactive") | None => PermMode::Default,
        Some(_) => return None,
    })
}

/// The event type of a log line, read without parsing it (Copilot writes `{"type":"…",…`).
fn kind_of(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("{\"type\":\"")?;
    rest.split('"').next()
}

/// Lines added and removed by a unified diff; its file headers are not lines. Copilot cuts a long
/// diff short (it keeps the whole in a temporary file), so each hunk's header counts are checked: a
/// cut hunk is still known when one side is empty (a new or emptied file), otherwise `None`.
fn diff_lines(diff: &str) -> Option<(u64, u64)> {
    // per hunk: (old, new) from its header, and (context, added, removed) counted
    let mut hunks: Vec<((u64, u64), (u64, u64, u64))> = Vec::new();
    for l in diff.lines() {
        if let Some(h) = l.strip_prefix("@@ ") {
            let mut sides = h.split_whitespace();
            let len = |side: Option<&str>, sign: char| -> Option<u64> {
                let r = side?.strip_prefix(sign)?;
                Some(match r.split_once(',') {
                    Some((_, n)) => n.parse().ok()?,
                    None => 1,
                })
            };
            hunks.push((
                (len(sides.next(), '-')?, len(sides.next(), '+')?),
                (0, 0, 0),
            ));
            continue;
        }
        let Some((_, (c, a, r))) = hunks.last_mut() else {
            continue;
        };
        if l.starts_with("+++") || l.starts_with("---") {
            continue;
        }
        match l.chars().next() {
            Some('+') => *a += 1,
            Some('-') => *r += 1,
            Some(' ') => *c += 1,
            _ => {}
        }
    }
    if hunks.is_empty() {
        return None;
    }
    hunks
        .into_iter()
        .try_fold((0, 0), |(ta, tr), ((old, new), (c, a, r))| {
            let (a, r) = if c + r == old && c + a == new {
                (a, r)
            } else if old == 0 {
                (new, 0)
            } else if new == 0 {
                (0, old)
            } else {
                return None;
            };
            Some((ta + a, tr + r))
        })
}

fn timestamp_ms(e: &Value) -> Option<i64> {
    e["timestamp"]
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp_millis())
}

impl Fold {
    /// Folds in the lines of `text`; `own` is the session's own directory.
    pub(crate) fn feed(&mut self, text: &str, own: &Path) {
        for line in text.lines() {
            self.line(line, own);
        }
    }

    fn line(&mut self, line: &str, own: &Path) {
        let Some(kind) = kind_of(line) else {
            return;
        };
        if !matches!(
            kind,
            "session.usage_record"
                | "session.model_change"
                | "session.start"
                | "session.resume"
                | "session.mode_changed"
                | "session.permissions_changed"
                | "session.compaction_complete"
                | "user.message"
                | "tool.execution_start"
                | "tool.execution_complete"
        ) {
            return;
        }
        let Ok(e) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let d = &e["data"];
        let main = e["agentId"].as_str().is_none_or(str::is_empty);
        match kind {
            "session.usage_record" if main => {
                let u = &d["usage"];
                if u["interactionType"]
                    .as_str()
                    .is_some_and(|t| t.contains("subagent"))
                {
                    return;
                }
                let used = u["inputTokens"].as_u64();
                let max = u["maxPromptTokens"].as_u64().filter(|m| *m > 0);
                if let (Some(used), Some(max)) = (used, max) {
                    self.ctx = Some((used.saturating_mul(100) / max).min(100));
                }
                if let Some(id) = u["model"].as_str().filter(|s| !s.is_empty()) {
                    self.model_id = Some(id.to_owned());
                    self.model_name = u["modelDisplayName"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
            }
            "session.model_change" if main => self.model(d["newModel"].as_str()),
            "session.start" | "session.resume" => self.model(d["selectedModel"].as_str()),
            "session.mode_changed" => {
                if let Some(m) = d["newMode"].as_str() {
                    self.mode = Some(m.to_owned());
                }
            }
            "session.permissions_changed" => {
                if let Some(a) = d["allowAllPermissions"].as_bool() {
                    self.allow_all = a;
                }
            }
            "session.compaction_complete" if main && d["success"].as_bool() != Some(false) => {
                self.ctx = Some(CTX_UNKNOWN);
            }
            "user.message" if main => {
                self.turn = Some(Turn {
                    start_ms: timestamp_ms(&e),
                    tally: Tally::start(Instant::now()),
                });
                self.tests.clear();
            }
            "tool.execution_start" if d["toolName"].as_str() == Some("bash") => {
                let detached = d["arguments"]["mode"].as_str() == Some("async");
                let found = d["arguments"]["command"]
                    .as_str()
                    .and_then(crate::turn::recognise);
                if let (Some(id), Some(found)) = (d["toolCallId"].as_str(), found) {
                    if self.tests.len() < MAX_PENDING {
                        self.tests.insert(id.to_owned(), found);
                    }
                    if detached {
                        // a background run's exit status is not the tests' verdict
                        self.tests.remove(id);
                        self.add(&Effect {
                            test: Some(None),
                            ..Effect::default()
                        });
                    }
                }
            }
            "tool.execution_complete" => self.complete(d, own),
            _ => {}
        }
    }

    fn model(&mut self, id: Option<&str>) {
        if let Some(id) = id.filter(|s| !s.is_empty()) {
            if self.model_id.as_deref() != Some(id) {
                self.model_name = None;
            }
            self.model_id = Some(id.to_owned());
        }
    }

    fn add(&mut self, fx: &Effect) {
        if let Some(t) = &mut self.turn {
            t.tally.add(fx);
        }
    }

    fn complete(&mut self, d: &Value, own: &Path) {
        let ok = d["success"].as_bool() == Some(true);
        if let Some(found) = d["toolCallId"]
            .as_str()
            .and_then(|id| self.tests.remove(id))
        {
            let code = d["shellExecution"]["exitCode"]
                .as_i64()
                .and_then(|c| i32::try_from(c).ok());
            let verdict = match code {
                Some(0) if ok => Some(true),
                Some(0) | None => None,
                code => found.on_failure(code),
            };
            self.add(&Effect {
                test: Some(verdict),
                ..Effect::default()
            });
        }
        if !ok {
            return;
        }
        let edits: Vec<&str> = d["fileEdits"]
            .as_array()
            .map(|a| a.iter().filter_map(|f| f["path"].as_str()).collect())
            .unwrap_or_default();
        let edits: Vec<&str> = edits
            .into_iter()
            .filter(|p| !p.is_empty() && !Path::new(p).starts_with(own))
            .collect();
        if edits.is_empty() {
            return;
        }
        // one diff for the call: its lines are known only when it edited one file
        let lines = d["result"]["detailedContent"]
            .as_str()
            .filter(|_| edits.len() == 1)
            .and_then(diff_lines);
        for path in edits {
            self.add(&Effect {
                file: Some(path.to_owned()),
                lines,
                test: None,
            });
        }
    }

    /// The gauges as of the end of what was read.
    pub(crate) fn gauges(&self) -> Gauges {
        let mdl = self.model_id.as_deref().and_then(|id| {
            let named = crate::usage::short_model(&serde_json::json!({
                "display_name": self.model_name,
                "id": id,
            }));
            named.or_else(|| Some(crate::registry::clip(id, 16)))
        });
        Gauges {
            readout: Readout {
                ctx: self.ctx,
                mdl,
                pr: None,
            },
            pm: perm_mode(self.mode.as_deref(), self.allow_all),
        }
    }

    /// The running turn's summary as it ends at `now_ms`; `None` when its prompt was not read.
    pub(crate) fn summary(&self, now_ms: i64) -> Option<DoneSummary> {
        let t = self.turn.as_ref()?;
        let mut sum = t.tally.summary(Instant::now());
        sum.secs = t
            .start_ms
            .map(|s| (now_ms.saturating_sub(s).max(0) as u64 / 1000).min(99 * 3600));
        Some(sum)
    }
}

/// One log as read so far.
struct Log {
    offset: u64,
    fold: Fold,
    used: u64,
}

#[derive(Default)]
struct Logs {
    logs: HashMap<PathBuf, Log>,
    tick: u64,
}

fn logs() -> &'static Mutex<Logs> {
    static LOGS: OnceLock<Mutex<Logs>> = OnceLock::new();
    LOGS.get_or_init(Mutex::default)
}

/// Reads what was appended to session `dir`'s log since the last call and hands its fold to `f`;
/// `None` when the session has no log.
pub(crate) fn with<T>(dir: &Path, f: impl FnOnce(&Fold) -> T) -> Option<T> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(dir.join("events.jsonl")).ok()?;
    let len = file.metadata().ok()?.len();
    let mut all = logs().lock().ok()?;
    all.tick += 1;
    let tick = all.tick;
    if !all.logs.contains_key(dir) && all.logs.len() >= MAX_LOGS {
        let oldest = all
            .logs
            .iter()
            .min_by_key(|(_, l)| l.used)
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest {
            all.logs.remove(&k);
        }
    }
    let log = all.logs.entry(dir.to_owned()).or_insert_with(|| Log {
        offset: 0,
        fold: Fold::default(),
        used: tick,
    });
    log.used = tick;
    if len < log.offset {
        // rewritten: start over
        (log.offset, log.fold) = (0, Fold::default());
    }
    let mut start = log.offset;
    let fresh = start == 0 && len > MAX_FIRST_READ;
    if fresh {
        start = len - MAX_FIRST_READ;
    }
    let mut buf = Vec::new();
    if len > start
        && file.seek(SeekFrom::Start(start)).is_ok()
        && file.read_to_end(&mut buf).is_ok()
    {
        let mut from = 0;
        if fresh {
            // a read that starts mid-file starts mid-line
            from = buf
                .iter()
                .position(|b| *b == b'\n')
                .map_or(buf.len(), |i| i + 1);
        }
        // only whole lines: the last one may still be being written
        let end = buf
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(from, |i| i + 1);
        if end > from {
            log.fold
                .feed(&String::from_utf8_lossy(&buf[from..end]), dir);
        }
        log.offset = start + end.max(from) as u64;
    }
    Some(f(&log.fold))
}

/// The gauges of session `dir`, from its log.
pub(crate) fn gauges(dir: &Path) -> Option<Gauges> {
    with(dir, Fold::gauges)
}

/// The summary of session `dir`'s turn as it ends at `now_ms`.
pub(crate) fn summary(dir: &Path, now_ms: i64) -> Option<DoneSummary> {
    with(dir, |f| f.summary(now_ms)).flatten()
}

/// Forgets session `dir`'s log (the session ended).
pub(crate) fn forget(dir: &Path) {
    if let Ok(mut all) = logs().lock() {
        all.logs.remove(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(kind: &str, data: &Value) -> String {
        json!({"type": kind, "data": data, "id": "x", "timestamp": "2026-12-15T20:00:00.000Z"})
            .to_string()
    }

    fn at(kind: &str, ts: &str, data: &Value) -> String {
        json!({"type": kind, "data": data, "timestamp": ts}).to_string()
    }

    fn sub(kind: &str, data: &Value) -> String {
        json!({"type": kind, "data": data, "agentId": "a1", "timestamp": "2026-12-15T20:00:00.000Z"})
            .to_string()
    }

    fn usage(model: &str, name: &str, input: u64, max: u64, kind: &str) -> Value {
        json!({"usage": {"model": model, "modelDisplayName": name, "inputTokens": input,
            "maxPromptTokens": max, "interactionType": kind}})
    }

    fn fold(lines: &[String]) -> Fold {
        let mut f = Fold::default();
        f.feed(&lines.join("\n"), Path::new("/state/s1"));
        f
    }

    #[test]
    fn context_and_model_come_from_the_main_agents_usage() {
        let f = fold(&[
            ev(
                "session.start",
                &json!({"selectedModel": "claude-opus-5.5"}),
            ),
            ev(
                "session.usage_record",
                &usage(
                    "claude-opus-5.5",
                    "Claude Opus 5.5",
                    76_185,
                    200_000,
                    "conversation-agent",
                ),
            ),
            // a sub-agent's call is its own context and model
            sub(
                "session.usage_record",
                &usage(
                    "claude-sonnet-5.5",
                    "Claude Sonnet 5.5",
                    190_000,
                    200_000,
                    "conversation-subagent",
                ),
            ),
            sub(
                "session.model_change",
                &json!({"newModel": "claude-sonnet-5.5"}),
            ),
        ]);
        let g = f.gauges();
        assert_eq!(g.readout.ctx, Some(38));
        assert_eq!(g.readout.mdl.as_deref(), Some("Opus 5.5"));
        assert_eq!(g.readout.pr, None, "the log has no pull request");
    }

    #[test]
    fn the_model_follows_a_switch_and_an_unknown_id_is_shown_as_it_is() {
        let mut f = fold(&[ev(
            "session.start",
            &json!({"selectedModel": "claude-opus-5.5"}),
        )]);
        assert_eq!(f.gauges().readout.mdl.as_deref(), Some("Opus 5.5"));
        f.feed(
            &ev(
                "session.model_change",
                &json!({"newModel": "gpt-5.3-codex"}),
            ),
            Path::new("/state/s1"),
        );
        assert_eq!(f.gauges().readout.mdl.as_deref(), Some("gpt-5.3-codex"));
        assert_eq!(Fold::default().gauges().readout.mdl, None);
    }

    #[test]
    fn compaction_makes_the_context_unknown_until_the_next_call() {
        let rec = |n| {
            ev(
                "session.usage_record",
                &usage("m", "Claude Opus 5.5", n, 1000, "conversation-agent"),
            )
        };
        let mut f = fold(&[rec(900)]);
        assert_eq!(f.gauges().readout.ctx, Some(90));
        f.feed(
            &ev("session.compaction_complete", &json!({"success": true})),
            Path::new("/s"),
        );
        assert_eq!(f.gauges().readout.ctx, Some(CTX_UNKNOWN));
        f.feed(&rec(200), Path::new("/s"));
        assert_eq!(f.gauges().readout.ctx, Some(20));
        assert_eq!(Fold::default().gauges().readout.ctx, None, "never known");
    }

    #[test]
    fn permission_mode_from_mode_and_allow_all() {
        assert_eq!(perm_mode(None, false), Some(PermMode::Default));
        assert_eq!(
            perm_mode(Some("interactive"), false),
            Some(PermMode::Default)
        );
        assert_eq!(perm_mode(Some("autopilot"), false), Some(PermMode::Auto));
        assert_eq!(perm_mode(Some("plan"), true), Some(PermMode::Plan));
        assert_eq!(perm_mode(Some("autopilot"), true), Some(PermMode::Bypass));
        assert_eq!(perm_mode(Some("shell"), false), None);
        let f = fold(&[
            ev(
                "session.permissions_changed",
                &json!({"allowAllPermissions": true}),
            ),
            ev(
                "session.mode_changed",
                &json!({"previousMode": "interactive", "newMode": "plan"}),
            ),
        ]);
        assert_eq!(f.gauges().pm, Some(PermMode::Plan));
    }

    fn edit(id: &str, path: &str, diff: &str) -> [String; 2] {
        [
            ev(
                "tool.execution_start",
                &json!({"toolCallId": id, "toolName": "edit", "arguments": {"path": path}}),
            ),
            ev(
                "tool.execution_complete",
                &json!({"toolCallId": id, "success": true, "fileEdits": [{"path": path, "kind": "edit"}],
                    "result": {"content": "ok", "detailedContent": diff}}),
            ),
        ]
    }

    fn bash(id: &str, cmd: &str, code: i64) -> [String; 2] {
        [
            ev(
                "tool.execution_start",
                &json!({"toolCallId": id, "toolName": "bash", "arguments": {"command": cmd, "mode": "sync"}}),
            ),
            ev(
                "tool.execution_complete",
                &json!({"toolCallId": id, "success": code == 0, "shellExecution": {"exitCode": code}}),
            ),
        ]
    }

    const DIFF: &str = "\ndiff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,3 @@\n a\n-b\n+c\n+d\n";

    #[test]
    fn the_turn_tallies_edits_tests_and_its_length() {
        let mut lines = vec![
            at(
                "user.message",
                "2026-12-15T20:00:00.000Z",
                &json!({"content": "old"}),
            ),
            edit("t0", "/repo/old.rs", DIFF)[1].clone(),
            at(
                "user.message",
                "2026-12-15T20:01:00.000Z",
                &json!({"content": "go"}),
            ),
            // a sub-agent's prompt is not a new turn, but its edits are this turn's
            json!({"type": "user.message", "agentId": "a1", "data": {"content": "sub"},
                "timestamp": "2026-12-15T20:01:30.000Z"})
            .to_string(),
        ];
        lines.extend(edit("t1", "/repo/a.rs", DIFF));
        lines.extend(edit("t2", "/repo/a.rs", DIFF));
        lines.extend(edit("t3", "/repo/b.rs", DIFF));
        // the session's own plan is not the user's code
        lines.extend(edit("t4", "/state/s1/plan.md", DIFF));
        lines.extend(bash("t5", "cargo test", 101));
        lines.extend(bash("t6", "ls -la", 0));
        let f = fold(&lines);
        let end = chrono::DateTime::parse_from_rfc3339("2026-12-15T20:03:15.000Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(
            f.summary(end),
            Some(DoneSummary {
                files: Some(2),
                lines: Some((6, 3)),
                tests: Some(false),
                secs: Some(135),
            })
        );
    }

    #[test]
    fn a_passing_test_run_and_a_turn_without_edits() {
        let mut lines = vec![at("user.message", "2026-12-15T20:00:00.000Z", &json!({}))];
        lines.extend(bash("t1", "cargo test", 0));
        let sum = fold(&lines).summary(5_000 + 1_796_659_200_000).unwrap();
        assert_eq!((sum.files, sum.lines, sum.tests), (None, None, Some(true)));
        assert_eq!(fold(&[]).summary(0), None, "no prompt read: nothing to say");
    }

    #[test]
    fn a_diff_cut_short_counts_only_what_its_headers_tell() {
        assert_eq!(diff_lines(DIFF), Some((2, 1)));
        let new_file = "--- a/dev/null\n+++ b/r/x\n@@ -1,0 +1,628 @@\n+a\n+b\n[Truncated — full output (23.6 KB) temporarily saved to /tmp/x.txt]";
        assert_eq!(diff_lines(new_file), Some((628, 0)));
        let cut = "@@ -10,6 +10,9 @@\n a\n+b\n[Truncated]";
        assert_eq!(diff_lines(cut), None);
        assert_eq!(diff_lines("no diff"), None);
        let two = "@@ -1 +1 @@\n-a\n+b\n@@ -9,2 +9,1 @@\n x\n-y\n";
        assert_eq!(diff_lines(two), Some((1, 2)));
    }

    #[test]
    fn a_call_that_edits_several_files_has_unknown_lines() {
        let mut lines = vec![at("user.message", "2026-12-15T20:00:00.000Z", &json!({}))];
        lines.push(ev(
            "tool.execution_complete",
            &json!({"toolCallId": "t", "success": true,
                "fileEdits": [{"path": "/r/a"}, {"path": "/r/b"}],
                "result": {"detailedContent": DIFF}}),
        ));
        let sum = fold(&lines).summary(0).unwrap();
        assert_eq!((sum.files, sum.lines), (Some(2), None));
    }

    #[test]
    fn the_log_is_read_on_from_where_it_was_left() {
        let dir = std::env::temp_dir().join(format!("al-cplog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("events.jsonl");
        let rec = |n| {
            ev(
                "session.usage_record",
                &usage("m", "Claude Opus 5.5", n, 100, "conversation-agent"),
            )
        };
        std::fs::write(&log, format!("{}\n", rec(10))).unwrap();
        assert_eq!(gauges(&dir).unwrap().readout.ctx, Some(10));
        // a line still being written is left for the next read
        let partial = rec(30);
        let (head, tail) = partial.split_at(20);
        let mut text = std::fs::read_to_string(&log).unwrap();
        text += &format!("{}\n{head}", rec(20));
        std::fs::write(&log, &text).unwrap();
        assert_eq!(gauges(&dir).unwrap().readout.ctx, Some(20));
        text += tail;
        text.push('\n');
        std::fs::write(&log, &text).unwrap();
        assert_eq!(gauges(&dir).unwrap().readout.ctx, Some(30));
        // a rewritten (shorter) log is read again from its start
        std::fs::write(&log, format!("{}\n", rec(5))).unwrap();
        assert_eq!(gauges(&dir).unwrap().readout.ctx, Some(5));
        forget(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(gauges(&dir), None, "no log, no gauges");
    }
}
