//! The BLE central (protocol/transport/ble.md): btleplug scans for devices advertising the service
//! (or a name with one of the prefixes), connects to those it has linked before (known.rs) and to
//! the one `agentlink pair` is pairing, subscribes to `tx`, and carries one whole frame per
//! [`Link::send`] / [`Link::recv`] in fragments (frag.rs).

use super::known::{Known, Peer};
use super::pairing::{is_auth_error, Pairing, Why};
use super::{frag, seen};
use crate::transport::{Link, Transport};
use anyhow::Context;
use async_trait::async_trait;
use btleplug::api::{Central, Manager as _, Peripheral as _, ScanFilter, WriteType};
use btleplug::platform::{Adapter, Manager, Peripheral};
use futures_util::StreamExt;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use uuid::Uuid;

/// The agentlink GATT service every device may advertise (protocol/transport/ble.md).
pub const SERVICE_UUID: Uuid = Uuid::from_u128(0xa9e1_f000_7c3b_4d52_9e18_b06a_35c4_d2f1);
/// The `rx` characteristic: daemon → device, write without response.
pub const RX_UUID: Uuid = Uuid::from_u128(0xa9e1_f001_7c3b_4d52_9e18_b06a_35c4_d2f1);
/// The `tx` characteristic: device → daemon, notify.
pub const TX_UUID: Uuid = Uuid::from_u128(0xa9e1_f002_7c3b_4d52_9e18_b06a_35c4_d2f1);
/// The advertised name prefixes connected to by default: the watch's `AgentLink-XXXX`, and the
/// Xteink readers' `CrossPoint` firmware, which may keep its own name.
pub const NAME_PREFIXES: [&str; 2] = ["AgentLink-", "CrossPoint-"];

/// Bytes per write-without-response (fragment header included) follow the negotiated ATT MTU:
/// MTU − 3 (Write Command opcode + handle). 20 fits the minimum MTU of 23 and is the fallback.
const ATT_WRITE_OVERHEAD: usize = 3;
const DEFAULT_WRITE_LEN: usize = 20;
/// The watch asks for MTU 247 (`BLE_PREFERRED_MTU`) and the link uses the smaller of both sides'
/// MTUs, so 244 is the most it accepts. Also caps `AGENTLINK_BLE_WRITE_LEN`.
const MAX_WRITE_LEN: usize = 244;

const SCAN_POLL: Duration = Duration::from_secs(1);
const UNAVAILABLE_RETRY: Duration = Duration::from_secs(15);
/// btleplug (`CoreBluetooth`) drops the scan for good when the adapter reports powered off, e.g.
/// across Mac sleep; restarting it is idempotent, so redo it while nothing is found.
const RESCAN: Duration = Duration::from_secs(10);
const CONNECT_COOLDOWN: Duration = Duration::from_secs(5);
/// A device named like ours whose GATT has no agentlink service (another firmware) is tried again
/// only after this long.
#[expect(
    clippy::duration_suboptimal_units,
    reason = "Duration::from_mins needs Rust 1.91, the MSRV is 1.88"
)]
const NOT_OURS_COOLDOWN: Duration = Duration::from_secs(60);
/// A known device that refused the link for missing pairing (its bond was removed on the device)
/// is tried again only after this long, or once `agentlink pair` opens a window for it: each try
/// may put a passkey on its screen.
#[expect(
    clippy::duration_suboptimal_units,
    reason = "Duration::from_mins needs Rust 1.91, the MSRV is 1.88"
)]
const AUTH_COOLDOWN: Duration = Duration::from_secs(600);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// While `agentlink pair` waits on the device: the OS may hold `connect` / `subscribe` until the
/// user has typed the passkey into its prompt.
const PAIR_CONNECT_TIMEOUT: Duration = Duration::from_secs(90);
const LIVENESS_POLL: Duration = Duration::from_secs(2);

/// What the BLE transport looks for: a GATT service, its characteristics and name prefixes.
///
/// The name prefixes count as well when a scan does not report the service (some stacks list it
/// only after connecting). A device that matches is listed for `agentlink pair`, but connected to
/// only once this PC has linked it (known.rs) or while `agentlink pair` pairs it. The default is the agentlink standard
/// (protocol/transport/ble.md); `Core::ble` replaces it for a device with its own UUIDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BleConfig {
    /// The primary service the device advertises.
    pub service: Uuid,
    /// The characteristic the daemon writes to (daemon → device).
    pub rx: Uuid,
    /// The characteristic the daemon subscribes to (device → daemon).
    pub tx: Uuid,
    /// Advertised name prefixes that count as well (`AGENTLINK_BLE_NAME` pins one whole name).
    pub name_prefixes: Vec<String>,
}

