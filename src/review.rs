//! `docx review`: what's pending in a chapter that came back from review.
//!
//! Comment threads (root, replies, resolved or open, the text each is
//! anchored to), tracked changes not yet accepted or rejected (grouped by
//! paragraph, each with a little context), figures missing a caption, and,
//! with --baseline, edits made before Track Changes was turned on.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::process::Command;

use regex::Regex;
use similar::TextDiff;

use crate::doc::{Chapter, Comment};

pub struct Filter {
    pub author: Option<String>,
    pub include_resolved: bool,
}

impl Filter {
    fn author_ok(&self, name: &str) -> bool {
        self.author
            .as_ref()
            .is_none_or(|a| name.to_lowercase().contains(&a.to_lowercase()))
    }

    fn thread_ok(&self, c: &Comment) -> bool {
        (self.include_resolved || !c.resolved)
            && (self.author_ok(&c.author) || c.replies.iter().any(|r| self.author_ok(&r.author)))
    }
}

fn day(date: &str) -> &str {
    date.get(..10).unwrap_or(date)
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\n', "⏎").replace('\t', "⇥"))
}

fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn one_line(s: &str, n: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut t: String = flat.chars().take(n).collect();
    if flat.chars().count() > n {
        t.push('…');
    }
    t
}

pub fn report(ch: &Chapter, name: &str, filter: &Filter) -> String {
    let mut out = String::new();
    let para_style: BTreeMap<usize, &str> = ch
        .paragraphs
        .iter()
        .map(|p| (p.n, p.style.as_str()))
        .collect();
    let para_text: BTreeMap<usize, &str> = ch
        .paragraphs
        .iter()
        .map(|p| (p.n, p.accepted.as_str()))
        .collect();
    let where_ = |n: Option<usize>| match n {
        Some(n) if n > 0 => format!("¶{n} [{}]", para_style.get(&n).unwrap_or(&"?")),
        _ => "(unplaced)".to_string(),
    };

    let threads: Vec<&Comment> = ch.comments.iter().filter(|c| filter.thread_ok(c)).collect();
    let open = ch.comments.iter().filter(|c| !c.resolved).count();
    let changes: Vec<_> = ch
        .changes
        .iter()
        .filter(|c| filter.author_ok(&c.author))
        .collect();
    let mut by_author: BTreeMap<&str, usize> = BTreeMap::new();
    for c in &changes {
        *by_author.entry(c.author.as_str()).or_default() += 1;
    }

    writeln!(out, "# Review: {name}\n").unwrap();
    writeln!(
        out,
        "{} comment threads ({open} open, {} resolved). {} pending tracked changes: {}.",
        ch.comments.len(),
        ch.comments.len() - open,
        changes.len(),
        by_author
            .iter()
            .map(|(a, n)| format!("{a} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    )
    .unwrap();
    if ch.silent_format_changes > 0 {
        writeln!(
            out,
            "{} more formatting revisions change nothing visible (editing-session ids only) and are not listed.",
            ch.silent_format_changes
        )
        .unwrap();
    }

    writeln!(
        out,
        "\n## Comments{}\n",
        if filter.include_resolved {
            ""
        } else {
            " (open)"
        }
    )
    .unwrap();
    if threads.is_empty() {
        writeln!(out, "- None.").unwrap();
    }
    for c in threads {
        let status = if c.resolved { " · resolved" } else { "" };
        writeln!(
            out,
            "### {} on {}{status}\n",
            where_(c.para),
            quote(&one_line(&c.anchor, 100))
        )
        .unwrap();
        writeln!(
            out,
            "- **{}** ({}): {}",
            c.author,
            day(&c.date),
            c.text.replace('\n', " / ")
        )
        .unwrap();
        for r in &c.replies {
            writeln!(
                out,
                "  - ↳ **{}** ({}): {}",
                r.author,
                day(&r.date),
                r.text.replace('\n', " / ")
            )
            .unwrap();
        }
        writeln!(out).unwrap();
    }

    writeln!(out, "## Tracked changes\n").unwrap();
    if changes.is_empty() {
        writeln!(out, "- None.").unwrap();
    }
    let mut grouped: BTreeMap<usize, Vec<_>> = BTreeMap::new();
    for c in changes {
        grouped.entry(c.para).or_default().push(c);
    }
    for (n, cs) in grouped {
        writeln!(out, "### {}", where_(Some(n))).unwrap();
        if let Some(t) = para_text.get(&n) {
            writeln!(out, "> {}\n", one_line(t, 160)).unwrap();
        } else {
            writeln!(out).unwrap();
        }
        for c in cs {
            let what = match c.kind {
                "replace" => format!("replaced {} → {}", quote(&c.old), quote(&c.new)),
                "insert" => format!("inserted {}", quote(&c.new)),
                "delete" => format!("deleted {}", quote(&c.old)),
                "moved-to" => format!("moved here {}", quote(&c.new)),
                "moved-from" => format!("moved away {}", quote(&c.old)),
                "format" => format!("formatted {} ({})", quote(&one_line(&c.new, 60)), c.detail),
                "paragraph-format" => format!("paragraph format ({})", c.detail),
                "table" => format!("table: {}", c.detail),
                _ => c.detail.clone(),
            };
            let ctx = if c.before.is_empty() && c.after.is_empty() {
                String::new()
            } else {
                format!("  ·  {}⟨·⟩{}", flat(&c.before), flat(&c.after))
            };
            writeln!(out, "- {} ({}): {what}{ctx}", c.author, day(&c.date)).unwrap();
        }
        writeln!(out).unwrap();
    }

    writeln!(out, "## Images\n").unwrap();
    let paras = &ch.paragraphs;
    let mut any = false;
    for (i, p) in paras.iter().enumerate().filter(|(_, p)| p.has_image) {
        any = true;
        let next = paras.get(i + 1);
        let captioned = next.filter(|n| n.style.starts_with("F0 - FigureCaption"));
        let prev = if i > 0 {
            one_line(&paras[i - 1].accepted, 70)
        } else {
            String::new()
        };
        if p.style.starts_with("F0 - FigureCaption") {
            writeln!(
                out,
                "- ¶{} **image sits inside the caption paragraph** {}; it needs its own \"F0 - Figure [PACKT]\" paragraph above the caption",
                p.n,
                quote(&one_line(&p.accepted, 80))
            )
            .unwrap();
            continue;
        }
        match captioned {
            Some(cap) => writeln!(
                out,
                "- ¶{} [{}] after {}: {}",
                p.n,
                p.style,
                quote(&prev),
                one_line(&cap.accepted, 80)
            )
            .unwrap(),
            None => writeln!(
                out,
                "- ¶{} [{}] after {}: **NO CAPTION**",
                p.n,
                p.style,
                quote(&prev)
            )
            .unwrap(),
        }
    }
    if !any {
        writeln!(out, "- None.").unwrap();
    }
    out
}

/// Paragraphs whose pre-tracking text differs from the Markdown the docx
/// was built from: edits made before Track Changes was on.
pub fn untracked(ch: &Chapter, baseline: &str, rev: &str) -> Result<String, String> {
    let md = Command::new("git")
        .args(["show", &format!("{rev}:{baseline}")])
        .output()
        .map_err(|e| e.to_string())?;
    if !md.status.success() {
        return Err(format!(
            "git show {rev}:{baseline}: {}",
            String::from_utf8_lossy(&md.stderr).trim()
        ));
    }
    let md = String::from_utf8_lossy(&md.stdout);
    let fences = Regex::new(r"(?s)```.*?```").unwrap();
    let md = fences.replace_all(&md, "");
    let marks = Regex::new(r"(?m)[*`#]|^>\s?").unwrap();
    let norm = |s: &str| {
        let s = marks.replace_all(s, "");
        let s = s.replace('’', "'").replace(['“', '”'], "\"");
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let blank = Regex::new(r"\n\s*\n").unwrap();
    let base: Vec<String> = blank
        .split(&md)
        .map(norm)
        .filter(|b| !b.is_empty())
        .collect();

    let mut out = format!("\n## Edits made before Track Changes, vs {rev}:{baseline}\n");
    for p in ch.paragraphs.iter().filter(|p| !p.style.starts_with("C0")) {
        let o = norm(&p.original);
        if o.is_empty() {
            continue;
        }
        let best = base
            .iter()
            .map(|b| (TextDiff::from_chars(o.as_str(), b.as_str()).ratio(), b))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((ratio, b)) = best
            && (0.5..0.97).contains(&ratio)
        {
            out.push_str(&format!(
                "\n- ¶{}\n  DOCX: {}\n  WAS : {}\n",
                p.n,
                one_line(&o, 400),
                one_line(b, 400)
            ));
        }
    }
    Ok(out)
}
