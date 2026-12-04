//! Copilot sessions with no terminal (the GitHub Copilot desktop app, `copilot --server`): which
//! `permissionRequest` hooks the watch holds (STANDING-RULES.md §7).
//!
//! In a terminal, a Copilot prompt is read off the screen and a device answer is typed into it
//! (`prompt`). The desktop app has no screen to read and nothing to type into, but its CLI runs the same
//! hooks, and `permissionRequest` can answer: `{"behavior": "allow"|"deny"}` (agentlink-hook). It fires
//! before every tool call, though, allowed or not (Copilot applies its own rules after it), and says
//! nothing about whether a prompt would follow. So the daemon learns, per session, which calls prompt:
//!
//! - a request it does not hold gets no decision at once; if a `permission_prompt` notification follows
//!   within [`LEARN_WITHIN`], its signature (the tool, and a shell command's first word) is learned;
//! - a learned signature is held on the watch for the answer window (only with a device linked);
//! - a request let through that runs with no prompt (its `postToolUse` arrives first) unlearns it: the
//!   user approved it for the session in the app, say. That costs one window of waiting at most.
//!
//! Silence never approves: an unanswered hold is no decision, and the app shows its own prompt.

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How soon after a request is let through its prompt's notification must come to count as its prompt
/// (13 ms measured with Copilot CLI 1.0.120).
pub const LEARN_WITHIN: Duration = Duration::from_secs(2);

/// What to do with a Copilot `permissionRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Hold it on the watch.
    Hold,
    /// No decision now, and why (for the trace).
    Pass(&'static str),
}

/// What a later hook line taught.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lesson {
    Learned(String),
    Unlearned(String),
}

#[derive(Default)]
struct Sess {
    learned: HashSet<String>,
    /// The last request let through: its signature and when.
    open: Option<(String, Instant)>,
}

#[derive(Default)]
pub struct Learner {
    inner: Mutex<HashMap<String, Sess>>,
}

static GLOBAL: LazyLock<Learner> = LazyLock::new(Learner::default);

pub fn global() -> &'static Learner {
    &GLOBAL
}

/// The tool's input: `toolInput` on `permissionRequest`, `toolArgs` (an object or JSON text) on the
/// tool hooks.
pub fn tool_input(payload: &Value) -> Value {
    if payload["toolInput"].is_object() {
        return payload["toolInput"].clone();
    }
    crate::hook_source::tool_args(payload)
}

/// What a prompt is predicted by: the tool, and for a shell command its program (the first word that
/// is not a `VAR=value`, without its directory).
pub fn signature(payload: &Value) -> Option<String> {
    let tool = payload["toolName"].as_str().filter(|t| !t.is_empty())?;
    if !matches!(tool, "bash" | "powershell" | "shell") {
        return Some(tool.to_owned());
    }
    let input = tool_input(payload);
    let program = input["command"]
        .as_str()
        .and_then(|c| c.split_whitespace().find(|w| !w.contains('=')))
        .map_or("", |w| w.rsplit(['/', '\\']).next().unwrap_or(w));
    Some(format!("{tool}:{program}"))
}

