//! Rich last messages (proto 0.35, LAST-MESSAGE.md §5): the agent's last message as markdown, with
//! the images it shows, for a device that claims `caps.rich`.
//!
//! A turn's message is kept as text segments and image references. Each image is an [`Item`]: a
//! file the daemon checked (inside the session's directory or its Copilot files folder, its type
//! read from its magic bytes, within the size ceiling) or bytes the agent published inline. A
//! reference it cannot resolve becomes its alt text. Images published in the turn but not referred
//! to are added at the end, so the device has one way to draw them.
//!
//! The markdown a device gets (`cmd detail` without a rid) names only the attachments its caps take
//! (`al:<id>`); the cleaned text of `lastmsg.rs` is untouched. Nothing here is logged: the trace
//! sees ids, types and sizes only (trace.rs).

use agentlink_proto::{Att, RichCaps};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The first proto minor with `caps.rich`, session `lf` / `lx`, `cmd blob` and `blob`.
pub const RICH_MINOR: u64 = 35;

const MD_DEFAULT: u64 = 16384;
const MD_CEIL: u64 = 65536;
const ATT_DEFAULT: u64 = 262_144;
/// The largest attachment the daemon reads or keeps, whatever a device asks for.
pub const ATT_CEIL: u64 = 1 << 20;
const N_DEFAULT: u64 = 4;
/// The most attachments a message keeps.
pub const N_CEIL: usize = 8;
/// Bytes of an attachment's alt text.
pub const ALT_MAX: usize = 160;
/// Blob chunk overhead: the envelope and the other keys of `blob` fit in this.
pub const BLOB_OVERHEAD: u64 = 256;

pub const PNG: &str = "image/png";
pub const JPEG: &str = "image/jpeg";
pub const GIF: &str = "image/gif";
pub const WEBP: &str = "image/webp";
pub const SVG: &str = "image/svg+xml";
const DEFAULT_TYPES: [&str; 4] = [PNG, JPEG, GIF, WEBP];

/// What one device takes, from its `caps.rich`, each clamped to the daemon's ceiling.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub md_max: usize,
    pub att_max: u64,
    pub att_n: usize,
    pub types: Vec<String>,
}

impl Limits {
    pub fn of(c: &RichCaps) -> Self {
        let md = if c.md_max == 0 { MD_DEFAULT } else { c.md_max };
        let types = match &c.types {
            Some(t) => t.clone(),
            None => DEFAULT_TYPES.iter().map(|s| (*s).to_owned()).collect(),
        };
        Limits {
            md_max: usize::try_from(md.min(MD_CEIL)).unwrap_or(MD_DEFAULT as usize),
            att_max: c.att_max.unwrap_or(ATT_DEFAULT).min(ATT_CEIL),
            att_n: usize::try_from(c.att_n.unwrap_or(N_DEFAULT))
                .unwrap_or(N_CEIL)
                .min(N_CEIL),
            types,
        }
    }

    /// The attachments of `all` this device takes: a type it listed, within its size, the first
    /// `att_n` of them. Ids are unchanged, so every device names an image the same way.
    pub fn filter(&self, all: &[Att]) -> Vec<Att> {
        all.iter()
            .filter(|a| self.types.contains(&a.r#type) && a.size <= self.att_max)
            .take(self.att_n)
            .cloned()
            .collect()
    }
}

/// Where an attachment's bytes are.
#[derive(Debug, Clone, PartialEq)]
enum Src {
    /// A checked file (canonical path): read again, and checked again, when a device fetches it.
    File(PathBuf),
    /// Bytes the agent published inline (a Copilot `session.binary_asset`).
    Inline(Arc<[u8]>),
}

/// One image of a message.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    mime: &'static str,
    size: u64,
    alt: String,
    dim: Option<(u64, u64)>,
    src: Src,
}

#[derive(Debug, Clone, PartialEq)]
enum Seg {
    Text(String),
    /// An image reference: the item's index and the reference's alt text.
    Img(usize, String),
}

/// An image published beside the message (not in its text).
#[derive(Debug, Clone, PartialEq)]
pub struct Published {
    pub alt: String,
    pub src: PubSrc,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PubSrc {
    /// A file, already joined to its folder; still checked against the roots.
    Path(PathBuf),
    Bytes(Vec<u8>),
}

/// A last message as markdown with its images.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rich {
    segs: Vec<Seg>,
    items: Vec<Item>,
    /// The canonical folders a file may be in, kept to check the file again on a fetch.
    roots: Vec<PathBuf>,
}

/// Why an attachment cannot be read now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReadErr {
    /// No such id in this message.
    Unknown,
    /// The file moved, changed or left the allowed folders since the message.
    Gone,
}

