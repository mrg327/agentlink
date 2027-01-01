//! Claude Code sessions that run somewhere else: cloud sessions (claude.ai/code) and sessions with
//! Remote Control on the user's other machines (issue 20270101-d9bc, a trial).
//!
//! No hook of theirs reaches this daemon. The Claude Code mod in `integrations/claude-cloud` runs
//! in a local session and passes on what its `ListAgents` tool shows, once a minute, as a
//! `CloudSessions` hook line: `{"rows": [{"name", "ref", "id"?, "kind", "status"}]}`, newest first.
//! The list has a name and a coarse status, nothing else. So a session here shows as working or
//! idle, and going from working to anything else but offline counts as a finished turn. Nothing can
//! be typed into one or answered: it is recorded as another host's, which routes no command.

use crate::registry::{HostCtx, SessionEvent, SessionPatch, Via};
use agentlink_proto::{Agent, SessState, Session};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

/// The hook line's event name, in lower case.
pub const EVENT: &str = "cloudsessions";

/// A session no report has named for this long is gone: three reports missed, or the local session
/// that relays them has ended.
const TTL_S: u64 = 240;

/// The resting sessions shown per kind, newest first. The list goes back months; a working session
/// is always shown.
const RECENT: usize = 8;

/// The summary of a session whose machine is not connected.
const OFFLINE: &str = "offline";

/// The host name a Remote Control session shows. Its space keeps it apart from a real host's.
const REMOTE_CONTROL: &str = "Remote Control";

/// Whether `s` works without this machine: no reason to keep it awake (keepawake.rs).
pub fn elsewhere(s: &Session) -> bool {
    s.ag == Some(Agent::Cloud) || s.hn.as_deref() == Some(REMOTE_CONTROL)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Cloud,
    /// A session on another machine, listed through Remote Control.
    Remote,
}

impl Kind {
    fn of(row: &Value) -> Option<Self> {
        match row["kind"].as_str()? {
            "cloud" => Some(Kind::Cloud),
            "remote" => Some(Kind::Remote),
            _ => None,
        }
    }

    fn via(self) -> Via {
        let host = match self {
            Kind::Cloud => "cloud",
            Kind::Remote => REMOTE_CONTROL,
        };
        Via::Remote {
            host: host.to_owned(),
            os: String::new(),
            attach: None,
        }
    }

    /// The device's mark: its cloud glyph, or Claude Code's own.
    fn agent(self) -> Agent {
        match self {
            Kind::Cloud => Agent::Cloud,
            Kind::Remote => Agent::Claude,
        }
    }
}

struct Seen {
    name: String,
    status: String,
    /// When a report last named it (unix seconds).
    at: u64,
}

/// What the last reports said, by registry key.
#[derive(Default)]
pub struct CloudSessions(Mutex<HashMap<String, Seen>>);

static GLOBAL: LazyLock<CloudSessions> = LazyLock::new(CloudSessions::default);

pub fn global() -> &'static CloudSessions {
    &GLOBAL
}

impl CloudSessions {
    /// The registry events of one report. `shown(key)` says whether the registry still has a
    /// session: one it dropped (rested too long) stays away until its status changes.
    pub fn report(
        &self,
        payload: &Value,
        now: u64,
        shown: impl Fn(&str) -> bool,
    ) -> Vec<SessionEvent> {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut resting: HashMap<Kind, usize> = HashMap::new();
        let mut out = Vec::new();
        for row in payload["rows"].as_array().into_iter().flatten() {
            let text = |k: &str| row[k].as_str().map(str::trim).filter(|s| !s.is_empty());
            let (Some(kind), Some(name)) = (Kind::of(row), text("name")) else {
                continue;
            };
            let Some(id) = text("id").or_else(|| text("ref")) else {
                continue; // two sessions may share a name: it identifies nothing
            };
            let status = text("status").unwrap_or("idle").to_ascii_lowercase();
            let works = works(&status);
            if !works {
                let n = resting.entry(kind).or_default();
                *n += 1;
                if *n > RECENT {
                    continue;
                }
            }
            let via = kind.via();
            let key = via.key(&format!("claude:{id}"));
            let old = known.insert(
                key.clone(),
                Seen {
                    name: name.to_owned(),
                    status: status.clone(),
                    at: now,
                },
            );
            let moved = old.as_ref().is_none_or(|o| o.status != status);
            let renamed = old.as_ref().is_some_and(|o| o.name != name);
            if !moved && !(renamed && shown(&key)) {
                continue;
            }
            let mut patch = SessionPatch::new(kind.agent());
            patch.repo = Some(name.to_owned());
            if moved {
                let worked = old.is_some_and(|o| self::works(&o.status));
                let state = match (works, worked) {
                    (true, _) => SessState::Work,
                    (false, true) if status != OFFLINE => SessState::Done,
                    (false, _) => SessState::Idle,
                };
                patch.state = Some(state);
                // nothing finished while this daemon looked: no unread mark
                patch.seen = (state == SessState::Idle).then_some(true);
                // the glyph says working and idle; any other word is the list's own
                let plain = works || status == "idle";
                patch.summary = Some(if plain { String::new() } else { status });
            }
            out.push(SessionEvent::Update {
                key,
                via,
                patch,
                ctx: HostCtx::default(),
            });
        }
        out
    }

