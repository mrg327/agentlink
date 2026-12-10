//! Replies for Copilot sessions with no terminal (the GitHub Copilot desktop app; issue 20261207-267f).
//!
//! Everything the device types (keyboard, quick-reply tiles, quick replies, dictation, queued
//! messages) goes through `focus::Terminal`. Such a session has nothing to type into, so its terminal
//! is this inbox: the keys build a line here and Enter files it. Copilot's hooks take it from there
//! (agentlink-hook): `postToolUse` hands it to the model mid-turn as `additionalContext`, and
//! `agentStop` starts a new turn with it as the prompt (`decision: block`). A finished turn's
//! `agentStop` waits here for a reply while a device is linked (`hook_source`).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::focus::FocusError;

#[derive(Default)]
struct Mailbox {
    /// The line being composed (not sent yet).
    line: String,
    /// Sent lines not yet taken by a hook, oldest first.
    sent: Vec<String>,
    /// Esc (Stop) from the device: the turn is to stop. Held until the turn ends or a new prompt.
    stop: bool,
    /// Hooks waiting in [`Inbox::wait`] now.
    waiting: u32,
    /// The device let the waiting hook go (a dismissed card) without a reply.
    released: bool,
}

/// Told the session's queued lines whenever they change (`""`: none), for the card's `qd`.
pub type Observer = Box<dyn Fn(&str, &str) + Send + Sync>;

#[derive(Default)]
pub struct Inbox {
    boxes: Mutex<HashMap<String, Mailbox>>,
    filed: tokio::sync::Notify,
    observer: std::sync::OnceLock<Observer>,
}

static GLOBAL: LazyLock<Inbox> = LazyLock::new(Inbox::default);

pub fn global() -> &'static Inbox {
    &GLOBAL
}

impl Inbox {
    fn boxes(&self) -> MutexGuard<'_, HashMap<String, Mailbox>> {
        self.boxes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keys for session `key`, in kitty's `send-text` form (typing.rs): `\\` a backslash, `\x7f`
    /// deletes a char, `\r` sends the line. Esc (an interrupt) cannot be delivered.
    /// Sets the observer of queued lines (once; the daemon's registry).
    pub fn observe(&self, f: Observer) {
        let _ = self.observer.set(f);
    }

    fn changed(&self, key: &str, queued: &str) {
        if let Some(f) = self.observer.get() {
            f(key, queued);
        }
    }

    pub fn send_keys(&self, key: &str, keys: &str) -> Result<(), FocusError> {
        if keys == "\\x1b" {
            // Stop: the hooks stop the turn (agentlink-hook) and end a held agentStop
            self.boxes().entry(key.to_owned()).or_default().stop = true;
            tracing::info!("inbox: stop for {key}");
            self.filed.notify_waiters();
            return Ok(());
        }
        if keys.starts_with("\\x1b") {
            return Err(FocusError::Unsupported);
        }
        let mut filed = false;
        let held = {
            let mut g = self.boxes();
            let b = g.entry(key.to_owned()).or_default();
            let mut rest = keys;
            while let Some(c) = rest.chars().next() {
                if c != '\\' {
                    b.line.push(c);
                    rest = &rest[c.len_utf8()..];
                } else if let Some(r) = rest.strip_prefix("\\\\") {
                    b.line.push('\\');
                    rest = r;
                } else if let Some(r) = rest.strip_prefix("\\x7f") {
                    b.line.pop();
                    rest = r;
                } else if let Some(r) = rest.strip_prefix("\\r") {
                    let line = std::mem::take(&mut b.line);
                    let line = line.trim();
                    if !line.is_empty() {
                        b.sent.push(line.to_owned());
                        filed = true;
                    }
                    rest = r;
                } else {
                    b.line.push('\\');
                    rest = &rest[1..];
                }
            }
            b.waiting > 0
        };
        if filed {
            if held {
                tracing::info!("inbox: line sent for {key}, a held hook takes it");
            } else {
                tracing::info!("inbox: line sent for {key}, no hold: queued until the next hook");
            }
            let queued = self
                .boxes()
                .get(key)
                .map(|b| b.sent.join(" "))
                .unwrap_or_default();
            self.changed(key, &queued);
            self.filed.notify_waiters();
        }
        Ok(())
    }

    /// The sent lines of `key`, joined, removing them.
    pub fn take(&self, key: &str) -> Option<String> {
        let text = {
            let mut g = self.boxes();
            let b = g.get_mut(key).filter(|b| !b.sent.is_empty())?;
            std::mem::take(&mut b.sent).join("\n\n")
        };
        self.changed(key, "");
        Some(text)
    }

    /// Whether the device asked the session's turn to stop.
    pub fn stopping(&self, key: &str) -> bool {
        self.boxes().get(key).is_some_and(|b| b.stop)
    }

    /// The turn ended or a new one began: a Stop no longer applies. Returns whether one was set.
    pub fn clear_stop(&self, key: &str) -> bool {
        self.boxes()
            .get_mut(key)
            .is_some_and(|b| std::mem::take(&mut b.stop))
    }

