//! `agentlink power`: what drained a device's battery while it was unplugged, from the daemon's
//! power report log (`~/.agentlink/power-reports.csv`, POWER.md). One line per span, then the drain in
//! total, by state and, with enough spans, a per-state cost fitted by least squares.

use agentlink_proto::battery::POWER_CSV;
use agentlink_proto::powerlog::{self, End, Span};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::PathBuf;

/// Which spans to look at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Window {
    /// The last stretch off the charger: the spans after the last one with `chg` or `usb`.
    Unplugged,
    /// The spans that ended in the last so many hours.
    Hours(f64),
    /// Every span in the log.
    All,
}

/// Fewer spans than this, and no cost is fitted.
const FIT_MIN: usize = 12;
/// A state whose share varies less than this across the spans is left out of the fit.
const FIT_SPREAD: f64 = 0.05;
/// Spans further apart than their length plus this (s) leave a hole in the log.
const HOLE_S: u64 = 120;
/// A missing span's length (s).
const SPAN_S: u64 = powerlog::SPAN_MS / 1000;

pub fn run(json: bool, window: Window, device: Option<&str>, csv: Option<PathBuf>) -> Result<()> {
    let path = csv.unwrap_or_else(|| crate::home().join(POWER_CSV));
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("no power log at {}", path.display()))?;
    let mut spans = powerlog::parse(&text);
    powerlog::estimate_all(&mut spans);
    let Some(dev) = pick(&spans, device) else {
        anyhow::bail!("no power report from {}", device.unwrap_or("any device"));
    };
    let spans = split_sleeps(ordered(spans, &dev));
    let label = format!("{} {dev}", spans.last().map_or("?", |s| s.board.as_str()));
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    let win = select(&spans, window, now);
    let rows = rows(win);
    let sum = summary(&rows);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&to_json(&dev, &rows, &sum))?
        );
    } else {
        print!("{}", render(&label, window, &rows, &sum));
    }
    Ok(())
}

/// The device to show: the one whose uid starts with `want`, or whose board name contains `want`
/// (any case); else the one that reported last. Among several matches, the one that reported last.
fn pick(spans: &[Span], want: Option<&str>) -> Option<String> {
    let want = want.map(str::to_ascii_lowercase);
    spans
        .iter()
        .filter(|s| {
            want.as_deref()
                .is_none_or(|w| s.device.starts_with(w) || s.board.to_ascii_lowercase().contains(w))
        })
        .max_by_key(|s| s.rx)
        .map(|s| s.device.clone())
}

/// One device's spans in the order they happened: by boot and seq (from proto 0.29), else by
/// receive time; a span logged twice is kept once.
fn ordered(spans: Vec<Span>, dev: &str) -> Vec<Span> {
    let mut seen = HashSet::new();
    let mut v: Vec<Span> = spans
        .into_iter()
        .filter(|s| s.device == dev)
        .filter(|s| s.boot.is_none_or(|b| seen.insert((b, s.seq))))
        .collect();
    v.sort_by_key(|s| match s.boot {
        Some(b) => (1, b, s.seq, s.rx),
        None => (0, 0, s.rx, s.seq),
    });
    v
}

/// Splits the sleep off a wake's first span where the firmware (before its sleep span) counted both
/// in one, and the charger woke it: that span is plugged, but the sleep before it was not when the span
/// before was not. The sleep goes in a span of its own, from the reading at sleep entry to an unknown
/// end (the charger had lifted the reading), so the unplugged window keeps the time asleep; the awake
/// part keeps the rest, with no start reading.
fn split_sleeps(spans: Vec<Span>) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    for s in spans {
        let awake_ms = s.on.saturating_add(s.dim).saturating_add(s.off);
        let after_unplugged = out
            .last()
            .is_some_and(|p| !p.plugged() && p.boot.is_some() && p.boot < s.boot);
        if s.boot.is_none() || s.deep == 0 || awake_ms == 0 || !s.plugged() || !after_unplugged {
            out.push(s);
            continue;
        }
        let back = awake_ms / 1000;
        let zero = |x: Option<u64>| x.map(|_| 0);
        let sleep = Span {
            rx: s.rx.saturating_sub(back),
            on: 0,
            dim: 0,
            off: 0,
            lk: 0,
            ble: 0,
            hi: zero(s.hi),
            pnl: zero(s.pnl),
            lt: zero(s.lt),
            ltp: zero(s.ltp),
            drf: zero(s.drf),
            tch: zero(s.tch),
            rd: zero(s.rd),
            ag: zero(s.ag),
            radio: zero(s.radio),
            chg: false,
            usb: false,
            mv: 0,
            pct: 0,
            t: s.t.map(|t| if t > 0 { t.saturating_sub(back) } else { 0 }),
            t_est: s.t_est.map(|t| t.saturating_sub(back)),
            ..s.clone()
        };
        out.push(sleep);
        out.push(Span {
            deep: 0,
            mv0: Some(0),
            pct0: None,
            ..s
        });
    }
    out
}

