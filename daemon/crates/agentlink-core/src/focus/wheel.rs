//! Watch scroll for terminals with no scroll API (Terminal.app, iTerm, Windows Terminal): the
//! daemon posts the same wheel events a mouse would, straight to the session's own window.
//!
//! Only the focused session's window is ever a target: on macOS `AppleScript` must report the
//! terminal frontmost with the session's tty in its selected tab, on Windows the foreground window
//! must belong to the session's WindowsTerminal.exe. The events go to that process (macOS
//! `CGEventPostToPid` at the window's centre) or that window (Windows `PostMessage WM_MOUSEWHEEL`),
//! never to whatever sits under the pointer, and the pointer does not move. Only wheel events are
//! sent, never keys or device text (DESIGN §9); the terminal decides what a wheel means, as it does
//! for a real mouse. There is no API to read the text, so the position is the daemon's estimate and
//! there is never a preview.
//!
//! macOS needs the Accessibility permission (posting events) and Automation for the terminal (the
//! `AppleScript` check). Without them a scroll is `Unsupported` and the log says what to allow.

use super::{FocusError, Outer};
use crate::registry::HostCtx;
use agentlink_proto::{ScrollPos, ScrollUnit};
use std::sync::atomic::{AtomicBool, Ordering};

use super::scroll::Tracked;

/// What `end` (`ToEnd`) moves, in lines: more than any scrollback the wheel will walk.
pub const TO_END_LINES: i64 = 10_000;
/// Screen height assumed for `Pages` when the terminal cannot report it.
pub const DEFAULT_ROWS: u64 = 24;
/// One `WM_MOUSEWHEEL` carries an `i16`: at most this much (270 notches of `WHEEL_DELTA`).
pub const MAX_WHEEL_MSG: i64 = 120 * 270;

/// The terminals this driver scrolls.
pub fn supported(outer: &Outer) -> bool {
    matches!(
        outer,
        Outer::AppleTerminal | Outer::App("iTerm") | Outer::WindowsTerminal
    )
}

/// Lines to move (negative = up, older), from a clamped command and the window's height.
pub fn lines(unit: ScrollUnit, delta: i64, rows: Option<u64>) -> i64 {
    match unit {
        ScrollUnit::Lines => delta,
        ScrollUnit::Pages => {
            let rows = rows.unwrap_or(DEFAULT_ROWS).clamp(1, 500) as i64;
            delta.saturating_mul(rows)
        }
        ScrollUnit::ToEnd => delta.signum() * TO_END_LINES,
    }
}

/// `WM_MOUSEWHEEL` deltas for `lines` (negative = up) when one notch scrolls `per_notch` lines:
/// positive rotates away from the user (up), split so each fits a message.
#[cfg_attr(
    not(any(windows, test)),
    expect(dead_code, reason = "used by the Windows backend")
)]
pub fn wheel_deltas(lines: i64, per_notch: u32) -> Vec<i16> {
    let per = i64::from(per_notch.clamp(1, 100));
    let mut left = -lines.clamp(-TO_END_LINES, TO_END_LINES) * 120 / per;
    let mut out = Vec::new();
    while left != 0 {
        let step = left.clamp(-MAX_WHEEL_MSG, MAX_WHEEL_MSG);
        out.push(step as i16);
        left -= step;
    }
    out
}

/// The session's window, found focused, with its position key and height in rows.
pub struct Found<W> {
    pub win: W,
    pub key: String,
    pub rows: Option<u64>,
}

/// Finds the focused session's window and posts wheel events at it.
pub trait Backend {
    type Win;
    /// The session's window if, and only if, it is the focused one (`NoWindow` otherwise).
    fn find(&self, outer: &Outer, ctx: &HostCtx) -> Result<Found<Self::Win>, FocusError>;
    /// Moves the window by `lines` (negative = up).
    fn post(&self, win: &Self::Win, lines: i64) -> Result<(), FocusError>;
}

