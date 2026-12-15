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
use btleplug::api::{Central, CentralEvent, Manager as _, Peripheral as _, ScanFilter, WriteType};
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
/// user has typed the passkey into its prompt. An attempt already under way when the window opens
/// gets it from then on ([`Deadline`]).
const PAIR_CONNECT_TIMEOUT: Duration = Duration::from_secs(90);
/// Tries in a row that reached a known device but ended without a hello (its link came up and the
/// try failed at the subscribe ([`Miss`]) or timed out, or it dropped before its hello; a connect
/// that never reached the device is no miss) before the device is held off
/// for `AUTH_COOLDOWN`, as an auth refusal is: that is how a bond lost on both sides fails
/// ([`Strikes`]).
const STRIKES: u32 = 3;
const LIVENESS_POLL: Duration = Duration::from_secs(2);
/// Longest one write-without-response may wait. On macOS btleplug resolves it only once
/// CoreBluetooth can take more, which never happens after the peripheral is dropped; a live link
/// takes a chunk in milliseconds.
const WRITE_TIMEOUT: Duration = Duration::from_secs(6);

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
/// show a passkey, which nobody answers outside `agentlink pair`. Never one the CLI bonds through
/// the OS now ([`Window::Bonding`]): its link is the OS's, and a second connect races `Pair()`.
fn connects(known: bool, window: Window, cooling: bool) -> bool {
    match window {
        Window::Bonding => false,
        Window::Open => true,
        Window::None => known && !cooling,
    }
}

/// The `agentlink pair` window for a device (seen.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Window {
    None,
    Open,
    /// The CLI bonds it through the OS (`seen::bonding`).
    Bonding,
}

impl Window {
    fn of(name: &str, addr: &str) -> Self {
        if seen::bonding(name, addr) {
            Self::Bonding
        } else if seen::pairing(name, addr) {
            Self::Open
        } else {
            Self::None
        }
    }
}

type Active = Arc<Mutex<HashSet<String>>>;

/// When a connection attempt gives up: `CONNECT_TIMEOUT` after it started, or `PAIR_CONNECT_TIMEOUT`
/// after a pair window for its device opened, also one that opened while the attempt was under way.
/// A window that its CLI abandoned puts the short timeout back.
#[derive(Debug, Clone, Copy)]
struct Deadline {
    started: Instant,
    /// When the attempt went into pair mode.
    paired: Option<Instant>,
    /// `CONNECT_TIMEOUT` and `PAIR_CONNECT_TIMEOUT` (shorter in tests).
    short: Duration,
    long: Duration,
}

impl Deadline {
    fn new(now: Instant, pairing: bool) -> Self {
        Self::with(now, pairing, CONNECT_TIMEOUT, PAIR_CONNECT_TIMEOUT)
    }

    fn with(now: Instant, pairing: bool, short: Duration, long: Duration) -> Self {
        Self {
            started: now,
            paired: pairing.then_some(now),
            short,
            long,
        }
    }

    /// Looks again at the window: `pairing` (`seen::pairing`) or `abandoned` (`seen::abandoned`).
    fn update(&mut self, pairing: bool, abandoned: bool, now: Instant) {
        if pairing {
            self.paired.get_or_insert(now);
        } else if abandoned {
            self.paired = None;
        }
    }

    fn pairing(&self) -> bool {
        self.paired.is_some()
    }

    fn until(&self) -> Instant {
        match self.paired {
            Some(t) => t + self.long,
            None => self.started + self.short,
        }
    }
}

/// Runs a connection attempt until it ends, or `None` once its [`Deadline`] passes; also whether it
/// ended in pair mode. `window` says whether a pair window for the device is open and whether its CLI
/// abandoned one (`seen::pairing`, `seen::abandoned`). It is asked again whenever `relink` changes
/// (`ble_pair` opened or closed a window) and when the deadline comes, so an auto-connect under way
/// when `agentlink pair` starts is not cut, and disconnected, in the middle of the pairing.
async fn run_attempt<T>(
    attempt: impl Future<Output = T>,
    mut wait: Deadline,
    mut window: impl FnMut() -> (bool, bool),
    mut relink: tokio::sync::watch::Receiver<u64>,
) -> (Option<T>, bool) {
    tokio::pin!(attempt);
    loop {
        let until = tokio::time::Instant::from_std(wait.until());
        tokio::select! {
            r = &mut attempt => return (Some(r), wait.pairing()),
            () = tokio::time::sleep_until(until) => {}
            Ok(()) = relink.changed() => {}
        }
        let (pairing, abandoned) = window();
        let now = Instant::now();
        wait.update(pairing, abandoned, now);
        if now >= wait.until() {
            return (None, wait.pairing());
        }
    }
}