/// The spans in `window`, in order.
fn select(spans: &[Span], window: Window, now: u64) -> &[Span] {
    match window {
        Window::All => spans,
        Window::Hours(h) => {
            let from = now.saturating_sub((h * 3600.0) as u64);
            let first = spans
                .iter()
                .position(|s| s.end().unix().unwrap_or(s.rx) >= from)
                .unwrap_or(spans.len());
            spans.get(first..).unwrap_or_default()
        }
        Window::Unplugged => {
            let end = spans
                .iter()
                .rposition(|s| !s.plugged())
                .map_or(0, |i| i + 1);
            let start = spans
                .get(..end)
                .and_then(|v| v.iter().rposition(Span::plugged))
                .map_or(0, |i| i + 1);
            spans.get(start..end).unwrap_or_default()
        }
    }
}

/// A span with what is worked out from it and the one before.
#[derive(Debug, Clone)]
struct Row {
    span: Span,
    /// Hours it covers.
    h: f64,
    /// Percent used in it (negative when it charged).
    dpct: Option<f64>,
    /// mV used in it.
    dmv: Option<f64>,
    /// What happened before it: a new boot, missing spans, a hole in time.
    marks: Vec<Mark>,
}

#[derive(Debug, Clone, PartialEq)]
enum Mark {
    /// A new boot, with its reset reason; `cut` when power was lost.
    Boot {
        boot: u64,
        rst: Option<u64>,
        cut: bool,
    },
    /// Spans of the same boot missing from the log.
    Missing { from: u64, to: u64 },
    /// Time with no span (s).
    Hole(u64),
}

impl Row {
    fn share(&self, ms: Option<u64>) -> Option<f64> {
        ms.map(|m| (m as f64 / self.span.ms() as f64).clamp(0.0, 1.0))
    }
    fn pct_h(&self) -> Option<f64> {
        self.dpct.map(|d| d / self.h)
    }
    fn mv_h(&self) -> Option<f64> {
        self.dmv.map(|d| d / self.h)
    }
}

/// `esp_reset_reason_t` values that mean the device lost power: power-on, brownout.
fn power_lost(rst: u64) -> bool {
    matches!(rst, 1 | 9)
}

/// A short name for an ESP-IDF reset reason.
fn rst_name(rst: u64) -> &'static str {
    match rst {
        1 => "pwr",
        2 => "ext",
        3 => "sw",
        4 => "panic",
        5 => "iwdt",
        6 => "twdt",
        7 => "wdt",
        8 => "deep",
        9 => "brown",
        10 => "sdio",
        11 => "usb",
        12 => "jtag",
        14 => "glitch",
        15 => "lockup",
        _ => "?",
    }
}

fn rows(spans: &[Span]) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::with_capacity(spans.len());
    let mut prev: Option<&Span> = None;
    for s in spans {
        let mut marks = Vec::new();
        // the one before continues into this one: same boot, next seq (or both before 0.29)
        let mut next = false;
        if let Some(p) = prev {
            match (p.boot, s.boot) {
                (Some(a), Some(b)) if a == b => {
                    if s.seq > p.seq + 1 {
                        marks.push(Mark::Missing {
                            from: p.seq + 1,
                            to: s.seq - 1,
                        });
                    } else {
                        next = true;
                    }
                }
                (_, Some(b)) => marks.push(Mark::Boot {
                    boot: b,
                    rst: s.rst,
                    cut: s.rst.is_some_and(power_lost),
                }),
                (None, None) => next = s.seq == p.seq + 1,
                (Some(_), None) => {}
            }
            // time no span covers, beyond what the missing spans would have
            let lost = match marks.last() {
                Some(Mark::Missing { from, to }) => (to - from + 1).saturating_mul(SPAN_S),
                _ => 0,
            };
            if let (Some(a), Some(b)) = (p.end().unix(), s.end().unix()) {
                let start = b.saturating_sub(s.ms() / 1000);
                if start > a + lost + HOLE_S {
                    marks.push(Mark::Hole(start - a));
                }
            }
        } else if let Some(b) = s.boot {
            if s.rst.is_some_and(power_lost) && s.seq == 0 {
                marks.push(Mark::Boot {
                    boot: b,
                    rst: s.rst,
                    cut: true,
                });
            }
        }
        // a reading at both ends: mv 0 is none (a wake on the charger ends unknown)
        let before = prev.filter(|_| next);
        let start = match s.mv0 {
            Some(0) => None,
            Some(m) => Some((m, s.pct0)),
            None => before.filter(|p| p.mv > 0).map(|p| (p.mv, Some(p.pct))),
        }
        .filter(|_| s.mv > 0);
        let dpct = start
            .and_then(|(_, p0)| p0)
            .map(|p0| p0 as f64 - s.pct as f64);
        let dmv = start.map(|(m0, _)| m0 as f64 - s.mv as f64);
        out.push(Row {
            span: s.clone(),
            h: s.ms() as f64 / 3_600_000.0,
            dpct,
            dmv,
            marks,
        });
        prev = Some(s);
    }
    out
}