impl Rich {
    /// Builds the message from the agent's text: image references in it resolve against `base`
    /// (the session's directory) and must lie inside one of `roots`; `published` are added after
    /// the text when the text does not refer to them.
    pub fn build(
        text: &str,
        base: Option<&Path>,
        roots: &[PathBuf],
        published: Vec<Published>,
    ) -> Rich {
        let roots: Vec<PathBuf> = roots.iter().filter_map(|r| r.canonicalize().ok()).collect();
        let mut r = Rich {
            segs: Vec::new(),
            items: Vec::new(),
            roots,
        };
        let mut text_buf = String::new();
        for piece in scan(text) {
            match piece {
                Piece::Text(t) => text_buf.push_str(t),
                Piece::Img { alt, target } => {
                    let found = resolve(target, base).and_then(|p| r.add_file(&p, alt));
                    match found {
                        Some(i) => {
                            if !text_buf.is_empty() {
                                r.segs.push(Seg::Text(std::mem::take(&mut text_buf)));
                            }
                            r.segs.push(Seg::Img(i, cut(alt, ALT_MAX)));
                        }
                        None => text_buf.push_str(alt),
                    }
                }
            }
        }
        if !text_buf.is_empty() {
            r.segs.push(Seg::Text(text_buf));
        }
        let mut tail = Vec::new();
        for p in published {
            let i = match p.src {
                PubSrc::Path(path) => r.add_file(&path, &p.alt),
                PubSrc::Bytes(b) => r.add_bytes(b, &p.alt),
            };
            let Some(i) = i else { continue };
            let referred = r
                .segs
                .iter()
                .any(|s| matches!(s, Seg::Img(j, _) if *j == i));
            if !referred && !tail.contains(&i) {
                tail.push(i);
            }
        }
        for i in tail {
            let alt = r.items[i].alt.clone();
            r.segs.push(Seg::Text("\n\n".into()));
            r.segs.push(Seg::Img(i, alt));
        }
        r
    }

    fn add_file(&mut self, path: &Path, alt: &str) -> Option<usize> {
        let canon = path.canonicalize().ok()?;
        if !self.roots.iter().any(|r| canon.starts_with(r)) {
            return None;
        }
        if let Some(i) = self
            .items
            .iter()
            .position(|it| it.src == Src::File(canon.clone()))
        {
            return Some(i);
        }
        if self.items.len() >= N_CEIL {
            return None;
        }
        let bytes = read_capped(&canon)?;
        let mime = sniff(&bytes)?;
        self.items.push(Item {
            mime,
            size: bytes.len() as u64,
            alt: cut(alt, ALT_MAX),
            dim: dims(mime, &bytes),
            src: Src::File(canon),
        });
        Some(self.items.len() - 1)
    }

    fn add_bytes(&mut self, bytes: Vec<u8>, alt: &str) -> Option<usize> {
        if self.items.len() >= N_CEIL || bytes.len() as u64 > ATT_CEIL {
            return None;
        }
        let mime = sniff(&bytes)?;
        self.items.push(Item {
            mime,
            size: bytes.len() as u64,
            alt: cut(alt, ALT_MAX),
            dim: dims(mime, &bytes),
            src: Src::Inline(bytes.into()),
        });
        Some(self.items.len() - 1)
    }

    /// Every attachment, as session `lx` names them before a device's caps filter them.
    pub fn atts(&self) -> Vec<Att> {
        self.items
            .iter()
            .enumerate()
            .map(|(i, it)| Att {
                id: id_of(i),
                r#type: it.mime.to_owned(),
                size: it.size,
                alt: (!it.alt.is_empty()).then(|| it.alt.clone()),
                w: it.dim.map(|d| d.0),
                h: it.dim.map(|d| d.1),
            })
            .collect()
    }

