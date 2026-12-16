//! The selection (PROTOCOL.md §6k, proto 0.34): the session the user last selected on any device.
//! A device reports it with `cmd view {sid}`; the daemon keeps one, sends it (`sel`) to every other
//! device so they follow it, and clears it when that session ends. The last selection wins and it
//! has no timeout.

use agentlink_proto::{DeviceClass, Sel};
use serde::Serialize;

/// `cmd view` and the `sel` message need proto 0.34.
pub const SEL_MINOR: u64 = 34;

/// Who selected which session, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Selection {
    pub sid: u64,
    /// The class of the device that selected it.
    pub by: DeviceClass,
    /// That device's hello uid.
    #[serde(serialize_with = "hex_uid")]
    pub uid: [u8; 8],
    /// The link it came on: that link is not sent its own selection back.
    #[serde(skip)]
    pub link: u64,
    /// When it was made (unix seconds).
    pub at: u64,
}

fn hex_uid<S: serde::Serializer>(uid: &[u8; 8], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&hex::encode(uid))
}

/// The `sel` body for a selection; `None` is `sid` 0, no selection.
pub fn wire(sel: Option<&Selection>) -> Sel {
    match sel {
        Some(s) => Sel {
            sid: s.sid,
            by: Some(s.by),
            uid: Some(s.uid),
        },
        None => Sel {
            sid: 0,
            by: None,
            uid: None,
        },
    }
}

/// Whether a link at `minor` is sent selection `u`: from proto 0.34, and not the one it came on.
/// A cleared selection (`None`) goes to every link, the one that made it too.
pub fn reaches(u: Option<&Selection>, minor: u64, link: u64) -> bool {
    minor >= SEL_MINOR && u.is_none_or(|s| s.link != link)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(link: u64) -> Selection {
        Selection {
            sid: 2,
            by: DeviceClass::Desk,
            uid: [1; 8],
            link,
            at: 0,
        }
    }

    #[test]
    fn a_selection_skips_its_own_link_and_old_devices_and_a_clear_reaches_all() {
        let s = pick(7);
        assert!(!reaches(Some(&s), SEL_MINOR, 7));
        assert!(reaches(Some(&s), SEL_MINOR, 8));
        assert!(!reaches(Some(&s), SEL_MINOR - 1, 8));
        assert!(reaches(None, SEL_MINOR, 7));
        assert!(!reaches(None, SEL_MINOR - 1, 7));
        assert_eq!(wire(None).sid, 0);
        assert_eq!(wire(Some(&s)).by, Some(DeviceClass::Desk));
    }
}
