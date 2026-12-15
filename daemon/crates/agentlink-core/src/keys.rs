//! KEYS swipe keyboard, daemon side (issue 20261110-1e57, PROTOCOL §6a).
//!
//! The watch draws the keys and sends their rectangles (`kb_start`) and then one touch stroke per
//! word (`kb_stroke`). The daemon decodes the stroke (agentlink-keys), types the best word into the
//! session's terminal and answers `kb_cands`. `kb_pick` swaps the last word for another candidate,
//! `kb_del` erases it (or, with `arg` 1, one character), `kb_send` presses Enter after a hold,
//! `kb_end` closes the keyboard. A keyboard opens with the daemon's quick-reply tiles (tiles.rs,
//! proto 0.28); `kb_reply` puts tile i's text into the line, as a word after a space, and only
//! `kb_send`'s hold sends it.
//!
//! The terminal only ever holds the words typed so far, so every change is "erase the last word,
//! type another": `Words` keeps what was typed and says how many backspaces an edit needs. An edit
//! is one `send-text` (the backspaces and the text together). A space tap types nothing: the space
//! goes in with the next word. Until then the line ends in it and a delete takes it back, so the
//! device's box and the terminal show the same text at every step (issue 20261207-0ffb). After a
//! one-character delete that leaves the line ending in a word, the next taps extend that word
//! (issue 20261208-592a): the line shows no space, so none is typed.
//!
//! Taps: a tap stroke is a letter of the current tap-word. Each tap re-decodes the whole run of taps
//! (`decode_taps_with`) and replaces the word it typed before, so the word being tapped is always
//! on screen in its best spelling. A run is spelled as tapped when every tap is inside the key
//! nearest to it, when it is one or two taps, or when it is glued to a symbol, so a word missing
//! from the lexicon can be typed (issues 20261206-4c7d, 20261207-ef75); the dictionary's words
//! are the other candidates (agentlink-keys `decode_taps_with`). A swipe (a word or not), a space
//! or a send ends the run; a backspace tap is `kb_del`; a symbol is typed and glued; a layer
//! switch types nothing. A stroke that starts on a key other than a letter is that key's press,
//! however far the finger moved (issue 20261207-45b6). Strokes
//! that queued up while the daemon was busy arrive here together (`strokes`): their letter taps
//! join the run at once, so they cost one decode and one edit (issue 20261206-e51c).
//!
//! The screen: Enter or text must never land on a numbered selection list. Reading the screen costs
//! one `kitty @ get-text`, which can take a second, so it is read when the keyboard opens (with the
//! decoder's context), again only when the session's state has changed since the last read
//! (`Fingerprint`), and always right before `kb_send`'s Enter. The hook state (`Target::refusal`:
//! an open request, an approval or a question) is checked on every edit.
//!
//! Privacy: strokes, keys, candidates and words never reach the logs; only counts and timings do.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use agentlink_keys::{unpack_points, Context, Decoder, Layout, Lexicon, Literal, Point};
use agentlink_proto::{
    Arg, ByteSpan, CmdOp, CmdResult, InputSub, KbCands, KbReplies, KbStart, KbStroke, KbText,
    KbTile, ResultErr, SessState, Session,
};
use tokio::task::JoinHandle;

use crate::focus::Terminal;
use crate::registry::HostCtx;

/// `kb_send` needs the same deliberate hold as an approval.
const MIN_SEND_HOLD_MS: u64 = 1000;
const CANDS: usize = 4;
/// Source files named in the repository that feed the decoder's vocabulary.
const MAX_FILES: usize = 5000;
/// Screen text and sent words that may feed the vocabulary.
const MAX_SCREEN_CHARS: usize = 8000;
const MAX_RECENT: usize = 40;
/// `kb_cands.line`: the end of the composed text (proto 0.27).
pub const MAX_LINE_BYTES: usize = 120;
/// `kb_text.text` (proto 0.32).
pub const MAX_PAGE_BYTES: usize = 1024;
const CP_SPACE: u32 = 0x20;
const CP_BACKSPACE: u32 = 0x08;

/// Where a keyboard action goes: the session, its terminal context and why it must not be typed
/// into right now, if so (typing.rs).
pub struct Target {
    pub session: Session,
    pub ctx: HostCtx,
    pub refusal: Option<&'static str>,
}

/// The session state a screen read was made in. A selection list comes with a state change (an
/// approval, a question, a turn starting or ending), so a read stays good while this is unchanged.
type Fingerprint = (Option<SessState>, Option<InputSub>);

fn fingerprint(s: &Session) -> Fingerprint {
    (s.st, s.sub)
}

/// Words typed into the terminal and not yet sent; `.1`: the prompt already holds words this
/// keyboard left there (closed with back, not erased), so the first word goes after a space too.
#[derive(Default, Debug)]
struct Words(Vec<String>, bool);

/// A change to the terminal: `erase` backspaces, then `text`.
#[derive(Debug, PartialEq, Eq)]
struct Edit {
    erase: usize,
    text: String,
}

impl Words {
    fn typed(&self, i: usize) -> String {
        if i == 0 && !self.1 {
            self.0[0].clone()
        } else {
            format!(" {}", self.0[i])
        }
    }

    fn push(&self, word: &str) -> Edit {
        let text = if self.0.is_empty() && !self.1 {
            word.to_owned()
        } else {
            format!(" {word}")
        };
        Edit { erase: 0, text }
    }

    fn replace_last(&self, word: &str) -> Edit {
        let Some(i) = self.0.len().checked_sub(1) else {
            return self.push(word);
        };
        let lead = if i == 0 && !self.1 { "" } else { " " };
        Edit {
            erase: self.typed(i).chars().count(),
            text: format!("{lead}{word}"),
        }
    }

    fn pop(&self) -> Edit {
        Edit {
            erase: self
                .0
                .len()
                .checked_sub(1)
                .map_or(0, |i| self.typed(i).chars().count()),
            text: String::new(),
        }
    }

    fn all(&self) -> Edit {
        Edit {
            erase: (0..self.0.len())
                .map(|i| self.typed(i).chars().count())
                .sum(),
            text: String::new(),
        }
    }

    /// Sets the last word, or the first one when none is typed.
    fn set_last(&mut self, word: String) {
        match self.0.last_mut() {
            Some(last) => *last = word,
            None => self.0.push(word),
        }
    }

    /// The last word without its last character: one backspace, or, when that empties the word,
    /// the word and the space before it. `None` when nothing is typed.
    fn trim(&self) -> Option<(Edit, Option<String>)> {
        let last = self.0.last()?;
        let mut short = last.clone();
        short.pop();
        if short.is_empty() {
            return Some((self.pop(), None));
        }
        let edit = Edit {
            erase: 1,
            text: String::new(),
        };
        Some((edit, Some(short)))
    }

    /// Word `i` becomes `new` (`None`: it goes, with its space): erase from word `i` to the end and
    /// type the words from there again. Returns the edit and the words after it.
    fn rewrite(&self, i: usize, new: Option<&str>) -> (Edit, Vec<String>) {
        let erase = (i..self.0.len())
            .map(|j| self.typed(j).chars().count())
            .sum();
        let mut words = self.0.clone();
        match new {
            Some(w) => w.clone_into(&mut words[i]),
            None => {
                words.remove(i);
            }
        }
        let after = Words(words, self.1);
        let text = (i..after.0.len()).map(|j| after.typed(j)).collect();
        (Edit { erase, text }, after.0)
    }

    /// The composed text as `line` shows it.
    fn text(&self, space: bool) -> String {
        let mut s = self.0.join(" ");
        if space && !s.is_empty() {
            s.push(' ');
        }
        s
    }

    /// The composed text from byte `off` (moved back to its character's start) for at most `max`
    /// bytes (cut on a character boundary): the start, the page and the text's whole length.
    fn page(&self, space: bool, off: usize, max: usize) -> (usize, String, usize) {
        let s = self.text(space);
        let mut a = off.min(s.len());
        while !s.is_char_boundary(a) {
            a -= 1;
        }
        let mut b = a.saturating_add(max).min(s.len());
        while !s.is_char_boundary(b) {
            b -= 1;
        }
        (a, s[a..b].to_owned(), s.len())
    }

    /// Word `i`'s byte offset and length in [`Words::text`].
    fn span(&self, i: usize) -> ByteSpan {
        let off: usize = self.0[..i].iter().map(|w| w.len() + 1).sum();
        ByteSpan(off as u64, self.0[i].len() as u64)
    }

    /// The word at byte `off` of [`Words::text`]; on a space, the word after it.
    fn word_at(&self, off: usize) -> Option<usize> {
        let mut end = 0;
        for (i, w) in self.0.iter().enumerate() {
            end += w.len();
            if off < end {
                return Some(i);
            }
            if off == end {
                return (i + 1 < self.0.len()).then_some(i + 1);
            }
            end += 1;
        }
        None
    }

    /// The composed text's last [`MAX_LINE_BYTES`] bytes, cut on a character boundary; with
    /// `space`, it ends in the space tapped after the last word (not typed yet).
    fn line(&self, space: bool) -> String {
        let s = self.text(space);
        let mut i = s.len().saturating_sub(MAX_LINE_BYTES);
        while !s.is_char_boundary(i) {
            i += 1;
        }
        s[i..].to_owned()
    }
}

/// The candidates a word was typed from: an earlier word can be changed to another one
/// (`kb_sel`, proto 0.32). Kept only while the word is `word`.
#[derive(Clone, Default, Debug, PartialEq)]
struct Choice {
    word: String,
    /// The glued text before the decoded part; a candidate replaces only what follows it.
    prefix: String,
    cands: Vec<String>,
}

/// The decoder and what it was told about the conversation.
struct Engine {
    decoder: Decoder,
    ctx: Context,
    /// `ctx.text` changed since the decoder last saw it.
    dirty: bool,
    /// The build read the screen and found no selection list on it.
    clear: bool,
}

enum Build {
    Pending(JoinHandle<Engine>),
    Ready(Arc<Mutex<Engine>>),
}

struct Comp {
    kid: u64,
    sid: u64,
    build: Build,
    words: Words,
    last_cands: Vec<String>,
    /// One per word of `words`: what each could be instead.
    choices: Vec<Choice>,
    taps: Vec<Point>,
    /// The last word typed came from `taps` and the next tap extends it.
    tap_open: bool,
    /// The symbols and words glued before the decoded part of the last word (`check_dram.` in
    /// `check_dram.py`); a pick replaces only what follows it.
    prefix: String,
    /// The last tap was a symbol: the next word joins the last one without a space.
    glue: bool,
    /// A space was tapped after the last word and nothing since. It is typed with the next word
    /// (`Words::push`), so the terminal does not hold it yet; the line shows it, and a delete
    /// takes it back without touching the terminal (issue 20261207-0ffb).
    space: bool,
    /// The session's state when the keyboard opened: the build's screen read was made in it.
    start_fp: Fingerprint,
    /// The state of the last screen read that found no selection list (`None`: read again first).
    clear_at: Option<Fingerprint>,
    /// The latest stroke answered; a `kb_cands` after a command carries it.
    last_seq: u64,
    /// The quick-reply tiles sent when the keyboard opened; `kb_reply` names one by index.
    tiles: Vec<KbTile>,
    /// The selected word (`kb_sel`, proto 0.32): picks, swipes, taps and deletes change it.
    sel: Option<usize>,
    /// The letter taps that spelled the selected word since it was selected.
    sel_taps: Vec<Point>,
    /// An answer keyboard (proto 0.32): it composes a draft for question `.1` of request `.0`
    /// and types nothing into the terminal.
    answer: Option<(u64, u64)>,
}

/// What an answer keyboard left when it closed (proto 0.32): the draft for question `qi` of
/// request `rid`; empty text clears it. Private: never logged.
#[derive(Debug, PartialEq)]
pub struct Draft {
    pub rid: u64,
    pub qi: u64,
    pub text: String,
}

/// What a stroke is, once its letter taps are told apart from the rest.
enum Input {
    /// Letter taps (one, or several that queued up): they extend the tap run.
    Taps(Vec<Point>),
    /// Anything else: a swipe, a space, a backspace, a symbol, a key that types nothing.
    Stroke(Vec<Point>),
    Empty,
    Bad,
}

impl Comp {
    async fn engine(&mut self) -> Option<Arc<Mutex<Engine>>> {
        if let Build::Pending(h) = &mut self.build {
            let e = h.await.ok()?;
            if e.clear {
                self.clear_at = Some(self.start_fp);
            }
            self.build = Build::Ready(Arc::new(Mutex::new(e)));
        }
        match &self.build {
            Build::Ready(e) => Some(e.clone()),
            Build::Pending(_) => None,
        }
    }

