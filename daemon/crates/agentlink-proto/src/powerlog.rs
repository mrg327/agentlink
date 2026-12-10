//! The power report log read back (`~/.agentlink/power-reports.csv`, POWER.md "The report log").
//!
//! One [`Span`] per row, from old files (the 0.19 columns only) and new ones (the 0.29 span columns
//! after them), and the end time of a span whose device did not know the time. No IO: the daemon and
//! the CLI both use it.

use crate::battery::{POWER_CSV_COLUMNS, POWER_CSV_SPAN_COLUMNS};

/// The length assumed for a span whose state times are all 0, and for a span missing from the log
/// (the device reports every 5 minutes).
pub const SPAN_MS: u64 = 300_000;

/// One row of the log: a power report, and from proto 0.29 the span it covers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Span {
    /// When the daemon received it (unix s).
    pub rx: u64,
    /// The device uid (hex).
    pub device: String,
    /// The device's board.
    pub board: String,
    /// `usb`, `ble` or `ws`.
    pub transport: String,
    /// The report's number since power-on; with `boot`, within that boot.
    pub seq: u64,
    /// Battery mV at the end.
    pub mv: u64,
    /// Charging.
    pub chg: bool,
    /// External power present.
    pub usb: bool,
    /// Battery percent at the end.
    pub pct: u64,
    /// ms with the display on at full look.
    pub on: u64,
    /// ms with the display dimmed.
    pub dim: u64,
    /// ms with the display off.
    pub off: u64,
    /// ms in deep sleep.
    pub deep: u64,
    /// ms welcomed by a daemon.
    pub lk: u64,
    /// ms with a BLE central connected.
    pub ble: u64,
    /// ms at full CPU clock.
    pub hi: Option<u64>,
    /// ms with the panel powered.
    pub pnl: Option<u64>,
    /// ms with the light on.
    pub lt: Option<u64>,
    /// Mean light brightness while on (%).
    pub ltp: Option<u64>,
    /// Display refreshes.
    pub drf: Option<u64>,
    /// Touch presses.
    pub tch: Option<u64>,
    /// ms with a book open.
    pub rd: Option<u64>,
    /// ms on the agent screens.
    pub ag: Option<u64>,
    /// ms with the radio up.
    pub radio: Option<u64>,
    /// Unix s at the span's end as the device sent it; 0 = unknown.
    pub t: Option<u64>,
    /// The device's boot counter.
    pub boot: Option<u64>,
    /// The boot's reset reason (`esp_reset_reason_t`).
    pub rst: Option<u64>,
    /// Sent late from storage.
    pub bf: Option<bool>,
    /// Battery mV at the start.
    pub mv0: Option<u64>,
    /// Battery percent at the start.
    pub pct0: Option<u64>,
    /// The span's end estimated from its neighbours when `t` is 0.
    pub t_est: Option<u64>,
}

/// When a span ended, and how that is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The device's clock (`t`), or for a report before 0.29 the time it was received.
    Known(u64),
    /// Estimated from the spans around it in the same boot.
    Estimated(u64),
    /// Not known.
    Unknown,
}

impl End {
    /// The time, known or estimated.
    pub fn unix(self) -> Option<u64> {
        match self {
            End::Known(t) | End::Estimated(t) => Some(t),
            End::Unknown => None,
        }
    }
}

impl Span {
    /// The span's length: its display state times, which add up to the time covered, else [`SPAN_MS`].
    pub fn ms(&self) -> u64 {
        match self
            .on
            .saturating_add(self.dim)
            .saturating_add(self.off)
            .saturating_add(self.deep)
        {
            0 => SPAN_MS,
            ms => ms,
        }
    }

    /// Whether it was on external power at any point of the report (charging or USB present).
    pub fn plugged(&self) -> bool {
        self.chg || self.usb
    }

    /// Sent as it closed: a report from before 0.29 (no `boot`), or a span with `bf` false.
    pub fn live(&self) -> bool {
        self.boot.is_none() || self.bf == Some(false)
    }

    /// When it ended. A live span ([`Span::live`]) ends at its receive time: the daemon's clock, which
    /// the device's own only follows from welcome to welcome. A span sent from storage ends at its `t`,
    /// else at its estimate.
    pub fn end(&self) -> End {
        if self.live() {
            return End::Known(self.rx);
        }
        match self.t {
            Some(t) if t > 0 => End::Known(t),
            _ => self.t_est.map_or(End::Unknown, End::Estimated),
        }
    }

    /// The end as a [`Point`] holds it: the known end, 0 when it is not known.
    pub fn point_t(&self) -> u64 {
        match self.end() {
            End::Known(t) => t,
            _ => 0,
        }
    }

