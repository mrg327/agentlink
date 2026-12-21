//! USB CDC transport (PROTOCOL §1, protocol/transport/usb.md: `0x00 ‖ COBS(payload ‖ crc16)` ‖
//! `0x00`) over a serial port, such as an ESP32's USB Serial/JTAG. The same stream carries device
//! log text, which is forwarded to the `device_log` tracing target. Core serves it itself (feature
//! `usb`); which module serves a device on it is decided by its hello (`DeviceModule::claims`).
//!
//! Ports: every serial port whose USB VID:PID is in the list (by default the ESP USB-JTAG,
//! `303A:1001`, shared by the M5 watch and the Xteink readers; `AGENTLINK_USB_IDS=303a:1001,…`
//! replaces it), or only `AGENTLINK_USB_PORT` when set (a device path or a pseudo-terminal, for a
//! host test). `AGENTLINK_USB=0` turns the transport off.

mod frame;

use crate::transport::{Link, Transport};
use agentlink_proto::{Empty, Envelope, Message};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use frame::{encode_frame, Decoder, Event};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_serial::{SerialPortBuilderExt, SerialPortType};

/// The ESP32 USB Serial/JTAG (S3, C3): the M5 watch and the Xteink X3 and X4 readers.
pub const ESP_USB_JTAG: UsbId = UsbId {
    vid: 0x303A,
    pid: 0x1001,
};
const BAUD: u32 = 115_200;
const POLL: Duration = Duration::from_secs(2);
/// The device drops the link after ~12 s of silence, so keep this well below that.
const PING_EVERY: Duration = Duration::from_secs(5);
/// A greeted link that sends no frame for this long (three pings unanswered), or takes this long to
/// take one write, is dead: the port can stay open while the device no longer talks on it. Ending
/// the link frees the device for BLE (arbiter.rs standby) and the port is opened again.
const SILENT_AFTER: Duration = Duration::from_secs(15);
/// Ping ids live far above the ids the daemon allocates for its own messages (the device only takes 32-bit ids).
const PING_ID_BASE: u64 = 1 << 30;

/// A USB vendor and product id a device's serial port may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbId {
    /// Vendor id.
    pub vid: u16,
    /// Product id.
    pub pid: u16,
}

impl UsbId {
    /// `303a:1001` (hex, either case).
    fn parse(s: &str) -> Option<Self> {
        let (v, p) = s.trim().split_once(':')?;
        Some(UsbId {
            vid: u16::from_str_radix(v, 16).ok()?,
            pid: u16::from_str_radix(p, 16).ok()?,
        })
    }

    /// The ids in `AGENTLINK_USB_IDS` (comma separated), or `default` when it is unset, empty or
    /// names none.
    pub(crate) fn from_env(default: Vec<UsbId>) -> Vec<UsbId> {
        let ids: Vec<UsbId> = std::env::var("AGENTLINK_USB_IDS")
            .unwrap_or_default()
            .split(',')
            .filter_map(UsbId::parse)
            .collect();
        if ids.is_empty() {
            default
        } else {
            ids
        }
    }
}

/// Whether core runs its USB transport: on unless `AGENTLINK_USB` is `0`, `false` or `off`.
pub(crate) fn enabled() -> bool {
    !matches!(
        std::env::var("AGENTLINK_USB").as_deref(),
        Ok("0" | "false" | "off")
    )
}

/// Everything that belongs to one open port; dropping it stops the I/O tasks and closes the port.
struct Session {
    rx: mpsc::Receiver<Vec<u8>>,
    tx: mpsc::Sender<Vec<u8>>,
    greeted: Arc<AtomicBool>,
    tasks: [JoinHandle<()>; 2],
    _alive: Arc<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// A session handed from a finished link to the next one, with the frame that triggered it.
struct Handoff {
    session: Session,
    first: Vec<u8>,
}

fn log_text(line: &str) {
    if line.starts_with('#') {
        tracing::info!(target: "device_log", "{line}");
    } else {
        tracing::debug!(target: "device_log", "{line}");
    }
}

/// How often a session pings, and after how long without a frame it ends.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    ping_every: Duration,
    silent_after: Duration,
}

const TIMING: Timing = Timing {
    ping_every: PING_EVERY,
    silent_after: SILENT_AFTER,
};

