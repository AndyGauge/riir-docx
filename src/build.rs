//! `docx build`: a chapterN/ folder of numbered Markdown heading-files
//! into a docx on Packt's own author template (scripts/packt-template.docx,
//! a stripped copy of "Sample styled chapter for reference.docx" with all
//! real Packt paragraph/character styles intact and its sample body
//! removed). Style names were reverse-engineered from that sample chapter
//! and cross-checked against "Packt Author Style Guide.pdf".
//!
//! Style mapping:
//!   - Chapter open: "HS - ChapterNumber" (just the digits), then
//!     "HS - ChapterTitle", two paragraphs.
//!   - Section heading: "HS - Heading 1", no numeric prefix. A file's
//!     first "# Title" line, or any later "# Title" line standing alone
//!     ("# Key Takeaways:" inside 5-summary.md).
//!   - Body text: "P0 - Paragraph".
//!   - ```lang fences: one "C0 - CodeBlock" paragraph per line.
//!   - Untagged ``` fences: one "C0 - ConsoleBlock" paragraph per line,
//!     for terminal/output transcripts.
//!   - **bold**: "CS - Keyword", for a key term. __text__: "CS - Screentext",
//!     for text the reader sees on screen (a button, a dialog, a menu).
//!     *text*: "CS - Italic", for a chapter or heading named in the prose.
//!     `code`: "CS - InlineCode".
//!   - A block whose every line starts "> ": one "QS - Quote [PACKT]"
//!     paragraph, lines joined with spaces (tickets, memos, testimonials).
//!   - A block whose every line starts "- ": one "L1 - Bullet" paragraph
//!     per item (the style carries the bullet). Use it for any list that is
//!     not a sequence: "This chapter covers the following:", Key Takeaways.
//!   - A "> " block whose first line is "> [!TIP] Title": a Packt tip box.
//!     The title in "BS - TipBox Normal [PACKT]" as a keyword, "> - item"
//!     lines in "BS - TipBox BulletList [PACKT]", a line that is a single
//!     `code` span in "BS - TipBox Code [PACKT]", other lines in
//!     "BS - TipBox Normal [PACKT]". Used for Technical Requirements:
//!     in a box titled that, `chapterN` links to the chapter's folder in
//!     the companion repository and a bullet's leading `folder` links to
//!     that folder inside it, so nobody adds the links by hand in Word.
//!   - [text](https://...) anywhere: a link. The text may be one `code` span.
//!   - A block whose every line starts "1. ", "2. ", ...: one
//!     "L1 - Numbered" paragraph per item. Word numbers them from the
//!     style, so the typed digits are dropped, and each block restarts at 1.
//!   - ![caption](file) on its own line (relative to chapterN/): the image
//!     in an "F0 - Figure [PACKT]" paragraph at natural size (pixels at
//!     96 DPI) up to the text column width, then the caption in
//!     "F0 - FigureCaption [PACKT]" (omitted if empty).
//!   - `<!-- errata: path -->` directly above a code fence: the snippet's
//!     code reference, a right-aligned line under the code box,
//!     "Code 3a · andygauge.github.io/riir/3a" (the short link in print, a
//!     link to the full companion-code URL in the ebook; see coderef.rs).
//!     No QR codes. The build runs the errata tool with --check first and
//!     refuses to build while any snippet lacks a chapter-scoped link.
//!   - `[@source-id]` after a sentence: the source's number in this
//!     chapter, `[n]`, linked to its URL. Numbers restart in every chapter.
//!     After the Summary, a "References" heading ("HS - Heading 1") lists
//!     the chapter's sources in number order, one "P0 - Paragraph" each:
//!     `[n] Author. Title. Published. ` then the URL in "CS - URL [PACKT]".
//!
//! A code block or quote keeps the sentence introducing it (one ending in
//! ":") on its page, a code block never splits, and a list keeps its
//! lead-in. Page size, margins, fonts, and shading all come from the
//! template; nothing here hardcodes geometry.
//!
//! File convention inside chapterN/: `{number}{optional-letter}-{slug}.md`,
//! files sharing a number are one heading in filename order, each starts
//! with a `# Section Target` block then `---`, the heading-opening file's
//! body starts with its own `# Title`, `0-preamble.md` has no title, and
//! the last file is `N-summary.md` (`# Summary`).
//!
//! Output: chapterN/NN-Chapter Title.docx, the two-digit chapter number,
//! a hyphen, and the title as printed, with the characters file systems
//! refuse taken out (see `chapter_file_name`).
//!
//! Every part of the template except the ones this build adds to
//! (document.xml, its relationships, numbering.xml, [Content_Types].xml)
//! is copied byte for byte.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use quick_xml::escape::escape;
use regex::Regex;
use sha1::{Digest, Sha1};

use crate::doc::Package;
use crate::image;

const ERRATA_ROOT: &str = "https://github.com/PacktPublishing/Rewrite-it-in-Rust_Andrew-Gauger";
const EMU_PER_INCH: f64 = 914400.0;
// Screenshots are captured on Windows at 96 DPI; a figure narrower than
// the text column prints at px / SCREEN_DPI inches.
const SCREEN_DPI: f64 = 96.0;
const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PIC_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const IMAGE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

static FILENAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+)([a-z]?)-.+\.md$").unwrap());
static CODE_FENCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```([a-zA-Z0-9_+-]*)\n(.*?)\n```").unwrap());
static TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[[^\]]+\]\(https?://[^)\s]+\)|\*\*[^*]+\*\*|\*[^*\s`][^*`]*\*|__[^_]+__|`[^`]+`").unwrap()
});
/// `[text](url)`: a link. The text may be one `code` span.
static LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[([^\]]+)\]\((https?://[^)\s]+)\)$").unwrap());
/// A Technical Requirements line naming the chapter's own folder.
static CHAPTER_FOLDER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`(chapter\d+)`").unwrap());
/// Any backtick-wrapped folder name anywhere in a Technical Requirements line.
static FOLDER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([A-Za-z0-9._\/-]+)`").unwrap());
static BLANK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\s*\n").unwrap());
static HEADING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)\A#\s+(.+?)\n(.*)\z").unwrap());
static QUOTE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^>\s?(.*)$").unwrap());
static NUMBERED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\.\s+(.+)$").unwrap());
static BULLET_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[-*]\s+(.+)$").unwrap());
static TIP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^>\s?\[!TIP\]\s*(.*)$").unwrap());
static WHOLE_CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^`([^`]+)`$").unwrap());
static IMAGE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^!\[([^\]]*)\]\(([^)]+)\)$").unwrap());
static ERRATA_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^<!--\s*errata:\s*(\S+)\s*-->$").unwrap());

pub struct Options {
    pub chapter_dir: PathBuf,
    pub title: String,
    pub number: Option<u32>,
    /// where the short code-reference links resolve, e.g. https://andygauge.github.io/riir/
    pub short_base: String,
    /// this chapter's citation numbers from book.db, by source id
    pub numbers: HashMap<String, u32>,
    /// this chapter's sources in number order, printed after the Summary
    pub references: Vec<crate::cite::Reference>,
    pub sources: HashSet<String>,
    /// each source's URL, for the citation links
    pub urls: HashMap<String, String>,
    /// build despite code lines wider than `CODE_WIDTH`
    pub allow_wide: bool,
}

/// Characters a Packt code block holds per line at 9.5 pt before it wraps
/// (measured by the layout pass on Word's render).
pub const CODE_WIDTH: usize = 70;
/// Body words on a full Packt page in this template (the chapter-editing
/// skill's budgeting figure).
const WORDS_PER_PAGE: usize = 270;
/// Code lines on a full page, roughly.
const CODE_LINES_PER_PAGE: usize = 40;

static BUDGET_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)budget[^.]*?about ([\d,]+) words").unwrap());

/// Prose words, code lines, and code lines too wide to print, for each
/// heading file; the budget from its Section Target, when it states one.
struct Fit {
    file: String,
    words: usize,
    budget: Option<usize>,
    code_lines: usize,
    wide: Vec<(usize, usize, String)>,
}

fn fit(path: &Path) -> Result<Fit, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (target, body, offset) = match raw.split_once("\n---\n") {
        Some((t, b)) if raw.trim_start().starts_with("# Section Target") => {
            (t.to_string(), b.to_string(), t.lines().count() + 1)
        }
        _ => (String::new(), raw.clone(), 0),
    };
    let budget = BUDGET_RE
        .captures(&target)
        .and_then(|c| c[1].replace(',', "").parse().ok());
    let (mut words, mut code_lines, mut wide) = (0, 0, Vec::new());
    let mut fenced = false;
    for (i, line) in body.lines().enumerate() {
        let n = offset + i + 1;
        if line.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            code_lines += 1;
            let w = line.chars().count();
            if w > CODE_WIDTH {
                wide.push((n, w, line.to_string()));
            }
            continue;
        }
        let quoted = line.trim_start_matches('>').trim();
        if let Some(c) = WHOLE_CODE_RE.captures(quoted)
            && line.starts_with('>')
        {
            let w = c[1].chars().count();
            if w > CODE_WIDTH {
                wide.push((n, w, c[1].to_string()));
            }
            continue;
        }
        if line.starts_with('#') || line.starts_with("<!--") || IMAGE_RE.is_match(line) {
            continue;
        }
        words += line
            .split_whitespace()
            .filter(|w| w.chars().any(char::is_alphanumeric))
            .count();
    }
    Ok(Fit {
        file: path.file_name().unwrap().to_string_lossy().into_owned(),
        words,
        budget,
        code_lines,
        wide,
    })
}

/// Print each heading file's words against its budget and the chapter's
/// rough page count; list every code line wider than a code block. Errors
/// when there are wide lines, unless `allow_wide`.
fn fit_report(files: &[PathBuf], allow_wide: bool) -> Result<(), String> {
    let fits: Vec<Fit> = files.iter().map(|f| fit(f)).collect::<Result<_, _>>()?;
    println!("\nFit (prose words against each Section Target's budget):");
    for f in &fits {
        let over = match f.budget {
            Some(b) if f.words > b => format!("  {} over", f.words - b),
            Some(_) => String::new(),
            None => "  no budget stated".into(),
        };
        let budget = f.budget.map_or("-".into(), |b| b.to_string());
        println!("  {:<48} {:>5} / {:>5}{over}", f.file, f.words, budget);
    }
    let words: usize = fits.iter().map(|f| f.words).sum();
    let code: usize = fits.iter().map(|f| f.code_lines).sum();
    println!(
        "  {} words and {} code lines: about {:.1} pages before figures",
        words,
        code,
        words as f64 / WORDS_PER_PAGE as f64 + code as f64 / CODE_LINES_PER_PAGE as f64
    );
    let wide: Vec<(&str, &(usize, usize, String))> = fits
        .iter()
        .flat_map(|f| f.wide.iter().map(move |w| (f.file.as_str(), w)))
        .collect();
    if wide.is_empty() {
        println!("  every code line fits {CODE_WIDTH} characters");
        return Ok(());
    }
    eprintln!("\nCode lines wider than {CODE_WIDTH} characters (they wrap in print):");
    for (file, (n, w, line)) in &wide {
        let shown: String = line.chars().take(60).collect();
        eprintln!("  {file}:{n}  {w} chars  {shown}");
    }
    if allow_wide {
        Ok(())
    } else {
        Err(format!(
            "Not building: {} code line(s) wider than {CODE_WIDTH} characters. Fit them, or pass --allow-wide.",
            wide.len()
        ))
    }
}

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

struct Para {
    /// a paragraph written whole (a code-reference line), not from the fields below
    raw: Option<String>,
    style: String,
    keep_next: bool,
    num_id: Option<u32>,
    runs: String,
    // what python-docx's paragraph.text would say, for the ":" lead-in rule
    text: String,
}

struct Media {
    partname: String,
    rid: String,
    bytes: Vec<u8>,
}

