//! USB before BLE for the devices core serves itself (issues 20261110-725e, 20261113-5946, for the
//! watch; 20261205-8702 for every device). A device on the cable and on Bluetooth at once gets
//! one link: the USB one. A BLE link whose device is on USB waits, silent, until the cable goes
//! or the USB link falls silent (usb.rs closes it then, issue 20261217-d74c);
//! a served BLE link ends when its device says hello on USB (the transport links it again, and it
//! waits then).
//!
//! The watch's module does its own choosing (the watch says hello on one link at a time, and its
//! firmware updates go over USB), so this applies to links no module claims.

use std::collections::BTreeMap;
use tokio::sync::watch;

/// The device uids with a served USB link, and how many such links each has.
#[derive(Debug)]
pub struct UsbUids(watch::Sender<BTreeMap<String, usize>>);

impl Default for UsbUids {
    fn default() -> Self {
        Self(watch::Sender::new(BTreeMap::new()))
    }
}

impl UsbUids {
    /// Device `uid` is served on USB until the returned guard is dropped.
    pub fn hold(&self, uid: &str) -> UsbHold<'_> {
        self.0
            .send_modify(|m| *m.entry(uid.to_owned()).or_default() += 1);
        UsbHold {
            uids: self,
            uid: uid.to_owned(),
        }
    }

    /// Whether device `uid` is served on USB now.
    pub fn on_usb(&self, uid: &str) -> bool {
        self.0.borrow().contains_key(uid)
    }

    /// Returns once device `uid` is on USB (`on` true) or no longer on it (`on` false).
    pub async fn until(&self, uid: &str, on: bool) {
        let mut rx = self.0.subscribe();
        loop {
            if rx.borrow_and_update().contains_key(uid) == on {
                return;
            }
            if rx.changed().await.is_err() {
                // the sender lives as long as `self`
                std::future::pending::<()>().await;
            }
        }
    }
}

/// A served USB link's mark on its device's uid.
#[derive(Debug)]
pub struct UsbHold<'a> {
    uids: &'a UsbUids,
    uid: String,
}

impl Drop for UsbHold<'_> {
    fn drop(&mut self) {
        self.uids.0.send_modify(|m| {
            if let Some(n) = m.get_mut(&self.uid) {
                *n -= 1;
                if *n == 0 {
                    m.remove(&self.uid);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_uid_is_on_usb_while_any_link_holds_it() {
        let u = UsbUids::default();
        assert!(!u.on_usb("aa"));
        let a = u.hold("aa");
        let b = u.hold("aa");
        assert!(u.on_usb("aa"));
        assert!(!u.on_usb("bb"));
        drop(a);
        assert!(u.on_usb("aa"), "one link left");
        let gone = u.until("aa", false);
        tokio::pin!(gone);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut gone)
                .await
                .is_err(),
            "still on usb"
        );
        drop(b);
        tokio::time::timeout(Duration::from_secs(1), gone)
            .await
            .expect("off usb");
        assert!(!u.on_usb("aa"));
        tokio::time::timeout(Duration::from_secs(1), u.until("aa", false))
            .await
            .expect("already off");
    }

    #[tokio::test]
    async fn waiting_for_usb_returns_when_it_comes() {
        let u = std::sync::Arc::new(UsbUids::default());
        let w = {
            let u = std::sync::Arc::clone(&u);
            tokio::spawn(async move { u.until("aa", true).await })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        let _h = u.hold("aa");
        tokio::time::timeout(Duration::from_secs(1), w)
            .await
            .expect("on usb")
            .unwrap();
    }
}
