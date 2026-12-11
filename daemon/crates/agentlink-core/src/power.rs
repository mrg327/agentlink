//! Power reports from a device core serves (POWER.md, PROTOCOL.md §6f): one CSV row per report in
//! `~/.agentlink/power-reports.csv`, which `agentlink power` reads, each span once per (device, boot,
//! seq), and the last report of each device for `agentlink status`.

use agentlink_proto::battery::{csv_header, ocv_percent, POWER_CSV, POWER_CSV_COLUMNS};
use agentlink_proto::powerlog::{self, Point};
use agentlink_proto::Power;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// Who sent a report: the device as its hello named it, and the transport it came over.
pub(crate) struct Source<'a> {
    pub uid: &'a str,
    pub board: &'a str,
    pub fw: &'a str,
    pub transport: &'a str,
}

/// What [`PowerLog::record`] did with a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recorded {
    /// Appended.
    New,
    /// A span already in the log (same device, boot and seq): not written again.
    Again,
}

#[derive(Debug)]
pub(crate) struct PowerLog {
    path: PathBuf,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    /// The file has been read: `boots` and `seen` hold what it had.
    loaded: bool,
    /// The spans of each (device, boot) in the log, for the end of a span whose `t` is 0.
    boots: HashMap<(String, u64), Vec<Point>>,
    /// (device, boot, seq) of every span in the log.
    seen: HashSet<(String, u64, u64)>,
    /// The last report per device uid, with when it came: for `agentlink status`.
    last: BTreeMap<String, Value>,
}

impl PowerLog {
    /// The log under the agentlink home.
    pub fn new(home: &Path) -> Self {
        Self::at(home.join(POWER_CSV))
    }

    pub fn at(path: PathBuf) -> Self {
        PowerLog {
            path,
            state: Mutex::default(),
        }
    }

    /// Appends the report (with the header first when the file is new or empty) unless its span is
    /// already there, and keeps it as the device's last. A span from 0.29 sent from storage with `t` 0
    /// gets `t_est` from its boot's spans before it; a live one (`bf` false) ends at `now_unix`.
    ///
    /// # Errors
    ///
    /// When the log cannot be written: the device should send the span again later.
    pub fn record(&self, src: &Source, p: &Power, now_unix: u64) -> std::io::Result<Recorded> {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !st.loaded {
            st.loaded = true;
            self.load(&mut st);
        }
        st.last.insert(
            src.uid.to_owned(),
            json!({
                "device": src.uid, "board": src.board, "fw": src.fw, "transport": src.transport,
                "at": now_unix, "ocv_pct": ocv_percent(p.mv as u32).map(round1), "report": p,
            }),
        );
        let mut t_est = None;
        let key = p.boot.map(|b| (src.uid.to_owned(), b));
        let live = p.bf == Some(false);
        if let Some(k) = &key {
            if st.seen.contains(&(k.0.clone(), k.1, p.seq)) {
                tracing::info!(
                    "power span {}.{} from {} (bf {:?}): logged before",
                    k.1,
                    p.seq,
                    src.uid,
                    p.bf
                );
                return Ok(Recorded::Again);
            }
            if !live && p.t.unwrap_or(0) == 0 {
                t_est = st
                    .boots
                    .get(k)
                    .and_then(|pts| powerlog::estimate(pts, p.seq));
            }
        }
        append(
            &self.path,
            &row(src, p, now_unix, &local_time(now_unix), t_est),
        )?;
        if let Some(k) = key {
            tracing::info!(
                "power span {}.{} from {} (bf {:?}, t {:?}, at {now_unix}): logged",
                k.1,
                p.seq,
                src.uid,
                p.bf,
                p.t
            );
            st.seen.insert((k.0.clone(), k.1, p.seq));
            // the end as powerlog::Span::point_t reads the row back
            let t = if live { now_unix } else { p.t.unwrap_or(0) };
            st.boots.entry(k).or_default().push(Point {
                seq: p.seq,
                t,
                ms: ms(p),
            });
        }
        Ok(Recorded::New)
    }

    /// Reads the spans already in the log, and moves an old header (the 0.19 columns only) to the
    /// full one. A file that cannot be read starts empty.
    fn load(&self, st: &mut State) {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        for s in powerlog::parse(&text) {
            if let Some(boot) = s.boot {
                st.seen.insert((s.device.clone(), boot, s.seq));
                st.boots
                    .entry((s.device.clone(), boot))
                    .or_default()
                    .push(Point {
                        seq: s.seq,
                        t: s.point_t(),
                        ms: s.ms(),
                    });
            }
        }
        if let Err(e) = upgrade_header(&self.path, &text) {
            tracing::warn!(
                "power log header not updated in {}: {e}",
                self.path.display()
            );
        }
    }