impl Default for BleConfig {
    fn default() -> Self {
        Self {
            service: SERVICE_UUID,
            rx: RX_UUID,
            tx: TX_UUID,
            name_prefixes: NAME_PREFIXES.iter().map(|p| (*p).to_owned()).collect(),
        }
    }
}

impl BleConfig {
    /// Whether an advertisement is an agentlink device: it lists the service, or its name has one
    /// of the prefixes; with `pin`, only that exact name. It is connected to only per [`connects`].
    fn wants(&self, name: &str, services: &[Uuid], pin: Option<&str>) -> bool {
        let ours = services.contains(&self.service)
            || self.name_prefixes.iter().any(|p| name.starts_with(p));
        ours && pin.is_none_or(|p| p == name)
    }
}

/// Whether the transport connects to an agentlink device it sees: the one an open `agentlink pair`
/// window names, or one this PC has linked before (`known`) that is not cooling down after a failed
/// try. Never a device it has not linked: connecting makes an unbonded device start pairing and
/// show a passkey, which nobody answers outside `agentlink pair`.
fn connects(known: bool, pairing: bool, cooling: bool) -> bool {
    pairing || (known && !cooling)
}

type Active = Arc<Mutex<HashSet<String>>>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Links to every known device that advertises the service, one link each, and links again when
/// one comes back ([`connects`]). Core runs it from `Core::run` (feature `ble`) unless `AGENTLINK_BLE=0`.
pub struct BleTransport {
    cfg: BleConfig,
    adapter: Option<Adapter>,
    active: Active,
    /// When each device may be tried again.
    cooldown: HashMap<String, Instant>,
    /// Connection attempts per device since its last link, for the log.
    attempts: HashMap<String, u32>,
    pin_name: Option<String>,
    /// `AGENTLINK_BLE_WRITE_LEN`; `None` follows the MTU.
    write_len: Option<usize>,
    /// Where a link that fails for missing pairing is flagged (pairing.rs).
    pairing: Arc<Pairing>,
    /// The devices connected to on their own (known.rs); a served link adds its device.
    known: Arc<Mutex<Known>>,
}

impl std::fmt::Debug for BleTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BleTransport")
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl BleTransport {
    /// A transport for `cfg`, flagging unpaired devices in `pairing`, with the known-devices list
    /// in `home` (in memory only without one).
    pub(crate) fn new(
        cfg: BleConfig,
        pairing: Arc<Pairing>,
        home: Option<&std::path::Path>,
    ) -> Self {
        seen::started(Arc::clone(&pairing));
        let write_len = parse_write_len(std::env::var("AGENTLINK_BLE_WRITE_LEN").ok().as_deref());
        let known = Known::new(home);
        if known.is_empty() {
            tracing::info!("ble: no known devices; run `agentlink pair` once per device");
        }
        Self {
            cfg,
            adapter: None,
            active: Arc::default(),
            cooldown: HashMap::new(),
            attempts: HashMap::new(),
            pin_name: std::env::var("AGENTLINK_BLE_NAME")
                .ok()
                .filter(|s| !s.is_empty()),
            write_len,
            pairing,
            known: Arc::new(Mutex::new(known)),
        }
    }

    fn filter(&self) -> ScanFilter {
        ScanFilter {
            services: vec![self.cfg.service],
        }
    }

    async fn adapter(&mut self) -> anyhow::Result<Adapter> {
        if let Some(a) = &self.adapter {
            return Ok(a.clone());
        }
        let manager = Manager::new().await.context("bluetooth manager")?;
        let adapter = manager
            .adapters()
            .await
            .context("listing bluetooth adapters")?
            .into_iter()
            .next()
            .context("no bluetooth adapter")?;
        adapter
            .start_scan(self.filter())
            .await
            .context("starting bluetooth scan (permission?)")?;
        self.adapter = Some(adapter.clone());
        Ok(adapter)
    }

    /// Finds a not-yet-linked device to connect to ([`connects`]), and notes every agentlink
    /// device it sees for `agentlink pair` and `agentlink status` (seen.rs).
    async fn find_candidate(
        &mut self,
        adapter: &Adapter,
    ) -> anyhow::Result<Option<(Peripheral, String, String)>> {
        let mut found = None;
        lock(&self.known).refresh();
        for p in adapter.peripherals().await? {
            let key = format!("{:?}", p.id());
            let Some(props) = p.properties().await? else {
                continue;
            };
            let name = props.local_name.clone().unwrap_or_default();
            if !self
                .cfg
                .wants(&name, &props.services, self.pin_name.as_deref())
            {
                continue;
            }
            let addr = props.address.to_string();
            let known = lock(&self.known).contains(&key, &addr);
            seen::note(&key, &name, &addr, props.rssi, known);
            if found.is_some() || lock(&self.active).contains(&key) {
                continue;
            }
            let cooling = self
                .cooldown
                .get(&key)
                .is_some_and(|until| Instant::now() < *until);
            if connects(known, seen::pairing(&name, &addr), cooling) {
                found = Some((p, name, addr));
            }
        }
        Ok(found)
    }

    /// Logs a connection attempt: the first three after a link, then every tenth.
    fn log_attempt(&mut self, key: &str, peer: &str) {
        let n = self.attempts.entry(key.to_owned()).or_default();
        *n += 1;
        if *n <= 3 || n.is_multiple_of(10) {
            tracing::info!("ble: connecting to {peer} (attempt {n})");
        } else {
            tracing::debug!("ble: connecting to {peer} (attempt {n})");
        }
    }
}

