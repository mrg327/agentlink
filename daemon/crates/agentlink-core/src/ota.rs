//! Over-the-air firmware updates, the daemon's side (PROTOCOL.md §6c), for any device that claims
//! the `ota` feature with proto 0.15 or later.
//!
//! Only on request (`{"ctl":"ota"}` from `agentlink ota`), never on its own. The request streams
//! progress lines back on the same connection; closing it stops the transfer. `fw_begin`, then
//! 2 KB `fw_chunk`s with at most `win` unanswered (the device's, 4 if it does not say; [`window`]),
//! answered by `fw_ack`s (one `go` may answer several chunks); a link that
//! drops comes back within 20 s and the device resumes from what it holds. A link that stays up but
//! goes quiet (a BLE link can stall for minutes in a bulk transfer, then go on) is waited for up to
//! 5 min, and the transfer goes on from the device's next `go`; only then does no answer end it (a
//! device rebuilding a patched image repeats its last `go` as a keepalive). After
//! `done` the device restarts, and the `fw` in its next hello says whether the new image runs or it
//! rolled back.
//!
//! To a device with proto 0.21 a patch goes instead of the image when this machine has the image the
//! device runs (fwcache.rs, found by the version in its hello): `fw_begin` names the base and the
//! chunks carry the patch. If the device refuses it (`bad`), the whole image follows, once.
//!
//! What core checks and sends for one device is its [`FwPolicy`]: the module that claimed it gives
//! it ([`crate::DeviceModule::firmware`]), and a device core serves itself gets the default.

mod fwcache;
mod image;
mod window;

pub use image::{app_version, FwPolicy, ImageInfo, ESP32_MAX_APP};
pub use window::{CHUNK, MAX_WINDOW, WINDOW};

use crate::module::{Host, LinkTx, ToLink};
use agentlink_proto::{FwAck, FwBegin, FwChunk, FwPatch, FwStatus, Message};
use fwcache::{Delta, FwCache};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;
use window::{ChunkAt, Window};

/// Firmware update: `fw_begin` / `fw_chunk` go only to a device that announced proto 0.15
/// (PROTOCOL.md §6c), and only when the user asks (`agentlink ota`).
pub const FW_MINOR: u64 = 15;
/// Firmware that takes a patch (`fw_begin.patch`, proto 0.21).
pub const DELTA_MINOR: u64 = 21;
/// No answer from the device for this long: the user is told the link has stalled.
const ACK_QUIET: Duration = Duration::from_secs(10);
/// No answer for this long while the link stays up ends the transfer. A BLE link can stall for over
/// two minutes in a bulk transfer without dropping; the device then goes on from what it holds.
const STALL_WAIT: Duration = Duration::from_mins(5);
/// How long a dropped link may take to come back before the transfer is given up (the device keeps
/// an open transfer for 30 s).
const RECONNECT_WAIT: Duration = Duration::from_secs(20);
/// How long the device may take to restart into the new image and say hello.
const RESTART_WAIT: Duration = Duration::from_secs(90);
/// Past that, how long to wait for a hello at all: an image that never links rolls back by itself
/// once its trial ends (the reader's is 5 min), and the old image's hello says so.
const TRIAL_WAIT: Duration = Duration::from_mins(7);
/// Progress lines at most this often, unless the percentage moved by `PROGRESS_STEP`.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);
const PROGRESS_STEP: u64 = 5;

/// What the link tasks tell a running update.
enum Event {
    Ack {
        key: String,
        ack: FwAck,
    },
    Hello {
        key: String,
        link_id: u64,
        fw: String,
    },
    Down {
        key: String,
        link_id: u64,
    },
}

/// A device that said hello, as an update sees it.
#[derive(Debug, Clone)]
pub(crate) struct OtaDevice {
    /// Its uid (hex).
    pub key: String,
    /// The link it is on.
    pub link_id: u64,
    /// Its protocol minor.
    pub minor: u64,
    /// The firmware version it reports.
    pub fw: String,
    /// The link is USB.
    pub usb: bool,
    /// The link's peer (a BLE device's advertised name), for `--device`.
    pub peer: String,
    /// Its board, for `--device`.
    pub board: String,
    /// What may be sent to it.
    pub policy: FwPolicy,
}

