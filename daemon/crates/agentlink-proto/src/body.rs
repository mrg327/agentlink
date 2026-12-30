//! Message bodies, in CDDL order. Keys are scoped per map.

use crate::enums::*;
use crate::hex_ser;
use minicbor::{Decode, Encode};
use serde::{Serialize, Serializer};

macro_rules! body {
    ($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $f:ident : $t:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Serialize, Encode, Decode)]
        #[cbor(map)]
        pub struct $name { $($(#[$fm])* pub $f: $t,)* }
    };
}

fn ser_opt_hex<S: Serializer>(v: &Option<[u8; 8]>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(b) => hex_ser(b, s),
        None => s.serialize_none(),
    }
}

/// An optional 8-byte id as CBOR bytes, left out when absent (minicbor's `bytes` cannot name the
/// context type of its `nil`).
mod opt_uid {
    use minicbor::{
        decode::Error as DecodeError, encode::Error as EncodeError, encode::Write, Decoder, Encoder,
    };

    /// Encodes the id as bytes.
    pub fn encode<C, W: Write>(
        v: &Option<[u8; 8]>,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        minicbor::bytes::encode(v, e, ctx)
    }

    /// Decodes the id from bytes.
    pub fn decode<C>(d: &mut Decoder<'_>, ctx: &mut C) -> Result<Option<[u8; 8]>, DecodeError> {
        minicbor::bytes::decode(d, ctx)
    }

    /// A missing key reads as no id.
    pub fn nil() -> Option<Option<[u8; 8]>> {
        Some(None)
    }

    /// No id: the key is left out.
    pub fn is_nil(v: &Option<[u8; 8]>) -> bool {
        v.is_none()
    }
}

/// `[major, minor]`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Encode, Decode)]
#[cbor(array)]
pub struct Version(#[n(0)] pub u64, #[n(1)] pub u64);

body!(
    /// Empty body (`ping`, `pong`, `dbg_*_req`).
    Empty {}
);

// ── handshake ──
body!(Hello {
    #[n(0)] proto: Version,
    #[n(1)] dev: DeviceInfo,
    #[n(2)] caps: Caps,
    #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] batt_pct: Option<u64>,
});
body!(DeviceInfo {
    #[n(0)]
    class: DeviceClass,
    #[n(1)]
    board: String,
    #[n(2)]
    fw: String,
    #[n(3)]
    #[cbor(with = "minicbor::bytes")]
    #[serde(serialize_with = "hex_ser")]
    uid: [u8; 8],
});
/// `hello.caps`.
///
/// Its flags are one set, [`Caps::feats`], carried in two keys (PROTO-13b): 0-8 in `feats` (key 8),
/// which a daemon before 0.25 decodes as a closed enum of 0-8, and 9 and up in `feats_more` (key
/// 10), which that daemon skips. So a new device still links to an old daemon.
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the wire's caps map: four device bools"
)]
pub struct Caps {
    /// The display, if any.
    pub disp: Option<DisplayCaps>,
    /// The input kinds.
    pub input: Vec<InputKind>,
    /// Number of buttons.
    pub nbtn: Option<u64>,
    /// Has a haptic motor.
    pub haptic: bool,
    /// Has a speaker.
    pub spk: bool,
    /// Has a microphone.
    pub mic: bool,
    /// Has a battery.
    pub batt: bool,
    /// Largest message the device takes, in bytes.
    pub max_msg: u64,
    /// `feats` and `feats_more` together.
    pub feats: Feats,
    /// Per extension namespace (`protocol/ext/<ns>.cddl`), the minor the device speaks.
    pub ext: Option<std::collections::BTreeMap<String, u64>>,
    /// The most questions per request and options per question the device shows (proto 0.32).
    pub ql: Option<[u64; 2]>,
    /// The characters the device draws and its text limits (proto 0.33).
    pub tc: Option<TextCaps>,
    /// The device takes the last message as markdown with attachments (proto 0.35).
    pub rich: Option<RichCaps>,
}

/// `caps` as it is on the wire, with the flags in their two keys.
#[derive(Debug, Clone, PartialEq, Serialize, Encode, Decode)]
#[cbor(map)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the wire's caps map: four device bools"
)]
struct CapsWire {
    #[n(0)]
    #[serde(skip_serializing_if = "Option::is_none")]
    disp: Option<DisplayCaps>,
    #[n(1)]
    input: Vec<InputKind>,
    #[n(2)]
    #[serde(skip_serializing_if = "Option::is_none")]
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
    feats: FeatList,
    #[n(9)]
    #[serde(skip_serializing_if = "Option::is_none")]
    ext: Option<std::collections::BTreeMap<String, u64>>,
    #[n(10)]
    #[serde(skip_serializing_if = "Option::is_none")]
    feats_more: Option<FeatList>,
    #[n(11)]
    #[serde(skip_serializing_if = "Option::is_none")]
    ql: Option<[u64; 2]>,
    #[n(12)]
    #[serde(skip_serializing_if = "Option::is_none")]
    tc: Option<TextCaps>,
    #[n(13)]
    #[serde(skip_serializing_if = "Option::is_none")]
    rich: Option<RichCaps>,
}

impl From<&Caps> for CapsWire {
    fn from(c: &Caps) -> Self {
        CapsWire {
            disp: c.disp.clone(),
            input: c.input.clone(),
            nbtn: c.nbtn,
            haptic: c.haptic,
            spk: c.spk,
            mic: c.mic,
            batt: c.batt,
            max_msg: c.max_msg,
            feats: FeatList(c.feats.wire.clone()),
            ext: c.ext.clone(),
            feats_more: c.feats.more.clone().map(FeatList),
            ql: c.ql,
            tc: c.tc.clone(),
            rich: c.rich.clone(),
        }
    }
}

impl From<CapsWire> for Caps {
    fn from(w: CapsWire) -> Self {
        Caps {
            disp: w.disp,
            input: w.input,
            nbtn: w.nbtn,
            haptic: w.haptic,
            spk: w.spk,
            mic: w.mic,
            batt: w.batt,
            max_msg: w.max_msg,
            feats: Feats::from_wire(w.feats.0, w.feats_more.map(|l| l.0)),
            ext: w.ext,
            ql: w.ql,
            tc: w.tc,
            rich: w.rich,
        }
    }
}