/// Known devices whose last tries reached them but ended without a hello. A bond lost on both sides
/// fails this way, not always with an auth error: the device asks for security the PC cannot give,
/// and the link stalls or drops. After [`STRIKES`] in a row the device is held off for
/// `AUTH_COOLDOWN` (each further miss holds it again), until a hello or an `agentlink pair` window.
/// It stays on the known list: a device out of range mid-handshake, rebooting, or a stuck `BlueZ`
/// look the same, and dropping it would make a still-bonded device wait for `agentlink pair`.
#[derive(Debug, Default)]
struct Strikes(HashMap<String, (u32, Option<Instant>)>);

impl Strikes {
    /// Counts a miss for `key`; true when it holds the device off (from [`STRIKES`] on).
    fn add(&mut self, key: &str, now: Instant) -> bool {
        let (n, until) = self.0.entry(key.to_owned()).or_default();
        *n += 1;
        if *n < STRIKES {
            return false;
        }
        *until = Some(now + AUTH_COOLDOWN);
        true
    }

    /// The device said something: its bond is fine.
    fn clear(&mut self, key: &str) {
        self.0.remove(key);
    }

    fn holds(&self, key: &str, now: Instant) -> bool {
        self.0
            .get(key)
            .and_then(|(_, until)| *until)
            .is_some_and(|u| now < u)
    }
}

/// When each device's link last came up, from the adapter's events. btleplug's `BlueZ` `connect` is
/// `Device1.Connect()` and then a wait for the services, so it never returns once the device drops
/// the link first: at the timeout the link is down again. This tells that try (the device answered
/// and hung up, as with a lost bond) from one out of range, whose link never came up.
#[derive(Debug, Default)]
struct Ups(HashMap<String, Instant>);

impl Ups {
    fn note(&mut self, key: String, now: Instant) {
        self.0.insert(key, now);
    }

