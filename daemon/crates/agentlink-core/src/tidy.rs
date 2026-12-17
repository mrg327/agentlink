//! Curating a device's session list (PROTOCOL.md §6m, proto 0.36). `cmd tidy` evicts every resting
//! session from the device that sent it, `cmd evict` one session whatever its state, and
//! `cmd restore` brings them all back. Evictions are keyed by the device's hello uid, so they
//! outlast a relink while the daemon runs, and touch no other device. An evicted session comes
//! back on its own only when it needs the user (input, a request) or another device selects it.

use agentlink_proto::{SessState, Session};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// `cmd tidy`, `evict` and `restore` need proto 0.36.
pub const TIDY_MINOR: u64 = 36;

/// A device's hello uid.
pub type Uid = [u8; 8];

/// The sessions each device (by uid) has evicted.
#[derive(Default)]
pub struct Tidy(Mutex<HashMap<Uid, HashSet<u64>>>);

impl Tidy {
    /// Evicts `sids` from `uid`; returns the ones that were not evicted already, in order.
    pub fn hide(&self, uid: Uid, sids: impl IntoIterator<Item = u64>) -> Vec<u64> {
        let mut m = self.lock();
        let set = m.entry(uid).or_default();
        sids.into_iter().filter(|s| set.insert(*s)).collect()
    }

    pub fn hidden(&self, uid: Uid, sid: u64) -> bool {
        self.lock().get(&uid).is_some_and(|s| s.contains(&sid))
    }

    /// Shows `sid` to `uid` again; true when it was evicted.
    pub fn reveal(&self, uid: Uid, sid: u64) -> bool {
        self.lock().get_mut(&uid).is_some_and(|s| s.remove(&sid))
    }

    /// Shows every session to `uid` again; returns the ones that were evicted.
    pub fn restore(&self, uid: Uid) -> HashSet<u64> {
        self.lock().remove(&uid).unwrap_or_default()
    }

    /// For a full snapshot to `uid`: forgets the evicted sessions that are gone and shows again the
    /// ones that `need` the user; returns the snapshot without the ones still evicted.
    pub fn filter(
        &self,
        uid: Uid,
        sessions: Vec<Session>,
        need: impl Fn(&Session) -> bool,
    ) -> Vec<Session> {
        let mut m = self.lock();
        let Some(set) = m.get_mut(&uid) else {
            return sessions;
        };
        let live: HashSet<u64> = sessions.iter().map(|s| s.sid).collect();
        set.retain(|sid| live.contains(sid));
        sessions
            .into_iter()
            .filter(|s| !set.contains(&s.sid) || (need(s) && set.remove(&s.sid)))
            .collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uid, HashSet<u64>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A session at rest: not working, not waiting for input, no pending request, not the selection.
pub fn resting(s: &Session, pending: &HashSet<u64>, sel: Option<u64>) -> bool {
    !matches!(s.st, Some(SessState::Work | SessState::Input))
        && !pending.contains(&s.sid)
        && sel != Some(s.sid)
}

/// A session that needs the user, so an eviction ends: it waits for input or has a pending request.
pub fn needs(s: &Session, pending: &HashSet<u64>) -> bool {
    wants(s) || pending.contains(&s.sid)
}

/// A delta that brings an evicted session back: it waits for input. Work alone does not.
pub fn wants(delta: &Session) -> bool {
    delta.st == Some(SessState::Input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sess(sid: u64, st: SessState) -> Session {
        Session {
            st: Some(st),
            ..Session::delta(sid)
        }
    }

    #[test]
    fn a_snapshot_leaves_out_the_evicted_and_brings_back_the_needy_and_forgets_the_gone() {
        let t = Tidy::default();
        let uid = [1; 8];
        assert_eq!(t.hide(uid, [1, 2, 3]), vec![1, 2, 3]);
        assert_eq!(t.hide(uid, [2, 4]), vec![4], "already hidden");
        assert!(!t.hidden([2; 8], 1), "another device");
        let pending: HashSet<u64> = [4].into();
        // 2 waits for input, 4 has a request, 3 is gone, 1 works (still evicted)
        let snap = vec![
            sess(1, SessState::Work),
            sess(2, SessState::Input),
            sess(4, SessState::Idle),
            sess(5, SessState::Done),
        ];
        let out = t.filter(uid, snap, |s| needs(s, &pending));
        let sids: Vec<u64> = out.iter().map(|s| s.sid).collect();
        assert_eq!(sids, vec![2, 4, 5]);
        assert!(t.hidden(uid, 1));
        assert!(!t.hidden(uid, 2) && !t.hidden(uid, 3) && !t.hidden(uid, 4));
        assert_eq!(t.restore(uid), [1].into());
        assert!(t.restore(uid).is_empty());
    }

    #[test]
    fn resting_excludes_work_input_a_pending_request_and_the_selection() {
        let pending: HashSet<u64> = [3].into();
        assert!(resting(&sess(1, SessState::Done), &pending, None));
        assert!(!resting(&sess(1, SessState::Work), &pending, None));
        assert!(!resting(&sess(1, SessState::Input), &pending, None));
        assert!(!resting(&sess(3, SessState::Done), &pending, None));
        assert!(!resting(&sess(1, SessState::Idle), &pending, Some(1)));
    }
}
