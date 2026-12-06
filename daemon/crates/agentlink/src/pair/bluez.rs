//! `BlueZ` over the system D-Bus for `agentlink pair` on Linux: the adapter, the device's `Device1`,
//! and an `Agent1` (capability `KeyboardOnly`) that asks the terminal for the passkey while
//! `Pair()` runs. Uses the `dbus` crate btleplug already links, so there is one D-Bus stack.

use super::bond::{agent, settled, Keypad, PairError, Stack, StackError};
use super::Found;
use anyhow::{Context, Result};
use dbus::arg::{prop_cast, PropMap, RefArg};
use dbus::blocking::stdintf::org_freedesktop_dbus::{ObjectManager, Properties};
use dbus::blocking::Connection;
use dbus::channel::{MatchingReceiver, Sender};
use dbus::message::MatchRule;
use dbus::strings::ErrorName;
use dbus::{Message, Path};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const AGENT: &str = "org.bluez.Agent1";
const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
const AGENT_PATH: &str = "/org/agentlink/pair";
/// The agentlink GATT service (protocol/transport/ble.md, agentlink-core `SERVICE_UUID`).
const SERVICE: &str = "a9e1f000-7c3b-4d52-9e18-b06a35c4d2f1";
/// The names agentlinkd links to without the service in the advertisement (`NAME_PREFIXES`).
const NAME_PREFIXES: [&str; 2] = ["AgentLink-", "CrossPoint-"];
const CALL: Duration = Duration::from_secs(10);
/// `Pair()` covers the connection, the user reading and typing six digits, and the key exchange.
#[expect(
    clippy::duration_suboptimal_units,
    reason = "Duration::from_mins needs Rust 1.91, the MSRV is 1.88"
)]
const PAIR_TIMEOUT: Duration = Duration::from_secs(120);
/// A device removed for a re-pair must be seen advertising again before it can be paired.
const REFIND: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(500);

type Objects = HashMap<Path<'static>, HashMap<String, PropMap>>;

/// A connection to `BlueZ`.
pub(crate) struct Bluez {
    conn: Connection,
}

impl std::fmt::Debug for Bluez {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bluez")
    }
}

fn text(e: &dbus::Error) -> String {
    e.message().or(e.name()).unwrap_or("D-Bus error").to_owned()
}

fn stack_error(e: &dbus::Error) -> StackError {
    match e.name() {
        Some(
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner",
        ) => StackError::NoService,
        _ => StackError::Other(text(e)),
    }
}

/// What a failed `Pair()` means; `None` when another pairing of the device is already running
/// (the device's own Security Request, answered by our agent too), which we wait out.
fn pair_error(name: Option<&str>, message: &str) -> Option<PairError> {
    let lower = message.to_ascii_lowercase();
    Some(match name.unwrap_or("") {
        "org.bluez.Error.InProgress" => return None,
        "org.bluez.Error.Busy" => PairError::Busy,
        "org.bluez.Error.Failed" if lower.contains("busy") || lower.contains("in progress") => {
            PairError::Busy
        }
        "org.bluez.Error.AuthenticationFailed" => PairError::WrongPasskey,
        "org.bluez.Error.AuthenticationCanceled" | "org.bluez.Error.AuthenticationRejected" => {
            PairError::Cancelled
        }
        "org.bluez.Error.AuthenticationTimeout" | "org.freedesktop.DBus.Error.NoReply" => {
            PairError::Timeout
        }
        "org.bluez.Error.ConnectionAttemptFailed" => PairError::Failed(format!(
            "could not connect to the device ({message}): is it awake and near?"
        )),
        _ => PairError::Failed(message.to_owned()),
    })
}

fn string(props: &PropMap, key: &str) -> Option<String> {
    props.get(key).and_then(|v| v.0.as_str()).map(str::to_owned)
}

/// The device a `Device1`'s properties describe, if it is an agentlink device, and whether it is
/// paired.
fn device_of(props: &PropMap) -> Option<(Found, bool)> {
    let addr = string(props, "Address")?;
    let name = string(props, "Name")
        .or_else(|| string(props, "Alias"))
        .unwrap_or_default();
    let serves = props
        .get("UUIDs")
        .and_then(|v| v.0.as_iter())
        .is_some_and(|mut it| {
            it.any(|u| u.as_str().is_some_and(|u| u.eq_ignore_ascii_case(SERVICE)))
        });
    if !serves && !NAME_PREFIXES.iter().any(|p| name.starts_with(p)) {
        return None;
    }
    let paired = prop_cast::<bool>(props, "Paired").copied().unwrap_or(false);
    Some((Found { name, addr }, paired))
}