/// One condition the unplugged spans are split by, with the drain on each side.
#[derive(Debug, Clone, PartialEq)]
struct Group {
    name: &'static str,
    /// (%/h, mV/h, hours, spans) where it holds, then where it does not.
    on: Rate,
    off: Rate,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Rate {
    pct_h: Option<f64>,
    mv_h: Option<f64>,
    h: f64,
    n: usize,
}

/// A fitted drain: mV/h = base + Σ cost · share.
#[derive(Debug, Clone, PartialEq)]
enum Fit {
    Done {
        base: f64,
        costs: Vec<(&'static str, f64)>,
        /// (left out, the state it moves with).
        twins: Vec<(&'static str, &'static str)>,
        /// States whose cost came out below 0.
        dropped: Vec<&'static str>,
        r2: f64,
        n: usize,
    },
    TooFew(usize),
    Flat,
}

#[derive(Debug, Clone, PartialEq)]
struct Summary {
    /// Unplugged spans and the hours they cover, and of those the hours in deep sleep.
    n: usize,
    h: f64,
    deep_h: f64,
    /// Percent and mV used over them (spans where it is known).
    pct: f64,
    mv: f64,
    pct_h: Option<f64>,
    mv_h: Option<f64>,
    groups: Vec<Group>,
    fit: Fit,
    /// Boots that began with a lost power, and spans missing.
    cuts: usize,
    missing: u64,
}

/// A state's share of a span, by name: what the groups and the fit look at.
type Feature = (&'static str, fn(&Row) -> Option<f64>);

const FEATURES: [Feature; 7] = [
    ("hi", |r| r.share(r.span.hi)),
    ("rad", |r| r.share(r.span.radio)),
    ("lk", |r| r.share(Some(r.span.lk))),
    ("pnl", |r| r.share(r.span.pnl)),
    ("lt", |r| r.share(r.span.lt)),
    ("rd", |r| r.share(r.span.rd)),
    ("ag", |r| r.share(r.span.ag)),
];

/// The states the fit uses: they move the current. What the device was doing (a book, the agent
/// screens, linked) shows through them.
const FIT_FEATURES: [&str; 4] = ["hi", "rad", "pnl", "lt"];

fn rate<'a>(rows: impl Iterator<Item = &'a Row>) -> Rate {
    let (mut r, mut pct, mut mv, mut hp, mut hm) = (Rate::default(), 0.0, 0.0, 0.0, 0.0);
    for row in rows {
        r.n += 1;
        r.h += row.h;
        if let Some(d) = row.dpct {
            pct += d;
            hp += row.h;
        }
        if let Some(d) = row.dmv {
            mv += d;
            hm += row.h;
        }
    }
    r.pct_h = (hp > 0.0).then(|| pct / hp);
    r.mv_h = (hm > 0.0).then(|| mv / hm);
    r
}

fn summary(rows: &[Row]) -> Summary {
    let off: Vec<&Row> = rows.iter().filter(|r| !r.span.plugged()).collect();
    let all = rate(off.iter().copied());
    let sum = |f: fn(&Row) -> Option<f64>| off.iter().filter_map(|r| f(r)).sum::<f64>();
    let mut groups = Vec::new();
    for (name, f) in FEATURES {
        let known: Vec<&Row> = off.iter().copied().filter(|r| f(r).is_some()).collect();
        if known.is_empty() {
            continue;
        }
        // the clock, light and panel count from a tenth of the span; the rest when they hold most of it
        let cut = if matches!(name, "hi" | "lt" | "pnl") {
            0.1
        } else {
            0.5
        };
        let held = |r: &&Row| f(r).is_some_and(|x| x >= cut);
        groups.push(Group {
            name,
            on: rate(known.iter().copied().filter(held)),
            off: rate(known.iter().copied().filter(|r| !held(r))),
        });
    }
    Summary {
        n: off.len(),
        h: all.h,
        deep_h: off.iter().map(|r| r.span.deep as f64).sum::<f64>() / 3_600_000.0,
        pct: sum(|r| r.dpct),
        mv: sum(|r| r.dmv),
        pct_h: all.pct_h,
        mv_h: all.mv_h,
        groups,
        fit: fit(&off),
        cuts: rows
            .iter()
            .flat_map(|r| &r.marks)
            .filter(|m| matches!(m, Mark::Boot { cut: true, .. }))
            .count(),
        missing: rows
            .iter()
            .flat_map(|r| &r.marks)
            .map(|m| match m {
                Mark::Missing { from, to } => to - from + 1,
                _ => 0,
            })
            .sum(),
    }
}

/// Two states whose shares correlate more than this cannot be told apart: the later one is left out
/// and named beside the first.
const FIT_TWINS: f64 = 0.9;

/// Weighted least squares of each span's mV/h against its state shares (weights: hours).
///
/// A state that does not vary is left out, one that moves with an earlier state is folded into it, and
/// a state whose cost comes out negative is dropped and the rest fitted again: a state never gives
/// charge back.
fn fit(rows: &[&Row]) -> Fit {
    let feats: Vec<Feature> = FEATURES
        .into_iter()
        .filter(|(n, _)| FIT_FEATURES.contains(n))
        .collect();
    let data: Vec<(Vec<f64>, f64, f64)> = rows
        .iter()
        .filter_map(|r| {
            let x: Option<Vec<f64>> = feats.iter().map(|(_, f)| f(r)).collect();
            Some((x?, r.mv_h()?, r.h))
        })
        .collect();
    if data.len() < FIT_MIN {
        return Fit::TooFew(data.len());
    }
    let col = |j: usize| -> Vec<f64> { data.iter().map(|d| d.0[j]).collect() };
    let w: Vec<f64> = data.iter().map(|d| d.2).collect();
    let mut keep: Vec<usize> = Vec::new();
    let mut twins = Vec::new();
    for j in 0..feats.len() {
        let x = col(j);
        let (lo, hi) = x
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        if hi - lo < FIT_SPREAD {
            continue;
        }
        match keep
            .iter()
            .find(|&&k| corr(&col(k), &x, &w).abs() > FIT_TWINS)
        {
            Some(&k) => twins.push((feats[j].0, feats[k].0)),
            None => keep.push(j),
        }
    }
    let mut dropped = Vec::new();
    loop {
        if keep.is_empty() {
            return Fit::Flat;
        }
        let Some(beta) = least_squares(&data, &keep) else {
            return Fit::Flat;
        };
        let worst = (1..beta.len())
            .filter(|&i| beta[i] < 0.0)
            .min_by(|&i, &k| beta[i].total_cmp(&beta[k]));
        if let Some(i) = worst {
            dropped.push(feats[keep.remove(i - 1)].0);
            continue;
        }
        let wsum: f64 = w.iter().sum();
        let mean = data.iter().map(|(_, y, w)| y * w).sum::<f64>() / wsum;
        let (mut ss_res, mut ss_tot) = (0.0, 0.0);
        for (x, y, w) in &data {
            let pred = beta[0]
                + keep
                    .iter()
                    .zip(&beta[1..])
                    .map(|(&j, b)| b * x[j])
                    .sum::<f64>();
            ss_res += w * (y - pred).powi(2);
            ss_tot += w * (y - mean).powi(2);
        }
        return Fit::Done {
            base: beta[0],
            costs: keep
                .iter()
                .zip(&beta[1..])
                .map(|(&j, b)| (feats[j].0, *b))
                .collect(),
            twins,
            dropped,
            r2: if ss_tot > 0.0 {
                1.0 - ss_res / ss_tot
            } else {
                0.0
            },
            n: data.len(),
        };
    }
}

/// The weighted correlation of two columns; 0 when one does not vary.
fn corr(a: &[f64], b: &[f64], w: &[f64]) -> f64 {
    let ws: f64 = w.iter().sum();
    let mean = |x: &[f64]| x.iter().zip(w).map(|(v, w)| v * w).sum::<f64>() / ws;
    let (ma, mb) = (mean(a), mean(b));
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for ((x, y), w) in a.iter().zip(b).zip(w) {
        sab += w * (x - ma) * (y - mb);
        saa += w * (x - ma).powi(2);
        sbb += w * (y - mb).powi(2);
    }
    if saa <= 0.0 || sbb <= 0.0 {
        0.0
    } else {
        sab / (saa * sbb).sqrt()
    }
}

/// The intercept and a coefficient per column in `keep`, by the weighted normal equations.
fn least_squares(data: &[(Vec<f64>, f64, f64)], keep: &[usize]) -> Option<Vec<f64>> {
    let p = keep.len() + 1;
    let mut a = vec![vec![0.0; p + 1]; p];
    for (x, y, w) in data {
        let row: Vec<f64> = std::iter::once(1.0)
            .chain(keep.iter().map(|&j| x[j]))
            .collect();
        for i in 0..p {
            for k in 0..p {
                a[i][k] += w * row[i] * row[k];
            }
            a[i][p] += w * row[i] * y;
        }
    }
    solve(a)
}

/// Gaussian elimination with partial pivoting on an augmented matrix; `None` when it is singular.
fn solve(mut a: Vec<Vec<f64>>) -> Option<Vec<f64>> {
    let n = a.len();
    for c in 0..n {
        let piv = (c..n).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))?;
        if a[piv][c].abs() < 1e-9 {
            return None;
        }
        a.swap(c, piv);
        let pivot = a[c].clone();
        for (r, row) in a.iter_mut().enumerate() {
            if r != c {
                let k = row[c] / pivot[c];
                for (x, p) in row.iter_mut().zip(&pivot).skip(c) {
                    *x -= k * p;
                }
            }
        }
    }
    Some((0..n).map(|i| a[i][n] / a[i][i]).collect())
}

