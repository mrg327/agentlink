//! On macOS, embeds an Info.plist in the `agentlinkd-stopwatch` binary (`__TEXT,__info_plist`), as
//! core's agentlinkd does. Started from a terminal, the daemon borrows the terminal's Bluetooth
//! grant; started by launchd it is its own responsible process, and macOS kills a process that
//! touches `CoreBluetooth` without
//! `NSBluetoothAlwaysUsageDescription` instead of asking the user.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.agentlink.agentlinkd-stopwatch</string>
  <key>CFBundleName</key><string>agentlinkd-stopwatch</string>
  <key>CFBundleVersion</key><string>{version}</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
  <key>NSBluetoothAlwaysUsageDescription</key><string>agentlinkd talks to the AgentLink watch over Bluetooth LE.</string>
  <key>NSAppleEventsUsageDescription</key><string>agentlinkd brings the agent's terminal window to the front when you ask from the watch.</string>
</dict>
</plist>
"#
    );
    let Some(dir) = std::env::var_os("OUT_DIR") else {
        println!("cargo:warning=no OUT_DIR: Info.plist not embedded");
        return;
    };
    let out = std::path::PathBuf::from(dir).join("Info.plist");
    if let Err(e) = std::fs::write(&out, plist) {
        println!("cargo:warning=Info.plist not embedded: {e}");
        return;
    }
    println!(
        "cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}",
        out.display()
    );
}
