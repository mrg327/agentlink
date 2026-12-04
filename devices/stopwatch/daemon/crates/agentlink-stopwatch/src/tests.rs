//! The module on a real core: fake links into `Core::serve`, as a transport would open them.

use super::*;
use agentlink_core::{Core, Link};
use agentlink_proto::{
    BenchOp, Cmd, CmdOp, CmdResult, DbgBench, DbgFrames, Envelope, Feats, Power, Version,
};
use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::mpsc;

/// A host with a scratch home that records nothing.
pub(crate) struct NullHost(PathBuf);

impl NullHost {
    /// A host whose home is a fresh scratch directory named `name`.
    pub(crate) fn at(name: &str) -> Arc<dyn Host> {
        let dir = std::env::temp_dir().join(format!("al-sw-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Arc::new(NullHost(dir))
    }

    /// A host for code that never touches the home.
    pub(crate) fn arc() -> Arc<dyn Host> {
        Self::at("null")
    }
}

impl Host for NullHost {
    fn home(&self) -> PathBuf {
        self.0.clone()
    }
    fn audit(&self, _kind: &str, _sid: Option<u64>, _rid: Option<u64>, _msg: Value) {}
    fn note(&self, _src: &str, _kind: &str, _msg: Value) {}
    fn pending(&self) -> usize {
        0
    }
}

struct ChanLink {
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    tx: mpsc::UnboundedSender<Vec<u8>>,
}

#[async_trait]
impl Link for ChanLink {
    fn peer(&self) -> String {
        "test".into()
    }
    async fn send(&mut self, frame: Vec<u8>) -> Result<()> {
        let _ = self.tx.send(frame);
        Ok(())
    }
    async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        Ok(self.rx.recv().await)
    }
}

struct Dev {
    to_daemon: mpsc::UnboundedSender<Vec<u8>>,
    from_daemon: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Dev {
    async fn next(&mut self) -> Envelope {
        let b = tokio::time::timeout(Duration::from_secs(5), self.from_daemon.recv())
            .await
            .expect("timeout")
            .expect("link closed");
        Envelope::from_bytes(&b).unwrap()
    }
}

fn hello_with_minor(fw: &str, minor: u64) -> Vec<u8> {
    let p = format!(
        "{}/../../../../../protocol/vectors/base/hello_sim.json", // core's vectors
        env!("CARGO_MANIFEST_DIR")
    );
    let v: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
    let mut env =
        Envelope::from_bytes(&hex::decode(v["cbor_hex"].as_str().unwrap()).unwrap()).unwrap();
    if let Message::Hello(h) = &mut env.msg {
        h.dev.fw = fw.into();
        h.proto = Version(0, minor);
    }
    env.to_bytes().unwrap()
}

/// A core with the watch's module on it.
fn core_with(sw: &Arc<StopWatch>) -> Core {
    let core = Core::untraced();
    core.add(Arc::clone(sw) as Arc<dyn DeviceModule>);
    core
}

/// A fake watch on `transport` (peer "test").
fn spawn_link(core: &Core, transport: &'static str) -> Dev {
    let (to_daemon, rx) = mpsc::unbounded_channel();
    let (tx, from_daemon) = mpsc::unbounded_channel();
    let core = core.clone();
    tokio::spawn(async move {
        let _ = core.serve(Box::new(ChanLink { rx, tx }), transport).await;
    });
    Dev {
        to_daemon,
        from_daemon,
    }
}

/// Connects a watch speaking proto 0.`minor` and reads past the welcome and the snapshot.
async fn linked(core: &Core, minor: u64) -> Dev {
    let mut d = spawn_link(core, "test");
    d.to_daemon.send(hello_with_minor("1.0.0", minor)).unwrap();
    d.next().await; // welcome
    d.next().await; // snapshot
    d
}

/// The watch's module, with BLE links that must say hello within 50 ms.
fn quick_pairing(name: &str) -> Arc<StopWatch> {
    Arc::new(StopWatch::with_pairing(
        NullHost::at(name),
        pairing::Pairing::new(Duration::from_millis(50)),
    ))
}

async fn unpaired_after(sw: &StopWatch, ms: u64) -> Vec<Value> {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    sw.pairing.status()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ble_watch_without_a_hello_is_not_paired_until_it_says_one() {
    let sw = quick_pairing("nohello");
    let core = core_with(&sw);
    // a BLE watch that says nothing (no hello, so the trusted-watches file is never read)
    let d = spawn_link(&core, "ble");
    assert!(unpaired_after(&sw, 10).await.is_empty());
    let u = unpaired_after(&sw, 150).await;
    assert_eq!(u.len(), 1);
    assert_eq!(u[0]["why"], "no_hello");
    assert_eq!(u[0]["linked"], true);
    assert_eq!(core.status()["devices"], json!([]));
    // The same watch, paired now, links again ("test" transport: served without the trust file).
    drop(d);
    let u = unpaired_after(&sw, 50).await;
    assert_eq!(u[0]["linked"], false);
    let mut again = spawn_link(&core, "test");
    again.to_daemon.send(hello_with_minor("1.0.0", 1)).unwrap();
    assert!(matches!(again.next().await.msg, Message::Welcome(_)));
    assert!(sw.pairing.status().is_empty());
}

#[tokio::test]
async fn a_ble_watch_that_drops_before_its_hello_is_not_paired() {
    let sw = quick_pairing("dropped");
    let core = core_with(&sw);
    drop(spawn_link(&core, "ble"));
    let u = unpaired_after(&sw, 20).await;
    assert_eq!(u.len(), 1);
    assert_eq!(u[0]["why"], "dropped");
    assert_eq!(u[0]["linked"], false);
}

#[tokio::test]
async fn links_on_other_transports_are_never_flagged() {
    let sw = quick_pairing("other");
    let core = core_with(&sw);
    let _d = spawn_link(&core, "test");
    let _ = unpaired_after(&sw, 80).await;
    assert!(sw.pairing.status().is_empty());
}

#[tokio::test]
async fn power_reports_are_logged_with_the_device_and_kept_for_status() {
    let host = NullHost::at("power");
    let dir = host.home();
    let sw = Arc::new(StopWatch::new(host));
    let core = core_with(&sw);
    let d = linked(&core, 19).await;
    let p = |seq, mv| Power {
        mv,
        mvf: mv,
        vin: 0,
        chg: false,
        usb: false,
        pct: 60,
        on: 1000,
        dim: 2000,
        off: 297_000,
        deep: 0,
        lk: 300_000,
        ble: 300_000,
        itvl: 30000,
        seq,
        nd: 0,
    };
    for (seq, mv) in [(0, 3900), (1, 3890)] {
        let env = Envelope::new(10 + seq, Message::Power(p(seq, mv)));
        d.to_daemon.send(env.to_bytes().unwrap()).unwrap();
    }
    let path = dir.join("power-reports.csv");
    for _ in 0..100 {
        if std::fs::read_to_string(&path).is_ok_and(|t| t.lines().count() == 3) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert_eq!(lines[0], power::header());
    assert!(
        lines[2].contains(",0102030405060708,sim,1.0.0,test,1,3890,"),
        "{}",
        lines[2]
    );
    let st = &sw.status()["power"];
    assert_eq!(st[0]["report"]["mv"], 3890);
    assert_eq!(st[0]["transport"], "test");
    let _ = std::fs::remove_dir_all(&dir);
}

fn cmd(op: CmdOp, rid: Option<u64>, hold_ms: Option<u64>) -> Cmd {
    Cmd {
        op,
        sid: Some(1),
        rid,
        arg: None,
        hold_ms,
        rh: None,
        q: None,
        picks: None,
        aids: None,
        ptr: None,
    }
}

/// BENCH.md §4: a run holds the link (the watch sees only the script's sessions), answers the
/// watch's commands itself, brings back the timeline and gives the link back. That a real update
/// is held back meanwhile is core's part (device.rs, a held link).
#[tokio::test]
async fn a_bench_run_holds_the_link_answers_its_commands_and_gives_it_back() {
    let sw = Arc::new(StopWatch::new(NullHost::at("bench")));
    let core = core_with(&sw);
    let mut d = linked(&core, bench::BENCH_MINOR).await;
    let script = "connect\nsession 9 input bench main\n\
                  attention 77 9 approval approve,deny,focus 0 Run shell command|npm test\n\
                  mark 1\ntap 233 282\nexpect_cmd approve\n";
    let (tx, mut out) = mpsc::unbounded_channel();
    let runner = Arc::clone(&sw.bench);
    let run = tokio::spawn(async move {
        let req = bench::Request {
            name: "approve".into(),
            script: script.into(),
            human: None,
            device: None,
        };
        runner.run(req, 0, tx).await;
    });
    let Message::Snapshot(s) = d.next().await.msg else {
        panic!("an emptied list first")
    };
    assert!(s.sessions.is_empty());
    assert!(matches!(
        d.next().await.msg,
        Message::DbgBench(DbgBench {
            op: BenchOp::Start,
            ..
        })
    ));
    let Message::SessionUpd(s) = d.next().await.msg else {
        panic!("the script's session")
    };
    assert_eq!((s.sid, s.repo.as_deref()), (9, Some("bench")));
    let Message::Attention(a) = d.next().await.msg else {
        panic!("the script's card")
    };
    assert_eq!(a.rid, 77);
    assert!(matches!(
        d.next().await.msg,
        Message::DbgBench(DbgBench {
            op: BenchOp::Mark,
            arg: Some(1)
        })
    ));
    let Message::DbgTouch(touch) = d.next().await.msg else {
        panic!("the tap as a stroke")
    };
    assert_eq!((touch.dt, touch.pts.len()), (50, 4));
    // the watch approves: the run answers, nothing reaches the broker
    let approve = Envelope::new(5, Message::Cmd(cmd(CmdOp::Approve, Some(77), Some(1600))));
    d.to_daemon.send(approve.to_bytes().unwrap()).unwrap();
    let e = d.next().await;
    assert_eq!(e.re, Some(5));
    assert!(matches!(e.msg, Message::Result(CmdResult { ok: true, .. })));
    assert!(matches!(
        d.next().await.msg,
        Message::DbgBench(DbgBench {
            op: BenchOp::Stop,
            ..
        })
    ));
    let frames = DbgFrames {
        seq: 0,
        recs: vec![7; 16],
        last: true,
        lost: 0,
    };
    d.to_daemon
        .send(
            Envelope::new(6, Message::DbgFrames(frames))
                .to_bytes()
                .unwrap(),
        )
        .unwrap();
    // given back: what the watch showed before, replaced in full
    let Message::Snapshot(s) = d.next().await.msg else {
        panic!("a resync")
    };
    assert!(s.sessions.is_empty());
    run.await.unwrap();
    let mut last = None;
    while let Ok(v) = out.try_recv() {
        last = Some(v);
    }
    let done = last.unwrap();
    assert_eq!(done["bench"], "done", "{done}");
    assert_eq!(done["recs"], "07".repeat(16));
    assert_eq!(done["cmds"], json!(["approve"]));
}

#[tokio::test]
async fn a_bench_run_refuses_while_a_real_request_waits_and_without_a_bench_watch() {
    let sw = Arc::new(StopWatch::new(NullHost::at("bench-refuse")));
    let core = core_with(&sw);
    let (tx, mut out) = mpsc::unbounded_channel();
    let req = |s: &str| bench::Request {
        name: "t".into(),
        script: s.into(),
        human: None,
        device: None,
    };
    sw.bench.run(req("wait 1\n"), 1, tx.clone()).await;
    assert!(out.try_recv().unwrap()["msg"]
        .as_str()
        .unwrap()
        .contains("real request"));
    let _d = linked(&core, bench::BENCH_MINOR - 1).await;
    sw.bench.run(req("wait 1\n"), 0, tx).await;
    assert!(out.try_recv().unwrap()["msg"]
        .as_str()
        .unwrap()
        .contains("proto 0.24"));
}

#[test]
fn control_requests_it_does_not_know_are_not_its_own() {
    let sw = StopWatch::new(NullHost::arc());
    assert!(sw.ctl("status", &json!({"ctl": "status"})).is_none());
    let Some(Ctl::Reply(r)) = sw.ctl("ota", &json!({"ctl": "ota"})) else {
        panic!("a reply")
    };
    assert_eq!(r, json!({"ota": "error", "msg": "missing path"}));
    let keys: Vec<String> = sw.status().keys().cloned().collect();
    assert_eq!(keys, ["unpaired", "power"]);
}

/// A hello at proto 0.`minor` that claims exactly `feats`.
fn hello_feats(minor: u64, feats: &[Feature]) -> Vec<u8> {
    let mut env = Envelope::from_bytes(&hello_with_minor("1.0.0", minor)).unwrap();
    if let Message::Hello(h) = &mut env.msg {
        h.caps.feats = Feats::from(feats.to_vec());
    }
    env.to_bytes().unwrap()
}

/// From proto 0.26 (`CAPS_MINOR`) firmware updates and power reports are only for a watch that
/// claims them; a watch at 0.25 gets both, whatever its flags say, as before.
#[tokio::test]
async fn from_0_26_updates_and_power_reports_need_their_flags() {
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
    let both = [Feature::Ota, Feature::Power];
    for (i, (minor, feats, served)) in [
        (25, &[][..], true),
        (26, &[][..], false),
        (26, &both[..], true),
    ]
    .into_iter()
    .enumerate()
    {
        let sw = Arc::new(StopWatch::new(NullHost::at(&format!("gate{i}"))));
        let core = core_with(&sw);
        let mut d = spawn_link(&core, "test");
        d.to_daemon.send(hello_feats(minor, feats)).unwrap();
        d.next().await; // welcome
        d.next().await; // snapshot
        assert_eq!(sw.ota.has_devices(), served, "minor {minor}: updates");
        let env = Envelope::new(10, Message::Power(report.clone()));
        d.to_daemon.send(env.to_bytes().unwrap()).unwrap();
        // a ping after it: once the pong is back, the report has been handled
        let ping = Envelope::new(11, Message::Ping(agentlink_proto::Empty {}));
        d.to_daemon.send(ping.to_bytes().unwrap()).unwrap();
        while !matches!(d.next().await.msg, Message::Pong(_)) {}
        let logged = sw.status()["power"].as_array().map_or(0, Vec::len);
        assert_eq!(logged, usize::from(served), "minor {minor}: power");
    }
}
