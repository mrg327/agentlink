//! Review bodies and agent notes (proto 0.30, docs/design/REVIEW.md): what a device may read before
//! it answers a request. An edit becomes a line diff of the text the tool call carries, a plan its
//! cleaned text; the agent's own `description` of a call becomes its note. Pure text work: no daemon
//! state, no IO, no file is read.

use agentlink_proto::{limits, ReviewKind};
use serde_json::Value;

/// Longest review body in bytes: the same 4 KiB a request's full text may take.
pub const BODY_CAP: usize = crate::broker::DETAIL_CAP;
/// Longest note in bytes.
pub const NOTE_MAX: usize = 120;
/// The most of a note kept uncut, for devices that fit it again (`caps.tc`).
pub const NOTE_RAW: usize = 4096;
/// Longest line of a diff in bytes, its mark not counted; a longer one is cut with an ellipsis.
const LINE_MAX: usize = 200;
/// Unchanged lines kept on each side of a change; a longer run inside a hunk is left out.
const CONTEXT: usize = 3;
/// Above this many cells (old lines times new lines) the diff is not searched: every old line is
/// removed and every new one added.
const CELL_CAP: usize = 250_000;

/// A request's review body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// What the body is: a line diff or a plan.
    pub kind: ReviewKind,
    /// The body, at most [`BODY_CAP`] bytes, every line ended by `\n`.
    pub body: String,
    /// Lines the edit adds (the whole diff, even when the body is cut); 0 for a plan.
    pub added: u64,
    /// Lines the edit removes; 0 for a plan.
    pub removed: u64,
}

/// The review body of a Claude Code tool call (`Edit`, `MultiEdit`, `Write`, `ExitPlanMode` with a
/// string plan), or of a Copilot CLI `edit` / `create` call that carries its text; `None` for any
/// other call or one whose input is not what that tool takes.
pub fn of(tool: &str, input: &Value) -> Option<Review> {
    let s = |k: &str| input[k].as_str();
    match tool {
        "Edit" => Some(diff(
            s("file_path")?,
            &[(s("old_string")?, s("new_string")?)],
        )),
        "MultiEdit" => {
            let edits = input["edits"]
                .as_array()?
                .iter()
                .map(|e| Some((e["old_string"].as_str()?, e["new_string"].as_str()?)))
                .collect::<Option<Vec<_>>>()?;
            if edits.is_empty() {
                return None;
            }
            Some(diff(s("file_path")?, &edits))
        }
        "Write" => Some(diff(s("file_path")?, &[("", s("content")?)])),
        "ExitPlanMode" => {
            let mut body = crate::lastmsg::clean(s("plan")?);
            // every line ends in a line break, the last one too, even at the cap
            if !body.is_empty() && !body.ends_with('\n') {
                if body.len() >= BODY_CAP {
                    body = limits::cut(&body, BODY_CAP - 1);
                }
                body.push('\n');
            }
            let ok = !body.trim().is_empty() && body.len() <= BODY_CAP;
            ok.then_some(Review {
                kind: ReviewKind::Plan,
                body,
                added: 0,
                removed: 0,
            })
        }
        // Copilot CLI (its tool names are lower-case): a replace with both texts, a new file
        "edit" | "str_replace_editor" => {
            let path = s("path").or_else(|| s("file_path"))?;
            Some(diff(path, &[(s("old_str")?, s("new_str")?)]))
        }
        "create" => {
            let path = s("path").or_else(|| s("file_path"))?;
            Some(diff(path, &[("", s("file_text")?)]))
        }
        _ => None,
    }
}

/// The agent's own one-line description of a tool call: its `description` field (a shell command's,
/// a sub-agent task's), or for a web fetch its `prompt`. Control characters become spaces; `None`
/// when there is none. Uncut but for a bound of [`NOTE_RAW`] bytes: the broker fits it to
/// [`NOTE_MAX`] bytes for each device's charset (`broker::fit_note`).
pub fn note_of(tool: &str, input: &Value) -> Option<String> {
    let raw = match tool {
        "WebFetch" | "web_fetch" => input["description"]
            .as_str()
            .or_else(|| input["prompt"].as_str()),
        _ => input["description"].as_str(),
    }?;
    let flat: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.trim();
    (!flat.is_empty()).then(|| {
        let mut end = flat.len().min(NOTE_RAW);
        while !flat.is_char_boundary(end) {
            end -= 1;
        }
        flat[..end].to_owned()
    })
}

/// One step of the edit script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Same,
    Del,
    Add,
}

