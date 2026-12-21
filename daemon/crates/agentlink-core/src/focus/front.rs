//! macOS: is a session the one in the front window? (PRESENCE.md section 3)
//!
//! The frontmost app comes from `lsappinfo` (no permission). Then, by what is in front:
//! - the GitHub Copilot app: the route of its focused window, read with Accessibility from the web
//!   view's `AXURL` (`tauri://localhost/chats/<id>`, `/projects/<id>`, …). A route names the
//!   session itself or one of its workspaces (the app's `~/.copilot/data.db`
//!   `workspace_session_aliases`);
//! - Terminal and `iTerm2`: the tty of the selected tab of the front window (`osascript`);
//! - kitty: its own remote control, as before.
//!
//! Any other app in front: no session is. Whatever cannot be read is unknown, which presence
//! treats as not focused: the session is held as before.

use super::{args, run, select_outer, tmux, valid_tty, HostCtx, Outer};
use std::collections::HashMap;
use std::sync::Mutex;

pub const COPILOT_APP: &str = "com.github.githubapp";
const TERMINAL: &str = "com.apple.Terminal";
const ITERM: &str = "com.googlecode.iterm2";
const KITTY: &str = "net.kovidgoyal.kitty";

/// What the screen shows. Faked in tests.
pub trait Screen {
    /// Bundle id and pid of the frontmost app.
    fn front(&self) -> Option<(String, i32)>;
    /// The route of the Copilot app's focused window (its web view's URL).
    fn app_route(&self, pid: i32) -> Option<String>;
    /// The app's workspace ids for Copilot session `id`; `None` when they cannot be read.
    fn workspaces(&self, id: &str) -> Option<Vec<String>>;
    /// The tty of the selected tab of the front window of Terminal or iTerm2 (`bundle`).
    fn tab_tty(&self, bundle: &str) -> Option<String>;
    /// kitty's own answer for the session's window.
    fn kitty(&self, ctx: &HostCtx) -> Option<bool>;
}

/// Whether `ctx`'s session is in the front window (`None`: cannot tell), and how that was found out.
pub fn focused(ctx: &HostCtx, s: &dyn Screen) -> (Option<bool>, &'static str) {
    let kitty_session = select_outer(ctx, "macos") == Outer::Kitty && tmux::pane(ctx).is_none();
    let Some((bundle, pid)) = s.front() else {
        return if kitty_session {
            (s.kitty(ctx), "kitty")
        } else {
            (None, "none")
        };
    };
    if let Some(id) = desktop_id(ctx) {
        if bundle != COPILOT_APP {
            return (Some(false), "front-app");
        }
        let Some(route) = s.app_route(pid) else {
            return (None, "copilot-app");
        };
        let ids = route_ids(&route);
        if ids.iter().any(|r| r.eq_ignore_ascii_case(id)) {
            return (Some(true), "copilot-app");
        }
        if ids.is_empty() {
            return (Some(false), "copilot-app"); // settings, home, a list: no session
        }
        return match s.workspaces(id) {
            Some(ws) => (
                Some(
                    ids.iter()
                        .any(|r| ws.iter().any(|w| w.eq_ignore_ascii_case(r))),
                ),
                "copilot-app",
            ),
            None => (None, "copilot-app"),
        };
    }
    let Some(tty) = ctx.tty.as_deref().filter(|t| valid_tty(t)) else {
        return (None, "none");
    };
    match bundle.as_str() {
        KITTY if kitty_session => (s.kitty(ctx), "kitty"),
        KITTY => (Some(false), "kitty"),
        // the tab shows the tmux client's tty, not the pane's
        TERMINAL | ITERM if tmux::pane(ctx).is_some() => (None, "tmux"),
        TERMINAL | ITERM => (
            s.tab_tty(&bundle).map(|t| t == tty),
            if bundle == TERMINAL {
                "terminal"
            } else {
                "iterm"
            },
        ),
        _ => (Some(false), "front-app"),
    }
}

