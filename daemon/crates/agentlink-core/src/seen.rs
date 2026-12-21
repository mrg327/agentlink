//! Which sessions the user has seen since their last turn ended, kept across daemon restarts
//! (`seen.json` in the daemon's home): session key -> when it was marked seen (unix ms). A session
//! that enters done or error drops out, so a later turn is unseen again. On a restart, a session
//! found again is seen only if its mark is not older than the last turn its log shows ended.

use std::collections::HashMap;
use std::path::PathBuf;

/// How long a mark is kept: an older session comes back unseen.
const KEEP_MS: i64 = 30 * 24 * 3600 * 1000;
/// The app may write a turn's end to its log a moment after the hook that ended it.
const SLACK_MS: i64 = 5_000;

#[derive(Default)]
pub struct SeenStore {
    path: Option<PathBuf>,
    marks: HashMap<String, i64>,
}

impl SeenStore {
    /// The marks in `path` (none when it is missing or unreadable), younger than [`KEEP_MS`] at `now`.
    pub fn load(path: PathBuf, now: i64) -> Self {
        let marks: HashMap<String, i64> = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let marks = marks
            .into_iter()
            .filter(|(_, at)| now - at < KEEP_MS)
            .collect();
        SeenStore {
            path: Some(path),
            marks,
        }
    }

    pub fn mark(&mut self, key: &str, now: i64) {
        self.marks.insert(key.to_owned(), now);
        self.save();
    }

    pub fn clear(&mut self, key: &str) {
        if self.marks.remove(key).is_some() {
            self.save();
        }
    }

    /// Whether `key` was seen after its last turn ended at `ended` (unix ms; `None`: not known).
    pub fn seen_since(&self, key: &str, ended: Option<i64>) -> bool {
        self.marks
            .get(key)
            .is_some_and(|at| ended.is_none_or(|e| at + SLACK_MS >= e))
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(bytes) = serde_json::to_vec(&self.marks) else {
            return;
        };
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_err() || std::fs::rename(&tmp, path).is_err() {
            tracing::warn!("seen: cannot write {}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_survives_a_reload_until_a_later_turn_ends() {
        let dir = std::env::temp_dir().join(format!("agentlink-seenstore-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("seen.json");
        let _ = std::fs::remove_file(&path);
        let mut s = SeenStore::load(path.clone(), 1_000_000);
        s.mark("copilot:a", 1_000_000);
        s.mark("copilot:b", 1_000_000);
        s.clear("copilot:b");
        let s = SeenStore::load(path.clone(), 2_000_000);
        assert!(s.seen_since("copilot:a", Some(900_000)));
        assert!(
            s.seen_since("copilot:a", Some(1_003_000)),
            "within the slack"
        );
        assert!(
            !s.seen_since("copilot:a", Some(1_010_000)),
            "a later turn ended"
        );
        assert!(s.seen_since("copilot:a", None));
        assert!(!s.seen_since("copilot:b", None));
        let s = SeenStore::load(path.clone(), 1_000_000 + KEEP_MS);
        assert!(!s.seen_since("copilot:a", None), "too old");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
