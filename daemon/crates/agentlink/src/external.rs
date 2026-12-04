//! Device commands: `agentlink <name> ...` runs `agentlink-<name> ...` when the CLI has no `<name>`
//! of its own, the way git finds `git-<name>`. A device ships its commands as such binaries (the
//! watch's `agentlink-pair`, `agentlink-ota`, ...), so core's CLI carries no device code.
//!
//! The binary is looked up next to this one first (a `cargo build` or one install directory), then
//! on `PATH`. `--json` given before the name is passed on as the command's first argument.

use anyhow::{bail, Context, Result};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Binaries named `agentlink-*` that are not commands.
const NOT_COMMANDS: &[&str] = &["hook"];

/// The directories searched, in order: this binary's own, then `PATH`.
fn dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        out.push(d);
    }
    if let Some(path) = std::env::var_os("PATH") {
        out.extend(std::env::split_paths(&path));
    }
    out
}

/// The command name a file in a search directory provides, if it is an `agentlink-<name>` binary.
fn command_name(file: &OsStr) -> Option<String> {
    let file = file.to_str()?;
    let file = if cfg!(windows) {
        file.strip_suffix(".exe")?
    } else {
        file
    };
    let name = file.strip_prefix("agentlink-")?;
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    (plain && !NOT_COMMANDS.contains(&name)).then(|| name.to_owned())
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// Every device command found, by name, with the binary that runs it (the first one found wins).
pub(crate) fn list() -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for dir in dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let Some(name) = command_name(&e.file_name()) else {
                continue;
            };
            if found.iter().all(|(n, _)| *n != name) && is_executable(&e.path()) {
                found.push((name, e.path()));
            }
        }
    }
    found.sort();
    found
}

/// The binary for `name`, if one is installed.
fn find(name: &str) -> Option<PathBuf> {
    let file = format!("agentlink-{name}{}", std::env::consts::EXE_SUFFIX);
    dirs()
        .into_iter()
        .map(|d| d.join(&file))
        .find(|p| is_executable(p))
}

/// The arguments the device command gets: `--json` first when it was given to `agentlink`.
fn command_args(rest: &[OsString], json: bool) -> Vec<OsString> {
    let mut args = Vec::with_capacity(rest.len() + 1);
    if json {
        args.push(OsString::from("--json"));
    }
    args.extend(rest.iter().cloned());
    args
}

/// Runs `agentlink-<args[0]>` with the rest of `args`, and exits with its status.
pub(crate) fn run(args: &[OsString], json: bool) -> Result<()> {
    let Some((name, rest)) = args.split_first() else {
        bail!("no command given");
    };
    let name = name.to_string_lossy();
    if command_name(OsStr::new(&format!("agentlink-{name}"))).is_none() {
        bail!("'{name}' is not an agentlink command (see agentlink --help)");
    }
    let Some(bin) = find(&name) else {
        bail!(
            "'{name}' is not an agentlink command, and no agentlink-{name} was found next to \
             agentlink or on PATH (see agentlink --help)"
        );
    };
    let mut cmd = std::process::Command::new(&bin);
    cmd.args(command_args(rest, json));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec(); // returns only on failure
        Err(err).with_context(|| format!("cannot run {}", bin.display()))
    }
    #[cfg(not(unix))]
    {
        let status = cmd
            .status()
            .with_context(|| format!("cannot run {}", bin.display()))?;
        std::process::exit(status.code().unwrap_or(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_agentlink_dash_binaries_only() {
        let exe = std::env::consts::EXE_SUFFIX;
        let n = |f: &str| command_name(OsStr::new(&format!("{f}{exe}")));
        assert_eq!(n("agentlink-pair").as_deref(), Some("pair"));
        assert_eq!(n("agentlink-hook"), None); // the hook shim, not a command
        assert_eq!(n("agentlinkd"), None);
        assert_eq!(n("agentlink-"), None);
        assert_eq!(command_name(OsStr::new("agentlink-pair.d")), None); // cargo's dep file
    }

    #[test]
    fn json_goes_first() {
        let rest = [OsString::from("trust"), OsString::from("ab12")];
        assert_eq!(command_args(&rest, true), ["--json", "trust", "ab12"]);
        assert_eq!(command_args(&rest, false), ["trust", "ab12"]);
    }
}