    /// One row of the log, in [`POWER_CSV_COLUMNS`] then [`POWER_CSV_SPAN_COLUMNS`] order, or `None` for
    /// a header or a row that does not parse. A short row (an old file) leaves the span keys `None`.
    pub fn from_row(line: &str) -> Option<Span> {
        let f: Vec<&str> = line.trim_end_matches(['\r', '\n']).split(',').collect();
        let old = POWER_CSV_COLUMNS.len();
        if f.len() < old || f.first() == POWER_CSV_COLUMNS.first() {
            return None;
        }
        let at = |name: &str| -> Option<&str> {
            let i = match POWER_CSV_COLUMNS.iter().position(|c| *c == name) {
                Some(i) => i,
                None => old + POWER_CSV_SPAN_COLUMNS.iter().position(|c| *c == name)?,
            };
            f.get(i).copied().filter(|s| !s.is_empty())
        };
        let num = |name: &str| at(name).and_then(|s| s.parse::<u64>().ok());
        let req = |name: &str| num(name).ok_or(());
        let flag = |name: &str| at(name).map(|s| s == "1");
        let span = (|| -> Result<Span, ()> {
            Ok(Span {
                rx: req("time_unix")?,
                device: at("device").unwrap_or_default().to_owned(),
                board: at("board").unwrap_or_default().to_owned(),
                transport: at("transport").unwrap_or_default().to_owned(),
                seq: req("seq")?,
                mv: req("mv")?,
                chg: flag("chg").unwrap_or(false),
                usb: flag("usb").unwrap_or(false),
                pct: req("pct")?,
                on: req("on_ms")?,
                dim: req("dim_ms")?,
                off: req("off_ms")?,
                deep: req("deep_ms")?,
                lk: req("link_ms")?,
                ble: req("ble_ms")?,
                hi: num("hi_ms"),
                pnl: num("pnl_ms"),
                lt: num("lt_ms"),
                ltp: num("ltp"),
                drf: num("drf"),
                tch: num("tch"),
                rd: num("rd_ms"),
                ag: num("ag_ms"),
                radio: num("radio_ms"),
                t: num("t"),
                boot: num("boot"),
                rst: num("rst"),
                bf: flag("bf"),
                mv0: num("mv0"),
                pct0: num("pct0"),
                t_est: num("t_est"),
            })
        })();
        span.ok()
    }
}

/// Every row of a log file's text that parses, in file order; headers (one per file, or one more
/// where two writers met) are skipped.
pub fn parse(text: &str) -> Vec<Span> {
    text.lines().filter_map(Span::from_row).collect()
}

/// One span of a boot, for [`estimate`]: its number, its end as the device sent it (0 = unknown) and its
/// length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    /// `seq`.
    pub seq: u64,
    /// `t`; 0 = unknown.
    pub t: u64,
    /// [`Span::ms`].
    pub ms: u64,
}

/// The end of span `seq` of one boot, from the other spans of that boot in `boot`.
///
/// `boot` is in any order, and `seq` itself may be among them. The end is the nearest span with a known
/// `t`, plus (or minus) the lengths of the spans between, a missing one counted as [`SPAN_MS`]. `None`
/// when no span of the boot knows the time.
pub fn estimate(boot: &[Point], seq: u64) -> Option<u64> {
    let anchor = boot
        .iter()
        .filter(|p| p.t > 0)
        .min_by_key(|p| (p.seq.abs_diff(seq), p.seq))?;
    // the spans whose lengths lie between the two ends: (lo, hi]
    let (lo, hi) = (anchor.seq.min(seq), anchor.seq.max(seq));
    let mut seen = std::collections::BTreeMap::new();
    for p in boot.iter().filter(|p| p.seq > lo && p.seq <= hi) {
        seen.insert(p.seq, p.ms);
    }
    let missing = (hi - lo).saturating_sub(seen.len() as u64);
    let ms = seen
        .values()
        .fold(missing.saturating_mul(SPAN_MS), |a, m| a.saturating_add(*m));
    let s = ms / 1000;
    Some(if anchor.seq > seq {
        anchor.t.saturating_sub(s)
    } else {
        anchor.t.saturating_add(s)
    })
}