struct Builder {
    style_ids: HashMap<String, String>,
    paras: Vec<Para>,
    media: Vec<Media>,
    // sha1 of an image's bytes -> its relationship id, so a repeated image is stored once
    by_hash: HashMap<String, String>,
    next_rid: u32,
    next_docpr: u32,
    used_parts: Vec<String>,
    new_nums: Vec<u32>,
    next_num: u32,
    numbered_abstract: String,
    column_emu: i64,
    chapter_dir: PathBuf,
    numbers: HashMap<String, u32>,
    sources: HashSet<String>,
    urls: HashMap<String, String>,
    // (relationship id, URL) for each citation link
    links: Vec<(String, String)>,
    chapter: u32,
    short_base: String,
    code_refs: usize,
}

enum Block {
    Prose(String),
    Code(Vec<String>),
    Console(Vec<String>),
    Errata(String),
}

fn paragraphs(text: &str) -> Vec<String> {
    BLANK_RE
        .split(text)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

fn strip_scaffold(content: &str) -> &str {
    content
        .split_once("\n---\n")
        .map_or(content, |(_, body)| body)
        .trim()
}

fn errata_url(target: &str) -> String {
    if target.starts_with("http") {
        target.to_string()
    } else {
        format!("{ERRATA_ROOT}/blob/main/{}", target.trim_start_matches('/'))
    }
}

/// Every code snippet with an errata link in a chapter folder's Markdown,
/// in reading order: its lines, its link, and the file it's in. A docx chapter's QR codes come
/// from the Markdown it was written from.
pub fn errata_snippets(dir: &Path) -> Result<Vec<(Vec<String>, String, String)>, String> {
    let mut out = Vec::new();
    for path in crate::book::markdown_files(dir) {
        let raw = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let file = format!(
            "{}/{}",
            dir.file_name().unwrap().to_string_lossy(),
            path.file_name().unwrap().to_string_lossy()
        );
        for block in strip_scaffold(&raw).split("\n---\n") {
            let body = HEADING_RE
                .captures(block.trim())
                .map_or(block.to_string(), |c| c[2].to_string());
            let mut last: Option<Vec<String>> = None;
            for b in blocks(&body) {
                match b {
                    Block::Code(lines) => last = Some(lines),
                    Block::Errata(url) => {
                        if let Some(lines) = last.take() {
                            out.push((lines, url, file.clone()));
                        }
                    }
                    _ => last = None,
                }
            }
        }
    }
    Ok(out)
}

/// Prose, code, console, and errata blocks in order. An errata marker is
/// dropped from the prose and rides along right after the code it sat above.
fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut pos = 0;
    for m in CODE_FENCE_RE.captures_iter(text) {
        let whole = m.get(0).unwrap();
        let mut paras = paragraphs(&text[pos..whole.start()]);
        let marker = paras
            .last()
            .and_then(|p| ERRATA_RE.captures(p))
            .map(|c| c[1].to_string());
        if marker.is_some() {
            paras.pop();
        }
        out.extend(paras.into_iter().map(Block::Prose));
        let lines = m[2].split('\n').map(str::to_string).collect();
        out.push(if m[1].is_empty() {
            Block::Console(lines)
        } else {
            Block::Code(lines)
        });
        if let Some(target) = marker {
            out.push(Block::Errata(errata_url(&target)));
        }
        pos = whole.end();
    }
    out.extend(paragraphs(&text[pos..]).into_iter().map(Block::Prose));
    out
}

/// One run's text the way python-docx writes it: a tab is <w:tab/>, a
/// newline <w:br/>, and a w:t with edge whitespace is marked preserve.
fn run_content(text: &str) -> String {
    let mut out = String::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, out: &mut String| {
        if !buf.is_empty() {
            let space = if buf.trim().len() < buf.len() {
                " xml:space=\"preserve\""
            } else {
                ""
            };
            write!(out, "<w:t{space}>{}</w:t>", escape(buf.as_str())).unwrap();
            buf.clear();
        }
    };
    for c in text.chars() {
        match c {
            '\t' => {
                flush(&mut buf, &mut out);
                out.push_str("<w:tab/>");
            }
            '\n' | '\r' => {
                flush(&mut buf, &mut out);
                out.push_str("<w:br/>");
            }
            _ => buf.push(c),
        }
    }
    flush(&mut buf, &mut out);
    out
}

impl Builder {
    fn style(&self, name: &str) -> Result<String, String> {
        self.style_ids
            .get(name)
            .cloned()
            .ok_or_else(|| format!("template has no style {name:?}"))
    }

    fn push(&mut self, style: &str, runs: String, text: String) -> Result<usize, String> {
        let style = self.style(style)?;
        self.paras.push(Para {
            raw: None,
            style,
            keep_next: false,
            num_id: None,
            runs,
            text,
        });
        Ok(self.paras.len() - 1)
    }

    fn keep_last(&mut self) {
        if let Some(p) = self.paras.last_mut() {
            p.keep_next = true;
        }
    }

    fn last_is_lead_in(&self) -> bool {
        self.paras
            .last()
            .is_some_and(|p| p.text.trim_end().ends_with(':'))
    }

    fn plain(&mut self, style: &str, text: &str) -> Result<usize, String> {
        let runs = if text.is_empty() {
            String::new()
        } else {
            format!("<w:r>{}</w:r>", run_content(text))
        };
        self.push(style, runs, text.to_string())
    }

    /// The link for one `[@source-id]` marker: its number in this chapter and
    /// the relationship id of its URL (one per URL, however often cited).
    fn cite(&mut self, id: &str) -> Result<(u32, String), String> {
        let n = *self.numbers.get(id).ok_or_else(|| {
            if self.sources.contains(id) {
                format!("[@{id}] has no number in this chapter yet; run docx sync")
            } else {
                format!("[@{id}] names no source; add it with docx source add {id}")
            }
        })?;
        let url = self
            .urls
            .get(id)
            .filter(|u| !u.is_empty())
            .ok_or_else(|| {
                format!("[@{id}] has no URL to link to; docx source set {id} --url ...")
            })?
            .clone();
        if let Some((rid, _)) = self.links.iter().find(|(_, u)| *u == url) {
            return Ok((n, rid.clone()));
        }
        let rid = format!("rId{}", self.next_rid);
        self.next_rid += 1;
        self.links.push((rid.clone(), url));
        Ok((n, rid))
    }