    /// Lets a hook waiting for the session's reply go without one (the card was dismissed). Does
    /// nothing when no hook waits, so a later wait is not cut short.
    pub fn release(&self, key: &str) -> bool {
        let released = match self.boxes().get_mut(key) {
            Some(b) if b.waiting > 0 => {
                b.released = true;
                true
            }
            _ => false,
        };
        if released {
            tracing::info!("inbox: wait released for {key}");
            self.filed.notify_waiters();
        }
        released
    }

    /// Waits up to `window` for a line sent to `key`. `None`: nothing was sent.
    pub async fn wait(&self, key: &str, window: Duration) -> Option<String> {
        struct Waiting<'a>(&'a Inbox, &'a str);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                if let Some(b) = self.0.boxes().get_mut(self.1) {
                    b.waiting = b.waiting.saturating_sub(1);
                    if b.waiting == 0 {
                        b.released = false;
                    }
                }
            }
        }
        self.boxes().entry(key.to_owned()).or_default().waiting += 1;
        let _waiting = Waiting(self, key);
        let deadline = tokio::time::Instant::now() + window;
        loop {
            let filed = self.filed.notified();
            tokio::pin!(filed);
            filed.as_mut().enable();
            if let Some(text) = self.take(key) {
                return Some(text);
            }
            if self.boxes().get(key).is_some_and(|b| b.released || b.stop) {
                return None;
            }
            tokio::select! {
                _ = &mut filed => {}
                _ = tokio::time::sleep_until(deadline) => return None,
            }
        }
    }

    /// The session ended: drop what it had.
    pub fn remove(&self, key: &str) {
        if self.boxes().remove(key).is_some_and(|b| !b.sent.is_empty()) {
            self.changed(key, "");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_build_a_line_and_enter_sends_it() {
        let i = Inbox::default();
        i.send_keys("k", "fix teh").unwrap();
        i.send_keys("k", "\\x7f\\x7fhe C:\\\\tmp").unwrap();
        assert_eq!(i.take("k"), None, "nothing sent yet");
        i.send_keys("k", "\\r").unwrap();
        assert_eq!(i.take("k").as_deref(), Some("fix the C:\\tmp"));
        assert_eq!(i.take("k"), None);
        i.send_keys("k", "  \\r").unwrap();
        assert_eq!(i.take("k"), None, "a blank line is not sent");
        assert!(matches!(
            i.send_keys("k", "\\x1b[A"),
            Err(FocusError::Unsupported)
        ));
        i.send_keys("k", "a \\\\x1b\\r").unwrap();
        assert_eq!(
            i.take("k").as_deref(),
            Some("a \\x1b"),
            "typed text, not an Esc"
        );
    }

    #[test]
    fn lines_queue_per_session() {
        let i = Inbox::default();
        i.send_keys("a", "one\\r").unwrap();
        i.send_keys("a", "two\\r").unwrap();
        i.send_keys("b", "other\\r").unwrap();
        assert_eq!(i.take("a").as_deref(), Some("one\n\ntwo"));
        i.remove("b");
        assert_eq!(i.take("b"), None);
    }

    #[tokio::test]
    async fn a_wait_ends_on_a_sent_line_or_the_clock() {
        let i = std::sync::Arc::new(Inbox::default());
        let j = std::sync::Arc::clone(&i);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            j.send_keys("k", "go on\\r").unwrap();
        });
        let got = i.wait("k", Duration::from_secs(5)).await;
        assert_eq!(got.as_deref(), Some("go on"));
        assert_eq!(i.wait("k", Duration::from_millis(10)).await, None);
    }

    #[tokio::test]
    async fn a_dismiss_or_a_stop_ends_a_wait_without_a_reply() {
        let i = std::sync::Arc::new(Inbox::default());
        assert!(!i.release("k"), "no one waits: nothing to release");
        let j = std::sync::Arc::clone(&i);
        let w = tokio::spawn(async move { j.wait("k", Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(i.release("k"));
        assert_eq!(w.await.unwrap(), None);
        // the release was for that wait only
        i.send_keys("k", "later\\r").unwrap();
        assert_eq!(
            i.wait("k", Duration::from_secs(5)).await.as_deref(),
            Some("later")
        );
        // Stop: ends a wait and holds until the turn ends
        let j = std::sync::Arc::clone(&i);
        let w = tokio::spawn(async move { j.wait("k", Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        i.send_keys("k", "\\x1b").unwrap();
        assert_eq!(w.await.unwrap(), None);
        assert!(i.stopping("k"));
        assert!(i.clear_stop("k"));
        assert!(!i.stopping("k"));
    }

    #[test]
    fn the_observer_sees_queued_lines_come_and_go() {
        let i = Inbox::default();
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let s = std::sync::Arc::clone(&seen);
        i.observe(Box::new(move |k, q| {
            s.lock().unwrap().push(format!("{k}={q}"));
        }));
        i.send_keys("k", "one\\rtwo\\r").unwrap();
        i.take("k");
        assert_eq!(*seen.lock().unwrap(), vec!["k=one two", "k="]);
    }
}
