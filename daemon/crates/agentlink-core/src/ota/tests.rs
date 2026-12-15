//! Updates of a fake device, as the firmware answers (PROTOCOL.md §6c).

use super::fwcache::tests::image as app_image;
use super::*;
use std::path::PathBuf;

const C: u64 = CHUNK as u64;

/// A device `w` on link `link_id`, with the watch's policy.
fn device(link_id: u64, minor: u64, fw: &str, usb: bool) -> OtaDevice {
    OtaDevice {
        key: "w".into(),
        link_id,
        minor,
        fw: fw.into(),
        usb,
        peer: "AgentLink-1A2B [AA:BB]".into(),
        board: "m5stopwatch".into(),
        policy: FwPolicy {
            max_image: 0x60_0000,
            project: Some("agentlink".into()),
            signed: true,
            ..FwPolicy::default()
        },
    }
}

#[test]
fn a_device_on_usb_and_ble_is_updated_over_usb() {
    let ota = Ota::new(Arc::new(TestHost(PathBuf::new())));
    let link = |ota: &Ota| ota.pick(None).map(|d| d.link_id);
    ota.hello(device(1, 16, "a", true));
    ota.hello(device(2, 16, "a", false)); // BLE says hello last; the device stays on USB
    assert_eq!(link(&ota), Ok(1));
    ota.link_down(1); // unplugged: the device moves to BLE and says hello there again
    ota.hello(device(2, 16, "a", false));
    assert_eq!(link(&ota), Ok(2));
    ota.hello(device(3, 16, "a", true)); // plugged back in: USB takes over
    assert_eq!(link(&ota), Ok(3));
}

#[test]
fn device_is_picked_by_uid_name_or_board_and_old_firmware_is_not_offered() {
    let ota = Ota::new(Arc::new(TestHost(PathBuf::new())));
    ota.hello(device(1, 21, "a", true));
    let mut reader = device(2, 27, "b", false);
    (reader.key, reader.peer, reader.board) =
        ("ab12".into(), "CrossPoint-00A2 [CC:DD]".into(), "x4".into());
    ota.hello(reader);
    let mut old = device(3, 14, "c", true);
    old.key = "ee".into();
    ota.hello(old);
    assert!(ota.pick(None).unwrap_err().contains("several devices"));
    assert_eq!(ota.pick(Some("ab")).unwrap().link_id, 2);
    assert_eq!(ota.pick(Some("crosspoint-00a2")).unwrap().link_id, 2);
    assert_eq!(ota.pick(Some("AgentLink")).unwrap().link_id, 1);
    assert_eq!(ota.pick(Some("X4")).unwrap().link_id, 2);
    assert!(ota.pick(Some("ee")).unwrap_err().contains("0.15"));
}

/// What a fake watch saw of one update, and how the update ended.
struct Seen {
    begins: Vec<FwBegin>,
    offs: Vec<u64>,
    lines: Vec<Value>,
}

impl Seen {
    fn end(&self) -> &str {
        self.lines.last().unwrap()["ota"].as_str().unwrap()
    }
    fn said(&self, what: &str) -> Option<&Value> {
        self.lines.iter().find(|l| l["ota"] == what)
    }
}