impl Bluez {
    /// Connects to the system bus.
    ///
    /// # Errors
    /// When there is no system D-Bus.
    pub(crate) fn connect() -> Result<Self, StackError> {
        Connection::new_system()
            .map(|conn| Self { conn })
            .map_err(|e| StackError::NoBus(text(&e)))
    }

    fn objects(&self) -> Result<Objects, StackError> {
        self.conn
            .with_proxy(BLUEZ, "/", CALL)
            .get_managed_objects()
            .map_err(|e| stack_error(&e))
    }

    /// The first adapter and whether it is powered.
    fn adapter(&self) -> Result<(Path<'static>, bool), StackError> {
        let objects = self.objects()?;
        let mut adapters: Vec<(&Path<'static>, &PropMap)> = objects
            .iter()
            .filter_map(|(p, ifs)| ifs.get(ADAPTER).map(|a| (p, a)))
            .collect();
        adapters.sort_by(|a, b| a.0.cmp(b.0));
        let (path, props) = adapters.first().ok_or(StackError::NoAdapter)?;
        let powered = prop_cast::<bool>(props, "Powered")
            .copied()
            .unwrap_or(false);
        Ok(((*path).clone(), powered))
    }

    fn known(&self) -> Result<Vec<(Path<'static>, Found, bool)>> {
        let objects = self.objects()?;
        let mut v: Vec<_> = objects
            .into_iter()
            .filter_map(|(p, ifs)| {
                let (w, paired) = device_of(ifs.get(DEVICE)?)?;
                Some((p, w, paired))
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(v)
    }

    fn device(&self, addr: &str) -> Result<Option<Path<'static>>> {
        Ok(self
            .known()?
            .into_iter()
            .find(|(_, w, _)| w.addr.eq_ignore_ascii_case(addr))
            .map(|(p, _, _)| p))
    }

    /// Runs a discovery until `done` or `wait` passes. `BlueZ` shares discovery between its clients,
    /// so this adds to agentlinkd's scan rather than fighting it.
    fn search(&self, wait: Duration, done: impl Fn(&Self) -> bool) -> Result<()> {
        let (adapter, _) = self.adapter()?;
        let proxy = self.conn.with_proxy(BLUEZ, adapter, CALL);
        let started: Result<(), dbus::Error> = proxy.method_call(ADAPTER, "StartDiscovery", ());
        if let Err(e) = &started {
            // InProgress: someone (agentlinkd) is discovering already, which is all we need
            if e.name() != Some("org.bluez.Error.InProgress") {
                return Err(anyhow::anyhow!("starting a Bluetooth search: {}", text(e)));
            }
        }
        let start = Instant::now();
        while start.elapsed() < wait && !done(self) {
            std::thread::sleep(POLL);
        }
        if started.is_ok() {
            // best effort: BlueZ also stops our discovery when this connection closes
            let _: Result<(), dbus::Error> = proxy.method_call(ADAPTER, "StopDiscovery", ());
        }
        Ok(())
    }

    fn device_or_search(&self, addr: &str) -> Result<Path<'static>> {
        if let Some(p) = self.device(addr)? {
            return Ok(p);
        }
        self.search(REFIND, |b| b.device(addr).ok().flatten().is_some())?;
        self.device(addr)?.with_context(|| {
            format!("the device at {addr} is not advertising (wake it, keep it near)")
        })
    }

    /// Waits out another pairing of the device: done when it is paired, [`PairError::Busy`] when
    /// its link is down at two polls in a row while it is not (that pairing ended without a bond).
    fn wait_paired(&self, path: &Path<'static>) -> Result<(), PairError> {
        let proxy = self.conn.with_proxy(BLUEZ, path.clone(), CALL);
        let start = Instant::now();
        let mut down = 0;
        while start.elapsed() < PAIR_TIMEOUT {
            if proxy.get::<bool>(DEVICE, "Paired").unwrap_or(false) {
                return Ok(());
            }
            if proxy.get::<bool>(DEVICE, "Connected").ok() == Some(false) {
                down += 1;
                if down >= 2 {
                    return Err(PairError::Busy);
                }
            } else {
                down = 0;
            }
            std::thread::sleep(POLL);
        }
        Err(PairError::Timeout)
    }
}

impl Stack for Bluez {
    fn ready(&mut self) -> Result<(), StackError> {
        match self.adapter()? {
            (_, true) => Ok(()),
            (_, false) => Err(StackError::Off),
        }
    }