fn local(unix: u64) -> String {
    chrono::DateTime::from_timestamp(unix as i64, 0).map_or_else(
        || "?".into(),
        |t| {
            t.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M")
                .to_string()
        },
    )
}

fn hours(s: u64) -> String {
    if s >= 5400 {
        format!("{:.1}h", s as f64 / 3600.0)
    } else {
        format!("{}m", s / 60)
    }
}

/// A share as a percent; `·` for none, `-` when the device does not report it.
fn pc(x: Option<f64>) -> String {
    match x {
        None => "-".into(),
        Some(v) if v < 0.005 => "·".into(),
        Some(v) => format!("{:.0}", v * 100.0),
    }
}

fn num(x: Option<f64>, digits: usize) -> String {
    x.map_or_else(|| "-".into(), |v| format!("{v:.digits$}"))
}

fn count(x: Option<u64>) -> String {
    match x {
        None => "-".into(),
        Some(0) => "·".into(),
        Some(v) => v.to_string(),
    }
}

fn mark_line(m: &Mark) -> String {
    match m {
        Mark::Boot { boot, rst, cut } => format!(
            "  ↻ boot {boot} {}{}",
            rst.map_or("?", rst_name),
            if *cut { " ✂ log cut" } else { "" }
        ),
        Mark::Missing { from, to } if from == to => format!("  ⋯ seq {from} missing"),
        Mark::Missing { from, to } => format!("  ⋯ seq {from}-{to} missing"),
        Mark::Hole(s) => format!("  ⋯ {} unlogged", hours(*s)),
    }
}