    /// Ends the sessions no report has named for [`TTL_S`].
    pub fn expire(&self, now: u64) -> Vec<SessionEvent> {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut gone = Vec::new();
        known.retain(|key, s| {
            let keep = now.saturating_sub(s.at) <= TTL_S;
            if !keep {
                gone.push(SessionEvent::End { key: key.clone() });
            }
            keep
        });
        gone
    }
}

/// Whether the list's status word means a running turn.
fn works(status: &str) -> bool {
    matches!(status, "running" | "busy" | "working")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Registry, Route};
    use crate::trace::Trace;
    use serde_json::json;

    struct Rig {
        cs: CloudSessions,
        reg: Registry,
    }

    impl Rig {
        fn new() -> Self {
            Rig {
                cs: CloudSessions::default(),
                reg: Registry::new(Trace::null()),
            }
        }

        /// Applies a report; how many events it gave.
        fn report(&self, now: u64, rows: &Value) -> usize {
            let evs = self.cs.report(&json!({"rows": rows}), now, |k| {
                self.reg.sid_of(k).is_some()
            });
            let n = evs.len();
            evs.into_iter().for_each(|e| self.reg.apply(e));
            n
        }

        fn one(&self) -> agentlink_proto::Session {
            let v = self.reg.sessions();
            assert_eq!(v.len(), 1);
            v[0].clone()
        }
    }

    fn row(name: &str, id: &str, kind: &str, status: &str) -> Value {
        json!({"name": name, "ref": id, "kind": kind, "status": status})
    }

    #[test]
    fn a_cloud_session_works_then_finishes_and_takes_no_command() {
        let r = Rig::new();
        r.report(0, &json!([row("Agent Link", "594167", "cloud", "running")]));
        let s = r.one();
        assert_eq!((s.ag, s.st), (Some(Agent::Cloud), Some(SessState::Work)));
        assert_eq!(s.repo.as_deref(), Some("Agent Link"));
        assert_eq!(s.hn.as_deref(), Some("cloud"));
        assert!(matches!(r.reg.route(s.sid), Route::Unsupported));
        let now = crate::registry::now_unix();
        assert!(!crate::keepawake::busy(&[s], now), "the PC may sleep");
        // the same again says nothing
        let again = json!([row("Agent Link", "594167", "cloud", "running")]);
        assert_eq!(r.report(60, &again), 0);
        r.report(120, &json!([row("Agent Link", "594167", "cloud", "idle")]));
        let s = r.one();
        assert_eq!((s.st, s.seen), (Some(SessState::Done), Some(false)));
    }

    #[test]
    fn a_session_first_seen_idle_or_cut_off_is_no_finish() {
        let r = Rig::new();
        r.report(0, &json!([row("a", "1", "cloud", "idle")]));
        let s = r.one();
        assert_eq!((s.st, s.seen), (Some(SessState::Idle), Some(true)));

        let r = Rig::new();
        r.report(0, &json!([row("desk", "2", "remote", "running")]));
        let s = r.one();
        assert_eq!(s.ag, Some(Agent::Claude));
        assert!(elsewhere(&s));
        r.report(60, &json!([row("desk", "2", "remote", "offline")]));
        let s = r.one();
        assert_eq!(
            (s.st, s.sum.as_deref()),
            (Some(SessState::Idle), Some("offline"))
        );
    }

    #[test]
    fn only_recent_resting_sessions_show_and_working_ones_always() {
        let r = Rig::new();
        let mut rows: Vec<Value> = (0..30)
            .map(|i| row(&format!("old {i}"), &format!("c{i}"), "cloud", "idle"))
            .collect();
        rows.push(row("busy", "late", "cloud", "running"));
        rows.push(row("desk", "r1", "remote", "idle"));
        r.report(0, &json!(rows));
        let names: Vec<_> = r
            .reg
            .sessions()
            .into_iter()
            .filter_map(|s| s.repo)
            .collect();
        assert_eq!(names.len(), RECENT + 2);
        for n in ["old 0", "old 7", "busy", "desk"] {
            assert!(names.iter().any(|x| x == n), "{n}");
        }
        assert!(!names.iter().any(|x| x == "old 8"));
    }

    #[test]
    fn a_session_no_report_names_ends_and_a_dropped_one_stays_away() {
        let r = Rig::new();
        let idle = json!([row("a", "1", "cloud", "idle")]);
        r.report(0, &idle);
        assert!(r.cs.expire(TTL_S).is_empty());
        // the registry drops one that rested too long: the next report does not bring it back
        let rested = crate::registry::now_unix() + 100_000;
        r.reg.prune(rested, 1, |_| false);
        r.report(60, &idle);
        r.report(70, &json!([row("renamed", "1", "cloud", "idle")]));
        assert!(r.reg.sessions().is_empty());
        r.report(120, &json!([row("renamed", "1", "cloud", "running")]));
        assert_eq!(r.one().repo.as_deref(), Some("renamed"));
        r.cs.expire(121 + TTL_S)
            .into_iter()
            .for_each(|e| r.reg.apply(e));
        assert!(r.reg.sessions().is_empty());
    }

    #[test]
    fn rows_it_cannot_tell_apart_or_place_are_skipped() {
        let r = Rig::new();
        r.report(
            0,
            &json!([
                {"name": "no id", "kind": "cloud", "status": "idle"},
                {"ref": "x", "kind": "cloud", "status": "idle"},
                row("local", "y", "interactive", "busy"),
                "text",
            ]),
        );
        assert!(r.reg.sessions().is_empty());
        assert!(r.cs.report(&json!({}), 0, |_| true).is_empty());
    }
}