    /// One entry of the chapter's References: `[n] Author. Title. Date. `
    /// then the URL as a link.
    fn reference(&mut self, r: &crate::cite::Reference) -> Result<usize, String> {
        let url_style = self.style("CS - URL [PACKT]")?;
        let mut runs = format!("<w:r>{}</w:r>", run_content(&r.lead()));
        if !r.url.is_empty() {
            let rid = self.url_rid(&r.url);
            write!(
                runs,
                "<w:hyperlink r:id=\"{rid}\" w:history=\"1\"><w:r><w:rPr><w:rStyle w:val=\"{url_style}\"/></w:rPr>{}</w:r></w:hyperlink>",
                run_content(&r.url)
            )
            .unwrap();
        }
        // left-aligned: P0 is justified, which spreads an entry that wraps
        // before its long URL across the line
        let style = self.style("P0 - Paragraph")?;
        self.paras.push(Para {
            raw: Some(format!(
                "<w:p><w:pPr><w:pStyle w:val=\"{style}\"/><w:jc w:val=\"left\"/></w:pPr>{runs}</w:p>"
            )),
            style,
            keep_next: false,
            num_id: None,
            runs: String::new(),
            text: r.text(),
        });
        Ok(self.paras.len() - 1)
    }

    /// The relationship id for a link to `url`, one per URL.
    fn url_rid(&mut self, url: &str) -> String {
        if let Some((rid, _)) = self.links.iter().find(|(_, u)| u == url) {
            return rid.clone();
        }
        let rid = format!("rId{}", self.next_rid);
        self.next_rid += 1;
        self.links.push((rid.clone(), url.to_string()));
        rid
    }

    /// A Technical Requirements line with the companion-code folders it
    /// names turned into links: `chapterN` to the chapter's folder, and a
    /// bullet's leading `folder` to that folder inside it. A folder the
    /// local companion checkout doesn't have is reported, still linked.
    fn link_folders(&self, line: &str, _bullet: bool) -> String {
        let chapter = format!("chapter{}", self.chapter);
        let tree = format!("{ERRATA_ROOT}/tree/main/{chapter}");
        let mut out = CHAPTER_FOLDER_RE
            .replace(line, |c: &regex::Captures| {
                if c[1] == chapter {
                    format!("[`{}`]({tree})", &c[1])
                } else {
                    c[0].to_string()
                }
            })
            .into_owned();
        out = FOLDER_RE
            .replace_all(&out, |c: &regex::Captures| {
                let folder = &c[1];
                if *folder == chapter {
                    return c[0].to_string();
                }
                let start = c.get(0).unwrap().start();
                if start > 0 && out.as_bytes()[start - 1] == b'[' {
                    return c[0].to_string();
                }
                let local = self
                    .chapter_dir
                    .parent()
                    .unwrap_or(std::path::Path::new("."))
                    .join("Rewrite-it-in-Rust_Andrew-Gauger")
                    .join(&chapter)
                    .join(folder);
                if !local.exists() {
                    eprintln!(
                        "warning: Technical Requirements names `{folder}`, which isn't in {}",
                        local.display()
                    );
                }
                format!("[`{folder}`]({tree}/{folder})")
            })
            .into_owned();
        out
    }

    /// Body text with **bold** and `code` runs, and each `[@source-id]`
    /// printed as its number, `[n]`, linked to the source.
    fn formatted(&mut self, style: &str, text: &str) -> Result<usize, String> {
        let (keyword, code) = (self.style("CS - Keyword")?, self.style("CS - InlineCode")?);
        let screen = self.style("CS - Screentext")?;
        let italic = self.style("CS - Italic")?;
        let mut pieces: Vec<(&str, Option<(u32, String)>)> = Vec::new();
        let mut pos = 0;
        for m in crate::cite::MARKER_RE.captures_iter(text) {
            let whole = m.get(0).unwrap();
            pieces.push((&text[pos..whole.start()], None));
            pieces.push(("", Some(self.cite(&m[1])?)));
            pos = whole.end();
        }
        pieces.push((&text[pos..], None));
        let link_style = if pieces.iter().any(|p| p.1.is_some()) {
            self.style("Hyperlink")?
        } else {
            String::new()
        };
        let url_style = if TOKEN_RE
            .find_iter(text)
            .any(|m| m.as_str().starts_with('['))
        {
            self.style("Hyperlink")?
        } else {
            String::new()
        };

        let mut runs = String::new();
        let mut plain = String::new();
        let mut run = |t: &str, rstyle: Option<&str>, runs: &mut String| {
            if t.is_empty() {
                return;
            }
            plain.push_str(t);
            match rstyle {
                Some(s) => write!(
                    runs,
                    "<w:r><w:rPr><w:rStyle w:val=\"{s}\"/></w:rPr>{}</w:r>",
                    run_content(t)
                )
                .unwrap(),
                None => write!(runs, "<w:r>{}</w:r>", run_content(t)).unwrap(),
            }
        };
        for (piece, link) in pieces {
            if let Some((n, rid)) = link {
                let mut inner = String::new();
                run(&format!("[{n}]"), Some(&link_style), &mut inner);
                write!(
                    runs,
                    "<w:hyperlink r:id=\"{rid}\" w:history=\"1\">{inner}</w:hyperlink>"
                )
                .unwrap();
                continue;
            }
            let mut pos = 0;
            for m in TOKEN_RE.find_iter(piece) {
                run(&piece[pos..m.start()], None, &mut runs);
                let tok = m.as_str();
                if let Some(l) = LINK_RE.captures(tok) {
                    let (label, url) = (l[1].to_string(), l[2].to_string());
                    let rid = self.url_rid(&url);
                    let mut inner = String::new();
                    match label.strip_prefix('`').and_then(|t| t.strip_suffix('`')) {
                        Some(code_text) => run(code_text, Some(&code), &mut inner),
                        None => run(&label, Some(&url_style), &mut inner),
                    }
                    write!(
                        runs,
                        "<w:hyperlink r:id=\"{rid}\" w:history=\"1\">{inner}</w:hyperlink>"
                    )
                    .unwrap();
                } else if tok.starts_with("__") {
                    run(&tok[2..tok.len() - 2], Some(&screen), &mut runs);
                } else if tok.starts_with("**") {
                    run(&tok[2..tok.len() - 2], Some(&keyword), &mut runs);
                } else if tok.starts_with('*') {
                    run(&tok[1..tok.len() - 1], Some(&italic), &mut runs);
                } else {
                    run(&tok[1..tok.len() - 1], Some(&code), &mut runs);
                }
                pos = m.end();
            }
            run(&piece[pos..], None, &mut runs);
        }
        self.push(style, runs, plain)
    }