impl Serialize for Caps {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        CapsWire::from(self).serialize(serializer)
    }
}

impl<C> Encode<C> for Caps {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut minicbor::Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        CapsWire::from(self).encode(e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for Caps {
    fn decode(d: &mut minicbor::Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        CapsWire::decode(d, ctx).map(Caps::from)
    }
}

/// The last flag `caps.feats` (key 8) carries; later flags go in `caps.feats_more` (key 10).
pub const FEATS_LAST: u64 = 8;

/// The device's feature flags, `caps.feats` and `caps.feats_more` as one set (issue
/// 20261204-ff51).
///
/// It reads as the [`Feature`]s this crate knows (`feats.contains(&Feature::Voice)`); a flag it
/// does not know is kept, in order and in its key, so the hello re-encodes unchanged, and is
/// otherwise ignored.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Feats {
    known: Vec<Feature>,
    wire: Vec<u64>,
    more: Option<Vec<u64>>,
}

impl Feats {
    fn from_wire(wire: Vec<u64>, more: Option<Vec<u64>>) -> Self {
        let mut known = Vec::new();
        for &n in wire.iter().chain(more.iter().flatten()) {
            if let Ok(f) = Feature::try_from(n) {
                if !known.contains(&f) {
                    known.push(f);
                }
            }
        }
        Feats { known, wire, more }
    }

    /// The flags as they are on the wire in `feats` (key 8).
    pub fn wire(&self) -> &[u64] {
        &self.wire
    }

    /// The flags as they are on the wire in `feats_more` (key 10), when it is sent.
    pub fn wire_more(&self) -> Option<&[u64]> {
        self.more.as_deref()
    }
}

impl From<Vec<Feature>> for Feats {
    /// Flags 0-8 go in `feats`, later ones in `feats_more` (sent only when there are any).
    fn from(known: Vec<Feature>) -> Self {
        let (wire, more): (Vec<u64>, Vec<u64>) = known
            .iter()
            .map(|f| u64::from(*f))
            .partition(|&n| n <= FEATS_LAST);
        Feats::from_wire(wire, (!more.is_empty()).then_some(more))
    }
}

impl std::ops::Deref for Feats {
    type Target = [Feature];
    fn deref(&self) -> &[Feature] {
        &self.known
    }
}

/// One key's flags: an open list of uints, named in JSON where the flag is known.
#[derive(Debug, Clone, PartialEq)]
struct FeatList(Vec<u64>);

impl Serialize for FeatList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for &n in &self.0 {
            match Feature::try_from(n) {
                Ok(f) => seq.serialize_element(&f)?,
                Err(n) => seq.serialize_element(&n)?,
            }
        }
        seq.end()
    }
}

impl<C> Encode<C> for FeatList {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut minicbor::Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.array(self.0.len() as u64)?;
        for &n in &self.0 {
            e.u64(n)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for FeatList {
    fn decode(d: &mut minicbor::Decoder<'b>, _: &mut C) -> Result<Self, minicbor::decode::Error> {
        d.array_iter::<u64>()?
            .collect::<Result<_, _>>()
            .map(FeatList)
    }
}
body!(
    /// `caps.tc` (proto 0.33): the characters the device draws and, per text field, the most UTF-8
    /// bytes it shows. A field left out keeps its default (`limits`); each is at most
    /// [`crate::limits::CEILING`] times it.
    TextCaps {
        #[n(0)] cs: Charset,
        #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] title: Option<u64>,
        #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] text: Option<u64>,
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] opt: Option<u64>,
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] ah: Option<u64>,
        #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] aq: Option<u64>,
        #[n(6)] #[serde(skip_serializing_if = "Option::is_none")] al: Option<u64>,
        #[n(7)] #[serde(skip_serializing_if = "Option::is_none")] ad: Option<u64>,
        #[n(8)] #[serde(skip_serializing_if = "Option::is_none")] repo: Option<u64>,
        #[n(9)] #[serde(skip_serializing_if = "Option::is_none")] br: Option<u64>,
        #[n(10)] #[serde(skip_serializing_if = "Option::is_none")] sum: Option<u64>,
        #[n(11)] #[serde(skip_serializing_if = "Option::is_none")] sq: Option<u64>,
    }
);
body!(
    /// `caps.rich` (proto 0.35, LAST-MESSAGE.md §5): the limits of a device that takes the last
    /// message as markdown with attachments. The daemon clamps each to its ceiling.
    RichCaps {
        /// Markdown bytes the device takes; 0 = the default.
        #[n(0)] md_max: u64,
        #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] att_max: Option<u64>,
        #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] att_n: Option<u64>,
        /// The mime types the device draws.
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] types: Option<Vec<String>>,
    }
);
body!(DisplayCaps {
    #[n(0)]
    shape: DispShape,
    #[n(1)]
    w: u64,
    #[n(2)]
    h: u64,
    #[n(3)]
    color: bool,
});
body!(Welcome {
    #[n(0)]
    proto: Version,
    #[n(1)]
    host: HostInfo,
    #[n(2)]
    time: TimeSync,
    #[n(3)]
    cfg: DeviceCfg,
    /// Quick replies (proto 0.4): present means this daemon types into terminals
    /// (`CmdOp::Type` with an index into this list, and `CmdOp::Cancel`).
    #[n(4)]
    #[serde(skip_serializing_if = "Option::is_none")]
    replies: Option<Vec<String>>,
    /// Voice dictation (proto 0.6): this daemon transcribes `audio_*` into a `transcript`.
    #[n(5)]
    #[serde(skip_serializing_if = "Option::is_none")]
    voice: Option<bool>,
    /// KEYS swipe keyboard (proto 0.7): this daemon decodes `kb_stroke` into `kb_cands` and types them.
    #[n(6)]
    #[serde(skip_serializing_if = "Option::is_none")]
    keys: Option<bool>,
    /// Trackpad (proto 0.20, EXPERIMENTS.md): this daemon moves its own machine's pointer for `CmdOp::Pointer`.
    #[n(7)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pointer: Option<bool>,
});
body!(HostInfo {
    #[n(0)]
    #[cbor(with = "minicbor::bytes")]
    #[serde(serialize_with = "hex_ser")]
    id: [u8; 8],
    #[n(1)]
    name: String,
    #[n(2)]
    os: HostOs,
});
body!(TimeSync {
    #[n(0)]
    unix: u64,
    #[n(1)]
    tz_off: i64,
});
body!(
    /// Also used as a partial update (`cfg` message).
    DeviceCfg {
        #[n(0)] #[serde(skip_serializing_if = "Option::is_none")] privacy: Option<Privacy>,
        #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] alert: Option<AlertMode>,
        #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] quiet_until: Option<u64>,
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] brightness: Option<u64>,
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] badge_handle: Option<String>,
        /// Which finishes buzz (proto 0.25): only to a device that can decode it.
        #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] done_buzz: Option<DoneBuzz>,
    }
);