#[derive(Default)]
struct Inner {
    devs: HashMap<String, OtaDevice>,
    txs: HashMap<u64, LinkTx>,
    active: Option<UnboundedSender<Event>>,
}

/// Connected links as far as updating is concerned, and the one update that may run.
pub(crate) struct Ota {
    inner: Mutex<Inner>,
    host: Arc<dyn Host>,
}

impl std::fmt::Debug for Ota {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ota").finish_non_exhaustive()
    }
}

struct ActiveGuard<'a>(&'a Ota);

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().active = None;
    }
}

/// `{"ctl":"ota", "path", "unsigned"?, "device"?}`
#[derive(Debug)]
pub(crate) struct Request {
    pub path: String,
    pub unsigned: bool,
    pub device: Option<String>,
}

impl Request {
    pub fn from_json(v: &Value) -> Option<Request> {
        Some(Request {
            path: v["path"].as_str()?.to_owned(),
            unsigned: v["unsigned"].as_bool() == Some(true),
            device: v["device"].as_str().map(str::to_owned),
        })
    }
}

impl Ota {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Ota {
            inner: Mutex::default(),
            host,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // ── from the link tasks ──

    /// A device said hello (also a re-hello on a live link). Like the device (link.c), a live USB
    /// link is preferred: a hello on another transport does not take the device from it.
    pub fn hello(&self, dev: OtaDevice) {
        let mut g = self.lock();
        if !dev.usb
            && g.devs
                .get(&dev.key)
                .is_some_and(|d| d.usb && d.link_id != dev.link_id)
        {
            return;
        }
        let (key, link_id, fw) = (dev.key.clone(), dev.link_id, dev.fw.clone());
        g.devs.insert(key.clone(), dev);
        if g.txs.contains_key(&link_id) {
            Self::notify(&g, || Event::Hello { key, link_id, fw });
        }
    }

    /// The link task is serving: messages for the device go through `tx`.
    pub fn attach(&self, link_id: u64, tx: LinkTx) {
        let mut g = self.lock();
        g.txs.insert(link_id, tx);
        let found = g
            .devs
            .values()
            .find(|d| d.link_id == link_id)
            .map(|d| (d.key.clone(), d.fw.clone()));
        if let Some((key, fw)) = found {
            Self::notify(&g, || Event::Hello { key, link_id, fw });
        }
    }

    /// The link is gone.
    pub fn link_down(&self, link_id: u64) {
        let mut g = self.lock();
        g.txs.remove(&link_id);
        let key = g
            .devs
            .values()
            .find(|d| d.link_id == link_id)
            .map(|d| d.key.clone());
        if let Some(key) = key {
            g.devs.remove(&key);
            Self::notify(&g, || Event::Down { key, link_id });
        }
    }

    /// The device `key` answered (`fw_ack`).
    pub fn on_ack(&self, key: &str, ack: FwAck) {
        let g = self.lock();
        Self::notify(&g, || Event::Ack {
            key: key.to_owned(),
            ack,
        });
    }

    fn notify(g: &Inner, ev: impl FnOnce() -> Event) {
        if let Some(a) = &g.active {
            let _ = a.send(ev());
        }
    }

    fn link_of(&self, key: &str) -> Option<u64> {
        self.lock().devs.get(key).map(|d| d.link_id)
    }

    fn send(&self, key: &str, msg: Message) -> bool {
        let g = self.lock();
        g.devs
            .get(key)
            .and_then(|d| g.txs.get(&d.link_id))
            .is_some_and(|tx| tx.send(ToLink::Send(Box::new(msg))).is_ok())
    }

    // ── the update ──