    /// Brings `choices` in line with `words` after an edit: a word that changed forgets its
    /// candidates, and the last word takes the ones it was just typed or reopened with.
    fn settle(&mut self) {
        if self.sel.is_some_and(|i| i >= self.words.0.len()) {
            self.clear_sel();
        }
        self.choices
            .resize_with(self.words.0.len(), Choice::default);
        for (c, w) in self.choices.iter_mut().zip(&self.words.0) {
            if c.word != *w {
                *c = Choice {
                    word: w.clone(),
                    ..Choice::default()
                };
            }
        }
        if let (Some(c), false) = (self.choices.last_mut(), self.last_cands.is_empty()) {
            c.prefix.clone_from(&self.prefix);
            c.cands.clone_from(&self.last_cands);
        }
    }

    /// Word `i` becomes `new` (`None`: it goes): erased from there to the end and typed again
    /// (proto 0.32). When the last word changes, its candidates and prefix come back from its
    /// choice, so a pick still replaces it.
    async fn change(
        &mut self,
        term: &Arc<dyn Terminal>,
        t: &Target,
        i: usize,
        new: Option<String>,
    ) -> Result<(), (ResultErr, String)> {
        let last = self.words.0.len().checked_sub(1);
        if last.is_none_or(|l| i > l) {
            return Err((ResultErr::Stale, "no such word".to_owned()));
        }
        let (edit, after) = self.words.rewrite(i, new.as_deref());
        self.apply(term, t, &edit).await?;
        self.words.0 = after;
        match new {
            Some(w) => self.choices[i].word = w,
            None => {
                self.choices.remove(i);
            }
        }
        if Some(i) == last {
            self.end_tap_run();
            self.glue = false;
            let c = self.choices.last().cloned().unwrap_or_default();
            self.prefix = c.prefix;
            self.last_cands = c.cands;
        }
        Ok(())
    }

    fn clear_sel(&mut self) {
        self.sel = None;
        self.sel_taps.clear();
    }

    /// The selected word now reads `word`, typed from `cands`.
    fn chose(&mut self, i: usize, word: String, prefix: String, cands: Vec<String>) {
        if Some(i) == self.words.0.len().checked_sub(1) {
            self.prefix.clone_from(&prefix);
            self.last_cands.clone_from(&cands);
        }
        self.choices[i] = Choice {
            word,
            prefix,
            cands,
        };
    }

    fn end_tap_run(&mut self) {
        self.taps.clear();
        self.tap_open = false;
    }

    /// How a tap run is spelled: literally first when it is glued to a symbol (the symbol was
    /// the last tap, or it starts the run being extended: `prefix`).
    fn literal(&self, extends: bool) -> Literal {
        if self.glue || (extends && !self.prefix.is_empty()) {
            Literal::First
        } else {
            Literal::Auto
        }
    }

    fn reset_glue(&mut self) {
        self.prefix.clear();
        self.glue = false;
    }

    /// After a one-character delete leaves the line ending in a word (a trim, or a pending space
    /// taken back), the next taps extend that word instead of starting one after a space (issue
    /// 20261208-592a). The word's trailing letters become the tap run again, as taps at their
    /// keys' centres, so they are spelled as typed and the candidates are for the whole word; what
    /// precedes them (`check_dram.` in `check_dram.p`) is the glued `prefix`. A word that ends in
    /// no letter of this layout is glued to, as after a symbol tap. Returns the candidates for the
    /// word as it stands, the word first.
    async fn reopen(&mut self) -> Vec<String> {
        self.end_tap_run();
        self.reset_glue();
        let Some(word) = self.words.0.last().cloned() else {
            return Vec::new();
        };
        let Some(engine) = self.engine().await else {
            return Vec::new();
        };
        let mut taps: Vec<Point> = {
            let Ok(e) = engine.lock() else {
                return Vec::new();
            };
            let keys = e.decoder.layout().keys();
            word.chars()
                .rev()
                .map_while(|ch| {
                    keys.iter()
                        .find(|k| k.cp == ch as u32 && is_letter(k.cp))
                        .map(|k| Point {
                            x: k.x + k.w / 2,
                            y: k.y + k.h / 2,
                            t_ms: 0,
                        })
                })
                .collect()
        };
        taps.reverse();
        // the byte where the trailing letters start
        let split = match taps.len().checked_sub(1) {
            Some(n) => word.char_indices().rev().nth(n).map_or(0, |(i, _)| i),
            None => word.len(),
        };
        let (prefix, rest) = word.split_at(split);
        prefix.clone_into(&mut self.prefix);
        if taps.is_empty() {
            self.glue = true;
            return Vec::new();
        }
        let rest = rest.to_owned();
        self.taps.clone_from(&taps);
        self.tap_open = true;
        let prev = self
            .words
            .0
            .len()
            .checked_sub(2)
            .map(|i| self.words.0[i].clone());
        let lit = self.literal(true);
        let mut cands = decode(engine, prev, Some(taps), Vec::new(), lit).await;
        // the word on screen is candidate 0 whatever the decoder thinks of it
        cands.retain(|c| *c != rest);
        cands.insert(0, rest);
        cands.truncate(CANDS);
        cands
    }

    fn reply(
        &self,
        seq: u64,
        cands: Vec<String>,
        typed: Option<u64>,
        err: Option<ResultErr>,
    ) -> KbCands {
        let (mut cands, mut typed) = (cands, typed);
        let sel = self.sel.filter(|&i| i < self.words.0.len());
        if let Some(i) = sel {
            // with a selection the device shows the selected word's own candidates
            let c = self.choices.get(i).cloned().unwrap_or_default();
            let word = &self.words.0[i];
            typed = c
                .cands
                .iter()
                .position(|x| format!("{}{x}", c.prefix) == *word)
                .map(|p| p as u64);
            cands = c.cands;
        }
        KbCands {
            kid: self.kid,
            seq,
            cands,
            typed,
            err,
            line: Some(self.words.line(self.space)),
            tl: Some(self.words.text(self.space).len() as u64),
            sel: sel.map(|i| self.words.span(i)),
        }
    }