// ── state ──
body!(Snapshot {
    #[n(0)] sessions: Vec<Session>,
    #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] away: Option<Vec<AwayEvent>>,
});
body!(AwayEvent {
    #[n(0)]
    sid: u64,
    #[n(1)]
    kind: AttKind,
    #[n(2)]
    ts: u64,
});
body!(
    /// Full object in `snapshot`; delta in `session_upd` (absent = unchanged).
    Session {
        #[n(0)] sid: u64,
        #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] ag: Option<Agent>,
        #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] st: Option<SessState>,
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] sub: Option<InputSub>,
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] repo: Option<String>,
        #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] br: Option<String>,
        #[n(6)] #[serde(skip_serializing_if = "Option::is_none")] tool: Option<String>,
        #[n(7)] #[serde(skip_serializing_if = "Option::is_none")] t0: Option<u64>,
        #[n(8)] #[serde(skip_serializing_if = "Option::is_none")] tst: Option<u64>,
        #[n(9)] #[serde(skip_serializing_if = "Option::is_none")] sum: Option<String>,
        #[n(10)] #[serde(skip_serializing_if = "Option::is_none")] seen: Option<bool>,
        #[n(11)] #[serde(skip_serializing_if = "Option::is_none")] host: Option<u64>,
        #[n(12)] #[serde(skip_serializing_if = "Option::is_none")] hn: Option<String>,
        #[n(13)] #[serde(skip_serializing_if = "Option::is_none")] snz: Option<u64>,
        #[n(14)] #[serde(skip_serializing_if = "Option::is_none")] ntf: Option<bool>,
        #[n(15)] #[serde(skip_serializing_if = "Option::is_none")] n: Option<u64>,
        #[n(16)] #[serde(skip_serializing_if = "Option::is_none")] ok: Option<bool>,
        /// The agent's closing question when its turn ended (proto 0.5); "" clears it.
        #[n(17)] #[serde(skip_serializing_if = "Option::is_none")] q: Option<String>,
        /// Answers to `q` offered on the watch's Reply list (proto 0.5); empty clears them.
        #[n(18)] #[serde(skip_serializing_if = "Option::is_none")] rp: Option<Vec<String>>,
        /// A job's expected total run time in seconds (proto 0.9); 0 = unknown.
        #[n(19)] #[serde(skip_serializing_if = "Option::is_none")] eta: Option<u64>,
        /// A job's exit status, sent with the delta that enters done / error (proto 0.9).
        #[n(20)] #[serde(skip_serializing_if = "Option::is_none")] exit: Option<u64>,
        /// Context window used, percent 0-100; `CTX_UNKNOWN` (255) clears it (proto 0.10).
        #[n(21)] #[serde(skip_serializing_if = "Option::is_none")] ctx: Option<u64>,
        /// The model's short name, <= 16 chars; "" = unknown (proto 0.10).
        #[n(22)] #[serde(skip_serializing_if = "Option::is_none")] mdl: Option<String>,
        /// The agent's permission mode (proto 0.10).
        #[n(23)] #[serde(skip_serializing_if = "Option::is_none")] pm: Option<PermMode>,
        /// The branch's open pull request number; 0 = none (proto 0.10, withheld under privacy meta).
        #[n(24)] #[serde(skip_serializing_if = "Option::is_none")] pr: Option<u64>,
        /// Its review state, sent with `pr` (proto 0.10).
        #[n(25)] #[serde(skip_serializing_if = "Option::is_none")] prs: Option<PrState>,
        /// With the delta that enters done / error: do not buzz for it, the user is looking at its
        /// terminal (proto 0.12, PRESENCE.md). Never stored; absent = buzz as the device's rules say.
        #[n(26)] #[serde(skip_serializing_if = "Option::is_none")] hush: Option<bool>,
        /// Done summary (proto 0.14, DONE-SUMMARY.md): files the turn changed.
        #[n(30)] #[serde(skip_serializing_if = "Option::is_none")] fc: Option<u64>,
        /// Lines added / removed in the turn, sent together.
        #[n(31)] #[serde(skip_serializing_if = "Option::is_none")] la: Option<u64>,
        #[n(32)] #[serde(skip_serializing_if = "Option::is_none")] lr: Option<u64>,
        /// The turn's last recognised test run: true passed, false failed.
        #[n(33)] #[serde(skip_serializing_if = "Option::is_none")] tp: Option<bool>,
        /// The turn's length in seconds.
        #[n(34)] #[serde(skip_serializing_if = "Option::is_none")] dur: Option<u64>,
        /// The message queued for this session (proto 0.17): the start of its text, <= 48 chars; "" = none.
        #[n(35)] #[serde(skip_serializing_if = "Option::is_none")] qd: Option<String>,
        /// The agent's last message (proto 0.18, LAST-MESSAGE.md): its id, new for each message; 0 = none.
        #[n(36)] #[serde(skip_serializing_if = "Option::is_none")] lm: Option<u64>,
        /// Its length in bytes as the reader shows it (markdown cleaned, <= 4096).
        #[n(37)] #[serde(skip_serializing_if = "Option::is_none")] ll: Option<u64>,
        /// Its start, one paragraph, <= 160 bytes; "" under privacy meta.
        #[n(38)] #[serde(skip_serializing_if = "Option::is_none")] lp: Option<String>,
        /// The error that ended the turn (proto 0.31): its text, <= 120 bytes, from the delta that enters
        /// error until the next prompt; "" clears it, "…" under privacy meta.
        #[n(39)] #[serde(skip_serializing_if = "Option::is_none")] er: Option<String>,
        /// The last message's format (proto 0.35): 0 plain, 1 markdown.
        #[n(40)] #[serde(skip_serializing_if = "Option::is_none")] lf: Option<u64>,
        /// The last message's attachments (proto 0.35); empty = none.
        #[n(41)] #[serde(skip_serializing_if = "Option::is_none")] lx: Option<Vec<Att>>,
    }
);
impl Session {
    /// A delta that only names the session.
    pub fn delta(sid: u64) -> Self {
        Session {
            sid,
            ag: None,
            st: None,
            sub: None,
            repo: None,
            br: None,
            tool: None,
            t0: None,
            tst: None,
            sum: None,
            seen: None,
            host: None,
            hn: None,
            snz: None,
            ntf: None,
            n: None,
            ok: None,
            q: None,
            rp: None,
            eta: None,
            exit: None,
            ctx: None,
            mdl: None,
            pm: None,
            pr: None,
            prs: None,
            hush: None,
            fc: None,
            la: None,
            lr: None,
            tp: None,
            dur: None,
            qd: None,
            lm: None,
            ll: None,
            lp: None,
            er: None,
            lf: None,
            lx: None,
        }
    }