    /// The device to update: by uid prefix, or by its link's name or its board (`want`).
    fn pick(&self, want: Option<&str>) -> Result<OtaDevice, String> {
        let g = self.lock();
        let matches = |d: &OtaDevice, w: &str| {
            let w = w.to_ascii_lowercase();
            d.key.starts_with(&w)
                || d.peer.to_ascii_lowercase().contains(&w)
                || d.board.eq_ignore_ascii_case(&w)
        };
        let mut ok: Vec<&OtaDevice> = g
            .devs
            .values()
            .filter(|d| d.minor >= FW_MINOR && want.is_none_or(|w| matches(d, w)))
            .collect();
        ok.sort_by(|a, b| a.key.cmp(&b.key));
        match ok.as_slice() {
            [] => Err(if want.is_some() {
                "no such device connected with firmware that supports OTA (proto 0.15)".into()
            } else {
                "no device connected with firmware that supports OTA (proto 0.15)".into()
            }),
            [d] => Ok((*d).clone()),
            many => Err(format!(
                "several devices are connected ({}); pick one with --device",
                many.iter()
                    .map(|d| d.key.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// Runs one update to its end, reporting on `out`. Dropping the receiver of `out` stops it.
    pub async fn run(&self, req: Request, out: UnboundedSender<Value>) {
        let end = match self.run_inner(&req, &out).await {
            Ok(v) => v,
            Err(msg) => json!({"ota": "error", "msg": msg}),
        };
        self.host.audit("ota_end", None, None, end.clone());
        let _ = out.send(end);
    }

    async fn run_inner(
        &self,
        req: &Request,
        out: &UnboundedSender<Value>,
    ) -> Result<Value, String> {
        let data = tokio::fs::read(&req.path)
            .await
            .map_err(|e| format!("cannot read {}: {e}", req.path))?;
        let sha: [u8; 32] = Sha256::digest(&data).into();
        let (tx, mut rx) = unbounded_channel();
        let guard = {
            let mut g = self.lock();
            if g.active.is_some() {
                return Err("an update is already running".into());
            }
            g.active = Some(tx);
            ActiveGuard(self)
        };
        let dev = self.pick(req.device.as_deref())?;
        let info = dev.policy.check(&data, req.unsigned)?;
        let cache = FwCache::for_device(&self.host.home(), &dev.key, dev.policy.cache.as_deref());
        let (key, old_fw) = (dev.key.clone(), dev.fw.clone());
        let size = data.len() as u64;
        let mut delta = if dev.minor >= DELTA_MINOR && dev.policy.delta {
            let (cache, fw, image) = (cache.clone(), old_fw.clone(), data.clone());
            let make =
                tokio::task::spawn_blocking(move || fwcache::delta_for(&cache, &fw, &image, &sha));
            tokio::select! {
                () = out.closed() => return Err("cancelled".into()),
                d = make => d.ok().flatten(),
            }
        } else {
            None
        };
        let patch_info = |d: &Delta| json!({"size": d.patch.len(), "base": d.base_version, "base_sha": hex::encode(d.base_sha)});
        self.host.audit(
            "ota_start",
            None,
            None,
            json!({"device": key, "size": size, "sha": hex::encode(sha), "ver": info.version, "old": old_fw,
                   "patch": delta.as_ref().map(patch_info)}),
        );
        let mut begin = json!({"ota": "begin", "size": size, "ver": info.version, "from": old_fw, "device": key});
        if let Some(d) = &delta {
            begin["patch"] = patch_info(d);
        }
        let _ = out.send(begin);

        let mut link_id = dev.link_id;
        loop {
            let mut xfer = Transfer {
                ota: self,
                key: &key,
                data: delta
                    .as_ref()
                    .map_or(data.as_slice(), |d| d.patch.as_slice()),
                size,
                sha,
                ver: &info.version,
                patch: delta.as_ref().map(|d| FwPatch {
                    psize: d.patch.len() as u64,
                    base: d.base_sha,
                    bsize: d.base_len,
                }),
                out,
            };
            match xfer.run(&mut rx, link_id).await {
                Ok(()) => break,
                // the device does not run the base (or could not use the patch): the whole image, once
                Err(Failed { msg, refused: true }) if delta.is_some() => {
                    delta = None;
                    self.host.audit(
                        "ota_fallback",
                        None,
                        None,
                        json!({"device": key, "msg": msg}),
                    );
                    let _ = out.send(json!({"ota": "fallback", "msg": msg, "size": size}));
                    link_id = self.link_of(&key).ok_or("link to the device dropped")?;
                }
                Err(f) => return Err(f.msg),
            }
        }
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(e) = cache.store(&data, &sha) {
                tracing::warn!("cannot keep the sent image for delta updates: {e}");
            }
        })
        .await;
        let _ = out.send(json!({"ota": "done"}));
        let _ = out.send(json!({"ota": "restarting"}));

        // The device restarts into the new image and says hello again.
        let started = Instant::now();
        let mut end = started + RESTART_WAIT;
        loop {
            let ev = tokio::select! {
                () = out.closed() => return Err("cancelled".into()),
                ev = tokio::time::timeout_at(end, rx.recv()) => ev,
            };
            match ev {
                Err(_) if end < started + TRIAL_WAIT => {
                    end = started + TRIAL_WAIT;
                    let _ = out.send(
                        json!({"ota": "waiting", "secs": TRIAL_WAIT.saturating_sub(RESTART_WAIT).as_secs()}),
                    );
                }
                Err(_) | Ok(None) => {
                    return Err(format!(
                        "the device did not come back within {} s of the update",
                        TRIAL_WAIT.as_secs()
                    ))
                }
                Ok(Some(Event::Hello { key: k, fw, .. })) if k == key => {
                    drop(guard);
                    return Ok(if fw.trim() == info.version.trim() {
                        json!({"ota": "ok", "fw": fw})
                    } else {
                        json!({"ota": "rolled_back", "fw": fw})
                    });
                }
                Ok(Some(_)) => {}
            }
        }
    }
}

/// The device's `bad` was about the patch, not the image it rebuilds: the whole image may still go
/// in. An image that fails its own checks (not an app, another board, a bad signature) would fail
/// the same way whole, so it ends the update (PROTOCOL.md §6c). No reason: the patch, as before.
fn patch_refusal(msg: Option<&str>) -> bool {
    const PATCH: [&str; 6] = [
        "Base mismatch",
        "Patch too big",
        "Bad patch",
        "Out of memory",
        "Too much data",
        "Checksum mismatch",
    ];
    msg.is_none_or(|m| PATCH.iter().any(|p| m.starts_with(p)))
}

/// Why a transfer ended early. `refused`: the device answered `bad` to a patch for a reason the
/// whole image may not have ([`patch_refusal`]).
struct Failed {
    msg: String,
    refused: bool,
}

impl From<String> for Failed {
    fn from(msg: String) -> Self {
        Failed {
            msg,
            refused: false,
        }
    }
}

impl From<&str> for Failed {
    fn from(msg: &str) -> Self {
        msg.to_owned().into()
    }
}

struct Transfer<'a> {
    ota: &'a Ota,
    key: &'a str,
    /// What the chunks carry: the image, or the patch that rebuilds it.
    data: &'a [u8],
    /// The image's size and hash.
    size: u64,
    sha: [u8; 32],
    ver: &'a str,
    patch: Option<FwPatch>,
    out: &'a UnboundedSender<Value>,
}

impl Transfer<'_> {
    fn begin(&self) {
        self.ota.send(
            self.key,
            Message::FwBegin(FwBegin {
                size: self.size,
                sha: self.sha,
                ver: Some(self.ver.to_owned()),
                patch: self.patch.clone(),
            }),
        );
    }

    fn stop(&self) {
        self.ota.send(
            self.key,
            Message::FwBegin(FwBegin {
                size: 0,
                sha: [0; 32],
                ver: None,
                patch: None,
            }),
        );
    }

    fn send_chunks(&self, chunks: Vec<ChunkAt>) {
        for (off, len) in chunks {
            let o = off as usize;
            self.ota.send(
                self.key,
                Message::FwChunk(FwChunk {
                    off,
                    data: self.data[o..o + len].to_vec(),
                }),
            );
        }
    }

    /// From `fw_begin` to the device's `done`.
    async fn run(
        &mut self,
        rx: &mut UnboundedReceiver<Event>,
        mut link_id: u64,
    ) -> Result<(), Failed> {
        let size = self.data.len() as u64;
        let mut win = Window::new(size);
        let mut started = false;
        let mut down = false;
        let mut quiet = false;
        let mut deadline = Instant::now() + ACK_QUIET;
        let mut last_say = (Instant::now(), 0u64);
        self.begin();
        loop {
            let ev = tokio::select! {
                () = self.out.closed() => {
                    self.stop();
                    return Err("cancelled".into());
                }
                ev = tokio::time::timeout_at(deadline, rx.recv()) => ev,
            };
            let ev = match ev {
                Ok(Some(ev)) => ev,
                Ok(None) => return Err("internal: event channel closed".into()),
                Err(_) if down => return Err("link to the device dropped".into()),
                Err(_) if !quiet => {
                    // keep the transfer: the device answers with the offset it holds
                    quiet = true;
                    deadline += STALL_WAIT - ACK_QUIET;
                    tracing::info!("ota: no answer for {} s, waiting", ACK_QUIET.as_secs());
                    let _ = self
                        .out
                        .send(json!({"ota": "stalled", "secs": STALL_WAIT.as_secs()}));
                    continue;
                }
                Err(_) => {
                    self.stop();
                    return Err(format!(
                        "no answer from the device for {} s",
                        STALL_WAIT.as_secs()
                    )
                    .into());
                }
            };
            match ev {
                Event::Down { key, link_id: l } if key == self.key && l == link_id => {
                    down = true;
                    deadline = Instant::now() + RECONNECT_WAIT;
                }
                Event::Hello {
                    key, link_id: l, ..
                } if key == self.key => {
                    // reconnected (or rebooted): open the same transfer again, the device resumes
                    let minor_ok = self
                        .ota
                        .lock()
                        .devs
                        .get(&key)
                        .is_some_and(|d| d.minor >= FW_MINOR);
                    if !minor_ok {
                        return Err("the device came back without OTA support".into());
                    }
                    link_id = l;
                    down = false;
                    started = false;
                    quiet = false;
                    deadline = Instant::now() + ACK_QUIET;
                    self.begin();
                }
                Event::Ack { key, ack } if key == self.key => {
                    // any answer, a repeated `go` included, is a keepalive
                    if quiet {
                        tracing::info!("ota: the device answers again at {}", ack.next);
                    }
                    quiet = false;
                    deadline = Instant::now() + ACK_QUIET;
                    let why = |what: &str| match &ack.msg {
                        Some(m) => format!("{what}: {m}"),
                        None => what.to_owned(),
                    };
                    match ack.st {
                        FwStatus::Go => {
                            let chunks = if started {
                                win.on_go(ack.next)?
                            } else {
                                started = true;
                                win.begin(ack.next, ack.win)?
                            };
                            self.send_chunks(chunks);
                            self.progress(&mut last_say, win.acked(), size);
                        }
                        FwStatus::Done => return Ok(()),
                        FwStatus::Busy => return Err(why("the device is busy").into()),
                        FwStatus::Bad => {
                            return Err(Failed {
                                msg: why(if self.patch.is_some() {
                                    "the device refused the patch"
                                } else {
                                    "the device refused the image"
                                }),
                                refused: self.patch.is_some() && patch_refusal(ack.msg.as_deref()),
                            })
                        }
                        FwStatus::Fail => {
                            return Err(why("the device failed to write the image").into())
                        }
                        FwStatus::Stopped => {
                            return Err(why("the device stopped the update").into())
                        }
                    }
                }
                Event::Ack { .. } | Event::Hello { .. } | Event::Down { .. } => {}
            }
        }
    }

    fn progress(&self, last: &mut (Instant, u64), next: u64, size: u64) {
        let pct = next * 100 / size.max(1);
        if next > 0
            && (last.0.elapsed() >= PROGRESS_EVERY || pct >= last.1 + PROGRESS_STEP || next == size)
        {
            *last = (Instant::now(), pct);
            let _ = self
                .out
                .send(json!({"ota": "progress", "next": next, "size": size}));
        }
    }
}

/// Where a test's images go.
#[cfg(test)]
pub(crate) struct TestHost(pub std::path::PathBuf);

#[cfg(test)]
impl Host for TestHost {
    fn home(&self) -> std::path::PathBuf {
        self.0.clone()
    }
    fn audit(&self, _kind: &str, _sid: Option<u64>, _rid: Option<u64>, _msg: Value) {}
    fn note(&self, _src: &str, _kind: &str, _msg: Value) {}
    fn pending(&self) -> usize {
        0
    }
}

#[cfg(test)]
mod tests;
