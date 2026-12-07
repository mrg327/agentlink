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
}

#[derive(Default)]
pub struct Inbox {
    boxes: Mutex<HashMap<String, Mailbox>>,
    filed: tokio::sync::Notify,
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
    pub fn send_keys(&self, key: &str, keys: &str) -> Result<(), FocusError> {
        if keys.starts_with("\\x1b") {
            return Err(FocusError::Unsupported);
        }
        let mut filed = false;
        {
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
        }
        if filed {
            tracing::info!("inbox: line sent for {key}");
            self.filed.notify_waiters();
        }
        Ok(())
    }

    /// The sent lines of `key`, joined, removing them.
    pub fn take(&self, key: &str) -> Option<String> {
        let mut g = self.boxes();
        let b = g.get_mut(key).filter(|b| !b.sent.is_empty())?;
        Some(std::mem::take(&mut b.sent).join("\n\n"))
    }

    /// Waits up to `window` for a line sent to `key`. `None`: nothing was sent.
    pub async fn wait(&self, key: &str, window: Duration) -> Option<String> {
        let deadline = tokio::time::Instant::now() + window;
        loop {
            let filed = self.filed.notified();
            tokio::pin!(filed);
            filed.as_mut().enable();
            if let Some(text) = self.take(key) {
                return Some(text);
            }
            tokio::select! {
                _ = &mut filed => {}
                _ = tokio::time::sleep_until(deadline) => return None,
            }
        }
    }

    /// The session ended: drop what it had.
    pub fn remove(&self, key: &str) {
        self.boxes().remove(key);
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
            i.send_keys("k", "\\x1b"),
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
}