    /// Applies a delta: keys present in `d` overwrite, absent keys are kept.
    pub fn merge(&mut self, d: &Session) {
        // naming every field: a new one that is not merged fails to compile
        macro_rules! m { ($($f:ident),*) => {
            let Session { sid: _, $($f),* } = d;
            $(if $f.is_some() { self.$f.clone_from($f); })*
        }; }
        m!(
            ag, st, sub, repo, br, tool, t0, tst, sum, seen, host, hn, snz, ntf, n, ok, eta, exit,
            ctx, mdl, pm, pr, prs, hush, fc, la, lr, tp, dur, qd, lm, ll, lp, er, lf, lx, q, rp
        );
    }
}
body!(
    /// A last message's attachment (proto 0.35), referred to from its markdown as `al:<id>`.
    Att {
        #[n(0)] id: String,
        #[n(1)] r#type: String,
        #[n(2)] size: u64,
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] alt: Option<String>,
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] w: Option<u64>,
        #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] h: Option<u64>,
    }
);
/// `session.ctx` value that clears the context fill (a delta cannot remove a key).
pub const CTX_UNKNOWN: u64 = 255;

body!(
    /// The plan's rate-limit windows (proto 0.10, GAUGES.md). A full replacement: an absent window is
    /// unknown, never zero.
    Usage {
        #[n(0)] at: u64,
        #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] h5: Option<u64>,
        #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] h5r: Option<u64>,
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] h5o: Option<u64>,
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] wk: Option<u64>,
        #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] wkr: Option<u64>,
        #[n(6)] #[serde(skip_serializing_if = "Option::is_none")] wko: Option<u64>,
    }
);

body!(Gone {
    #[n(0)]
    sid: u64
});
body!(Attention {
    #[n(0)] rid: u64,
    #[n(1)] sid: u64,
    #[n(2)] kind: AttKind,
    #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] title: Option<String>,
    #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] text: Option<String>,
    #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] opts: Option<Vec<String>>,
    #[n(6)] acts: Vec<Action>,
    #[n(7)] #[serde(skip_serializing_if = "Option::is_none")] exp: Option<u64>,
    /// Bit `i` set: `opts[i]` grants permission (approve-class; the device commits it only by a hold).
    #[n(8)] #[serde(skip_serializing_if = "Option::is_none")] grant_mask: Option<u64>,
    /// Milliseconds left in the answer window when this message was sent (proto 0.11, ANSWER-WINDOW.md).
    #[n(9)] #[serde(skip_serializing_if = "Option::is_none")] left: Option<u64>,
    /// The whole answer window in milliseconds (proto 0.11).
    #[n(10)] #[serde(skip_serializing_if = "Option::is_none")] win: Option<u64>,
    /// The full text's length in bytes when `text` is a cut preview (proto 0.11): `detail` serves it.
    #[n(11)] #[serde(skip_serializing_if = "Option::is_none")] len: Option<u64>,
    /// No buzz, glow or reminders for this request: the user is looking at its terminal (proto 0.12,
    /// PRESENCE.md). The card is shown all the same.
    #[n(12)] #[serde(skip_serializing_if = "Option::is_none")] hush: Option<bool>,
    /// The standing rule the device may grant with this request, exactly as Claude Code will save it
    /// (`Bash(npm test:*)`; several rules one per line). Proto 0.13, STANDING-RULES.md: keys 13-15 only
    /// to devices whose hello says minor >= 13, always together.
    #[n(13)] #[serde(skip_serializing_if = "Option::is_none")] rule: Option<String>,
    /// Where it is saved: this session only, or this project (Claude Code's local settings).
    #[n(14)] #[serde(skip_serializing_if = "Option::is_none")] scope: Option<RuleScope>,
    /// The rule matches more than this exact request (it ends in a wildcard).
    #[n(15)] #[serde(skip_serializing_if = "Option::is_none")] wide: Option<bool>,
    /// An agent's multiple-choice questions (Claude Code AskUserQuestion; proto 0.18, LAST-MESSAGE.md),
    /// answered all at once with `cmd answer`. Only to devices whose hello says minor >= 18.
    #[n(16)] #[serde(skip_serializing_if = "Option::is_none")] qs: Option<Vec<AskQ>>,
    /// What the device may read before it answers, a [`ReviewKind`] value (proto 0.30, REVIEW.md). A
    /// `uint`, so that a kind a device does not know costs the review, not the request. Keys 17-21
    /// only to devices whose hello says minor >= 30.
    #[n(17)] #[serde(skip_serializing_if = "Option::is_none")] rv: Option<u64>,
    /// The review body's length in bytes (<= 4096), served by `cmd review`. Always with `rv`.
    #[n(18)] #[serde(skip_serializing_if = "Option::is_none")] rl: Option<u64>,
    /// The agent's own description of this call, <= 120 bytes. Agent content, sent where `text` is.
    #[n(19)] #[serde(skip_serializing_if = "Option::is_none")] note: Option<String>,
    /// Lines the edit under review adds; with `rv` = diff.
    #[n(20)] #[serde(skip_serializing_if = "Option::is_none")] la: Option<u64>,
    /// Lines it removes; with `rv` = diff.
    #[n(21)] #[serde(skip_serializing_if = "Option::is_none")] lr: Option<u64>,
});
body!(
    /// One question of `attention.qs` (proto 0.18).
    AskQ {
        /// Header, <= 16 bytes ("Framework").
        #[n(0)] h: String,
        /// The question, <= 160 bytes.
        #[n(1)] q: String,
        /// Its options in the agent's order: 1-4 below proto 0.32, up to 8 from it, none for a
        /// text or number question.
        #[n(2)] o: Vec<AskOpt>,
        /// Multi-select: any number of options, at least one.
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] m: Option<bool>,
        /// The kind of answer (proto 0.32); absent = choice.
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] qk: Option<QKind>,
        /// The default picks as a bit mask (proto 0.32).
        #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] df: Option<u64>,
        /// The default text, <= 48 bytes (proto 0.32).
        #[n(6)] #[serde(skip_serializing_if = "Option::is_none")] dt: Option<String>,
        /// A typed "Other" answer is allowed (proto 0.32).
        #[n(7)] #[serde(skip_serializing_if = "Option::is_none")] ot: Option<bool>,
    }
);
body!(
    /// One option of an [`AskQ`].
    AskOpt {
        /// Label, <= 48 bytes: what the agent receives.
        #[n(0)] l: String,
        /// Description, <= 120 bytes.
        #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] d: Option<String>,
    }
);
body!(Clear {
    #[n(0)]
    rid: u64,
    #[n(1)]
    why: ClearWhy,
});