    fn power_on(&mut self) -> Result<()> {
        let (adapter, _) = self.adapter()?;
        self.conn
            .with_proxy(BLUEZ, adapter, CALL)
            .set(ADAPTER, "Powered", true)
            .map_err(|e| {
                anyhow::anyhow!(
                    "cannot turn Bluetooth on ({}); if it is blocked: rfkill unblock bluetooth",
                    text(&e)
                )
            })?;
        Ok(())
    }

    fn devices(&mut self, search: Duration) -> Result<Vec<Found>> {
        let has_any = |b: &Self| b.known().is_ok_and(|v| !v.is_empty());
        if !has_any(self) && !search.is_zero() {
            self.search(search, has_any)?;
        }
        Ok(self.known()?.into_iter().map(|(_, w, _)| w).collect())
    }

    fn paired(&mut self, addr: &str) -> Result<bool> {
        Ok(self
            .known()?
            .iter()
            .any(|(_, w, paired)| *paired && w.addr.eq_ignore_ascii_case(addr)))
    }

    fn remove(&mut self, addr: &str) -> Result<()> {
        let Some(path) = self.device(addr)? else {
            return Ok(());
        };
        // The device's adapter is its parent object (/org/bluez/hci0/dev_… → /org/bluez/hci0).
        let adapter = path
            .rsplit_once('/')
            .map(|(a, _)| a.to_owned())
            .context("odd BlueZ device path")?;
        let adapter = Path::new(adapter).map_err(|e| anyhow::anyhow!("{e}"))?;
        let r: Result<(), dbus::Error> = self.conn.with_proxy(BLUEZ, adapter, CALL).method_call(
            ADAPTER,
            "RemoveDevice",
            (path,),
        );
        r.map_err(|e| anyhow::anyhow!("removing the bond: {}", text(&e)))
    }

    fn pair(&mut self, addr: &str, keypad: Box<dyn Keypad>) -> Result<(), PairError> {
        let path = self
            .device_or_search(addr)
            .map_err(|e| PairError::Failed(format!("{e:#}")))?;
        let agent = Agent::start(keypad).map_err(|e| PairError::Failed(format!("{e:#}")))?;
        let r: Result<(), dbus::Error> = self
            .conn
            .with_proxy(BLUEZ, path.clone(), PAIR_TIMEOUT)
            .method_call(DEVICE, "Pair", ());
        let out = match r {
            Ok(()) => Ok(()),
            Err(e) if e.name() == Some("org.bluez.Error.AlreadyExists") => Ok(()),
            Err(e) => match pair_error(e.name(), &text(&e)) {
                None => self.wait_paired(&path),
                Some(err) => Err(err),
            },
        };
        drop(agent);
        out
    }

    fn trust(&mut self, addr: &str) -> Result<()> {
        let path = self
            .device(addr)?
            .with_context(|| format!("BlueZ no longer lists {addr}"))?;
        self.conn
            .with_proxy(BLUEZ, path, CALL)
            .set(DEVICE, "Trusted", true)
            .map_err(|e| anyhow::anyhow!("marking the device trusted: {}", text(&e)))
    }