fn spawn_session<S>(stream: S, name: String, alive: Arc<()>, timing: Timing) -> Session
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(stream);
    let (in_tx, rx) = mpsc::channel::<Vec<u8>>(64);
    let (tx, mut out_rx) = mpsc::channel::<Vec<u8>>(64);
    let greeted = Arc::new(AtomicBool::new(false));

    let reader = tokio::spawn({
        let greeted = Arc::clone(&greeted);
        let name = name.clone();
        async move {
            let mut dec = Decoder::default();
            let mut buf = [0u8; 1024];
            let mut heard = tokio::time::Instant::now();
            loop {
                // Only frames count: log text can go on while the device's link is gone.
                let greeted = greeted.load(Ordering::Relaxed);
                let read = tokio::select! {
                    r = rd.read(&mut buf) => r,
                    () = tokio::time::sleep_until(heard + timing.silent_after), if greeted => {
                        let secs = timing.silent_after.as_secs_f32();
                        tracing::warn!("{name}: no frame for {secs:.0} s, closing the link");
                        break;
                    }
                };
                match read {
                    Ok(0) => break,
                    Ok(n) => {
                        for ev in dec.feed(&buf[..n]) {
                            match ev {
                                Event::Text(l) => log_text(&l),
                                Event::Frame(f) => {
                                    heard = tokio::time::Instant::now();
                                    if in_tx.send(f).await.is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("{name}: read failed: {e}");
                        break;
                    }
                }
            }
            // Dropping `in_tx` ends the link.
        }
    });

    let writer = tokio::spawn({
        let greeted = Arc::clone(&greeted);
        async move {
            let mut tick = tokio::time::interval(timing.ping_every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut ping_id = PING_ID_BASE;
            loop {
                let bytes = tokio::select! {
                    f = out_rx.recv() => match f {
                        Some(f) => encode_frame(&f),
                        None => return,
                    },
                    _ = tick.tick() => {
                        if !greeted.load(Ordering::Relaxed) {
                            continue;
                        }
                        ping_id += 1;
                        let env = Envelope { id: ping_id, re: None, msg: Message::Ping(Empty {}) };
                        match env.to_bytes() {
                            Ok(b) => encode_frame(&b),
                            Err(_) => continue,
                        }
                    }
                };
                // A write the device never takes ends the session too: dropping `out_rx` fails
                // the link's next send, wherever the link is waiting.
                let write = async { wr.write_all(&bytes).await.and(wr.flush().await) };
                match tokio::time::timeout(timing.silent_after, write).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => return,
                    Err(_) => {
                        tracing::warn!("{name}: a write stalled, closing the link");
                        return;
                    }
                }
            }
        }
    });

    Session {
        rx,
        tx,
        greeted,
        tasks: [reader, writer],
        _alive: alive,
    }
}

/// Opens the serial ports of known devices, one link each, and reopens them when they come back.
pub struct UsbTransport {
    ids: Vec<UsbId>,
    live: HashMap<String, Weak<()>>,
    handoff_tx: mpsc::UnboundedSender<Handoff>,
    handoff_rx: mpsc::UnboundedReceiver<Handoff>,
    last_err: Option<String>,
}

impl UsbTransport {
    /// A transport for serial ports with one of `ids`.
    pub fn new(ids: Vec<UsbId>) -> Self {
        let (handoff_tx, handoff_rx) = mpsc::unbounded_channel();
        Self {
            ids,
            live: HashMap::new(),
            handoff_tx,
            handoff_rx,
            last_err: None,
        }
    }

    fn candidates(&self) -> Vec<String> {
        if let Ok(p) = std::env::var("AGENTLINK_USB_PORT") {
            if !p.is_empty() {
                return vec![p];
            }
        }
        let Ok(ports) = tokio_serial::available_ports() else {
            return Vec::new();
        };
        let mut out: Vec<String> = ports
            .into_iter()
            .filter(|p| {
                matches!(&p.port_type, SerialPortType::UsbPort(u)
                    if self.ids.contains(&UsbId { vid: u.vid, pid: u.pid }))
            })
            .map(|p| callout_path(&p.port_name))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn is_live(&mut self, path: &str) -> bool {
        match self.live.get(path) {
            Some(w) if w.strong_count() > 0 => true,
            Some(_) => {
                self.live.remove(path);
                false
            }
            None => false,
        }
    }

    // Opening the port must not touch DTR/RTS: on the ESP32-S3 USB Serial/JTAG, driving them
    // (e.g. both low) resets the chip, while the plain open (both asserted by the OS) does not.
    fn try_open(&mut self, path: &str) -> Result<Session> {
        let port = tokio_serial::new(path, BAUD).open_native_async()?;
        let alive = Arc::new(());
        self.live.insert(path.to_owned(), Arc::downgrade(&alive));
        Ok(spawn_session(port, path.to_owned(), alive, TIMING))
    }

    fn link(&self, path: String, session: Session, first: Option<Vec<u8>>) -> Box<dyn Link> {
        Box::new(UsbLink {
            path,
            session: Some(session),
            pending: first.into_iter().collect(),
            hello_seen: false,
            handoff: self.handoff_tx.clone(),
        })
    }
}

impl std::fmt::Debug for UsbTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsbTransport")
            .field("ids", &self.ids)
            .finish_non_exhaustive()
    }
}

/// macOS lists both `tty.*` and `cu.*`; only the call-out device opens without waiting for carrier.
fn callout_path(p: &str) -> String {
    match p.strip_prefix("/dev/tty.") {
        Some(rest) if cfg!(target_os = "macos") => format!("/dev/cu.{rest}"),
        _ => p.to_owned(),
    }
}

#[async_trait]
impl Transport for UsbTransport {
    fn name(&self) -> &'static str {
        "usb"
    }

    async fn accept(&mut self) -> Result<Box<dyn Link>> {
        loop {
            if let Ok(h) = self.handoff_rx.try_recv() {
                return Ok(self.link("usb".into(), h.session, Some(h.first)));
            }
            for path in self.candidates() {
                if self.is_live(&path) {
                    continue;
                }
                match self.try_open(&path) {
                    Ok(session) => {
                        self.last_err = None;
                        tracing::info!("usb: opened {path}");
                        return Ok(self.link(path, session, None));
                    }
                    Err(e) => {
                        let msg = format!("{path}: {e}");
                        if self.last_err.as_deref() != Some(&msg) {
                            tracing::warn!("usb: cannot open {msg}");
                            self.last_err = Some(msg);
                        }
                    }
                }
            }
            tokio::select! {
                h = self.handoff_rx.recv() => {
                    if let Some(h) = h {
                        return Ok(self.link("usb".into(), h.session, Some(h.first)));
                    }
                }
                () = tokio::time::sleep(POLL) => {}
            }
        }
    }
}