/// The Copilot session id of a session with no terminal (the desktop app).
fn desktop_id(ctx: &HostCtx) -> Option<&str> {
    ctx.tty
        .is_none()
        .then_some(())
        .and(ctx.inbox.as_deref())?
        .strip_prefix("copilot:")
        .filter(|id| is_uuid(id))
}

fn is_uuid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The UUIDs in a route's path (`tauri://localhost/projects/<id>?tab=x` → `[<id>]`). Pure.
pub fn route_ids(url: &str) -> Vec<&str> {
    let path = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = path.split(['?', '#']).next().unwrap_or("");
    path.split('/').filter(|s| is_uuid(s)).collect()
}

/// `lsappinfo info -only bundleid -only pid` output → bundle id and pid. Pure.
pub fn parse_lsappinfo(out: &str) -> Option<(String, i32)> {
    let mut bundle = None;
    let mut pid = None;
    for line in out.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim().trim_matches('"') {
            "CFBundleIdentifier" => bundle = Some(v.trim().trim_matches('"').to_owned()),
            "pid" => pid = v.trim().parse().ok(),
            _ => {}
        }
    }
    Some((bundle.filter(|b| !b.is_empty())?, pid?))
}

const TERMINAL_TAB: &str = r#"tell application "Terminal"
    if (count of windows) is 0 then return ""
    return tty of selected tab of front window
end tell"#;

const ITERM_TAB: &str = r#"tell application "iTerm"
    set w to current window
    if w is missing value then return ""
    return tty of current session of w
end tell"#;

/// The Copilot app's data directory: `$COPILOT_HOME`, else `~/.copilot`.
fn copilot_db() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("COPILOT_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".copilot"))
        })?;
    Some(dir.join("data.db"))
}

/// Workspace ids already read; an alias never changes once the app made it.
static ALIASES: Mutex<Option<HashMap<String, Vec<String>>>> = Mutex::new(None);

pub struct System;

impl Screen for System {
    fn front(&self) -> Option<(String, i32)> {
        let asn = run("lsappinfo", &args(["front"])).ok()?;
        let asn = asn.stdout.trim();
        if !asn.starts_with("ASN:") {
            return None;
        }
        let out = run(
            "lsappinfo",
            &args(["info", "-only", "bundleid", "-only", "pid", asn]),
        )
        .ok()?;
        parse_lsappinfo(&out.stdout)
    }

    fn app_route(&self, pid: i32) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            ax::route(pid)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = pid;
            None
        }
    }

    fn workspaces(&self, id: &str) -> Option<Vec<String>> {
        if !is_uuid(id) {
            return None;
        }
        if let Some(ws) = ALIASES.lock().ok()?.as_ref().and_then(|m| m.get(id)) {
            return Some(ws.clone());
        }
        let db = copilot_db()?;
        // `id` is a checked UUID: nothing else reaches the query text
        let q =
            format!("select workspace_id from workspace_session_aliases where session_id='{id}';");
        let out = run(
            "/usr/bin/sqlite3",
            &["-readonly".to_owned(), db.to_string_lossy().into_owned(), q],
        )
        .ok()
        .filter(|o| o.ok)?;
        let ws: Vec<String> = out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| is_uuid(l))
            .map(str::to_owned)
            .collect();
        if !ws.is_empty() {
            ALIASES
                .lock()
                .ok()?
                .get_or_insert_with(HashMap::new)
                .insert(id.to_owned(), ws.clone());
        }
        Some(ws)
    }

    fn tab_tty(&self, bundle: &str) -> Option<String> {
        let script = match bundle {
            TERMINAL => TERMINAL_TAB,
            ITERM => ITERM_TAB,
            _ => return None,
        };
        let mut a = args(["-e"]);
        a.push(script.to_owned());
        let out = run("osascript", &a).ok().filter(|o| o.ok)?;
        Some(out.stdout.trim().to_owned()).filter(|t| valid_tty(t))
    }

    fn kitty(&self, ctx: &HostCtx) -> Option<bool> {
        super::kitty_focused(ctx)
    }
}

