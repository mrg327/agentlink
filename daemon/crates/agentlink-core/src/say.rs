//! Agent voice (PROTOCOL.md §6n, NARRATOR.md Phase 1): the narrator's lines spoken on the linked
//! devices that claim `say` (proto 0.37, `feature_say`) and whose class the line is routed to.
//!
//! A line goes to every such link at once: `say_start`, the clip as adpcm16k `say` chunks with at
//! most [`WINDOW`] unanswered, then `say_end` once the device has every chunk. The device's `said`
//! paces it (`want`, the same `next` twice = resend) and ends it (heard, skipped, cut). When every
//! request the line names has settled, the daemon withdraws it (`say_end` cancel). While the clip
//! is still arriving, a link silent for [`QUIET`] since its last `said` has dropped the line; once it
//! has the clip, the device may hold and play it, so only [`CAP`] past `ms` ends the wait. Traces
//! carry the cid, counts and status, never the caption or the clip.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use agentlink_proto::{
    DeviceClass, Message, Said, SaidStatus, Say, SayCodec, SayEnd, SayItem, SayKind, SayPri,
    SaySource, SayStart,
};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::module::{LinkTx, ToLink};
use crate::narrator::{Kind, Line, Source};
use crate::voice::{encode, RATE};

/// The first proto minor with `say_*` (§6n).
pub const SAY_MINOR: u64 = 37;
/// Chunks sent and not yet answered.
pub const WINDOW: u64 = 4;
/// One adpcm16k block's bytes; a chunk holds up to [`CHUNK_BLOCKS`].
const BLOCK: usize = 240;
const CHUNK_BLOCKS: usize = 16;
/// A chunk's envelope around its data, generously.
const OVERHEAD: u64 = 64;
/// The caption's limit in bytes, and the items a line names.
const MAX_TEXT: usize = 360;
const MAX_ITEMS: usize = 8;
/// The longest clip a device holds.
pub const MAX_MS: u64 = 24_000;
/// Before `say_end`: a link that answers nothing this long since its last `said` has dropped the
/// line (the watch reports skipped after 8 s).
pub const QUIET: Duration = Duration::from_secs(10);
/// After `say_end`: the device has the clip and may hold it (up to 20 s on the watch, while the user
/// dictates) before it plays; the line ends at the latest this long past its `ms`.
pub const CAP: Duration = Duration::from_secs(30);
/// How often a line in flight checks whether its requests settled.
const TICK: Duration = Duration::from_millis(200);

/// How a line ended on one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The device's final `said`.
    Said(SaidStatus),
    /// Its requests settled: the daemon sent `say_end` cancel.
    Cancelled,
    /// No answer for [`QUIET`] while the clip was arriving, or none [`CAP`] past `ms` after it.
    Silent,
    /// The link went down.
    Gone,
}

struct Peer {
    class: DeviceClass,
    /// Data bytes per chunk: whole blocks that fit the device's `max_msg`.
    chunk: usize,
    tx: LinkTx,
    /// The line in flight on this link: its cid and where its `said`s go.
    line: Option<(u64, mpsc::UnboundedSender<Said>)>,
}

#[derive(Default)]
struct Inner {
    peers: BTreeMap<u64, Peer>,
    cid: u64,
}

/// The links that take narrator lines, and the line in flight on each.
#[derive(Default)]
pub struct SayHub {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for SayHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SayHub")
            .field("links", &self.lock().peers.len())
            .finish()
    }
}

/// The name a `speak_to` entry uses for a device class.
pub fn class_name(c: DeviceClass) -> &'static str {
    match c {
        DeviceClass::Watch => "watch",
        DeviceClass::Desk => "desk",
        DeviceClass::Pad => "pad",
        DeviceClass::Sim => "sim",
        _ => "other",
    }
}

/// Data bytes per `say` chunk for a device whose messages hold `max_msg` bytes (0: unknown).
fn chunk_len(max_msg: u64) -> usize {
    if max_msg == 0 {
        return BLOCK * CHUNK_BLOCKS;
    }
    let blocks = usize::try_from(max_msg.saturating_sub(OVERHEAD) / BLOCK as u64).unwrap_or(1);
    BLOCK * blocks.clamp(1, CHUNK_BLOCKS)
}