    fn code_lines(&mut self, lines: &[String], style: &str) -> Result<(), String> {
        if self.last_is_lead_in() {
            self.keep_last();
        }
        for (i, line) in lines.iter().enumerate() {
            self.plain(style, line)?;
            if i + 1 < lines.len() {
                self.keep_last();
            }
        }
        Ok(())
    }

    fn part_name(&mut self, stem: &str, ext: &str) -> String {
        let n = (1..)
            .find(|n| {
                !self
                    .used_parts
                    .contains(&format!("word/media/{stem}{n}.{ext}"))
            })
            .unwrap();
        let name = format!("word/media/{stem}{n}.{ext}");
        self.used_parts.push(name.clone());
        name
    }

    fn relate(&mut self, bytes: Vec<u8>, stem: &str, ext: &str, dedupe: bool) -> String {
        let hash: String = Sha1::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if dedupe && let Some(rid) = self.by_hash.get(&hash) {
            return rid.clone();
        }
        let partname = self.part_name(stem, ext);
        let rid = format!("rId{}", self.next_rid);
        self.next_rid += 1;
        self.by_hash.insert(hash, rid.clone());
        self.media.push(Media {
            partname,
            rid: rid.clone(),
            bytes,
        });
        rid
    }

    /// The picture XML python-docx's add_picture writes, sized to `width`
    /// EMU with the height scaled from the image's own DPI.
    fn picture(&mut self, path: &Path, width: i64) -> Result<(String, i64, i64, String), String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let info = image::info(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let native_w = (info.px_w as f64 / info.dpi_x as f64 * EMU_PER_INCH) as i64;
        let native_h = (info.px_h as f64 / info.dpi_y as f64 * EMU_PER_INCH) as i64;
        let height = (native_h as f64 * (width as f64 / native_w as f64)).round_ties_even() as i64;
        let rid = self.relate(bytes, "image", info.ext, true);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let pic = format!(
            "<a:graphic xmlns:pic=\"{PIC_NS}\"><a:graphicData uri=\"{PIC_NS}\"><pic:pic><pic:nvPicPr><pic:cNvPr id=\"0\" name=\"{}\"/><pic:cNvPicPr/></pic:nvPicPr>\
             <pic:blipFill><a:blip r:embed=\"{rid}\"{{SVG}}<a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
             <pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{width}\" cy=\"{height}\"/></a:xfrm><a:prstGeom prst=\"rect\"/></pic:spPr></pic:pic></a:graphicData></a:graphic>",
            escape(name.as_str())
        );
        Ok((pic, width, height, rid))
    }

    fn inline_picture(&mut self, path: &Path, width: i64, style: &str) -> Result<(), String> {
        let (graphic, cx, cy, _) = self.picture(path, width)?;
        let graphic = graphic.replace("{SVG}", "/>");
        let id = self.next_docpr;
        self.next_docpr += 1;
        let runs = format!(
            "<w:r><w:drawing><wp:inline xmlns:a=\"{A_NS}\"><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:docPr id=\"{id}\" name=\"Picture {id}\"/>\
             <wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect=\"1\"/></wp:cNvGraphicFramePr>{graphic}</wp:inline></w:drawing></w:r>"
        );
        self.push(style, runs, String::new())?;
        Ok(())
    }

    fn figure(&mut self, alt: &str, src: &str) -> Result<(), String> {
        let path = self.chapter_dir.join(src);
        if !path.exists() {
            return Err(format!(
                "Figure not found: {}  (referenced as ![...]({src}))",
                path.display()
            ));
        }
        // like code, a figure stays on the page of the sentence introducing it
        if self.last_is_lead_in() {
            self.keep_last();
        }
        // Small images (a cropped dialog box) print at natural size instead
        // of being blown up to the column: pixels at screen DPI, not the
        // file's DPI metadata, which crop tools rewrite unpredictably.
        let info = image::info(&std::fs::read(&path).map_err(|e| e.to_string())?)?;
        let natural = (info.px_w as f64 / SCREEN_DPI * EMU_PER_INCH) as i64;
        self.inline_picture(&path, natural.min(self.column_emu), "F0 - Figure [PACKT]")?;
        if !alt.trim().is_empty() {
            // the caption never starts the page after its picture
            self.keep_last();
            self.formatted("F0 - FigureCaption [PACKT]", alt.trim())?;
        }
        Ok(())
    }

    /// The line under a linked snippet: "Code 3a · andygauge.github.io/riir/3a",
    /// the short link linked to the full companion-code URL (coderef.rs).
    fn code_ref(&mut self, url: &str) -> Result<(), String> {
        let label = crate::coderef::label(self.chapter, self.code_refs);
        self.code_refs += 1;
        let rid = match self.links.iter().find(|(_, u)| u == url) {
            Some((rid, _)) => rid.clone(),
            None => {
                let rid = format!("rId{}", self.next_rid);
                self.next_rid += 1;
                self.links.push((rid.clone(), url.to_string()));
                rid
            }
        };
        let styles = crate::coderef::Styles {
            paragraph: self.style("P0 - Paragraph")?,
            url: self.style("CS - URL [PACKT]")?,
        };
        let short = crate::coderef::printed(&self.short_base, &label);
        let bookmark = (
            self.code_refs.to_string(),
            format!("coderef{}", self.code_refs),
        );
        let xml = crate::coderef::paragraph_xml(
            &label,
            &short,
            &rid,
            (&bookmark.0, &bookmark.1),
            &styles,
            None,
        );
        self.paras.push(Para {
            raw: Some(xml),
            style: styles.paragraph,
            keep_next: false,
            num_id: None,
            runs: String::new(),
            text: format!("Code {label} · {short}"),
        });
        Ok(())
    }

