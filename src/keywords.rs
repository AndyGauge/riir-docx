//! Abbreviations, checked against the rule in VOICE.md: spell each one out
//! on its first use in the book, as "Long Form (ABBR)", and never again.
//!
//! `kind` is one of:
//!   acronym, abbreviation  must be spelled out on first use
//!   product, unit          never spelled out (WebGPU, ms)
//!   ignore                 all caps but not an abbreviation (NOT, OK)
//!
//! A candidate is a whole token (no letter, digit, underscore, or hyphen
//! on either side) of two or more capitals, digits allowed after them,
//! optionally plural. A defined abbreviation that isn't all caps (Wasm) is
//! found by its own spelling.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::book::Para;

pub const KINDS: [&str; 5] = ["acronym", "abbreviation", "product", "unit", "ignore"];

#[derive(Clone)]
pub struct Keyword {
    pub abbr: String,
    pub long_form: String,
    pub kind: String,
    pub note: String,
}

impl Keyword {
    pub fn spelled(&self) -> bool {
        matches!(self.kind.as_str(), "acronym" | "abbreviation")
    }
}

/// One paragraph an abbreviation appears in.
pub struct Use {
    pub para: usize,
    pub expanded: bool,
    /// the words before "(ABBR)" when they don't match the long form
    pub long_form_seen: String,
}

pub struct Scan {
    pub uses: BTreeMap<String, Vec<Use>>,
    pub unknown: BTreeMap<String, Vec<usize>>,
}

pub struct Problem {
    pub kind: &'static str,
    pub abbr: String,
    pub para: usize,
    pub detail: String,
}

static TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Z]{2,}[0-9]*)(s?)$").unwrap());
static WORDS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9]+").unwrap());

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// Python's str.isupper(): at least one cased character, all of them upper.
fn is_upper(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_alphabetic() && (c.is_uppercase() || c.is_lowercase()))
        && !s.chars().any(char::is_lowercase)
}

fn candidates(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut token = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if word_char(c) {
            token.push(c);
            continue;
        }
        if let Some(m) = TOKEN_RE.captures(&token) {
            found.insert(m[1].to_string());
        }
        token.clear();
    }
    found
}

fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !before.is_some_and(word_char) && !after.is_some_and(word_char)
    })
}

fn words(s: &str) -> Vec<String> {
    WORDS_RE
        .find_iter(&s.to_lowercase())
        .map(|m| m.as_str().to_string())
        .collect()
}

/// (expanded, what was written) for "Long Form (ABBR)" in this text. Only
/// the first "(ABBR)" in the paragraph counts.
fn expansion(text: &str, abbr: &str, long_form: &str) -> (bool, String) {
    let re = Regex::new(&format!(r"([\w ,.'/-]+?)\s*\({}s?\)", regex::escape(abbr))).unwrap();
    let Some(m) = re.captures(text) else {
        return (false, String::new());
    };
    let before = words(&m[1]);
    let want = words(long_form);
    if !want.is_empty() {
        let got = &before[before.len().saturating_sub(want.len())..];
        let (gl, wl) = (got.len(), want.len());
        // a plural long form counts: "Software Development Kits (SDK)"
        let plural = gl > 0
            && got[..gl - 1] == want[..wl - 1]
            && got[gl - 1] == format!("{}s", want[wl - 1]);
        if got == want.as_slice() || plural {
            return (true, String::new());
        }
    }
    let written: Vec<&str> = m[1].split_whitespace().collect();
    let keep = if want.is_empty() { 4 } else { want.len() };
    (
        false,
        written[written.len().saturating_sub(keep)..].join(" "),
    )
}

pub fn scan(paras: &[Para], defs: &BTreeMap<String, Keyword>) -> Scan {
    let mut uses: BTreeMap<String, Vec<Use>> = BTreeMap::new();
    let mut unknown: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, p) in paras.iter().enumerate() {
        if p.prose.is_empty() {
            continue;
        }
        let mut found = candidates(&p.prose);
        for d in defs.values() {
            if !is_upper(&d.abbr) && contains_word(&p.prose, &d.abbr) {
                found.insert(d.abbr.clone());
            }
        }
        for token in found {
            let Some(d) = defs.get(&token) else {
                unknown.entry(token).or_default().push(i);
                continue;
            };
            if d.kind == "ignore" {
                continue;
            }
            let (expanded, long_form_seen) = if d.spelled() {
                expansion(&p.prose, &token, &d.long_form)
            } else {
                (false, String::new())
            };
            uses.entry(token).or_default().push(Use {
                para: i,
                expanded,
                long_form_seen,
            });
        }
    }
    Scan { uses, unknown }
}