    /// The last report of every device that sent one since the daemon started, newest first.
    pub fn status(&self) -> Vec<Value> {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut v: Vec<Value> = st.last.values().cloned().collect();
        v.sort_by_key(|r| std::cmp::Reverse(r["at"].as_u64().unwrap_or(0)));
        v
    }
}

/// The span's length, as [`powerlog::Span::ms`] counts it.
fn ms(p: &Power) -> u64 {
    match p
        .on
        .saturating_add(p.dim)
        .saturating_add(p.off)
        .saturating_add(p.deep)
    {
        0 => powerlog::SPAN_MS,
        ms => ms,
    }
}

/// A file whose first line is the header of an older daemon (a prefix of today's) gets today's, so
/// the new columns have names; its rows stay as they are. Written beside it and renamed over it.
fn upgrade_header(path: &Path, text: &str) -> std::io::Result<()> {
    let header = csv_header();
    let Some(first) = text.lines().next() else {
        return Ok(());
    };
    if first == header || !first.starts_with("time_unix,") || !header.starts_with(first) {
        return Ok(());
    }
    let rest = text.get(first.len()..).unwrap_or_default();
    let tmp = path.with_extension("csv.tmp");
    std::fs::write(&tmp, format!("{header}{rest}"))?;
    std::fs::rename(&tmp, path)
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn local_time(unix: u64) -> String {
    chrono::DateTime::from_timestamp(unix as i64, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
        })
        .unwrap_or_default()
}