#[cfg(target_os = "macos")]
mod ax {
    #![expect(
        unsafe_code,
        reason = "Accessibility FFI: the route of the Copilot app's focused window"
    )]

    use std::ffi::{c_char, c_void, CStr, CString};

    type Ref = *const c_void;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXUIElementCreateApplication(pid: i32) -> Ref;
        fn AXUIElementSetMessagingTimeout(e: Ref, secs: f32) -> i32;
        fn AXUIElementCopyAttributeValue(e: Ref, attr: Ref, out: *mut Ref) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(p: Ref);
        fn CFGetTypeID(p: Ref) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFURLGetTypeID() -> usize;
        fn CFURLGetString(u: Ref) -> Ref;
        fn CFArrayGetCount(a: Ref) -> isize;
        fn CFArrayGetValueAtIndex(a: Ref, i: isize) -> Ref;
        fn CFStringCreateWithCString(alloc: Ref, s: *const c_char, enc: u32) -> Ref;
        fn CFStringGetCString(s: Ref, buf: *mut c_char, len: isize, enc: u32) -> bool;
    }

    const UTF8: u32 = 0x0800_0100;
    /// The app's web view sits a few levels under its window.
    const DEPTH: usize = 8;
    /// Elements visited at most, so a busy window cannot make the probe slow.
    const BUDGET: usize = 400;

    /// A CoreFoundation object this code owns (a Create or Copy result).
    struct Owned(Ref);
    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: an object this code owns, released once.
                unsafe { CFRelease(self.0) }
            }
        }
    }

    fn cfstr(s: &str) -> Option<Owned> {
        let c = CString::new(s).ok()?;
        // SAFETY: a NUL-terminated string; the result is owned.
        let r = unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) };
        (!r.is_null()).then_some(Owned(r))
    }

    /// # Safety
    /// `e` is a live `AXUIElement`.
    unsafe fn attr(e: Ref, name: &str) -> Option<Owned> {
        let name = cfstr(name)?;
        let mut out: Ref = std::ptr::null();
        // SAFETY: the caller's guarantee; a copied value is owned.
        let err = unsafe { AXUIElementCopyAttributeValue(e, name.0, &raw mut out) };
        (err == 0 && !out.is_null()).then_some(Owned(out))
    }

    /// # Safety
    /// `r` is a live CoreFoundation object.
    unsafe fn text(r: Ref) -> Option<String> {
        // SAFETY: the caller's guarantee; `CFURLGetString` does not transfer ownership, and
        // CoreFoundation writes a NUL-terminated string of at most `buf.len()` bytes or fails.
        unsafe {
            let s = if CFGetTypeID(r) == CFURLGetTypeID() {
                CFURLGetString(r)
            } else {
                r
            };
            if s.is_null() || CFGetTypeID(s) != CFStringGetTypeID() {
                return None;
            }
            let mut buf: [c_char; 1024] = [0; 1024];
            if !CFStringGetCString(s, buf.as_mut_ptr(), buf.len() as isize, UTF8) {
                return None;
            }
            Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
        }
    }

    /// # Safety
    /// `e` is a live `AXUIElement`.
    unsafe fn web_url(e: Ref, depth: usize, budget: &mut usize) -> Option<String> {
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        // SAFETY: the caller's guarantee; children are used only while their array is alive.
        unsafe {
            let role = attr(e, "AXRole").and_then(|r| text(r.0));
            if role.as_deref() == Some("AXWebArea") {
                return attr(e, "AXURL").and_then(|u| text(u.0));
            }
            if depth == 0 {
                return None;
            }
            let kids = attr(e, "AXChildren")?;
            if CFGetTypeID(kids.0) != CFArrayGetTypeID() {
                return None;
            }
            for i in 0..CFArrayGetCount(kids.0) {
                let k = CFArrayGetValueAtIndex(kids.0, i);
                if k.is_null() {
                    continue;
                }
                if let Some(u) = web_url(k, depth - 1, budget) {
                    return Some(u);
                }
            }
            None
        }
    }

    /// The URL of the web view in app `pid`'s focused window. `None` without the Accessibility
    /// permission (it is never asked for here; watch scroll asks for it).
    pub fn route(pid: i32) -> Option<String> {
        // SAFETY: plain AX queries on an element this code owns.
        unsafe {
            if !AXIsProcessTrusted() {
                return None;
            }
            let app = Owned(AXUIElementCreateApplication(pid));
            if app.0.is_null() {
                return None;
            }
            AXUIElementSetMessagingTimeout(app.0, 0.5);
            let win = attr(app.0, "AXFocusedWindow")?;
            let mut budget = BUDGET;
            web_url(win.0, DEPTH, &mut budget)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const ME: &str = "48a7b551-bf70-4b65-8093-e9bed0294ff5";
    const MY_WS: &str = "dc6ab00e-56a4-4117-a82f-80093b516015";
    const OTHER: &str = "cf0b9070-b918-43a4-bf83-38dcb7b7bdc0";

    #[derive(Default)]
    struct Fake {
        front: Option<(&'static str, i32)>,
        route: Option<&'static str>,
        workspaces: Option<Vec<&'static str>>,
        tab: Option<&'static str>,
        kitty: Option<bool>,
    }

    impl Screen for Fake {
        fn front(&self) -> Option<(String, i32)> {
            self.front.map(|(b, p)| (b.to_owned(), p))
        }
        fn app_route(&self, _: i32) -> Option<String> {
            self.route.map(str::to_owned)
        }
        fn workspaces(&self, _: &str) -> Option<Vec<String>> {
            self.workspaces
                .as_ref()
                .map(|v| v.iter().map(ToString::to_string).collect())
        }
        fn tab_tty(&self, _: &str) -> Option<String> {
            self.tab.map(str::to_owned)
        }
        fn kitty(&self, _: &HostCtx) -> Option<bool> {
            self.kitty
        }
    }

    fn desktop() -> HostCtx {
        HostCtx {
            inbox: Some(format!("copilot:{ME}")),
            ..Default::default()
        }
    }

    fn term(program: &str) -> HostCtx {
        HostCtx {
            tty: Some("/dev/ttys004".into()),
            env: BTreeMap::from([("TERM_PROGRAM".to_owned(), program.to_owned())]),
            ..Default::default()
        }
    }

    fn app(route: &'static str) -> Fake {
        Fake {
            front: Some((COPILOT_APP, 7)),
            route: Some(route),
            ..Default::default()
        }
    }

    /// `AGENTLINK_LIVE_SESSION=<id> cargo test -p agentlink-core live_front -- --ignored --nocapture`
    #[test]
    #[ignore = "live: reads this Mac's front window"]
    fn live_front() {
        let id = std::env::var("AGENTLINK_LIVE_SESSION").unwrap_or_else(|_| ME.to_owned());
        let ctx = HostCtx {
            inbox: Some(format!("copilot:{id}")),
            ..Default::default()
        };
        let front = System.front();
        let route = front.as_ref().and_then(|(_, pid)| System.app_route(*pid));
        eprintln!(
            "front={front:?} route={route:?} workspaces={:?} focused={:?}",
            System.workspaces(&id),
            focused(&ctx, &System)
        );
    }

    #[test]
    fn route_ids_are_the_uuids_of_the_path() {
        assert_eq!(
            route_ids(&format!("tauri://localhost/projects/{OTHER}?tab=chat")),
            [OTHER]
        );
        assert_eq!(route_ids(&format!("tauri://localhost/chats/{ME}#x")), [ME]);
        assert!(route_ids("tauri://localhost/settings").is_empty());
        assert!(route_ids("tauri://localhost/chats/not-a-uuid").is_empty());
        assert!(route_ids(&format!("tauri://localhost/x?id={ME}")).is_empty());
    }

    #[test]
    fn lsappinfo_reads_bundle_and_pid() {
        let out = "\"CFBundleIdentifier\"=\"com.github.githubapp\"\n\"pid\"=1289\n";
        assert_eq!(parse_lsappinfo(out), Some((COPILOT_APP.to_owned(), 1289)));
        assert_eq!(parse_lsappinfo("\"pid\"=3\n"), None);
        assert_eq!(parse_lsappinfo(""), None);
    }

    #[test]
    fn the_app_showing_the_session_is_focus() {
        let r = format!("tauri://localhost/chats/{ME}");
        let r: &'static str = Box::leak(r.into_boxed_str());
        assert_eq!(focused(&desktop(), &app(r)).0, Some(true));
    }

    #[test]
    fn the_app_showing_its_workspace_is_focus() {
        let r: &'static str = Box::leak(format!("tauri://localhost/workspaces/{MY_WS}").into());
        let mut f = app(r);
        f.workspaces = Some(vec![MY_WS]);
        assert_eq!(focused(&desktop(), &f).0, Some(true));
        f.workspaces = Some(vec![]);
        assert_eq!(focused(&desktop(), &f).0, Some(false));
        f.workspaces = None; // the app's database cannot be read
        assert_eq!(focused(&desktop(), &f).0, None);
    }

    #[test]
    fn the_app_showing_another_session_or_none_is_not() {
        let r: &'static str = Box::leak(format!("tauri://localhost/projects/{OTHER}").into());
        let mut f = app(r);
        f.workspaces = Some(vec![MY_WS]);
        assert_eq!(focused(&desktop(), &f).0, Some(false));
        assert_eq!(
            focused(&desktop(), &app("tauri://localhost/settings")).0,
            Some(false)
        );
    }

    #[test]
    fn an_unreadable_app_route_is_unknown() {
        let f = Fake {
            front: Some((COPILOT_APP, 7)),
            ..Default::default()
        };
        assert_eq!(focused(&desktop(), &f), (None, "copilot-app"));
        // no front app at all
        assert_eq!(focused(&desktop(), &Fake::default()).0, None);
    }

    #[test]
    fn another_app_in_front_focuses_no_session() {
        let f = Fake {
            front: Some(("com.microsoft.teams2", 9)),
            tab: Some("/dev/ttys004"),
            ..Default::default()
        };
        assert_eq!(focused(&desktop(), &f).0, Some(false));
        assert_eq!(focused(&term("Apple_Terminal"), &f).0, Some(false));
        // the app in front says nothing of a terminal session
        let r: &'static str = Box::leak(format!("tauri://localhost/chats/{ME}").into());
        assert_eq!(focused(&term("Apple_Terminal"), &app(r)).0, Some(false));
    }

    #[test]
    fn the_front_tab_tty_decides_terminal_and_iterm() {
        for (bundle, program) in [(TERMINAL, "Apple_Terminal"), (ITERM, "iTerm.app")] {
            let mut f = Fake {
                front: Some((bundle, 3)),
                tab: Some("/dev/ttys004"),
                ..Default::default()
            };
            assert_eq!(focused(&term(program), &f).0, Some(true), "{bundle}");
            f.tab = Some("/dev/ttys009");
            assert_eq!(focused(&term(program), &f).0, Some(false), "{bundle}");
            f.tab = None; // no Automation permission, or it timed out
            assert_eq!(focused(&term(program), &f).0, None, "{bundle}");
        }
    }

    #[test]
    fn tmux_under_terminal_is_unknown() {
        let mut ctx = term("tmux");
        ctx.env
            .insert("TMUX".into(), "/tmp/tmux-1/default,1,0".into());
        ctx.env.insert("TMUX_PANE".into(), "%3".into());
        let f = Fake {
            front: Some((TERMINAL, 3)),
            tab: Some("/dev/ttys004"),
            ..Default::default()
        };
        assert_eq!(focused(&ctx, &f), (None, "tmux"));
    }

    #[test]
    fn kitty_answers_for_its_own_sessions() {
        let mut f = Fake {
            front: Some((KITTY, 5)),
            kitty: Some(true),
            ..Default::default()
        };
        assert_eq!(focused(&term("kitty"), &f).0, Some(true));
        assert_eq!(focused(&term("Apple_Terminal"), &f).0, Some(false));
        // the front app unknown: kitty is still asked, as before
        f.front = None;
        assert_eq!(focused(&term("kitty"), &f), (Some(true), "kitty"));
    }
}