    /// Whether `key`'s link came up at `since` or later.
    fn since(&self, key: &str, since: Instant) -> bool {
        self.0.get(key).is_some_and(|t| *t >= since)
    }
}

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
    /// Misses that look like a lost bond, shared with the links (they count a silent drop).
    strikes: Arc<Mutex<Strikes>>,
    /// When each device's link last came up (the adapter's events).
    ups: Arc<Mutex<Ups>>,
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
            strikes: Arc::default(),
            ups: Arc::default(),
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
        match adapter.events().await {
            Ok(mut events) => {
                let ups = Arc::clone(&self.ups);
                tokio::spawn(async move {
                    while let Some(e) = events.next().await {
                        if let CentralEvent::DeviceConnected(id) = e {
                            lock(&ups).note(format!("{id:?}"), Instant::now());
                        }
                    }
                });
            }
            // A link up at the timeout still counts as a miss ([`Strikes`]).
            Err(e) => tracing::debug!("ble adapter events: {e:#}"),
        }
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
            let now = Instant::now();
            let cooling = self.cooldown.get(&key).is_some_and(|until| now < *until)
                || lock(&self.strikes).holds(&key, now)
                || seen::quiet(&name, &addr);
            if connects(known, Window::of(&name, &addr), cooling) {
                found = Some((p, name, addr));
            }
        }
        Ok(found)
    }

    /// Counts a try that reached `key` but ended without a hello; true when it holds the device off
    /// ([`Strikes`]).
    fn strike(&self, key: &str, peer: &str, why: Why) -> bool {
        let held = lock(&self.strikes).add(key, Instant::now());
        if held {
            hold_off(&self.pairing, peer, why);
        }
        held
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
                    let started = Instant::now();
                    let wait = Deadline::new(started, seen::pairing(&name, &addr));
                    let setup = Setup {
                        cfg: self.cfg.clone(),
                        write_len: self.write_len,
                        pairing: Arc::clone(&self.pairing),
                        known: Arc::clone(&self.known),
                        strikes: Arc::clone(&self.strikes),
                    };
                    let mut cooldown = CONNECT_COOLDOWN;
                    let attempt = open(p.clone(), name.clone(), addr.clone(), setup, guard);
                    let window = || (seen::pairing(&name, &addr), seen::abandoned(&name, &addr));
                    let (got, pairing) = run_attempt(attempt, wait, window, seen::relink()).await;
                    match got {
                        Some(Ok(link)) => {
                            self.attempts.remove(&key);
                            self.cooldown.remove(&key);
                            return Ok(Box::new(link));
                        }
                        Some(Err(Failed { err: e, .. }))
                            if is_auth_error(&format!("{e:#}")) && pairing =>
                        {
                            tracing::debug!("ble connect to {peer} failed: {e:#}");
                            self.pairing.flag(&peer, "ble", Why::Auth);
                            self.pairing.ended(&peer);
                        }
                        Some(Err(Failed { err: e, .. })) if is_auth_error(&format!("{e:#}")) => {
                            // No reconnect loop: each try may show a passkey on the device.
                            tracing::info!(
                                "ble: {peer} refused the link for missing pairing ({e:#}); not trying again for {}s or until `agentlink pair`",
                                AUTH_COOLDOWN.as_secs()
                            );
                            self.pairing.refused(&peer, "ble", AUTH_COOLDOWN);
                            cooldown = AUTH_COOLDOWN;
                        }
                        Some(Err(Failed { err: e, .. }))
                            if e.downcast_ref::<NotOurs>().is_some() =>
                        {
                            tracing::info!(
                                "ble: {peer} has no agentlink service ({e:#}); trying again in {}s",
                                NOT_OURS_COOLDOWN.as_secs()
                            );
                            cooldown = NOT_OURS_COOLDOWN;
                        }
                        Some(Err(Failed { stage, err: e })) => {
                            let msg = format!("{e:#}");
                            tracing::warn!("ble connect to {peer} failed: {msg}");
                            // Only a link that came up and then failed looks like a lost bond; a
                            // connect that never reached the device backs off as usual.
                            if !pairing
                                && miss(stage, &msg) == Miss::Strike
                                && self.strike(&key, &peer, Why::Dropped)
                            {
                                cooldown = AUTH_COOLDOWN;
                            }
                        }
                        None if pairing => {
                            // Never disconnect here: the OS link is the one being paired. The next
                            // try (a window skips the cooldown) finds it connected and goes on.
                            tracing::info!(
                                "ble connect to {peer} still pairing after {}s; trying again on the same link",
                                PAIR_CONNECT_TIMEOUT.as_secs()
                            );
                        }
                        None => {
                            // The device answered and then hung up or stalled, as with a lost bond:
                            // its link came up during the try (and may be down again), or is up but
                            // silent. Out of range, the link never comes up.
                            let came_up = lock(&self.ups).since(&key, started);
                            let up = came_up
                                || matches!(
                                    tokio::time::timeout(LIVENESS_POLL, p.is_connected()).await,
                                    Ok(Ok(true))
                                );
                            if came_up {
                                tracing::warn!("ble connect to {peer} timed out; its link came up during the try");
                            } else {
                                tracing::warn!("ble connect to {peer} timed out");
                            }
                            let _ = p.disconnect().await;
                            if up && self.strike(&key, &peer, Why::NoHello) {
                                cooldown = AUTH_COOLDOWN;
                            }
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

/// How far [`open`] got before it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    /// The OS link: `connect` (skipped when the OS already holds the link).
    Connect,
    /// The link is up: GATT discovery.
    Discover,
    /// Discovery done: the notification stream and the `tx` subscribe, where a bonded device
    /// asks for encryption.
    Subscribe,
}

/// A failed [`open`]: its error and the [`Stage`] it failed in.
#[derive(Debug)]
struct Failed {
    stage: Stage,
    err: anyhow::Error,
}

/// What a failed try says about the device's bond.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Miss {
    /// The device refused the link for missing pairing: held off at once.
    Auth,
    /// The link came up and failed before a hello, as a bond lost on both sides fails ([`Strikes`]).
    Strike,
    /// The try never reached the device (`le-connection-abort-by-local`, a page or connection
    /// timeout, "Not connected" from `connect`): the normal retry delay, no strike.
    Retry,
}

/// Classifies a failed try by the [`Stage`] it reached and its error text. A connect or discovery
/// that fails says nothing about the bond: `BlueZ` reports the link up (`DeviceConnected`) even for
/// an LE connection it then aborts itself.
fn miss(stage: Stage, msg: &str) -> Miss {
    if is_auth_error(msg) {
        Miss::Auth
    } else if stage >= Stage::Subscribe {
        Miss::Strike
    } else {
        Miss::Retry
    }
}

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
    strikes: Arc<Mutex<Strikes>>,
}