/// Updates a fake watch (proto 0.`minor`, reporting `fw`, running `running`) to `new`, with `cached`
/// in the image cache. The watch answers a patched `fw_begin` with bad `refuse` when given, and
/// otherwise rebuilds the image from the patch like the firmware: a wrong base gives a wrong sha.
async fn update(
    name: &str,
    minor: u64,
    fw: &str,
    running: Vec<u8>,
    cached: &[&[u8]],
    new: &[u8],
    refuse: Option<&'static str>,
) -> (Seen, PathBuf) {
    let dir = fwcache::scratch(name);
    let cache = FwCache::for_device(&dir, "w", None);
    for c in cached {
        cache.store(c, &Sha256::digest(c).into()).unwrap();
    }
    std::fs::write(dir.join("new.bin"), new).unwrap();
    let ota = Arc::new(Ota::new(Arc::new(TestHost(dir.clone()))));
    ota.hello(device(1, minor, fw, true));
    let (tx, mut dev) = unbounded_channel();
    ota.attach(1, tx);

    let watch = {
        let ota = Arc::clone(&ota);
        tokio::spawn(async move {
            let (mut begins, mut offs, mut buf) = (Vec::new(), Vec::new(), Vec::new());
            let ack = |st, next, msg: Option<&str>| {
                let msg = msg.map(str::to_owned);
                ota.on_ack(
                    "w",
                    FwAck {
                        st,
                        next,
                        msg,
                        win: None,
                    },
                );
            };
            while let Some(t) = dev.recv().await {
                let ToLink::Send(m) = t else { continue };
                match *m {
                    Message::FwBegin(b) => {
                        let refused = b.patch.is_some() && refuse.is_some();
                        begins.push(b);
                        if refused {
                            ack(FwStatus::Bad, 0, refuse);
                        } else {
                            buf.clear();
                            ack(FwStatus::Go, 0, None);
                        }
                    }
                    Message::FwChunk(c) => {
                        offs.push(c.off);
                        if c.off == buf.len() as u64 {
                            buf.extend_from_slice(&c.data);
                        }
                        let b: &FwBegin = begins.last().unwrap();
                        let total = b.patch.as_ref().map_or(b.size, |p| p.psize);
                        if (buf.len() as u64) < total {
                            ack(FwStatus::Go, buf.len() as u64, None);
                            continue;
                        }
                        let image = match &b.patch {
                            Some(p) => {
                                agentlink_delta::apply_patch(&running[..p.bsize as usize], &buf)
                                    .unwrap_or_default()
                            }
                            None => buf.clone(),
                        };
                        let sha: [u8; 32] = Sha256::digest(&image).into();
                        if sha != b.sha {
                            ack(FwStatus::Bad, buf.len() as u64, Some("Checksum mismatch"));
                            continue;
                        }
                        ack(FwStatus::Done, buf.len() as u64, None);
                        let ver = b.ver.clone().unwrap();
                        ota.link_down(1);
                        ota.hello(device(2, minor, &ver, true));
                        let (tx2, _keep) = unbounded_channel();
                        ota.attach(2, tx2);
                        return (begins, offs);
                    }
                    _ => {}
                }
            }
            (begins, offs)
        })
    };
    let (otx, mut orx) = unbounded_channel();
    let req = Request {
        path: dir.join("new.bin").to_string_lossy().into_owned(),
        unsigned: true,
        device: None,
    };
    tokio::time::timeout(Duration::from_secs(30), ota.run(req, otx))
        .await
        .unwrap();
    let mut lines = Vec::new();
    while let Ok(l) = orx.try_recv() {
        lines.push(l);
    }
    // an update that ended early leaves the link up: drop it so the fake watch stops
    ota.link_down(1);
    let (begins, offs) = watch.await.unwrap();
    (
        Seen {
            begins,
            offs,
            lines,
        },
        dir,
    )
}

/// The watch's image and a new one a few changes away.
fn old_and_new() -> (Vec<u8>, Vec<u8>) {
    let old = app_image("old", 1, 256 * 1024);
    let mut new = old.clone();
    new[48..51].copy_from_slice(b"new");
    for (i, at) in [5000usize, 70_000, 150_000, 200_000]
        .into_iter()
        .enumerate()
    {
        let junk = app_image("", 50 + i as u32, 3000);
        new[at..at + 3000].copy_from_slice(&junk);
    }
    new.splice(100_000..100_000, app_image("", 9, 5000));
    (old, new)
}