impl SayHub {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Link `link_id` takes lines (its hello claims `say` at ≥ 0.37); again on a re-handshake.
    pub fn attach(&self, link_id: u64, class: DeviceClass, max_msg: u64, tx: LinkTx) {
        self.lock().peers.insert(
            link_id,
            Peer {
                class,
                chunk: chunk_len(max_msg),
                tx,
                line: None,
            },
        );
    }

    /// The link is gone, or no longer takes lines; a line in flight on it ends `Gone`.
    pub fn link_down(&self, link_id: u64) {
        self.lock().peers.remove(&link_id);
    }

    /// The device's `said`; one for a line no longer in flight is dropped.
    pub fn said(&self, link_id: u64, s: Said) {
        let g = self.lock();
        if let Some((cid, tx)) = g.peers.get(&link_id).and_then(|p| p.line.as_ref()) {
            if *cid == s.cid {
                let _ = tx.send(s);
            }
        }
    }

    /// The links a line for classes `to` goes to.
    pub fn targets(&self, to: &[String]) -> Vec<u64> {
        self.lock()
            .peers
            .iter()
            .filter(|(_, p)| to.iter().any(|t| t == class_name(p.class)))
            .map(|(&id, _)| id)
            .collect()
    }

    /// Speaks `line` on every link it is routed to, at once; returns each link's outcome (empty:
    /// no device took it). `stale` is true once every request the line names has settled.
    pub async fn speak(
        &self,
        line: &Line,
        stale: &(dyn Fn() -> bool + Send + Sync),
    ) -> Vec<(u64, Outcome)> {
        let links = self.targets(&line.to);
        if links.is_empty() {
            return Vec::new();
        }
        let (adpcm, ms) = line.clip.as_deref().map_or((Vec::new(), 0), clip_adpcm);
        let start = say_start(line, ms);
        let runs = links.into_iter().map(|id| {
            let mut start = start.clone();
            let adpcm = &adpcm;
            async move {
                let Some((tx, chunk, rx)) = self.open(id, &mut start) else {
                    return (id, Outcome::Gone);
                };
                let chunks: Vec<&[u8]> = adpcm.chunks(chunk).collect();
                let out = run(&tx, start, &chunks, rx, stale).await;
                self.close(id, out);
                (id, out)
            }
        });
        futures_util::future::join_all(runs).await
    }

    /// Gives the line a cid on link `id` and opens its `said` channel.
    fn open(
        &self,
        id: u64,
        start: &mut SayStart,
    ) -> Option<(LinkTx, usize, mpsc::UnboundedReceiver<Said>)> {
        let mut g = self.lock();
        g.cid += 1;
        start.cid = g.cid;
        let p = g.peers.get_mut(&id)?;
        let (tx, rx) = mpsc::unbounded_channel();
        p.line = Some((start.cid, tx));
        Some((p.tx.clone(), p.chunk, rx))
    }

    fn close(&self, id: u64, out: Outcome) {
        if let Some(p) = self.lock().peers.get_mut(&id) {
            p.line = None;
        }
        tracing::debug!("say: link {id}: {out:?}");
    }
}

/// The `say_start` for a line whose clip lasts `ms` (cid filled in per link).
fn say_start(line: &Line, ms: u64) -> SayStart {
    let items: Vec<SayItem> = line
        .items
        .iter()
        .take(MAX_ITEMS)
        .map(|s| SayItem {
            sid: s.sid,
            rid: s.rid,
            kind: match s.kind {
                Kind::Approval => SayKind::Approval,
                Kind::Question => SayKind::Question,
                Kind::Error => SayKind::Error,
                Kind::Done => SayKind::Done,
            },
        })
        .collect();
    let needs = items.iter().any(|i| i.kind != SayKind::Done);
    SayStart {
        cid: 0,
        pri: if needs { SayPri::Needs } else { SayPri::Done },
        items,
        text: crate::voice::fit(&line.text, MAX_TEXT),
        ms,
        codec: SayCodec::Adpcm16k,
        source: Some(match line.source {
            Source::Llm => SaySource::Llm,
            Source::Template => SaySource::Template,
        }),
    }
}

fn send(tx: &LinkTx, m: Message) -> bool {
    tx.send(ToLink::Send(Box::new(m))).is_ok()
}