/// One CSV row: [`POWER_CSV_COLUMNS`] then the span columns. Text fields lose commas, quotes and line
/// breaks so the row needs no quoting.
fn row(src: &Source, p: &Power, now_unix: u64, time: &str, t_est: Option<u64>) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if matches!(c, ',' | '"' | '\n' | '\r') {
                    ' '
                } else {
                    c
                }
            })
            .collect()
    };
    let b = |x: bool| if x { "1" } else { "0" }.to_owned();
    let opt = |x: Option<u64>| x.map(|v| v.to_string()).unwrap_or_default();
    let ocv = ocv_percent(p.mv as u32)
        .map(|x| format!("{x:.1}"))
        .unwrap_or_default();
    let mut fields: Vec<String> = vec![
        now_unix.to_string(),
        clean(time),
        clean(src.uid),
        clean(src.board),
        clean(src.fw),
        clean(src.transport),
        p.seq.to_string(),
        p.mv.to_string(),
        p.mvf.to_string(),
        p.vin.to_string(),
        b(p.chg),
        b(p.usb),
        p.pct.to_string(),
        p.on.to_string(),
        p.dim.to_string(),
        p.off.to_string(),
        p.deep.to_string(),
        p.lk.to_string(),
        p.ble.to_string(),
        p.itvl.to_string(),
        p.nd.to_string(),
        ocv,
    ];
    debug_assert_eq!(fields.len(), POWER_CSV_COLUMNS.len());
    fields.extend([
        opt(p.hi),
        opt(p.pnl),
        opt(p.lt),
        opt(p.ltp),
        opt(p.drf),
        opt(p.tch),
        opt(p.rd),
        opt(p.ag),
        opt(p.radio),
        opt(p.t),
        opt(p.boot),
        opt(p.rst),
        p.bf.map(b).unwrap_or_default(),
        opt(p.mv0),
        opt(p.pct0),
        opt(t_est),
    ]);
    fields.join(",")
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let mut out = String::new();
    if f.metadata()?.len() == 0 {
        out.push_str(&csv_header());
        out.push('\n');
    }
    out.push_str(line);
    out.push('\n');
    f.write_all(out.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentlink_proto::battery::POWER_CSV_SPAN_COLUMNS;
    use agentlink_proto::powerlog::{End, Span};

    const SRC: Source = Source {
        uid: "0a0b0c0d0e0f1011",
        board: "x4",
        fw: "1.2.0,dirty",
        transport: "ble",
    };

    fn span(boot: u64, seq: u64, t: u64) -> Power {
        Power {
            mv: 3950,
            mvf: 3950,
            pct: 72,
            off: 300_000,
            seq,
            hi: Some(20_000),
            radio: Some(300_000),
            t: Some(t),
            boot: Some(boot),
            rst: Some(1),
            bf: Some(t == 0),
            mv0: Some(3960),
            pct0: Some(73),
            ..Power::default()
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("al-power-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir); // a leftover from an earlier run, if any
        dir.join(POWER_CSV)
    }

    #[test]
    fn row_has_every_column_in_order() {
        let r = row(
            &SRC,
            &span(318, 41, 1_796_745_600),
            1_796_745_602,
            "x",
            None,
        );
        let cols: Vec<&str> = r.split(',').collect();
        assert_eq!(
            cols.len(),
            POWER_CSV_COLUMNS.len() + POWER_CSV_SPAN_COLUMNS.len()
        );
        assert_eq!(
            cols[4], "1.2.0 dirty",
            "a comma in a field never splits the row"
        );
        let s = Span::from_row(&r).unwrap();
        assert_eq!(
            (s.boot, s.seq, s.t, s.bf),
            (Some(318), 41, Some(1_796_745_600), Some(false))
        );
        assert_eq!(
            (s.hi, s.radio, s.mv0, s.pct0),
            (Some(20_000), Some(300_000), Some(3960), Some(73))
        );
        // a report before 0.29 leaves the span columns empty
        let old = Power {
            mv: 3900,
            seq: 3,
            ..Power::default()
        };
        let r = row(&SRC, &old, 5, "", None);
        assert!(
            r.ends_with(&",".repeat(POWER_CSV_SPAN_COLUMNS.len())),
            "{r}"
        );
        assert_eq!(Span::from_row(&r).unwrap().boot, None);
    }

    #[test]
    fn a_span_sent_twice_is_written_once() {
        let path = scratch("dedupe");
        let log = PowerLog::at(path.clone());
        assert_eq!(
            log.record(&SRC, &span(318, 41, 1000), 1001).unwrap(),
            Recorded::New
        );
        assert_eq!(
            log.record(&SRC, &span(318, 41, 1000), 1400).unwrap(),
            Recorded::Again
        );
        assert_eq!(
            log.record(&SRC, &span(319, 41, 2000), 2001).unwrap(),
            Recorded::New,
            "another boot"
        );
        let other = Source { uid: "ff", ..SRC };
        assert_eq!(
            log.record(&other, &span(318, 41, 1000), 1001).unwrap(),
            Recorded::New,
            "another device"
        );
        // reports before 0.29 have no boot: each is written
        let old = Power {
            seq: 0,
            ..Power::default()
        };
        log.record(&SRC, &old, 1).unwrap();
        log.record(&SRC, &old, 2).unwrap();
        // a daemon started later reads what is there
        let again = PowerLog::at(path.clone());
        assert_eq!(
            again.record(&SRC, &span(318, 41, 1000), 9).unwrap(),
            Recorded::Again
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 1 + 5, "{text}");
        assert_eq!(text.lines().next().unwrap(), csv_header());
        assert_eq!(log.status().len(), 2, "one entry per device");
        let _ = std::fs::remove_dir_all(path.parent().unwrap()); // scratch
    }

    #[test]
    fn a_log_that_cannot_be_written_is_an_error_and_the_span_is_not_kept() {
        let path = scratch("unwritable");
        let dir = path.parent().unwrap();
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::fs::write(dir, "a file where the home should be").unwrap();
        let log = PowerLog::at(path.clone());
        let Err(e) = log.record(&SRC, &span(1, 0, 500), 501) else {
            panic!("a log that cannot be written is an error")
        };
        assert!(!e.to_string().is_empty());
        std::fs::remove_file(dir).unwrap();
        // writable again: the span sent again is new, not a duplicate
        assert_eq!(
            log.record(&SRC, &span(1, 0, 500), 900).unwrap(),
            Recorded::New
        );
        let _ = std::fs::remove_dir_all(dir); // scratch
    }

    #[test]
    fn a_span_without_a_time_is_estimated_from_its_boot() {
        let path = scratch("estimate");
        let log = PowerLog::at(path.clone());
        log.record(&SRC, &span(7, 0, 1_000_000), 1_000_001).unwrap();
        log.record(&SRC, &span(7, 2, 0), 1_000_900).unwrap(); // span 1 missing: counted as 5 min
        log.record(&SRC, &span(8, 0, 0), 1_000_901).unwrap(); // a boot with no time at all
        let spans = powerlog::parse(&std::fs::read_to_string(&path).unwrap());
        // from span 0's end: it came live, so the daemon's receive time, not its t
        assert_eq!(spans[0].end(), End::Known(1_000_001));
        assert_eq!(spans[1].end(), End::Estimated(1_000_601));
        assert_eq!(spans[2].end(), End::Unknown);
        let _ = std::fs::remove_dir_all(path.parent().unwrap()); // scratch
    }

    #[test]
    fn an_old_file_keeps_its_rows_and_gets_the_new_header() {
        let path = scratch("old");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let old_header = POWER_CSV_COLUMNS.join(",");
        let old_row = "100,t,aa,m5stopwatch,fw,ble,7,3871,3880,0,0,0,63,41200,30000,228800,0,300000,300000,30000,0,60.1";
        std::fs::write(&path, format!("{old_header}\n{old_row}\n")).unwrap();
        let log = PowerLog::at(path.clone());
        log.record(&SRC, &span(1, 0, 500), 501).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines, [csv_header().as_str(), old_row, lines[2]]);
        let spans = powerlog::parse(&text);
        assert_eq!(spans.len(), 2);
        assert_eq!((spans[0].seq, spans[0].boot), (7, None));
        assert_eq!(spans[1].boot, Some(1));
        let _ = std::fs::remove_dir_all(path.parent().unwrap()); // scratch
    }
}