#[tokio::test]
async fn a_watch_running_a_cached_image_gets_a_patch() {
    let (old, new) = old_and_new();
    let other = app_image("other", 2, 64 * 1024);
    let (seen, dir) = update(
        "ota-delta",
        21,
        "old",
        old.clone(),
        &[&other, &old],
        &new,
        None,
    )
    .await;
    assert_eq!(seen.end(), "ok", "{:?}", seen.lines);
    assert_eq!(seen.begins.len(), 1);
    let p = seen.begins[0].patch.as_ref().expect("a patch");
    assert_eq!(p.base, <[u8; 32]>::from(Sha256::digest(&old)));
    assert_eq!(p.bsize, old.len() as u64);
    assert_eq!(seen.begins[0].size, new.len() as u64);
    assert!(p.psize < new.len() as u64 / 4 && p.psize > 2 * C);
    // the chunks walk the patch, not the image
    let want: Vec<u64> = (0..p.psize.div_ceil(C)).map(|i| i * C).collect();
    assert_eq!(seen.offs, want);
    let begin = seen.said("begin").unwrap();
    assert_eq!(begin["patch"]["size"], p.psize);
    assert_eq!(begin["patch"]["base"], "old");
    assert_eq!(
        seen.lines
            .iter()
            .rev()
            .find(|l| l["ota"] == "progress")
            .unwrap()["size"],
        p.psize
    );
    // the sent image is kept as the next base
    let sha = hex::encode(Sha256::digest(&new));
    assert!(dir.join("fw/w").join(format!("{sha}.bin")).exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn without_a_base_the_whole_image_goes() {
    let (old, new) = old_and_new();
    let (seen, dir) = update("ota-nobase", 21, "unknown", old, &[], &new, None).await;
    assert_eq!(seen.end(), "ok");
    assert!(seen.begins[0].patch.is_none());
    assert!(seen.said("begin").unwrap().get("patch").is_none());
    assert_eq!(seen.offs.len() as u64, (new.len() as u64).div_ceil(C));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_proto_0_20_watch_gets_the_whole_image() {
    let (old, new) = old_and_new();
    let (seen, dir) = update("ota-020", 20, "old", old.clone(), &[&old], &new, None).await;
    assert_eq!(seen.end(), "ok");
    assert_eq!(seen.begins.len(), 1);
    assert!(seen.begins[0].patch.is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_refused_base_falls_back_to_the_whole_image() {
    let (old, new) = old_and_new();
    let (seen, dir) = update(
        "ota-mismatch",
        21,
        "old",
        old.clone(),
        &[&old],
        &new,
        Some("Base mismatch"),
    )
    .await;
    assert_eq!(seen.end(), "ok", "{:?}", seen.lines);
    assert_eq!(seen.begins.len(), 2);
    assert!(seen.begins[0].patch.is_some() && seen.begins[1].patch.is_none());
    assert!(seen.said("fallback").unwrap()["msg"]
        .as_str()
        .unwrap()
        .contains("Base mismatch"));
    assert_eq!(seen.offs.len() as u64, (new.len() as u64).div_ceil(C));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_image_refused_for_itself_does_not_fall_back() {
    // the rebuilt image fails its own checks: the whole one would fail the same way
    let (old, new) = old_and_new();
    let (seen, dir) = update(
        "ota-badimage",
        21,
        "old",
        old.clone(),
        &[&old],
        &new,
        Some("Image check failed (ESP_ERR_OTA_VALIDATE_FAILED)"),
    )
    .await;
    assert_ne!(seen.end(), "ok", "{:?}", seen.lines);
    assert_eq!(seen.begins.len(), 1);
    assert!(seen.said("fallback").is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn patch_refusals_are_told_from_image_ones() {
    assert!(super::patch_refusal(Some("Base mismatch")));
    assert!(super::patch_refusal(Some("Bad patch")));
    assert!(super::patch_refusal(None));
    assert!(!super::patch_refusal(Some("Not agentlink firmware")));
    assert!(!super::patch_refusal(Some("Built for another board")));
}

#[tokio::test]
async fn a_patch_that_rebuilds_the_wrong_image_falls_back_once() {
    let (old, new) = old_and_new();
    // the watch reports the cached version but runs other bytes: the rebuilt sha is wrong
    let mut running = old.clone();
    running[60000] ^= 1;
    let (seen, dir) = update("ota-badsha", 21, "old", running, &[&old], &new, None).await;
    assert_eq!(seen.end(), "ok", "{:?}", seen.lines);
    assert_eq!(seen.begins.len(), 2);
    assert!(seen.said("fallback").unwrap()["msg"]
        .as_str()
        .unwrap()
        .contains("Checksum mismatch"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Updates a fake device whose link goes quiet for `freeze` halfway through without dropping, as a
/// BLE link can in a bulk transfer; it then goes on from what it holds. The clock is paused, so the
/// wait takes no real time. Returns the `fw_begin`s it got and the progress lines.
async fn update_through_a_stall(name: &str, freeze: Duration) -> (Vec<FwBegin>, Vec<Value>) {
    let dir = fwcache::scratch(name);
    let new = old_and_new().1;
    std::fs::write(dir.join("new.bin"), &new).unwrap();
    let ota = Arc::new(Ota::new(Arc::new(TestHost(dir.clone()))));
    ota.hello(device(1, FW_MINOR, "old", false));
    let (tx, mut dev) = unbounded_channel();
    ota.attach(1, tx);
    let watch = {
        let ota = Arc::clone(&ota);
        tokio::spawn(async move {
            let (mut begins, mut buf, mut frozen) = (Vec::<FwBegin>::new(), Vec::new(), false);
            let ack = |st, next| {
                ota.on_ack(
                    "w",
                    FwAck {
                        st,
                        next,
                        msg: None,
                        win: None,
                    },
                )
            };
            while let Some(t) = dev.recv().await {
                let ToLink::Send(m) = t else { continue };
                match *m {
                    Message::FwBegin(b) => {
                        let stop = b.size == 0;
                        begins.push(b);
                        if !stop {
                            buf.clear();
                            ack(FwStatus::Go, 0);
                        }
                    }
                    Message::FwChunk(c) => {
                        if !frozen && c.off >= new.len() as u64 / 2 {
                            // the link stalls: nothing moves either way until it goes on
                            frozen = true;
                            tokio::time::sleep(freeze).await;
                        }
                        if c.off == buf.len() as u64 {
                            buf.extend_from_slice(&c.data);
                        }
                        if buf.len() < new.len() {
                            ack(FwStatus::Go, buf.len() as u64);
                            continue;
                        }
                        assert_eq!(buf, new);
                        ack(FwStatus::Done, buf.len() as u64);
                        ota.link_down(1);
                        ota.hello(device(2, FW_MINOR, &app_version(&new).unwrap(), false));
                        let (tx2, _keep) = unbounded_channel();
                        ota.attach(2, tx2);
                        return begins;
                    }
                    _ => {}
                }
            }
            begins
        })
    };
    let (otx, mut orx) = unbounded_channel();
    let req = Request {
        path: dir.join("new.bin").to_string_lossy().into_owned(),
        unsigned: true,
        device: None,
    };
    ota.run(req, otx).await;
    let mut lines = Vec::new();
    while let Ok(l) = orx.try_recv() {
        lines.push(l);
    }
    ota.link_down(1);
    (watch.await.unwrap(), lines)
}

#[tokio::test(start_paused = true)]
async fn a_link_that_stalls_for_150_s_goes_on_from_the_devices_offset() {
    let (begins, lines) = update_through_a_stall("stall150", Duration::from_secs(150)).await;
    let last = lines.last().unwrap();
    assert_eq!(last["ota"], "ok", "{lines:?}");
    assert!(
        lines.iter().any(|l| l["ota"] == "stalled"),
        "the user is told"
    );
    assert_eq!(begins.len(), 1, "never started again from 0");
}

#[tokio::test(start_paused = true)]
async fn a_link_quiet_for_over_5_min_ends_the_transfer() {
    let (begins, lines) = update_through_a_stall("stall6m", Duration::from_secs(360)).await;
    let last = lines.last().unwrap();
    assert_eq!(last["ota"], "error", "{lines:?}");
    assert_eq!(last["msg"], "no answer from the device for 300 s");
    assert_eq!(begins.len(), 2, "one fw_begin, then the stop");
    assert_eq!(begins[1].size, 0);
}

/// A device that asks for a window of 16 in its first `go`, then acks only every 16th chunk:
/// a smaller window would leave it waiting.
#[tokio::test(start_paused = true)]
async fn the_devices_window_is_filled_and_cumulative_acks_move_it() {
    let dir = fwcache::scratch("ota-win16");
    let new = old_and_new().1;
    std::fs::write(dir.join("new.bin"), &new).unwrap();
    let ota = Arc::new(Ota::new(Arc::new(TestHost(dir.clone()))));
    ota.hello(device(1, FW_MINOR, "old", false));
    let (tx, mut dev) = unbounded_channel();
    ota.attach(1, tx);
    let len = new.len() as u64;
    let watch = {
        let ota = Arc::clone(&ota);
        tokio::spawn(async move {
            let (mut buf, mut unacked, mut acked, mut most) = (Vec::new(), 0, 0u64, 0u64);
            let ack = |st, next, win| {
                ota.on_ack(
                    "w",
                    FwAck {
                        st,
                        next,
                        msg: None,
                        win,
                    },
                );
            };
            while let Some(t) = dev.recv().await {
                let ToLink::Send(m) = t else { continue };
                match *m {
                    Message::FwBegin(_) => ack(FwStatus::Go, 0, Some(16)),
                    Message::FwChunk(c) => {
                        assert_eq!(c.off, buf.len() as u64, "in order, nothing resent");
                        buf.extend_from_slice(&c.data);
                        unacked += 1;
                        most = most.max((c.off - acked) / C + 1);
                        if buf.len() == new.len() {
                            assert_eq!(buf, new);
                            ack(FwStatus::Done, buf.len() as u64, None);
                            ota.link_down(1);
                            ota.hello(device(2, FW_MINOR, &app_version(&new).unwrap(), false));
                            let (tx2, _keep) = unbounded_channel();
                            ota.attach(2, tx2);
                            return most;
                        }
                        if unacked == 16 {
                            unacked = 0;
                            acked = buf.len() as u64;
                            ack(FwStatus::Go, buf.len() as u64, None);
                        }
                    }
                    _ => {}
                }
            }
            most
        })
    };
    let (otx, mut orx) = unbounded_channel();
    let req = Request {
        path: dir.join("new.bin").to_string_lossy().into_owned(),
        unsigned: true,
        device: None,
    };
    ota.run(req, otx).await;
    let mut lines = Vec::new();
    while let Ok(l) = orx.try_recv() {
        lines.push(l);
    }
    assert_eq!(lines.last().unwrap()["ota"], "ok", "{lines:?}");
    ota.link_down(1);
    let most = watch.await.unwrap();
    assert!(len > 16 * C, "the image spans the window");
    assert_eq!(most, 16, "16 chunks unanswered, not 4");
    let _ = std::fs::remove_dir_all(dir);
}