    fn settle(&mut self, addr: &str) {
        let path = self.device(addr).ok().flatten();
        let start = Instant::now();
        loop {
            // unknown when BlueZ no longer lists the device or will not say
            let connected = path.as_ref().and_then(|p| {
                self.conn
                    .with_proxy(BLUEZ, p.clone(), CALL)
                    .get::<bool>(DEVICE, "Connected")
                    .ok()
            });
            if settled(start.elapsed(), connected) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// `agentlink devices forget`: removes the bond with `addr`; `false` when there was none.
///
/// # Errors
/// When `BlueZ` cannot be asked or refuses.
pub(crate) fn unbond(stack: &mut Bluez, addr: &str) -> Result<bool> {
    if !stack.paired(addr)? {
        return Ok(false);
    }
    stack.remove(addr)?;
    Ok(true)
}

/// Our `Agent1`, served on its own connection and thread while `Pair()` blocks the main one.
/// Dropping it unregisters it; `BlueZ` also drops an agent whose connection closes.
struct Agent {
    stop: Arc<AtomicBool>,
    done: mpsc::Receiver<()>,
}

impl std::fmt::Debug for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Agent")
    }
}

impl Agent {
    fn start(mut keypad: Box<dyn Keypad>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let (done_tx, done) = mpsc::channel();
        let stopping = Arc::clone(&stop);
        std::thread::spawn(move || {
            let conn = match Connection::new_system() {
                Ok(c) => c,
                Err(e) => {
                    let _ = ready_tx.send(Err(text(&e))); // the caller may have given up
                    return;
                }
            };
            conn.start_receive(
                MatchRule::new_method_call(),
                Box::new(move |msg, c| {
                    if let Some(reply) = reply(&msg, &mut *keypad) {
                        let _ = c.send(reply); // best effort: BlueZ times the request out
                    }
                    true
                }),
            );
            let manager = conn.with_proxy(BLUEZ, "/org/bluez", CALL);
            let path = Path::from(AGENT_PATH);
            let r: Result<(), dbus::Error> = manager.method_call(
                AGENT_MANAGER,
                "RegisterAgent",
                (path.clone(), "KeyboardOnly"),
            );
            if let Err(e) = r {
                let _ = ready_tx.send(Err(format!("registering the pairing agent: {}", text(&e))));
                return;
            }
            // Default agent too, so the device's own Security Request reaches us rather than a
            // desktop agent; BlueZ restores the previous default when we unregister.
            let _: Result<(), dbus::Error> =
                manager.method_call(AGENT_MANAGER, "RequestDefaultAgent", (path.clone(),));
            let _ = ready_tx.send(Ok(()));
            while !stopping.load(Ordering::Relaxed) {
                if conn.process(POLL).is_err() {
                    break;
                }
            }
            let _: Result<(), dbus::Error> =
                manager.method_call(AGENT_MANAGER, "UnregisterAgent", (path,));
            let _ = done_tx.send(());
        });
        match ready_rx.recv_timeout(CALL) {
            Ok(Ok(())) => Ok(Self { stop, done }),
            Ok(Err(e)) => Err(anyhow::anyhow!(e)),
            Err(_) => Err(anyhow::anyhow!("the pairing agent did not start")),
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Not a join: the thread may still wait on a passkey nobody types; exiting closes its
        // connection and BlueZ drops the agent then.
        let _ = self.done.recv_timeout(Duration::from_secs(2));
    }
}

/// The reply to a method call on the agent's connection.
fn reply(msg: &Message, keypad: &mut dyn Keypad) -> Option<Message> {
    let error = |name: &'static str, text: &'static std::ffi::CStr| {
        ErrorName::new(name).ok().map(|n| msg.error(&n, text))
    };
    let ours = msg.path().is_some_and(|p| &*p == AGENT_PATH)
        && msg.interface().is_some_and(|i| &*i == AGENT);
    let method = msg.member().map(|m| m.to_string()).unwrap_or_default();
    let device = msg
        .get1::<Path>()
        .map(|p| p.to_string())
        .unwrap_or_default();
    let answer = if ours {
        agent::answer(&method, &device, keypad)
    } else {
        None
    };
    match answer {
        Some(agent::Answer::Passkey(k)) => Some(msg.method_return().append1(k)),
        Some(agent::Answer::Done) => Some(msg.method_return()),
        Some(agent::Answer::Rejected) => {
            error("org.bluez.Error.Rejected", c"not a passkey pairing")
        }
        Some(agent::Answer::Canceled) => error("org.bluez.Error.Canceled", c"no passkey typed"),
        None => error(
            "org.freedesktop.DBus.Error.UnknownMethod",
            c"agentlink's pairing agent has no such method",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbus::arg::Variant;

    fn props(pairs: Vec<(&str, Box<dyn RefArg>)>) -> PropMap {
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), Variant(v)))
            .collect()
    }

