//! The watch's glyph filter: every display string of every message fitted to the watch's fonts
//! and buffers on its way out ([`for_watch`], PROTOCOL.md §2a), with [`agentlink_core::text`].

use agentlink_core::text::fit;
use agentlink_proto::{limits, Attention, Message, Session};

fn fit_in(s: &mut String, max: usize) {
    if !s.is_ascii() || s.len() > max {
        *s = fit(s, max);
    }
}

fn fit_opt(s: &mut Option<String>, max: usize) {
    if let Some(s) = s {
        fit_in(s, max);
    }
}

fn fit_all(v: &mut Option<Vec<String>>, max: usize) {
    for s in v.iter_mut().flatten() {
        fit_in(s, max);
    }
}

fn session(s: &mut Session) {
    fit_opt(&mut s.repo, limits::REPO);
    fit_opt(&mut s.br, limits::BRANCH);
    fit_opt(&mut s.tool, limits::TOOL);
    fit_opt(&mut s.sum, limits::SUMMARY);
    fit_opt(&mut s.hn, limits::HOST_NAME);
    fit_opt(&mut s.q, limits::QUESTION);
    fit_all(&mut s.rp, limits::REPLY);
    fit_opt(&mut s.mdl, limits::MODEL);
    fit_opt(&mut s.qd, limits::QUEUED);
    fit_opt(&mut s.lp, limits::LAST_PREVIEW);
}

/// `rule` is left alone: the watch grants it by its hash, so it must arrive exactly as saved (it is
/// printable ASCII, STANDING-RULES.md).
fn attention(a: &mut Attention) {
    fit_opt(&mut a.title, limits::TITLE);
    fit_opt(&mut a.text, limits::TEXT);
    fit_all(&mut a.opts, limits::OPTION);
    for q in a.qs.iter_mut().flatten() {
        fit_in(&mut q.h, limits::ASK_HEADER);
        fit_in(&mut q.q, limits::ASK_QUESTION);
        for o in &mut q.o {
            fit_in(&mut o.l, limits::ASK_LABEL);
            fit_opt(&mut o.d, limits::ASK_DESC);
        }
    }
}

/// Every display string in `msg` fitted to the watch. Answers come back as indices, never as text, so
/// this changes only what is shown. Not touched: a transcript (the daemon types exactly what it sent,
/// `voice::fit`), detail chunks (offsets into the reader's text) and the standing rule.
pub fn for_watch(msg: &mut Message) {
    match msg {
        Message::Welcome(w) => {
            fit_in(&mut w.host.name, limits::HOST);
            fit_all(&mut w.replies, limits::REPLY);
            fit_opt(&mut w.cfg.badge_handle, limits::HANDLE);
        }
        Message::Cfg(c) => fit_opt(&mut c.badge_handle, limits::HANDLE),
        Message::Snapshot(s) => s.sessions.iter_mut().for_each(session),
        Message::SessionUpd(s) => session(s),
        Message::Attention(a) => attention(a),
        Message::Result(r) => {
            fit_opt(&mut r.msg, limits::RESULT_MSG);
            if let Some(p) = &mut r.pos {
                fit_opt(&mut p.preview, limits::SCROLL_PREVIEW);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_string_of_a_message_is_fitted_except_the_rule() {
        let mut s = Session::delta(1);
        s.repo = Some("репозиторий".into());
        s.br = Some("feature/a-very-long-branch-name-indeed".into());
        s.hn = Some("WIN-BUILD-SERVER-0".into());
        let mut m = Message::SessionUpd(s);
        for_watch(&mut m);
        let Message::SessionUpd(s) = m else {
            unreachable!()
        };
        assert_eq!(s.repo.as_deref(), Some("\u{fffd}"));
        assert_eq!(s.br.as_deref(), Some("feature/a-very-long-branch-na…"));
        assert_eq!(s.hn.as_deref(), Some("WIN-BUILD-SER…"));
    }

    /// The limit a buffer in the watch fixture holds, by its name in `limits`.
    fn limit(name: &str) -> usize {
        match name {
            "REPO" => limits::REPO,
            "BRANCH" => limits::BRANCH,
            "TOOL" => limits::TOOL,
            "SUMMARY" => limits::SUMMARY,
            "HOST_NAME" => limits::HOST_NAME,
            "QUESTION" => limits::QUESTION,
            "REPLY" => limits::REPLY,
            "MODEL" => limits::MODEL,
            "QUEUED" => limits::QUEUED,
            "LAST_PREVIEW" => limits::LAST_PREVIEW,
            "TITLE" => limits::TITLE,
            "TEXT" => limits::TEXT,
            "OPTION" => limits::OPTION,
            "ASK_HEADER" => limits::ASK_HEADER,
            "ASK_QUESTION" => limits::ASK_QUESTION,
            "ASK_LABEL" => limits::ASK_LABEL,
            "ASK_DESC" => limits::ASK_DESC,
            "HANDLE" => limits::HANDLE,
            "HOST" => limits::HOST,
            "RESULT_MSG" => limits::RESULT_MSG,
            "SCROLL_PREVIEW" => limits::SCROLL_PREVIEW,
            other => panic!("watch_buffers.json names no limit {other}"),
        }
    }

    /// The watch's buffers come from a fixture that `scripts/check.d/watch_buffers.py` keeps equal to
    /// the firmware, so the daemon never reads firmware sources.
    #[test]
    fn the_watch_holds_every_limit() {
        let fx: serde_json::Value =
            serde_json::from_str(include_str!("../tests/watch_buffers.json")).unwrap();
        let buffers = fx["buffers"].as_array().unwrap();
        assert!(buffers.len() >= 24, "every text field has a buffer");
        for b in buffers {
            let name = b["limit"].as_str().unwrap();
            let bytes = b["bytes"].as_u64().unwrap() as usize;
            assert!(
                bytes > limit(name),
                "{} holds {bytes} bytes, less than {name} + 1",
                b["anchor"]
            );
        }
    }
}