impl Learner {
    fn sessions(&self) -> MutexGuard<'_, HashMap<String, Sess>> {
        // a panic while holding it leaves at worst a stale lesson: keep going
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A `permissionRequest` from session `key`. `terminal`: the CLI has a terminal (`prompt` handles
    /// it); `devices`: devices linked now. A request let through is remembered for [`Self::on_line`].
    pub fn request(&self, key: &str, payload: &Value, terminal: bool, devices: usize) -> Verdict {
        if terminal {
            return Verdict::Pass("terminal");
        }
        let Some(sig) = signature(payload) else {
            return Verdict::Pass("no_tool");
        };
        let mut g = self.sessions();
        let s = g.entry(key.to_owned()).or_default();
        if devices > 0 && s.learned.contains(&sig) {
            s.open = None;
            return Verdict::Hold;
        }
        s.open = Some((sig, Instant::now()));
        Verdict::Pass(if devices == 0 {
            "no_device"
        } else {
            "unlearned"
        })
    }

    /// A held request ended with no decision: the app prompts now, or runs the tool if it would not.
    pub fn released(&self, key: &str, payload: &Value) {
        if let Some(sig) = signature(payload) {
            let mut g = self.sessions();
            g.entry(key.to_owned()).or_default().open = Some((sig, Instant::now()));
        }
    }

    /// Any other hook line of session `key` (`event` lower-case).
    pub fn on_line(&self, key: &str, event: &str, payload: &Value) -> Option<Lesson> {
        let mut g = self.sessions();
        if event == "sessionend" {
            g.remove(key);
            return None;
        }
        let s = g.get_mut(key)?;
        match event {
            "notification" if payload["notification_type"] == "permission_prompt" => {
                let (sig, at) = s.open.take()?;
                (at.elapsed() <= LEARN_WITHIN && s.learned.insert(sig.clone()))
                    .then_some(Lesson::Learned(sig))
            }
            "posttooluse" | "posttoolusefailure" => {
                let tool = payload["toolName"].as_str()?;
                let (sig, _) = s.open.as_ref()?;
                if sig.split(':').next() != Some(tool) {
                    return None;
                }
                let (sig, _) = s.open.take()?;
                s.learned.remove(&sig).then_some(Lesson::Unlearned(sig))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn req(cmd: &str) -> Value {
        json!({"toolName": "bash", "toolInput": {"command": cmd}, "permissionSuggestions": []})
    }

    #[test]
    fn signature_is_the_tool_and_a_commands_program() {
        assert_eq!(signature(&req("ls -la /tmp")).unwrap(), "bash:ls");
        assert_eq!(
            signature(&req("FOO=1 /usr/bin/git push")).unwrap(),
            "bash:git"
        );
        let post = json!({"toolName": "bash", "toolArgs": "{\"command\":\"git status\"}"});
        assert_eq!(signature(&post).unwrap(), "bash:git");
        assert_eq!(
            signature(&json!({"toolName": "web_fetch", "toolInput": {"url": "x"}})).unwrap(),
            "web_fetch"
        );
        assert_eq!(signature(&json!({})), None);
    }

    #[test]
    fn a_prompt_after_a_let_through_request_is_learned_and_held_next_time() {
        let l = Learner::default();
        let r = req("ls /tmp");
        assert_eq!(l.request("k", &r, false, 1), Verdict::Pass("unlearned"));
        let prompt = json!({"notification_type": "permission_prompt"});
        assert_eq!(
            l.on_line("k", "notification", &prompt),
            Some(Lesson::Learned("bash:ls".into()))
        );
        assert_eq!(l.request("k", &req("ls -la /etc"), false, 1), Verdict::Hold);
        // another session, a terminal, or no device: never held
        assert_eq!(l.request("other", &r, false, 1), Verdict::Pass("unlearned"));
        assert_eq!(l.request("k", &r, true, 1), Verdict::Pass("terminal"));
        assert_eq!(l.request("k", &r, false, 0), Verdict::Pass("no_device"));
    }

    #[test]
    fn other_notifications_and_late_prompts_teach_nothing() {
        let l = Learner::default();
        l.request("k", &req("ls"), false, 1);
        let idle = json!({"notification_type": "agent_idle"});
        assert_eq!(l.on_line("k", "notification", &idle), None);
        // no request let through: a prompt is not attributed to anything
        let prompt = json!({"notification_type": "permission_prompt"});
        assert_eq!(l.on_line("x", "notification", &prompt), None);
        l.inner.lock().unwrap().get_mut("k").unwrap().open = Instant::now()
            .checked_sub(LEARN_WITHIN * 2)
            .map(|t| ("bash:ls".into(), t));
        assert_eq!(l.on_line("k", "notification", &prompt), None);
        assert_eq!(
            l.request("k", &req("ls"), false, 1),
            Verdict::Pass("unlearned")
        );
    }

    #[test]
    fn a_released_hold_that_runs_without_a_prompt_unlearns() {
        let l = Learner::default();
        let r = req("git push");
        l.request("k", &r, false, 1);
        let prompt = json!({"notification_type": "permission_prompt"});
        l.on_line("k", "notification", &prompt);
        assert_eq!(l.request("k", &r, false, 1), Verdict::Hold);
        // the window ran out; the app had been told "allow for the session": no prompt, the tool ran
        l.released("k", &r);
        let other = json!({"toolName": "view"});
        assert_eq!(l.on_line("k", "posttooluse", &other), None);
        let post = json!({"toolName": "bash", "toolArgs": {"command": "git push"}});
        assert_eq!(
            l.on_line("k", "posttooluse", &post),
            Some(Lesson::Unlearned("bash:git".into()))
        );
        assert_eq!(l.request("k", &r, false, 1), Verdict::Pass("unlearned"));
        l.on_line("k", "sessionend", &json!({}));
        assert!(l.inner.lock().unwrap().is_empty());
    }
}