/// Holds off a known device whose tries keep reaching it without a hello ([`Strikes`]), as an auth
/// refusal is, and shows it as not paired meanwhile.
fn hold_off(pairing: &Pairing, peer: &str, why: Why) {
    tracing::info!(
        "ble: {peer} answered but said no hello {STRIKES} times in a row (its bond lost?); not trying again for {}s or until `agentlink pair`",
        AUTH_COOLDOWN.as_secs()
    );
    pairing.held(peer, "ble", why, AUTH_COOLDOWN);
}

async fn open(
    p: Peripheral,
    name: String,
    addr: String,
    s: Setup,
    guard: ActiveGuard,
) -> Result<BleLink, Failed> {
    let (rx_uuid, tx_uuid) = (s.cfg.rx, s.cfg.tx);
    let mut stage = Stage::Connect;
    let setup = async {
        if !p.is_connected().await.unwrap_or(false) {
            p.connect().await.context("connect")?;
        }
        stage = Stage::Discover;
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
        stage = Stage::Subscribe;
        let notifications = p.notifications().await.context("notifications")?;
        p.subscribe(&tx).await.context("subscribe tx")?;
        anyhow::Ok((rx, notifications))
    };
    let (rx_char, mut notifications) = match setup.await {
        Ok(v) => v,
        Err(e) => {
            // Leave a link `agentlink pair` is pairing up: the next try goes on with it.
            if !seen::pairing(&name, &addr) {
                let _ = p.disconnect().await;
            }
            return Err(Failed { stage, err: e });
        }
    };

    // The reader owns reassembly; dropping `tx` (on disconnect) makes `recv` return `None`.
    let (tx, rx) = mpsc::unbounded_channel();
    // Dropped when the reader task ends: a `send` blocked on the dead link stops on it.
    let (alive_tx, alive) = tokio::sync::watch::channel(());
    let reader_p = p.clone();
    let lost = label(&name, &addr);
    tokio::spawn(async move {
        let _alive = alive_tx;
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
        alive,
        name,
        addr,
        write_len: s.write_len,
        degraded: false,
        last_chunk: chunk,
        pairing: s.pairing,
        known: s.known,
        strikes: s.strikes,
        relink: seen::relink(),
        heard: false,
        guard,
    })
}

struct BleLink {
    p: Peripheral,
    rx_char: btleplug::api::Characteristic,
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    /// Closed once the reader task has seen the link lost.
    alive: tokio::sync::watch::Receiver<()>,
    name: String,
    addr: String,
    write_len: Option<usize>,
    /// A large write failed: stay at `DEFAULT_WRITE_LEN` for the rest of this link.
    degraded: bool,
    last_chunk: usize,
    pairing: Arc<Pairing>,
    known: Arc<Mutex<Known>>,
    strikes: Arc<Mutex<Strikes>>,
    /// `agentlink pair` asked for a fresh link (seen.rs); followed only until the first frame.
    relink: tokio::sync::watch::Receiver<u64>,
    heard: bool,
    guard: ActiveGuard,
}

