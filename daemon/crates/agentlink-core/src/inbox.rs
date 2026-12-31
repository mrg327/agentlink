//! Replies for Copilot sessions with no terminal (the GitHub Copilot desktop app; issue 20261207-267f).
//!
//! Everything the device types (keyboard, quick-reply tiles, quick replies, dictation, queued
//! messages) goes through `focus::Terminal`. Such a session has nothing to type into, so its terminal
//! is this inbox: the keys build a line here and Enter files it. Copilot's hooks take it from there
//! (agentlink-hook): `postToolUse` hands it to the model mid-turn as `additionalContext`, and
//! `agentStop` starts a new turn with it as the prompt (`decision: block`). A finished turn's
//! `agentStop` waits here for a reply while a device is linked (`hook_source`). A line for a session
//! that is idle with no hook waiting goes to the waker, which starts a new turn through the app.
//! A line a hook took but did not confirm comes back with [`Inbox::requeue`] (issue 20261230-af7b).
//!
//! Claude Code sessions in the Claude desktop app use the same inbox. Their `PostToolUse` takes a line
//! mid-turn; an idle one has a background hook (`agentlink-hook claude Idle`) waiting in
//! [`Inbox::idle`], which starts the next turn (LAST-MESSAGE.md §3.6).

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
    /// A Claude session's hook was handed the Stop, which ends the turn with no `Stop` event: the
    /// tools that still ran in it are told the same, until the next prompt.
    halted: bool,
    /// Hooks waiting in [`Inbox::wait`] now.
    waiting: u32,
    /// The device let the waiting hook go (a dismissed card) without a reply.
    released: bool,
    /// A turn is running: a hook will come by and take what is sent.
    busy: bool,
    /// The background hook that waits while a Claude session is idle; 0: none. A newer one takes the
    /// place, which ends the wait of the last.
    idle: u64,
    /// Turn ends continued with a reply (`agentStop`, `decision: block`) in a row.
    blocks: u32,
}

/// Replies the daemon hands to `agentStop` blocks in a row. Copilot ends a turn after 8 blocks
/// in a row ("Agent stop hook blocked N consecutive times; ending turn"), so the daemon stops one
/// short: past this a reply waits for the turn to end and wakes the session through the app.
pub const STOP_BLOCKS: u32 = 7;

/// How long a line sent mid-turn is left to the turn's own hooks before a waiting idle hook takes it.
const MID_TURN: Duration = Duration::from_secs(10);

/// The same for a line sent after a Stop that no hook has taken yet: the turn is to end first. An
/// interrupted turn has no hook to take it, so the line does go in the end. Should the turn live after
/// all, its tool's hook takes the Stop before Claude Code reads the line.
const AFTER_STOP: Duration = Duration::from_secs(60);

/// Told the session's queued lines whenever they change (`""`: none), for the card's `qd`.
pub type Observer = Box<dyn Fn(&str, &str) + Send + Sync>;

/// Starts a new turn in an idle session with the lines sent to it (`key`, text). On failure it
/// returns them with [`Inbox::requeue`].
pub type Waker = Box<dyn Fn(&str, String) + Send + Sync>;

#[derive(Default)]
pub struct Inbox {
    boxes: Mutex<HashMap<String, Mailbox>>,
    /// The last number given to an idle hook.
    idles: std::sync::atomic::AtomicU64,
    filed: tokio::sync::Notify,
    observer: std::sync::OnceLock<Observer>,
    waker: std::sync::OnceLock<Waker>,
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

    /// Sets the waker for idle sessions (once; the running daemon).
    pub fn wake_with(&self, f: Waker) {
        let _ = self.waker.set(f);
    }

    /// A turn of `key` started (`true`) or ended (`false`). Lines left when it ends go to the waker.
    pub fn turn(&self, key: &str, busy: bool) {
        let idle_with_lines = {
            let mut g = self.boxes();
            let b = g.entry(key.to_owned()).or_default();
            b.busy = busy;
            !busy && b.waiting == 0 && b.idle == 0 && !b.sent.is_empty()
        };
        if idle_with_lines {
            self.wake(key);
        }
        self.filed.notify_waiters();
    }