pub fn scroll_with<B: Backend>(
    b: &B,
    outer: &Outer,
    ctx: &HostCtx,
    tracked: &Tracked,
    unit: ScrollUnit,
    delta: i64,
) -> Result<ScrollPos, FocusError> {
    if !supported(outer) {
        return Err(FocusError::Unsupported);
    }
    let f = b.find(outer, ctx)?;
    let n = lines(unit, delta, f.rows);
    if n != 0 {
        b.post(&f.win, n)?;
    }
    let key = format!("wheel:{}", f.key);
    let above = if unit == ScrollUnit::ToEnd && delta > 0 {
        tracked.set(&key, 0);
        0
    } else {
        tracked.apply(&key, n, None)
    };
    Ok(ScrollPos {
        lines_above: above,
        at_bottom: above == 0,
        total: None,
        preview: None,
    })
}

pub fn scroll(
    outer: &Outer,
    ctx: &HostCtx,
    tracked: &Tracked,
    unit: ScrollUnit,
    delta: i64,
) -> Result<ScrollPos, FocusError> {
    scroll_with(&System, outer, ctx, tracked, unit, delta)
}

/// A missing permission: warned once with what to allow, then only at debug level (a scroll burst
/// would repeat it every 50 ms).
fn hint(once: &AtomicBool, msg: &str) -> FocusError {
    if once.swap(true, Ordering::Relaxed) {
        tracing::debug!("scroll: {msg}");
    } else {
        tracing::warn!("scroll: {msg}");
    }
    FocusError::Unsupported
}

#[cfg_attr(
    not(any(target_os = "macos", test)),
    expect(dead_code, reason = "used by the macOS backend")
)]
static ACCESSIBILITY_HINT: AtomicBool = AtomicBool::new(false);
static AUTOMATION_HINT: AtomicBool = AtomicBool::new(false);
#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "used by the Windows backend")
)]
static ELEVATED_HINT: AtomicBool = AtomicBool::new(false);

#[cfg_attr(
    not(any(target_os = "macos", test)),
    expect(dead_code, reason = "used by the macOS backend")
)]
const ACCESSIBILITY: &str = "watch scroll needs the Accessibility permission: enable agentlinkd \
    (or the app that started it) under System Settings > Privacy & Security > Accessibility";

// ---- macOS: which window is in front (AppleScript), pure parts ----

const TERMINAL_FRONT: &str = r#"on run argv
    set targetTTY to item 1 of argv
    if application "Terminal" is not running then return "back"
    tell application "Terminal"
        if not frontmost then return "back"
        if (count of windows) is 0 then return "back"
        set t to selected tab of front window
        if tty of t is not targetTTY then return "other"
        return "ok " & (number of rows of t)
    end tell
end run"#;

const ITERM_FRONT: &str = r#"on run argv
    set targetTTY to item 1 of argv
    if application "iTerm" is not running then return "back"
    tell application "iTerm"
        if not frontmost then return "back"
        set w to current window
        if w is missing value then return "back"
        set s to current session of w
        if tty of s is not targetTTY then return "other"
        return "ok " & (rows of s)
    end tell
end run"#;

/// `osascript` args asking whether `tty`'s tab is the one in front; the tty goes in as `argv`.
/// Also the terminal's name in System Settings and its owner name in the window list.
#[cfg_attr(
    not(any(target_os = "macos", test)),
    expect(dead_code, reason = "used by the macOS backend")
)]
pub fn front_args(outer: &Outer, tty: &str) -> Option<(Vec<String>, &'static str, &'static str)> {
    let (script, app, owner) = match outer {
        Outer::AppleTerminal => (TERMINAL_FRONT, "Terminal", "Terminal"),
        Outer::App("iTerm") => (ITERM_FRONT, "iTerm", "iTerm2"),
        _ => return None,
    };
    let mut a = super::args(["-e"]);
    a.push(script.to_owned());
    a.push(tty.to_owned());
    Some((a, app, owner))
}