    /// A list that counts from 1: a fresh w:num on the style's own
    /// abstract list with its start overridden, instead of continuing the
    /// last list's count.
    fn restart_numbering(&mut self, items: &[usize]) {
        let id = self.next_num;
        self.next_num += 1;
        self.new_nums.push(id);
        for &i in items {
            self.paras[i].num_id = Some(id);
        }
    }

    fn add_blocks(&mut self, text: &str) -> Result<(), String> {
        for block in blocks(text) {
            match block {
                Block::Code(lines) => self.code_lines(&lines, "C0 - CodeBlock")?,
                Block::Console(lines) => self.code_lines(&lines, "C0 - ConsoleBlock")?,
                Block::Errata(url) => {
                    // the reference stays on the page with the snippet's last line
                    self.keep_last();
                    self.code_ref(&url)?;
                }
                Block::Prose(content) => {
                    let lines: Vec<&str> = content
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .collect();
                    if lines.len() == 1 && lines[0].starts_with("# ") {
                        // a heading inside a file's body, e.g. "# Key Takeaways:"
                        // under "# Summary", the way Packt styled Chapter 3
                        self.plain("HS - Heading 1", lines[0][2..].trim())?;
                    } else if lines.iter().all(|l| IMAGE_RE.is_match(l)) {
                        for l in &lines {
                            let c = IMAGE_RE.captures(l).unwrap();
                            self.figure(&c[1], &c[2])?;
                        }
                    } else if TIP_RE.is_match(lines[0])
                        && lines.iter().all(|l| QUOTE_RE.is_match(l))
                    {
                        // A Packt tip box: "> [!TIP] Title", then "> " lines.
                        // "> - item" is a bullet, a line that is one `code`
                        // span is a code line, anything else is a paragraph.
                        let title = TIP_RE.captures(lines[0]).unwrap()[1].trim().to_string();
                        if !title.is_empty() {
                            self.formatted("BS - TipBox Normal [PACKT]", &format!("**{title}**"))?;
                        }
                        let requirements = title.eq_ignore_ascii_case("Technical Requirements");
                        for l in &lines[1..] {
                            let inner = QUOTE_RE.captures(l).unwrap()[1].trim().to_string();
                            if inner.is_empty() {
                                continue;
                            }
                            if let Some(c) = BULLET_RE.captures(&inner) {
                                let item = if requirements {
                                    self.link_folders(&c[1], true)
                                } else {
                                    c[1].to_string()
                                };
                                self.formatted("BS - TipBox BulletList [PACKT]", &item)?;
                            } else if let Some(c) = WHOLE_CODE_RE.captures(&inner) {
                                self.formatted("BS - TipBox Code [PACKT]", &c[1])?;
                            } else if requirements {
                                let linked = self.link_folders(&inner, false);
                                self.formatted("BS - TipBox Normal [PACKT]", &linked)?;
                            } else {
                                self.formatted("BS - TipBox Normal [PACKT]", &inner)?;
                            }
                        }
                    } else if lines.iter().all(|l| QUOTE_RE.is_match(l)) {
                        let quoted: Vec<String> = lines
                            .iter()
                            .map(|l| QUOTE_RE.captures(l).unwrap()[1].trim().to_string())
                            .collect();
                        // like code, a quote stays on the page of the sentence introducing it
                        if self.last_is_lead_in() {
                            self.keep_last();
                        }
                        self.formatted("QS - Quote [PACKT]", quoted.join(" ").trim())?;
                    } else if lines.iter().all(|l| NUMBERED_RE.is_match(l)) {
                        // keep the lead-in ("Key Takeaways:") on the same page as its list
                        self.keep_last();
                        let mut items = Vec::new();
                        for l in &lines {
                            items.push(self.formatted(
                                "L1 - Numbered",
                                &NUMBERED_RE.captures(l).unwrap()[1],
                            )?);
                        }
                        self.restart_numbering(&items);
                    } else if lines.iter().all(|l| BULLET_RE.is_match(l)) {
                        // "This chapter covers the following:" stays with its list
                        self.keep_last();
                        for l in &lines {
                            self.formatted("L1 - Bullet", &BULLET_RE.captures(l).unwrap()[1])?;
                        }
                    } else {
                        self.formatted("P0 - Paragraph", &content)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn render_chapter(&mut self) -> Result<(), String> {
        let mut files: Vec<(u32, String, PathBuf)> = std::fs::read_dir(&self.chapter_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter_map(|p| {
                let name = p.file_name()?.to_str()?.to_string();
                let c = FILENAME_RE.captures(&name)?;
                Some((c[1].parse().ok()?, c[2].to_string(), p))
            })
            .collect();
        files.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        if files.is_empty() {
            return Err(format!(
                "No numbered .md files found in {} (expected e.g. 1-slug.md)",
                self.chapter_dir.display()
            ));
        }
        for (_, _, path) in files {
            let raw =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let content = strip_scaffold(&raw);
            for block in content
                .split("\n---\n")
                .map(str::trim)
                .filter(|b| !b.is_empty())
            {
                let body = match HEADING_RE.captures(block) {
                    Some(c) => {
                        self.plain("HS - Heading 1", c[1].trim())?;
                        c.get(2).unwrap().as_str().to_string()
                    }
                    // continuation file/block: its body joins the heading before it
                    None => block.to_string(),
                };
                self.add_blocks(&body)?;
            }
        }
        Ok(())
    }

    fn document_xml(&self, template_doc: &str) -> Result<String, String> {
        let open = template_doc
            .find("<w:body>")
            .ok_or("template has no <w:body>")?
            + "<w:body>".len();
        let close = template_doc
            .rfind("</w:body>")
            .ok_or("template has no </w:body>")?;
        let mut out = String::with_capacity(template_doc.len() + self.paras.len() * 200);
        out.push_str(&template_doc[..open]);
        for p in &self.paras {
            if let Some(raw) = &p.raw {
                out.push_str(raw);
                continue;
            }
            write!(out, "<w:p><w:pPr><w:pStyle w:val=\"{}\"/>", p.style).unwrap();
            if p.keep_next {
                out.push_str("<w:keepNext/>");
            }
            if let Some(n) = p.num_id {
                write!(
                    out,
                    "<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"{n}\"/></w:numPr>"
                )
                .unwrap();
            }
            write!(out, "</w:pPr>{}</w:p>", p.runs).unwrap();
        }
        // the template's own section properties close the body
        out.push_str(&template_doc[open..close]);
        out.push_str(&template_doc[close..]);
        Ok(out)
    }
}

fn insert_before(xml: &str, marker: &str, insert: &str) -> Result<String, String> {
    let at = xml
        .rfind(marker)
        .ok_or_else(|| format!("no {marker} to insert before"))?;
    Ok(format!("{}{insert}{}", &xml[..at], &xml[at..]))
}

/// The chapter number in a folder name: `chapter12` is 12.
pub fn chapter_number(dir: &Path) -> Result<u32, String> {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    Regex::new(r"\d+")
        .unwrap()
        .find(&dir.file_name().unwrap_or_default().to_string_lossy())
        .and_then(|m| m.as_str().parse().ok())
        .ok_or_else(|| "Could not infer chapter number from folder name; pass --number".to_string())
}

pub fn build(opts: &Options) -> Result<(), String> {
    let chapter_dir = std::fs::canonicalize(&opts.chapter_dir)
        .map_err(|e| format!("Not a directory: {}: {e}", opts.chapter_dir.display()))?;
    let number = match opts.number {
        Some(n) => n,
        None => chapter_number(&chapter_dir)?,
    };

    let errata = crate_dir().join("../errata/Cargo.toml");
    let check = Command::new("cargo")
        .args(["run", "--quiet", "--release", "--manifest-path"])
        .arg(&errata)
        .arg("--")
        .arg(&chapter_dir)
        .arg("--check")
        .status()
        .map_err(|e| format!("running the errata check: {e}"))?;
    if !check.success() {
        return Err(format!(
            "Not building: snippets are missing chapter-scoped errata links (listed above).\n\
             Add the markers, then run: cargo run --release --manifest-path scripts/errata/Cargo.toml -- {}",
            opts.chapter_dir.display()
        ));
    }

    fit_report(&crate::book::markdown_files(&chapter_dir), opts.allow_wide)?;

    let template_path = crate_dir().join("../packt-template.docx");
    let template = Package::open(&template_path)?;
    let text = |name: &str| -> Result<String, String> {
        template
            .bytes(name)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .ok_or_else(|| format!("template has no {name}"))
    };

    // style display name -> id, and the numbering the "L1 - Numbered" style points at
    let styles = template
        .xml("word/styles.xml")?
        .ok_or("template has no styles")?;
    let mut style_ids = HashMap::new();
    let mut numbered_num = None;
    for s in styles.children().filter(|s| s.name == "w:style") {
        if let (Some(id), Some(name)) = (
            s.attr("w:styleId"),
            s.path("w:name").and_then(|n| n.attr("w:val")),
        ) {
            style_ids.insert(name.to_string(), id.to_string());
            if name == "L1 - Numbered" {
                numbered_num = s
                    .path("w:pPr/w:numPr/w:numId")
                    .and_then(|n| n.attr("w:val"))
                    .map(str::to_string);
            }
        }
    }
    let numbered_num = numbered_num.ok_or("\"L1 - Numbered\" has no numbering")?;
    let numbering = template
        .xml("word/numbering.xml")?
        .ok_or("template has no numbering")?;
    let nums: Vec<_> = numbering.children().filter(|n| n.name == "w:num").collect();
    let numbered_abstract = nums
        .iter()
        .find(|n| n.attr("w:numId") == Some(numbered_num.as_str()))
        .and_then(|n| n.path("w:abstractNumId"))
        .and_then(|a| a.attr("w:val"))
        .ok_or("no w:num for the numbered list style")?
        .to_string();
    let next_num = nums
        .iter()
        .filter_map(|n| n.attr("w:numId")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;

    // the text column: page width minus margins, from the template's own section
    let doc = template
        .xml("word/document.xml")?
        .ok_or("template has no document")?;
    let sect = doc
        .path("w:body/w:sectPr")
        .ok_or("template has no section properties")?;
    let twips = |el: Option<&crate::xml::El>, attr: &str| {
        el.and_then(|e| e.attr(attr))
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
    };
    let column_twips = twips(sect.child("w:pgSz"), "w:w")
        - twips(sect.child("w:pgMar"), "w:left")
        - twips(sect.child("w:pgMar"), "w:right");
    let column_emu = if column_twips > 0 {
        column_twips * 635
    } else {
        (5.5 * EMU_PER_INCH) as i64
    };

    let rels = text("word/_rels/document.xml.rels")?;
    let next_rid = Regex::new(r#"Id="rId(\d+)""#)
        .unwrap()
        .captures_iter(&rels)
        .filter_map(|c| c[1].parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;

    let mut b = Builder {
        style_ids,
        paras: Vec::new(),
        media: Vec::new(),
        by_hash: HashMap::new(),
        next_rid,
        next_docpr: 1,
        used_parts: template
            .names()
            .filter(|n| n.starts_with("word/media/"))
            .map(str::to_string)
            .collect(),
        new_nums: Vec::new(),
        next_num,
        numbered_abstract,
        column_emu,
        chapter_dir: chapter_dir.clone(),
        numbers: opts.numbers.clone(),
        sources: opts.sources.clone(),
        urls: opts.urls.clone(),
        links: Vec::new(),
        chapter: number,
        short_base: opts.short_base.clone(),
        code_refs: 0,
    };
    b.plain("HS - ChapterNumber", &number.to_string())?;
    b.plain("HS - ChapterTitle", &opts.title)?;
    b.render_chapter()?;
    // the chapter's sources, after the Summary
    if !opts.references.is_empty() {
        b.plain("HS - Heading 1", crate::cite::REFERENCES)?;
        b.keep_last();
        for r in &opts.references {
            b.reference(r)?;
        }
    }

    let document = b.document_xml(&text("word/document.xml")?)?;
    let mut rels = rels;
    for m in &b.media {
        let target = m.partname.trim_start_matches("word/");
        rels = insert_before(
            &rels,
            "</Relationships>",
            &format!(
                "<Relationship Id=\"{}\" Type=\"{IMAGE_REL}\" Target=\"{target}\"/>",
                m.rid
            ),
        )?;
    }
    for (rid, url) in &b.links {
        let mut target = String::new();
        crate::xml::El::new("x", &[("Target", url.as_str())]).write(&mut target);
        let target = target.trim_start_matches("<x ").trim_end_matches("/>");
        rels = insert_before(
            &rels,
            "</Relationships>",
            &format!(
                "<Relationship Id=\"{rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" {target} TargetMode=\"External\"/>"
            ),
        )?;
    }
    let mut numbering = text("word/numbering.xml")?;
    let new_nums: String = b
        .new_nums
        .iter()
        .map(|id| {
            format!(
                "<w:num w:numId=\"{id}\"><w:abstractNumId w:val=\"{}\"/><w:lvlOverride w:ilvl=\"0\"><w:startOverride w:val=\"1\"/></w:lvlOverride></w:num>",
                b.numbered_abstract
            )
        })
        .collect();
    // w:num elements come before numIdMacAtCleanup in the schema
    numbering = match numbering.contains("<w:numIdMacAtCleanup") {
        true => insert_before(&numbering, "<w:numIdMacAtCleanup", &new_nums)?,
        false => insert_before(&numbering, "</w:numbering>", &new_nums)?,
    };
    let mut types = text("[Content_Types].xml")?;
    for m in &b.media {
        let ext = m.partname.rsplit('.').next().unwrap();
        match ext {
            "svg" => {
                types = insert_before(
                    &types,
                    "</Types>",
                    &format!(
                        "<Override PartName=\"/{}\" ContentType=\"image/svg+xml\"/>",
                        m.partname
                    ),
                )?;
            }
            _ if !types.contains(&format!("Extension=\"{ext}\"")) => {
                let ct = if ext == "png" {
                    "image/png"
                } else {
                    "image/jpeg"
                };
                types = insert_before(
                    &types,
                    "</Types>",
                    &format!("<Default Extension=\"{ext}\" ContentType=\"{ct}\"/>"),
                )?;
            }
            _ => {}
        }
    }

    let file_name = chapter_file_name(number, &opts.title);
    let out_path = chapter_dir.join(&file_name);
    for other in earlier_builds(&chapter_dir, number, &file_name) {
        println!(
            "Note: {} also holds an earlier build of this chapter, {other} (left in place)",
            chapter_dir.display()
        );
    }
    let replaced: HashMap<&str, Vec<u8>> = HashMap::from([
        ("word/document.xml", document.into_bytes()),
        ("word/_rels/document.xml.rels", rels.into_bytes()),
        ("word/numbering.xml", numbering.into_bytes()),
        ("[Content_Types].xml", types.into_bytes()),
    ]);
    let file =
        std::fs::File::create(&out_path).map_err(|e| format!("{}: {e}", out_path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let deflate = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    // [Content_Types].xml first, the way Word and python-docx both write it
    let mut names: Vec<&str> = template.names().collect();
    names.sort_by_key(|n| (*n != "[Content_Types].xml", template.order(n)));
    for name in names {
        let bytes = replaced
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_else(|| template.bytes(name).unwrap());
        zip.start_file(name, deflate).map_err(|e| e.to_string())?;
        zip.write_all(bytes).map_err(|e| e.to_string())?;
    }
    for m in &b.media {
        zip.start_file(m.partname.as_str(), deflate)
            .map_err(|e| e.to_string())?;
        zip.write_all(&m.bytes).map_err(|e| e.to_string())?;
    }
    zip.finish().map_err(|e| e.to_string())?;

    println!("Wrote: {}", out_path.display());
    println!("Paragraph count: {}", b.paras.len());
    Ok(())
}

/// The chapter docx's file name: `NN-Chapter Title.docx`. The characters
/// macOS, Windows, and SharePoint refuse in a file name are taken out:
/// `: ` becomes ` - `, any other `\ / : * ? " < > |` is dropped, runs of
/// spaces collapse to one, and trailing dots and spaces are trimmed.
pub fn chapter_file_name(number: u32, title: &str) -> String {
    let title = title.replace(": ", " - ");
    let kept: String = title
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let collapsed = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_end_matches(['.', ' ']);
    format!("{number:02}-{trimmed}.docx")
}

/// Other docx files in the chapter folder named the way a build names this
/// chapter, now or under the old `B40915_NN.docx` name, apart from `current`.
fn earlier_builds(chapter_dir: &Path, number: u32, current: &str) -> Vec<String> {
    let old = format!("B40915_{number:02}.docx");
    let prefix = format!("{number:02}-");
    let mut found: Vec<String> = std::fs::read_dir(chapter_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n != current && !n.starts_with("~$"))
        .filter(|n| *n == old || (n.starts_with(&prefix) && n.ends_with(".docx")))
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::chapter_file_name;

    #[test]
    fn plain_title() {
        assert_eq!(
            chapter_file_name(5, "Painting the Heatmap"),
            "05-Painting the Heatmap.docx"
        );
    }

    #[test]
    fn illegal_characters_removed() {
        assert_eq!(
            chapter_file_name(6, "Access: Test/Title?"),
            "06-Access - TestTitle.docx"
        );
        assert_eq!(
            chapter_file_name(12, "Concurrency  Without   Locking"),
            "12-Concurrency Without Locking.docx"
        );
        assert_eq!(
            chapter_file_name(7, "Why: <Rust> | \"Now\"*. "),
            "07-Why - Rust Now.docx"
        );
    }
}
