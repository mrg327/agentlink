//! A daemon before 0.25 must still read a new device's hello: one watch links to several machines,
//! which can run different daemon versions (issue 20261204-ff51, PROTO-13b).
//!
//! `OldFeature` and `OldCaps` copy agentlink-proto 0.24 (`origin/main` before the split): `feats`
//! is a closed enum of 0-8, decoded with the same minicbor derives, and `caps` has no key 9 or 10,
//! so minicbor skips them as that daemon does. The types that did not change are this crate's.

use agentlink_proto::{
    CmdOp, DeviceInfo, DisplayCaps, Envelope, Feature, InputKind, Message, Version,
};
use minicbor::Decode;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Decode)]
#[cbor(index_only)]
enum OldFeature {
    #[n(0)]
    Focus,
    #[n(1)]
    Ack,
    #[n(2)]
    Approve,
    #[n(3)]
    Reply,
    #[n(4)]
    Voice,
    #[n(5)]
    Badge,
    #[n(6)]
    Debug,
    #[n(7)]
    Scroll,
    #[n(8)]
    Keys,
}

#[derive(Debug, Decode)]
#[cbor(map)]
#[expect(
    dead_code,
    reason = "decoded to prove the old daemon reads it, not read after"
)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the 0.24 caps map, copied as it was"
)]
struct OldCaps {
    #[n(0)]
    disp: Option<DisplayCaps>,
    #[n(1)]
    input: Vec<InputKind>,
    #[n(2)]
    nbtn: Option<u64>,
    #[n(3)]
    haptic: bool,
    #[n(4)]
    spk: bool,
    #[n(5)]
    mic: bool,
    #[n(6)]
    batt: bool,
    #[n(7)]
    max_msg: u64,
    #[n(8)]
    feats: Vec<OldFeature>,
}

#[derive(Debug, Decode)]
#[cbor(map)]
#[expect(
    dead_code,
    reason = "decoded to prove the old daemon reads it, not read after"
)]
struct OldHello {
    #[n(0)]
    proto: Version,
    #[n(1)]
    dev: DeviceInfo,
    #[n(2)]
    caps: OldCaps,
}

/// The envelope header plus the hello body, as the 0.24 decoder reads it.
#[derive(Debug, Decode)]
#[cbor(map)]
#[expect(
    dead_code,
    reason = "decoded to prove the old daemon reads it, not read after"
)]
struct OldEnvelope {
    #[n(0)]
    t: u64,
    #[n(1)]
    id: u64,
    #[n(3)]
    b: OldHello,
}

/// The `cmd` body of a daemon before 0.38, as far as an approval needs it: no key 12.
#[derive(Debug, Decode)]
#[cbor(map)]
struct OldCmd {
    #[n(0)]
    op: CmdOp,
    #[n(2)]
    rid: Option<u64>,
    #[n(4)]
    hold_ms: Option<u64>,
}

#[derive(Debug, Decode)]
#[cbor(map)]
struct OldCmdEnvelope {
    #[n(3)]
    b: OldCmd,
}

#[cfg(test)]
fn vector(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../protocol/vectors/base")
        .join(format!("{name}.json"));
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
    hex::decode(v["cbor_hex"].as_str().unwrap()).unwrap()
}

#[test]
fn an_old_daemon_reads_a_new_hello() {
    let bytes = vector("hello_feats_open");
    let old: OldEnvelope = minicbor::decode(&bytes).expect("a 0.24 daemon decodes the new hello");
    assert_eq!(old.t, 1, "hello");
    assert_eq!(
        old.b.caps.feats,
        [
            OldFeature::Focus,
            OldFeature::Ack,
            OldFeature::Approve,
            OldFeature::Reply,
            OldFeature::Debug,
            OldFeature::Scroll,
            OldFeature::Voice,
            OldFeature::Keys
        ],
        "it sees flags 0-8 and skips feats_more and ext"
    );
}

#[test]
fn the_old_daemon_copy_rejects_a_new_flag_in_feats() {
    // Proves the copy is faithful: flag 9 in key 8 is what a 0.24 daemon refuses.
    let mut env = Envelope::from_bytes(&vector("hello_feats_open")).unwrap();
    let Message::Hello(h) = &mut env.msg else {
        panic!("not a hello");
    };
    let mut flat: Vec<Feature> = h.caps.feats.to_vec();
    flat.push(Feature::Ota);
    let mut one_key = Vec::new();
    let mut e = minicbor::Encoder::new(&mut one_key);
    e.array(flat.len() as u64).unwrap();
    for f in &flat {
        e.u64(u64::from(*f)).unwrap();
    }
    let r: Result<Vec<OldFeature>, _> = minicbor::decode(&one_key);
    assert!(r.is_err(), "a closed enum of 0-8 refuses 9");
}

#[test]
fn a_new_daemon_takes_both_keys_as_one_set() {
    let env = Envelope::from_bytes(&vector("hello_feats_open")).unwrap();
    let Message::Hello(h) = env.msg else {
        panic!("not a hello");
    };
    assert!(h.caps.feats.contains(&Feature::Keys), "from feats");
    assert!(h.caps.feats.contains(&Feature::Ota), "from feats_more");
    assert!(h
        .caps
        .feats
        .wire()
        .iter()
        .all(|&n| n <= agentlink_proto::FEATS_LAST));
}

#[test]
fn an_old_daemon_skips_how_the_user_confirmed() {
    // Proto 0.38 adds cmd key 12 (`cf`); an older daemon reads a two-step approval as a hold.
    let old: OldCmdEnvelope = minicbor::decode(&vector("cmd_approve_two_step"))
        .expect("an older daemon decodes a cmd with a key it does not know");
    assert_eq!(
        (old.b.op, old.b.rid, old.b.hold_ms),
        (CmdOp::Approve, Some(7), Some(1000))
    );
}