#[async_trait]
impl Transport for BleTransport {
    fn name(&self) -> &'static str {
        "ble"
    }

    /// Never returns `Err`: an absent adapter or denied permission is retried slowly so that
    /// Bluetooth can be switched on or granted later without restarting the daemon.
    async fn accept(&mut self) -> anyhow::Result<Box<dyn Link>> {
        let mut unavailable_logged = false;
        let mut last_scan = Instant::now();
        loop {
            let adapter = match self.adapter().await {
                Ok(a) => {
                    seen::unavailable(None);
                    a
                }
                Err(e) => {
                    seen::unavailable(Some(format!("{e:#}")));
                    if !unavailable_logged {
                        tracing::warn!(
                            "ble unavailable ({e:#}); retrying every {}s",
                            UNAVAILABLE_RETRY.as_secs()
                        );
                        unavailable_logged = true;
                    }
                    tokio::time::sleep(UNAVAILABLE_RETRY).await;
                    continue;
                }
            };
            unavailable_logged = false;
            match self.find_candidate(&adapter).await {
                Ok(Some((p, name, addr))) => {
                    let key = format!("{:?}", p.id());
                    lock(&self.active).insert(key.clone());
                    let guard = ActiveGuard {
                        active: Arc::clone(&self.active),
                        key: key.clone(),
                    };
                    let peer = label(&name, &addr);
                    self.log_attempt(&key, &peer);
                    let pairing = seen::pairing(&name, &addr);
                    let wait = if pairing {
                        PAIR_CONNECT_TIMEOUT
                    } else {
                        CONNECT_TIMEOUT
                    };
                    let setup = Setup {
                        cfg: self.cfg.clone(),
                        write_len: self.write_len,
                        pairing: Arc::clone(&self.pairing),
                        known: Arc::clone(&self.known),
                    };
                    let mut cooldown = CONNECT_COOLDOWN;
                    match tokio::time::timeout(wait, open(p.clone(), name, addr, setup, guard))
                        .await
                    {
                        Ok(Ok(link)) => {
                            self.attempts.remove(&key);
                            self.cooldown.remove(&key);
                            return Ok(Box::new(link));
                        }
                        Ok(Err(e)) if is_auth_error(&format!("{e:#}")) && pairing => {
                            tracing::debug!("ble connect to {peer} failed: {e:#}");
                            self.pairing.flag(&peer, "ble", Why::Auth);
                            self.pairing.ended(&peer);
                        }
                        Ok(Err(e)) if is_auth_error(&format!("{e:#}")) => {
                            // No reconnect loop: each try may show a passkey on the device.
                            tracing::info!(
                                "ble: {peer} refused the link for missing pairing ({e:#}); not trying again for {}s or until `agentlink pair`",
                                AUTH_COOLDOWN.as_secs()
                            );
                            self.pairing.refused(&peer, "ble", AUTH_COOLDOWN);
                            cooldown = AUTH_COOLDOWN;
                        }
                        Ok(Err(e)) if e.downcast_ref::<NotOurs>().is_some() => {
                            tracing::info!(
                                "ble: {peer} has no agentlink service ({e:#}); trying again in {}s",
                                NOT_OURS_COOLDOWN.as_secs()
                            );
                            cooldown = NOT_OURS_COOLDOWN;
                        }
                        Ok(Err(e)) => tracing::warn!("ble connect to {peer} failed: {e:#}"),
                        Err(_) => {
                            tracing::warn!("ble connect to {peer} timed out");
                            let _ = p.disconnect().await;
                        }
                    }
                    // `guard` was moved into `open`, so the failed attempt already freed `active`.
                    self.cooldown.insert(key, Instant::now() + cooldown);
                }
                Ok(None) if last_scan.elapsed() >= RESCAN => {
                    last_scan = Instant::now();
                    if let Err(e) = adapter.start_scan(self.filter()).await {
                        tracing::debug!("ble rescan: {e:#}");
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::debug!("ble scan poll: {e:#}"),
            }
            tokio::time::sleep(SCAN_POLL).await;
        }
    }
}

/// The device's GATT has no agentlink service or characteristic: another firmware with a name
/// like ours.
#[derive(Debug)]
struct NotOurs(&'static str);

impl std::fmt::Display for NotOurs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} characteristic missing", self.0)
    }
}

