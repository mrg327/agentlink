//! Making the bond where `agentlink pair` drives the OS stack itself (`BlueZ` on Linux): the passkey
//! typed in the terminal, the steps around `Pair()`, and the `Agent1` answers. Kept apart from
//! D-Bus (bluez.rs) behind [`Stack`] and [`Keypad`], so tests drive it with fakes.

use super::{Found, Term};
use anyhow::{bail, Result};
use std::fmt;
use std::io::{BufRead, IsTerminal, Write};
use std::time::Duration;

/// Tries at the digits before giving up (the device shows new ones each time).
pub(crate) const ATTEMPTS: u32 = 3;

/// Why the typed passkey was not taken.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PasskeyError {
    NotDigits,
    Length(usize),
}

impl fmt::Display for PasskeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotDigits => f.write_str("only digits, please"),
            Self::Length(n) => write!(f, "that is {n} digits, the device shows 6"),
        }
    }
}

/// The six digits the user typed; spaces and dashes between them are allowed (`123 456`).
pub(crate) fn parse_passkey(text: &str) -> Result<u32, PasskeyError> {
    let digits: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(PasskeyError::NotDigits);
    }
    if digits.len() != 6 {
        return Err(PasskeyError::Length(digits.len()));
    }
    digits.parse().or(Err(PasskeyError::NotDigits))
}

/// Adds `more` to `seen`, one entry per address (or per name where the OS hides addresses).
pub(crate) fn merge(seen: &mut Vec<Found>, more: Vec<Found>) {
    for w in more {
        let dup = seen.iter().any(|s| {
            if super::has_addr(&s.addr) && super::has_addr(&w.addr) {
                s.addr.eq_ignore_ascii_case(&w.addr)
            } else {
                s.name == w.name
            }
        });
        if !dup {
            seen.push(w);
        }
    }
}

/// Reads the six digits off the device from the user. `Send`: `BlueZ` asks on the agent's thread.
pub(crate) trait Keypad: Send {
    /// The passkey for `device`, or `None` when the user gave up.
    fn passkey(&mut self, device: &str) -> Option<u32>;
}

/// The answer a yes/no question takes when the user just presses Enter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    Yes,
    No,
}

impl Choice {
    /// `[Y/n]` or `[y/N]`.
    fn hint(self) -> &'static str {
        match self {
            Self::Yes => "[Y/n]",
            Self::No => "[y/N]",
        }
    }

    /// The answer `line` gives: `y…` or `n…`, else this default.
    pub(crate) fn read(self, line: &str) -> bool {
        match line.trim().to_ascii_lowercase().chars().next() {
            Some('y') => true,
            Some('n') => false,
            _ => self == Self::Yes,
        }
    }
}

/// Said when a new bond needs the passkey typed but nobody can type it.
pub(crate) const NEEDS_TERMINAL: &str =
    "agentlink pair needs a terminal to type the device's 6-digit passkey: run it in one";

/// What the bond tells and asks the user.
pub(crate) trait Ui {
    fn say(&mut self, line: &str);
    /// A yes/no question; `default` is the answer to a bare Enter, and to no terminal at all.
    fn ask(&mut self, question: &str, default: Choice) -> bool;
    /// Whether someone can answer: stdin is a terminal.
    fn interactive(&self) -> bool;
    fn keypad(&self) -> Box<dyn Keypad>;
}

impl Ui for Term {
    fn say(&mut self, line: &str) {
        Term::say(self, line);
    }

    fn ask(&mut self, question: &str, default: Choice) -> bool {
        if !self.interactive() {
            return default == Choice::Yes;
        }
        eprint!("{question} {} ", default.hint());
        let _ = std::io::stderr().flush(); // best effort: the prompt shows on the next write anyway
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => false,
            Ok(_) => default.read(&line),
        }
    }

    fn interactive(&self) -> bool {
        std::io::stdin().is_terminal()
    }

    fn keypad(&self) -> Box<dyn Keypad> {
        Box::new(TermKeypad)
    }
}

/// The terminal as a keypad: asks again (up to three times) when the input is not six digits.
#[derive(Debug)]
struct TermKeypad;