    /// Erase and type `edit` into the terminal: refused like any typing on the user's behalf, and
    /// after a screen read when the session's state changed since the last one.
    async fn apply(
        &mut self,
        term: &Arc<dyn Terminal>,
        t: &Target,
        edit: &Edit,
    ) -> Result<(), (ResultErr, String)> {
        if self.answer.is_some() {
            return Ok(());
        }
        if let Some(why) = t.refusal {
            tracing::info!("keyboard typing refused: {why}");
            return Err((ResultErr::Denied, why.to_owned()));
        }
        let fp = fingerprint(&t.session);
        let check = self.clear_at != Some(fp);
        let (tm, ctx) = (term.clone(), t.ctx.clone());
        let (erase, text) = (edit.erase, edit.text.clone());
        let res = tokio::task::spawn_blocking(move || {
            if check {
                crate::typing::screen_clear(tm.as_ref(), &ctx)?;
            }
            crate::typing::edit_keys(tm.as_ref(), &ctx, erase, &text)
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        match res {
            Ok(()) => {
                self.clear_at = Some(fp);
                Ok(())
            }
            Err(m) => {
                self.clear_at = None;
                Err((map_err(&m), m))
            }
        }
    }
}

/// What a `kb_start` did.
#[derive(Debug, PartialEq)]
pub enum Started {
    /// The layout cannot be used; later strokes are answered `stale`.
    Unusable,
    /// A keyboard opened: the device gets these tiles.
    Opened(KbReplies),
    /// The open keyboard took a new layout (a layer swap); its tiles stay.
    Relaid,
}

/// Keyboard state of one device link.
#[derive(Default)]
pub struct KeysLink {
    comp: Option<Comp>,
    /// Words sent with Enter, newest last: vocabulary for the next composition.
    recent: Vec<String>,
    /// The draft an answer keyboard left when it closed, for the caller to store.
    draft: Option<Draft>,
    /// A keyboard closed with back left words on this session's prompt, in this state: the next
    /// one opened there starts after a space.
    kept: Option<(u64, Fingerprint)>,
}

fn clean(mut cands: Vec<String>) -> Vec<String> {
    // candidates may come from terminal text: never let one carry control characters
    cands.retain(|w| !w.is_empty() && w.chars().all(|c| !c.is_control() && !c.is_whitespace()));
    cands.truncate(CANDS);
    cands
}

fn map_err(m: &str) -> ResultErr {
    if m.contains("cannot be typed") {
        ResultErr::Unsupported
    } else if m.contains("no window") {
        ResultErr::NoWindow
    } else {
        ResultErr::Denied
    }
}

/// Context for the decoder: the agent's question, the terminal screen, the repository's file
/// names and the words sent recently, and whether the screen showed no selection list. Blocking
/// (kitty and git are run as processes).
fn gather(term: &dyn Terminal, t: &Target, recent: &[String]) -> (Context, bool) {
    let mut text = Vec::new();
    if let Some(q) = &t.session.q {
        text.push(q.clone());
    }
    let mut clear = false;
    if let Ok(screen) = term.read_screen(&t.ctx) {
        clear = !crate::typing::choice_on_screen(&screen);
        let n = screen.chars().count();
        text.push(
            screen
                .chars()
                .skip(n.saturating_sub(MAX_SCREEN_CHARS))
                .collect(),
        );
    }
    text.extend(repo_files(t.ctx.cwd.as_deref()));
    if !recent.is_empty() {
        text.push(recent.join(" "));
    }
    let ctx = Context {
        text,
        prev_word: None,
    };
    (ctx, clear)
}

fn repo_files(cwd: Option<&str>) -> Vec<String> {
    let Some(cwd) = cwd.filter(|c| std::path::Path::new(c).is_absolute()) else {
        return Vec::new();
    };
    let args: Vec<String> = ["-c", "core.fsmonitor=false", "-C", cwd, "ls-files"]
        .map(String::from)
        .into();
    match crate::focus::run("git", &args) {
        Ok(out) if out.ok => out
            .stdout
            .lines()
            .take(MAX_FILES)
            .filter_map(|l| l.rsplit('/').next())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn spawn_build(layout: Layout, ctx: Context) -> JoinHandle<Engine> {
    tokio::task::spawn_blocking(move || {
        let t0 = Instant::now();
        let mut decoder = Decoder::new(layout, Lexicon::english());
        decoder.set_context(&ctx);
        tracing::info!(
            "keyboard decoder built in {} ms ({} context texts)",
            t0.elapsed().as_millis(),
            ctx.text.len()
        );
        Engine {
            decoder,
            ctx,
            dirty: false,
            clear: false,
        }
    })
}

fn bare_reply(kid: u64, seq: u64, err: ResultErr) -> KbCands {
    KbCands {
        kid,
        seq,
        cands: Vec::new(),
        typed: None,
        err: Some(err),
        line: None,
        tl: None,
        sel: None,
    }
}

/// The key a tap lands on.
fn tap_key(engine: &Mutex<Engine>, p: Point) -> Option<u32> {
    let e = engine.lock().unwrap();
    e.decoder.layout().key_at(p.x, p.y).map(|k| k.cp)
}

fn is_letter(cp: u32) -> bool {
    char::from_u32(cp).is_some_and(char::is_alphabetic)
}

/// Decodes a tap run (`taps`) or a swipe (`pts`) after `prev`, the word before it. A tap run
/// glued to a symbol is spelled as tapped first (`lit`): after `_ . / - :` a code token is likely.
async fn decode(
    engine: Arc<Mutex<Engine>>,
    prev: Option<String>,
    taps: Option<Vec<Point>>,
    pts: Vec<Point>,
    lit: Literal,
) -> Vec<String> {
    tokio::task::spawn_blocking(move || {
        let mut e = engine.lock().unwrap();
        if e.dirty || e.ctx.prev_word != prev {
            e.ctx.prev_word = prev;
            e.dirty = false;
            let ctx = e.ctx.clone();
            e.decoder.set_context(&ctx);
        }
        let found = match &taps {
            Some(taps) => e.decoder.decode_taps_with(taps, CANDS, lit),
            None => e.decoder.decode_stroke(&pts, CANDS),
        };
        clean(found.into_iter().map(|c| c.word).collect())
    })
    .await
    .unwrap_or_default()
}

impl KeysLink {
    /// The session whose keyboard is open as `kid`.
    pub fn sid_of(&self, kid: u64) -> Option<u64> {
        self.comp.as_ref().filter(|c| c.kid == kid).map(|c| c.sid)
    }

    /// `kb_start`. The decoder is built in the background, so the link keeps running; the first
    /// stroke waits for it. A repeated start with the same `kid` swaps the layout and keeps the
    /// composition and its tiles. `tiles` are the quick replies for a keyboard that opens now.
    pub async fn start(
        &mut self,
        term: &Arc<dyn Terminal>,
        t: &Target,
        kb: &KbStart,
        tiles: Vec<KbTile>,
    ) -> Started {
        let Ok(layout) = Layout::from_packed(&kb.keys) else {
            self.comp = None;
            return Started::Unusable;
        };
        if let Some(c) = self
            .comp
            .as_mut()
            .filter(|c| c.kid == kb.kid && c.sid == kb.sid)
        {
            let ctx = match c.engine().await {
                Some(e) => e.lock().unwrap().ctx.clone(),
                None => Context::default(),
            };
            c.build = Build::Pending(spawn_build(layout, ctx));
            return Started::Relaid;
        }
        let (term, ctx, recent) = (term.clone(), t.ctx.clone(), self.recent.clone());
        let session = t.session.clone();
        let build = Build::Pending(tokio::task::spawn_blocking(move || {
            let t = Target {
                session,
                ctx,
                refusal: None,
            };
            let (ctx, clear) = gather(term.as_ref(), &t, &recent);
            let mut decoder = Decoder::new(layout, Lexicon::english());
            decoder.set_context(&ctx);
            Engine {
                decoder,
                ctx,
                dirty: false,
                clear,
            }
        }));
        let after_kept = self.kept == Some((kb.sid, fingerprint(&t.session)));
        self.comp = Some(Comp {
            kid: kb.kid,
            sid: kb.sid,
            build,
            words: Words(Vec::new(), after_kept),
            last_cands: Vec::new(),
            choices: Vec::new(),
            taps: Vec::new(),
            tap_open: false,
            prefix: String::new(),
            glue: false,
            space: false,
            start_fp: fingerprint(&t.session),
            clear_at: None,
            last_seq: 0,
            tiles: tiles.clone(),
            sel: None,
            sel_taps: Vec::new(),
            answer: None,
        });
        Started::Opened(KbReplies { kid: kb.kid, tiles })
    }

    /// `kb_stroke`: decode, type the best word, answer with the candidates.
    #[cfg(test)]
    async fn stroke(&mut self, term: &Arc<dyn Terminal>, t: &Target, kb: &KbStroke) -> KbCands {
        self.strokes(term, t, std::slice::from_ref(kb)).await
    }

    /// Several `kb_stroke`s of one keyboard that queued up while the daemon was busy, oldest first.
    /// Consecutive letter taps join the tap run together: one decode, one edit. The answer is one
    /// `kb_cands` for the latest `seq`; the earlier ones get none (PROTOCOL §6a). Processing stops at
    /// the first stroke that fails, and the answer carries its error.
    pub async fn strokes(
        &mut self,
        term: &Arc<dyn Terminal>,
        t: &Target,
        kbs: &[KbStroke],
    ) -> KbCands {
        let Some(last) = kbs.last() else {
            return bare_reply(0, 0, ResultErr::Denied);
        };
        let (kid, seq) = (last.kid, last.seq);
        let Some(comp) = self.comp.as_mut().filter(|c| c.kid == kid) else {
            return bare_reply(kid, seq, ResultErr::Stale);
        };
        let Some(engine) = comp.engine().await else {
            self.comp = None;
            return bare_reply(kid, seq, ResultErr::Stale);
        };
        let mut inputs: Vec<Input> = Vec::new();
        for kb in kbs.iter().filter(|kb| kb.kid == kid) {
            let input = match unpack_points(&kb.pts) {
                Err(_) => Input::Bad,
                Ok(pts) if pts.is_empty() => Input::Empty,
                Ok(pts)
                    if Decoder::is_tap(&pts) && tap_key(&engine, pts[0]).is_some_and(is_letter) =>
                {
                    Input::Taps(vec![pts[0]])
                }
                Ok(pts) => Input::Stroke(pts),
            };
            match (inputs.last_mut(), input) {
                (Some(Input::Taps(run)), Input::Taps(more)) => run.extend(more),
                (_, input) => inputs.push(input),
            }
        }
        let mut reply = None;
        for input in inputs {
            let r = self.step(term, t, &engine, seq, input).await;
            let failed = r.err.is_some();
            reply = Some(r);
            if failed {
                break;
            }
        }
        if let Some(c) = self.comp.as_mut().filter(|c| c.kid == kid) {
            c.last_seq = seq;
            c.settle();
        }
        reply.unwrap_or_else(|| bare_reply(kid, seq, ResultErr::Stale))
    }

    /// One stroke, or one group of letter taps.
    async fn step(
        &mut self,
        term: &Arc<dyn Terminal>,
        t: &Target,
        engine: &Arc<Mutex<Engine>>,
        seq: u64,
        input: Input,
    ) -> KbCands {
        let Some(comp) = self.comp.as_mut() else {
            return bare_reply(0, seq, ResultErr::Stale);
        };
        let (new_taps, pts) = match input {
            Input::Bad => return comp.reply(seq, Vec::new(), None, Some(ResultErr::Denied)),
            Input::Empty => return comp.reply(seq, Vec::new(), None, None),
            Input::Taps(taps) => (Some(taps), Vec::new()),
            // a stroke from space, backspace or a symbol is that key's press however far the
            // finger moved: the device sends words only from letter keys (issue 20261207-45b6)
            Input::Stroke(pts)
                if Decoder::is_tap(&pts)
                    || tap_key(engine, pts[0]).is_some_and(|c| !is_letter(c)) =>
            {
                match tap_key(engine, pts[0]) {
                    Some(CP_SPACE) if comp.sel.is_some() => {
                        comp.clear_sel();
                        return comp.reply(seq, comp.last_cands.clone(), None, None);
                    }
                    Some(CP_SPACE) => {
                        comp.end_tap_run();
                        comp.glue = false;
                        comp.space = !comp.words.0.is_empty();
                        return comp.reply(seq, comp.last_cands.clone(), None, None);
                    }
                    Some(CP_BACKSPACE) => {
                        let res = self.del(term, t).await;
                        return match self.comp.as_ref() {
                            Some(c) => c.reply(seq, Vec::new(), None, res.err),
                            None => bare_reply(0, seq, ResultErr::Stale),
                        };
                    }
                    Some(c) => match char::from_u32(c) {
                        Some(sym) if sym.is_ascii_graphic() && !sym.is_alphabetic() => {
                            comp.clear_sel();
                            return Self::symbol(comp, term, t, seq, sym).await;
                        }
                        _ => return comp.reply(seq, comp.last_cands.clone(), None, None),
                    },
                    None => return comp.reply(seq, comp.last_cands.clone(), None, None),
                }
            }
            Input::Stroke(pts) => (None, pts),
        };
        if let Some(i) = comp.sel {
            return Self::respell(comp, term, t, engine, seq, i, new_taps, pts).await;
        }

        let tap = new_taps.is_some();
        let replace = tap && comp.tap_open && !comp.words.0.is_empty();
        let prev = if replace {
            comp.words.0.len().checked_sub(2)
        } else {
            comp.words.0.len().checked_sub(1)
        }
        .map(|i| comp.words.0[i].clone());
        let run = new_taps.as_ref().map(|new| {
            let mut run = comp.taps.clone();
            run.extend(new.iter().copied());
            run
        });
        let t0 = Instant::now();
        let n = new_taps.as_ref().map_or(1, Vec::len);
        let lit = comp.literal(replace);
        let cands = decode(engine.clone(), prev, run, pts, lit).await;
        tracing::info!(
            "keyboard stroke {seq} ({n} queued) decoded in {} ms: {} candidates",
            t0.elapsed().as_millis(),
            cands.len()
        );

        let Some(comp) = self.comp.as_mut() else {
            return bare_reply(0, seq, ResultErr::Stale);
        };
        let Some(word) = cands.first().cloned() else {
            // a swipe that is no word still ends the tap run: the next tap starts a new word
            if !tap {
                comp.end_tap_run();
            }
            return comp.reply(seq, cands, None, None);
        };
        let joins = replace || comp.glue;
        let full = if joins {
            format!("{}{word}", comp.prefix)
        } else {
            word.clone()
        };
        let edit = if joins {
            comp.words.replace_last(&full)
        } else {
            comp.words.push(&full)
        };
        if let Err(e) = comp.apply(term, t, &edit).await {
            return comp.reply(seq, cands, None, Some(e.0));
        }
        if joins {
            comp.words.set_last(full);
        } else {
            comp.prefix.clear();
            comp.words.0.push(full);
        }
        comp.glue = false;
        comp.space = false;
        match new_taps {
            Some(new) => {
                comp.taps.extend(new);
                comp.tap_open = true;
            }
            None => comp.end_tap_run(),
        }
        comp.last_cands.clone_from(&cands);
        comp.reply(seq, cands, Some(0), None)
    }

    /// Letter taps or a swipe on selected word `i` (proto 0.32): it becomes the decoded best. Taps
    /// extend the run begun on it since it was selected; the first one replaces the old word.
    #[expect(
        clippy::too_many_arguments,
        reason = "one step's state, as `step` has it"
    )]
    async fn respell(
        comp: &mut Comp,
        term: &Arc<dyn Terminal>,
        t: &Target,
        engine: &Arc<Mutex<Engine>>,
        seq: u64,
        i: usize,
        new_taps: Option<Vec<Point>>,
        pts: Vec<Point>,
    ) -> KbCands {
        let prev = i.checked_sub(1).map(|j| comp.words.0[j].clone());
        let run = new_taps.map(|new| {
            let mut run = comp.sel_taps.clone();
            run.extend(new);
            run
        });
        let cands = decode(engine.clone(), prev, run.clone(), pts, Literal::Auto).await;
        let Some(word) = cands.first().cloned() else {
            return comp.reply(seq, Vec::new(), None, None);
        };
        if let Err((e, _)) = comp.change(term, t, i, Some(word.clone())).await {
            return comp.reply(seq, Vec::new(), None, Some(e));
        }
        comp.chose(i, word, String::new(), cands);
        comp.sel_taps = run.unwrap_or_default();
        comp.reply(seq, Vec::new(), None, None)
    }

    /// A symbol tap: typed literally and glued to the word before it, or after a space tap the
    /// start of a new word (`ls -la`).
    async fn symbol(
        comp: &mut Comp,
        term: &Arc<dyn Terminal>,
        t: &Target,
        seq: u64,
        sym: char,
    ) -> KbCands {
        let new = comp.space || comp.words.0.is_empty();
        let joined = match comp.words.0.last().filter(|_| !new) {
            Some(last) => format!("{last}{sym}"),
            None => sym.to_string(),
        };
        let edit = if new {
            comp.words.push(&joined)
        } else {
            comp.words.replace_last(&joined)
        };
        if let Err(e) = comp.apply(term, t, &edit).await {
            return comp.reply(seq, Vec::new(), None, Some(e.0));
        }
        if new {
            comp.words.0.push(joined.clone());
        } else {
            comp.words.set_last(joined.clone());
        }
        comp.space = false;
        comp.end_tap_run();
        comp.prefix = joined;
        comp.glue = true;
        comp.last_cands.clear();
        comp.reply(seq, Vec::new(), None, None)
    }

    /// `kb_pick`, `kb_del`, `kb_send`, `kb_end`. With the result comes the `kb_cands` that shows the
    /// composition after a pick, a delete or a send (sent only to a device with proto >= 0.27).
    pub async fn cmd(
        &mut self,
        term: &Arc<dyn Terminal>,
        t: &Target,
        op: CmdOp,
        arg: Option<Arg>,
        hold_ms: Option<u64>,
    ) -> (CmdResult, Option<KbCands>) {
        let out = self.cmd_op(term, t, op, arg, hold_ms).await;
        if let Some(c) = self.comp.as_mut() {
            c.settle();
        }
        out
    }

    async fn cmd_op(
        &mut self,
        term: &Arc<dyn Terminal>,
        t: &Target,
        op: CmdOp,
        arg: Option<Arg>,
        hold_ms: Option<u64>,
    ) -> (CmdResult, Option<KbCands>) {
        let Some(comp) = self.comp.as_mut().filter(|c| c.sid == t.session.sid) else {
            let res = if op == CmdOp::KbEnd {
                CmdResult::ok()
            } else {
                fail(ResultErr::Stale, "no keyboard open")
            };
            return (res, None);
        };
        match op {
            CmdOp::KbPick => {
                let Some(Arg::Uint(i)) = arg else {
                    return (
                        fail(ResultErr::Denied, "kb_pick needs a candidate index"),
                        None,
                    );
                };
                if let Some(w) = comp.sel {
                    let c = comp.choices.get(w).cloned().unwrap_or_default();
                    let Some(word) = usize::try_from(i).ok().and_then(|i| c.cands.get(i)) else {
                        return (fail(ResultErr::Denied, "no such candidate"), None);
                    };
                    let word = format!("{}{word}", c.prefix);
                    return match comp.change(term, t, w, Some(word.clone())).await {
                        Ok(()) => {
                            comp.chose(w, word, c.prefix, c.cands);
                            comp.sel_taps.clear();
                            let shown = comp.reply(comp.last_seq, Vec::new(), None, None);
                            (CmdResult::ok(), Some(shown))
                        }
                        Err((e, m)) => (fail(e, &m), None),
                    };
                }
                let Some(word) = usize::try_from(i)
                    .ok()
                    .and_then(|i| comp.last_cands.get(i))
                    .cloned()
                else {
                    return (fail(ResultErr::Denied, "no such candidate"), None);
                };
                if comp.words.0.is_empty() {
                    return (fail(ResultErr::Stale, "nothing to replace"), None);
                }
                let word = format!("{}{word}", comp.prefix);
                let edit = comp.words.replace_last(&word);
                match comp.apply(term, t, &edit).await {
                    Ok(()) => {
                        comp.words.set_last(word);
                        comp.end_tap_run();
                        let shown =
                            comp.reply(comp.last_seq, comp.last_cands.clone(), Some(i), None);
                        (CmdResult::ok(), Some(shown))
                    }
                    Err((e, m)) => (fail(e, &m), None),
                }
            }
            CmdOp::KbReply => {
                comp.clear_sel();
                let index = match arg {
                    Some(Arg::Uint(i)) => usize::try_from(i).ok(),
                    _ => None,
                };
                let Some((i, text)) =
                    index.and_then(|i| comp.tiles.get(i).map(|tile| (i, tile.text.clone())))
                else {
                    return (fail(ResultErr::Denied, "no such tile"), None);
                };
                // the line's next word: after a space, never glued to a symbol
                let edit = comp.words.push(&text);
                match comp.apply(term, t, &edit).await {
                    Ok(()) => {
                        comp.words.0.push(text);
                        comp.space = false;
                        comp.end_tap_run();
                        comp.reset_glue();
                        comp.last_cands.clear();
                        tracing::info!("keyboard quick reply: tile {i}");
                        let shown = comp.reply(comp.last_seq, Vec::new(), None, None);
                        (CmdResult::ok(), Some(shown))
                    }
                    Err((e, m)) => (fail(e, &m), None),
                }
            }
            CmdOp::KbDel if comp.sel.is_some() => {
                let res = self.del(term, t).await;
                let shown = self
                    .comp
                    .as_ref()
                    .filter(|_| res.ok)
                    .map(|c| c.reply(c.last_seq, Vec::new(), None, None));
                (res, shown)
            }
            CmdOp::KbDel if matches!(arg, Some(Arg::Uint(1))) => self.del_char(term, t).await,
            CmdOp::KbDel => {
                let res = self.del(term, t).await;
                let shown = self
                    .comp
                    .as_ref()
                    .filter(|_| res.ok)
                    .map(|c| c.reply(c.last_seq, Vec::new(), None, None));
                (res, shown)
            }
            CmdOp::KbSend if comp.answer.is_some() => {
                comp.clear_sel();
                self.close_answer(true);
                (CmdResult::ok(), None)
            }
            CmdOp::KbEnd if comp.answer.is_some() => {
                self.close_answer(!matches!(arg, Some(Arg::Uint(1))));
                (CmdResult::ok(), None)
            }
            CmdOp::KbSend => {
                comp.clear_sel();
                if hold_ms.unwrap_or(0) < MIN_SEND_HOLD_MS {
                    return (fail(ResultErr::Denied, "hold-to-confirm too short"), None);
                }
                if comp.words.0.is_empty() {
                    return (fail(ResultErr::Denied, "nothing typed"), None);
                }
                if let Some(why) = t.refusal {
                    return (fail(ResultErr::Denied, why), None);
                }
                // the screen is read right before Enter, every time
                let (tm, ctx) = (term.clone(), t.ctx.clone());
                let res = tokio::task::spawn_blocking(move || {
                    crate::typing::press_enter(tm.as_ref(), &ctx)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                if let Err(m) = res {
                    comp.clear_at = None;
                    return (fail(map_err(&m), &m), None);
                }
                let words = std::mem::take(&mut comp.words.0);
                comp.words.1 = false;
                comp.space = false;
                self.kept = None;
                let to = if t.ctx.inbox.is_some() && t.ctx.tty.is_none() {
                    "inbox"
                } else {
                    "terminal"
                };
                tracing::info!(
                    "keyboard send: {} words to sid {} ({to})",
                    words.len(),
                    t.session.sid
                );
                comp.end_tap_run();
                comp.reset_glue();
                comp.last_cands.clear();
                // the agent takes the prompt: the next composition reads the screen again
                comp.clear_at = None;
                let shown = comp.reply(comp.last_seq, Vec::new(), None, None);
                self.remember(&words).await;
                (CmdResult::ok(), Some(shown))
            }
            CmdOp::KbEnd => {
                comp.clear_sel();
                let erase = matches!(arg, Some(Arg::Uint(1)));
                let edit = comp.words.all();
                let kid = comp.kid;
                let res = if erase && edit.erase > 0 {
                    comp.apply(term, t, &edit).await
                } else {
                    Ok(())
                };
                tracing::info!("keyboard closed (erase: {erase}, {} chars)", edit.erase);
                if !erase && !comp.words.0.is_empty() {
                    self.kept = Some((comp.sid, fingerprint(&t.session)));
                }
                if self.comp.as_ref().is_some_and(|c| c.kid == kid) {
                    self.comp = None;
                }
                let res = res.map_or_else(|(e, m)| fail(e, &m), |()| CmdResult::ok());
                (res, None)
            }
            _ => (fail(ResultErr::Unsupported, "not a keyboard command"), None),
        }
    }

    async fn del(&mut self, term: &Arc<dyn Terminal>, t: &Target) -> CmdResult {
        let Some(comp) = self.comp.as_mut().filter(|c| c.sid == t.session.sid) else {
            return fail(ResultErr::Stale, "no keyboard open");
        };
        if let Some(i) = comp.sel {
            return match comp.change(term, t, i, None).await {
                Ok(()) => {
                    comp.clear_sel();
                    comp.space &= !comp.words.0.is_empty();
                    CmdResult::ok()
                }
                Err((e, m)) => fail(e, &m),
            };
        }
        if comp.words.0.is_empty() {
            return CmdResult::ok();
        }
        let edit = comp.words.pop();
        match comp.apply(term, t, &edit).await {
            Ok(()) => {
                comp.words.0.pop();
                comp.space = false;
                comp.end_tap_run();
                comp.reset_glue();
                comp.last_cands.clear();
                CmdResult::ok()
            }
            Err((e, m)) => fail(e, &m),
        }
    }

    /// `kb_del` with `arg` 1 (proto 0.27): one character. In an open tap run the last tap is
    /// dropped and the run decoded again, so the word and the candidates follow the taps left;
    /// otherwise the last word loses its last character literally. Either way, and after a
    /// pending space is taken back, the next taps extend the word (`Comp::reopen`); a swipe
    /// still starts a new word. A word that empties goes with the space before it.
    async fn del_char(
        &mut self,
        term: &Arc<dyn Terminal>,
        t: &Target,
    ) -> (CmdResult, Option<KbCands>) {
        let Some(comp) = self.comp.as_mut().filter(|c| c.sid == t.session.sid) else {
            return (fail(ResultErr::Stale, "no keyboard open"), None);
        };
        let seq = comp.last_seq;
        if comp.words.0.is_empty() {
            let shown = comp.reply(seq, Vec::new(), None, None);
            return (CmdResult::ok(), Some(shown));
        }
        // the space just tapped: it was never typed, so only the line changes; the last word's
        // candidates stay pickable, as they were before the space, and the next taps extend it
        if comp.space {
            comp.space = false;
            let cands = comp.reopen().await;
            if comp.last_cands.is_empty() {
                comp.last_cands = cands;
            }
            let shown = comp.reply(seq, comp.last_cands.clone(), None, None);
            return (CmdResult::ok(), Some(shown));
        }
        if comp.tap_open && comp.taps.len() > 1 {
            if let Some(engine) = comp.engine().await {
                let mut run = comp.taps.clone();
                run.pop();
                let prev = comp
                    .words
                    .0
                    .len()
                    .checked_sub(2)
                    .map(|i| comp.words.0[i].clone());
                let lit = comp.literal(true);
                let cands = decode(engine, prev, Some(run.clone()), Vec::new(), lit).await;
                let Some(comp) = self.comp.as_mut() else {
                    return (fail(ResultErr::Stale, "no keyboard open"), None);
                };
                if let Some(best) = cands.first() {
                    let word = format!("{}{best}", comp.prefix);
                    let edit = comp.words.replace_last(&word);
                    return match comp.apply(term, t, &edit).await {
                        Ok(()) => {
                            comp.words.set_last(word);
                            comp.taps = run;
                            comp.last_cands.clone_from(&cands);
                            let shown = comp.reply(seq, cands, Some(0), None);
                            (CmdResult::ok(), Some(shown))
                        }
                        Err((e, m)) => (fail(e, &m), None),
                    };
                }
            }
        }
        let Some(comp) = self.comp.as_mut() else {
            return (fail(ResultErr::Stale, "no keyboard open"), None);
        };
        // the run's only tap after a symbol: back to the glued word, ready for the next tap
        if comp.tap_open && comp.taps.len() == 1 && !comp.prefix.is_empty() {
            let prefix = comp.prefix.clone();
            let edit = comp.words.replace_last(&prefix);
            return match comp.apply(term, t, &edit).await {
                Ok(()) => {
                    comp.words.set_last(prefix);
                    comp.end_tap_run();
                    comp.glue = true;
                    comp.last_cands.clear();
                    (
                        CmdResult::ok(),
                        Some(comp.reply(seq, Vec::new(), None, None)),
                    )
                }
                Err((e, m)) => (fail(e, &m), None),
            };
        }
        let Some((edit, short)) = comp.words.trim() else {
            return (
                CmdResult::ok(),
                Some(comp.reply(seq, Vec::new(), None, None)),
            );
        };
        match comp.apply(term, t, &edit).await {
            Ok(()) => {
                let cands = if let Some(w) = short {
                    comp.words.set_last(w);
                    comp.reopen().await
                } else {
                    comp.words.0.pop();
                    comp.end_tap_run();
                    comp.reset_glue();
                    Vec::new()
                };
                comp.last_cands.clone_from(&cands);
                let typed = (!cands.is_empty()).then_some(0);
                (CmdResult::ok(), Some(comp.reply(seq, cands, typed, None)))
            }
            Err((e, m)) => (fail(e, &m), None),
        }
    }

    /// `kb_sel` (proto 0.32): select the word at byte `off` of the composition, or clear the
    /// selection (`None`, or past the end). Touches no terminal.
    pub fn select(&mut self, sid: u64, off: Option<u64>) -> (CmdResult, Option<KbCands>) {
        let Some(comp) = self.comp.as_mut().filter(|c| c.sid == sid) else {
            return (fail(ResultErr::Stale, "no keyboard open"), None);
        };
        let at = off
            .and_then(|o| usize::try_from(o).ok())
            .and_then(|o| comp.words.word_at(o));
        if at != comp.sel {
            comp.sel_taps.clear();
        }
        comp.sel = at;
        let cands = if at.is_some() {
            Vec::new()
        } else {
            comp.last_cands.clone()
        };
        let shown = comp.reply(comp.last_seq, cands, None, None);
        (CmdResult::ok(), Some(shown))
    }

    /// `kb_text` (proto 0.32): the composition from byte `off`. Past the end: an empty page at
    /// the end, and `stale`.
    pub fn page(&self, sid: u64, off: u64) -> (CmdResult, Option<KbText>) {
        let Some(comp) = self.comp.as_ref().filter(|c| c.sid == sid) else {
            return (fail(ResultErr::Stale, "no keyboard open"), None);
        };
        let want = usize::try_from(off).unwrap_or(usize::MAX);
        let (at, text, tl) = comp.words.page(comp.space, want, MAX_PAGE_BYTES);
        let page = KbText {
            kid: comp.kid,
            off: at as u64,
            text,
            tl: tl as u64,
            sel: comp.sel.map(|i| comp.words.span(i)),
        };
        let res = if want > tl {
            fail(ResultErr::Stale, "past the end")
        } else {
            CmdResult::ok()
        };
        (res, Some(page))
    }

    /// Makes the keyboard just opened as `kid` an answer keyboard (proto 0.32): it composes the
    /// draft for question `qi` of request `rid`, starting from `text`, and types nothing. Returns
    /// the `kb_cands` (seq 0) that shows the device the text it starts from.
    pub fn answer(&mut self, kid: u64, rid: u64, qi: u64, text: &str) -> Option<KbCands> {
        let c = self.comp.as_mut().filter(|c| c.kid == kid)?;
        c.answer = Some((rid, qi));
        c.words = Words(text.split_whitespace().map(str::to_owned).collect(), false);
        c.settle();
        Some(c.reply(0, Vec::new(), None, None))
    }

    /// The answer keyboard closes; with `keep`, its text becomes the question's draft.
    fn close_answer(&mut self, keep: bool) {
        if let Some(c) = self.comp.take() {
            if let (Some((rid, qi)), true) = (c.answer, keep) {
                let text = c.words.0.join(" ");
                tracing::info!(
                    "answer keyboard closed: draft for rid {rid} q{qi} ({} bytes)",
                    text.len()
                );
                self.draft = Some(Draft { rid, qi, text });
            }
        }
    }

    /// The draft an answer keyboard left, once.
    pub fn take_draft(&mut self) -> Option<Draft> {
        self.draft.take()
    }

    /// Sent words are vocabulary for what the user types next.
    async fn remember(&mut self, words: &[String]) {
        self.recent.extend(words.iter().cloned());
        let n = self.recent.len();
        self.recent.drain(..n.saturating_sub(MAX_RECENT));
        if let Some(c) = self.comp.as_mut() {
            if let Some(e) = c.engine().await {
                let mut e = e.lock().unwrap();
                e.ctx.text.push(words.join(" "));
                e.dirty = true;
            }
        }
    }
}

fn fail(err: ResultErr, msg: &str) -> CmdResult {
    CmdResult {
        ok: false,
        err: Some(err),
        msg: Some(msg.to_owned()),
        pos: None,
        qi: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus::FocusError;
    use agentlink_keys::pack_points;
    use agentlink_keys::synth::{synth_stroke, synth_taps, synth_taps_within, Rng, SynthParams};

    /// A terminal that records what is typed and counts screen reads: each would be one
    /// `kitty @` call.
    struct Fake {
        screen: Mutex<String>,
        reads: Mutex<usize>,
        sent: Mutex<Vec<String>>,
    }
    impl Default for Fake {
        fn default() -> Self {
            Fake {
                screen: Mutex::new("> \n".into()),
                reads: Mutex::new(0),
                sent: Mutex::new(Vec::new()),
            }
        }
    }
    impl Terminal for Fake {
        fn read_screen(&self, _: &HostCtx) -> Result<String, FocusError> {
            *self.reads.lock().unwrap() += 1;
            Ok(self.screen.lock().unwrap().clone())
        }
        fn send_keys(&self, _: &HostCtx, k: &str) -> Result<(), FocusError> {
            self.sent.lock().unwrap().push(k.to_owned());
            Ok(())
        }
    }
    impl Fake {
        fn reads(&self) -> usize {
            std::mem::take(&mut *self.reads.lock().unwrap())
        }
    }

    fn target(refusal: Option<&'static str>) -> Target {
        Target {
            session: Session::delta(7),
            ctx: HostCtx::default(),
            refusal,
        }
    }

    async fn open_with(layout: Layout) -> (KeysLink, Arc<Fake>, Arc<dyn Terminal>, Layout) {
        let fake = Arc::new(Fake::default());
        let term: Arc<dyn Terminal> = fake.clone();
        let mut k = KeysLink::default();
        let start = KbStart {
            kid: 1,
            sid: 7,
            keys: layout.to_packed(),
            rid: None,
            qi: None,
        };
        assert!(matches!(
            k.start(&term, &target(None), &start, crate::tiles::defaults())
                .await,
            Started::Opened(_)
        ));
        (k, fake, term, layout)
    }

    async fn open() -> (KeysLink, Arc<Fake>, Arc<dyn Terminal>, Layout) {
        open_with(Layout::stopwatch_qwerty()).await
    }

    fn swipe(layout: &Layout, word: &str, seq: u64) -> KbStroke {
        let pts = synth_stroke(layout, word, &mut Rng::new(seq), &SynthParams::default()).unwrap();
        KbStroke {
            kid: 1,
            seq,
            pts: pack_points(&pts),
        }
    }

    fn taps(layout: &Layout, word: &str, seq0: u64) -> Vec<KbStroke> {
        synth_taps(layout, word, &mut Rng::new(5), &SynthParams::default())
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, p)| KbStroke {
                kid: 1,
                seq: seq0 + i as u64,
                pts: pack_points(&[*p]),
            })
            .collect()
    }

    fn tap_at(x: i16, y: i16, seq: u64) -> KbStroke {
        KbStroke {
            kid: 1,
            seq,
            pts: pack_points(&[Point { x, y, t_ms: 0 }]),
        }
    }

    fn sent(f: &Fake) -> Vec<String> {
        std::mem::take(&mut *f.sent.lock().unwrap())
    }

    fn back(n: usize) -> String {
        "\\x7f".repeat(n)
    }

    #[test]
    fn edits_erase_exactly_what_was_typed() {
        let mut w = Words::default();
        assert_eq!(
            w.push("hello"),
            Edit {
                erase: 0,
                text: "hello".into()
            }
        );
        w.0.push("hello".into());
        assert_eq!(w.push("world").text, " world");
        w.0.push("world".into());
        assert_eq!(
            w.replace_last("word"),
            Edit {
                erase: 6,
                text: " word".into()
            }
        );
        assert_eq!(w.pop().erase, 6);
        assert_eq!(w.all().erase, 11);
        assert_eq!(w.line(false), "hello world");
        assert_eq!(w.line(true), "hello world ");
        w.0.pop();
        assert_eq!(
            w.replace_last("jello"),
            Edit {
                erase: 5,
                text: "jello".into()
            }
        );
    }

    #[test]
    fn a_rewrite_retypes_from_the_word_it_changes() {
        let w = Words(vec!["go".into(), "on".into(), "now".into()], false);
        let (e, after) = w.rewrite(1, Some("in"));
        assert_eq!((e.erase, e.text.as_str()), (7, " in now"));
        assert_eq!(after, ["go", "in", "now"]);
        let (e, after) = w.rewrite(0, None);
        assert_eq!(
            (e.erase, e.text.as_str()),
            (9, "on now"),
            "the new first word has no space"
        );
        assert_eq!(after, ["on", "now"]);
        let (e, after) = w.rewrite(2, None);
        assert_eq!((e.erase, e.text.as_str(), after.len()), (4, "", 2));
        let kept = Words(vec!["go".into()], true);
        assert_eq!(
            kept.rewrite(0, None).0,
            Edit {
                erase: 3,
                text: String::new()
            }
        );
    }

    #[test]
    fn a_page_is_cut_on_character_boundaries() {
        let w = Words(vec!["héllo".into(), "world".into()], false);
        assert_eq!(w.page(true, 0, 400), (0, "héllo world ".into(), 13));
        assert_eq!(w.page(false, 0, 2).1, "h", "é is not split");
        assert_eq!(
            w.page(false, 2, 3),
            (1, "él".into(), 12),
            "back to é's start"
        );
        assert_eq!(w.page(false, 99, 3), (12, String::new(), 12));
        assert_eq!(w.span(1), ByteSpan(7, 5));
        assert_eq!(w.word_at(0), Some(0));
        assert_eq!(w.word_at(6), Some(1), "the space selects the word after it");
        assert_eq!(w.word_at(11), Some(1));
        assert_eq!(w.word_at(12), None);
    }

    #[test]
    fn a_trim_takes_one_character_and_an_empty_word_with_its_space() {
        let mut w = Words(vec!["go".into(), "on".into()], false);
        let (e, short) = w.trim().unwrap();
        assert_eq!((e.erase, short.as_deref()), (1, Some("o")));
        w.0[1] = "o".into();
        let (e, short) = w.trim().unwrap();
        assert_eq!((e.erase, short), (2, None), "the word and its space");
        w.0 = vec!["a".into()];
        assert_eq!(w.trim().unwrap().0.erase, 1, "the first word has no space");
        assert!(Words::default().trim().is_none());
    }

    #[test]
    fn the_line_is_the_end_of_the_text_on_a_character_boundary() {
        let w = Words(vec!["x".repeat(130)], false);
        assert_eq!(w.line(false).len(), MAX_LINE_BYTES);
        // a 2-byte character straddles the cut: it is left out, not split
        let w = Words(vec![format!("é{}", "y".repeat(MAX_LINE_BYTES - 1))], false);
        assert_eq!(w.line(false), "y".repeat(MAX_LINE_BYTES - 1));
    }

    #[tokio::test]
    async fn an_earlier_word_keeps_its_candidates_and_changes_by_retyping() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        for (i, w) in ["hello", "there", "world"].iter().enumerate() {
            let r = k.stroke(&term, &t, &swipe(&layout, w, i as u64 + 1)).await;
            assert_eq!(r.err, None);
        }
        sent(&fake);
        let c = k.comp.as_mut().unwrap();
        assert_eq!(c.choices.len(), 3);
        assert!(c.choices.iter().all(|ch| !ch.cands.is_empty()));
        let first = c.words.0[0].clone();
        let other = c.choices[0]
            .cands
            .iter()
            .find(|w| **w != first)
            .cloned()
            .unwrap();
        let (third, cands) = (c.words.0[2].clone(), c.last_cands.clone());
        c.change(&term, &t, 0, Some(other.clone())).await.unwrap();
        let line = format!("{} {} {third}", c.words.0[0], c.words.0[1]);
        assert_eq!(c.words.0[0], other);
        assert_eq!(c.choices[0].word, other, "it can be changed again");
        assert_eq!(c.last_cands, cands, "the last word is untouched");
        let typed = sent(&fake).concat();
        assert!(typed.ends_with(&line), "{typed}");
        // deleting the last word brings back the one before it with its candidates
        c.change(&term, &t, 2, None).await.unwrap();
        assert_eq!(c.words.0.len(), 2);
        assert_eq!(c.last_cands, c.choices[1].cands);
        assert!(c.change(&term, &t, 2, None).await.is_err());
    }

    #[tokio::test]
    async fn a_selected_middle_word_is_replaced_or_deleted_by_retyping() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        for (i, w) in ["hello", "there", "world"].iter().enumerate() {
            k.stroke(&term, &t, &swipe(&layout, w, i as u64 + 1)).await;
        }
        sent(&fake);
        let words = k.comp.as_ref().unwrap().words.0.clone();
        let mid = words[0].len() + 1;
        let (res, shown) = k.select(7, Some(mid as u64 + 1));
        assert!(res.ok);
        let shown = shown.unwrap();
        assert_eq!(shown.sel, Some(ByteSpan(mid as u64, words[1].len() as u64)));
        assert!(shown.cands.contains(&words[1]), "the word's own candidates");
        assert_eq!(
            k.select(8, None).0.err,
            Some(ResultErr::Stale),
            "another session"
        );
        let i = shown.cands.iter().position(|w| *w != words[1]).unwrap();
        let other = shown.cands[i].clone();
        let (res, _) = k
            .cmd(&term, &t, CmdOp::KbPick, Some(Arg::Uint(i as u64)), None)
            .await;
        assert!(res.ok);
        let erase = back(1 + words[1].chars().count() + 1 + words[2].chars().count());
        assert_eq!(sent(&fake), vec![format!("{erase} {other} {}", words[2])]);
        // still selected: a delete takes it and its space
        let (res, shown) = k.cmd(&term, &t, CmdOp::KbDel, None, None).await;
        assert!(res.ok);
        let line = format!("{} {}", words[0], words[2]);
        assert_eq!(shown.unwrap().line.as_deref(), Some(line.as_str()));
        assert_eq!(k.comp.as_ref().unwrap().sel, None);
        // a selection past the end clears it
        let (_, shown) = k.select(7, Some(999));
        assert_eq!(shown.unwrap().sel, None);
    }

    #[tokio::test]
    async fn the_text_is_served_in_pages_and_past_the_end_is_stale() {
        let (mut k, _fake, term, layout) = open().await;
        let t = target(None);
        k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await;
        let w = k.comp.as_ref().unwrap().words.0[0].clone();
        let (res, page) = k.page(7, 0);
        let page = page.unwrap();
        assert!(res.ok);
        assert_eq!(
            (page.off, page.text.as_str(), page.tl),
            (0, w.as_str(), w.len() as u64)
        );
        let (res, page) = k.page(7, 1000);
        assert_eq!(res.err, Some(ResultErr::Stale));
        assert_eq!(
            (page.as_ref().unwrap().off, page.unwrap().text),
            (w.len() as u64, String::new())
        );
        assert_eq!(k.page(8, 0).0.err, Some(ResultErr::Stale));
    }

    #[tokio::test]
    async fn an_answer_keyboard_types_nothing_and_leaves_a_draft() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        let shown = k.answer(1, 42, 3, "ship it").unwrap();
        assert_eq!(
            (shown.kid, shown.seq, shown.line.as_deref(), shown.tl),
            (1, 0, Some("ship it"), Some(7)),
            "the device is shown the text it starts from"
        );
        assert!(shown.cands.is_empty() && k.answer(9, 42, 3, "x").is_none());
        k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await;
        assert!(sent(&fake).is_empty(), "nothing reaches the terminal");
        let (res, _) = k.cmd(&term, &t, CmdOp::KbSend, None, None).await;
        assert!(res.ok, "Done needs no hold");
        let d = k.take_draft().unwrap();
        assert_eq!((d.rid, d.qi), (42, 3));
        assert!(d.text.starts_with("ship it "), "{}", d.text);
        assert!(k.take_draft().is_none() && k.sid_of(1).is_none());
        // closed with kb_end arg 1: the draft is left as it was
        let (mut k, _fake, term, _) = open().await;
        let _ = k.answer(1, 42, 3, "x");
        k.cmd(&term, &t, CmdOp::KbEnd, Some(Arg::Uint(1)), None)
            .await;
        assert!(k.take_draft().is_none());
    }