impl std::error::Error for NotOurs {}

/// Frees a device for re-linking once its `Link` (or a failed attempt) is gone.
struct ActiveGuard {
    active: Active,
    key: String,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        lock(&self.active).remove(&self.key);
        seen::linked(&self.key, false);
    }
}

/// What `open` needs from the transport.
struct Setup {
    cfg: BleConfig,
    write_len: Option<usize>,
    pairing: Arc<Pairing>,
    known: Arc<Mutex<Known>>,
}

async fn open(
    p: Peripheral,
    name: String,
    addr: String,
    s: Setup,
    guard: ActiveGuard,
) -> anyhow::Result<BleLink> {
    let (rx_uuid, tx_uuid) = (s.cfg.rx, s.cfg.tx);
    let setup = async {
        if !p.is_connected().await.unwrap_or(false) {
            p.connect().await.context("connect")?;
        }
        p.discover_services().await.context("discover services")?;
        let chars = p.characteristics();
        let rx = chars
            .iter()
            .find(|c| c.uuid == rx_uuid)
            .cloned()
            .ok_or(NotOurs("rx"))?;
        let tx = chars
            .iter()
            .find(|c| c.uuid == tx_uuid)
            .cloned()
            .ok_or(NotOurs("tx"))?;
        let notifications = p.notifications().await.context("notifications")?;
        p.subscribe(&tx).await.context("subscribe tx")?;
        anyhow::Ok((rx, notifications))
    };
    let (rx_char, mut notifications) = match setup.await {
        Ok(v) => v,
        Err(e) => {
            let _ = p.disconnect().await;
            return Err(e);
        }
    };

    // The reader owns reassembly; dropping `tx` (on disconnect) makes `recv` return `None`.
    let (tx, rx) = mpsc::unbounded_channel();
    let reader_p = p.clone();
    let lost = label(&name, &addr);
    tokio::spawn(async move {
        let mut asm = frag::Reassembler::new();
        let mut frags = 0usize;
        let mut liveness = tokio::time::interval(LIVENESS_POLL);
        loop {
            tokio::select! {
                n = notifications.next() => match n {
                    Some(n) if n.uuid == tx_uuid => {
                        frags += 1;
                        if let Some(msg) = asm.push(&n.value) {
                            tracing::debug!("ble rx {} B in {frags} notifications", msg.len());
                            frags = 0;
                            if tx.send(msg).is_err() {
                                break;
                            }
                        }
                    }
                    Some(_) => {}
                    None => break,
                },
                _ = liveness.tick() => {
                    // Some backends never end the notification stream on disconnect, and on macOS
                    // `is_connected` can hang for good once CoreBluetooth drops the peripheral.
                    let alive = tokio::time::timeout(LIVENESS_POLL, reader_p.is_connected()).await;
                    if !matches!(alive, Ok(Ok(true))) {
                        tracing::info!("ble link to {lost} lost");
                        break;
                    }
                }
            }
        }
    });

    let mtu = p.mtu();
    let chunk = chunk_len(s.write_len, false, mtu);
    let how = if s.write_len.is_some() {
        "AGENTLINK_BLE_WRITE_LEN"
    } else {
        "mtu"
    };
    tracing::info!("ble linked to {name} [{addr}], mtu {mtu}, write chunk {chunk} B ({how})");
    seen::linked(&guard.key, true);
    Ok(BleLink {
        p,
        rx_char,
        rx,
        name,
        addr,
        write_len: s.write_len,
        degraded: false,
        last_chunk: chunk,
        pairing: s.pairing,
        known: s.known,
        relink: seen::relink(),
        heard: false,
        guard,
    })
}