/// The front check's answer: the window's rows when the session's tab is in front.
#[cfg_attr(
    not(any(target_os = "macos", test)),
    expect(dead_code, reason = "used by the macOS backend")
)]
pub fn front_result(out: &super::Out, app: &str) -> Result<Option<u64>, FocusError> {
    if !out.ok {
        if out.stderr.contains("-1743") {
            return Err(hint(
                &AUTOMATION_HINT,
                &format!(
                    "watch scroll needs Automation for {app}: enable agentlinkd (or the app that \
                     started it) under System Settings > Privacy & Security > Automation > {app}"
                ),
            ));
        }
        return Err(FocusError::Internal(format!(
            "osascript: {}",
            out.stderr.trim()
        )));
    }
    let s = out.stdout.trim();
    match s.strip_prefix("ok") {
        Some(rows) => Ok(rows.trim().parse().ok()),
        None if s == "back" || s == "other" => Err(FocusError::NoWindow),
        None => Err(FocusError::Internal(format!("{app} front check: {s}"))),
    }
}

pub struct System;

#[cfg(target_os = "macos")]
impl Backend for System {
    type Win = mac::Win;
    fn find(&self, outer: &Outer, ctx: &HostCtx) -> Result<Found<mac::Win>, FocusError> {
        if front_args(outer, "").is_none() {
            return Err(FocusError::Unsupported);
        }
        let tty = ctx
            .tty
            .as_deref()
            .filter(|t| super::valid_tty(t))
            .ok_or(FocusError::NoWindow)?;
        let (a, app, owner) = front_args(outer, tty).ok_or(FocusError::Unsupported)?;
        if !mac::access() {
            return Err(hint(&ACCESSIBILITY_HINT, ACCESSIBILITY));
        }
        let rows = front_result(&super::run("osascript", &a)?, app)?;
        let win = mac::front_window(owner).ok_or(FocusError::NoWindow)?;
        Ok(Found {
            win,
            key: tty.to_owned(),
            rows,
        })
    }
    fn post(&self, win: &mac::Win, lines: i64) -> Result<(), FocusError> {
        mac::post(win, lines)
    }
}

#[cfg(windows)]
impl Backend for System {
    type Win = super::windows_terminal::WheelTarget;
    fn find(&self, outer: &Outer, ctx: &HostCtx) -> Result<Found<Self::Win>, FocusError> {
        if *outer != Outer::WindowsTerminal {
            return Err(FocusError::Unsupported);
        }
        let win = super::windows_terminal::wheel_target(ctx)?;
        Ok(Found {
            key: win.key(),
            win,
            rows: None,
        })
    }
    fn post(&self, win: &Self::Win, lines: i64) -> Result<(), FocusError> {
        let deltas = wheel_deltas(lines, super::windows_terminal::lines_per_notch());
        super::windows_terminal::post_wheel(win, &deltas).map_err(|e| {
            tracing::debug!("scroll: PostMessage failed: {e}");
            hint(
                &ELEVATED_HINT,
                "Windows refused the wheel message: the terminal may run elevated (as \
                 administrator) while agentlinkd does not",
            )
        })
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
impl Backend for System {
    type Win = ();
    fn find(&self, _: &Outer, _: &HostCtx) -> Result<Found<()>, FocusError> {
        Err(FocusError::Unsupported)
    }
    fn post(&self, _: &(), _: i64) -> Result<(), FocusError> {
        Err(FocusError::Unsupported)
    }
}

#[cfg(target_os = "macos")]
mod mac {
    #![expect(
        unsafe_code,
        reason = "CoreGraphics FFI: the window list and posting wheel events to a process"
    )]