// ── commands ──
body!(
    /// `cmd_op_scroll` argument (UI-V2 §6.1). `delta` < 0 is up (older), > 0 down (newer); with
    /// `ToEnd` its sign picks top or bottom.
    ScrollArg {
        #[n(0)] unit: ScrollUnit,
        #[n(1)] delta: i64,
        #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] seq: Option<u64>,
    }
);

body!(
    /// `cmd_op_pointer` argument (proto 0.20, EXPERIMENTS.md). Applied in order: move by (`dx`, `dy`)
    /// pointer pixels, click `btn` `n` times (default 1), then scroll `wheel` notches (> 0 = down).
    PointerArg {
        #[n(0)] #[serde(skip_serializing_if = "Option::is_none")] dx: Option<i64>,
        #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] dy: Option<i64>,
        #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] btn: Option<PointerBtn>,
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] n: Option<u64>,
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] wheel: Option<i64>,
    }
);

/// The CDDL `cmd_arg` union (`uint / tstr / scroll_arg`): the typed members, plus `Int`, `Bool`
/// and raw CBOR so an unknown argument from a newer peer survives a round trip.
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    Uint(u64),
    Int(i64),
    Text(String),
    Bool(bool),
    Scroll(ScrollArg),
    Raw(Vec<u8>),
}

impl Serialize for Arg {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Arg::Uint(v) => s.serialize_u64(*v),
            Arg::Int(v) => s.serialize_i64(*v),
            Arg::Text(v) => s.serialize_str(v),
            Arg::Bool(v) => s.serialize_bool(*v),
            Arg::Scroll(v) => v.serialize(s),
            Arg::Raw(v) => s.serialize_str(&format!("cbor:{}", hex::encode(v))),
        }
    }
}