struct BleLink {
    p: Peripheral,
    rx_char: btleplug::api::Characteristic,
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    name: String,
    addr: String,
    write_len: Option<usize>,
    /// A large write failed: stay at `DEFAULT_WRITE_LEN` for the rest of this link.
    degraded: bool,
    last_chunk: usize,
    pairing: Arc<Pairing>,
    known: Arc<Mutex<Known>>,
    /// `agentlink pair` asked for a fresh link (seen.rs); followed only until the first frame.
    relink: tokio::sync::watch::Receiver<u64>,
    heard: bool,
    guard: ActiveGuard,
}

impl Drop for BleLink {
    fn drop(&mut self) {
        // A flag raised on this link (a write refused for missing pairing) starts to age now.
        self.pairing.ended(&self.peer());
        let p = self.p.clone();
        tokio::spawn(async move {
            let _ = p.disconnect().await;
        });
    }
}

#[async_trait]
impl Link for BleLink {
    fn peer(&self) -> String {
        label(&self.name, &self.addr)
    }

    /// The device said hello over this encrypted link and was admitted: connect to it on its own
    /// from now on.
    fn served(&mut self, uid: &str) {
        let peer = Peer {
            uid: uid.to_ascii_lowercase(),
            addr: self.addr.to_ascii_uppercase(),
            key: self.guard.key.clone(),
        };
        match lock(&self.known).record(peer, &self.name) {
            Ok(true) => tracing::info!("ble: {} is a known device now", self.peer()),
            Ok(false) => {}
            Err(e) => tracing::warn!("ble: cannot record {} as known: {e}", self.peer()),
        }
    }

    async fn send(&mut self, frame: Vec<u8>) -> anyhow::Result<()> {
        // Read per frame: Windows reports the MTU exchange after `connect` returns.
        let chunk = chunk_len(self.write_len, self.degraded, self.p.mtu());
        if chunk != self.last_chunk {
            tracing::info!("ble write chunk {} -> {chunk} B", self.last_chunk);
            self.last_chunk = chunk;
        }
        let (p, c) = (&self.p, &self.rx_char);
        let sent = match send_frame(&frame, chunk, self.write_len.is_none(), |f| async move {
            p.write(c, &f, WriteType::WithoutResponse)
                .await
                .context("ble write")
        })
        .await
        {
            Ok(sent) => sent,
            Err(e) => {
                if is_auth_error(&format!("{e:#}")) {
                    self.pairing.flag(&self.peer(), "ble", Why::Auth);
                }
                return Err(e);
            }
        };
        if sent.chunk != chunk {
            self.degraded = true;
            self.last_chunk = sent.chunk;
        }
        tracing::debug!(
            "ble tx {} B in {} writes of <= {} B",
            frame.len(),
            sent.writes,
            sent.chunk
        );
        Ok(())
    }

    async fn recv(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
        loop {
            tokio::select! {
                m = self.rx.recv() => {
                    self.heard |= m.is_some();
                    return Ok(m);
                }
                Ok(()) = self.relink.changed(), if !self.heard => {
                    // A device that never said hello is waiting on pairing: a new link makes it
                    // send a fresh Security Request, so the OS prompts while the user is looking.
                    if seen::pairing(&self.name, &self.addr) {
                        tracing::info!("ble relinking {} for pairing", self.name);
                        return Ok(None);
                    }
                    // `agentlink pair` went away: nobody will type the passkey it shows
                    if seen::abandoned(&self.name, &self.addr) {
                        tracing::info!("ble dropping {}: pairing ended", self.name);
                        return Ok(None);
                    }
                }
            }
        }
    }
}