pub fn loc(p: &Para) -> String {
    format!("Ch. {} {} ¶{}", p.chapter, p.source, p.n)
}

pub fn problems(paras: &[Para], defs: &BTreeMap<String, Keyword>, scan: &Scan) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut sorted: Vec<&Keyword> = defs.values().collect();
    sorted.sort_by_key(|d| d.abbr.to_lowercase());
    for d in sorted {
        let Some(uses) = scan
            .uses
            .get(&d.abbr)
            .filter(|u| d.spelled() && !u.is_empty())
        else {
            continue;
        };
        let first = &uses[0];
        if d.long_form.is_empty() {
            out.push(Problem {
                kind: "no long form",
                abbr: d.abbr.clone(),
                para: first.para,
                detail: "add one with `docx keyword set`".into(),
            });
        } else if !first.expanded {
            let where_ = match uses.iter().find(|u| u.expanded) {
                Some(later) => format!("; first spelled out in {}", loc(&paras[later.para])),
                None => "; never spelled out".into(),
            };
            out.push(Problem {
                kind: "used before spelled out",
                abbr: d.abbr.clone(),
                para: first.para,
                detail: format!("{}{where_}", d.long_form),
            });
        }
        let spelled: Vec<&Use> = uses.iter().filter(|u| u.expanded).collect();
        // Packt sets a term's first spelled-out form in the Keyword style
        // (the editor did it for JSON, CDN, JIT and FPS in Chapter 3). Only
        // Markdown keeps the bold in its text, so only Markdown is checked.
        if let Some(first) = spelled.first() {
            let p = &paras[first.para];
            let bold =
                Regex::new(&format!(r"\*\*[^*]*\({}s?\)\*\*", regex::escape(&d.abbr))).unwrap();
            if p.style == "markdown" && !bold.is_match(&p.text) {
                out.push(Problem {
                    kind: "spelled out, not bold",
                    abbr: d.abbr.clone(),
                    para: first.para,
                    detail: format!("write it **{} ({})**", d.long_form, d.abbr),
                });
            }
        }
        for u in spelled.iter().skip(1) {
            out.push(Problem {
                kind: "spelled out again",
                abbr: d.abbr.clone(),
                para: u.para,
                detail: format!("first spelled out in {}", loc(&paras[spelled[0].para])),
            });
        }
        for u in uses.iter().filter(|u| !u.long_form_seen.is_empty()) {
            out.push(Problem {
                kind: "wrong long form",
                abbr: d.abbr.clone(),
                para: u.para,
                detail: format!(
                    "\"{} ({})\", want \"{}\"",
                    u.long_form_seen, d.abbr, d.long_form
                ),
            });
        }
    }
    for (token, at) in &scan.unknown {
        out.push(Problem {
            kind: "not defined",
            abbr: token.clone(),
            para: at[0],
            detail: format!("{} paragraph(s)", at.len()),
        });
    }
    out
}