/// One line on one link, until its final `said`, a cancel, silence or the link's end.
async fn run(
    tx: &LinkTx,
    start: SayStart,
    chunks: &[&[u8]],
    mut rx: mpsc::UnboundedReceiver<Said>,
    stale: &(dyn Fn() -> bool + Send + Sync),
) -> Outcome {
    let (cid, ms) = (start.cid, start.ms);
    let n = chunks.len() as u64;
    if !send(tx, Message::SayStart(start)) {
        return Outcome::Gone;
    }
    // sent: the next seq to send; acked: the device's latest `next`
    let (mut sent, mut acked) = (0u64, 0u64);
    let mut last_want: Option<u64> = None;
    // answers still due from chunks sent before a resend, which repeat the same `next`
    let mut echoes = 0u64;
    let mut ended = false;
    let mut due = Instant::now() + QUIET;
    let mut tick = tokio::time::interval(TICK);
    loop {
        tokio::select! {
            s = rx.recv() => {
                let Some(s) = s else { return Outcome::Gone };
                if s.st != SaidStatus::Want {
                    return Outcome::Said(s.st);
                }
                let next = s.next.unwrap_or(acked).min(n);
                if last_want == Some(next) && next < sent {
                    if echoes > 0 {
                        echoes -= 1;
                    } else {
                        // the chunk `next` was lost: resend from it
                        echoes = sent.saturating_sub(next + 2);
                        sent = next;
                    }
                } else {
                    echoes = 0;
                }
                last_want = Some(next);
                acked = next;
                while sent < n && sent < acked + WINDOW {
                    let data = chunks[usize::try_from(sent).unwrap_or(usize::MAX)].to_vec();
                    if !send(tx, Message::Say(Say { cid, seq: sent, data })) {
                        return Outcome::Gone;
                    }
                    sent += 1;
                }
                if ended {
                    continue; // a late want: the cap set at say_end stands
                }
                due = Instant::now() + QUIET;
                if acked >= n {
                    ended = true;
                    if !send(tx, Message::SayEnd(SayEnd { cid, cancel: None })) {
                        return Outcome::Gone;
                    }
                    due = Instant::now() + Duration::from_millis(ms) + CAP;
                }
            }
            _ = tick.tick() => {
                if stale() {
                    send(tx, Message::SayEnd(SayEnd { cid, cancel: Some(true) }));
                    return Outcome::Cancelled;
                }
                if tx.is_closed() {
                    return Outcome::Gone;
                }
            }
            () = tokio::time::sleep_until(due) => return Outcome::Silent,
        }
    }
}

/// A WAV clip as adpcm16k blocks and its length in ms, cut to [`MAX_MS`]; nothing when it is not
/// a 16-bit PCM WAV.
pub fn clip_adpcm(wav: &[u8]) -> (Vec<u8>, u64) {
    let Some(mut pcm) = pcm16k(wav) else {
        tracing::warn!("say: the clip is not a 16-bit PCM WAV");
        return (Vec::new(), 0);
    };
    pcm.truncate(usize::try_from(MAX_MS).unwrap_or(0) * RATE as usize / 1000);
    let ms = pcm.len() as u64 * 1000 / u64::from(RATE);
    (encode(&pcm), ms)
}

