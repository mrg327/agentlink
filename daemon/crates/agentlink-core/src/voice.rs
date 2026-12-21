//! Voice dictation, daemon side (issue 20261110-0ea9).
//!
//! The watch streams one recording as `audio_start` + `audio` blocks + `audio_end`. Each block is
//! self-contained IMA ADPCM at 16 kHz mono: a 4-byte header (first sample, step index), then two
//! samples per byte, low nibble first. On `audio_end` the daemon decodes the blocks in order,
//! writes a WAV (0600, deleted right after), runs whisper.cpp on it, and answers with
//! `transcript { aid, text, autosend_ms: 0 }`. The text is typed into the session only when the
//! watch sends `cmd dictate` (after a hold), with the same refusals as quick replies (typing.rs).
//! Speech and transcripts never reach the trace or the audit log.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const RATE: u32 = 16_000;
/// A recording is capped on the watch at 60 s (15 s before issue f97a); allow some slack for a late stop.
const MAX_SAMPLES: usize = RATE as usize * 70;
/// The longest transcript a device with proto >= 0.16 holds (2048 bytes with its NUL, `VOICE_TEXT_MAX`).
pub const MAX_TEXT_BYTES: usize = 2047;
/// What an older device holds (256 bytes with its NUL).
pub const OLD_MAX_TEXT_BYTES: usize = 255;
/// A transcript waits this long for the user's hold before it is forgotten.
pub const KEEP: Duration = Duration::from_secs(300);

const STEP: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const INDEX_ADJ: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// One IMA ADPCM block as the watch writes it (voice.c `voice_adpcm_block`).
pub fn decode_block(b: &[u8]) -> Vec<i16> {
    if b.len() < 4 {
        return Vec::new();
    }
    let mut pred = i16::from_le_bytes([b[0], b[1]]) as i32;
    let mut index = (b[2] as i32).clamp(0, 88);
    let mut out = Vec::with_capacity(1 + (b.len() - 4) * 2);
    out.push(pred as i16);
    for &byte in &b[4..] {
        for code in [byte & 0x0f, byte >> 4] {
            let step = STEP[index as usize];
            let mut delta = step >> 3;
            if code & 4 != 0 {
                delta += step;
            }
            if code & 2 != 0 {
                delta += step >> 1;
            }
            if code & 1 != 0 {
                delta += step >> 2;
            }
            pred = if code & 8 != 0 {
                pred - delta
            } else {
                pred + delta
            }
            .clamp(-32768, 32767);
            index = (index + INDEX_ADJ[code as usize]).clamp(0, 88);
            out.push(pred as i16);
        }
    }
    out
}

/// One IMA ADPCM block from `pcm` (the watch's encoder, voice.c): the first sample in the header,
/// two per byte after it; `index_io` carries the step index from block to block.
pub fn encode_block(pcm: &[i16], index_io: &mut i32) -> Vec<u8> {
    let mut pred = pcm[0] as i32;
    let mut index = *index_io;
    let mut out = vec![
        (pred & 0xff) as u8,
        ((pred >> 8) & 0xff) as u8,
        index as u8,
        0,
    ];
    let nib = |sample: i32, pred: &mut i32, index: &mut i32| -> u8 {
        let mut step = STEP[*index as usize];
        let mut diff = sample - *pred;
        let mut code = 0u8;
        if diff < 0 {
            code = 8;
            diff = -diff;
        }
        let mut delta = step >> 3;
        if diff >= step {
            code |= 4;
            diff -= step;
            delta += step;
        }
        step >>= 1;
        if diff >= step {
            code |= 2;
            diff -= step;
            delta += step;
        }
        step >>= 1;
        if diff >= step {
            code |= 1;
            delta += step;
        }
        *pred = if code & 8 != 0 {
            *pred - delta
        } else {
            *pred + delta
        }
        .clamp(-32768, 32767);
        *index = (*index + INDEX_ADJ[code as usize]).clamp(0, 88);
        code
    };
    let mut i = 1;
    while i < pcm.len() {
        let lo = nib(pcm[i] as i32, &mut pred, &mut index);
        let hi = if i + 1 < pcm.len() {
            nib(pcm[i + 1] as i32, &mut pred, &mut index)
        } else {
            0
        };
        out.push(lo | hi << 4);
        i += 2;
    }
    *index_io = index;
    out
}

