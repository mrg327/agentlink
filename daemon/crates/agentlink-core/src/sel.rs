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

    /// A cleared selection (no `by`, no `uid`) and a set one both decode as they were sent, and a clear
    /// is sent without the keys it does not have.
    #[test]
    fn a_sel_round_trips_with_and_without_its_selector() {
        use agentlink_proto::{Envelope, Message};
        for sel in [None, Some(&pick(7))] {
            let body = wire(sel);
            let bytes = Envelope::new(1, Message::Sel(body.clone()))
                .to_bytes()
                .unwrap();
            match Envelope::from_bytes(&bytes).unwrap().msg {
                Message::Sel(back) => assert_eq!(back, body),
                m => panic!("expected sel, got {m:?}"),
            }
        }
        // a clear leaves keys 1 and 2 out, as the vector `sel_none` does: {0: 29, 1: 65, 3: {0: 0}}
        let none = [
            0xa3, 0x00, 0x18, 0x1d, 0x01, 0x18, 0x41, 0x03, 0xa1, 0x00, 0x00,
        ];
        let sent = Envelope::new(65, Message::Sel(wire(None)))
            .to_bytes()
            .unwrap();
        assert_eq!(sent, none);
        assert!(
            matches!(Envelope::from_bytes(&none).unwrap().msg, Message::Sel(s) if s == wire(None))
        );
    }
}