struct UsbLink {
    path: String,
    session: Option<Session>,
    pending: VecDeque<Vec<u8>>,
    hello_seen: bool,
    handoff: mpsc::UnboundedSender<Handoff>,
}

fn is_hello(frame: &[u8]) -> bool {
    matches!(
        Envelope::from_bytes(frame),
        Ok(Envelope {
            msg: Message::Hello(_),
            ..
        })
    )
}

#[async_trait]
impl Link for UsbLink {
    fn peer(&self) -> String {
        self.path.clone()
    }

    async fn send(&mut self, frame: Vec<u8>) -> Result<()> {
        let s = self
            .session
            .as_ref()
            .ok_or_else(|| anyhow!("usb link closed"))?;
        if frame.len() > frame::MAX_PAYLOAD {
            return Err(anyhow!("frame too large for usb ({} bytes)", frame.len()));
        }
        s.tx.send(frame)
            .await
            .map_err(|_closed| anyhow!("usb port closed"))
    }

    async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(s) = self.session.as_mut() else {
            return Ok(None);
        };
        let f = match self.pending.pop_front() {
            Some(f) => f,
            None => match s.rx.recv().await {
                Some(f) => f,
                None => return Ok(None),
            },
        };
        if is_hello(&f) {
            if self.hello_seen {
                // The device restarted its handshake (reboot, or it timed us out). The
                // handshake loop only understands a first hello, so continue on a fresh link
                // over the same open port rather than reopening it (which could reset the chip).
                if let Some(session) = self.session.take() {
                    let _ = self.handoff.send(Handoff { session, first: f });
                }
                return Ok(None);
            }
            self.hello_seen = true;
            s.greeted.store(true, Ordering::Relaxed);
        }
        Ok(Some(f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn hello_bytes() -> Vec<u8> {
        let p = format!(
            "{}/../../../protocol/vectors/base/hello_sim.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
        hex::decode(v["cbor_hex"].as_str().unwrap()).unwrap()
    }

    fn link_over(s: Session) -> (UsbLink, mpsc::UnboundedReceiver<Handoff>) {
        let (handoff, h_rx) = mpsc::unbounded_channel();
        let link = UsbLink {
            path: "t".into(),
            session: Some(s),
            pending: VecDeque::new(),
            hello_seen: false,
            handoff,
        };
        (link, h_rx)
    }

    #[tokio::test]
    async fn frames_round_trip_around_log_text() {
        let (daemon_side, mut device) = duplex(8192);
        let (mut link, _h) =
            link_over(spawn_session(daemon_side, "t".into(), Arc::new(()), TIMING));
        let hello = hello_bytes();
        let mut wire = b"I (1) boot\r\n".to_vec();
        wire.extend(encode_frame(&hello));
        device.write_all(&wire).await.unwrap();
        assert_eq!(link.recv().await.unwrap(), Some(hello));

        link.send(vec![1, 2, 3]).await.unwrap();
        let mut got = [0u8; 16];
        let n = device.read(&mut got).await.unwrap();
        assert_eq!(
            Decoder::default().feed(&got[..n]),
            vec![Event::Frame(vec![1, 2, 3])]
        );
    }

    #[tokio::test]
    async fn second_hello_is_handed_to_a_new_link() {
        let (daemon_side, mut device) = duplex(8192);
        let (mut link, mut h_rx) =
            link_over(spawn_session(daemon_side, "t".into(), Arc::new(()), TIMING));
        let hello = hello_bytes();
        device.write_all(&encode_frame(&hello)).await.unwrap();
        device.write_all(&encode_frame(&hello)).await.unwrap();
        assert_eq!(link.recv().await.unwrap(), Some(hello.clone()));
        assert_eq!(link.recv().await.unwrap(), None);
        assert_eq!(h_rx.try_recv().expect("session handed off").first, hello);
    }

    #[tokio::test]
    async fn pings_start_after_hello() {
        let every = Duration::from_millis(50);
        let (daemon_side, mut device) = duplex(8192);
        let timing = Timing {
            ping_every: every,
            ..TIMING
        };
        let (mut link, _h) =
            link_over(spawn_session(daemon_side, "t".into(), Arc::new(()), timing));
        tokio::time::sleep(every * 3).await;
        device
            .write_all(&encode_frame(&hello_bytes()))
            .await
            .unwrap();
        link.recv().await.unwrap();
        let mut got = [0u8; 64];
        let n = device.read(&mut got).await.unwrap();
        let ev = Decoder::default().feed(&got[..n]);
        let [Event::Frame(f)] = ev.as_slice() else {
            panic!("expected one frame, got {ev:?}")
        };
        assert!(matches!(
            Envelope::from_bytes(f).unwrap().msg,
            Message::Ping(_)
        ));
    }
}

#[cfg(test)]
mod silence_tests {
    use super::tests_support::Device;
    use super::*;

    fn quick(ms: u64) -> Timing {
        Timing {
            ping_every: Duration::from_secs(60),
            silent_after: Duration::from_millis(ms),
        }
    }

    /// The link ends once a greeted device sends no frame for `silent_after`; log text does not
    /// count, frames do.
    #[tokio::test]
    async fn a_greeted_link_that_goes_silent_ends() {
        let (daemon_side, io) = tokio::io::duplex(1 << 16);
        let mut dev = Device::new(io);
        let mut link = tests_support::link(daemon_side, quick(200));
        // not greeted yet: no timeout however long it waits
        let quiet = tokio::time::timeout(Duration::from_millis(400), link.recv()).await;
        assert!(quiet.is_err(), "{quiet:?}");
        dev.send(&tests_support::hello()).await;
        assert!(link.recv().await.unwrap().is_some());
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            dev.send(&tests_support::pong()).await; // answers keep it alive
            assert!(link.recv().await.unwrap().is_some());
        }
        dev.text(b"I (9) still logging\r\n").await;
        let t0 = tokio::time::Instant::now();
        let end = tokio::time::timeout(Duration::from_secs(2), link.recv()).await;
        assert!(matches!(end, Ok(Ok(None))), "{end:?}");
        assert!(t0.elapsed() >= Duration::from_millis(150));
    }

    /// A device that no longer takes what is written ends the link: its sends fail.
    #[tokio::test]
    async fn a_stalled_write_ends_the_link() {
        let (daemon_side, io) = tokio::io::duplex(64);
        let mut dev = Device::new(io);
        let mut link = tests_support::link(daemon_side, quick(200));
        dev.send(&tests_support::hello()).await;
        assert!(link.recv().await.unwrap().is_some());
        // nobody reads the device side: the 64-byte pipe fills and the writer gives up
        let failed = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if link.send(vec![0x55; 200]).await.is_err() {
                    break;
                }
            }
        })
        .await;
        assert!(failed.is_ok(), "sends fail once the writer gave up");
    }
}