/// Samples in one 240-byte block.
pub const BLOCK_SAMPLES: usize = 473;

/// 16 kHz mono PCM as 240-byte adpcm16k blocks, one after another; only the last may be shorter.
pub fn encode(pcm: &[i16]) -> Vec<u8> {
    let mut index = 0;
    pcm.chunks(BLOCK_SAMPLES)
        .flat_map(|b| encode_block(b, &mut index))
        .collect()
}

/// 16-bit mono PCM as a WAV file.
pub fn wav(pcm: &[i16]) -> Vec<u8> {
    let data = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data.to_le_bytes());
    for s in pcm {
        w.extend_from_slice(&s.to_le_bytes());
    }
    w
}

/// whisper's own annotations ("[BLANK_AUDIO]", "(wind blowing)") are not words the user said.
pub fn clean(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(if c.is_control() { ' ' } else { c }),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` cut to what the device holds (`max` UTF-8 bytes), ending in `…` when cut. The daemon keeps exactly
/// this for the hold, so what is typed is what the user read.
pub fn fit(text: &str, max: usize) -> String {
    agentlink_proto::limits::cut(text, max)
}

/// One recording being received.
pub struct Recording {
    pub sid: Option<u64>,
    blocks: BTreeMap<u64, Vec<u8>>,
    samples: usize,
}

impl Recording {
    pub fn new(sid: Option<u64>) -> Self {
        Recording {
            sid,
            blocks: BTreeMap::new(),
            samples: 0,
        }
    }

    /// Adds block `seq`; false once the recording is longer than any the watch makes.
    pub fn push(&mut self, seq: u64, data: Vec<u8>) -> bool {
        self.samples += 1 + data.len().saturating_sub(4) * 2;
        if self.samples > MAX_SAMPLES {
            return false;
        }
        self.blocks.insert(seq, data);
        true
    }

    /// The decoded speech, blocks in order (a lost block is simply missing).
    pub fn pcm(&self) -> Vec<i16> {
        self.blocks.values().flat_map(|b| decode_block(b)).collect()
    }
}

/// whisper encodes a 30 s window (1500 frames, 50 a second) whatever the recording's length, and on a CPU
/// without a GPU that is most of the wait: 4.3 s of the 5.7 s a 4 s dictation took on a 2-core laptop.
/// `-ac` gives it the recording and this much more. 64 frames garbled a short clip; 128 did not.
const AUDIO_CTX_PAD: usize = 128;
const AUDIO_CTX_MAX: usize = 1500;
/// Beam width. whisper-cli's own 5 costs twice the decoding of 2 and gave the same words on every clip
/// tried; greedy (1) dropped or changed words. `AGENTLINK_WHISPER_BEAM` overrides (1 to 8).
const BEAM: usize = 2;

/// The encoder frames a recording of `samples` needs: a recording of 27 s or more gets the whole window.
pub fn audio_ctx(samples: usize) -> usize {
    (samples * 50 / RATE as usize + AUDIO_CTX_PAD).min(AUDIO_CTX_MAX)
}

fn beam() -> usize {
    std::env::var("AGENTLINK_WHISPER_BEAM")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| (1..=8).contains(n))
        .unwrap_or(BEAM)
}

/// whisper-cli's options after the model and the file: text only, English, and no more work than the
/// recording needs (issue 20261115-ea88: 5.7 s -> 1.4 s for 4 s of speech, 6.3 s -> 2.8 s for 11 s).
pub fn whisper_args(threads: usize, samples: usize, beam: usize) -> Vec<String> {
    let mut a: Vec<String> = ["-nt", "-np", "-l", "en"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    for (flag, n) in [
        ("-t", threads),
        ("-ac", audio_ctx(samples)),
        ("-bs", beam),
        ("-bo", beam),
    ] {
        a.push(flag.to_string());
        a.push(n.to_string());
    }
    a
}

/// whisper.cpp: the CLI and a model. `AGENTLINK_WHISPER_CLI` / `AGENTLINK_WHISPER_MODEL`, else
/// `~/tools/whisper.cpp` with the base.en model. Voice is offered only when both exist.
#[derive(Clone, Debug)]
pub struct Stt {
    pub cli: PathBuf,
    pub model: PathBuf,
}

impl Stt {
    pub fn find() -> Option<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let root = home.join("tools/whisper.cpp");
        let cli = std::env::var_os("AGENTLINK_WHISPER_CLI")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("build/bin/whisper-cli"));
        let model = std::env::var_os("AGENTLINK_WHISPER_MODEL")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("models/ggml-base.en.bin"));
        (cli.is_file() && model.is_file()).then_some(Stt { cli, model })
    }

    /// Runs whisper once on silence in the background. A cold whisper-cli (Metal shaders, model
    /// pages) takes ~5 s on an Apple M-series against ~0.3 s warm, so the daemon warms it at start
    /// and when a recording begins, while the user is still speaking. One warm-up at a time.
    pub fn warm(&self) {
        static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if BUSY.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let stt = self.clone();
        std::thread::spawn(move || {
            let dir = crate::paths::home().join("voice");
            let t0 = std::time::Instant::now();
            let r = stt.transcribe(&vec![0i16; RATE as usize / 2], &dir, u64::MAX);
            tracing::debug!(
                "whisper warm-up in {} ms: {:?}",
                t0.elapsed().as_millis(),
                r.err()
            );
            BUSY.store(false, std::sync::atomic::Ordering::Release);
        });
    }

    /// Blocking: transcribes `pcm` (16 kHz mono). The WAV lives in `dir` (0700) only while whisper runs.
    pub fn transcribe(&self, pcm: &[i16], dir: &Path, aid: u64) -> Result<String, String> {
        if pcm.len() < RATE as usize / 4 {
            return Ok(String::new()); // under 250 ms: nothing was said
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let path = dir.join(format!("rec-{}-{aid}.wav", std::process::id()));
        let write = || -> std::io::Result<()> {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            use std::io::Write;
            o.open(&path)?.write_all(&wav(pcm))
        };
        write().map_err(|e| e.to_string())?;
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(8);
        let out = std::process::Command::new(&self.cli)
            .args(["-m"])
            .arg(&self.model)
            .args(["-f"])
            .arg(&path)
            .args(whisper_args(threads, pcm.len(), beam()))
            .output();
        let _ = std::fs::remove_file(&path);
        let out = out.map_err(|e| format!("whisper did not run: {e}"))?;
        if !out.status.success() {
            return Err(format!("whisper failed ({})", out.status));
        }
        Ok(clean(&String::from_utf8_lossy(&out.stdout)))
    }
}

/// Transcripts waiting for the user's hold, by recording id.
#[derive(Default)]
pub struct Transcripts {
    map: HashMap<u64, (Option<u64>, String, Instant)>,
}

impl Transcripts {
    pub fn put(&mut self, aid: u64, sid: Option<u64>, text: String) {
        self.map.retain(|_, (_, _, at)| at.elapsed() < KEEP);
        self.map.insert(aid, (sid, text, Instant::now()));
    }

    /// The text recording `aid` became, if it was for `sid` and is still fresh; it is used up.
    pub fn take(&mut self, aid: u64, sid: u64) -> Option<String> {
        let text = self.peek(aid, sid)?.to_owned();
        self.map.remove(&aid);
        Some(text)
    }

    /// What [`Self::take`] would give, left in place.
    pub fn peek(&self, aid: u64, sid: u64) -> Option<&str> {
        let (s, text, at) = self.map.get(&aid)?;
        if at.elapsed() >= KEEP || s.is_some_and(|s| s != sid) || text.is_empty() {
            return None;
        }
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adpcm_round_trip_tracks_a_tone() {
        let pcm: Vec<i16> = (0..473)
            .map(|i| ((i as f32 * 0.07).sin() * 8000.0) as i16)
            .collect();
        let mut index = 0;
        let block = encode_block(&pcm, &mut index);
        assert_eq!(block.len(), 240, "473 samples fill one 240-byte block");
        let back = decode_block(&block);
        assert_eq!(back.len(), 473);
        let err: f64 = pcm
            .iter()
            .zip(&back)
            .skip(40)
            .map(|(a, b)| (*a as f64 - *b as f64).abs())
            .sum::<f64>()
            / 433.0;
        assert!(err < 400.0, "mean error {err}");
    }

    /// The whole path on real speech: the watch's block format, decoded here, through whisper.cpp.
    /// Runs only where whisper.cpp and its sample are installed (not in CI).
    #[test]
    fn transcribes_real_speech_through_the_watch_format() {
        let Some(stt) = Stt::find() else { return };
        let sample = stt.cli.parent().unwrap().join("../../samples/jfk.wav");
        let Ok(bytes) = std::fs::read(&sample) else {
            return;
        };
        let pcm: Vec<i16> = bytes[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c))
            .collect();
        let mut rec = Recording::new(Some(1));
        let mut index = 0;
        for (seq, chunk) in pcm.chunks(473).enumerate() {
            assert!(rec.push(seq as u64, encode_block(chunk, &mut index)));
        }
        let dir = std::env::temp_dir().join(format!("agentlink-voice-test-{}", std::process::id()));
        let text = stt.transcribe(&rec.pcm(), &dir, 1).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            text.to_lowercase().contains("ask not what your country"),
            "{text}"
        );
    }

    #[test]
    fn whisper_gets_only_as_much_window_as_the_recording() {
        assert_eq!(audio_ctx(RATE as usize * 4), 328); // 4 s: 200 frames and the pad
        assert_eq!(audio_ctx(RATE as usize * 11), 678);
        assert_eq!(audio_ctx(RATE as usize * 30), 1500); // never more than whisper's own window
        assert_eq!(audio_ctx(RATE as usize * 60), 1500);
        assert_eq!(
            whisper_args(4, RATE as usize * 4, 2),
            ["-nt", "-np", "-l", "en", "-t", "4", "-ac", "328", "-bs", "2", "-bo", "2"]
        );
    }

    #[test]
    fn wav_header_is_16k_mono() {
        let w = wav(&[0, 1, -1]);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(w[22..24].try_into().unwrap()), 1);
        assert_eq!(w.len(), 44 + 6);
    }

    #[test]
    fn whisper_annotations_are_dropped() {
        assert_eq!(clean(" [BLANK_AUDIO]\n"), "");
        assert_eq!(
            clean(" Run the tests again. (keyboard clicking)\n"),
            "Run the tests again."
        );
        assert_eq!(clean("a\u{7}b"), "a b");
    }

    #[test]
    fn transcripts_fit_the_watch_buffer() {
        // a minute of speech is kept whole; clean() no longer cuts it
        let minute = clean(&"word ".repeat(300));
        assert_eq!(minute.len(), 300 * 5 - 1);
        assert_eq!(fit(&minute, MAX_TEXT_BYTES), minute);
        for max in [OLD_MAX_TEXT_BYTES, MAX_TEXT_BYTES] {
            let wide = "überprüfe ".repeat(400);
            let t = fit(&wide, max);
            assert!(t.len() <= max && t.len() > max - 8, "{} bytes", t.len());
            assert!(t.ends_with('…'));
            assert!(wide.starts_with(t.trim_end_matches('…')));
        }
    }

    #[test]
    fn blocks_are_put_in_order_and_long_recordings_refused() {
        let mut r = Recording::new(Some(3));
        assert!(r.push(1, vec![10, 0, 0, 0]));
        assert!(r.push(0, vec![5, 0, 0, 0]));
        assert_eq!(r.pcm(), vec![5, 10]);
        let mut r = Recording::new(None);
        // 2030 blocks of 473 samples: the watch's 60 s cap
        assert!(
            (0..2030).all(|i| r.push(i, vec![0; 240])),
            "a full minute is kept"
        );
        let ok = (2030..2400).all(|i| r.push(i, vec![0; 240]));
        assert!(!ok, "past 70 s the recording is refused");
    }

    #[test]
    fn a_transcript_is_used_once_and_only_for_its_session() {
        let mut t = Transcripts::default();
        t.put(4, Some(3), "run the tests".into());
        assert_eq!(t.take(4, 9), None, "another session");
        assert_eq!(t.peek(4, 9), None);
        assert_eq!(t.peek(4, 3), Some("run the tests"));
        assert_eq!(
            t.take(4, 3).as_deref(),
            Some("run the tests"),
            "a peek uses nothing up"
        );
        assert_eq!(t.take(4, 3), None, "used up");
        t.put(5, Some(3), String::new());
        assert_eq!(t.take(5, 3), None, "nothing heard: nothing to send");
    }
}