/// How a BLE device is named in logs, `agentlink status` and pairing.rs: `name [address]`.
fn label(name: &str, addr: &str) -> String {
    format!("{name} [{addr}]")
}

/// `AGENTLINK_BLE_WRITE_LEN`: a byte count pins the write size; unset, empty or `auto` follows
/// the MTU.
fn parse_write_len(v: Option<&str>) -> Option<usize> {
    v.and_then(|v| v.trim().parse::<usize>().ok())
        .map(|n| n.clamp(2, MAX_WRITE_LEN))
}

/// Write size for one frame. btleplug reports the negotiated ATT MTU (`CoreBluetooth`: the
/// write-without-response limit + 3; `BlueZ`: the characteristic's `MTU`; `WinRT`: `MaxPduSize`) and
/// 23 until it knows better, so the result is never more than the link accepts.
fn chunk_len(fixed: Option<usize>, degraded: bool, mtu: u16) -> usize {
    match fixed {
        Some(n) => n,
        None if degraded => DEFAULT_WRITE_LEN,
        None => usize::from(mtu)
            .saturating_sub(ATT_WRITE_OVERHEAD)
            .clamp(DEFAULT_WRITE_LEN, MAX_WRITE_LEN),
    }
}

#[derive(Debug, PartialEq)]
struct Sent {
    writes: usize,
    chunk: usize,
}