impl<C> Encode<C> for Arg {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut minicbor::Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        match self {
            Arg::Uint(v) => e.u64(*v)?,
            Arg::Int(v) => e.i64(*v)?,
            Arg::Text(v) => e.str(v)?,
            Arg::Bool(v) => e.bool(*v)?,
            Arg::Scroll(v) => {
                v.encode(e, &mut ())?;
                e
            }
            Arg::Raw(v) => {
                e.writer_mut()
                    .write_all(v)
                    .map_err(minicbor::encode::Error::write)?;
                e
            }
        };
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for Arg {
    fn decode(d: &mut minicbor::Decoder<'b>, _: &mut C) -> Result<Self, minicbor::decode::Error> {
        use minicbor::data::Type;
        Ok(match d.datatype()? {
            Type::U8 | Type::U16 | Type::U32 | Type::U64 => Arg::Uint(d.u64()?),
            Type::I8 | Type::I16 | Type::I32 | Type::I64 => Arg::Int(d.i64()?),
            Type::String => Arg::Text(d.str()?.to_owned()),
            Type::Bool => Arg::Bool(d.bool()?),
            Type::Map => {
                // scroll_arg is the only map member today; anything else stays raw
                let start = d.position();
                match ScrollArg::decode(d, &mut ()) {
                    Ok(a) => Arg::Scroll(a),
                    Err(_) => {
                        d.set_position(start);
                        d.skip()?;
                        Arg::Raw(d.input()[start..d.position()].to_vec())
                    }
                }
            }
            _ => {
                let start = d.position();
                d.skip()?;
                Arg::Raw(d.input()[start..d.position()].to_vec())
            }
        })
    }
}

body!(Cmd {
    #[n(0)] op: CmdOp,
    #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] sid: Option<u64>,
    #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] rid: Option<u64>,
    #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] arg: Option<Arg>,
    #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] hold_ms: Option<u64>,
    /// With `approve` (proto 0.13): also save the request's standing rule. The hash of the rule as the device
    /// showed it (STANDING-RULES.md §5); the daemon grants only when it is the hash of its own rule.
    #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] rh: Option<u64>,
    /// With `type` / `dictate` (proto 0.17): queue the message if the session cannot take input now.
    #[n(6)] #[serde(skip_serializing_if = "Option::is_none")] q: Option<bool>,
    /// With `answer` (proto 0.18): per question of the request's `qs`, the options picked as a bit mask.
    #[n(7)] #[serde(skip_serializing_if = "Option::is_none")] picks: Option<Vec<u64>>,
    /// With `answer`: per question, the recording whose transcript is the free answer; 0 = none.
    #[n(8)] #[serde(skip_serializing_if = "Option::is_none")] aids: Option<Vec<u64>>,
    /// With `pointer` (proto 0.20): move, click and scroll the daemon machine's pointer.
    #[n(9)] #[serde(skip_serializing_if = "Option::is_none")] ptr: Option<PointerArg>,
    /// With `answer` (proto 0.32): bit i = question i is answered by its typed draft.
    #[n(10)] #[serde(skip_serializing_if = "Option::is_none")] tx: Option<u64>,
    /// With `blob` (proto 0.35): which attachment of the last message, and from where.
    #[n(11)] #[serde(skip_serializing_if = "Option::is_none")] bl: Option<BlobArg>,
    /// How the user confirmed (proto 0.38): a [`Confirm`] number, absent = hold. A plain number so that a
    /// method this build does not know still decodes and can be refused (PROTO-22).
    #[n(12)] #[serde(skip_serializing_if = "Option::is_none", serialize_with = "ser_opt_confirm")] cf: Option<u64>,
});
impl Cmd {
    /// The confirming time to hold against a minimum: `hold_ms` (0 when absent) for a method this build
    /// knows, `None` for one it does not, which confirms nothing.
    pub fn confirmed_ms(&self) -> Option<u64> {
        match self.cf.map(Confirm::try_from) {
            None | Some(Ok(Confirm::Hold | Confirm::TwoStep)) => Some(self.hold_ms.unwrap_or(0)),
            Some(Err(_)) => None,
        }
    }
}

/// `cf` by name, as other enums serialize (vectors, trace, audit log); an unknown number stays a number.
#[expect(
    clippy::ref_option,
    reason = "serde's serialize_with passes a reference to the field"
)]
fn ser_opt_confirm<S: Serializer>(v: &Option<u64>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(n) => match Confirm::try_from(*n) {
            Ok(c) => c.serialize(s),
            Err(n) => s.serialize_u64(n),
        },
        None => s.serialize_none(),
    }
}
body!(BlobArg {
    #[n(0)] lm: u64,
    #[n(1)] id: String,
    #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] off: Option<u64>,
});
body!(CmdResult {
    #[n(0)] ok: bool,
    #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] err: Option<ResultErr>,
    #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] msg: Option<String>,
    /// Only in answers to `cmd_op_scroll`.
    #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] pos: Option<ScrollPos>,
    /// With a refused `answer` (proto 0.32): the question it failed on.
    #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] qi: Option<u64>,
});
impl CmdResult {
    pub fn ok() -> Self {
        CmdResult {
            ok: true,
            err: None,
            msg: None,
            pos: None,
            qi: None,
        }
    }
}
body!(
    /// Where the terminal's view is after a scroll. `preview` is terminal content: only sent when
    /// the device's privacy allows it, clipped to 48 chars, never logged.
    ScrollPos {
        #[n(0)] lines_above: u64,
        #[n(1)] at_bottom: bool,
        #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] total: Option<u64>,
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] preview: Option<String>,
    }
);
body!(
    /// A chunk of a request's full text (proto 0.11): the answer to `cmd detail {rid, arg: off}`.
    Detail {
        #[n(0)] #[serde(skip_serializing_if = "Option::is_none")] rid: Option<u64>,
        #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] sid: Option<u64>,
        #[n(2)] text: String,
        /// Byte offset of this chunk in the full text.
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] off: Option<u64>,
        /// The full text's length in bytes.
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] total: Option<u64>,
        /// With no `rid` (proto 0.18): the id of the session's last message this chunk is from.
        #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] lm: Option<u64>,
        /// This chunk is part of request `rid`'s review body: its [`ReviewKind`] value (proto 0.30,
        /// REVIEW.md). Absent on a chunk of the request's text or of a last message.
        #[n(6)] #[serde(skip_serializing_if = "Option::is_none")] rv: Option<u64>,
    }
);
body!(
    /// The selection (proto 0.34, PROTOCOL.md §6k): the session the user last selected on a device
    /// (`cmd view`), which every other device follows. `sid` 0 = none; `by` and `uid` name the
    /// device that selected it.
    Sel {
        #[n(0)] sid: u64,
        #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] by: Option<DeviceClass>,
        #[n(2)]
        #[cbor(with = "opt_uid", has_nil)]
        #[serde(skip_serializing_if = "Option::is_none", serialize_with = "ser_opt_hex")]
        uid: Option<[u8; 8]>,
    }
);
body!(
    /// A chunk of a last message's attachment (proto 0.35), the answer to `cmd blob`.
    Blob {
        #[n(0)] sid: u64,
        #[n(1)] lm: u64,
        #[n(2)] id: String,
        #[n(3)] off: u64,
        #[n(4)] total: u64,
        #[n(5)] r#type: String,
        #[n(6)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] data: Vec<u8>,
    }
);
body!(Batt {
    #[n(0)]
    pct: u64,
    #[n(1)]
    chg: bool,
});
body!(Log {
    #[n(0)]
    lvl: LogLevel,
    #[n(1)]
    msg: String,
});