/// Fills `t_est` for every span from 0.29 on whose end is not known.
///
/// The estimate comes from the other spans of its device and boot in `spans` ([`estimate`], anchored on
/// [`Span::point_t`]); an estimate already there is replaced only by a new one.
pub fn estimate_all(spans: &mut [Span]) {
    use std::collections::HashMap;
    let mut boots: HashMap<(String, u64), Vec<Point>> = HashMap::new();
    for s in spans.iter() {
        if let Some(b) = s.boot {
            boots.entry((s.device.clone(), b)).or_default().push(Point {
                seq: s.seq,
                t: s.point_t(),
                ms: s.ms(),
            });
        }
    }
    for s in spans.iter_mut() {
        let Some(b) = s.boot else { continue };
        if s.point_t() > 0 {
            continue;
        }
        if let Some(t) = boots
            .get(&(s.device.clone(), b))
            .and_then(|pts| estimate(pts, s.seq))
        {
            s.t_est = Some(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD_ROW: &str = "1793995200,2026-11-12T12:00:00-08:00,0102030405060708,m5stopwatch,\
                           c040548 dirty,ble,7,3871,3880,0,0,0,63,41200,30000,228800,0,300000,300000,\
                           30000,0,60.1";

    #[test]
    fn reads_an_old_row_and_skips_headers() {
        let header = POWER_CSV_COLUMNS.join(",");
        let spans = parse(&format!("{header}\n{OLD_ROW}\nnot,a,row\n"));
        assert_eq!(spans.len(), 1);
        let s = &spans[0];
        assert_eq!((s.rx, s.seq, s.mv, s.pct), (1_793_995_200, 7, 3871, 63));
        assert_eq!(s.board, "m5stopwatch");
        assert_eq!((s.hi, s.boot, s.bf), (None, None, None));
        assert_eq!(s.ms(), 300_000);
        assert_eq!(
            s.end(),
            End::Known(1_793_995_200),
            "a live report ends when received"
        );
    }

    #[test]
    fn reads_the_span_columns_after_the_old_ones() {
        let tail = "21500,18400,300000,40,12,14,300000,0,300000,0,318,1,1,3961,73,";
        let s = Span::from_row(&format!("{OLD_ROW},{tail}")).unwrap();
        assert_eq!(
            (s.hi, s.pnl, s.lt, s.ltp, s.drf, s.tch),
            (
                Some(21500),
                Some(18400),
                Some(300_000),
                Some(40),
                Some(12),
                Some(14)
            )
        );
        assert_eq!(
            (s.rd, s.ag, s.radio),
            (Some(300_000), Some(0), Some(300_000))
        );
        assert_eq!(
            (s.t, s.boot, s.rst, s.bf),
            (Some(0), Some(318), Some(1), Some(true))
        );
        assert_eq!((s.mv0, s.pct0, s.t_est), (Some(3961), Some(73), None));
        assert_eq!(
            s.end(),
            End::Unknown,
            "a stored span with t 0 and no estimate"
        );
    }

    #[test]
    fn estimates_from_the_nearest_known_span_of_the_boot() {
        let p = |seq, t| Point {
            seq,
            t,
            ms: 300_000,
        };
        // spans 0-2 before the first welcome, 3 and 4 after it
        let boot = [p(0, 0), p(1, 0), p(2, 0), p(3, 10_000), p(4, 10_300)];
        assert_eq!(estimate(&boot, 2), Some(9_700));
        assert_eq!(estimate(&boot, 0), Some(9_100));
        // the anchor before: forward; span 6 missing counts as 5 min
        let boot = [p(0, 10_000), p(1, 0), p(7, 0)];
        assert_eq!(estimate(&boot, 1), Some(10_300));
        assert_eq!(estimate(&boot, 7), Some(12_100));
        // a short span between
        let boot = [
            Point {
                seq: 1,
                t: 0,
                ms: 60_000,
            },
            p(2, 5_000),
        ];
        assert_eq!(estimate(&boot, 0), Some(4_640));
        assert_eq!(estimate(&[p(0, 0), p(1, 0)], 0), None, "no anchor");
    }

    #[test]
    fn estimate_all_fills_only_spans_without_a_time() {
        let span = |seq, t| Span {
            device: "aa".into(),
            seq,
            off: 300_000,
            t: Some(t),
            boot: Some(5),
            ..Span::default()
        };
        let mut spans = vec![span(0, 0), span(1, 2_000_000), span(0, 0)];
        spans[2].boot = Some(4); // another boot: no anchor
        estimate_all(&mut spans);
        assert_eq!(spans[0].end(), End::Estimated(1_999_700));
        assert_eq!(spans[1].end(), End::Known(2_000_000));
        assert_eq!(spans[2].end(), End::Unknown);
    }

    #[test]
    fn a_live_span_ends_when_it_came_and_anchors_the_estimate() {
        // run A': the reader's clock 9 min slow; the daemon's receive time is the end
        let span = |seq, t, bf, rx| Span {
            rx,
            device: "aa".into(),
            seq,
            off: 300_000,
            t: Some(t),
            boot: Some(1),
            bf: Some(bf),
            ..Span::default()
        };
        let mut spans = vec![
            span(0, 0, true, 3_000_000),
            span(1, 1_999_460, false, 2_000_000),
            span(2, 1_999_760, true, 3_000_000),
        ];
        estimate_all(&mut spans);
        assert!(spans[1].live() && !spans[2].live());
        assert_eq!(spans[1].end(), End::Known(2_000_000), "rx, not t");
        assert_eq!(
            spans[2].end(),
            End::Known(1_999_760),
            "a stored span keeps its t"
        );
        assert_eq!(
            spans[0].end(),
            End::Estimated(1_999_700),
            "from the live span's rx"
        );
    }
}