/// A 16-bit PCM WAV (any rate, any channel count) as 16 kHz mono samples.
pub fn pcm16k(wav: &[u8]) -> Option<Vec<i16>> {
    if wav.len() < 12 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return None;
    }
    let (mut fmt, mut data) = (None, None);
    let mut at = 12;
    while at + 8 <= wav.len() {
        let id = &wav[at..at + 4];
        let len = u32::from_le_bytes(wav[at + 4..at + 8].try_into().ok()?) as usize;
        let body = &wav[at + 8..(at + 8).saturating_add(len).min(wav.len())];
        match id {
            b"fmt " if body.len() >= 16 => fmt = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        at = (at + 8).saturating_add(len).saturating_add(len & 1);
    }
    let (fmt, data) = (fmt?, data?);
    let tag = u16::from_le_bytes([fmt[0], fmt[1]]);
    let chans = usize::from(u16::from_le_bytes([fmt[2], fmt[3]]));
    let rate = u32::from_le_bytes(fmt[4..8].try_into().ok()?);
    let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
    if !matches!(tag, 1 | 0xfffe) || bits != 16 || chans == 0 || rate == 0 {
        return None;
    }
    let mono: Vec<i32> = data
        .chunks_exact(2 * chans)
        .map(|f| {
            let sum: i32 = f
                .chunks_exact(2)
                .map(|s| i32::from(i16::from_le_bytes([s[0], s[1]])))
                .sum();
            sum / chans as i32
        })
        .collect();
    if rate == RATE {
        return Some(mono.into_iter().map(|s| s as i16).collect());
    }
    // linear interpolation to 16 kHz
    let out_len = (mono.len() as u64 * u64::from(RATE) / u64::from(rate)) as usize;
    let step = f64::from(rate) / f64::from(RATE);
    Some(
        (0..out_len)
            .map(|i| {
                let x = i as f64 * step;
                let j = x as usize;
                let a = f64::from(mono[j.min(mono.len() - 1)]);
                let b = f64::from(mono[(j + 1).min(mono.len() - 1)]);
                (a + (b - a) * (x - j as f64)) as i16
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::narrator::Said as Item;
    use crate::voice::BLOCK_SAMPLES;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::sync::mpsc::UnboundedReceiver;

    /// `secs` of a 16-bit tone at `rate` with `chans` channels.
    fn tone(rate: u32, chans: u16, secs: f64) -> Vec<u8> {
        let n = (f64::from(rate) * secs) as usize;
        let pcm: Vec<i16> = (0..n)
            .flat_map(|i| {
                let s = ((i as f64 * 440.0 * 6.283 / f64::from(rate)).sin() * 8000.0) as i16;
                std::iter::repeat_n(s, usize::from(chans))
            })
            .collect();
        let data = (pcm.len() * 2) as u32;
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&chans.to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * 2 * u32::from(chans)).to_le_bytes());
        w.extend_from_slice(&(2 * chans).to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        // a chunk the parser skips, odd-sized (padded)
        w.extend_from_slice(b"LIST");
        w.extend_from_slice(&3u32.to_le_bytes());
        w.extend_from_slice(b"abc\0");
        w.extend_from_slice(b"data");
        w.extend_from_slice(&data.to_le_bytes());
        for s in pcm {
            w.extend_from_slice(&s.to_le_bytes());
        }
        w
    }

    #[test]
    fn a_wav_of_any_rate_and_channels_becomes_16k_mono_adpcm() {
        for (rate, chans) in [(24_000, 1), (22_050, 1), (16_000, 1), (48_000, 2)] {
            let pcm = pcm16k(&tone(rate, chans, 1.5)).expect("a PCM WAV");
            assert!(
                (23_990..=24_010).contains(&pcm.len()),
                "{rate}: {}",
                pcm.len()
            );
            let (adpcm, ms) = clip_adpcm(&tone(rate, chans, 1.5));
            assert!((1499..=1500).contains(&ms), "{rate}: {ms} ms");
            assert_eq!(
                adpcm.len() / BLOCK,
                pcm.len() / BLOCK_SAMPLES,
                "whole blocks first"
            );
        }
        assert!(pcm16k(b"RIFF\0\0\0\0WAVE").is_none());
        assert!(pcm16k(b"not a wav at all").is_none());
    }

    #[test]
    fn a_clip_is_cut_to_24_s() {
        let (adpcm, ms) = clip_adpcm(&tone(16_000, 1, 30.0));
        assert_eq!(ms, MAX_MS);
        let (full, rest) = (24 * 16_000 / BLOCK_SAMPLES, 24 * 16_000 % BLOCK_SAMPLES);
        assert_eq!(
            adpcm.len(),
            full * BLOCK + 4 + (rest - 1).div_ceil(2),
            "whole blocks, the last one short"
        );
    }

    #[test]
    fn chunks_fit_the_devices_messages() {
        assert_eq!(chunk_len(0), 3840);
        assert_eq!(chunk_len(4096), 3840);
        assert_eq!(chunk_len(600), 480);
        assert_eq!(chunk_len(100), 240, "never less than a block");
    }

    /// A fake device: its link inbox, and a line routed to the watch class.
    fn line(rid: Option<u64>, kind: Kind, wav_secs: f64) -> Line {
        Line {
            text: "Core asks which branch.".into(),
            clip: Some(tone(16_000, 1, wav_secs)),
            items: vec![Item { sid: 3, rid, kind }],
            source: Source::Template,
            to: vec!["watch".into()],
        }
    }

    fn link(hub: &SayHub, id: u64, class: DeviceClass) -> UnboundedReceiver<ToLink> {
        let (tx, rx) = mpsc::unbounded_channel();
        hub.attach(id, class, 4096, tx);
        rx
    }

    async fn next(rx: &mut UnboundedReceiver<ToLink>) -> Message {
        match tokio::time::timeout(Duration::from_secs(60), rx.recv()).await {
            Ok(Some(ToLink::Send(m))) => *m,
            other => panic!("expected a message, got {other:?}"),
        }
    }

    fn want(cid: u64, next: u64) -> Said {
        Said {
            cid,
            st: SaidStatus::Want,
            next: Some(next),
        }
    }

    fn fin(cid: u64, st: SaidStatus) -> Said {
        Said {
            cid,
            st,
            next: None,
        }
    }

    fn never() -> bool {
        false
    }

    /// Drains what the link was sent so far (without waiting).
    fn sent(rx: &mut UnboundedReceiver<ToLink>) -> Vec<Message> {
        std::iter::from_fn(|| match rx.try_recv() {
            Ok(ToLink::Send(m)) => Some(*m),
            _ => None,
        })
        .collect()
    }

    fn seqs(ms: &[Message]) -> Vec<u64> {
        ms.iter()
            .filter_map(|m| match m {
                Message::Say(s) => Some(s.seq),
                _ => None,
            })
            .collect()
    }

    /// Lets the spawned line run until it waits again.
    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_line_is_paced_four_chunks_at_a_time_then_ended() {
        let hub = Arc::new(SayHub::default());
        let mut rx = link(&hub, 1, DeviceClass::Watch);
        // 3 s: 48 000 samples = 102 blocks = 7 chunks
        let l = line(Some(9), Kind::Question, 3.0);
        let h = {
            let hub = Arc::clone(&hub);
            tokio::spawn(async move { hub.speak(&l, &never).await })
        };
        let Message::SayStart(st) = next(&mut rx).await else {
            panic!("say_start first")
        };
        assert_eq!(
            (st.pri, st.ms, st.codec),
            (SayPri::Needs, 3000, SayCodec::Adpcm16k)
        );
        assert_eq!(st.items[0].rid, Some(9));
        assert_eq!(st.source, Some(SaySource::Template));
        let cid = st.cid;
        settle().await;
        assert!(sent(&mut rx).is_empty(), "no audio before the first want");
        hub.said(1, want(cid, 0));
        settle().await;
        assert_eq!(seqs(&sent(&mut rx)), [0, 1, 2, 3], "at most 4 unanswered");
        hub.said(1, want(cid, 1));
        settle().await;
        assert_eq!(seqs(&sent(&mut rx)), [4]);
        for k in 2..=4 {
            hub.said(1, want(cid, k));
        }
        settle().await;
        assert_eq!(seqs(&sent(&mut rx)), [5, 6]);
        hub.said(1, want(cid, 6));
        settle().await;
        assert!(sent(&mut rx).is_empty(), "say_end waits for every chunk");
        hub.said(1, want(cid, 7));
        settle().await;
        let end = sent(&mut rx);
        assert!(
            matches!(
                end.as_slice(),
                [Message::SayEnd(SayEnd { cancel: None, .. })]
            ),
            "{end:?}"
        );
        hub.said(1, fin(cid, SaidStatus::Heard));
        let out = h.await.unwrap();
        assert_eq!(out, [(1, Outcome::Said(SaidStatus::Heard))]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_chunk_is_resent_from_the_repeated_next() {
        let hub = Arc::new(SayHub::default());
        let mut rx = link(&hub, 1, DeviceClass::Watch);
        let l = line(None, Kind::Done, 3.0);
        let h = {
            let hub = Arc::clone(&hub);
            tokio::spawn(async move { hub.speak(&l, &never).await })
        };
        let Message::SayStart(st) = next(&mut rx).await else {
            panic!()
        };
        assert_eq!(st.pri, SayPri::Done);
        let cid = st.cid;
        hub.said(1, want(cid, 0));
        settle().await;
        let first = sent(&mut rx);
        assert_eq!(seqs(&first), [0, 1, 2, 3]);
        // chunk 1 lost: chunk 0 answers 1, chunks 2 and 3 answer 1 again
        hub.said(1, want(cid, 1));
        settle().await;
        assert_eq!(seqs(&sent(&mut rx)), [4]);
        hub.said(1, want(cid, 1));
        settle().await;
        assert_eq!(seqs(&sent(&mut rx)), [1, 2, 3, 4], "resent from 1");
        // the answers still due from the first 3 and 4 repeat 1: no second resend
        hub.said(1, want(cid, 1));
        hub.said(1, want(cid, 1));
        settle().await;
        assert!(seqs(&sent(&mut rx)).is_empty(), "echoes ignored");
        for k in 2..=7 {
            hub.said(1, want(cid, k));
        }
        settle().await;
        let rest = sent(&mut rx);
        assert_eq!(seqs(&rest), [5, 6]);
        assert!(matches!(rest.last(), Some(Message::SayEnd(_))));
        hub.said(1, fin(cid, SaidStatus::Heard));
        assert_eq!(h.await.unwrap(), [(1, Outcome::Said(SaidStatus::Heard))]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_early_said_stops_the_line() {
        let hub = Arc::new(SayHub::default());
        let mut rx = link(&hub, 1, DeviceClass::Watch);
        let l = line(Some(9), Kind::Approval, 3.0);
        let h = {
            let hub = Arc::clone(&hub);
            tokio::spawn(async move { hub.speak(&l, &never).await })
        };
        let Message::SayStart(st) = next(&mut rx).await else {
            panic!()
        };
        // Agent voice off, muted: skipped before any audio
        hub.said(1, fin(st.cid, SaidStatus::Skipped));
        assert_eq!(h.await.unwrap(), [(1, Outcome::Said(SaidStatus::Skipped))]);
        assert!(sent(&mut rx).is_empty(), "no audio after the final said");
    }

    #[tokio::test(start_paused = true)]
    async fn a_settled_line_is_cancelled_and_late_saids_are_dropped() {
        let hub = Arc::new(SayHub::default());
        let mut rx = link(&hub, 1, DeviceClass::Watch);
        let settled = Arc::new(AtomicBool::new(false));
        let l = line(Some(9), Kind::Question, 3.0);
        let h = {
            let (hub, settled) = (Arc::clone(&hub), Arc::clone(&settled));
            tokio::spawn(async move {
                let stale = move || settled.load(Ordering::SeqCst);
                hub.speak(&l, &stale).await
            })
        };
        let Message::SayStart(st) = next(&mut rx).await else {
            panic!()
        };
        hub.said(1, want(st.cid, 0));
        settle().await;
        assert_eq!(seqs(&sent(&mut rx)), [0, 1, 2, 3]);
        settled.store(true, Ordering::SeqCst); // answered on the Pi
        assert_eq!(h.await.unwrap(), [(1, Outcome::Cancelled)]);
        let end = sent(&mut rx);
        assert!(
            matches!(
                end.as_slice(),
                [Message::SayEnd(SayEnd {
                    cancel: Some(true),
                    ..
                })]
            ),
            "{end:?}"
        );
        // the watch's `cut` arrives after the daemon moved on: nothing breaks
        hub.said(1, fin(st.cid, SaidStatus::Cut));
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_line_replaces_one_the_device_left_silent() {
        let hub = Arc::new(SayHub::default());
        let mut rx = link(&hub, 1, DeviceClass::Watch);
        let first = {
            let hub = Arc::clone(&hub);
            let l = line(Some(9), Kind::Question, 1.0);
            tokio::spawn(async move { hub.speak(&l, &never).await })
        };
        let Message::SayStart(a) = next(&mut rx).await else {
            panic!()
        };
        // no answer at all: the line is dropped after QUIET
        assert_eq!(first.await.unwrap(), [(1, Outcome::Silent)]);
        let second = {
            let hub = Arc::clone(&hub);
            let l = line(None, Kind::Done, 1.0);
            tokio::spawn(async move { hub.speak(&l, &never).await })
        };
        let Message::SayStart(b) = next(&mut rx).await else {
            panic!()
        };
        assert!(b.cid > a.cid, "a new cid replaces the line on the device");
        // the old line's late `cut` (replaced) does not end the new one
        hub.said(1, fin(a.cid, SaidStatus::Cut));
        hub.said(1, want(b.cid, 0));
        settle().await;
        assert_eq!(seqs(&sent(&mut rx)), [0, 1, 2], "1 s: 34 blocks, 3 chunks");
        hub.said(1, want(b.cid, 3));
        settle().await;
        hub.said(1, fin(b.cid, SaidStatus::Heard));
        assert_eq!(
            second.await.unwrap(),
            [(1, Outcome::Said(SaidStatus::Heard))]
        );
    }

    /// Sends wants until the device holds every chunk of the line and gets its `say_end`.
    async fn fetch_all(hub: &SayHub, rx: &mut UnboundedReceiver<ToLink>, cid: u64, mut have: u64) {
        for _ in 0..200 {
            hub.said(1, want(cid, have));
            settle().await;
            let got = sent(rx);
            if got.iter().any(|m| matches!(m, Message::SayEnd(_))) {
                return;
            }
            have += seqs(&got).len() as u64;
        }
        panic!("no say_end");
    }

    /// A 24 s clip, and a line the watch holds 20 s while the user dictates before it plays: the
    /// device sends nothing after `say_end` until its `heard`, and the line is not given up.
    #[tokio::test(start_paused = true)]
    async fn a_long_or_held_line_is_not_given_up_after_say_end() {
        for (secs, hold) in [(30.0, 0), (2.0, 20), (30.0, 20)] {
            let hub = Arc::new(SayHub::default());
            let mut rx = link(&hub, 1, DeviceClass::Watch);
            let h = {
                let hub = Arc::clone(&hub);
                let l = line(None, Kind::Done, secs);
                tokio::spawn(async move { hub.speak(&l, &never).await })
            };
            let Message::SayStart(st) = next(&mut rx).await else {
                panic!()
            };
            fetch_all(&hub, &mut rx, st.cid, 0).await;
            tokio::time::sleep(Duration::from_secs(hold) + Duration::from_millis(st.ms)).await;
            assert!(!h.is_finished(), "{secs} s clip held {hold} s");
            hub.said(1, fin(st.cid, SaidStatus::Heard));
            assert_eq!(
                h.await.unwrap(),
                [(1, Outcome::Said(SaidStatus::Heard))],
                "{secs} s clip held {hold} s"
            );
        }
    }

    /// While the clip arrives the 10 s run from the device's last `said`, not from `say_start`; after
    /// `say_end` a device that never answers is given up `ms` + 30 s later.
    #[tokio::test(start_paused = true)]
    async fn silence_counts_from_the_last_said_and_the_wait_is_capped() {
        let hub = Arc::new(SayHub::default());
        let mut rx = link(&hub, 1, DeviceClass::Watch);
        let h = {
            let hub = Arc::clone(&hub);
            let l = line(None, Kind::Done, 10.0);
            tokio::spawn(async move { hub.speak(&l, &never).await })
        };
        let Message::SayStart(st) = next(&mut rx).await else {
            panic!()
        };
        // slow wants, each under 10 s apart: 24 s in all, still alive
        let mut have = 0;
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_secs(8)).await;
            hub.said(1, want(st.cid, have));
            settle().await;
            have += seqs(&sent(&mut rx)).len() as u64;
        }
        assert!(!h.is_finished());
        fetch_all(&hub, &mut rx, st.cid, have).await;
        let t = Instant::now();
        assert_eq!(h.await.unwrap(), [(1, Outcome::Silent)]);
        assert_eq!(t.elapsed(), Duration::from_millis(st.ms) + CAP);
    }

    #[tokio::test(start_paused = true)]
    async fn lines_go_only_to_the_routed_classes_and_end_with_the_link() {
        let hub = Arc::new(SayHub::default());
        let mut desk = link(&hub, 1, DeviceClass::Desk);
        let mut watch = link(&hub, 2, DeviceClass::Watch);
        assert_eq!(hub.targets(&["watch".into()]), [2]);
        assert!(hub.targets(&["pad".into()]).is_empty());
        let h = {
            let hub = Arc::clone(&hub);
            let l = line(None, Kind::Done, 1.0);
            tokio::spawn(async move { hub.speak(&l, &never).await })
        };
        assert!(matches!(next(&mut watch).await, Message::SayStart(_)));
        hub.link_down(2);
        drop(watch);
        assert_eq!(h.await.unwrap(), [(2, Outcome::Gone)]);
        assert!(sent(&mut desk).is_empty(), "the desk is not routed to");
        let l = line(None, Kind::Done, 1.0);
        assert!(hub.speak(&l, &never).await.is_empty(), "no device took it");
    }
}