impl Drop for BleLink {
    fn drop(&mut self) {
        // A flag raised on this link (a write refused for missing pairing) starts to age now.
        self.pairing.ended(&self.peer());
        // Silent to the end, outside a pair window: one more miss that looks like a lost bond.
        if !self.heard
            && !seen::pairing(&self.name, &self.addr)
            && lock(&self.strikes).add(&self.guard.key, Instant::now())
        {
            hold_off(&self.pairing, &self.peer(), Why::Dropped);
        }
        // While the CLI bonds the device through the OS, the OS link is the one being paired.
        if seen::bonding(&self.name, &self.addr) {
            return;
        }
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
        lock(&self.strikes).clear(&self.guard.key);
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
        // Flow control: each write is awaited, and on macOS btleplug resolves it only once
        // CoreBluetooth can take it (canSendWriteWithoutResponse, else peripheralIsReadyToSend...),
        // so an OTA window of up to 32 chunks waits here rather than piling up in the stack.
        // A dead peripheral never takes it: each write is bounded and ends with the link, so
        // `send` fails into the same link-lost and reconnect path as the reader task.
        let alive = &self.alive;
        let sent = match send_frame(&frame, chunk, self.write_len.is_none(), |f| async move {
            guarded(
                async move {
                    p.write(c, &f, WriteType::WithoutResponse)
                        .await
                        .context("ble write")
                },
                WRITE_TIMEOUT,
                alive.clone(),
            )
            .await
        })
        .await
        {
            Ok(sent) => sent,
            Err(e) => {
                if e.is::<Stalled>() {
                    tracing::info!("ble link to {} lost: {e}", self.peer());
                } else if is_auth_error(&format!("{e:#}")) {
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
                    // The CLI bonds it through the OS (Linux): leave the link to `Pair()`; its
                    // plain window, once bonded, relinks.
                    if seen::bonding(&self.name, &self.addr) {
                        continue;
                    }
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

/// A write that the link will never take: it timed out, or the reader task saw the link lost.
#[derive(Debug, PartialEq)]
enum Stalled {
    Timeout(Duration),
    Lost,
}

impl std::fmt::Display for Stalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout(d) => write!(f, "write not taken in {} s", d.as_secs()),
            Self::Lost => f.write_str("link lost during a write"),
        }
    }
}

impl std::error::Error for Stalled {}

/// Runs one `write`, cut short after `limit` or once `alive`'s sender (the reader task) is gone.
async fn guarded<F>(
    write: F,
    limit: Duration,
    mut alive: tokio::sync::watch::Receiver<()>,
) -> anyhow::Result<()>
where
    F: Future<Output = anyhow::Result<()>>,
{
    let lost = async move { while alive.changed().await.is_ok() {} };
    tokio::select! {
        biased;
        () = lost => Err(Stalled::Lost.into()),
        r = tokio::time::timeout(limit, write) => r.unwrap_or_else(|_| Err(Stalled::Timeout(limit).into())),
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
            // A dead link takes no write of any size: resending smaller would only wait again.
            Some(e) if fallback && chunk > DEFAULT_WRITE_LEN && !e.is::<Stalled>() => {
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
        // (known, window, cooling) -> connects
        assert!(connects(true, Window::None, false), "known, idle");
        assert!(
            !connects(true, Window::None, true),
            "known, cooling down after a failed try"
        );
        assert!(
            !connects(false, Window::None, false),
            "unknown: listed, never connected"
        );
        assert!(!connects(false, Window::None, true));
        assert!(
            connects(false, Window::Open, false),
            "unknown, named by `agentlink pair`"
        );
        assert!(
            connects(false, Window::Open, true),
            "a pair window skips the cooldown"
        );
        assert!(connects(true, Window::Open, true));
        assert!(
            !connects(true, Window::Bonding, false),
            "the CLI bonds it through the OS: hands off"
        );
        assert!(!connects(false, Window::Bonding, true));
    }

    #[test]
    fn a_pair_window_gives_an_attempt_under_way_the_pairing_timeout() {
        let t = Instant::now();
        let s = |n| Duration::from_secs(n);
        let mut w = Deadline::new(t, false);
        assert_eq!(w.until(), t + CONNECT_TIMEOUT);
        // `agentlink pair` opens a window 14 s into an auto-connect
        w.update(true, false, t + s(14));
        assert!(w.pairing());
        assert_eq!(w.until(), t + s(14) + PAIR_CONNECT_TIMEOUT);
        // later looks at the same window keep its start
        w.update(true, false, t + s(30));
        assert_eq!(w.until(), t + s(14) + PAIR_CONNECT_TIMEOUT);
        // a window that ran out but was not abandoned keeps pair mode
        w.update(false, false, t + s(40));
        assert!(w.pairing());
        // the CLI went away: the short timeout is back, and has passed
        w.update(false, true, t + s(50));
        assert!(!w.pairing());
        assert_eq!(w.until(), t + CONNECT_TIMEOUT);
        let p = Deadline::new(t, true);
        assert_eq!(p.until(), t + PAIR_CONNECT_TIMEOUT);
    }

    /// The race found on hardware: an auto-connect started before `agentlink pair`, and its short
    /// timeout cut (and disconnected) the pairing the window had started.
    #[tokio::test]
    async fn an_attempt_is_not_cut_by_a_window_that_opens_under_it() {
        use std::sync::atomic::{AtomicU8, Ordering};
        let ms = Duration::from_millis;
        // 0: no window, 1: open, 2: abandoned
        let state = Arc::new(AtomicU8::new(0));
        let window = {
            let state = Arc::clone(&state);
            move || {
                let v = state.load(Ordering::SeqCst);
                (v == 1, v == 2)
            }
        };
        let slow = |d| async move {
            tokio::time::sleep(d).await;
            "linked"
        };
        let (tx, rx) = tokio::sync::watch::channel(0u64);
        let tx = Arc::new(tx);
        let open_at = |d, v| {
            let (state, tx) = (Arc::clone(&state), Arc::clone(&tx));
            tokio::spawn(async move {
                tokio::time::sleep(d).await;
                state.store(v, Ordering::SeqCst);
                tx.send_modify(|n| *n += 1);
            })
        };

        // no window: the short timeout ends it
        let w = Deadline::with(Instant::now(), false, ms(150), ms(3000));
        let got = run_attempt(slow(ms(600)), w, window.clone(), rx.clone()).await;
        assert_eq!(got, (None, false));

        // a window opens 50 ms in: the attempt runs on to its end, in pair mode
        let opened = open_at(ms(50), 1);
        let w = Deadline::with(Instant::now(), false, ms(150), ms(3000));
        let got = run_attempt(slow(ms(600)), w, window.clone(), rx.clone()).await;
        assert_eq!(got, (Some("linked"), true));
        opened.await.unwrap();

        // the window opened before the attempt watched `relink`: seen when the short timeout comes
        state.store(1, Ordering::SeqCst);
        let w = Deadline::with(Instant::now(), false, ms(150), ms(3000));
        let got = run_attempt(slow(ms(400)), w, window.clone(), rx.clone()).await;
        assert_eq!(got, (Some("linked"), true));

        // abandoned by its CLI: the short timeout is back
        state.store(0, Ordering::SeqCst);
        let opened = open_at(ms(30), 1);
        let gone = open_at(ms(300), 2);
        let started = Instant::now();
        let w = Deadline::with(started, false, ms(150), ms(3000));
        let got = run_attempt(slow(ms(2000)), w, window, rx).await;
        assert_eq!(got, (None, false));
        assert!(started.elapsed() < ms(1500), "{:?}", started.elapsed());
        opened.await.unwrap();
        gone.await.unwrap();
    }

    /// Found on hardware: the device drops an unbonded link 0.3 s in, the connect then waits out its
    /// timeout, and the link is down by then. Only its link coming up during the try tells that
    /// from a device out of range.
    #[test]
    fn a_link_that_came_up_during_a_try_is_told_apart() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let mut ups = Ups::default();
        assert!(!ups.since("reader", t), "never up: out of range");
        ups.note("reader".into(), t + s(1));
        assert!(ups.since("reader", t), "up 1 s into the try");
        assert!(!ups.since("reader", t + s(20)), "up during an earlier try");
        assert!(!ups.since("watch", t));
    }

    #[test]
    fn misses_like_a_lost_bond_hold_a_device_off() {
        let t = Instant::now();
        let mut s = Strikes::default();
        assert!(!s.add("watch", t));
        assert!(!s.add("watch", t));
        assert!(!s.holds("watch", t));
        assert!(s.add("watch", t), "the third miss in a row holds it off");
        assert!(s.holds("watch", t + (AUTH_COOLDOWN / 2)));
        assert!(!s.holds("reader", t));
        // one try after the hold; a further miss holds it again at once
        let later = t + AUTH_COOLDOWN;
        assert!(!s.holds("watch", later));
        assert!(s.add("watch", later));
        assert!(s.holds("watch", later));
        // a hello clears the count
        s.clear("watch");
        assert!(!s.holds("watch", later));
        assert!(!s.add("watch", later));
    }

    #[test]
    fn a_connect_that_never_reached_the_device_is_no_strike() {
        // BlueZ, the reader reset while linked: the PC's own connect attempts abort
        for msg in [
            "connect: le-connection-abort-by-local",
            "connect: Software caused connection abort (le-connection-abort-by-local)",
            "connect: Page Timeout",
            "connect: Connection Timeout",
            "connect: Not connected",
        ] {
            assert_eq!(miss(Stage::Connect, msg), Miss::Retry, "{msg}");
        }
        assert_eq!(
            miss(Stage::Discover, "discover services: Not connected"),
            Miss::Retry,
            "dropped before GATT was reached"
        );
    }

    #[test]
    fn an_auth_failure_counts_against_the_bond() {
        for stage in [Stage::Connect, Stage::Discover, Stage::Subscribe] {
            assert_eq!(
                miss(stage, "subscribe tx: Insufficient Authentication"),
                Miss::Auth
            );
            assert_eq!(
                miss(
                    stage,
                    "connect: Operation failed with ATT error: insufficient encryption"
                ),
                Miss::Auth
            );
        }
    }

    #[test]
    fn no_hello_on_a_link_that_came_up_is_a_strike() {
        // connected and discovered, then the device hung up instead of saying hello
        assert_eq!(
            miss(Stage::Subscribe, "subscribe tx: Not connected"),
            Miss::Strike
        );
        assert_eq!(
            miss(Stage::Subscribe, "notifications: timed out"),
            Miss::Strike
        );
        assert!(Stage::Connect < Stage::Discover && Stage::Discover < Stage::Subscribe);
    }

    #[test]
    fn three_aborts_never_hold_a_reader_off() {
        // the hardware run: three aborted connects in a row after a reset
        let t = Instant::now();
        let mut s = Strikes::default();
        for _ in 0..3 {
            if miss(Stage::Connect, "connect: le-connection-abort-by-local") == Miss::Strike {
                s.add("reader", t);
            }
        }
        assert!(!s.holds("reader", t));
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

    #[tokio::test(start_paused = true)]
    async fn a_write_the_link_never_takes_fails_without_a_fallback() {
        let (_alive_tx, alive) = tokio::sync::watch::channel(());
        let frame = vec![1u8; 600];
        let mut calls = 0;
        let e = send_frame(&frame, 244, true, |_| {
            calls += 1;
            guarded(std::future::pending(), WRITE_TIMEOUT, alive.clone())
        })
        .await
        .unwrap_err();
        assert_eq!(
            e.downcast_ref::<Stalled>(),
            Some(&Stalled::Timeout(WRITE_TIMEOUT))
        );
        assert_eq!(calls, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_blocked_write_ends_when_the_reader_sees_the_link_lost() {
        let (alive_tx, alive) = tokio::sync::watch::channel(());
        let start = tokio::time::Instant::now();
        let write = guarded(std::future::pending(), WRITE_TIMEOUT, alive);
        tokio::spawn(async move {
            tokio::time::sleep(LIVENESS_POLL).await;
            drop(alive_tx);
        });
        let e = write.await.unwrap_err();
        assert_eq!(e.downcast_ref::<Stalled>(), Some(&Stalled::Lost));
        assert!(start.elapsed() < WRITE_TIMEOUT);
        // and a link already lost fails the next write at once
        let (gone_tx, gone) = tokio::sync::watch::channel(());
        drop(gone_tx);
        let e = guarded(async { Ok(()) }, WRITE_TIMEOUT, gone)
            .await
            .unwrap_err();
        assert_eq!(e.downcast_ref::<Stalled>(), Some(&Stalled::Lost));
    }
}