/// Fragments and writes `frame`. If a write larger than `DEFAULT_WRITE_LEN` fails and `fallback` is
/// allowed, the whole frame is resent at `DEFAULT_WRITE_LEN`; its FIRST fragment makes the device
/// drop any part already delivered (protocol/transport/ble.md).
async fn send_frame<W, F>(
    frame: &[u8],
    chunk: usize,
    fallback: bool,
    mut write: W,
) -> anyhow::Result<Sent>
where
    W: FnMut(Vec<u8>) -> F,
    F: Future<Output = anyhow::Result<()>>,
{
    let mut chunk = chunk;
    loop {
        let frags = frag::fragment(frame, chunk)
            .with_context(|| format!("frame of {} B cannot be sent over BLE", frame.len()))?;
        let writes = frags.len();
        let mut failed = None;
        for f in frags {
            if let Err(e) = write(f).await {
                failed = Some(e);
                break;
            }
        }
        match failed {
            None => return Ok(Sent { writes, chunk }),
            Some(e) if fallback && chunk > DEFAULT_WRITE_LEN => {
                tracing::warn!(
                    "ble write of {chunk} B failed ({e:#}); falling back to {DEFAULT_WRITE_LEN} B"
                );
                chunk = DEFAULT_WRITE_LEN;
            }
            Some(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn the_standard_uuids_and_names_are_the_default() {
        let c = BleConfig::default();
        assert_eq!(
            c.service.to_string(),
            "a9e1f000-7c3b-4d52-9e18-b06a35c4d2f1"
        );
        assert_eq!(c.rx.to_string(), "a9e1f001-7c3b-4d52-9e18-b06a35c4d2f1");
        assert_eq!(c.tx.to_string(), "a9e1f002-7c3b-4d52-9e18-b06a35c4d2f1");
        assert_eq!(c.name_prefixes, ["AgentLink-", "CrossPoint-"]);
    }

    #[test]
    fn devices_are_chosen_by_service_or_name() {
        let c = BleConfig::default();
        let other = Uuid::from_u128(0x180f);
        assert!(c.wants("", &[SERVICE_UUID], None), "by service, unnamed");
        assert!(c.wants("AgentLink-6282", &[], None));
        assert!(c.wants("CrossPoint-1A2B", &[other], None));
        assert!(!c.wants("Headphones", &[other], None));
        assert!(
            !c.wants("crosspoint-1a2b", &[], None),
            "prefixes keep their case"
        );
        assert!(c.wants("AgentLink-6282", &[], Some("AgentLink-6282")));
        assert!(!c.wants("CrossPoint-1A2B", &[SERVICE_UUID], Some("AgentLink-6282")));
        let own = BleConfig {
            name_prefixes: vec!["Pad-".into()],
            ..BleConfig::default()
        };
        assert!(own.wants("Pad-1", &[], None));
        assert!(!own.wants("AgentLink-6282", &[], None));
    }

    #[test]
    fn only_known_devices_or_the_one_being_paired_are_connected_to() {
        // (known, pairing, cooling) -> connects
        assert!(connects(true, false, false), "known, idle");
        assert!(
            !connects(true, false, true),
            "known, cooling down after a failed try"
        );
        assert!(
            !connects(false, false, false),
            "unknown: listed, never connected"
        );
        assert!(!connects(false, false, true));
        assert!(
            connects(false, true, false),
            "unknown, named by `agentlink pair`"
        );
        assert!(
            connects(false, true, true),
            "a pair window skips the cooldown"
        );
        assert!(connects(true, true, true));
    }

    #[test]
    fn a_missing_characteristic_is_told_apart() {
        let e: anyhow::Error = NotOurs("rx").into();
        assert!(e.downcast_ref::<NotOurs>().is_some());
        assert_eq!(e.to_string(), "rx characteristic missing");
        assert!(anyhow::anyhow!("connect")
            .downcast_ref::<NotOurs>()
            .is_none());
    }

    #[test]
    fn chunk_follows_mtu_within_bounds() {
        assert_eq!(chunk_len(None, false, 23), 20);
        assert_eq!(chunk_len(None, false, 0), 20);
        assert_eq!(chunk_len(None, false, 185), 182);
        assert_eq!(chunk_len(None, false, 247), 244);
        assert_eq!(chunk_len(None, false, 517), MAX_WRITE_LEN);
        assert_eq!(chunk_len(None, true, 247), DEFAULT_WRITE_LEN);
        assert_eq!(chunk_len(Some(100), true, 23), 100);
    }

    #[test]
    fn write_len_override() {
        assert_eq!(parse_write_len(None), None);
        assert_eq!(parse_write_len(Some("")), None);
        assert_eq!(parse_write_len(Some("auto")), None);
        assert_eq!(parse_write_len(Some("20")), Some(20));
        assert_eq!(parse_write_len(Some("1")), Some(2));
        assert_eq!(parse_write_len(Some("999")), Some(MAX_WRITE_LEN));
    }

    #[tokio::test]
    async fn large_writes_cut_fragment_count() {
        let frame: Vec<u8> = (0..1500).map(|i| i as u8).collect();
        let mut n = 0;
        let sent = send_frame(&frame, 244, true, |_| {
            n += 1;
            async { Ok(()) }
        })
        .await
        .unwrap();
        assert_eq!(
            sent,
            Sent {
                writes: 7,
                chunk: 244
            }
        );
        assert_eq!(n, 7);
        let at20 = send_frame(&frame, 20, true, |_| async { Ok(()) })
            .await
            .unwrap();
        assert_eq!(at20.writes, 79);
    }

    #[tokio::test]
    async fn failed_large_write_resends_whole_frame_at_min() {
        let frame: Vec<u8> = (0..600).map(|i| (i * 7) as u8).collect();
        // Reassembles as the firmware does; takes two large fragments, then rejects them.
        let asm = RefCell::new(frag::Reassembler::new());
        let got = RefCell::new(Vec::new());
        let accepted = RefCell::new(0usize);
        let sent = send_frame(&frame, 244, true, |f| {
            let ok = f.len() <= DEFAULT_WRITE_LEN || *accepted.borrow() < 2;
            if ok {
                *accepted.borrow_mut() += 1;
                if let Some(m) = asm.borrow_mut().push(&f) {
                    got.borrow_mut().push(m);
                }
            }
            async move {
                if ok {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("too long"))
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            sent,
            Sent {
                writes: 32,
                chunk: DEFAULT_WRITE_LEN
            }
        );
        assert_eq!(*got.borrow(), vec![frame]);
    }

    #[tokio::test]
    async fn no_fallback_when_pinned_or_already_minimal() {
        let frame = vec![1u8; 100];
        let fail = |_| async { Err(anyhow::anyhow!("gone")) };
        send_frame(&frame, 244, false, fail).await.unwrap_err();
        let mut calls = 0;
        let r = send_frame(&frame, 20, true, |_| {
            calls += 1;
            async { Err::<(), _>(anyhow::anyhow!("gone")) }
        })
        .await;
        r.unwrap_err();
        assert_eq!(calls, 1);
    }
}