/// The text report; `dev` is the device as its first line names it.
fn render(dev: &str, window: Window, rows: &[Row], sum: &Summary) -> String {
    let mut o = String::new();
    let what = match window {
        Window::Unplugged => "last unplugged".to_owned(),
        Window::Hours(h) => format!("last {h}h"),
        Window::All => "all".to_owned(),
    };
    let _ = writeln!(o, "{dev} · {what} · {} spans", rows.len());
    if rows.is_empty() {
        let _ = writeln!(o, "no span (try --all)");
        return o;
    }
    let _ = writeln!(
        o,
        "{:<13} {:>5} {:>5} {:>3} {:>3} {:>3} {:>3} {:>6} {:>3} {:>3} {:>3} {:>3} {:>3}",
        "time", "%/h", "mV/h", "hi", "rad", "lk", "pnl", "lt@%", "rd", "ag", "drf", "tch", "dp"
    );
    for r in rows {
        for m in &r.marks {
            let _ = writeln!(o, "{}", mark_line(m));
        }
        let s = &r.span;
        let time = match s.end() {
            End::Known(t) => format!("{} ", local(t)),
            End::Estimated(t) => format!("{}~", local(t)),
            End::Unknown => format!("#{}:{}", s.boot.unwrap_or(0), s.seq),
        };
        let flag = if s.plugged() {
            "⚡"
        } else if s.bf == Some(true) {
            "↩"
        } else {
            " "
        };
        let lt = match (r.share(s.lt), s.ltp) {
            (Some(x), Some(p)) if x >= 0.005 => format!("{}@{p}", pc(Some(x))),
            (x, _) => pc(x),
        };
        let deep = r.share(Some(s.deep));
        let _ = writeln!(
            o,
            "{time:<12}{flag} {:>5} {:>5} {:>3} {:>3} {:>3} {:>3} {:>6} {:>3} {:>3} {:>3} {:>3} {:>3}",
            num(r.pct_h(), 1),
            num(r.mv_h(), 0),
            pc(r.share(s.hi)),
            pc(r.share(s.radio)),
            pc(r.share(Some(s.lk))),
            pc(r.share(s.pnl)),
            lt,
            pc(r.share(s.rd)),
            pc(r.share(s.ag)),
            count(s.drf),
            count(s.tch),
            pc(deep),
        );
    }
    let _ = writeln!(
        o,
        "Σ {:.1}h ☾{:.1}h · {:.0}% · {:.0}mV · {}%/h · {}mV/h (n {})",
        sum.h,
        sum.deep_h,
        sum.pct,
        sum.mv,
        num(sum.pct_h, 2),
        num(sum.mv_h, 1),
        sum.n
    );
    if !sum.groups.is_empty() {
        let _ = writeln!(
            o,
            "{:<10} {:>6} {:>6} {:>6}  vs  {:>6} {:>6} {:>6}",
            "", "%/h", "mV/h", "h", "%/h", "mV/h", "h"
        );
        for g in &sum.groups {
            let yes = match g.name {
                "rad" => "up",
                "hi" | "lt" | "pnl" => "≥10%",
                _ => "≥50%",
            };
            let _ = writeln!(
                o,
                "{:<10} {:>6} {:>6} {:>6.1}  vs  {:>6} {:>6} {:>6.1}",
                format!("{} {yes}", g.name),
                num(g.on.pct_h, 2),
                num(g.on.mv_h, 1),
                g.on.h,
                num(g.off.pct_h, 2),
                num(g.off.mv_h, 1),
                g.off.h,
            );
        }
    }
    let _ = match &sum.fit {
        Fit::Done {
            base,
            costs,
            twins,
            dropped,
            r2,
            n,
        } => {
            let mut terms = String::new();
            for (name, c) in costs {
                let _ = write!(terms, " {c:+.1}·{name}");
            }
            for (a, b) in twins {
                let _ = write!(terms, " {a}~{b}");
            }
            for d in dropped {
                let _ = write!(terms, " {d}≈0");
            }
            writeln!(
                o,
                "fit ≈ mV/h {base:.1}{terms} (est. n {n}, R² {r2:.2}; cost at 100% of a span)"
            )
        }
        Fit::TooFew(n) => writeln!(o, "fit: too few spans ({n} < {FIT_MIN})"),
        Fit::Flat => writeln!(o, "fit: the states do not vary enough"),
    };
    if sum.cuts > 0 || sum.missing > 0 {
        let _ = writeln!(
            o,
            "✂ {} power lost · ⋯ {} spans missing",
            sum.cuts, sum.missing
        );
    }
    o
}