    /// The markdown for a device that takes `shown` (its filtered [`Rich::atts`]): references to
    /// those as `al:<id>`, any other image as its alt text, cut to `md_max` bytes with "…".
    pub fn markdown(&self, shown: &[Att], md_max: usize) -> String {
        let mut out = String::new();
        for s in &self.segs {
            match s {
                Seg::Text(t) => out.push_str(t),
                Seg::Img(i, alt) => {
                    let id = id_of(*i);
                    if shown.iter().any(|a| a.id == id) {
                        out.push_str(&format!("![{alt}](al:{id})"));
                    } else {
                        out.push_str(alt);
                    }
                }
            }
        }
        cut(&out, md_max)
    }

    /// Attachment `id`'s type and bytes, the file checked again as when the message was built.
    pub fn read(&self, id: &str) -> Result<(&'static str, Arc<[u8]>), ReadErr> {
        let i = self
            .items
            .iter()
            .enumerate()
            .find(|(i, _)| id_of(*i) == id)
            .map(|(_, it)| it)
            .ok_or(ReadErr::Unknown)?;
        match &i.src {
            Src::Inline(b) => Ok((i.mime, b.clone())),
            Src::File(p) => {
                let canon = p.canonicalize().map_err(|_| ReadErr::Gone)?;
                if &canon != p || !self.roots.iter().any(|r| canon.starts_with(r)) {
                    return Err(ReadErr::Gone);
                }
                let b = read_capped(&canon).ok_or(ReadErr::Gone)?;
                if b.len() as u64 != i.size || sniff(&b) != Some(i.mime) {
                    return Err(ReadErr::Gone);
                }
                Ok((i.mime, b.into()))
            }
        }
    }
}

fn id_of(i: usize) -> String {
    format!("a{}", i + 1)
}

/// The folders a session's images may be in: its directory (not `/` or the home directory
/// itself) and its Copilot session-state `files` folder.
pub fn roots(cwd: Option<&Path>, copilot_state: Option<&Path>) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .and_then(|h| h.canonicalize().ok());
    let mut out = Vec::new();
    if let Some(c) = cwd.and_then(|c| c.canonicalize().ok()) {
        if c.parent().is_some() && Some(&c) != home.as_ref() {
            out.push(c);
        }
    }
    if let Some(s) = copilot_state.and_then(|s| s.join("files").canonicalize().ok()) {
        out.push(s);
    }
    out
}

/// Reads a regular file of at most [`ATT_CEIL`] bytes; a larger one is not read.
fn read_capped(p: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let f = std::fs::File::open(p).ok()?;
    let md = f.metadata().ok()?;
    if !md.is_file() || md.len() > ATT_CEIL {
        return None;
    }
    let mut b = Vec::with_capacity(md.len() as usize);
    f.take(ATT_CEIL + 1).read_to_end(&mut b).ok()?;
    (b.len() as u64 <= ATT_CEIL).then_some(b)
}

/// A reference's target as a local path: `<…>` and a title stripped, `file://` and `~/` expanded,
/// percent escapes decoded, relative to `base`. A URL of any other scheme is none.
fn resolve(target: &str, base: Option<&Path>) -> Option<PathBuf> {
    let mut t = target.trim();
    if let Some(inner) = t.strip_prefix('<').and_then(|x| x.split_once('>')) {
        t = inner.0;
    } else if let Some((p, title)) = t.split_once(char::is_whitespace) {
        let title = title.trim();
        if title.starts_with(['"', '\'', '(']) {
            t = p;
        }
    }
    let t = t.strip_prefix("file://").unwrap_or(t);
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    let head = t.split(['/', '\\']).next().unwrap_or("");
    if head.contains(':') {
        return None; /* http:, data:, al:, a drive letter */
    }
    let t = percent_decode(t)?;
    let p = if let Some(rest) = t.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME")?).join(rest)
    } else {
        PathBuf::from(&t)
    };
    if p.is_absolute() {
        Some(p)
    } else {
        base.map(|b| b.join(p))
    }
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// An image's type from its first bytes; none for anything else.
pub fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(PNG)
    } else if b.starts_with(b"\xff\xd8\xff") {
        Some(JPEG)
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some(GIF)
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(WEBP)
    } else if is_svg(b) {
        Some(SVG)
    } else {
        None
    }
}

fn is_svg(b: &[u8]) -> bool {
    let head = &b[..b.len().min(1024)];
    let head = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
    let text = match std::str::from_utf8(head) {
        Ok(t) => t,
        Err(e) => match std::str::from_utf8(&head[..e.valid_up_to()]) {
            Ok(t) if head.len() == 1024 && e.error_len().is_none() => t,
            _ => return false,
        },
    };
    let t = text.trim_start();
    (t.starts_with("<svg")
        || t.starts_with("<?xml")
        || t.starts_with("<!--")
        || t.starts_with("<!DOCTYPE svg"))
        && t.contains("<svg")
}

