//! Nested sessions (issue 20261218-cda4): sessions another session started, such as the child
//! sessions a Copilot app Project coordinates. Devices show only top-level sessions by default. A
//! nested session reaches a device that hides them only when it needs the user (input, a request)
//! or another device selects it, the way an evicted session comes back (tidy.rs); from then on that
//! device shows it like any other. No wire change: the device just gets no `session_upd` for it.
//!
//! `AGENTLINK_NESTED`, else `~/.agentlink/nested`: one rule per line (or `;`), `show` or `hide`, then
//! an optional selector: a board (`m5stopwatch`), a class (`watch`, `desk`, `pad`, `sim`, `other`) or
//! a device uid in hex. A bare word sets the default; the last rule that names the device wins over
//! it. Missing or empty: `hide` everywhere. Read at every handshake and resync.
//!
//! Where the signal comes from (hook_source.rs [`marked`]): a Project's child session is started
//! with a prompt the app wraps in `<copilot_coordinated_child>` or a `<cross_session_message>` with
//! `forwarded_from_coordinator: true`. Runtime sub-agents (Copilot's `task` agents, Claude Code's
//! subagents) are folded into their parent session already and never make a session of their own;
//! a source with no parent signal is top level.

use crate::tidy::Uid;
use agentlink_proto::{DeviceClass, DeviceInfo};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// The setting's file under the daemon's home.
pub const FILE: &str = "nested";

/// Whether the device described by `dev` shows nested sessions, under the rules in `text`.
pub fn shows(text: &str, dev: &DeviceInfo) -> bool {
    let uid = hex::encode(dev.uid);
    let board = dev.board.to_ascii_lowercase();
    let class = class_name(dev.class);
    let (mut default, mut named) = (false, None);
    for rule in text.split(['\n', ';']) {
        let mut w = rule.split_whitespace();
        let show = match w.next().map(str::to_ascii_lowercase).as_deref() {
            Some("show") => true,
            Some("hide") => false,
            _ => continue,
        };
        match w.next().map(str::to_ascii_lowercase) {
            None => default = show,
            Some(sel) if sel == board || sel == class || sel == uid => named = Some(show),
            Some(_) => {}
        }
    }
    named.unwrap_or(default)
}

/// The rules as they stand now.
fn rules() -> String {
    if let Ok(v) = std::env::var("AGENTLINK_NESTED") {
        return v;
    }
    std::fs::read_to_string(crate::paths::home().join(FILE)).unwrap_or_default()
}

pub fn class_name(c: DeviceClass) -> &'static str {
    match c {
        DeviceClass::Watch => "watch",
        DeviceClass::Desk => "desk",
        DeviceClass::Pad => "pad",
        DeviceClass::Sim => "sim",
        DeviceClass::Other => "other",
    }
}

/// The nested sessions each device (by uid) has been shown: they stay on it like top-level ones
/// (the user can evict them with tidy). Kept apart from the evictions (`CoreCtx::tidy`).
#[derive(Default)]
pub struct Nested {
    shown: Mutex<HashMap<Uid, HashSet<u64>>>,
    /// The rules to use instead of the setting (tests).
    pub rules: Option<String>,
}

impl Nested {
    /// Whether the device described by `dev` shows nested sessions now.
    pub fn shows(&self, dev: &DeviceInfo) -> bool {
        match &self.rules {
            Some(r) => shows(r, dev),
            None => shows(&rules(), dev),
        }
    }

    pub fn contains(&self, uid: Uid, sid: u64) -> bool {
        self.lock().get(&uid).is_some_and(|s| s.contains(&sid))
    }

    /// Marks `sid` shown on `uid`.
    pub fn insert(&self, uid: Uid, sid: u64) {
        self.lock().entry(uid).or_default().insert(sid);
    }

    /// Forgets `sid` on every device: the session is gone.
    pub fn forget(&self, sid: u64) {
        for set in self.lock().values_mut() {
            set.remove(&sid);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uid, HashSet<u64>>> {
        self.shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(class: DeviceClass, board: &str, uid: [u8; 8]) -> DeviceInfo {
        DeviceInfo {
            class,
            board: board.into(),
            fw: String::new(),
            uid,
        }
    }

    #[test]
    fn hidden_by_default_and_a_named_rule_beats_the_default() {
        let watch = dev(DeviceClass::Watch, "m5stopwatch", [1; 8]);
        let desk = dev(DeviceClass::Desk, "smartipi", [0xb2; 8]);
        assert!(!shows("", &watch));
        assert!(!shows("loud\n", &watch), "an unknown word is no rule");
        assert!(shows("show", &watch));
        assert!(shows("show desk\n", &desk) && !shows("show desk", &watch));
        assert!(shows("show SmartiPi", &desk), "board, any case");
        assert!(!shows("show; hide m5stopwatch", &watch));
        assert!(
            !shows("hide m5stopwatch\nshow", &watch),
            "named wins over the default"
        );
        assert!(shows("show 0101010101010101", &watch), "uid hex");
        assert!(
            shows("hide watch\nshow m5stopwatch", &watch),
            "the last named rule"
        );
    }

    #[test]
    fn shown_is_per_device_and_forgotten_when_gone() {
        let s = Nested::default();
        s.insert([1; 8], 7);
        assert!(s.contains([1; 8], 7) && !s.contains([2; 8], 7));
        s.forget(7);
        assert!(!s.contains([1; 8], 7));
    }
}
