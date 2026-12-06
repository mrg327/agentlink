//! The module on a real core: a fake device says hello through `Core::serve` and through the
//! transport, as `Core::run` would accept it.

use super::*;
use agentlink_core::Core;
use agentlink_proto::{Envelope, Message};
use std::path::PathBuf;
use std::time::Duration;

/// A host with a scratch home that records nothing.
struct NullHost;

impl Host for NullHost {
    fn home(&self) -> PathBuf {
        std::env::temp_dir()
    }
    fn audit(&self, _kind: &str, _sid: Option<u64>, _rid: Option<u64>, _msg: Value) {}
    fn note(&self, _src: &str, _kind: &str, _msg: Value) {}
    fn pending(&self) -> usize {
        0
    }
}

/// The simulator's hello from core's base vectors, with its uid replaced. In your repository the
/// vectors are in your pinned core checkout (`core/protocol/vectors/base/`).
fn hello(uid: [u8; 8]) -> Vec<u8> {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../protocol/vectors/base/hello_sim.json"
    );
    let v: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
    let bytes: Vec<u8> = (0..v["cbor_hex"].as_str().unwrap().len() / 2)
        .map(|i| {
            u8::from_str_radix(&v["cbor_hex"].as_str().unwrap()[2 * i..2 * i + 2], 16).unwrap()
        })
        .collect();
    let mut env = Envelope::from_bytes(&bytes).unwrap();
    if let Message::Hello(h) = &mut env.msg {
        h.dev.uid = uid;
    }
    env.to_bytes().unwrap()
}

async fn next(dev: &mut fake::FakeDevice) -> Option<Message> {
    let frame = tokio::time::timeout(Duration::from_millis(500), dev.rx.recv()).await;
    frame
        .ok()
        .flatten()
        .map(|b| Envelope::from_bytes(&b).unwrap().msg)
}

fn core_with_template() -> (Core, Arc<Template>, fake::Plug) {
    let core = Core::untraced();
    let (module, plug) = Template::new(Arc::new(NullHost));
    let module = Arc::new(module);
    core.add(Arc::clone(&module) as Arc<dyn DeviceModule>);
    (core, module, plug)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_on_the_fake_transport_is_welcomed_and_counted() {
    let (core, module, _plug) = core_with_template();
    let (link, mut dev) = fake::FakeLink::pair();
    let serving = core.clone();
    tokio::spawn(async move { serving.serve(Box::new(link), fake::NAME).await });
    dev.tx.send(hello([1, 2, 3, 4, 5, 6, 7, 8])).unwrap();
    assert!(matches!(next(&mut dev).await, Some(Message::Welcome(_))));
    assert!(matches!(next(&mut dev).await, Some(Message::Snapshot(_))));
    for _ in 0..50 {
        if module.hellos() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(module.hellos(), 1);
    assert_eq!(core.status()["template"]["hellos"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_does_not_say_who_it_is_is_refused() {
    let (core, module, _plug) = core_with_template();
    let (link, mut dev) = fake::FakeLink::pair();
    let serving = core.clone();
    tokio::spawn(async move { serving.serve(Box::new(link), fake::NAME).await });
    dev.tx.send(hello([0; 8])).unwrap();
    assert!(
        next(&mut dev).await.is_none(),
        "a refused device gets nothing"
    );
    assert_eq!(module.hellos(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_transport_hands_core_the_plugged_in_device() {
    let (core, module, plug) = core_with_template();
    // `Core::run` asks each module for its transports once, at start; the test asks directly.
    let mut transports = module.transports();
    assert!(
        module.transports().is_empty(),
        "a transport is handed over once"
    );
    let mut dev = plug.connect().unwrap();
    let mut transport = transports.pop().unwrap();
    assert_eq!(transport.name(), fake::NAME);
    let link = transport.accept().await.unwrap();
    let serving = core.clone();
    tokio::spawn(async move { serving.serve(link, fake::NAME).await });
    dev.tx.send(hello([9; 8])).unwrap();
    assert!(matches!(next(&mut dev).await, Some(Message::Welcome(_))));
}

/// A device the template does not claim (not on its transport) never reaches its hooks: core
/// serves it on USB with the base protocol, and refuses it on a transport core does not judge.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_on_another_transport_is_cores_not_the_templates() {
    let (core, module, _plug) = core_with_template();
    let (link, mut dev) = fake::FakeLink::pair();
    let serving = core.clone();
    tokio::spawn(async move { serving.serve(Box::new(link), "usb").await });
    dev.tx.send(hello([0; 8])).unwrap(); // the template would refuse this uid
    assert!(matches!(next(&mut dev).await, Some(Message::Welcome(_))));
    assert!(matches!(next(&mut dev).await, Some(Message::Snapshot(_))));
    assert_eq!(module.hellos(), 0, "not the template's device");

    let (link, mut dev) = fake::FakeLink::pair();
    let serving = core.clone();
    tokio::spawn(async move { serving.serve(Box::new(link), "lan").await });
    dev.tx.send(hello([3; 8])).unwrap();
    assert!(next(&mut dev).await.is_none(), "core does not serve `lan`");
}

#[test]
fn the_control_request_answers() {
    let (_core, module, _plug) = core_with_template();
    let Some(Ctl::Reply(v)) = module.ctl("template", &json!({})) else {
        panic!("no reply");
    };
    assert_eq!(v["ok"], true);
    assert!(module.ctl("other", &json!({})).is_none());
}
