//! agentlinkd: the agentlink PC daemon, a thin main around [`agentlink_core::Core`] with no device
//! module: it serves WebSocket devices (the reference device, a bridge). A device with its own
//! transports builds its own daemon the same way, with its module added (docs/guide/build-a-device.md).

use std::ffi::OsString;
use std::process::ExitCode;

const HELP: &str = "\
agentlinkd: the agentlink PC daemon (ws://127.0.0.1:7878, hook socket ~/.agentlink/hook.sock)

Usage: agentlinkd [--help | --version]

It takes no other arguments: set it up with environment variables (AGENTLINK_HOME,
AGENTLINK_WS_ADDR, RUST_LOG, …; see the daemon README). Talk to it with `agentlink`.

  -h, --help, help   print this and exit
  -V, --version      print the version and exit";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Run,
    /// Print this to stdout and exit 0.
    Print(String),
    /// Print this to stderr and exit 2.
    Fail(String),
}

/// Reads the arguments (without the program name) before anything starts, so `--version` or a
/// typo never starts a daemon.
fn action(mut args: impl Iterator<Item = OsString>) -> Action {
    let Some(first) = args.next() else {
        return Action::Run;
    };
    let print = match first.to_str() {
        Some("-V" | "--version") => format!("agentlinkd {}", env!("CARGO_PKG_VERSION")),
        Some("-h" | "--help" | "help") => HELP.to_owned(),
        _ => return unknown(&first),
    };
    match args.next() {
        None => Action::Print(print),
        Some(extra) => unknown(&extra),
    }
}

fn unknown(arg: &OsString) -> Action {
    Action::Fail(format!(
        "agentlinkd: unknown argument `{}`; it takes only --help or --version",
        arg.to_string_lossy()
    ))
}

fn main() -> ExitCode {
    match action(std::env::args_os().skip(1)) {
        Action::Run => {}
        Action::Print(text) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Action::Fail(why) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:?}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    agentlink_core::Core::new().run().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(args: &[&str]) -> Action {
        action(args.iter().map(OsString::from))
    }

    #[test]
    fn no_arguments_run_the_daemon() {
        assert_eq!(of(&[]), Action::Run);
    }

    #[test]
    fn help_and_version_print_and_exit() {
        let version = Action::Print(format!("agentlinkd {}", env!("CARGO_PKG_VERSION")));
        assert_eq!(of(&["--version"]), version);
        assert_eq!(of(&["-V"]), version);
        for h in ["--help", "-h", "help"] {
            assert_eq!(of(&[h]), Action::Print(HELP.to_owned()), "{h}");
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for args in [&["--verbose"][..], &["run"], &["--version", "x"], &["-v"]] {
            let Action::Fail(why) = of(args) else {
                panic!("{args:?} was not refused");
            };
            assert!(why.contains("unknown argument"), "{why}");
        }
    }
}