impl Keypad for TermKeypad {
    fn passkey(&mut self, _device: &str) -> Option<u32> {
        for _ in 0..3 {
            eprint!("Enter the 6 digits shown on the device: ");
            let _ = std::io::stderr().flush(); // best effort, as in `ask`
            let mut line = String::new();
            match std::io::stdin().lock().read_line(&mut line) {
                Ok(0) | Err(_) => return None,
                Ok(_) => match parse_passkey(&line) {
                    Ok(k) => return Some(k),
                    Err(e) => eprintln!("{e}"),
                },
            }
        }
        None
    }
}

/// Why the OS could not make the bond.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PairError {
    WrongPasskey,
    Cancelled,
    Timeout,
    Failed(String),
}

impl fmt::Display for PairError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongPasskey => f.write_str("the digits did not match the device's"),
            Self::Cancelled => f.write_str("pairing was cancelled"),
            Self::Timeout => f.write_str(
                "the device did not answer in time (is it awake and near? it shows the digits only while pairing)",
            ),
            Self::Failed(why) => write!(f, "pairing failed: {why}"),
        }
    }
}

/// Why the computer's Bluetooth cannot be used.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StackError {
    NoBus(String),
    NoService,
    NoAdapter,
    Off,
    Other(String),
}

impl fmt::Display for StackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBus(why) => write!(f, "cannot reach the system D-Bus ({why})"),
            Self::NoService => f.write_str(
                "the Bluetooth service is not running (start it: sudo systemctl start bluetooth)",
            ),
            Self::NoAdapter => f.write_str("this computer has no Bluetooth adapter"),
            Self::Off => f.write_str("Bluetooth is off"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for StackError {}

/// The OS Bluetooth stack, as far as pairing needs it (`BlueZ` on Linux; faked in tests).
pub(crate) trait Stack {
    /// An adapter is present and powered.
    fn ready(&mut self) -> Result<(), StackError>;
    fn power_on(&mut self) -> Result<()>;
    /// The agentlink devices the OS knows of, searching for `search` when it knows none.
    fn devices(&mut self, search: Duration) -> Result<Vec<Found>>;
    fn paired(&mut self, addr: &str) -> Result<bool>;
    /// Removes the bond (and the OS's record of the device).
    fn remove(&mut self, addr: &str) -> Result<()>;
    /// Pairs, asking `keypad` for the passkey.
    fn pair(&mut self, addr: &str, keypad: Box<dyn Keypad>) -> Result<(), PairError>;
    /// Lets the device reconnect on its own.
    fn trust(&mut self, addr: &str) -> Result<()>;
}

/// How the bond came about.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Bonded {
    New,
    Kept,
}

/// Makes the bond with `w`: Bluetooth on, an old bond kept unless the user asks to remove it, the
/// passkey asked for (again after a wrong one), then trusted at the OS level. A new bond needs a
/// terminal to type the passkey in, so without one it stops before pairing starts.
pub(crate) fn bond(stack: &mut dyn Stack, ui: &mut dyn Ui, w: &Found) -> Result<Bonded> {
    match stack.ready() {
        Ok(()) => {}
        Err(StackError::Off) => {
            if !ui.ask("Bluetooth is off. Turn it on?", Choice::Yes) {
                bail!("Bluetooth is off");
            }
            stack.power_on()?;
        }
        Err(e) => return Err(e.into()),
    }
    if stack.paired(&w.addr)? {
        if !ui.ask(
            &format!(
                "{w} is already paired with this computer, so it links with no passkey. \
                 Remove that bond and pair again?"
            ),
            Choice::No,
        ) {
            stack.trust(&w.addr)?;
            ui.say("Keeping the bond.");
            return Ok(Bonded::Kept);
        }
        if !ui.interactive() {
            bail!(NEEDS_TERMINAL);
        }
        stack.remove(&w.addr)?;
        ui.say("Old bond removed.");
    }
    if !ui.interactive() {
        bail!(NEEDS_TERMINAL);
    }
    for attempt in 1..=ATTEMPTS {
        ui.say(&format!("Pairing with {w}…"));
        match stack.pair(&w.addr, ui.keypad()) {
            Ok(()) => {
                stack.trust(&w.addr)?;
                return Ok(Bonded::New);
            }
            Err(PairError::WrongPasskey) if attempt < ATTEMPTS => {
                ui.say("Those digits did not match. The device shows new ones: try again.");
            }
            Err(e) => bail!("{e}"),
        }
    }
    bail!("{}", PairError::WrongPasskey)
}