fn to_json(dev: &str, rows: &[Row], sum: &Summary) -> Value {
    let spans: Vec<Value> = rows
        .iter()
        .map(|r| {
            let (end, est) = match r.span.end() {
                End::Known(t) => (Some(t), false),
                End::Estimated(t) => (Some(t), true),
                End::Unknown => (None, false),
            };
            let shares: serde_json::Map<String, Value> = FEATURES
                .iter()
                .map(|(n, f)| ((*n).to_owned(), json!(f(r))))
                .collect();
            json!({
                "boot": r.span.boot, "seq": r.span.seq, "end": end, "end_estimated": est,
                "bf": r.span.bf, "plugged": r.span.plugged(), "h": r.h,
                "pct_h": r.pct_h(), "mv_h": r.mv_h(), "share": shares, "ltp": r.span.ltp,
                "drf": r.span.drf, "tch": r.span.tch, "deep": r.share(Some(r.span.deep)),
                "marks": r.marks.iter().map(mark_line).map(|m| m.trim().to_owned()).collect::<Vec<_>>(),
            })
        })
        .collect();
    let rate = |r: &Rate| json!({"pct_h": r.pct_h, "mv_h": r.mv_h, "h": r.h, "n": r.n});
    let fit = match &sum.fit {
        Fit::Done {
            base,
            costs,
            twins,
            dropped,
            r2,
            n,
        } => json!({
            "base_mv_h": base,
            "cost_mv_h": costs.iter().map(|(k, v)| ((*k).to_owned(), json!(v))).collect::<serde_json::Map<_, _>>(),
            "folded": twins.iter().map(|(a, b)| ((*a).to_owned(), json!(b))).collect::<serde_json::Map<_, _>>(),
            "zero": dropped, "r2": r2, "n": n,
        }),
        Fit::TooFew(n) => json!({"too_few": n}),
        Fit::Flat => json!({"flat": true}),
    };
    json!({
        "device": dev,
        "spans": spans,
        "summary": {
            "n": sum.n, "h": sum.h, "deep_h": sum.deep_h, "pct": sum.pct, "mv": sum.mv, "pct_h": sum.pct_h, "mv_h": sum.mv_h,
            "groups": sum.groups.iter().map(|g| json!({"state": g.name, "on": rate(&g.on), "off": rate(&g.off)})).collect::<Vec<_>>(),
            "fit": fit, "power_lost": sum.cuts, "missing": sum.missing,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 5-minute unplugged span of boot `boot`, ending at `t`, dropping `dmv` mV and `dpct` %.
    fn span(boot: u64, seq: u64, t: u64, dmv: u64, dpct: u64) -> Span {
        Span {
            rx: t + 1,
            device: "0a0b".into(),
            board: "x4".into(),
            seq,
            mv: 4000 - dmv,
            pct: 80 - dpct,
            off: 300_000,
            lk: 300_000,
            hi: Some(0),
            radio: Some(0),
            pnl: Some(0),
            lt: Some(0),
            t: Some(t),
            boot: Some(boot),
            rst: Some(3),
            mv0: Some(4000),
            pct0: Some(80),
            ..Span::default()
        }
    }

    #[test]
    fn a_device_is_picked_by_uid_prefix_or_part_of_its_board() {
        let mut old = span(1, 0, 1000, 1, 0);
        old.device = "ffee".into();
        old.board = "m5stopwatch".into();
        let mut x4 = span(1, 0, 900, 1, 0);
        x4.device = "dc0a".into();
        x4.board = "Xteink-X4-Pro".into();
        let v = vec![old, x4];
        assert_eq!(pick(&v, Some("xteink")).as_deref(), Some("dc0a"));
        assert_eq!(pick(&v, Some("X4")).as_deref(), Some("dc0a"));
        assert_eq!(pick(&v, Some("dc")).as_deref(), Some("dc0a"));
        assert_eq!(
            pick(&v, None).as_deref(),
            Some("ffee"),
            "the last to report"
        );
        assert_eq!(pick(&v, Some("kobo")), None);
    }

    #[test]
    fn the_default_window_is_the_last_unplugged_stretch() {
        let mut v: Vec<Span> = (0..8).map(|i| span(1, i, 1000 + i * 300, 1, 0)).collect();
        v[2].usb = true;
        v[6].chg = true;
        v[7].chg = true;
        let w = select(&v, Window::Unplugged, 0);
        assert_eq!(w.iter().map(|s| s.seq).collect::<Vec<_>>(), [3, 4, 5]);
        assert_eq!(select(&v, Window::All, 0).len(), 8);
        let w = select(&v, Window::Hours(0.25), 1000 + 7 * 300);
        assert_eq!(w.iter().map(|s| s.seq).collect::<Vec<_>>(), [4, 5, 6, 7]);
    }

    #[test]
    fn spans_are_ordered_by_boot_and_seq_and_kept_once() {
        let v = vec![
            span(2, 0, 50, 1, 0),
            span(1, 1, 0, 1, 0),
            span(1, 0, 0, 1, 0),
            span(1, 1, 0, 1, 0),
        ];
        let o = ordered(v, "0a0b");
        assert_eq!(
            o.iter()
                .map(|s| (s.boot.unwrap(), s.seq))
                .collect::<Vec<_>>(),
            [(1, 0), (1, 1), (2, 0)]
        );
    }

    #[test]
    fn rows_mark_resets_missing_spans_and_holes() {
        let mut v = vec![
            span(1, 0, 1000, 2, 0),
            span(1, 3, 1900, 2, 0),
            span(2, 0, 9000, 2, 0),
        ];
        v[2].rst = Some(9); // brownout
        let r = rows(&v);
        assert!(r[0].marks.is_empty());
        assert_eq!(r[1].marks, [Mark::Missing { from: 1, to: 2 }]);
        assert_eq!(
            r[2].marks,
            [
                Mark::Boot {
                    boot: 2,
                    rst: Some(9),
                    cut: true
                },
                Mark::Hole(9000 - 300 - 1900)
            ]
        );
        let s = summary(&r);
        assert_eq!((s.cuts, s.missing), (1, 2));
    }

    #[test]
    fn a_span_without_a_start_reading_uses_the_one_before() {
        let mut v = vec![
            span(1, 0, 1000, 0, 0),
            span(1, 1, 1300, 0, 0),
            span(2, 0, 1600, 0, 0),
        ];
        for s in &mut v {
            (s.mv0, s.pct0) = (None, None);
        }
        v[0].mv = 4000;
        v[1].mv = 3990;
        v[2].mv = 3980;
        let r = rows(&v);
        assert_eq!(r[0].dmv, None, "nothing before");
        assert_eq!(r[1].dmv, Some(10.0));
        assert_eq!(r[2].dmv, None, "another boot");
    }

    #[test]
    fn the_summary_adds_up_groups_and_fits_the_cost_of_each_state() {
        // 24 one-hour spans: base 12 mV/h, +60 mV/h at full clock, +24 mV/h with the radio up, the
        // light never on; every sixth span loses 1 %
        const H: u64 = 3_600_000;
        let mut v = Vec::new();
        for i in 0..24u64 {
            let hi = [0, H / 5, H / 2, H][(i % 4) as usize];
            let radio = if i % 3 == 0 { H } else { 0 };
            let mv_h = 12 + 60 * hi / H + 24 * radio / H;
            let mut s = span(1, i, 10_000 + i * 3600, mv_h, u64::from(i % 6 == 5));
            s.off = H;
            s.lk = H;
            s.hi = Some(hi);
            s.radio = Some(radio);
            v.push(s);
        }
        let r = rows(&v);
        let sum = summary(&r);
        assert_eq!(sum.n, 24);
        assert!((sum.h - 24.0).abs() < 1e-9);
        assert!((sum.pct - 4.0).abs() < 1e-9, "four spans lost 1 %");
        assert!((sum.pct_h.unwrap() - 4.0 / 24.0).abs() < 1e-9);
        // mean: 12 + 60 · (0 + 0.2 + 0.5 + 1) / 4 + 24 / 3 = 45.5 mV/h
        assert!((sum.mv - 45.5 * 24.0).abs() < 1e-9, "{}", sum.mv);
        let hi = sum.groups.iter().find(|g| g.name == "hi").unwrap();
        assert_eq!((hi.on.n, hi.off.n), (18, 6), "from a tenth of the span");
        assert!(hi.on.mv_h.unwrap() > hi.off.mv_h.unwrap());
        let rad = sum.groups.iter().find(|g| g.name == "rad").unwrap();
        assert_eq!((rad.on.n, rad.off.n), (8, 16));
        let Fit::Done {
            base, costs, r2, n, ..
        } = &sum.fit
        else {
            panic!("{:?}", sum.fit)
        };
        assert_eq!(*n, 24);
        let names: Vec<&str> = costs.iter().map(|c| c.0).collect();
        assert_eq!(names, ["hi", "rad"], "panel and light never vary");
        assert!((base - 12.0).abs() < 1e-6, "{base}");
        assert!((costs[0].1 - 60.0).abs() < 1e-6, "{costs:?}");
        assert!((costs[1].1 - 24.0).abs() < 1e-6, "{costs:?}");
        assert!((r2 - 1.0).abs() < 1e-9);
        let text = render("0a0b", Window::Unplugged, &r, &sum);
        assert!(
            text.contains("fit ≈ mV/h 12.0 +60.0·hi +24.0·rad"),
            "{text}"
        );
    }

    #[test]
    fn states_that_move_together_are_folded_and_costs_stay_positive() {
        // the panel is powered exactly while the clock is high: one cost for both
        let mut v = Vec::new();
        for i in 0..16u64 {
            let share = [0, 30_000, 150_000, 300_000][(i % 4) as usize];
            let mut s = span(1, i, 1000 + i * 300, 1 + share / 30_000, 0);
            s.hi = Some(share);
            s.pnl = Some(share);
            v.push(s);
        }
        let Fit::Done {
            costs,
            twins,
            dropped,
            ..
        } = summary(&rows(&v)).fit
        else {
            panic!("a fit")
        };
        assert_eq!(costs.len(), 1);
        assert_eq!(costs[0].0, "hi");
        assert_eq!(twins, [("pnl", "hi")]);
        assert!(dropped.is_empty());
        // the light on the spans that drain least: its cost would be negative
        for (i, s) in v.iter_mut().enumerate() {
            s.pnl = Some(0);
            s.lt = Some(if i % 4 == 0 { 300_000 } else { 0 });
            if i % 4 != 0 {
                s.mv -= 1; // the spans without the light drain more than the light's base
            }
            s.radio = Some(if i % 2 == 0 { 300_000 } else { 0 });
        }
        let Fit::Done { costs, dropped, .. } = summary(&rows(&v)).fit else {
            panic!("a fit")
        };
        assert!(dropped.contains(&"lt"), "{dropped:?} {costs:?}");
        assert!(costs.iter().all(|c| c.1 >= 0.0), "{costs:?}");
    }

    #[test]
    fn too_few_or_flat_spans_fit_nothing() {
        let v: Vec<Span> = (0..5).map(|i| span(1, i, 1000 + i * 300, 1, 0)).collect();
        assert_eq!(summary(&rows(&v)).fit, Fit::TooFew(5));
        let v: Vec<Span> = (0..12).map(|i| span(1, i, 1000 + i * 300, 1, 0)).collect();
        assert_eq!(summary(&rows(&v)).fit, Fit::Flat);
    }

    #[test]
    fn reads_old_and_new_rows_from_one_file() {
        let old = "1793995200,t,0a0b,x4,fw,ble,7,3871,3880,0,0,0,63,41200,30000,228800,0,300000,300000,30000,0,60.1";
        let new = format!(
            "{old},21500,18400,300000,40,12,14,300000,0,300000,1793995500,318,1,0,3880,64,"
        );
        let header = agentlink_proto::battery::POWER_CSV_COLUMNS.join(",");
        let spans = powerlog::parse(&format!("{header}\n{old}\n{new}\n"));
        let o = ordered(spans, "0a0b");
        assert_eq!(o.len(), 2);
        let r = rows(&o);
        assert_eq!(r[1].dmv, Some(9.0));
        let text = render("0a0b", Window::All, &r, &summary(&r));
        assert!(text.contains("100@40"), "{text}");
        assert!(text.contains("↻ boot 318 pwr ✂ log cut"), "{text}");
    }

    #[test]
    fn a_charger_wake_keeps_the_sleep_and_leaves_its_end_unknown() {
        // run A' as the old firmware logged it: boot 1 asleep 2 h unplugged, woken by the charger; boot
        // 2's first span holds the sleep and 60 s awake on the charger
        let a = span(1, 0, 10_000, 5, 1);
        let mut w = span(2, 0, 10_000 + 7260, 0, 0);
        w.rst = Some(8);
        (w.off, w.on, w.deep) = (0, 60_000, 7_200_000);
        (w.usb, w.chg) = (true, true);
        (w.mv0, w.pct0, w.mv, w.pct) = (Some(3995), Some(79), 4100, 82);
        let v = split_sleeps(vec![a, w]);
        assert_eq!(v.len(), 3);
        assert_eq!((v[1].deep, v[1].on, v[1].plugged()), (7_200_000, 0, false));
        assert_eq!(v[1].end(), End::Known(10_000 + 7200));
        assert_eq!((v[2].deep, v[2].on, v[2].plugged()), (0, 60_000, true));
        let r = rows(&v);
        assert_eq!(
            (r[1].dpct, r[1].dmv),
            (None, None),
            "the charger lifted the end"
        );
        assert_eq!((r[2].dpct, r[2].dmv), (None, None), "no start reading");
        let w = select(&v, Window::Unplugged, 0);
        assert_eq!(w.len(), 2, "the sleep is in the unplugged stretch");
        let r = rows(w);
        let sum = summary(&r);
        assert!((sum.deep_h - 2.0).abs() < 1e-9);
        assert!((sum.h - (2.0 + 300.0 / 3600.0)).abs() < 1e-9);
        assert!(
            (sum.pct - 1.0).abs() < 1e-9,
            "only the span with both readings"
        );
        assert!(render("x4", Window::Unplugged, &r, &sum).contains("☾2.0h"));
    }

    #[test]
    fn a_sleep_span_from_the_new_firmware_stands_as_it_is() {
        // the wake closes the sleep span at its first reading; on the charger that reading is 0
        let a = span(1, 0, 10_000, 5, 1);
        let mut z = span(2, 0, 10_000 + 7202, 0, 0);
        (z.off, z.on, z.deep, z.mv, z.pct) = (0, 2000, 7_200_000, 0, 0);
        let v = split_sleeps(vec![a, z.clone()]);
        assert_eq!(v.len(), 2);
        let r = rows(&v);
        assert_eq!((r[1].dpct, r[1].dmv), (None, None));
        z.mv = 3990;
        z.pct = 78;
        let r = rows(&[z]);
        assert_eq!((r[0].dpct, r[0].dmv), (Some(2.0), Some(10.0)));
    }
}
