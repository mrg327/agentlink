//! A tiny device module on core's public API, with a fake transport: what a device of your own
//! needs (docs/design/SPLIT.md §3.2). It refuses devices it does not know, takes one message type
//! for itself, edits what goes out, answers a control request and adds a status key.

#![expect(clippy::unwrap_used, reason = "a test: a failure is a panic")]

use agentlink_core::{Admit, Core, Ctl, Device, DeviceModule, Link, LinkInfo, Transport};
use agentlink_proto::{Envelope, Hello, Message, Power, Version};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// The example device: serves firmware it knows, counts the power reports it takes.
#[derive(Default)]
struct Gadget {
    reports: AtomicU64,
}

impl DeviceModule for Gadget {
    fn name(&self) -> &'static str {
        "gadget"
    }

    fn admit(&self, _link: &LinkInfo, hello: &Hello) -> Admit {
        if hello.dev.fw == "evil" {
            Admit::Refuse
        } else {
            Admit::Serve
        }
    }

    fn on_message(&self, _dev: &Device<'_>, msg: Message) -> Option<Message> {
        match msg {
            Message::Power(_) => {
                self.reports.fetch_add(1, Ordering::Relaxed);
                None
            }
            m => Some(m),
        }
    }

    fn outbound(&self, msg: &mut Message) {
        if let Message::Welcome(w) = msg {
            w.replies = Some(vec!["ok".into()]); // the only reply this gadget can show
        }
    }

    fn ctl(&self, name: &str, _req: &Value) -> Option<Ctl> {
        (name == "gadget")
            .then(|| Ctl::Reply(json!({"reports": self.reports.load(Ordering::Relaxed)})))
    }

    fn status(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("gadget".into(), json!(self.reports.load(Ordering::Relaxed)));
        m
    }
}

/// A link made of two channels: the test plays the device on the other end.
struct ChanLink {
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    tx: mpsc::UnboundedSender<Vec<u8>>,
}

#[async_trait]
impl Link for ChanLink {
    fn peer(&self) -> String {
        "fake".into()
    }
    async fn send(&mut self, frame: Vec<u8>) -> Result<()> {
        let _ = self.tx.send(frame);
        Ok(())
    }
    async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        Ok(self.rx.recv().await)
    }
}

/// A transport whose links the test opens.
struct FakeTransport(mpsc::UnboundedReceiver<ChanLink>);

#[async_trait]
impl Transport for FakeTransport {
    fn name(&self) -> &'static str {
        "fake"
    }
    async fn accept(&mut self) -> Result<Box<dyn Link>> {
        match self.0.recv().await {
            Some(l) => Ok(Box::new(l)),
            None => anyhow::bail!("closed"),
        }
    }
}

struct Dev {
    to: mpsc::UnboundedSender<Vec<u8>>,
    from: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Dev {
    fn send(&self, id: u64, msg: Message) {
        self.to
            .send(Envelope::new(id, msg).to_bytes().unwrap())
            .unwrap();
    }
    async fn next(&mut self, wait: Duration) -> Option<Message> {
        match tokio::time::timeout(wait, self.from.recv()).await {
            Ok(Some(b)) => Some(Envelope::from_bytes(&b).unwrap().msg),
            _ => None,
        }
    }
}

fn hello(fw: &str) -> Message {
    let p = format!(
        "{}/../../../protocol/vectors/base/hello_sim.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let v: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
    let mut env =
        Envelope::from_bytes(&hex::decode(v["cbor_hex"].as_str().unwrap()).unwrap()).unwrap();
    let Message::Hello(h) = &mut env.msg else {
        panic!("a hello vector")
    };
    h.dev.fw = fw.into();
    h.proto = Version(0, 19);
    env.msg
}

/// Core with the gadget, its transport's links served the way `Core::run` serves them.
fn start(gadget: &Arc<Gadget>) -> (Core, mpsc::UnboundedSender<ChanLink>) {
    let core = Core::untraced();
    core.add(Arc::clone(gadget) as Arc<dyn DeviceModule>);
    let (links, rx) = mpsc::unbounded_channel();
    let mut transport = FakeTransport(rx);
    let c = core.clone();
    tokio::spawn(async move {
        while let Ok(link) = transport.accept().await {
            let c = c.clone();
            let name = transport.name();
            tokio::spawn(async move { c.serve(link, name).await });
        }
    });
    (core, links)
}

fn open(links: &mpsc::UnboundedSender<ChanLink>) -> Dev {
    let (to, rx) = mpsc::unbounded_channel();
    let (tx, from) = mpsc::unbounded_channel();
    links.send(ChanLink { rx, tx }).unwrap();
    Dev { to, from }
}

#[tokio::test]
async fn a_device_module_admits_takes_its_messages_and_edits_what_goes_out() {
    let gadget = Arc::new(Gadget::default());
    let (_core, links) = start(&gadget);

    // refused: nothing at all reaches the link
    let mut evil = open(&links);
    evil.send(1, hello("evil"));
    let got = evil.next(Duration::from_millis(200)).await;
    assert!(got.is_none(), "{got:?}");

    // served: the welcome as the gadget edits it, then the snapshot
    let mut d = open(&links);
    d.send(1, hello("1.0.0"));
    let Some(Message::Welcome(w)) = d.next(Duration::from_secs(5)).await else {
        panic!("a welcome")
    };
    assert_eq!(w.replies, Some(vec!["ok".to_owned()]));
    assert!(matches!(
        d.next(Duration::from_secs(5)).await,
        Some(Message::Snapshot(_))
    ));

    // a power report is the gadget's: core never sees it
    let report = Power {
        mv: 3900,
        mvf: 3900,
        vin: 0,
        chg: false,
        usb: false,
        pct: 60,
        on: 0,
        dim: 0,
        off: 0,
        deep: 0,
        lk: 0,
        ble: 0,
        itvl: 0,
        seq: 0,
        nd: 0,
    };
    d.send(2, Message::Power(report));
    for _ in 0..100 {
        if gadget.reports.load(Ordering::Relaxed) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(gadget.reports.load(Ordering::Relaxed), 1);
    let Some(Ctl::Reply(r)) = gadget.ctl("gadget", &json!({"ctl": "gadget"})) else {
        panic!("a reply")
    };
    assert_eq!(r, json!({"reports": 1}));
}

/// `agentlink status` keeps its keys in order, with each module's after `devices`.
#[tokio::test(flavor = "multi_thread")]
async fn a_module_adds_its_status_keys_after_the_devices() {
    let gadget = Arc::new(Gadget::default());
    let (core, _links) = start(&gadget);
    let st = core.status();
    let keys: Vec<&str> = st.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "ok",
            "version",
            "pid",
            "uptime_s",
            "host",
            "devices",
            "gadget",
            "sessions",
            "remotes",
            "attaches",
            "presence",
            "notify",
            "keep_awake"
        ]
    );
}
