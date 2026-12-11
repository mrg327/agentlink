//! What core checks in an image before it sends it ([`FwPolicy`]): the device would refuse it
//! anyway, but only after the transfer, and with a shorter message.
//!
//! An ESP32 app image starts with the image header (24 bytes: magic `0xE9` at 0, `chip_id` at 12)
//! and the first segment's header (8); ESP-IDF puts `esp_app_desc_t` right after, so its magic word
//! is at 32, `version[32]` at 48 and `project_name[32]` at 80. Secure Boot V2 appends a 4 KB
//! signature block (magic `0xE7`, version `0x02`) on a 4 KB boundary.

use std::path::PathBuf;

/// The largest app image an ESP32 maps (16 MB): the default [`FwPolicy::max_image`].
pub const ESP32_MAX_APP: usize = 0x100_0000;

/// How core updates one device's firmware (PROTOCOL.md §6c): what it checks in an image before it
/// sends it, what it may send and where it keeps what it sent.
///
/// A module gives it for the devices it claims ([`crate::DeviceModule::firmware`]); a device core
/// serves itself gets [`FwPolicy::default`], made for a generic ESP32 app image: any ESP-IDF app
/// image up to 16 MB, unsigned allowed, patches allowed (a device that cannot apply one answers
/// `bad` and gets the whole image), images kept in `<home>/fw/<uid>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FwPolicy {
    /// The largest image the device takes: its update slot.
    pub max_image: usize,
    /// The ESP-IDF project name the image must carry (`esp_app_desc_t.project_name`); `None`: any.
    pub project: Option<String>,
    /// The ESP chip the image must be built for (the image header's `chip_id`: 0 ESP32, 5 C3, 9 S3…);
    /// `None`: any.
    pub chip: Option<u16>,
    /// Whether the image must carry a Secure Boot V2 signature block. `agentlink ota --unsigned`
    /// skips this check here (the device still checks the signature itself).
    pub signed: bool,
    /// Whether a patch may be sent instead of the whole image (also needs proto 0.21).
    pub delta: bool,
    /// Where the images sent to the device are kept as the base of its next patch; `None`:
    /// `<home>/fw/<uid>`. Images in `<home>/fw` itself (where a firmware build may leave them) are
    /// bases too.
    pub cache: Option<PathBuf>,
}

impl Default for FwPolicy {
    fn default() -> Self {
        FwPolicy {
            max_image: ESP32_MAX_APP,
            project: None,
            chip: None,
            signed: false,
            delta: true,
            cache: None,
        }
    }
}

/// What the image check learned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    /// The app version (`esp_app_desc_t.version`), which the device reports as `fw` in its hello.
    pub version: String,
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// The app version in the start of an ESP-IDF image, if it is one.
pub fn app_version(head: &[u8]) -> Option<String> {
    if head.len() < 80 || head[0] != 0xE9 || head[32..36] != [0x32, 0x54, 0xCD, 0xAB] {
        return None;
    }
    Some(cstr(&head[48..80]))
}

impl FwPolicy {
    /// Refuses what the device would refuse anyway, with a message that says why. `unsigned`
    /// skips only the signature check.
    ///
    /// # Errors
    ///
    /// Why the image does not fit this policy.
    pub fn check(&self, data: &[u8], unsigned: bool) -> Result<ImageInfo, String> {
        if data.len() > self.max_image {
            return Err(format!(
                "image is {} bytes, more than the {} byte update slot",
                data.len(),
                self.max_image
            ));
        }
        if data.len() < 112 || data[0] != 0xE9 {
            return Err("not an ESP32 app image (bad magic byte)".into());
        }
        if data[32..36] != [0x32, 0x54, 0xCD, 0xAB] {
            return Err("not an ESP-IDF app image (no app description at offset 32)".into());
        }
        if let Some(want) = self.chip {
            let chip = u16::from_le_bytes([data[12], data[13]]);
            if chip != want {
                return Err(format!(
                    "image is for ESP chip {chip}, this device is chip {want}"
                ));
            }
        }
        if let Some(want) = &self.project {
            let project = cstr(&data[80..112]);
            if &project != want {
                return Err(format!(
                    "image is for project \"{project}\", not \"{want}\""
                ));
            }
        }
        if self.signed && !unsigned {
            let n = data.len();
            if !n.is_multiple_of(4096) || data[n - 4096] != 0xE7 || data[n - 4095] != 0x02 {
                return Err(
                    "image is not signed (build it with the device's signing key, or --unsigned)"
                        .into(),
                );
            }
        }
        Ok(ImageInfo {
            version: cstr(&data[48..80]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(signed: bool, len: usize) -> Vec<u8> {
        let mut d = vec![0u8; len];
        d[0] = 0xE9;
        d[12] = 9;
        d[32..36].copy_from_slice(&[0x32, 0x54, 0xCD, 0xAB]);
        d[48..53].copy_from_slice(b"1.2.3");
        d[80..89].copy_from_slice(b"agentlink");
        if signed {
            d[len - 4096] = 0xE7;
            d[len - 4095] = 0x02;
        }
        d
    }

    /// The watch's policy: its 6 MB slot, its project, signed images.
    fn watch() -> FwPolicy {
        FwPolicy {
            max_image: 0x60_0000,
            project: Some("agentlink".into()),
            signed: true,
            ..FwPolicy::default()
        }
    }

    #[test]
    fn a_device_policy_checks_slot_project_and_signature() {
        let p = watch();
        assert_eq!(p.check(&image(true, 8192), false).unwrap().version, "1.2.3");
        assert!(p
            .check(&image(false, 8192), false)
            .unwrap_err()
            .contains("not signed"));
        p.check(&image(false, 8192), true).unwrap();
        let mut d = image(true, 8192);
        d[0] = 0;
        assert!(p.check(&d, true).unwrap_err().contains("magic"));
        let mut d = image(true, 8192);
        d[33] = 0;
        assert!(p.check(&d, true).unwrap_err().contains("description"));
        let mut d = image(true, 8192);
        d[80] = b'x';
        assert!(p.check(&d, true).unwrap_err().contains("project"));
        assert!(p
            .check(&image(true, 0x60_0000 + 4096), false)
            .unwrap_err()
            .contains("slot"));
        let mut d = image(true, 8192);
        d.push(0); // not a multiple of 4096
        assert!(p.check(&d, false).unwrap_err().contains("not signed"));
    }

    #[test]
    fn the_default_takes_any_esp_app_image_and_a_chip_can_be_required() {
        let p = FwPolicy::default();
        let mut d = image(false, 8192);
        d[80] = b'x';
        assert_eq!(p.check(&d, false).unwrap().version, "1.2.3");
        p.check(&image(false, 0x60_0000 + 4096), false).unwrap();
        let c3 = FwPolicy {
            chip: Some(5),
            ..FwPolicy::default()
        };
        assert!(c3.check(&d, false).unwrap_err().contains("chip 9"));
        assert_eq!(app_version(&d).as_deref(), Some("1.2.3"));
        assert_eq!(app_version(&d[..60]), None);
    }
}
