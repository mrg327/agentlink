//! Queued messages (PROTOCOL §6d, proto 0.17): a quick reply or a dictation sent with `q` is typed at
//! once, even while the agent works (waiting for the turn to end made replies stale; the agent takes
//! what is typed mid-turn). Only while typing would answer something instead (an open request, an
//! approval or a question) is it held here, in memory, and typed once that clears. One delivery task
//! serves the whole daemon, so two linked devices never type it twice.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agentlink_proto::{InputSub, SessState, Session};
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;

use crate::ctx::CoreCtx;
use crate::registry::{clip, Route, Update};

/// How long the terminal gets to settle after the session can take input.
pub const SETTLE: Duration = Duration::from_secs(2);
/// Longest `qd` the device is sent.
const PREVIEW_CHARS: usize = 48;

struct Queued {
    text: String,
    /// Where the text came from (a reply index or a recording), for the audit line: never the text.
    source: String,
}

impl Queued {
    fn append(&mut self, text: &str, source: &str) {
        self.text.push(' ');
        self.text.push_str(text);
        self.source = format!("{}, {source}", self.source);
    }
}

#[derive(Default)]
pub struct Queue {
    msgs: Mutex<HashMap<u64, Queued>>,
    /// Sessions with a delivery in flight.
    busy: Mutex<HashSet<u64>>,
    /// The (state, sub) a session was in when delivery failed: no retry until it changes.
    failed: Mutex<HashMap<u64, Phase>>,
}

type Phase = (Option<SessState>, Option<InputSub>);

impl Queue {
    /// Holds `text` for `sid`, after any message already held for it (issue 20261217-8288: a
    /// second dictation must not drop the first). The two are typed as one message, joined by a
    /// space: a newline could press Enter between them. Returns the `qd` preview of the whole.
    pub fn put(&self, sid: u64, text: String, source: String) -> String {
        let mut msgs = self.msgs.lock().unwrap();
        let q = msgs
            .entry(sid)
            .and_modify(|q| q.append(&text, &source))
            .or_insert(Queued { text, source });
        preview(&q.text)
    }

    pub fn remove(&self, sid: u64) -> bool {
        self.msgs.lock().unwrap().remove(&sid).is_some()
    }

    pub fn is_empty_for(&self, sid: u64) -> bool {
        !self.msgs.lock().unwrap().contains_key(&sid)
    }

    fn sids(&self) -> Vec<u64> {
        self.msgs.lock().unwrap().keys().copied().collect()
    }

    fn take(&self, sid: u64) -> Option<Queued> {
        self.msgs.lock().unwrap().remove(&sid)
    }

    /// Puts a message back after a failed delivery, ahead of any queued meanwhile.
    fn restore(&self, sid: u64, mut q: Queued) {
        let mut msgs = self.msgs.lock().unwrap();
        if let Some(newer) = msgs.remove(&sid) {
            q.append(&newer.text, &newer.source);
        }
        msgs.insert(sid, q);
    }

    fn begin(&self, sid: u64) -> bool {
        self.busy.lock().unwrap().insert(sid)
    }

    fn end(&self, sid: u64) {
        self.busy.lock().unwrap().remove(&sid);
    }
}

/// The start of `text` for the device: at most 48 chars on one line, cut with `…`.
pub fn preview(text: &str) -> String {
    let one_line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    clip(&one_line, PREVIEW_CHARS)
}

/// Whether the session can be typed into now (PROTOCOL §6d): a working agent can (the user owns
/// the consequences); one waiting on a request, an approval or a question cannot.
pub fn can_take_input(session: &Session, request_open: bool) -> bool {
    crate::typing::refusal(session, request_open).is_none()
}

pub fn spawn_delivery(shared: Arc<CoreCtx>, settle: Duration) {
    let (_, mut rx) = shared.registry.subscribe();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(Update::Gone(sid)) => {
                    shared.queue.remove(sid);
                }
                // a state change (even back to the same state) earns a new attempt
                Ok(Update::Upsert(s)) if s.st.is_some() => {
                    shared.queue.failed.lock().unwrap().remove(&s.sid);
                }
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
            for sid in shared.queue.sids() {
                if ready(&shared, sid) && shared.queue.begin(sid) {
                    let shared = shared.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(settle).await;
                        deliver(&shared, sid).await;
                        shared.queue.end(sid);
                    });
                }
            }
        }
    });
}

fn ready(shared: &CoreCtx, sid: u64) -> bool {
    match shared.registry.route(sid) {
        Route::Ready(s, _) => {
            can_take_input(&s, shared.broker.open_for(sid))
                && shared.queue.failed.lock().unwrap().get(&sid) != Some(&(s.st, s.sub))
        }
        Route::Unknown => {
            shared.queue.remove(sid);
            false
        }
        Route::Unsupported => false,
    }
}

/// Types the queued message of `sid` if the session can take it now. A refusal or a failure keeps
/// the message for the session's next change.
async fn deliver(shared: &CoreCtx, sid: u64) {
    let (ctx, phase) = match shared.registry.route(sid) {
        Route::Ready(s, ctx) if can_take_input(&s, shared.broker.open_for(sid)) => {
            (ctx, (s.st, s.sub))
        }
        Route::Unknown => {
            shared.queue.remove(sid);
            return;
        }
        _ => return,
    };
    let Some(q) = shared.queue.take(sid) else {
        return;
    };
    let term = shared.term.clone();
    let text = q.text.clone();
    let res =
        tokio::task::spawn_blocking(move || crate::typing::type_reply(term.as_ref(), &ctx, &text))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
    shared.trace.audit(
        "queue_deliver",
        Some(sid),
        None,
        json!({"source": q.source, "ok": res.is_ok()}),
    );
    match res {
        Ok(()) => {
            shared.queue.failed.lock().unwrap().remove(&sid);
            if shared.queue.is_empty_for(sid) {
                shared.registry.set_qd(sid, "");
            }
        }
        Err(m) => {
            tracing::warn!("sid {sid}: queued message not typed, kept for later: {m}");
            shared.queue.restore(sid, q);
            shared.queue.failed.lock().unwrap().insert(sid, phase);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_one_line_of_at_most_48_chars() {
        assert_eq!(preview("fix it\nthen\r\nrun"), "fix it then  run");
        let long = "é".repeat(60);
        let p = preview(&long);
        assert_eq!(p.chars().count(), 48);
        assert!(p.ends_with('…'));
        assert_eq!(preview(&"a".repeat(48)), "a".repeat(48));
    }

    #[test]
    fn a_second_message_is_appended_and_a_restored_one_stays_first() {
        let q = Queue::default();
        assert_eq!(q.put(1, "first".into(), "recording 1".into()), "first");
        assert_eq!(
            q.put(1, "second".into(), "recording 2".into()),
            "first second"
        );
        let held = q.take(1).unwrap();
        assert_eq!(held.source, "recording 1, recording 2");
        q.put(1, "third".into(), "reply 0".into());
        q.restore(1, held);
        let all = q.take(1).unwrap();
        assert_eq!(all.text, "first second third");
        assert_eq!(all.source, "recording 1, recording 2, reply 0");
        assert!(q.is_empty_for(1));
    }
}