/// The diff body of `path` with one hunk per `(old, new)` pair.
fn diff(path: &str, edits: &[(&str, &str)]) -> Review {
    let mut lines = vec![clean_line(path)];
    let (mut added, mut removed) = (0u64, 0u64);
    for (old, new) in edits {
        let a = split(old);
        let b = split(new);
        let ops = script(&a, &b);
        added += ops.iter().filter(|(o, _)| *o == Op::Add).count() as u64;
        removed += ops.iter().filter(|(o, _)| *o == Op::Del).count() as u64;
        lines.push("@".to_owned());
        hunk(&ops, &mut lines);
    }
    Review {
        kind: ReviewKind::Diff,
        body: cap(&lines),
        added,
        removed,
    }
}

/// The lines of `s`: no trailing empty line for a text that ends in a line break, none for "".
fn split(s: &str) -> Vec<&str> {
    let s = s.strip_suffix('\n').unwrap_or(s);
    if s.is_empty() {
        return Vec::new();
    }
    s.split('\n').collect()
}

/// The edit script of `a` into `b` by the longest common subsequence of their lines, each step
/// with its line. Past [`CELL_CAP`] cells: every line of `a` removed, then every line of `b` added.
fn script<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(Op, &'a str)> {
    let (rows, cols) = (a.len(), b.len());
    if rows.saturating_mul(cols) > CELL_CAP {
        return a
            .iter()
            .map(|l| (Op::Del, *l))
            .chain(b.iter().map(|l| (Op::Add, *l)))
            .collect();
    }
    // lcs[i * width + j]: the longest common subsequence of a[i..] and b[j..]
    let width = cols + 1;
    let mut lcs = vec![0u32; (rows + 1) * width];
    for i in (0..rows).rev() {
        for j in (0..cols).rev() {
            lcs[i * width + j] = if a[i] == b[j] {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::with_capacity(rows + cols);
    while i < rows || j < cols {
        if i < rows && j < cols && a[i] == b[j] {
            out.push((Op::Same, a[i]));
            i += 1;
            j += 1;
        } else if j == cols || (i < rows && lcs[(i + 1) * width + j] >= lcs[i * width + j + 1]) {
            // removals before additions, so a changed line reads old then new
            out.push((Op::Del, a[i]));
            i += 1;
        } else {
            out.push((Op::Add, b[j]));
            j += 1;
        }
    }
    out
}

/// Appends one hunk's lines: a run of unchanged lines keeps [`CONTEXT`] lines next to each change
/// it touches and a `~ n` line for the rest (inside a hunk, so a run of more than 6).
fn hunk(ops: &[(Op, &str)], out: &mut Vec<String>) {
    let mut k = 0;
    while k < ops.len() {
        if ops[k].0 != Op::Same {
            let mark = if ops[k].0 == Op::Add { '+' } else { '-' };
            out.push(format!("{mark}{}", clean_line(ops[k].1)));
            k += 1;
            continue;
        }
        let start = k;
        while k < ops.len() && ops[k].0 == Op::Same {
            k += 1;
        }
        let run = &ops[start..k];
        // lines kept before the left-out part (after a change) and after it (before a change); a
        // hunk with no change at all keeps its first lines
        let (front, back) = match (start > 0, k < ops.len()) {
            (true, true) => (CONTEXT, CONTEXT),
            (false, true) => (0, CONTEXT),
            _ => (CONTEXT, 0),
        };
        let context = |l: &(Op, &str)| format!(" {}", clean_line(l.1));
        if run.len() <= front + back {
            out.extend(run.iter().map(context));
            continue;
        }
        out.extend(run[..front].iter().map(context));
        out.push(format!("~ {}", run.len() - front - back));
        out.extend(run[run.len() - back..].iter().map(context));
    }
}

/// One line as a device shows it: tabs as two spaces, no trailing carriage return or spaces, other
/// control characters as `?`, at most [`LINE_MAX`] bytes.
fn clean_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        match c {
            '\t' => out.push_str("  "),
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
    }
    // a trailing CR is the only control character not shown as `?`
    if line.ends_with('\r') {
        out.pop();
    }
    // drawable like every string a device gets (PROTOCOL.md §2a): "→" is "->", an emoji is dropped
    let out = crate::text::drawable(&out);
    limits::cut(out.trim_end_matches(' '), LINE_MAX)
}

/// How many diff lines a body line stands for: one, none for a hunk start, `n` for `~ n`.
fn weight(line: &str) -> usize {
    match line.strip_prefix("~ ") {
        Some(n) => n.parse().unwrap_or(1),
        None if line.starts_with('@') => 0,
        None => 1,
    }
}

/// The body of `lines`, each ended by `\n`, cut at a line end to fit [`BODY_CAP`] with a last
/// line `~ n` for the diff lines dropped.
fn cap(lines: &[String]) -> String {
    let total: usize = lines.iter().map(|l| l.len() + 1).sum();
    let mut body = String::with_capacity(total.min(BODY_CAP));
    if total <= BODY_CAP {
        for l in lines {
            body.push_str(l);
            body.push('\n');
        }
        return body;
    }
    // left[k]: the diff lines that lines[k..] stand for
    let mut left = vec![0usize; lines.len() + 1];
    for k in (0..lines.len()).rev() {
        left[k] = left[k + 1] + weight(&lines[k]);
    }
    let mut kept = 0;
    for (k, l) in lines.iter().enumerate() {
        let tail = 3 + left[k].to_string().len();
        if body.len() + l.len() + 1 + tail > BODY_CAP {
            break;
        }
        body.push_str(l);
        body.push('\n');
        kept = k + 1;
    }
    body.push_str("~ ");
    body.push_str(&left[kept].to_string());
    body.push('\n');
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn edit(old: &str, new: &str) -> Review {
        of(
            "Edit",
            &json!({"file_path": "src/a.rs", "old_string": old, "new_string": new}),
        )
        .unwrap()
    }

    #[test]
    fn an_edit_is_the_path_a_hunk_and_its_marked_lines() {
        let r = edit(
            "fn f() {\n    one()\n}",
            "fn f() {\n    two();\n    three()\n}",
        );
        assert_eq!(r.kind, ReviewKind::Diff);
        assert_eq!(
            r.body,
            "src/a.rs\n@\n fn f() {\n-    one()\n+    two();\n+    three()\n }\n"
        );
        assert_eq!((r.added, r.removed), (2, 1));
    }

    #[test]
    fn a_multi_edit_has_one_hunk_per_edit_and_summed_counts() {
        let r = of(
            "MultiEdit",
            &json!({"file_path": "a.py", "edits": [
                {"old_string": "x = 1", "new_string": "x = 2"},
                {"old_string": "y", "new_string": "y\nz"},
            ]}),
        )
        .unwrap();
        assert_eq!(r.body, "a.py\n@\n-x = 1\n+x = 2\n@\n y\n+z\n");
        assert_eq!((r.added, r.removed), (2, 1));
        // an edit that is not two strings: no review
        assert!(of(
            "MultiEdit",
            &json!({"file_path": "a", "edits": [{"old_string": 1}]})
        )
        .is_none());
        assert!(of("MultiEdit", &json!({"file_path": "a", "edits": []})).is_none());
    }

    #[test]
    fn a_write_adds_every_line() {
        let r = of(
            "Write",
            &json!({"file_path": "notes.md", "content": "# Title\n\ntext\n"}),
        )
        .unwrap();
        assert_eq!(r.body, "notes.md\n@\n+# Title\n+\n+text\n");
        assert_eq!((r.added, r.removed), (3, 0));
    }

    #[test]
    fn a_plan_is_its_cleaned_text() {
        let r = of(
            "ExitPlanMode",
            &json!({"plan": "## Plan\n\n1. **Add** the `step`\n2. Test it"}),
        )
        .unwrap();
        assert_eq!(r.kind, ReviewKind::Plan);
        assert_eq!(
            r.body,
            format!(
                "{}\n",
                crate::lastmsg::clean("## Plan\n\n1. **Add** the `step`\n2. Test it")
            )
        );
        assert_eq!((r.added, r.removed), (0, 0));
        // a plan that is not a string (or is empty): no review, today's behaviour
        assert!(of("ExitPlanMode", &json!({"plan": {"steps": []}})).is_none());
        assert!(of("ExitPlanMode", &json!({"plan": "  "})).is_none());
    }

    #[test]
    fn other_tools_have_no_review() {
        for tool in ["Bash", "Read", "NotebookEdit", "WebFetch", "Task"] {
            assert!(
                of(tool, &json!({"command": "ls", "file_path": "a"})).is_none(),
                "{tool}"
            );
        }
        // an edit without its strings
        assert!(of("Edit", &json!({"file_path": "a"})).is_none());
    }

    #[test]
    fn copilot_edits_that_carry_their_text_are_reviewed() {
        let r = of(
            "edit",
            &json!({"path": "b.ts", "old_str": "let a = 1", "new_str": "const a = 1"}),
        )
        .unwrap();
        assert_eq!(r.body, "b.ts\n@\n-let a = 1\n+const a = 1\n");
        let r = of("create", &json!({"path": "c.txt", "file_text": "hi"})).unwrap();
        assert_eq!((r.body.as_str(), r.added), ("c.txt\n@\n+hi\n", 1));
        assert!(of("apply_patch", &json!({"input": "*** Begin Patch"})).is_none());
    }

    #[test]
    fn long_unchanged_runs_keep_three_lines_each_side() {
        let old: Vec<String> = (0..20).map(|i| format!("l{i}")).collect();
        let mut new = old.clone();
        new[2] = "L2".into();
        new[17] = "L17".into();
        let r = edit(&old.join("\n"), &new.join("\n"));
        let want = "src/a.rs\n@\n l0\n l1\n-l2\n+L2\n l3\n l4\n l5\n~ 8\n l14\n l15\n l16\n-l17\n+L17\n l18\n l19\n";
        assert_eq!(r.body, want);
        // leading and trailing runs keep the three next to the change
        new = old.clone();
        new[10] = "X".into();
        let r = edit(&old.join("\n"), &new.join("\n"));
        assert_eq!(
            r.body,
            "src/a.rs\n@\n~ 7\n l7\n l8\n l9\n-l10\n+X\n l11\n l12\n l13\n~ 6\n"
        );
    }

    #[test]
    fn a_300_line_edit_is_cut_and_still_counted_whole() {
        let old: Vec<String> = (0..300)
            .map(|i| format!("old line {i:03} {}", "x".repeat(20)))
            .collect();
        let new: Vec<String> = (0..300)
            .map(|i| format!("new line {i:03} {}", "y".repeat(20)))
            .collect();
        let r = edit(&old.join("\n"), &new.join("\n"));
        assert_eq!((r.added, r.removed), (300, 300));
        assert!(r.body.len() <= BODY_CAP, "{}", r.body.len());
        assert!(r.body.ends_with('\n'));
        let lines: Vec<&str> = r.body.lines().collect();
        let last = lines.last().unwrap();
        let shown = lines.len() - 3; // path, '@', '~ n'
        let dropped: usize = last.strip_prefix("~ ").unwrap().parse().unwrap();
        assert_eq!(shown + dropped, 600, "every diff line is shown or counted");
        // the cut leaves less than one more line of room
        assert!(r.body.len() + lines[lines.len() - 2].len() + 1 > BODY_CAP);
    }

    #[test]
    fn past_the_cell_cap_every_line_is_removed_then_added() {
        let old: Vec<String> = (0..600).map(|i| format!("a{i}")).collect();
        let mut new = old.clone();
        new[0] = "changed".into();
        assert!(old.len() * new.len() > CELL_CAP);
        let a: Vec<&str> = old.iter().map(String::as_str).collect();
        let b: Vec<&str> = new.iter().map(String::as_str).collect();
        let ops = script(&a, &b);
        assert_eq!(ops.len(), 1200);
        assert!(ops[..600].iter().all(|(o, _)| *o == Op::Del));
        assert!(ops[600..].iter().all(|(o, _)| *o == Op::Add));
        let r = edit(&old.join("\n"), &new.join("\n"));
        assert_eq!((r.added, r.removed), (600, 600));
        // below the cap the same change is one line
        let r = edit(&old[..400].join("\n"), &new[..400].join("\n"));
        assert_eq!((r.added, r.removed), (1, 1));
    }

    #[test]
    fn crlf_tabs_and_control_characters_are_cleaned() {
        let r = edit("a\r\n\tb  \r\n", "a\r\n\tc\x07\r\n");
        assert_eq!(r.body, "src/a.rs\n@\n a\n-  b\n+  c?\n");
        let long = "é".repeat(150); // 300 bytes
        let r = of("Write", &json!({"file_path": "x", "content": long})).unwrap();
        let line = r.body.lines().nth(2).unwrap();
        assert!(line.len() <= 1 + LINE_MAX && line.ends_with('…'), "{line}");
    }

    #[test]
    fn diff_lines_are_drawable_and_a_plan_at_the_cap_ends_in_a_line_break() {
        let r = edit("a → b", "a → c 🎉");
        assert_eq!(r.body, "src/a.rs\n@\n-a -> b\n+a -> c\n");
        // a plan with no line break that the clean cuts to the cap
        let plan = "word ".repeat(2000);
        let r = of("ExitPlanMode", &json!({"plan": plan})).unwrap();
        assert!(
            r.body.len() <= BODY_CAP && r.body.ends_with("…\n"),
            "{}",
            r.body.len()
        );
    }

    #[test]
    fn a_note_is_the_description_flattened() {
        assert_eq!(
            note_of(
                "Bash",
                &json!({"command": "ls", "description": "List\tfiles\n"})
            ),
            Some("List files".into())
        );
        assert_eq!(note_of("Bash", &json!({"command": "ls"})), None);
        assert_eq!(note_of("Bash", &json!({"description": "  "})), None);
        assert_eq!(note_of("Bash", &json!({"description": 7})), None);
        // uncut, as the agent wrote it: the broker fits it per device
        let long = "ü".repeat(100); // 200 bytes
        assert_eq!(note_of("Task", &json!({"description": long})), Some(long));
        let huge = note_of("Task", &json!({"description": "ü".repeat(NOTE_RAW)})).unwrap();
        assert_eq!(huge, "ü".repeat(NOTE_RAW / 2));
        // a web fetch's prompt
        assert_eq!(
            note_of(
                "WebFetch",
                &json!({"url": "u", "prompt": "Find the API limits"})
            ),
            Some("Find the API limits".into())
        );
    }
}