/// The `BlueZ` `Agent1` logic, apart from D-Bus so tests can drive it with a fake keypad.
pub(crate) mod agent {
    use super::Keypad;

    /// What the agent answers a `BlueZ` call with.
    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum Answer {
        /// `RequestPasskey`'s reply.
        Passkey(u32),
        /// An empty method return.
        Done,
        /// `org.bluez.Error.Rejected`.
        Rejected,
        /// `org.bluez.Error.Canceled`.
        Canceled,
    }

    /// The answer to `Agent1.<method>` for `device`; `None` for a method `Agent1` does not have.
    /// Only the passkey entry the device uses (LE Secure Connections, it displays, we type) is
    /// accepted: a confirmation or authorization request would pair without the passkey's
    /// protection, so it is rejected.
    pub(crate) fn answer(method: &str, device: &str, keypad: &mut dyn Keypad) -> Option<Answer> {
        Some(match method {
            "RequestPasskey" => keypad
                .passkey(device)
                .map_or(Answer::Canceled, Answer::Passkey),
            "Release" | "Cancel" | "DisplayPasskey" | "DisplayPinCode" | "AuthorizeService" => {
                Answer::Done
            }
            "RequestPinCode" | "RequestConfirmation" | "RequestAuthorization" => Answer::Rejected,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::agent::{answer, Answer};
    use super::*;
    use std::collections::VecDeque;

    fn w(name: &str, addr: &str) -> Found {
        Found {
            name: name.into(),
            addr: addr.into(),
        }
    }

    #[test]
    fn passkeys_are_six_digits() {
        assert_eq!(parse_passkey("123456\n"), Ok(123_456));
        assert_eq!(parse_passkey(" 012 345 "), Ok(12_345));
        assert_eq!(parse_passkey("012-345"), Ok(12_345));
        assert_eq!(parse_passkey("12345"), Err(PasskeyError::Length(5)));
        assert_eq!(parse_passkey("1234567"), Err(PasskeyError::Length(7)));
        assert_eq!(parse_passkey(""), Err(PasskeyError::Length(0)));
        assert_eq!(parse_passkey("12a456"), Err(PasskeyError::NotDigits));
        assert_eq!(parse_passkey("１２３４５６"), Err(PasskeyError::NotDigits));
    }

    #[test]
    fn merge_keeps_one_entry_per_device() {
        let mut seen = vec![w("AgentLink-3F2A", "AA:BB:CC:DD:3F:2A")];
        merge(
            &mut seen,
            vec![
                w("AgentLink-3F2A", "aa:bb:cc:dd:3f:2a"),
                w("AgentLink-0001", "AA:BB:CC:DD:00:01"),
            ],
        );
        assert_eq!(seen.len(), 2);
        // macOS: no addresses, so the name decides
        let mut mac = vec![w("AgentLink-3F2A", "00:00:00:00:00:00")];
        merge(&mut mac, vec![w("AgentLink-3F2A", "00:00:00:00:00:00")]);
        assert_eq!(mac.len(), 1);
    }

    #[test]
    fn errors_say_what_to_do() {
        assert!(StackError::NoService.to_string().contains("systemctl"));
        assert!(StackError::NoBus("no socket".into())
            .to_string()
            .contains("no socket"));
        assert_eq!(StackError::Other("x".into()).to_string(), "x");
        assert!(PairError::Cancelled.to_string().contains("cancelled"));
        assert!(PairError::Failed("Page Timeout".into())
            .to_string()
            .contains("Page Timeout"));
    }

    /// Types the queued answers.
    struct Typed(VecDeque<Option<u32>>);

    impl Keypad for Typed {
        fn passkey(&mut self, _device: &str) -> Option<u32> {
            self.0.pop_front().flatten()
        }
    }

    #[test]
    fn agent_answers_only_passkey_entry() {
        let mut k = Typed(VecDeque::from([Some(123_456), None]));
        let dev = "/org/bluez/hci0/dev_AA_BB_CC_DD_3F_2A";
        assert_eq!(
            answer("RequestPasskey", dev, &mut k),
            Some(Answer::Passkey(123_456))
        );
        assert_eq!(
            answer("RequestPasskey", dev, &mut k),
            Some(Answer::Canceled)
        );
        assert_eq!(
            answer("RequestConfirmation", dev, &mut k),
            Some(Answer::Rejected)
        );
        assert_eq!(
            answer("RequestAuthorization", dev, &mut k),
            Some(Answer::Rejected)
        );
        assert_eq!(answer("Cancel", dev, &mut k), Some(Answer::Done));
        assert_eq!(answer("Release", dev, &mut k), Some(Answer::Done));
        assert_eq!(answer("Introspect", dev, &mut k), None);
    }

    /// A `BlueZ` stand-in that records what was done.
    #[derive(Default)]
    struct FakeStack {
        ready: Vec<Result<(), StackError>>,
        paired: bool,
        results: VecDeque<Result<(), PairError>>,
        log: Vec<String>,
    }

    impl Stack for FakeStack {
        fn ready(&mut self) -> Result<(), StackError> {
            if self.ready.is_empty() {
                Ok(())
            } else {
                self.ready.remove(0)
            }
        }
        fn power_on(&mut self) -> Result<()> {
            self.log.push("power_on".into());
            Ok(())
        }
        fn devices(&mut self, _search: Duration) -> Result<Vec<Found>> {
            Ok(Vec::new())
        }
        fn paired(&mut self, _addr: &str) -> Result<bool> {
            Ok(self.paired)
        }
        fn remove(&mut self, addr: &str) -> Result<()> {
            self.log.push(format!("remove {addr}"));
            self.paired = false;
            Ok(())
        }
        fn pair(&mut self, addr: &str, _keypad: Box<dyn Keypad>) -> Result<(), PairError> {
            self.log.push(format!("pair {addr}"));
            self.results.pop_front().unwrap_or(Ok(()))
        }
        fn trust(&mut self, addr: &str) -> Result<()> {
            self.log.push(format!("trust {addr}"));
            Ok(())
        }
    }

    /// Answers each question with the next queued answer.
    struct Script {
        answers: VecDeque<bool>,
        said: Vec<String>,
        terminal: bool,
    }

    impl Ui for Script {
        fn say(&mut self, line: &str) {
            self.said.push(line.into());
        }
        fn ask(&mut self, question: &str, default: Choice) -> bool {
            self.said.push(format!("? {question}"));
            self.answers.pop_front().unwrap_or(default == Choice::Yes)
        }
        fn interactive(&self) -> bool {
            self.terminal
        }
        fn keypad(&self) -> Box<dyn Keypad> {
            Box::new(Typed(VecDeque::new()))
        }
    }

    fn script(answers: &[bool]) -> Script {
        Script {
            answers: answers.iter().copied().collect(),
            said: Vec::new(),
            terminal: true,
        }
    }

    /// No terminal: every question takes its default.
    fn no_terminal() -> Script {
        Script {
            terminal: false,
            ..script(&[])
        }
    }

    const ADDR: &str = "AA:BB:CC:DD:3F:2A";

    #[test]
    fn bond_pairs_then_trusts() {
        let mut s = FakeStack::default();
        assert!(s.devices(Duration::ZERO).unwrap().is_empty());
        let r = bond(&mut s, &mut script(&[]), &w("AgentLink-3F2A", ADDR)).unwrap();
        assert_eq!(r, Bonded::New);
        assert_eq!(s.log, [format!("pair {ADDR}"), format!("trust {ADDR}")]);
    }

    #[test]
    fn bond_retries_wrong_digits_then_gives_up() {
        let mut s = FakeStack {
            results: VecDeque::from([Err(PairError::WrongPasskey), Ok(())]),
            ..FakeStack::default()
        };
        let mut ui = script(&[]);
        assert_eq!(
            bond(&mut s, &mut ui, &w("AgentLink-3F2A", ADDR)).unwrap(),
            Bonded::New
        );
        assert!(ui.said.iter().any(|l| l.contains("did not match")));

        let mut s = FakeStack {
            results: (0..ATTEMPTS)
                .map(|_| Err(PairError::WrongPasskey))
                .collect(),
            ..FakeStack::default()
        };
        let e = bond(&mut s, &mut script(&[]), &w("AgentLink-3F2A", ADDR)).unwrap_err();
        assert!(e.to_string().contains("did not match"), "{e}");
        assert!(!s.log.iter().any(|l| l.starts_with("trust")));
    }

    #[test]
    fn bond_stops_on_timeout_without_retrying() {
        let mut s = FakeStack {
            results: VecDeque::from([Err(PairError::Timeout)]),
            ..FakeStack::default()
        };
        let e = bond(&mut s, &mut script(&[]), &w("AgentLink-3F2A", ADDR)).unwrap_err();
        assert!(e.to_string().contains("in time"), "{e}");
        assert_eq!(s.log, [format!("pair {ADDR}")]);
    }

    #[test]
    fn already_paired_re_pairs_or_keeps_the_bond() {
        let mut s = FakeStack {
            paired: true,
            ..FakeStack::default()
        };
        bond(&mut s, &mut script(&[true]), &w("AgentLink-3F2A", ADDR)).unwrap();
        assert_eq!(
            s.log,
            [
                format!("remove {ADDR}"),
                format!("pair {ADDR}"),
                format!("trust {ADDR}")
            ]
        );
        let mut s = FakeStack {
            paired: true,
            ..FakeStack::default()
        };
        let r = bond(&mut s, &mut script(&[false]), &w("AgentLink-3F2A", ADDR)).unwrap();
        assert_eq!(r, Bonded::Kept);
        assert_eq!(s.log, [format!("trust {ADDR}")]);
    }

    #[test]
    fn a_bare_enter_keeps_the_bond() {
        // Script answers a question with no queued answer by its default
        let mut s = FakeStack {
            paired: true,
            ..FakeStack::default()
        };
        let mut ui = script(&[]);
        let r = bond(&mut s, &mut ui, &w("AgentLink-3F2A", ADDR)).unwrap();
        assert_eq!(r, Bonded::Kept);
        assert_eq!(s.log, [format!("trust {ADDR}")]);
        assert!(ui.said.iter().any(|l| l.contains("no passkey")));
        assert!(!Choice::No.read("\n"));
        assert!(!Choice::No.read("maybe"));
        assert!(Choice::No.read(" Yes\n"));
        assert!(Choice::Yes.read("\n"));
        assert!(!Choice::Yes.read("no"));
        assert_eq!(Choice::No.hint(), "[y/N]");
    }

    #[test]
    fn without_a_terminal_a_bond_is_kept_but_never_made() {
        let mut s = FakeStack {
            paired: true,
            ..FakeStack::default()
        };
        let r = bond(&mut s, &mut no_terminal(), &w("AgentLink-3F2A", ADDR)).unwrap();
        assert_eq!(r, Bonded::Kept);
        let mut s = FakeStack::default();
        let e = bond(&mut s, &mut no_terminal(), &w("AgentLink-3F2A", ADDR)).unwrap_err();
        assert_eq!(e.to_string(), NEEDS_TERMINAL);
        assert!(s.log.is_empty(), "{:?}", s.log);
    }

    #[test]
    fn bluetooth_off_is_turned_on_when_the_user_agrees() {
        let mut s = FakeStack {
            ready: vec![Err(StackError::Off)],
            ..FakeStack::default()
        };
        bond(&mut s, &mut script(&[true]), &w("AgentLink-3F2A", ADDR)).unwrap();
        assert_eq!(s.log[0], "power_on");
        let mut s = FakeStack {
            ready: vec![Err(StackError::Off)],
            ..FakeStack::default()
        };
        bond(&mut s, &mut script(&[false]), &w("AgentLink-3F2A", ADDR)).unwrap_err();
        assert!(s.log.is_empty());
        let mut s = FakeStack {
            ready: vec![Err(StackError::NoAdapter)],
            ..FakeStack::default()
        };
        let e = bond(&mut s, &mut script(&[]), &w("AgentLink-3F2A", ADDR)).unwrap_err();
        assert!(e.to_string().contains("no Bluetooth adapter"), "{e}");
    }
}
