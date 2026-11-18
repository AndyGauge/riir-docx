//! Citations: a `[@source-id]` marker right after the claim it supports,
//! typed in a chapter's Markdown or straight into a docx in Word. Numbers
//! restart in every chapter: a source's number is the order of its first
//! citation in that chapter, and citing it again there reuses that number.
//! `docx build` prints the number in place of the marker and lists the
//! chapter's sources under "References" after the Summary, in IEEE style; `docx renumber`
//! does both in a returned docx, as tracked changes.
//!
//! The claim finder lists sentences that state a figure, a date, or a
//! quotation with no marker: percentages, multiples, money, CVE ids, large
//! counts, years, and quoted passages. A citation covers the sentences
//! before it in the same paragraph. Sentences about Cairn are skipped;
//! Cairn is fiction and its numbers are the book's own. It suggests; you
//! decide, and a dismissed sentence stays dismissed until its text changes.

use std::sync::LazyLock;

use regex::Regex;
use sha1::{Digest, Sha1};

use crate::book::Para;

pub static MARKER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[@([a-z0-9][a-z0-9._-]*)\]").unwrap());
static SENTENCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s).*?[.!?]["”’)]*(?:\[@[^\]]+\])*(?:\s+|$)"#).unwrap());

/// The heading of the reference list at the end of each chapter.
pub const REFERENCES: &str = "References";

/// One entry in a chapter's References, printed in IEEE style for an
/// online source:
///
/// `[n] A. Author, "Title," Publisher, Mon. D, YYYY. Accessed: Mon. D, YYYY. [Online]. Available: URL`
///
/// `author` is stored as IEEE prints it (initials and surname, "J. Aas",
/// "A. Jakubowicz and T. Pereira"); an organization goes in `publisher`
/// with `author` left empty, and the entry starts with the title.
pub struct Reference {
    pub number: u32,
    pub id: String,
    pub title: String,
    pub author: String,
    pub publisher: String,
    pub published: String,
    pub accessed: String,
    pub url: String,
}

/// IEEE's month abbreviations.
const MONTHS: [&str; 12] = [
    "Jan.", "Feb.", "Mar.", "Apr.", "May", "June", "July", "Aug.", "Sept.", "Oct.", "Nov.", "Dec.",
];

/// `2025-07-16` as IEEE writes it, `July 16, 2025`; `2009-02` as
/// `Feb. 2009`; a year, or anything else, as it is.
pub fn ieee_date(d: &str) -> String {
    let parts: Vec<&str> = d.trim().split('-').collect();
    let month = |m: &str| m.parse::<usize>().ok().filter(|m| (1..=12).contains(m)).map(|m| MONTHS[m - 1]);
    match parts.as_slice() {
        [y, m, day] => match (month(m), day.parse::<u32>()) {
            (Some(m), Ok(day)) => format!("{m} {day}, {y}"),
            _ => d.trim().to_string(),
        },
        [y, m] => month(m).map_or(d.trim().to_string(), |m| format!("{m} {y}")),
        _ => d.trim().to_string(),
    }
}

impl Reference {
    /// The entry's text before its URL, ending "[Online]. Available: ".
    pub fn lead(&self) -> String {
        let title = if self.title.trim().is_empty() { self.id.trim() } else { self.title.trim() };
        let mut parts: Vec<String> = Vec::new();
        if !self.author.trim().is_empty() {
            parts.push(self.author.trim().to_string());
        }
        // the title in quotes; the comma or period after it goes inside
        let title_at = parts.len();
        parts.push(title.to_string());
        for p in [self.publisher.trim().to_string(), ieee_date(&self.published)] {
            if !p.is_empty() {
                parts.push(p);
            }
        }
        let mut out = format!("[{}] ", self.number);
        let last = parts.len() - 1;
        for (i, p) in parts.iter().enumerate() {
            let stop = if i == last { '.' } else { ',' };
            if i == title_at {
                if p.ends_with(['.', '?', '!']) {
                    write_str(&mut out, &format!("\u{201c}{p}\u{201d}"));
                } else {
                    write_str(&mut out, &format!("\u{201c}{p}{stop}\u{201d}"));
                }
            } else {
                out.push_str(p);
                if !(i == last && p.ends_with('.')) {
                    out.push(stop);
                }
            }
            out.push(' ');
        }
        if !self.accessed.trim().is_empty() {
            out.push_str(&format!("Accessed: {}. ", ieee_date(&self.accessed)));
        }
        if !self.url.trim().is_empty() {
            out.push_str("[Online]. Available: ");
        }
        out
    }

    /// The whole entry as plain text, as `docx text` reads it.
    pub fn text(&self) -> String {
        format!("{}{}", self.lead(), self.url.trim()).trim_end().to_string()
    }
}

fn write_str(out: &mut String, s: &str) {
    out.push_str(s);
}

pub struct Marker {
    pub para: usize,
    pub source_id: String,
    pub sentence: String,
}

pub struct Claim {
    pub para: usize,
    pub hash: String,
    pub kinds: Vec<&'static str>,
    pub sentence: String,
}

static CLAIM_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("percent", r"\d+(?:\.\d+)?\s?(?:%|percent\b)"),
        (
            "multiple",
            r"(?i)\b\d+(?:\.\d+)?\s?[x×](?:\s|$|[,.;)])|\b\d+(?:\.\d+)?\s+times\b|\b(?:two|three|four|five|six|seven|eight|nine|ten|\d+)[- ]?fold\b|\b(?:two|three|four|five|six|seven|eight|nine|ten|seventeen|twenty) times\b",
        ),
        ("money", r"\$\s?\d"),
        ("cve", r"\bCVE-\d{4}-\d+"),
        ("count", r"\b\d{1,3}(?:,\d{3})+\b"),
        ("year", r"\b(?:19|20)\d{2}\b"),
        ("quote", r#"[“"][^”"]{20,}[”"]"#),
    ]
    .into_iter()
    .map(|(k, p)| (k, Regex::new(p).unwrap()))
    .collect()
});

pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut end = 0;
    for m in SENTENCE_RE.find_iter(text) {
        if !m.as_str().trim().is_empty() {
            out.push(m.as_str().trim().to_string());
        }
        end = m.end();
    }
    if !text[end..].trim().is_empty() {
        out.push(text[end..].trim().to_string());
    }
    out
}

pub fn without_markers(s: &str) -> String {
    MARKER_RE
        .replace_all(s, "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Stable id for a sentence: survives renumbering, moving, and bolding a
/// key term (Markdown `**`) or marking screen text (`__`), not rewording.
pub fn sentence_hash(s: &str) -> String {
    let norm = without_markers(&s.replace("**", "").replace("__", "")).to_lowercase();
    Sha1::digest(norm.as_bytes())
        .iter()
        .take(5)
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn markers(paras: &[Para]) -> Vec<Marker> {
    let mut out = Vec::new();
    for (i, p) in paras.iter().enumerate() {
        for s in sentences(&p.text) {
            for m in MARKER_RE.captures_iter(&s) {
                out.push(Marker {
                    para: i,
                    source_id: m[1].to_string(),
                    sentence: without_markers(&s),
                });
            }
        }
    }
    out
}

pub fn claims(paras: &[Para]) -> Vec<Claim> {
    let mut out = Vec::new();
    for (i, p) in paras.iter().enumerate() {
        if !p.is_prose || p.style.starts_with("F0") || p.style.starts_with("HS") {
            continue;
        }
        let all = sentences(&p.text);
        // a citation covers the sentences before it in its paragraph, back
        // to the previous citation: one marker at the end of a passage
        let last_cited = all.iter().rposition(|s| MARKER_RE.is_match(s));
        for (k, s) in all.into_iter().enumerate() {
            if last_cited.is_some_and(|c| k <= c) || s.contains("Cairn") {
                continue;
            }
            let kinds: Vec<&'static str> = CLAIM_PATTERNS
                .iter()
                .filter(|(_, re)| re.is_match(&s))
                .map(|(k, _)| *k)
                .collect();
            if !kinds.is_empty() {
                out.push(Claim {
                    para: i,
                    hash: sentence_hash(&s),
                    kinds,
                    sentence: s,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(author: &str, title: &str, publisher: &str, published: &str, accessed: &str) -> Reference {
        Reference {
            number: 4,
            id: "sudo-rs".into(),
            title: title.into(),
            author: author.into(),
            publisher: publisher.into(),
            published: published.into(),
            accessed: accessed.into(),
            url: "https://example.org/a".into(),
        }
    }

    #[test]
    fn ieee_entry() {
        assert_eq!(
            r("J. Aas", "sudo-rs Headed to Ubuntu", "Prossimo", "2025-07-16", "2026-11-12").text(),
            "[4] J. Aas, \u{201c}sudo-rs Headed to Ubuntu,\u{201d} Prossimo, July 16, 2025. \
             Accessed: Nov. 12, 2026. [Online]. Available: https://example.org/a"
        );
        // an organization: no author, the entry starts with the title
        assert_eq!(
            r("", "Access specifications", "Microsoft Support", "", "2026-11-16").text(),
            "[4] \u{201c}Access specifications,\u{201d} Microsoft Support. \
             Accessed: Nov. 16, 2026. [Online]. Available: https://example.org/a"
        );
        // the title last: its period goes inside the quotes
        assert_eq!(
            r("S. Behrens", "Shadow systems", "", "", "").text(),
            "[4] S. Behrens, \u{201c}Shadow systems.\u{201d} [Online]. Available: https://example.org/a"
        );
        // a title ending in "?" takes no comma
        assert_eq!(
            r("", "Can we?", "arXiv", "2024", "").lead(),
            "[4] \u{201c}Can we?\u{201d} arXiv, 2024. [Online]. Available: "
        );
    }

    #[test]
    fn dates() {
        assert_eq!(ieee_date("2025-09-03"), "Sept. 3, 2025");
        assert_eq!(ieee_date("2009-02"), "Feb. 2009");
        assert_eq!(ieee_date("2013"), "2013");
        assert_eq!(ieee_date(""), "");
    }
}
