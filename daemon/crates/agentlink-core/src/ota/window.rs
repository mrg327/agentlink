//! The send window (PROTOCOL.md §6c): at most `win` chunks of [`CHUNK`] bytes unanswered (the
//! device's `fw_ack.win`, else [`WINDOW`]), as a pure state machine fed the device's `go` acks.

use std::collections::VecDeque;

/// Bytes per `fw_chunk` (the protocol's maximum).
pub const CHUNK: usize = 2048;
/// Chunks sent and not yet answered, when the device does not say (`fw_ack.win` absent).
pub const WINDOW: usize = 4;
/// The most chunks kept unanswered, whatever the device says.
pub const MAX_WINDOW: usize = 32;

/// One chunk to send: where it starts and how long it is.
pub type ChunkAt = (u64, usize);

/// The send window as a pure state machine: fed the device's `go` acks, it says which chunks go out.
#[derive(Debug)]
pub struct Window {
    size: u64,
    /// Everything below this offset has been sent (maybe not yet acked).
    sent: u64,
    /// The offset the device last said it wants.
    acked: u64,
    /// The `next` each unanswered chunk will be acked with, oldest first.
    queue: VecDeque<u64>,
    /// Acks still to come for chunks sent before a rewind: they say nothing new.
    stale: usize,
    /// Chunks that may be unanswered.
    cap: usize,
}

impl Window {
    pub fn new(size: u64) -> Self {
        Window {
            size,
            sent: 0,
            acked: 0,
            queue: VecDeque::new(),
            stale: 0,
            cap: WINDOW,
        }
    }

    pub fn acked(&self) -> u64 {
        self.acked
    }

    fn fill(&mut self) -> Vec<ChunkAt> {
        let mut out = Vec::new();
        while self.queue.len() < self.cap && self.sent < self.size {
            let len = (self.size - self.sent).min(CHUNK as u64) as usize;
            out.push((self.sent, len));
            self.sent += len as u64;
            self.queue.push_back(self.sent);
        }
        out
    }

    /// The device answered `fw_begin` with `go`: start (or resume) from `next`, keeping at most `win`
    /// chunks unanswered (clamped to 1..=[`MAX_WINDOW`]; absent, [`WINDOW`]).
    pub fn begin(&mut self, next: u64, win: Option<u64>) -> Result<Vec<ChunkAt>, String> {
        if next > self.size {
            return Err(format!("device wants offset {next} of {}", self.size));
        }
        self.cap = win.map_or(WINDOW, |w| {
            usize::try_from(w)
                .unwrap_or(MAX_WINDOW)
                .clamp(1, MAX_WINDOW)
        });
        self.sent = next;
        self.acked = next;
        self.queue.clear();
        self.stale = 0;
        Ok(self.fill())
    }