/// A USB link over an in-memory pipe and the device at its other end, for tests in this crate.
#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;
    use agentlink_proto::Empty;

    /// A greeted-on-hello USB link over `stream`, as `accept` makes one for a port.
    pub(crate) fn link<S>(stream: S, timing: Timing) -> Box<dyn Link>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (handoff, _) = mpsc::unbounded_channel();
        Box::new(UsbLink {
            path: "usb-test".into(),
            session: Some(spawn_session(
                stream,
                "usb-test".into(),
                Arc::new(()),
                timing,
            )),
            pending: VecDeque::new(),
            hello_seen: false,
            handoff,
        })
    }

    /// Timing for a test: pings every `ping` ms, silent after `silent` ms.
    pub(crate) fn timing(ping: u64, silent: u64) -> Timing {
        Timing {
            ping_every: Duration::from_millis(ping),
            silent_after: Duration::from_millis(silent),
        }
    }

    pub(crate) fn hello() -> Vec<u8> {
        let p = format!(
            "{}/../../../protocol/vectors/base/hello_sim.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
        hex::decode(v["cbor_hex"].as_str().unwrap()).unwrap()
    }

    pub(crate) fn pong() -> Vec<u8> {
        Envelope::new(7, Message::Pong(Empty {}))
            .to_bytes()
            .unwrap()
    }

    /// The device's end of the pipe: framed sends, decoded receives.
    pub(crate) struct Device<S> {
        io: S,
        dec: Decoder,
        got: VecDeque<Vec<u8>>,
    }

    impl<S: AsyncRead + AsyncWrite + Unpin> Device<S> {
        pub(crate) fn new(io: S) -> Self {
            Self {
                io,
                dec: Decoder::default(),
                got: VecDeque::new(),
            }
        }

        pub(crate) async fn send(&mut self, payload: &[u8]) {
            self.io.write_all(&encode_frame(payload)).await.unwrap();
        }

        pub(crate) async fn text(&mut self, line: &[u8]) {
            self.io.write_all(line).await.unwrap();
        }

        /// The next frame from the daemon; `None` once the daemon closed its end.
        pub(crate) async fn next(&mut self) -> Option<Envelope> {
            let mut buf = [0u8; 4096];
            while self.got.is_empty() {
                let n = self.io.read(&mut buf).await.ok().filter(|n| *n > 0)?;
                for ev in self.dec.feed(&buf[..n]) {
                    if let Event::Frame(f) = ev {
                        self.got.push_back(f);
                    }
                }
            }
            Some(Envelope::from_bytes(&self.got.pop_front()?).unwrap())
        }
    }
}

#[cfg(test)]
mod id_tests {
    use super::UsbId;

    #[test]
    fn ids_parse_as_hex_pairs() {
        assert_eq!(UsbId::parse("303a:1001"), Some(super::ESP_USB_JTAG));
        assert_eq!(
            UsbId::parse(" 1A86:7523 "),
            Some(UsbId {
                vid: 0x1a86,
                pid: 0x7523
            })
        );
        assert_eq!(UsbId::parse("303a"), None);
        assert_eq!(UsbId::parse("zz:1"), None);
    }
}