// ── audio ──
body!(AudioStart {
    #[n(0)] aid: u64,
    #[n(1)] codec: AudioCodec,
    #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] sid: Option<u64>,
});
body!(Audio {
    #[n(0)] aid: u64,
    #[n(1)] seq: u64,
    #[n(2)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] data: Vec<u8>,
});
body!(AudioEnd {
    #[n(0)]
    aid: u64
});
body!(Transcript {
    #[n(0)]
    aid: u64,
    #[n(1)]
    text: String,
    #[n(2)]
    autosend_ms: u64,
});

// ── say: agent voice (proto 0.37, extension `say`) ──
body!(
    /// A narrator line: the caption and what it says; the clip follows in [`Say`] chunks.
    SayStart {
    #[n(0)] cid: u64,
    #[n(1)] pri: SayPri,
    #[n(2)] items: Vec<SayItem>,
    /// The caption, <= 360 bytes.
    #[n(4)] text: String,
    /// The clip's length in ms.
    #[n(5)] ms: u64,
    #[n(6)] codec: SayCodec,
    #[n(7)] #[serde(skip_serializing_if = "Option::is_none")] source: Option<SaySource>,
});
body!(SayItem {
    #[n(0)] sid: u64,
    #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] rid: Option<u64>,
    #[n(2)] kind: SayKind,
});
body!(
    /// Up to 16 whole 240-byte adpcm16k blocks of the clip.
    Say {
    #[n(0)] cid: u64,
    #[n(1)] seq: u64,
    #[n(2)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] data: Vec<u8>,
});
body!(SayEnd {
    #[n(0)] cid: u64,
    /// The daemon withdrew the line (its requests settled).
    #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] cancel: Option<bool>,
});
body!(
    /// The device's answer: `want` (send from `next`) or the line's one final status.
    Said {
    #[n(0)] cid: u64,
    #[n(1)] st: SaidStatus,
    #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] next: Option<u64>,
});

// ── firmware update (proto 0.15) ──
body!(FwBegin {
    /// The image's length in bytes; 0 stops the transfer in progress.
    #[n(0)] size: u64,
    /// SHA-256 of the whole image: a begin naming the image in progress resumes it.
    #[n(1)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] sha: [u8; 32],
    #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] ver: Option<String>,
    /// Proto 0.21: the chunks carry a patch against the running image, not the image itself.
    #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] patch: Option<FwPatch>,
});
body!(
    /// A detools sequential patch (bsdiff, heatshrink 11/10) against the first `bsize` bytes of the device's
    /// running app slot, whose SHA-256 is `base`.
    FwPatch {
        #[n(0)] psize: u64,
        #[n(1)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] base: [u8; 32],
        #[n(2)] bsize: u64,
    }
);
body!(FwChunk {
    #[n(0)] off: u64,
    #[n(1)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] data: Vec<u8>,
});
body!(FwAck {
    #[n(0)] st: FwStatus,
    /// Bytes received and written so far: the offset the device wants next.
    #[n(1)] next: u64,
    #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] msg: Option<String>,
    /// Only in the `go` that answers `fw_begin`: at most this many chunks may be sent past `next`
    /// (absent: 4).
    #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] win: Option<u64>,
});

// ── agent graph (proto 0.22, GRAPH.md) ──
body!(
    /// Session `sid`'s agent graph, the answer to `cmd graph`: the turn's tool calls, oldest first.
    Graph {
        #[n(0)] sid: u64,
        /// At most the newest 64 calls; bits 0-3 kind, 4-5 state, 6-8 lane, 9 fork, 10 merge.
        #[n(1)] nodes: Vec<u64>,
        /// Per lane, the sub-agent's kind (0 unknown / own, 1 explore … 7 other).
        #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] la: Option<Vec<u64>>,
        /// Older calls of this turn not in `nodes`.
        #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] drop: Option<u64>,
        /// Changes whenever the graph does.
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] gen: Option<u64>,
    }
);

// ── power report (proto 0.19, span keys 0.29, POWER.md) ──
body!(
    /// The device's battery and the time it spent in each power state since its previous report.
    ///
    /// `Default` is all zero with no span keys, so a sender writes `Power { mv, .., ..Default::default() }`.
    #[derive(Default)]
    Power {
        /// Battery voltage, the last raw reading (mV); 0 = no reading.
        #[n(0)] mv: u64,
        /// Battery voltage as filtered for the device's own percent (mV).
        #[n(1)] mvf: u64,
        /// Input (USB / charger) voltage (mV).
        #[n(2)] vin: u64,
        #[n(3)] chg: bool,
        #[n(4)] usb: bool,
        /// Battery percent as the device shows it (linear 3.3-4.2 V).
        #[n(5)] pct: u64,
        /// ms with the display on at full look.
        #[n(6)] on: u64,
        /// ms with the display on, dimmed to the ambient face.
        #[n(7)] dim: u64,
        /// ms with the display off (standby).
        #[n(8)] off: u64,
        /// ms in deep sleep.
        #[n(9)] deep: u64,
        /// ms welcomed by a daemon.
        #[n(10)] lk: u64,
        /// ms with a BLE central connected.
        #[n(11)] ble: u64,
        /// BLE connection interval in force (us); 0 = no BLE connection.
        #[n(12)] itvl: u64,
        /// Report number since power-on; 0 = the first. With `boot` (proto 0.29): the span's number
        /// within that boot, and (`boot`, `seq`) names the span.
        #[n(13)] seq: u64,
        /// Deep sleeps that ended within these times.
        #[n(14)] nd: u64,
        /// ms with the CPU at full clock (proto 0.29; the span keys below are too).
        #[n(15)] #[serde(skip_serializing_if = "Option::is_none")] hi: Option<u64>,
        /// ms with the display panel powered (e-ink: PON to POF).
        #[n(16)] #[serde(skip_serializing_if = "Option::is_none")] pnl: Option<u64>,
        /// ms with the frontlight on.
        #[n(17)] #[serde(skip_serializing_if = "Option::is_none")] lt: Option<u64>,
        /// Mean frontlight brightness while it was on, percent.
        #[n(18)] #[serde(skip_serializing_if = "Option::is_none")] ltp: Option<u64>,
        /// Display refreshes.
        #[n(19)] #[serde(skip_serializing_if = "Option::is_none")] drf: Option<u64>,
        /// Touch presses.
        #[n(20)] #[serde(skip_serializing_if = "Option::is_none")] tch: Option<u64>,
        /// ms with a book open.
        #[n(21)] #[serde(skip_serializing_if = "Option::is_none")] rd: Option<u64>,
        /// ms on the agent screens.
        #[n(22)] #[serde(skip_serializing_if = "Option::is_none")] ag: Option<u64>,
        /// ms with the BLE radio up, advertising or connected.
        #[n(23)] #[serde(skip_serializing_if = "Option::is_none")] radio: Option<u64>,
        /// Unix s when the span ended; 0 = unknown.
        #[n(24)] #[serde(skip_serializing_if = "Option::is_none")] t: Option<u64>,
        /// The device's boot counter for the span's boot.
        #[n(25)] #[serde(skip_serializing_if = "Option::is_none")] boot: Option<u64>,
        /// Reset reason of that boot (ESP-IDF `esp_reset_reason_t`).
        #[n(26)] #[serde(skip_serializing_if = "Option::is_none")] rst: Option<u64>,
        /// A stored span sent late (backfill).
        #[n(27)] #[serde(skip_serializing_if = "Option::is_none")] bf: Option<bool>,
        /// Battery voltage at the span's start (mV).
        #[n(28)] #[serde(skip_serializing_if = "Option::is_none")] mv0: Option<u64>,
        /// Battery percent at the span's start.
        #[n(29)] #[serde(skip_serializing_if = "Option::is_none")] pct0: Option<u64>,
    }
);