    use super::FocusError;
    use std::ffi::{c_char, c_void, CStr};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }
    type Ref = *const c_void;
    type Ev = *mut c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        static kCGWindowOwnerPID: Ref;
        static kCGWindowOwnerName: Ref;
        static kCGWindowLayer: Ref;
        static kCGWindowBounds: Ref;
        static kCGWindowNumber: Ref;
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> Ref;
        fn CGRectMakeWithDictionaryRepresentation(dict: Ref, rect: *mut CGRect) -> bool;
        fn CGEventCreateScrollWheelEvent(src: Ref, units: u32, count: u32, w1: i32, ...) -> Ev;
        fn CGEventSetLocation(e: Ev, at: CGPoint);
        fn CGEventSetIntegerValueField(e: Ev, field: u32, v: i64);
        fn CGEventPostToPid(pid: i32, e: Ev);
        fn CGPreflightPostEventAccess() -> bool;
        fn CGRequestPostEventAccess() -> bool;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(p: Ref);
        fn CFArrayGetCount(a: Ref) -> isize;
        fn CFArrayGetValueAtIndex(a: Ref, i: isize) -> Ref;
        fn CFDictionaryGetValue(d: Ref, k: Ref) -> Ref;
        fn CFNumberGetValue(n: Ref, ty: isize, out: *mut c_void) -> bool;
        fn CFStringGetCString(s: Ref, buf: *mut c_char, len: isize, enc: u32) -> bool;
    }

    const ON_SCREEN_ONLY: u32 = 1;
    const EXCLUDE_DESKTOP: u32 = 16;
    const SINT64: isize = 4; // kCFNumberSInt64Type
    const UTF8: u32 = 0x0800_0100;
    const UNIT_LINE: u32 = 1;
    const WINDOW_UNDER_POINTER: u32 = 91;
    const WINDOW_THAT_CAN_HANDLE: u32 = 92;

    pub struct Win {
        pid: i32,
        number: i64,
        bounds: CGRect,
    }

    static ASKED: AtomicBool = AtomicBool::new(false);

    /// Whether this process may post events; the first refusal shows the system prompt once.
    pub fn access() -> bool {
        // SAFETY: plain queries of the TCC state.
        unsafe {
            CGPreflightPostEventAccess()
                || (!ASKED.swap(true, Ordering::Relaxed) && CGRequestPostEventAccess())
        }
    }

    /// # Safety
    /// `d` is a live `CFDictionary` and `k` one of its `CFString` keys.
    unsafe fn num(d: Ref, k: Ref) -> Option<i64> {
        let mut v = 0i64;
        // SAFETY: the caller's guarantee; a null value is checked before it is read.
        unsafe {
            let n = CFDictionaryGetValue(d, k);
            (!n.is_null() && CFNumberGetValue(n, SINT64, (&raw mut v).cast::<c_void>()))
                .then_some(v)
        }
    }

    /// # Safety
    /// As for `num`.
    unsafe fn string(d: Ref, k: Ref) -> Option<String> {
        let mut buf: [c_char; 256] = [0; 256];
        // SAFETY: the caller's guarantee; CoreFoundation writes a NUL-terminated string of at most
        // `buf.len()` bytes or reports failure.
        unsafe {
            let s = CFDictionaryGetValue(d, k);
            if s.is_null() || !CFStringGetCString(s, buf.as_mut_ptr(), buf.len() as isize, UTF8) {
                return None;
            }
            Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
        }
    }

    /// The frontmost normal window of the app named `owner` (window list order is front to back).
    /// Owner name, pid, layer and bounds need no Screen Recording permission.
    pub fn front_window(owner: &str) -> Option<Win> {
        // SAFETY: the copied array is released below; every value read from it is checked for null
        // and used only while the array is alive.
        unsafe {
            let list = CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0);
            if list.is_null() {
                return None;
            }
            let mut found = None;
            for i in 0..CFArrayGetCount(list) {
                let d = CFArrayGetValueAtIndex(list, i);
                if d.is_null()
                    || num(d, kCGWindowLayer) != Some(0)
                    || string(d, kCGWindowOwnerName).as_deref() != Some(owner)
                {
                    continue;
                }
                let (Some(pid), Some(number)) =
                    (num(d, kCGWindowOwnerPID), num(d, kCGWindowNumber))
                else {
                    continue;
                };
                let b = CFDictionaryGetValue(d, kCGWindowBounds);
                let mut bounds = CGRect::default();
                if b.is_null() || !CGRectMakeWithDictionaryRepresentation(b, &raw mut bounds) {
                    continue;
                }
                found = Some(Win {
                    pid: pid as i32,
                    number,
                    bounds,
                });
                break;
            }
            CFRelease(list);
            found
        }
    }

    /// One line-unit wheel event at the window's centre, posted to its process only: whatever is
    /// under the user's pointer never sees it, and the pointer does not move.
    pub fn post(w: &Win, lines: i64) -> Result<(), FocusError> {
        let at = CGPoint {
            x: w.bounds.origin.x + w.bounds.size.width / 2.0,
            y: w.bounds.origin.y + w.bounds.size.height / 2.0,
        };
        // CoreGraphics: positive scrolls towards the top; ours is positive = down.
        let count = (-lines).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        // SAFETY: one wheel axis, so one variadic argument; the event is ours and released here.
        unsafe {
            let e = CGEventCreateScrollWheelEvent(std::ptr::null(), UNIT_LINE, 1, count);
            if e.is_null() {
                return Err(FocusError::Internal("CGEvent create failed".into()));
            }
            CGEventSetLocation(e, at);
            CGEventSetIntegerValueField(e, WINDOW_UNDER_POINTER, w.number);
            CGEventSetIntegerValueField(e, WINDOW_THAT_CAN_HANDLE, w.number);
            CGEventPostToPid(w.pid, e);
            CFRelease(e);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Records what would be posted; never touches a real window.
    #[derive(Default)]
    struct Fake {
        find: Mutex<Option<FocusError>>,
        rows: Option<u64>,
        posted: Mutex<Vec<i64>>,
    }

    impl Backend for Fake {
        type Win = ();
        fn find(&self, _: &Outer, _: &HostCtx) -> Result<Found<()>, FocusError> {
            if let Some(e) = self.find.lock().unwrap().take() {
                return Err(e);
            }
            Ok(Found {
                win: (),
                key: "/dev/ttys003".into(),
                rows: self.rows,
            })
        }
        fn post(&self, (): &(), lines: i64) -> Result<(), FocusError> {
            self.posted.lock().unwrap().push(lines);
            Ok(())
        }
    }

    fn go(b: &Fake, t: &Tracked, outer: &Outer, unit: ScrollUnit, delta: i64) -> ScrollPos {
        scroll_with(b, outer, &HostCtx::default(), t, unit, delta).unwrap()
    }

    #[test]
    fn wheel_moves_by_lines_pages_and_to_the_end() {
        let b = Fake {
            rows: Some(40),
            ..Default::default()
        };
        let t = Tracked::default();
        let p = go(&b, &t, &Outer::AppleTerminal, ScrollUnit::Lines, -3);
        assert_eq!((p.lines_above, p.at_bottom), (3, false));
        assert_eq!(p.preview, None, "no text API: never a preview");
        let p = go(&b, &t, &Outer::App("iTerm"), ScrollUnit::Pages, -1);
        assert_eq!(p.lines_above, 43, "a page is the window's rows");
        let p = go(&b, &t, &Outer::WindowsTerminal, ScrollUnit::ToEnd, 1);
        assert_eq!((p.lines_above, p.at_bottom), (0, true));
        assert_eq!(*b.posted.lock().unwrap(), vec![-3, -40, TO_END_LINES]);
        // already at the bottom: a zero move posts nothing
        go(&b, &t, &Outer::AppleTerminal, ScrollUnit::Lines, 0);
        assert_eq!(b.posted.lock().unwrap().len(), 3);
    }

    #[test]
    fn nothing_is_posted_unless_the_sessions_window_is_in_front() {
        let t = Tracked::default();
        for e in [FocusError::NoWindow, FocusError::Unsupported] {
            let b = Fake::default();
            *b.find.lock().unwrap() = Some(e);
            let r = scroll_with(
                &b,
                &Outer::AppleTerminal,
                &HostCtx::default(),
                &t,
                ScrollUnit::Lines,
                -3,
            );
            r.unwrap_err();
            assert!(b.posted.lock().unwrap().is_empty());
        }
        // terminals this driver does not know never reach the backend
        let b = Fake::default();
        for outer in [
            Outer::Unknown,
            Outer::App("Visual Studio Code"),
            Outer::Linux,
        ] {
            assert!(matches!(
                scroll_with(&b, &outer, &HostCtx::default(), &t, ScrollUnit::Lines, -3),
                Err(FocusError::Unsupported)
            ));
        }
        assert!(b.posted.lock().unwrap().is_empty());
    }

    #[test]
    fn pages_without_a_height_assume_a_default_screen() {
        assert_eq!(lines(ScrollUnit::Pages, 2, None), 2 * DEFAULT_ROWS as i64);
        assert_eq!(lines(ScrollUnit::Pages, -1, Some(0)), -1);
        assert_eq!(lines(ScrollUnit::ToEnd, -1, None), -TO_END_LINES);
        assert_eq!(lines(ScrollUnit::ToEnd, 0, None), 0);
    }

    #[test]
    fn windows_wheel_deltas_split_into_messages() {
        assert_eq!(
            wheel_deltas(-3, 3),
            vec![120],
            "3 lines up = one notch away"
        );
        assert_eq!(wheel_deltas(1, 3), vec![-40]);
        assert_eq!(wheel_deltas(0, 3), Vec::<i16>::new());
        assert_eq!(
            wheel_deltas(-6, 0),
            vec![720],
            "0 lines per notch counts as 1"
        );
        let d = wheel_deltas(TO_END_LINES, 1);
        assert!(d.iter().all(|&v| v < 0 && i64::from(v) >= -MAX_WHEEL_MSG));
        assert_eq!(
            d.iter().map(|&v| i64::from(v)).sum::<i64>(),
            -TO_END_LINES * 120
        );
        assert_eq!(
            wheel_deltas(i64::MIN, 3)
                .iter()
                .map(|&v| i64::from(v))
                .sum::<i64>(),
            TO_END_LINES * 40
        );
    }

    fn out(ok: bool, stdout: &str, stderr: &str) -> super::super::Out {
        super::super::Out {
            ok,
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    #[test]
    fn the_front_check_passes_the_tty_as_argv_and_reads_rows() {
        let (a, app, owner) = front_args(&Outer::AppleTerminal, "/dev/ttys003").unwrap();
        assert_eq!((app, owner), ("Terminal", "Terminal"));
        assert_eq!(a.len(), 3);
        assert!(a[1].starts_with("on run argv") && !a[1].contains("ttys003"));
        assert_eq!(a[2], "/dev/ttys003");
        let (a, _, owner) = front_args(&Outer::App("iTerm"), "/dev/ttys004").unwrap();
        assert_eq!(owner, "iTerm2");
        assert!(a[1].contains("current session"));
        assert!(front_args(&Outer::WindowsTerminal, "/dev/ttys1").is_none());

        assert_eq!(
            front_result(&out(true, "ok 48\n", ""), "Terminal").unwrap(),
            Some(48)
        );
        for s in ["back", "other"] {
            assert!(matches!(
                front_result(&out(true, s, ""), "Terminal"),
                Err(FocusError::NoWindow)
            ));
        }
        assert!(matches!(
            front_result(
                &out(false, "", "execution error: Not authorized (-1743)"),
                "Terminal"
            ),
            Err(FocusError::Unsupported)
        ));
        assert!(matches!(
            front_result(&out(false, "", "boom"), "iTerm"),
            Err(FocusError::Internal(_))
        ));
    }
}