pub fn registry_md(
    paras: &[Para],
    defs: &BTreeMap<String, Keyword>,
    scan: &Scan,
    found: &[Problem],
) -> String {
    let mut lines = vec![
        "# Abbreviations in the book".to_string(),
        String::new(),
        "Generated by `docx sync` from `book.db`. Don't edit this file: add or".into(),
        "correct an abbreviation with `docx keyword add` / `docx keyword set`,".into(),
        "then run `docx sync`. The rule (VOICE.md): spell an abbreviation out on".into(),
        "its first use in the book, as \"Long Form (ABBR)\", and never again.".into(),
        String::new(),
        "## Where each one first appears".into(),
        String::new(),
        "| Abbreviation | Long form | First use | Spelled out there | Chapters |".into(),
        "|---|---|---|---|---|".into(),
    ];
    let mut sorted: Vec<&Keyword> = defs.values().collect();
    sorted.sort_by_key(|d| d.abbr.to_lowercase());
    for d in sorted.iter().filter(|d| d.spelled()) {
        match scan.uses.get(&d.abbr).filter(|u| !u.is_empty()) {
            None => lines.push(format!("| {} | {} | not used | | |", d.abbr, d.long_form)),
            Some(uses) => {
                let chapters: BTreeSet<u32> = uses.iter().map(|u| paras[u.para].chapter).collect();
                let chapters: Vec<String> = chapters.iter().map(u32::to_string).collect();
                let first = &uses[0];
                lines.push(format!(
                    "| {} | {} | {} | {} | {} |",
                    d.abbr,
                    d.long_form,
                    loc(&paras[first.para]),
                    if first.expanded { "yes" } else { "**no**" },
                    chapters.join(", ")
                ));
            }
        }
    }
    let never: Vec<&&Keyword> = sorted
        .iter()
        .filter(|d| matches!(d.kind.as_str(), "product" | "unit"))
        .collect();
    if !never.is_empty() {
        lines.extend(["".into(), "## Never spelled out".into(), "".into()]);
        for d in never {
            let note = if d.note.is_empty() {
                String::new()
            } else {
                format!(": {}", d.note)
            };
            lines.push(format!("- {} ({}){note}", d.abbr, d.kind));
        }
    }
    lines.extend([
        "".into(),
        format!("## Problems ({})", found.len()),
        "".into(),
    ]);
    if found.is_empty() {
        lines.push("None.".into());
    }
    let mut kinds: Vec<&str> = Vec::new();
    for f in found {
        if !kinds.contains(&f.kind) {
            kinds.push(f.kind);
        }
    }
    for kind in kinds {
        let rows: Vec<&Problem> = found.iter().filter(|f| f.kind == kind).collect();
        let mut title = kind.to_string();
        title[..1].make_ascii_uppercase();
        lines.extend([format!("### {title} ({})", rows.len()), "".into()]);
        for r in rows {
            lines.push(format!(
                "- **{}**, {}: {}",
                r.abbr,
                loc(&paras[r.para]),
                r.detail
            ));
        }
        lines.push(String::new());
    }
    let mut out = lines.join("\n").trim_end().to_string();
    out.push('\n');
    out
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub fn occurrences_csv(paras: &[Para], defs: &BTreeMap<String, Keyword>, scan: &Scan) -> String {
    let mut out = String::from(
        "abbr,chapter,first_source,first_paragraph,paragraphs,spelled_out_in_chapter\r\n",
    );
    let mut sorted: Vec<&Keyword> = defs.values().collect();
    sorted.sort_by_key(|d| d.abbr.to_lowercase());
    for d in sorted {
        let Some(uses) = scan.uses.get(&d.abbr) else {
            continue;
        };
        let mut by_chapter: BTreeMap<u32, Vec<&Use>> = BTreeMap::new();
        for u in uses {
            by_chapter.entry(paras[u.para].chapter).or_default().push(u);
        }
        for (ch, us) in by_chapter {
            let first = &paras[us[0].para];
            out.push_str(&format!(
                "{},{ch},{},{},{},{}\r\n",
                csv_field(&d.abbr),
                csv_field(&first.source),
                first.n,
                us.len(),
                if us.iter().any(|u| u.expanded) {
                    "yes"
                } else {
                    "no"
                }
            ));
        }
    }
    out
}

pub fn definitions_csv(defs: &[Keyword]) -> String {
    let mut out = String::from("abbr,long_form,kind,note\n");
    for d in defs {
        out.push_str(&format!(
            "{},{},{},{}\n",
            csv_field(&d.abbr),
            csv_field(&d.long_form),
            csv_field(&d.kind),
            csv_field(&d.note)
        ));
    }
    out
}

/// keywords/abbreviations.csv, the hand-kept definitions this database
/// was seeded from.
pub fn parse_csv(text: &str) -> Result<Vec<Keyword>, String> {
    let mut rows = Vec::new();
    let mut lines = text.lines();
    let header = lines.next().ok_or("empty CSV")?;
    if header.trim() != "abbr,long_form,kind,note" {
        return Err(format!("unexpected CSV header: {header}"));
    }
    for (i, line) in lines.enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let f = split_csv(line);
        if f.len() != 4 {
            return Err(format!(
                "line {}: expected 4 fields, got {}",
                i + 2,
                f.len()
            ));
        }
        rows.push(Keyword {
            abbr: f[0].clone(),
            long_form: f[1].clone(),
            kind: f[2].clone(),
            note: f[3].clone(),
        });
    }
    Ok(rows)
}

fn split_csv(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                out.last_mut().unwrap().push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => out.push(String::new()),
            _ => out.last_mut().unwrap().push(c),
        }
    }
    out
}