// ── keyboard (proto 0.7) ──
body!(KbStart {
    #[n(0)] kid: u64,
    #[n(1)] sid: u64,
    /// Per key 10 B LE: u16 cp, i16 x, i16 y, u16 w, u16 h (top-left, px).
    #[n(2)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] keys: Vec<u8>,
    /// Compose a typed answer for pending request `rid`, not text for the terminal (proto 0.32).
    #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] rid: Option<u64>,
    /// The question of `rid` it answers; absent = 0 (proto 0.32).
    #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] qi: Option<u64>,
});
body!(KbStroke {
    #[n(0)] kid: u64,
    #[n(1)] seq: u64,
    /// Per point 6 B LE: i16 x, i16 y, u16 t_ms since touch-down.
    #[n(2)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] pts: Vec<u8>,
});
body!(KbCands {
    #[n(0)] kid: u64,
    #[n(1)] seq: u64,
    #[n(2)] cands: Vec<String>,
    #[n(3)] #[serde(skip_serializing_if = "Option::is_none")] typed: Option<u64>,
    #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] err: Option<ResultErr>,
    /// The composed text, its last <= 120 bytes cut on a character boundary (proto 0.27).
    #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] line: Option<String>,
    /// The whole composition's length in bytes (proto 0.32).
    #[n(6)] #[serde(skip_serializing_if = "Option::is_none")] tl: Option<u64>,
    /// The selected word: byte offset and length, without its leading space (proto 0.32).
    #[n(7)] #[serde(skip_serializing_if = "Option::is_none")] sel: Option<ByteSpan>,
});
/// `[off, len]` in bytes of the composition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Encode, Decode)]
#[cbor(array)]
pub struct ByteSpan(#[n(0)] pub u64, #[n(1)] pub u64);
body!(
    /// The composition from byte `off` (proto 0.32): the answer to `cmd kb_text {sid, arg: off}`.
    KbText {
        #[n(0)] kid: u64,
        #[n(1)] off: u64,
        /// At most 1024 bytes, cut on a character boundary. Private: never logged.
        #[n(2)] text: String,
        #[n(3)] tl: u64,
        #[n(4)] #[serde(skip_serializing_if = "Option::is_none")] sel: Option<ByteSpan>,
    }
);
body!(
    /// Quick-reply tiles for the open keyboard (proto 0.28): `cmd kb_reply` names one by index.
    KbReplies {
        #[n(0)] kid: u64,
        #[n(1)] tiles: Vec<KbTile>,
    }
);
body!(KbTile {
    /// Glyph id, also the word under the glyph: `[a-z0-9_-]`, 1-12 bytes.
    #[n(0)]
    g: String,
    /// What the tile puts into the line, 1-64 bytes.
    #[n(1)]
    text: String,
});

// ── debug / observability ──
body!(DbgUiState {
    #[n(0)] screen: String,
    #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] sel_sid: Option<u64>,
    #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] rid: Option<u64>,
    #[n(3)] visible: Vec<String>,
    #[n(4)] power: String,
    #[n(5)] #[serde(skip_serializing_if = "Option::is_none")] fps: Option<u64>,
});
body!(DbgScreenshotChunk {
    #[n(0)] w: u64,
    #[n(1)] h: u64,
    #[n(2)] offset: u64,
    #[n(3)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] data: Vec<u8>,
    #[n(4)] last: bool,
});
body!(DbgInjectInput {
    #[n(0)] kind: InputEvent,
    #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] x: Option<i64>,
    #[n(2)] #[serde(skip_serializing_if = "Option::is_none")] y: Option<i64>,
});
body!(DbgSetLogLevel {
    #[n(0)]
    lvl: LogLevel
});
// Bench (proto 0.24, BENCH.md §2).
body!(DbgTouch {
    /// ms between samples (1..2000); the finger lifts `dt` after the last.
    #[n(0)] dt: u64,
    /// int16 LE x, y pairs in the coordinates the user sees, 1..512.
    #[n(1)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] pts: Vec<u8>,
});
body!(DbgBench {
    #[n(0)] op: BenchOp,
    #[n(1)] #[serde(skip_serializing_if = "Option::is_none")] arg: Option<u64>,
});
body!(DbgFrames {
    #[n(0)] seq: u64,
    /// 16-byte timeline records (BENCH.md §3).
    #[n(1)] #[cbor(with = "minicbor::bytes")] #[serde(serialize_with = "hex_ser")] recs: Vec<u8>,
    #[n(2)] last: bool,
    #[n(3)] lost: u64,
});