/// Width and height in pixels, when the header says them.
fn dims(mime: &str, b: &[u8]) -> Option<(u64, u64)> {
    let be32 = |o: usize| {
        Some(u64::from(u32::from_be_bytes(
            b.get(o..o + 4)?.try_into().ok()?,
        )))
    };
    let le16 = |o: usize| {
        Some(u64::from(u16::from_le_bytes(
            b.get(o..o + 2)?.try_into().ok()?,
        )))
    };
    let le24 = |o: usize| {
        let x = b.get(o..o + 3)?;
        Some(u64::from(x[0]) | u64::from(x[1]) << 8 | u64::from(x[2]) << 16)
    };
    match mime {
        PNG if b.get(12..16) == Some(b"IHDR") => Some((be32(16)?, be32(20)?)),
        GIF => Some((le16(6)?, le16(8)?)),
        WEBP => match b.get(12..16)? {
            b"VP8X" => Some((le24(24)? + 1, le24(27)? + 1)),
            b"VP8 " => Some((le16(26)? & 0x3fff, le16(28)? & 0x3fff)),
            b"VP8L" => {
                let x = u32::from_le_bytes(b.get(21..25)?.try_into().ok()?);
                Some((u64::from(x & 0x3fff) + 1, u64::from((x >> 14) & 0x3fff) + 1))
            }
            _ => None,
        },
        JPEG => jpeg_dims(b),
        _ => None,
    }
}

fn jpeg_dims(b: &[u8]) -> Option<(u64, u64)> {
    let mut i = 2;
    while i + 4 <= b.len() {
        if b[i] != 0xff {
            return None;
        }
        let m = b[i + 1];
        if m == 0xff {
            i += 1;
            continue;
        }
        let len = usize::from(u16::from_be_bytes([b[i + 2], b[i + 3]]));
        // SOF0-SOF15, but not DHT (c4), JPG (c8) or DAC (cc)
        if (0xc0..=0xcf).contains(&m) && !matches!(m, 0xc4 | 0xc8 | 0xcc) {
            let h = u16::from_be_bytes([*b.get(i + 5)?, *b.get(i + 6)?]);
            let w = u16::from_be_bytes([*b.get(i + 7)?, *b.get(i + 8)?]);
            return Some((u64::from(w), u64::from(h)));
        }
        i += 2 + len;
    }
    None
}

/// `s` cut to at most `max` bytes on a character boundary, ending in "…" when cut.
pub fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Standard base64 (padding optional, whitespace skipped); none when it is not base64 or decodes
/// to more than [`ATT_CEIL`] bytes.
pub fn base64(s: &str) -> Option<Vec<u8>> {
    if s.len() as u64 > ATT_CEIL / 3 * 4 + 8 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    (out.len() as u64 <= ATT_CEIL).then_some(out)
}

enum Piece<'a> {
    Text(&'a str),
    Img { alt: &'a str, target: &'a str },
}