    #[test]
    fn devices_are_ours_by_service_or_name() {
        let by_uuid = props(vec![
            ("Address", Box::new("AA:BB:CC:DD:3F:2A".to_owned())),
            ("Alias", Box::new("AgentLink-3F2A".to_owned())),
            ("UUIDs", Box::new(vec![SERVICE.to_uppercase()])),
            ("Paired", Box::new(true)),
        ]);
        assert_eq!(
            device_of(&by_uuid),
            Some((
                Found {
                    name: "AgentLink-3F2A".into(),
                    addr: "AA:BB:CC:DD:3F:2A".into()
                },
                true
            ))
        );
        let by_name = props(vec![
            ("Address", Box::new("AA:BB:CC:DD:00:01".to_owned())),
            ("Name", Box::new("AgentLink-0001".to_owned())),
        ]);
        assert_eq!(device_of(&by_name).map(|(_, p)| p), Some(false));
        let reader = props(vec![
            ("Address", Box::new("AA:BB:CC:DD:00:02".to_owned())),
            ("Name", Box::new("CrossPoint-00A2".to_owned())),
        ]);
        assert_eq!(
            device_of(&reader).map(|(f, _)| f.name),
            Some("CrossPoint-00A2".into())
        );
        let headphones = props(vec![
            ("Address", Box::new("11:22:33:44:55:66".to_owned())),
            ("Name", Box::new("Headphones".to_owned())),
            (
                "UUIDs",
                Box::new(vec!["0000110b-0000-1000-8000-00805f9b34fb".to_owned()]),
            ),
        ]);
        assert_eq!(device_of(&headphones), None);
        assert_eq!(device_of(&props(vec![])), None);
    }

    #[test]
    fn pair_errors_in_plain_words() {
        let e = |n| pair_error(Some(n), "m");
        assert_eq!(
            e("org.bluez.Error.AuthenticationFailed"),
            Some(PairError::WrongPasskey)
        );
        assert_eq!(
            e("org.bluez.Error.AuthenticationCanceled"),
            Some(PairError::Cancelled)
        );
        assert_eq!(
            e("org.bluez.Error.AuthenticationTimeout"),
            Some(PairError::Timeout)
        );
        assert_eq!(
            e("org.freedesktop.DBus.Error.NoReply"),
            Some(PairError::Timeout)
        );
        assert_eq!(e("org.bluez.Error.InProgress"), None);
        assert_eq!(e("org.bluez.Error.Busy"), Some(PairError::Busy));
        assert_eq!(
            pair_error(Some("org.bluez.Error.Failed"), "Device or resource busy"),
            Some(PairError::Busy)
        );
        assert_eq!(
            pair_error(
                Some("org.bluez.Error.Failed"),
                "Operation already in progress"
            ),
            Some(PairError::Busy)
        );
        assert_eq!(
            pair_error(Some("org.bluez.Error.Failed"), "boom"),
            Some(PairError::Failed("boom".into()))
        );
        assert!(matches!(
            e("org.bluez.Error.ConnectionAttemptFailed"),
            Some(PairError::Failed(m)) if m.contains("awake")
        ));
        assert_eq!(
            pair_error(None, "odd"),
            Some(PairError::Failed("odd".into()))
        );
    }

    #[test]
    fn bluez_missing_is_named() {
        let e =
            dbus::Error::new_custom("org.freedesktop.DBus.Error.ServiceUnknown", "no org.bluez");
        assert_eq!(stack_error(&e), StackError::NoService);
        let e = dbus::Error::new_custom("org.bluez.Error.Failed", "boom");
        assert_eq!(stack_error(&e), StackError::Other("boom".into()));
    }

    struct Fixed(u32);

    impl Keypad for Fixed {
        fn passkey(&mut self, _device: &str) -> Option<u32> {
            Some(self.0)
        }
    }

    #[test]
    fn agent_replies_on_the_wire() {
        // as received: a reply needs the call's serial
        let call = |method: &str| {
            let mut m = Message::new_method_call(BLUEZ, AGENT_PATH, AGENT, method)
                .unwrap()
                .append1(Path::from("/org/bluez/hci0/dev_AA_BB_CC_DD_3F_2A"));
            m.set_serial(7);
            m
        };
        let r = reply(&call("RequestPasskey"), &mut Fixed(12_345)).unwrap();
        assert_eq!(r.msg_type(), dbus::MessageType::MethodReturn);
        assert_eq!(r.get1::<u32>(), Some(12_345));
        let r = reply(&call("RequestConfirmation"), &mut Fixed(0)).unwrap();
        assert_eq!(r.msg_type(), dbus::MessageType::Error);
        let mut other =
            Message::new_method_call(BLUEZ, "/elsewhere", AGENT, "RequestPasskey").unwrap();
        other.set_serial(8);
        let r = reply(&other, &mut Fixed(1)).unwrap();
        assert_eq!(r.msg_type(), dbus::MessageType::Error);
    }
}