    #[tokio::test]
    async fn a_stroke_types_the_best_word_and_a_pick_replaces_it() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        let r = k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await;
        assert_eq!((r.err, r.typed), (None, Some(0)));
        assert!(r.cands.len() >= 2 && r.cands.len() <= CANDS);
        assert_eq!(sent(&fake), vec![r.cands[0].clone()]);
        assert_eq!(r.line.as_deref(), Some(r.cands[0].as_str()));

        let r2 = k.stroke(&term, &t, &swipe(&layout, "world", 2)).await;
        assert_eq!(sent(&fake), vec![format!(" {}", r2.cands[0])]);

        let (res, shown) = k
            .cmd(&term, &t, CmdOp::KbPick, Some(Arg::Uint(1)), None)
            .await;
        assert!(res.ok);
        let erase = back(1 + r2.cands[0].chars().count());
        assert_eq!(sent(&fake), vec![format!("{erase} {}", r2.cands[1])]);
        let shown = shown.unwrap();
        assert_eq!((shown.seq, shown.typed), (2, Some(1)));
        assert_eq!(shown.line, Some(format!("{} {}", r.cands[0], r2.cands[1])));

        let (res, _) = k
            .cmd(&term, &t, CmdOp::KbPick, Some(Arg::Uint(9)), None)
            .await;
        assert_eq!(res.err, Some(ResultErr::Denied));
    }

    #[tokio::test]
    async fn taps_extend_one_word_and_delete_erases_it() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        let mut last = Vec::new();
        for kb in taps(&layout, "hi", 0) {
            last = k.stroke(&term, &t, &kb).await.cands;
        }
        let keys = sent(&fake);
        assert_eq!(
            keys.len(),
            2,
            "first letter, then erase + retype in one: {keys:?}"
        );
        assert!(keys[1].ends_with(&last[0]) && keys[1].starts_with("\\x7f"));
        let (res, _) = k.cmd(&term, &t, CmdOp::KbDel, None, None).await;
        assert!(res.ok);
        assert_eq!(sent(&fake), vec![back(last[0].chars().count())]);
    }

    /// Issue 20261206-e51c: driver calls (each one `kitty @` process) for quick taps. Before the
    /// fix 8 taps of "keyboard" cost 9 screen reads and 15 send-texts; one by one they now cost
    /// the opening read and 8 send-texts, and queued up together one send-text.
    #[tokio::test]
    async fn quick_taps_cost_one_send_text_each_and_no_screen_reads() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        let strokes = taps(&layout, "keyboard", 1);
        assert_eq!(strokes.len(), 8);
        for kb in &strokes {
            let r = k.stroke(&term, &t, kb).await;
            assert_eq!(r.err, None);
        }
        assert_eq!((fake.reads(), sent(&fake).len()), (1, 8));

        // the same taps queued up while the daemon was busy: one decode, one edit, one answer
        let (mut k, fake, term, layout) = open().await;
        let strokes = taps(&layout, "keyboard", 1);
        let r = k.strokes(&term, &t, &strokes).await;
        assert_eq!((r.seq, r.typed, r.err), (8, Some(0), None));
        let keys = sent(&fake);
        assert_eq!((fake.reads(), keys.len()), (1, 1));
        assert_eq!(keys[0], r.cands[0]);
        assert_eq!(r.line.as_deref(), Some(r.cands[0].as_str()));

        // and they decode exactly as if they had come one by one
        let (mut one, _, term1, _) = open().await;
        let mut r1 = None;
        for kb in &strokes {
            r1 = Some(one.stroke(&term1, &t, kb).await);
        }
        assert_eq!(r1.unwrap().cands, r.cands);
    }

    #[tokio::test]
    async fn queued_strokes_keep_their_order_around_a_space() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        let space = layout
            .keys()
            .iter()
            .find(|k| k.cp == CP_SPACE)
            .copied()
            .unwrap();
        let mut batch = taps(&layout, "hi", 1);
        batch.push(tap_at(space.x + space.w / 2, space.y + space.h / 2, 3));
        batch.extend(taps(&layout, "go", 4));
        let r = k.strokes(&term, &t, &batch).await;
        assert_eq!((r.seq, r.err), (5, None));
        let keys = sent(&fake);
        assert_eq!(keys.len(), 2, "one edit per tap word: {keys:?}");
        assert!(keys[1].starts_with(' '), "the second word after a space");
        assert_eq!(r.line.unwrap().split(' ').count(), 2);
    }

    /// The e-reader's keys: 44x62 with 3 px gaps (synth.rs).
    fn reader() -> Layout {
        agentlink_keys::synth::gapped_qwerty(480, (44, 62), (3, 8))
    }

    /// Taps on `word`'s keys, each within 14 px across and 16 px down of the centre (the
    /// hardware test's finger), as the e-reader sends them: touch-down and lift.
    fn taps_within(layout: &Layout, word: &str, seed: u64, seq0: u64) -> Vec<KbStroke> {
        let pts = synth_taps_within(layout, word, &mut Rng::new(seed), 14.0, 16.0).unwrap();
        pts.iter()
            .enumerate()
            .map(|(i, p)| KbStroke {
                kid: 1,
                seq: seq0 + i as u64,
                pts: pack_points(&[*p, Point { t_ms: 60, ..*p }]),
            })
            .collect()
    }

    fn space_tap(layout: &Layout, seq: u64) -> KbStroke {
        let k = layout.keys().iter().find(|k| k.cp == CP_SPACE).unwrap();
        tap_at(k.x + k.w / 2, k.y + k.h / 2, seq)
    }

    /// Hardware finding (issue 20261207-ef75): jittered taps inside their keys typed `bluest` for
    /// `kbtest` and `pay` for `ota`. Words come out as tapped, one by one or queued up.
    #[tokio::test]
    async fn taps_inside_their_keys_type_what_was_tapped() {
        let layout = reader();
        let t = target(None);
        for seed in 0..6 {
            let words = ["kbtest", "ota", "agentlink", "json"];
            let (mut k, fake, term, _) = open_with(layout.clone()).await;
            let mut seq = 1;
            for w in words {
                for kb in taps_within(&layout, w, seed, seq) {
                    k.stroke(&term, &t, &kb).await;
                }
                seq += 20;
                k.stroke(&term, &t, &space_tap(&layout, seq)).await;
                seq += 1;
            }
            let r = k.stroke(&term, &t, &space_tap(&layout, seq)).await;
            assert_eq!(
                r.line.as_deref(),
                Some("kbtest ota agentlink json "),
                "seed {seed}"
            );
            assert!(sent(&fake).concat().ends_with(" json"));

            // all queued up behind one another: the same
            let (mut k, _, term, _) = open_with(layout.clone()).await;
            let mut batch = Vec::new();
            let mut seq = 1;
            for w in words {
                batch.extend(taps_within(&layout, w, seed, seq));
                seq += 20;
                batch.push(space_tap(&layout, seq));
                seq += 1;
            }
            let r = k.strokes(&term, &t, &batch).await;
            assert_eq!(
                r.line.as_deref(),
                Some("kbtest ota agentlink json "),
                "seed {seed}"
            );
        }
    }

    /// Issue 20261207-45b6: "kbtest", space, "agentlink" typed one word, "industrializing".
    /// A space ends the run whatever the stroke looks like, and so does a swipe that is no word.
    #[tokio::test]
    async fn a_space_or_a_swipe_always_ends_the_tap_run() {
        let layout = reader();
        let t = target(None);
        let space = *layout.keys().iter().find(|k| k.cp == CP_SPACE).unwrap();
        let (cx, cy) = (space.x + space.w / 2, space.y + space.h / 2);
        let drags = [
            // the finger moved 30 px along the bar
            vec![
                Point {
                    x: cx,
                    y: cy,
                    t_ms: 0,
                },
                Point {
                    x: cx + 30,
                    y: cy,
                    t_ms: 90,
                },
            ],
            // or slid up off it, onto the letters
            vec![
                Point {
                    x: cx,
                    y: cy,
                    t_ms: 0,
                },
                Point {
                    x: cx,
                    y: cy - 60,
                    t_ms: 90,
                },
            ],
        ];
        for drag in drags {
            for queued in [false, true] {
                let (mut k, _, term, _) = open_with(layout.clone()).await;
                let mut batch = taps_within(&layout, "kbtest", 1, 1);
                batch.push(KbStroke {
                    kid: 1,
                    seq: 20,
                    pts: pack_points(&drag),
                });
                batch.extend(taps_within(&layout, "agentlink", 2, 21));
                let r = if queued {
                    k.strokes(&term, &t, &batch).await
                } else {
                    let mut r = None;
                    for kb in &batch {
                        r = Some(k.stroke(&term, &t, kb).await);
                    }
                    r.unwrap()
                };
                assert_eq!(r.line.as_deref(), Some("kbtest agentlink"), "{drag:?}");
            }
        }
        // a swipe from a letter off the screen's edge: no word, and the run still ends
        let (mut k, _, term, _) = open_with(layout.clone()).await;
        let q = *layout.keys().iter().find(|k| k.cp == 'q' as u32).unwrap();
        for kb in taps_within(&layout, "kbtest", 1, 1) {
            k.stroke(&term, &t, &kb).await;
        }
        let off =
            [(q.x + 5, q.y + 5), (q.x - 300, q.y - 300)].map(|(x, y)| Point { x, y, t_ms: 0 });
        let r = k
            .stroke(
                &term,
                &t,
                &KbStroke {
                    kid: 1,
                    seq: 20,
                    pts: pack_points(&off),
                },
            )
            .await;
        assert!(r.cands.is_empty(), "{:?}", r.cands);
        let mut r = None;
        for kb in taps_within(&layout, "ota", 3, 21) {
            r = Some(k.stroke(&term, &t, &kb).await);
        }
        assert_eq!(r.unwrap().line.as_deref(), Some("kbtest ota"));
    }

    /// The terminal's text after `keys` (send-text escapes: `\\x7f` erases one character).
    fn replay(term: &mut String, keys: &[String]) {
        for k in keys {
            let mut rest = k.as_str();
            while let Some(r) = rest.strip_prefix("\\x7f") {
                term.pop();
                rest = r;
            }
            term.push_str(rest);
        }
    }

    /// Issue 20261207-0ffb: a space tap types nothing until the next word, so a delete right after
    /// it trimmed the word before. It takes back the space, and the box (the line, the pending
    /// space aside) matches the terminal at every step.
    #[tokio::test]
    async fn a_delete_after_a_space_takes_back_the_space() {
        let layout = reader();
        let t = target(None);
        let (mut k, fake, term, _) = open_with(layout.clone()).await;
        let mut screen = String::new();
        let mut seq = 1;
        let mut check = |line: Option<String>, fake: &Fake, want: &str| {
            replay(&mut screen, &sent(fake));
            let line = line.unwrap();
            assert_eq!(line, want);
            assert_eq!(screen, line.trim_end(), "the terminal holds the line");
        };
        let one = || Some(Arg::Uint(1));
        let tap_word = async |k: &mut KeysLink, w: &str, seq: &mut u64| {
            let mut r = None;
            for kb in taps_within(&layout, w, *seq, *seq) {
                r = Some(k.stroke(&term, &t, &kb).await);
            }
            *seq += 20;
            r.unwrap()
        };

        let r = tap_word(&mut k, "hello", &mut seq).await;
        check(r.line, &fake, "hello");
        let r = k.stroke(&term, &t, &space_tap(&layout, seq)).await;
        check(r.line, &fake, "hello ");
        assert_eq!(r.cands[0], "hello", "the word's candidates stay");
        // ⌫: the space only; nothing reaches the terminal
        let (res, shown) = k.cmd(&term, &t, CmdOp::KbDel, one(), None).await;
        assert!(res.ok);
        let shown = shown.unwrap();
        assert!(fake.sent.lock().unwrap().is_empty());
        assert_eq!(shown.cands[0], "hello");
        check(shown.line, &fake, "hello");
        // ⌫ again: the word's last letter
        let (_, shown) = k.cmd(&term, &t, CmdOp::KbDel, one(), None).await;
        check(shown.unwrap().line, &fake, "hell");

        // a space, a letter, ⌫: the letter goes with its space, none lingers
        k.stroke(&term, &t, &space_tap(&layout, seq)).await;
        let r = tap_word(&mut k, "w", &mut seq).await;
        check(r.line, &fake, "hell w");
        let (_, shown) = k.cmd(&term, &t, CmdOp::KbDel, one(), None).await;
        check(shown.unwrap().line, &fake, "hell");

        // a space, then a pick: the space stays after the picked word
        let r = tap_word(&mut k, "go", &mut seq).await;
        check(r.line, &fake, "hell go");
        k.stroke(&term, &t, &space_tap(&layout, seq)).await;
        let (_, shown) = k.cmd(&term, &t, CmdOp::KbPick, one(), None).await;
        let shown = shown.unwrap();
        let picked = format!("hell {} ", r.cands[1]);
        check(shown.line, &fake, &picked);

        // a space, then a tile: after one space
        let (_, shown) = k
            .cmd(&term, &t, CmdOp::KbReply, Some(Arg::Uint(0)), None)
            .await;
        check(shown.unwrap().line, &fake, &format!("{picked}yes"));

        // a space, then a long ⌫: the word and the space
        k.stroke(&term, &t, &space_tap(&layout, seq)).await;
        let (_, shown) = k.cmd(&term, &t, CmdOp::KbDel, None, None).await;
        check(shown.unwrap().line, &fake, picked.trim_end());
    }

    /// Issue 20261208-592a, hardware: `kbtest` ⌫⌫ `st` typed `kbte st`, and `agentlink` space ⌫
    /// `json` typed `agentlink json`. After a trim or a space taken back the line ends in the word,
    /// so the next taps extend it, the candidates are for the whole word, and a pick replaces the
    /// whole word. The terminal holds the line at every step.
    #[tokio::test]
    async fn taps_after_a_delete_extend_the_word_left() {
        let layout = reader();
        let t = target(None);
        let one = || Some(Arg::Uint(1));
        for seed in 0..4 {
            let (mut k, fake, term, _) = open_with(layout.clone()).await;
            let mut screen = String::new();
            let mut seq = 1;
            let mut check = |line: Option<String>, fake: &Fake, want: &str| {
                replay(&mut screen, &sent(fake));
                let line = line.unwrap();
                assert_eq!(line, want, "seed {seed}");
                assert_eq!(screen, line.trim_end(), "the terminal holds the line");
            };
            let tap_word = async |k: &mut KeysLink, w: &str, seq: &mut u64| {
                let mut r = None;
                for kb in taps_within(&layout, w, seed + *seq, *seq) {
                    r = Some(k.stroke(&term, &t, &kb).await);
                }
                *seq += 20;
                r.unwrap()
            };
            let space = async |k: &mut KeysLink, seq: &mut u64| {
                *seq += 1;
                k.stroke(&term, &t, &space_tap(&layout, *seq)).await
            };
            let del = async |k: &mut KeysLink| {
                let (res, shown) = k.cmd(&term, &t, CmdOp::KbDel, one(), None).await;
                assert!(res.ok);
                shown.unwrap()
            };

            // a word before, so a stray space would show
            let r = tap_word(&mut k, "go", &mut seq).await;
            check(r.line, &fake, "go");
            space(&mut k, &mut seq).await;

            // `kbtest` ⌫⌫ `st`, the run still open
            tap_word(&mut k, "kbtest", &mut seq).await;
            del(&mut k).await;
            check(del(&mut k).await.line, &fake, "go kbte");
            let r = tap_word(&mut k, "st", &mut seq).await;
            check(r.line, &fake, "go kbtest");
            assert_eq!(r.cands[0], "kbtest");

            // `kbtest`, space (the word is done), ⌫ ⌫⌫ `st`
            let r = space(&mut k, &mut seq).await;
            check(r.line, &fake, "go kbtest ");
            check(del(&mut k).await.line, &fake, "go kbtest");
            check(del(&mut k).await.line, &fake, "go kbtes");
            let shown = del(&mut k).await;
            assert_eq!((shown.cands[0].as_str(), shown.typed), ("kbte", Some(0)));
            check(shown.line, &fake, "go kbte");
            let r = tap_word(&mut k, "st", &mut seq).await;
            check(r.line, &fake, "go kbtest");
            assert_eq!(r.cands[0], "kbtest", "candidates for the whole word");

            // `agentlink` space ⌫ `json`
            space(&mut k, &mut seq).await;
            tap_word(&mut k, "agentlink", &mut seq).await;
            let r = space(&mut k, &mut seq).await;
            check(r.line, &fake, "go kbtest agentlink ");
            check(del(&mut k).await.line, &fake, "go kbtest agentlink");
            let r = tap_word(&mut k, "json", &mut seq).await;
            check(r.line, &fake, "go kbtest agentlinkjson");
            assert_eq!(r.cands[0], "agentlinkjson");

            // a pick after a trim: `hello` ⌫ `o`, then candidate 1 replaces the whole word
            space(&mut k, &mut seq).await;
            tap_word(&mut k, "hello", &mut seq).await;
            space(&mut k, &mut seq).await;
            del(&mut k).await;
            check(
                del(&mut k).await.line,
                &fake,
                "go kbtest agentlinkjson hell",
            );
            let r = tap_word(&mut k, "o", &mut seq).await;
            check(r.line, &fake, "go kbtest agentlinkjson hello");
            assert_eq!(r.cands[0], "hello");
            let other = r.cands[1].clone();
            assert!(other.len() > 2, "a whole word, not a tail: {:?}", r.cands);
            let (res, shown) = k.cmd(&term, &t, CmdOp::KbPick, one(), None).await;
            assert!(res.ok);
            check(
                shown.unwrap().line,
                &fake,
                &format!("go kbtest agentlinkjson {other}"),
            );
            // and a pick right after a trim: candidate 0 is the word as it stands
            del(&mut k).await;
            let (res, shown) = k
                .cmd(&term, &t, CmdOp::KbPick, Some(Arg::Uint(0)), None)
                .await;
            assert!(res.ok);
            let mut short = other.clone();
            short.pop();
            check(
                shown.unwrap().line,
                &fake,
                &format!("go kbtest agentlinkjson {short}"),
            );

            // a swipe after a trim starts a new word
            del(&mut k).await;
            short.pop();
            let r = k.stroke(&term, &t, &swipe(&layout, "the", seq)).await;
            check(
                r.line,
                &fake,
                &format!("go kbtest agentlinkjson {short} {}", r.cands[0]),
            );
        }
    }

    /// A trim inside a glued word reopens only its letters: `check_dram.py` ⌫ `y` is the same
    /// word again, and a trim to the symbol glues the next taps to it.
    #[tokio::test]
    async fn taps_after_a_trim_extend_a_glued_word() {
        let (mut k, fake, term, layout) = open_with(with_symbols()).await;
        let t = target(None);
        let one = || Some(Arg::Uint(1));
        for (i, part) in ["check", "_", "dram", ".", "py"].into_iter().enumerate() {
            let seq = 10 * i as u64;
            let strokes = match part {
                "_" => vec![tap_at(180, 420, seq)],
                "." => vec![tap_at(230, 420, seq)],
                w => taps_off(&layout, w, 0.0, seq),
            };
            for kb in strokes {
                k.stroke(&term, &t, &kb).await;
            }
        }
        // the word is done: a space, then ⌫ takes it back and ⌫ trims
        k.stroke(&term, &t, &tap_at(233, 359, 60)).await;
        k.cmd(&term, &t, CmdOp::KbDel, one(), None).await;
        let (_, shown) = k.cmd(&term, &t, CmdOp::KbDel, one(), None).await;
        let shown = shown.unwrap();
        assert_eq!(shown.line.as_deref(), Some("check_dram.p"));
        assert_eq!(shown.cands[0], "p", "the letters after the symbol");
        let r = k
            .stroke(&term, &t, &taps_off(&layout, "y", 0.0, 70)[0])
            .await;
        assert_eq!(r.line.as_deref(), Some("check_dram.py"));
        // down to the symbol: the next taps are glued to it
        k.cmd(&term, &t, CmdOp::KbDel, one(), None).await;
        k.stroke(&term, &t, &tap_at(233, 359, 80)).await;
        k.cmd(&term, &t, CmdOp::KbDel, one(), None).await;
        let (_, shown) = k.cmd(&term, &t, CmdOp::KbDel, one(), None).await;
        assert_eq!(shown.unwrap().line.as_deref(), Some("check_dram."));
        let mut r = None;
        for kb in taps_off(&layout, "md", 0.0, 90) {
            r = Some(k.stroke(&term, &t, &kb).await);
        }
        assert_eq!(r.unwrap().line.as_deref(), Some("check_dram.md"));
        let mut screen = String::new();
        replay(&mut screen, &sent(&fake));
        assert_eq!(screen, "check_dram.md");
    }

    /// After a space tap a symbol starts a new word (`cd ..`, `ls -la`), as the line showed.
    #[tokio::test]
    async fn a_symbol_after_a_space_starts_a_word() {
        let (mut k, _, term, layout) = open_with(with_symbols()).await;
        let t = target(None);
        for kb in taps_off(&layout, "cd", 0.0, 1) {
            k.stroke(&term, &t, &kb).await;
        }
        let r = k.stroke(&term, &t, &tap_at(233, 359, 10)).await;
        assert_eq!(r.line.as_deref(), Some("cd "));
        k.stroke(&term, &t, &tap_at(230, 420, 11)).await;
        let r = k.stroke(&term, &t, &tap_at(230, 420, 12)).await;
        assert_eq!(r.line.as_deref(), Some("cd .."));
    }

    #[tokio::test]
    async fn the_screen_is_read_again_when_the_session_state_changes() {
        let (mut k, fake, term, layout) = open().await;
        let mut t = target(None);
        k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await;
        assert_eq!(fake.reads(), 1, "the opening read covers the first word");
        t.session.st = Some(SessState::Work);
        k.stroke(&term, &t, &swipe(&layout, "world", 2)).await;
        k.stroke(&term, &t, &swipe(&layout, "again", 3)).await;
        assert_eq!(fake.reads(), 1, "one read for the new state");
        sent(&fake);

        // a selection list showed up with a state change: nothing is typed
        t.session.st = Some(SessState::Input);
        *fake.screen.lock().unwrap() = " ❯ 1. Yes\n   2. No\n".into();
        let r = k.stroke(&term, &t, &swipe(&layout, "hello", 4)).await;
        assert_eq!((r.err, r.typed), (Some(ResultErr::Denied), None));
        assert!(sent(&fake).is_empty());
        // and Enter always reads it first
        *fake.screen.lock().unwrap() = "> \n".into();
        fake.reads();
        let (res, _) = k.cmd(&term, &t, CmdOp::KbSend, None, Some(1200)).await;
        assert!(res.ok);
        assert_eq!(fake.reads(), 1);
    }

    #[tokio::test]
    async fn a_symbol_glues_the_words_around_it_and_a_pick_keeps_it() {
        let mut keys = Layout::stopwatch_qwerty().keys().to_vec();
        keys.push(agentlink_keys::Key {
            cp: '.' as u32,
            x: 200,
            y: 400,
            w: 40,
            h: 40,
        });
        let (mut k, fake, term, layout) = open_with(Layout::new(keys)).await;
        let t = target(None);

        let a = k.stroke(&term, &t, &swipe(&layout, "check", 1)).await.cands[0].clone();
        assert_eq!(k.stroke(&term, &t, &tap_at(220, 420, 2)).await.err, None);
        let r = k.stroke(&term, &t, &swipe(&layout, "dram", 3)).await;
        let b = r.cands[0].clone();
        assert_eq!(
            sent(&fake),
            vec![
                a.clone(),
                format!("{}{a}.", back(a.len())),
                format!("{}{a}.{b}", back(a.len() + 1)),
            ]
        );
        let (res, _) = k
            .cmd(&term, &t, CmdOp::KbPick, Some(Arg::Uint(1)), None)
            .await;
        assert!(res.ok);
        let c = &r.cands[1];
        assert_eq!(
            sent(&fake),
            vec![format!("{}{a}.{c}", back(a.len() + 1 + b.len()))]
        );
    }

    /// Taps on the keys of `word`, each `dx` of its key's half-width right of the centre.
    fn taps_off(layout: &Layout, word: &str, dx: f32, seq0: u64) -> Vec<KbStroke> {
        word.chars()
            .enumerate()
            .map(|(i, ch)| {
                let key = layout.keys().iter().find(|k| k.cp == ch as u32).unwrap();
                let c = key.centre();
                let x = (c[0] + dx * f32::from(key.w) / 2.0) as i16;
                tap_at(x, c[1] as i16, seq0 + i as u64)
            })
            .collect()
    }

    fn with_symbols() -> Layout {
        let mut keys = Layout::stopwatch_qwerty().keys().to_vec();
        for (i, sym) in ['_', '.'].into_iter().enumerate() {
            keys.push(agentlink_keys::Key {
                cp: sym as u32,
                x: 160 + 50 * i as i16,
                y: 400,
                w: 40,
                h: 40,
            });
        }
        Layout::new(keys)
    }

    /// Hardware finding (issue 20261206-4c7d): `check _ dram . py` tapped at key centres typed
    /// `check_seam.oh`.
    #[tokio::test]
    async fn centred_taps_spell_a_word_missing_from_the_lexicon() {
        let (mut k, _, term, layout) = open_with(with_symbols()).await;
        let t = target(None);
        let mut line = None;
        for (i, part) in ["check", "_", "dram", ".", "py"].into_iter().enumerate() {
            let seq = 10 * i as u64;
            let strokes = match part {
                "_" => vec![tap_at(180, 420, seq)],
                "." => vec![tap_at(230, 420, seq)],
                w => taps_off(&layout, w, 0.0, seq),
            };
            for kb in strokes {
                line = k.stroke(&term, &t, &kb).await.line;
            }
        }
        assert_eq!(line.as_deref(), Some("check_dram.py"));
        // standalone, after a space: still as tapped
        for w in ["dram", "py"] {
            k.stroke(&term, &t, &tap_at(233, 359, 90)).await;
            let mut r = None;
            for kb in taps_off(&layout, w, 0.0, 100) {
                r = Some(k.stroke(&term, &t, &kb).await);
            }
            assert_eq!(r.unwrap().cands[0], w);
        }
    }

    /// Issue 20261207-ef75: taps off centre but on their keys spell as tapped, alone or glued.
    #[tokio::test]
    async fn off_centre_taps_on_their_keys_spell_as_tapped() {
        let (mut k, _, term, layout) = open_with(with_symbols()).await;
        let t = target(None);
        // 60% of the half-width off centre: on the key, but not centred
        let mut r = None;
        for kb in &taps_off(&layout, "dram", 0.6, 1) {
            r = Some(k.stroke(&term, &t, kb).await);
        }
        let r = r.unwrap();
        assert_eq!(r.cands[0], "dram", "{:?}", r.cands);
        assert!(r.cands.len() > 1, "the dictionary's words follow");
        k.stroke(&term, &t, &tap_at(230, 420, 10)).await;
        let mut r = None;
        for kb in taps_off(&layout, "dram", 0.6, 11) {
            r = Some(k.stroke(&term, &t, &kb).await);
        }
        let r = r.unwrap();
        assert_eq!(r.cands[0], "dram", "{:?}", r.cands);
        assert_eq!(r.line.as_deref(), Some("dram.dram"));
    }

    #[tokio::test]
    async fn a_char_delete_trims_a_swiped_word_then_pops_it_with_its_space() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        let first = k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await.cands[0].clone();
        let second = k.stroke(&term, &t, &swipe(&layout, "go", 2)).await.cands[0].clone();
        sent(&fake);
        let one = Some(Arg::Uint(1));
        let mut left = second.clone();
        while !left.is_empty() {
            let (res, shown) = k.cmd(&term, &t, CmdOp::KbDel, one.clone(), None).await;
            assert!(res.ok);
            left.pop();
            let shown = shown.unwrap();
            // a trimmed word is its own candidate 0; an emptied one has none
            let typed = (!left.is_empty()).then_some(0);
            assert_eq!((shown.seq, shown.typed), (2, typed));
            let want = if left.is_empty() {
                assert_eq!(sent(&fake), vec![back(2)], "the last letter and the space");
                first.clone()
            } else {
                assert_eq!(sent(&fake), vec![back(1)]);
                format!("{first} {left}")
            };
            assert_eq!(shown.line, Some(want));
        }
        // a swipe after a trim starts a new word after a space, not glued to the trimmed one
        let (res, _) = k.cmd(&term, &t, CmdOp::KbDel, one, None).await;
        assert!(res.ok);
        assert_eq!(sent(&fake), vec![back(1)]);
        let r = k.stroke(&term, &t, &swipe(&layout, "go", 3)).await;
        let mut trimmed = first.clone();
        trimmed.pop();
        assert_eq!(sent(&fake), vec![format!(" {}", r.cands[0])]);
        assert_eq!(r.line, Some(format!("{trimmed} {}", r.cands[0])));
    }

    #[tokio::test]
    async fn a_char_delete_in_a_tap_run_drops_the_last_tap() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        let strokes = taps(&layout, "keyboard", 1);
        let r = k.strokes(&term, &t, &strokes).await;
        sent(&fake);
        let (res, shown) = k
            .cmd(&term, &t, CmdOp::KbDel, Some(Arg::Uint(1)), None)
            .await;
        assert!(res.ok);
        let shown = shown.unwrap();
        // the same as tapping only the first seven letters
        let (mut seven, _, term7, _) = open().await;
        let r7 = seven.strokes(&term7, &t, &strokes[..7]).await;
        assert_eq!(shown.cands, r7.cands);
        assert_eq!((shown.typed, shown.seq), (Some(0), 8));
        assert_eq!(
            sent(&fake),
            vec![format!(
                "{}{}",
                back(r.cands[0].chars().count()),
                r7.cands[0]
            )]
        );
        // a tap after it extends the shorter run
        let r8 = k.stroke(&term, &t, &strokes[7]).await;
        assert_eq!(r8.cands, r.cands);
    }

    #[tokio::test]
    async fn a_whole_word_delete_answers_the_new_line() {
        let (mut k, _, term, layout) = open().await;
        let t = target(None);
        let a = k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await.cands[0].clone();
        k.stroke(&term, &t, &swipe(&layout, "world", 2)).await;
        let (res, shown) = k
            .cmd(&term, &t, CmdOp::KbDel, Some(Arg::Uint(0)), None)
            .await;
        assert!(res.ok);
        assert_eq!(shown.unwrap().line, Some(a));
    }

    #[tokio::test]
    async fn refused_typing_still_answers_candidates_with_denied() {
        let (mut k, fake, term, layout) = open().await;
        let r = k
            .stroke(
                &term,
                &target(Some("Answer the request first")),
                &swipe(&layout, "hello", 1),
            )
            .await;
        assert_eq!((r.err, r.typed), (Some(ResultErr::Denied), None));
        assert!(!r.cands.is_empty());
        assert!(sent(&fake).is_empty());
        let (res, _) = k
            .cmd(
                &term,
                &target(Some("Answer the request first")),
                CmdOp::KbDel,
                Some(Arg::Uint(1)),
                None,
            )
            .await;
        assert!(res.ok, "nothing typed: nothing to erase");
        // nothing was typed, so there is nothing to send
        let (res, _) = k
            .cmd(&term, &target(None), CmdOp::KbSend, None, Some(1500))
            .await;
        assert!(!res.ok);
    }

    #[tokio::test]
    async fn a_stroke_for_another_keyboard_is_stale() {
        let (mut k, _, term, layout) = open().await;
        let mut s = swipe(&layout, "hello", 1);
        s.kid = 99;
        assert_eq!(
            k.stroke(&term, &target(None), &s).await.err,
            Some(ResultErr::Stale)
        );
    }

    #[tokio::test]
    async fn send_needs_a_hold_then_starts_a_new_composition() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await;
        sent(&fake);
        let (short, _) = k.cmd(&term, &t, CmdOp::KbSend, None, Some(400)).await;
        assert_eq!(short.err, Some(ResultErr::Denied));
        assert!(sent(&fake).is_empty());
        let (res, shown) = k.cmd(&term, &t, CmdOp::KbSend, None, Some(1200)).await;
        assert!(res.ok);
        assert_eq!(shown.unwrap().line.as_deref(), Some(""));
        assert_eq!(sent(&fake), vec!["\\r"]);
        let r = k.stroke(&term, &t, &swipe(&layout, "world", 2)).await;
        assert_eq!(
            sent(&fake),
            vec![r.cands[0].clone()],
            "no leading space after a send"
        );
    }

    #[tokio::test]
    async fn end_erases_only_when_asked_and_drops_the_state() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        let r = k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await;
        sent(&fake);
        let (res, _) = k
            .cmd(&term, &t, CmdOp::KbEnd, Some(Arg::Uint(1)), None)
            .await;
        assert!(res.ok);
        assert_eq!(sent(&fake), vec![back(r.cands[0].chars().count())]);
        assert!(k.sid_of(1).is_none());

        let (mut k, fake, term, layout) = open().await;
        k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await;
        sent(&fake);
        let (res, _) = k
            .cmd(&term, &t, CmdOp::KbEnd, Some(Arg::Uint(0)), None)
            .await;
        assert!(res.ok);
        assert!(sent(&fake).is_empty());
    }

    #[tokio::test]
    async fn a_keyboard_reopened_on_kept_words_starts_after_a_space() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await;
        k.cmd(&term, &t, CmdOp::KbEnd, Some(Arg::Uint(0)), None)
            .await;
        // the old keyboard is gone, so its kid may come again
        let again = KbStart {
            kid: 1,
            sid: 7,
            keys: layout.to_packed(),
            rid: None,
            qi: None,
        };
        k.start(&term, &t, &again, Vec::new()).await;
        sent(&fake);
        let r = k.stroke(&term, &t, &swipe(&layout, "the", 2)).await;
        let typed = sent(&fake);
        assert!(typed[0].starts_with(' '), "{typed:?} {:?}", r.cands);
        // a pick replaces the word and keeps the space
        k.cmd(&term, &t, CmdOp::KbEnd, Some(Arg::Uint(1)), None)
            .await;
        assert_eq!(sent(&fake), vec![back(1 + r.cands[0].chars().count())]);
    }

    #[tokio::test]
    async fn a_repeated_start_keeps_the_composition() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        k.stroke(&term, &t, &swipe(&layout, "hello", 1)).await;
        sent(&fake);
        let again = KbStart {
            kid: 1,
            sid: 7,
            keys: layout.to_packed(),
            rid: None,
            qi: None,
        };
        assert_eq!(
            k.start(&term, &t, &again, Vec::new()).await,
            Started::Relaid
        );
        let r = k.stroke(&term, &t, &swipe(&layout, "world", 2)).await;
        assert_eq!(sent(&fake), vec![format!(" {}", r.cands[0])]);
    }

    #[tokio::test]
    async fn a_tile_fills_an_empty_line_appends_after_a_space_and_waits_for_send() {
        let (mut k, fake, term, layout) = open().await;
        let t = target(None);
        let reply = |i| Some(Arg::Uint(i));
        // tile 4 of the defaults: "run the tests", into an empty line
        let (res, shown) = k.cmd(&term, &t, CmdOp::KbReply, reply(4), None).await;
        assert!(res.ok);
        assert_eq!(sent(&fake), vec!["run the tests"], "typed, no Enter");
        let shown = shown.unwrap();
        assert_eq!(shown.line.as_deref(), Some("run the tests"));
        assert!(shown.cands.is_empty());
        // a word, then a tile: after a space
        let r = k.stroke(&term, &t, &swipe(&layout, "please", 1)).await;
        sent(&fake);
        let (_, shown) = k.cmd(&term, &t, CmdOp::KbReply, reply(0), None).await;
        assert_eq!(sent(&fake), vec![" yes"]);
        let line = format!("run the tests {} yes", r.cands[0]);
        assert_eq!(shown.unwrap().line, Some(line));
        // a whole-word delete takes the tile back in one go
        let (_, shown) = k.cmd(&term, &t, CmdOp::KbDel, None, None).await;
        assert_eq!(sent(&fake), vec![back(4)]);
        assert_eq!(
            shown.unwrap().line,
            Some(format!("run the tests {}", r.cands[0]))
        );
        // sent only by the hold
        let (res, _) = k.cmd(&term, &t, CmdOp::KbSend, None, Some(300)).await;
        assert_eq!(res.err, Some(ResultErr::Denied));
        let (res, _) = k.cmd(&term, &t, CmdOp::KbSend, None, Some(1200)).await;
        assert!(res.ok);
        assert_eq!(sent(&fake), vec!["\\r"]);
    }

    #[tokio::test]
    async fn a_tile_is_refused_like_typing_and_needs_a_real_index() {
        let (mut k, fake, term, _) = open().await;
        let (res, shown) = k
            .cmd(
                &term,
                &target(None),
                CmdOp::KbReply,
                Some(Arg::Uint(8)),
                None,
            )
            .await;
        assert_eq!((res.err, shown), (Some(ResultErr::Denied), None));
        let (res, _) = k
            .cmd(&term, &target(None), CmdOp::KbReply, None, None)
            .await;
        assert_eq!(res.err, Some(ResultErr::Denied));
        let busy = target(Some("Answer the request first"));
        let (res, shown) = k
            .cmd(&term, &busy, CmdOp::KbReply, Some(Arg::Uint(0)), None)
            .await;
        assert_eq!((res.err, shown), (Some(ResultErr::Denied), None));
        assert!(sent(&fake).is_empty());
        // the line stayed empty: the next tile has no leading space
        k.cmd(
            &term,
            &target(None),
            CmdOp::KbReply,
            Some(Arg::Uint(1)),
            None,
        )
        .await;
        assert_eq!(sent(&fake), vec!["no"]);
    }

    #[tokio::test]
    async fn a_broken_layout_is_rejected() {
        let mut k = KeysLink::default();
        let term: Arc<dyn Terminal> = Arc::new(Fake::default());
        let bad = KbStart {
            kid: 1,
            sid: 7,
            keys: vec![1, 2, 3],
            rid: None,
            qi: None,
        };
        assert_eq!(
            k.start(&term, &target(None), &bad, Vec::new()).await,
            Started::Unusable
        );
    }
}