    /// Hands the sent lines of idle `key` to the waker, if there is one.
    fn wake(&self, key: &str) -> bool {
        if key.starts_with("claude:") {
            return false; // the waker is the Copilot app's; Claude has its idle hook
        }
        let Some(f) = self.waker.get() else {
            return false;
        };
        let Some(text) = self.take(key) else {
            return false;
        };
        tracing::info!("inbox: {key} is idle: waking it with the sent lines");
        f(key, text);
        true
    }

    /// Puts back lines the waker or a hook could not deliver, ahead of anything sent since, and offers
    /// them to a hook that waits. Dropped when the session has ended ([`Inbox::remove`]).
    pub fn requeue(&self, key: &str, text: String) {
        let queued = {
            let mut g = self.boxes();
            let Some(b) = g.get_mut(key) else {
                tracing::info!("inbox: {key} ended: an undelivered line is dropped");
                return;
            };
            b.sent.insert(0, text);
            b.sent.join(" ")
        };
        self.changed(key, &queued);
        self.filed.notify_waiters();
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
        let (held, busy) = {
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
            (b.waiting > 0 || b.idle > 0, b.busy)
        };
        if filed {
            if held {
                tracing::info!("inbox: line sent for {key}, a held hook takes it");
            } else if busy {
                tracing::info!("inbox: line sent for {key}, mid-turn: the next hook takes it");
            } else if self.wake(key) {
                return Ok(());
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
        self.boxes().get(key).is_some_and(|b| b.stop || b.halted)
    }

    /// A hook of Claude session `key` was handed the Stop, which ended the turn: what was sent since
    /// goes to the hook that waits for the idle session.
    pub fn halt(&self, key: &str) {
        {
            let mut g = self.boxes();
            let b = g.entry(key.to_owned()).or_default();
            b.stop = false;
            b.halted = true;
            b.busy = false;
        }
        self.filed.notify_waiters();
    }

    /// Whether the turn of `key` was ended by [`Inbox::halt`] and no other has begun.
    pub fn halted(&self, key: &str) -> bool {
        self.boxes().get(key).is_some_and(|b| b.halted)
    }

    /// The turn ended or a new one began: a Stop no longer applies. Returns whether one was set.
    pub fn clear_stop(&self, key: &str) -> bool {
        self.boxes()
            .get_mut(key)
            .is_some_and(|b| std::mem::take(&mut b.stop) | std::mem::take(&mut b.halted))
    }

    /// Whether this `agentStop` of `key` may continue the turn with a reply. `reentry`: Copilot's
    /// `stop_hook_active`, set when the turn came from an earlier block; without it the count of
    /// blocks in a row starts again.
    pub fn may_block(&self, key: &str, reentry: bool) -> bool {
        let mut g = self.boxes();
        let b = g.entry(key.to_owned()).or_default();
        if !reentry {
            b.blocks = 0;
        }
        b.blocks < STOP_BLOCKS
    }

    /// An `agentStop` of `key` was handed a reply (a block).
    pub fn blocked(&self, key: &str) {
        self.boxes().entry(key.to_owned()).or_default().blocks += 1;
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

    /// Waits, for as long as it takes, for a line sent to idle session `key`. `None`: another idle hook
    /// took over or the session ended. Dropping the wait gives the place up. The wait goes on through
    /// turns started in the app, where a line is left to the hooks of the turn for [`MID_TURN`], or
    /// [`AFTER_STOP`]: a
    /// turn that was interrupted has none, and tells nobody that it ended.
    pub async fn idle(&self, key: &str) -> Option<String> {
        struct Place<'a>(&'a Inbox, &'a str, u64);
        impl Drop for Place<'_> {
            fn drop(&mut self) {
                if let Some(b) = self.0.boxes().get_mut(self.1).filter(|b| b.idle == self.2) {
                    b.idle = 0;
                }
            }
        }
        let n = 1 + self
            .idles
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.boxes().entry(key.to_owned()).or_default().idle = n;
        self.filed.notify_waiters();
        let _place = Place(self, key, n);
        let mut since = None;
        loop {
            let filed = self.filed.notified();
            tokio::pin!(filed);
            filed.as_mut().enable();
            let (sent, busy, stop) = match self.boxes().get_mut(key).filter(|b| b.idle == n) {
                Some(b) => {
                    b.stop &= b.busy; // nothing runs that a Stop could stop
                    (!b.sent.is_empty(), b.busy, b.stop)
                }
                None => return None,
            };
            if !sent {
                filed.await;
                since = None;
                continue;
            }
            let until = *since.get_or_insert_with(tokio::time::Instant::now)
                + if stop { AFTER_STOP } else { MID_TURN };
            if !busy || tokio::time::Instant::now() >= until {
                if let Some(text) = self.take(key) {
                    return Some(text);
                }
                continue;
            }
            tokio::select! {
                () = filed => {}
                () = tokio::time::sleep_until(until) => {}
            }
        }
    }

    /// The session ended: drop what it had.
    pub fn remove(&self, key: &str) {
        if self.boxes().remove(key).is_some_and(|b| !b.sent.is_empty()) {
            self.changed(key, "");
        }
        self.filed.notify_waiters();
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

    #[test]
    fn an_idle_session_is_woken_and_a_busy_one_waits_for_its_hook() {
        let i = Inbox::default();
        let woke = std::sync::Arc::new(Mutex::new(Vec::new()));
        let w = std::sync::Arc::clone(&woke);
        i.wake_with(Box::new(move |k, t| {
            w.lock().unwrap().push(format!("{k}={t}"))
        }));
        i.send_keys("k", "first\\r").unwrap();
        assert_eq!(
            *woke.lock().unwrap(),
            vec!["k=first"],
            "idle: woken at once"
        );
        assert_eq!(i.take("k"), None, "and not left for a hook");
        i.turn("k", true);
        i.send_keys("k", "mid turn\\r").unwrap();
        assert_eq!(
            woke.lock().unwrap().len(),
            1,
            "busy: the next hook takes it"
        );
        i.turn("k", false);
        assert_eq!(
            *woke.lock().unwrap(),
            vec!["k=first", "k=mid turn"],
            "left over when the turn ends: woken"
        );
        i.requeue("k", "back".into());
        assert_eq!(
            i.take("k").as_deref(),
            Some("back"),
            "a failed wake leaves it queued"
        );
    }

    #[tokio::test]
    async fn an_idle_hook_takes_one_message_and_gives_way() {
        let i = std::sync::Arc::new(Inbox::default());
        let wait = |i: &std::sync::Arc<Inbox>| {
            let i = std::sync::Arc::clone(i);
            tokio::spawn(async move { i.idle("claude:k").await })
        };
        let pause = || tokio::time::sleep(Duration::from_millis(20));
        // sent before anything waits: kept, and handed to the first hook that comes
        i.send_keys("claude:k", "early\\r").unwrap();
        assert_eq!(wait(&i).await.unwrap().as_deref(), Some("early"));
        // of two hooks the newer waits; a Stop is nothing to an idle session
        let old = wait(&i);
        pause().await;
        let new = wait(&i);
        assert_eq!(old.await.unwrap(), None);
        i.send_keys("claude:k", "\\x1b").unwrap();
        pause().await;
        assert!(!i.stopping("claude:k"));
        i.send_keys("claude:k", "go on\\r").unwrap();
        assert_eq!(new.await.unwrap().as_deref(), Some("go on"));
        assert_eq!(i.take("claude:k"), None, "delivered once");
        let w = wait(&i);
        pause().await;
        i.remove("claude:k");
        assert_eq!(w.await.unwrap(), None);
        // a hook that was killed leaves the line for the next one
        let w = wait(&i);
        pause().await;
        w.abort();
        let _ = w.await;
        i.send_keys("claude:k", "later\\r").unwrap();
        assert_eq!(wait(&i).await.unwrap().as_deref(), Some("later"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_line_after_a_stop_waits_for_the_turn_to_end() {
        let i = std::sync::Arc::new(Inbox::default());
        let wait = || {
            let j = std::sync::Arc::clone(&i);
            tokio::spawn(async move { j.idle("claude:k").await })
        };
        let secs = |n| tokio::time::sleep(Duration::from_secs(n));
        // a tool runs on for long: its hook gets the Stop, and only then the line goes
        i.turn("claude:k", true);
        let w = wait();
        i.send_keys("claude:k", "\\x1b").unwrap();
        i.send_keys("claude:k", "do this\\r").unwrap();
        secs(30).await;
        assert!(!w.is_finished() && i.stopping("claude:k"));
        i.halt("claude:k");
        assert_eq!(w.await.unwrap().as_deref(), Some("do this"));
        assert!(i.stopping("claude:k"), "for a tool that ran beside it");
        assert!(i.clear_stop("claude:k") && !i.stopping("claude:k"));
        // nobody takes the Stop: the line goes in the end, the Stop stays for the turn
        i.turn("claude:k", true);
        let w = wait();
        i.send_keys("claude:k", "\\x1b").unwrap();
        i.send_keys("claude:k", "and this\\r").unwrap();
        secs(61).await;
        assert_eq!(w.await.unwrap().as_deref(), Some("and this"));
        assert!(i.stopping("claude:k"));
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_hook_leaves_a_running_turn_its_own_lines() {
        let i = std::sync::Arc::new(Inbox::default());
        let j = std::sync::Arc::clone(&i);
        let w = tokio::spawn(async move { j.idle("claude:k").await });
        let secs = |n| tokio::time::sleep(Duration::from_secs(n));
        secs(1).await;
        i.turn("claude:k", true);
        i.send_keys("claude:k", "mid turn\\r").unwrap();
        secs(5).await;
        assert_eq!(i.take("claude:k").as_deref(), Some("mid turn"));
        // a Stop stays for the turn's hooks, and what follows it for the next turn
        i.send_keys("claude:k", "\\x1b").unwrap();
        i.send_keys("claude:k", "next\\r").unwrap();
        secs(5).await;
        assert!(i.stopping("claude:k") && !w.is_finished());
        i.clear_stop("claude:k");
        i.turn("claude:k", false);
        assert_eq!(w.await.unwrap().as_deref(), Some("next"));
        // interrupted: no hook comes for it
        let j = std::sync::Arc::clone(&i);
        let w = tokio::spawn(async move { j.idle("claude:k").await });
        i.turn("claude:k", true);
        secs(1).await;
        i.send_keys("claude:k", "still there\\r").unwrap();
        secs(9).await;
        assert!(!w.is_finished());
        secs(2).await;
        assert_eq!(w.await.unwrap().as_deref(), Some("still there"));
    }

    #[tokio::test]
    async fn a_requeued_line_goes_first_and_to_a_waiting_hook_but_not_to_an_ended_session() {
        let i = std::sync::Arc::new(Inbox::default());
        i.send_keys("k", "one\\r").unwrap();
        let one = i.take("k").unwrap();
        i.send_keys("k", "two\\r").unwrap();
        i.requeue("k", one);
        assert_eq!(i.take("k").as_deref(), Some("one\n\ntwo"));
        let j = std::sync::Arc::clone(&i);
        let w = tokio::spawn(async move { j.wait("k", Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        i.requeue("k", "back".into());
        assert_eq!(w.await.unwrap().as_deref(), Some("back"));
        i.remove("k");
        i.requeue("k", "late".into());
        assert_eq!(i.take("k"), None);
    }

    #[tokio::test]
    async fn a_held_hook_takes_the_line_instead_of_the_waker() {
        let i = std::sync::Arc::new(Inbox::default());
        let woke = std::sync::Arc::new(Mutex::new(0));
        let w = std::sync::Arc::clone(&woke);
        i.wake_with(Box::new(move |_, _| *w.lock().unwrap() += 1));
        let j = std::sync::Arc::clone(&i);
        let hold = tokio::spawn(async move { j.wait("k", Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        i.send_keys("k", "reply\\r").unwrap();
        assert_eq!(hold.await.unwrap().as_deref(), Some("reply"));
        assert_eq!(*woke.lock().unwrap(), 0);
    }
}