    /// A `go` ack for a chunk. A `next` that is not the one expected means the device skipped a chunk
    /// (a gap or a duplicate): resend from where it says.
    pub fn on_go(&mut self, next: u64) -> Result<Vec<ChunkAt>, String> {
        if next > self.size {
            return Err(format!("device wants offset {next} of {}", self.size));
        }
        if self.stale > 0 {
            if next == self.acked {
                self.stale -= 1;
                return Ok(Vec::new());
            }
            self.stale = 0;
        }
        if self.queue.front() == Some(&next) {
            self.queue.pop_front();
            self.acked = next;
        } else if let Some(i) = self.queue.iter().position(|&n| n == next) {
            // an ack for a later chunk: the earlier acks were lost, the data got there
            self.queue.drain(..=i);
            self.acked = next;
        } else if next == self.acked && self.queue.is_empty() {
            return Ok(Vec::new());
        } else {
            self.stale = self.queue.len().saturating_sub(1);
            self.queue.clear();
            self.sent = next;
            self.acked = next;
        }
        Ok(self.fill())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offs(c: Vec<ChunkAt>) -> Vec<u64> {
        c.into_iter().map(|(o, _)| o).collect()
    }

    const C: u64 = CHUNK as u64;

    #[test]
    fn window_fills_then_slides() {
        let mut w = Window::new(10 * C + 5);
        assert_eq!(offs(w.begin(0, None).unwrap()), [0, C, 2 * C, 3 * C]);
        assert_eq!(offs(w.on_go(C).unwrap()), [4 * C]);
        assert_eq!(offs(w.on_go(2 * C).unwrap()), [5 * C]);
        assert_eq!(w.acked(), 2 * C);
    }

    #[test]
    fn window_last_chunk_is_short_and_nothing_follows() {
        let mut w = Window::new(C + 5);
        assert_eq!(w.begin(0, None).unwrap(), [(0, CHUNK), (C, 5)]);
        assert!(w.on_go(C).unwrap().is_empty());
        assert!(w.on_go(C + 5).unwrap().is_empty());
    }

    #[test]
    fn window_takes_repeated_acks_after_the_last_chunk_as_keepalives() {
        // the device rebuilding a delta image repeats `go` with the final next (firmware ota.c, issue 203f);
        // with nothing unanswered that sends nothing and is not an error (each ack resets the wait for an answer)
        let mut w = Window::new(2 * C + 5);
        w.begin(0, None).unwrap();
        w.on_go(C).unwrap();
        w.on_go(2 * C).unwrap();
        assert!(w.on_go(2 * C + 5).unwrap().is_empty());
        for _ in 0..3 {
            assert!(w.on_go(2 * C + 5).unwrap().is_empty());
        }
        assert_eq!(w.acked(), 2 * C + 5);
    }

    #[test]
    fn window_resumes_from_the_devices_offset() {
        let mut w = Window::new(10 * C);
        assert_eq!(
            offs(w.begin(6 * C, None).unwrap()),
            [6 * C, 7 * C, 8 * C, 9 * C]
        );
        w.begin(11 * C, None).unwrap_err();
    }

    #[test]
    fn window_rewinds_after_a_gap_and_ignores_the_stale_acks() {
        let mut w = Window::new(20 * C);
        w.begin(0, None).unwrap();
        w.on_go(C).unwrap();
        // chunk 1 was lost: the device acks the later ones with the offset it wants
        assert_eq!(offs(w.on_go(C).unwrap()), [C, 2 * C, 3 * C, 4 * C]);
        // two more acks for chunks sent before the rewind carry the same offset: no resend
        assert!(w.on_go(C).unwrap().is_empty());
        assert!(w.on_go(C).unwrap().is_empty());
        // then progress is normal again
        assert_eq!(offs(w.on_go(2 * C).unwrap()), [5 * C]);
        assert_eq!(w.acked(), 2 * C);
    }

    #[test]
    fn window_skips_over_a_lost_ack() {
        let mut w = Window::new(20 * C);
        w.begin(0, None).unwrap();
        assert_eq!(offs(w.on_go(2 * C).unwrap()), [4 * C, 5 * C]);
        assert_eq!(w.acked(), 2 * C);
    }

    #[test]
    fn the_device_sets_the_window_and_one_go_may_answer_many_chunks() {
        let mut w = Window::new(40 * C);
        let first = offs(w.begin(0, Some(16)).unwrap());
        assert_eq!(first.len(), 16);
        // one cumulative go for the first 8 chunks
        assert_eq!(
            offs(w.on_go(8 * C).unwrap()),
            (16..24).map(|i| i * C).collect::<Vec<_>>()
        );
        assert_eq!(w.acked(), 8 * C);
        // then one for all 16 outstanding
        assert_eq!(offs(w.on_go(24 * C).unwrap()).len(), 16);
        assert_eq!(w.acked(), 24 * C);
    }

    #[test]
    fn the_devices_window_is_clamped() {
        let n = |win: Option<u64>| Window::new(100 * C).begin(0, win).unwrap().len();
        assert_eq!(n(None), WINDOW);
        assert_eq!(n(Some(0)), 1);
        assert_eq!(n(Some(1000)), MAX_WINDOW);
        assert_eq!(n(Some(u64::MAX)), MAX_WINDOW);
    }
}