/// Splits markdown into text and `![alt](target)` image references, outside fenced code blocks
/// and code spans.
fn scan(text: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut start = 0; /* of the pending text */
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let line_start = pos;
        pos += line.len();
        let t = line.trim_start();
        let tick = t.bytes().next().filter(|c| *c == b'`' || *c == b'~');
        if let Some(c) = tick {
            let n = t.bytes().take_while(|b| *b == c).count();
            if n >= 3 {
                match fence {
                    None => fence = Some((c, n)),
                    Some((fc, fn_)) if fc == c && n >= fn_ && t[n..].trim().is_empty() => {
                        fence = None
                    }
                    _ => {}
                }
                continue;
            }
        }
        if fence.is_some() {
            continue;
        }
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'`' {
                let n = b[i..].iter().take_while(|c| **c == b'`').count();
                let run = &line[i..i + n];
                i = match line[i + n..].find(run) {
                    Some(j) => i + n + j + n,
                    None => i + n,
                };
                continue;
            }
            if b[i] == b'!' && b.get(i + 1) == Some(&b'[') {
                if let Some((alt, target, end)) = image_at(line, i) {
                    let at = line_start + i;
                    if at > start {
                        out.push(Piece::Text(&text[start..at]));
                    }
                    out.push(Piece::Img { alt, target });
                    start = line_start + end;
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }
    if start < text.len() {
        out.push(Piece::Text(&text[start..]));
    }
    out
}

/// `![alt](target)` starting at byte `i` of `line`: its alt, its target and the byte after it.
fn image_at(line: &str, i: usize) -> Option<(&str, &str, usize)> {
    let rest = &line[i + 2..];
    let close = rest.find(']')?;
    let alt = &rest[..close];
    let after = &rest[close + 1..];
    if !after.starts_with('(') {
        return None;
    }
    let mut depth = 0usize;
    for (j, c) in after.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    let target = &after[1..j];
                    let end = i + 2 + close + 1 + j + 1;
                    return Some((alt, target, end));
                }
            }
            '\n' => return None,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const PNG_1X1: &[u8] = &[
        0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0,
        0, 0, 2, 0, 0, 0, 3, 8, 6, 0, 0, 0,
    ];

    /// A fresh scratch folder, removed when dropped.
    struct Dir(PathBuf);
    impl Dir {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn dir() -> Dir {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("al-rich-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn rich(text: &str, d: &Path) -> Rich {
        Rich::build(text, Some(d), &[d.to_path_buf()], vec![])
    }

    fn all() -> Limits {
        Limits::of(&RichCaps {
            md_max: 0,
            att_max: None,
            att_n: None,
            types: Some(vec![PNG.into(), SVG.into()]),
        })
    }

    #[test]
    fn a_reference_inside_the_session_becomes_an_attachment() {
        let d = dir();
        std::fs::write(d.path().join("plot.png"), PNG_1X1).unwrap();
        let r = rich("Here:\n\n![The plot](plot.png \"t\")\n\nDone.", d.path());
        let a = r.atts();
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].id.as_str(), a[0].r#type.as_str()), ("a1", PNG));
        assert_eq!(
            (a[0].size, a[0].w, a[0].h),
            (PNG_1X1.len() as u64, Some(2), Some(3))
        );
        assert_eq!(a[0].alt.as_deref(), Some("The plot"));
        assert_eq!(
            r.markdown(&a, 16384),
            "Here:\n\n![The plot](al:a1)\n\nDone."
        );
        // a device that takes none of them sees the alt text
        assert_eq!(r.markdown(&[], 16384), "Here:\n\nThe plot\n\nDone.");
        assert_eq!(&*r.read("a1").unwrap().1, PNG_1X1);
    }

    #[test]
    fn paths_outside_the_roots_urls_and_code_stay_text() {
        let d = dir();
        let out = dir();
        std::fs::write(out.path().join("x.png"), PNG_1X1).unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        let far = out.path().join("x.png");
        let text = format!(
            "![a](../../{name}/x.png) ![b]({}) ![c](https://e.x/p.png) ![d](data:image/png;base64,AA) \
             `![e](x.png)`\n```\n![f](x.png)\n```\n",
            far.display(),
            name = out.path().file_name().unwrap().to_str().unwrap()
        );
        std::fs::write(d.path().join("x.png"), PNG_1X1).unwrap();
        let r = Rich::build(
            &text,
            Some(&d.path().join("sub")),
            &[d.path().to_path_buf()],
            vec![],
        );
        assert!(r.atts().is_empty());
        let md = r.markdown(&[], 65536);
        assert!(
            md.starts_with("a b c d `![e](x.png)`\n```\n![f](x.png)\n```"),
            "{md}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_roots_is_refused_and_checked_again_on_read() {
        let d = dir();
        let out = dir();
        std::fs::write(out.path().join("secret.png"), PNG_1X1).unwrap();
        std::os::unix::fs::symlink(out.path().join("secret.png"), d.path().join("link.png"))
            .unwrap();
        assert!(rich("![x](link.png)", d.path()).atts().is_empty());
        // a file swapped for a link after the message is gone, not followed
        std::fs::write(d.path().join("ok.png"), PNG_1X1).unwrap();
        let r = rich("![x](ok.png)", d.path());
        assert_eq!(r.atts().len(), 1);
        std::fs::remove_file(d.path().join("ok.png")).unwrap();
        std::os::unix::fs::symlink(out.path().join("secret.png"), d.path().join("ok.png")).unwrap();
        assert_eq!(r.read("a1"), Err(ReadErr::Gone));
        assert_eq!(r.read("a9"), Err(ReadErr::Unknown));
    }

    #[test]
    fn the_type_is_read_from_the_bytes_not_the_name() {
        let d = dir();
        std::fs::write(d.path().join("fake.png"), b"#!/bin/sh\necho hi\n").unwrap();
        std::fs::write(d.path().join("real.txt"), PNG_1X1).unwrap();
        std::fs::write(
            d.path().join("d.svg"),
            "<?xml version=\"1.0\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )
        .unwrap();
        let r = rich("![f](fake.png) ![r](real.txt) ![s](d.svg)", d.path());
        let a = r.atts();
        assert_eq!(
            a.iter().map(|a| a.r#type.as_str()).collect::<Vec<_>>(),
            [PNG, SVG]
        );
        assert!(r
            .markdown(&a, 4096)
            .starts_with("f ![r](al:a1) ![s](al:a2)"));
        // a file whose bytes change type after the message is gone
        std::fs::write(d.path().join("real.txt"), b"not an image, same len....!").unwrap();
        assert_eq!(r.read("a1"), Err(ReadErr::Gone));
        for (b, t) in [
            (&b"\xff\xd8\xff\xe0"[..], Some(JPEG)),
            (b"GIF89a\x01\x00\x02\x00", Some(GIF)),
            (b"RIFF\0\0\0\0WEBPVP8 ", Some(WEBP)),
            (b"<html><svg>", None),
            (b"\x00\x01", None),
        ] {
            assert_eq!(sniff(b), t);
        }
        assert_eq!(dims(GIF, b"GIF89a\x01\x00\x02\x00"), Some((1, 2)));
    }

    #[test]
    fn a_file_over_the_ceiling_is_not_read() {
        let d = dir();
        let mut big = PNG_1X1.to_vec();
        big.resize(ATT_CEIL as usize + 1, 0);
        std::fs::write(d.path().join("big.png"), &big).unwrap();
        assert!(rich("![b](big.png)", d.path()).atts().is_empty());
        // within the ceiling but over a device's att_max: listed, filtered for that device
        big.truncate(300_000);
        std::fs::write(d.path().join("big.png"), &big).unwrap();
        let r = rich("![b](big.png)", d.path());
        assert_eq!(r.atts().len(), 1);
        let small = Limits::of(&RichCaps {
            md_max: 100,
            att_max: Some(262_144),
            att_n: None,
            types: None,
        });
        assert!(small.filter(&r.atts()).is_empty());
        assert_eq!(r.markdown(&small.filter(&r.atts()), small.md_max), "b");
    }

    #[test]
    fn published_images_not_in_the_text_are_added_at_the_end() {
        let d = dir();
        std::fs::write(d.path().join("p.png"), PNG_1X1).unwrap();
        let published = vec![
            Published {
                alt: "Shot".into(),
                src: PubSrc::Bytes(PNG_1X1.to_vec()),
            },
            Published {
                alt: "Same".into(),
                src: PubSrc::Path(d.path().join("p.png")),
            },
            Published {
                alt: "Bad".into(),
                src: PubSrc::Bytes(b"MZ\x90\x00".to_vec()),
            },
        ];
        let r = Rich::build(
            "See ![p](p.png).",
            Some(d.path()),
            &[d.path().to_path_buf()],
            published,
        );
        let a = r.atts();
        assert_eq!(a.len(), 2);
        assert_eq!(r.markdown(&a, 4096), "See ![p](al:a1).\n\n![Shot](al:a2)");
        assert_eq!(&*r.read("a2").unwrap().1, PNG_1X1);
    }

    #[test]
    fn limits_clamp_and_markdown_cuts_on_a_character_boundary() {
        let l = Limits::of(&RichCaps {
            md_max: 1 << 30,
            att_max: Some(1 << 30),
            att_n: Some(99),
            types: None,
        });
        assert_eq!((l.md_max, l.att_max, l.att_n), (65536, ATT_CEIL, 8));
        assert_eq!(l.types, DEFAULT_TYPES);
        assert_eq!(cut("ab€cd", 6), "ab…");
        assert_eq!(cut("abc", 3), "abc");
        assert_eq!(all().att_n, 4);
        assert_eq!(base64("iVBORw==").unwrap(), b"\x89PNG");
        assert_eq!(base64("a*b"), None);
        assert_eq!(roots(Some(Path::new("/")), None), Vec::<PathBuf>::new());
    }
}
