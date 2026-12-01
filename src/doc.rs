//! A chapter docx read for review: every paragraph's text with tracked
//! changes accepted and rejected, the pending revisions in it, and the
//! comment threads anchored to it.
//!
//! Paragraph numbers (`¶N`) count every body paragraph that has text on
//! either side of its tracked changes, headings and code lines included,
//! in document order. `docx text` prints the same numbers, so a reference
//! to ¶N in a review report points at the same paragraph there.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use serde::Serialize;

use crate::xml::{self, El, Node};

pub struct Package {
    parts: HashMap<String, Vec<u8>>,
    order: Vec<String>,
}

impl Package {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut parts = HashMap::new();
        let mut order = Vec::new();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            let name = entry.name().map_err(|e| e.to_string())?.into_owned();
            order.push(name.clone());
            parts.insert(name, bytes);
        }
        Ok(Package { parts, order })
    }

    pub fn xml(&self, name: &str) -> Result<Option<El>, String> {
        match self.parts.get(name) {
            None => Ok(None),
            Some(bytes) => xml::parse(&String::from_utf8_lossy(bytes))
                .map(Some)
                .map_err(|e| format!("{name}: {e}")),
        }
    }

    pub fn bytes(&self, name: &str) -> Option<&[u8]> {
        self.parts.get(name).map(Vec::as_slice)
    }

    /// The package with `replaced` parts swapped in and `added` ones
    /// appended, every other part copied unchanged, in the original order.
    pub fn write(
        &self,
        out: &Path,
        replaced: &HashMap<&str, Vec<u8>>,
        added: &[(String, Vec<u8>)],
    ) -> Result<(), String> {
        use std::io::Write;
        let file = std::fs::File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
        let mut zip = zip::ZipWriter::new(file);
        let deflate = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for name in &self.order {
            let bytes = replaced.get(name.as_str()).unwrap_or(&self.parts[name]);
            zip.start_file(name.as_str(), deflate)
                .map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())?;
        }
        for (name, bytes) in added {
            zip.start_file(name.as_str(), deflate)
                .map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Part names in the order the zip stores them.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(String::as_str)
    }

    pub fn order(&self, name: &str) -> usize {
        self.order
            .iter()
            .position(|n| n == name)
            .unwrap_or(usize::MAX)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Same,
    Inserted,
    Deleted,
}

#[derive(Debug, Clone, Serialize)]
pub struct Author {
    pub name: String,
    pub date: String,
}

/// One pending change, coalesced the way Word's review pane shows it:
/// adjacent pieces by the same author merge, and a deletion next to an
/// insertion by the same author is one replacement.
#[derive(Debug, Clone, Serialize)]
pub struct Change {
    pub para: usize,
    pub kind: &'static str,
    pub author: String,
    pub date: String,
    /// text that is there after accepting (insert/replace/format/move-to)
    #[serde(skip_serializing_if = "String::is_empty")]
    pub new: String,
    /// text that is there before accepting (delete/replace/move-from)
    #[serde(skip_serializing_if = "String::is_empty")]
    pub old: String,
    /// for formatting changes: which properties changed
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Paragraph {
    pub n: usize,
    pub style: String,
    #[serde(skip)]
    pub style_id: String,
    pub accepted: String,
    pub original: String,
    /// accepted text with inline code left out, for prose checks
    #[serde(skip)]
    pub prose: String,
    #[serde(skip)]
    pub has_image: bool,
    /// position among all body paragraphs, empty ones included (see `paragraph_paths`)
    #[serde(skip)]
    pub index: usize,
    /// citation bookmarks (`cite1_web_dev_inp`) and the character offset in
    /// `accepted` where each starts
    #[serde(skip)]
    pub cites: Vec<(String, usize)>,
    /// for a code-reference line, the full URL its short link points at
    #[serde(skip)]
    pub code_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub date: String,
    pub text: String,
    pub resolved: bool,
    pub para: Option<usize>,
    pub anchor: String,
    pub replies: Vec<Comment>,
}

pub struct Chapter {
    pub paragraphs: Vec<Paragraph>,
    pub changes: Vec<Change>,
    pub comments: Vec<Comment>,
    /// formatting revisions that change no property we can name (rsid-only)
    pub silent_format_changes: usize,
}

// A run of text on one side of a revision, inside one paragraph.
struct Seg {
    side: Side,
    by: Option<Author>,
    moved: bool,
    text: String,
}

struct FormatChange {
    by: Author,
    detail: String,
    text: String,
    // character offsets into the paragraph's segments, to merge only runs that touch
    start: usize,
    end: usize,
}

#[derive(Default)]
struct ParaScan {
    segs: Vec<Seg>,
    formats: Vec<FormatChange>,
    mark: Option<(Side, Author)>,
    style_change: Option<(Author, String)>,
    has_image: bool,
    // accepted text without inline-code runs, for prose checks
    prose: String,
    cites: Vec<(String, usize)>,
}

struct Walk<'a> {
    open_comments: HashSet<String>,
    anchors: HashMap<String, (String, String)>,
    comment_para: HashMap<String, usize>,
    para_no: usize,
    styles: &'a HashMap<String, String>,
    in_code_run: bool,
}

fn author(el: &El) -> Author {
    Author {
        name: el.attr("w:author").unwrap_or("Unknown").to_string(),
        date: el.attr("w:date").unwrap_or("").to_string(),
    }
}

pub fn style_of(p: &El) -> String {
    p.path("w:pPr/w:pStyle")
        .and_then(|s| s.attr("w:val"))
        .unwrap_or("-")
        .to_string()
}

/// Property summary of an rPr/pPr: each child as `tag` or `tag=val`,
/// skipping the revision record itself and identifiers that only track
/// editing sessions.
fn props(el: Option<&El>, skip: &[&str]) -> Vec<String> {
    let Some(el) = el else { return vec![] };
    let mut out: Vec<String> = el
        .children()
        .filter(|c| !skip.contains(&c.name.as_str()))
        .map(|c| {
            let tag = c.name.trim_start_matches("w:");
            match c.attr("w:val") {
                Some(v) => format!("{tag}={v}"),
                None => tag.to_string(),
            }
        })
        .collect();
    out.sort();
    out
}

fn prop_diff(old: &[String], new: &[String]) -> String {
    let removed: Vec<_> = old
        .iter()
        .filter(|p| !new.contains(p))
        .map(|p| format!("-{p}"))
        .collect();
    let added: Vec<_> = new
        .iter()
        .filter(|p| !old.contains(p))
        .map(|p| format!("+{p}"))
        .collect();
    [removed, added].concat().join(" ")
}

impl Walk<'_> {
    fn style_name(&self, id: &str) -> String {
        self.styles
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    }

    fn scan_para(&mut self, p: &El) -> ParaScan {
        let mut scan = ParaScan::default();
        if let Some(ppr) = p.child("w:pPr") {
            if let Some(rpr) = ppr.child("w:rPr") {
                if let Some(m) = rpr.child("w:ins") {
                    scan.mark = Some((Side::Inserted, author(m)));
                } else if let Some(m) = rpr.child("w:del") {
                    scan.mark = Some((Side::Deleted, author(m)));
                }
            }
            if let Some(change) = ppr.child("w:pPrChange") {
                let skip = ["w:pPrChange", "w:rPr", "w:sectPr"];
                let detail = prop_diff(
                    &props(change.child("w:pPr"), &skip),
                    &props(Some(ppr), &skip),
                );
                let detail = detail
                    .split(' ')
                    .map(|d| match d.split_once("pStyle=") {
                        Some((sign, id)) => format!("{sign}style \"{}\"", self.style_name(id)),
                        None => d.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                if !detail.trim().is_empty() {
                    scan.style_change = Some((author(change), detail));
                }
            }
        }
        for kid in &p.kids {
            if let Node::El(e) = kid
                && e.name != "w:pPr"
            {
                self.content(e, None, false, &mut scan);
            }
        }
        scan
    }

    fn content(&mut self, el: &El, rev: Option<(Side, &Author)>, moved: bool, scan: &mut ParaScan) {
        let side = rev.map_or(Side::Same, |r| r.0);
        match el.name.as_str() {
            // a nested paragraph (text box) is walked as its own paragraph
            "w:p" => {}
            "w:ins" | "w:moveTo" | "w:del" | "w:moveFrom" => {
                let side = if matches!(el.name.as_str(), "w:ins" | "w:moveTo") {
                    Side::Inserted
                } else {
                    Side::Deleted
                };
                let by = author(el);
                let moved = el.name.starts_with("w:move");
                for k in el.children() {
                    self.content(k, Some((side, &by)), moved, scan);
                }
            }
            "w:r" => {
                let was = self.in_code_run;
                self.in_code_run = el
                    .path("w:rPr/w:rStyle")
                    .and_then(|s| s.attr("w:val"))
                    .is_some_and(|v| v.starts_with("CS-InlineCode"));
                self.run(el, rev, moved, scan);
                self.in_code_run = was;
            }
            "w:t" => self.text(&el.inner_text(), side, rev, moved, scan),
            "w:delText" => self.text(&el.inner_text(), Side::Deleted, rev, moved, scan),
            "w:tab" => self.text("\t", side, rev, moved, scan),
            "w:br" | "w:cr" => self.text("\n", side, rev, moved, scan),
            "w:noBreakHyphen" => self.text("\u{2011}", side, rev, moved, scan),
            "w:commentRangeStart" => {
                if let Some(id) = el.attr("w:id") {
                    self.open_comments.insert(id.to_string());
                    self.anchors.entry(id.to_string()).or_default();
                    self.comment_para
                        .entry(id.to_string())
                        .or_insert(self.para_no + 1);
                }
            }
            "w:bookmarkStart" => {
                if let Some(name) = el.attr("w:name").filter(|n| is_cite_bookmark(n)) {
                    let at = scan
                        .segs
                        .iter()
                        .filter(|s| s.side != Side::Deleted)
                        .map(|s| s.text.chars().filter(|&c| c != OBJECT).count())
                        .sum();
                    scan.cites.push((name.to_string(), at));
                }
            }
            "w:commentRangeEnd" => {
                if let Some(id) = el.attr("w:id") {
                    self.open_comments.remove(id);
                }
            }
            "w:commentReference" => {
                if let Some(id) = el.attr("w:id") {
                    self.comment_para
                        .entry(id.to_string())
                        .or_insert(self.para_no + 1);
                }
            }
            "w:drawing" | "w:pict" | "w:object" => {
                scan.has_image = true;
                self.text(&OBJECT.to_string(), side, rev, moved, scan);
            }
            // field codes and properties carry no visible text
            "w:instrText" | "w:delInstrText" | "w:rPr" => {}
            // Word writes a text box twice; the Choice copy is the one shown
            "mc:AlternateContent" => {
                if let Some(choice) = el.child("mc:Choice") {
                    self.content(choice, rev, moved, scan);
                }
            }
            _ => {
                for k in el.children() {
                    self.content(k, rev, moved, scan);
                }
            }
        }
    }

    fn run(&mut self, el: &El, rev: Option<(Side, &Author)>, moved: bool, scan: &mut ParaScan) {
        let Some(change) = el.path("w:rPr/w:rPrChange") else {
            for k in el.children() {
                self.content(k, rev, moved, scan);
            }
            return;
        };
        let skip = ["w:rPrChange", "w:rsid", "w:lang", "w:noProof"];
        let detail = prop_diff(
            &props(change.child("w:rPr"), &skip),
            &props(el.child("w:rPr"), &skip),
        );
        let detail = detail
            .split(' ')
            .map(|d| match d.split_once("rStyle=") {
                Some((sign, id)) => format!("{sign}style \"{}\"", self.style_name(id)),
                None => d.to_string(),
            })
            .collect::<Vec<_>>()
            .join(" ");
        let start = seg_len(scan);
        for k in el.children() {
            self.content(k, rev, moved, scan);
        }
        let end = seg_len(scan);
        scan.formats.push(FormatChange {
            by: author(change),
            detail,
            text: run_text(el),
            start,
            end,
        });
    }

    fn text(
        &mut self,
        text: &str,
        side: Side,
        rev: Option<(Side, &Author)>,
        moved: bool,
        scan: &mut ParaScan,
    ) {
        for id in &self.open_comments {
            let (acc, orig) = self.anchors.entry(id.clone()).or_default();
            if side != Side::Deleted {
                acc.push_str(text);
            }
            if side != Side::Inserted {
                orig.push_str(text);
            }
        }
        if side != Side::Deleted && !self.in_code_run {
            scan.prose.push_str(text);
        }
        let by = rev.map(|(_, a)| a.clone());
        if let Some(last) = scan.segs.last_mut() {
            let same_author = last.by.as_ref().map(|a| &a.name) == by.as_ref().map(|a| &a.name);
            if last.side == side && same_author && last.moved == moved {
                last.text.push_str(text);
                return;
            }
        }
        scan.segs.push(Seg {
            side,
            by,
            moved,
            text: text.to_string(),
        });
    }
}

/// `cite<k>_<source id>` with `-` and `.` in the id written as `_`: a
/// citation marker the docx tool inserted. Word bookmark names allow only
/// letters, digits, and underscores.
pub fn is_cite_bookmark(name: &str) -> bool {
    name.strip_prefix("cite")
        .and_then(|r| r.split_once('_'))
        .is_some_and(|(k, id)| {
            !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()) && !id.is_empty()
        })
}

/// Stands in for a picture inside paragraph text; never printed as is.
pub const OBJECT: char = '\u{fffc}';

fn strip_objects(s: &str) -> String {
    s.chars().filter(|&c| c != OBJECT).collect()
}

fn seg_len(scan: &ParaScan) -> usize {
    scan.segs.iter().map(|s| s.text.chars().count()).sum()
}

fn shown(s: &str) -> String {
    s.replace(OBJECT, "[image]")
}

fn run_text(r: &El) -> String {
    let mut s = String::new();
    for e in r.descendants() {
        match e.name.as_str() {
            "w:t" | "w:delText" => s.push_str(&e.inner_text()),
            "w:tab" => s.push('\t'),
            "w:drawing" | "w:pict" | "w:object" => s.push(OBJECT),
            _ => {}
        }
    }
    s
}

/// Body paragraphs in document order, text boxes after their host.
fn paragraphs_in(body: &El) -> Vec<&El> {
    body.find_all("w:p")
        .into_iter()
        // skip the Fallback copy of a text box
        .filter(|p| !ancestors_contain(body, p, "mc:Fallback"))
        .collect()
}

fn ancestors_contain(root: &El, target: &El, name: &str) -> bool {
    fn walk(el: &El, target: *const El, name: &str, inside: bool) -> Option<bool> {
        if std::ptr::eq(el, target) {
            return Some(inside);
        }
        let inside = inside || el.name == name;
        el.children().find_map(|k| walk(k, target, name, inside))
    }
    walk(root, target, name, false).unwrap_or(false)
}

const CONTEXT: usize = 40;

fn tail(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    let start = chars.len().saturating_sub(n);
    let mut t: String = chars[start..].iter().collect();
    if start > 0 {
        t.insert(0, '…');
    }
    t
}

fn head(s: &str, n: usize) -> String {
    let mut t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        t.push('…');
    }
    t
}

fn coalesce(n: usize, segs: &[Seg]) -> Vec<Change> {
    let mut changes = Vec::new();
    let mut i = 0;
    // text before position i on the accepted side, for context
    let accepted_upto = |upto: usize| -> String {
        segs[..upto]
            .iter()
            .filter(|s| s.side != Side::Deleted)
            .map(|s| s.text.as_str())
            .collect()
    };
    let accepted_from = |from: usize| -> String {
        segs[from..]
            .iter()
            .filter(|s| s.side != Side::Deleted)
            .map(|s| s.text.as_str())
            .collect()
    };
    while i < segs.len() {
        let s = &segs[i];
        if s.side == Side::Same {
            i += 1;
            continue;
        }
        let by = s.by.clone().unwrap_or(Author {
            name: "Unknown".into(),
            date: String::new(),
        });
        // a deletion and an insertion side by side, same author: one replacement
        let pair = segs.get(i + 1).filter(|t| {
            t.side != Side::Same
                && t.side != s.side
                && t.by.as_ref().map(|a| &a.name) == Some(&by.name)
                && !t.moved
                && !s.moved
        });
        let (old, new, kind, end) = match (s.side, pair) {
            (Side::Deleted, Some(t)) => (s.text.clone(), t.text.clone(), "replace", i + 2),
            (Side::Inserted, Some(t)) => (t.text.clone(), s.text.clone(), "replace", i + 2),
            (Side::Deleted, None) => (
                s.text.clone(),
                String::new(),
                if s.moved { "moved-from" } else { "delete" },
                i + 1,
            ),
            (_, None) => (
                String::new(),
                s.text.clone(),
                if s.moved { "moved-to" } else { "insert" },
                i + 1,
            ),
            _ => unreachable!(),
        };
        if (old.is_empty() && new.is_empty()) || old == new {
            i = end;
            continue;
        }
        changes.push(Change {
            para: n,
            kind,
            author: by.name,
            date: by.date,
            new: shown(&new),
            old: shown(&old),
            detail: String::new(),
            before: tail(&strip_objects(&accepted_upto(i)), CONTEXT),
            after: head(&strip_objects(&accepted_from(end)), CONTEXT),
        });
        i = end;
    }
    changes
}

pub fn style_names(pkg: &Package) -> Result<HashMap<String, String>, String> {
    let mut names = HashMap::new();
    if let Some(styles) = pkg.xml("word/styles.xml")? {
        for s in styles.children().filter(|s| s.name == "w:style") {
            if let (Some(id), Some(name)) = (
                s.attr("w:styleId"),
                s.path("w:name").and_then(|n| n.attr("w:val")),
            ) {
                names.insert(id.to_string(), name.to_string());
            }
        }
    }
    Ok(names)
}

pub fn read(path: &Path) -> Result<Chapter, String> {
    let pkg = Package::open(path)?;
    let doc = pkg
        .xml("word/document.xml")?
        .ok_or("no word/document.xml")?;
    let body = doc.child("w:body").ok_or("no w:body")?;
    let styles = style_names(&pkg)?;

    let mut walk = Walk {
        open_comments: HashSet::new(),
        anchors: HashMap::new(),
        comment_para: HashMap::new(),
        para_no: 0,
        styles: &styles,
        in_code_run: false,
    };
    let mut paragraphs = Vec::new();
    let mut changes = Vec::new();
    let mut silent = 0;

    // relationship id -> target, for the links in code-reference lines
    let rels: HashMap<String, String> = pkg
        .xml("word/_rels/document.xml.rels")?
        .map(|r| {
            r.children()
                .filter_map(|c| Some((c.attr("Id")?.to_string(), c.attr("Target")?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    for (index, p) in paragraphs_in(body).into_iter().enumerate() {
        let scan = walk.scan_para(p);
        let accepted: String = scan
            .segs
            .iter()
            .filter(|s| s.side != Side::Deleted)
            .map(|s| s.text.as_str())
            .collect();
        let original: String = scan
            .segs
            .iter()
            .filter(|s| s.side != Side::Inserted)
            .map(|s| s.text.as_str())
            .collect();
        let (accepted, original) = (strip_objects(&accepted), strip_objects(&original));
        if accepted.trim().is_empty() && original.trim().is_empty() && !scan.has_image {
            continue;
        }
        walk.para_no += 1;
        let n = walk.para_no;
        let ctx = head(accepted.trim(), CONTEXT);

        if let Some((side, by)) = scan.mark {
            let kind = if side == Side::Inserted {
                "paragraph-split"
            } else {
                "paragraph-join"
            };
            changes.push(Change {
                para: n,
                kind,
                author: by.name,
                date: by.date,
                new: String::new(),
                old: String::new(),
                detail: if side == Side::Inserted {
                    "a new paragraph break after this paragraph".into()
                } else {
                    "this paragraph joins the next".into()
                },
                before: tail(accepted.trim(), CONTEXT),
                after: String::new(),
            });
        }
        if let Some((by, detail)) = scan.style_change {
            changes.push(Change {
                para: n,
                kind: "paragraph-format",
                author: by.name,
                date: by.date,
                new: String::new(),
                old: String::new(),
                detail,
                before: ctx.clone(),
                after: String::new(),
            });
        }
        changes.extend(coalesce(n, &scan.segs));

        // adjacent runs restyled together by one author are one change
        let mut formats: Vec<FormatChange> = Vec::new();
        for f in scan.formats {
            if f.detail.trim().is_empty() {
                silent += 1;
                continue;
            }
            match formats.last_mut() {
                Some(last)
                    if last.by.name == f.by.name
                        && last.detail == f.detail
                        && last.end == f.start =>
                {
                    last.text.push_str(&f.text);
                    last.end = f.end;
                }
                _ => formats.push(f),
            }
        }
        for f in formats {
            changes.push(Change {
                para: n,
                kind: "format",
                author: f.by.name,
                date: f.by.date,
                new: shown(&f.text),
                old: String::new(),
                detail: f.detail,
                before: String::new(),
                after: String::new(),
            });
        }

        let code_ref = (p
            .find_all("w:bookmarkStart")
            .iter()
            .any(|b| b.attr("w:name").is_some_and(crate::coderef::is_bookmark))
            || crate::coderef::is_line(&accepted))
        .then(|| {
            p.find_all("w:hyperlink")
                .first()
                .and_then(|h| h.attr("r:id"))
                .and_then(|id| rels.get(id).cloned())
                .or_else(|| {
                    let instr: String =
                        p.find_all("w:instrText").iter().map(|t| t.inner_text()).collect();
                    crate::coderef::field_target(&instr)
                })
        })
        .flatten();
        paragraphs.push(Paragraph {
            n,
            style: style_display(&styles, &style_of(p)),
            style_id: style_of(p),
            accepted,
            original,
            prose: strip_objects(&scan.prose),
            index,
            cites: scan.cites,
            code_ref,
            has_image: scan.has_image,
        });
    }

    changes.extend(table_changes(body, &paragraphs));
    let comments = read_comments(&pkg, &walk)?;
    Ok(Chapter {
        paragraphs,
        changes,
        comments,
        silent_format_changes: silent,
    })
}

fn style_display(styles: &HashMap<String, String>, id: &str) -> String {
    styles.get(id).cloned().unwrap_or_else(|| id.to_string())
}

/// Revisions recorded on tables, rows, and cells rather than on text,
/// pinned to the first paragraph of their table.
fn table_changes(body: &El, paragraphs: &[Paragraph]) -> Vec<Change> {
    let mut out = Vec::new();
    for tbl in body.find_all("w:tbl") {
        let first = tbl
            .find_all("w:p")
            .into_iter()
            .map(|p| p.text_of("w:t"))
            .find(|t| !t.trim().is_empty());
        let n = first
            .and_then(|t| {
                paragraphs
                    .iter()
                    .find(|p| p.accepted.trim() == t.trim())
                    .map(|p| p.n)
            })
            .unwrap_or(0);
        let mut seen = HashSet::new();
        for (holder, tag, what) in [
            ("w:tblPr", "w:tblPrChange", "table properties"),
            ("w:trPr", "w:trPrChange", "row properties"),
            ("w:tcPr", "w:tcPrChange", "cell properties"),
            ("w:trPr", "w:ins", "row inserted"),
            ("w:trPr", "w:del", "row deleted"),
        ] {
            // a nested table's revisions belong to it, not to this one
            for h in tbl.find_all(holder) {
                if let Some(c) = h.child(tag) {
                    if !seen.insert(c as *const El) {
                        continue;
                    }
                    let by = author(c);
                    out.push(Change {
                        para: n,
                        kind: "table",
                        author: by.name,
                        date: by.date,
                        new: String::new(),
                        old: String::new(),
                        detail: what.to_string(),
                        before: head(first_text(tbl).trim(), CONTEXT),
                        after: String::new(),
                    });
                }
            }
        }
    }
    out
}

fn first_text(tbl: &El) -> String {
    tbl.find_all("w:p")
        .into_iter()
        .map(|p| p.text_of("w:t"))
        .find(|t| !t.trim().is_empty())
        .unwrap_or_default()
}

fn read_comments(pkg: &Package, walk: &Walk) -> Result<Vec<Comment>, String> {
    let Some(xml) = pkg.xml("word/comments.xml")? else {
        return Ok(vec![]);
    };

    // commentsExtended links each comment (by the paraId of its last
    // paragraph) to its parent and records whether it is resolved
    let mut ext: HashMap<String, (bool, Option<String>)> = HashMap::new();
    if let Some(ce) = pkg.xml("word/commentsExtended.xml")? {
        for c in ce.children().filter(|c| c.name == "w15:commentEx") {
            if let Some(pid) = c.attr("w15:paraId") {
                ext.insert(
                    pid.to_string(),
                    (
                        c.attr("w15:done") == Some("1"),
                        c.attr("w15:paraIdParent").map(str::to_string),
                    ),
                );
            }
        }
    }

    let mut flat: Vec<(Comment, Option<String>, Option<String>)> = Vec::new();
    for c in xml.children().filter(|c| c.name == "w:comment") {
        let id = c.attr("w:id").unwrap_or_default().to_string();
        let paras: Vec<&El> = c.children().filter(|p| p.name == "w:p").collect();
        let text = paras
            .iter()
            .map(|p| p.text_of("w:t"))
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let para_id = paras
            .last()
            .and_then(|p| p.attr("w14:paraId"))
            .map(str::to_string);
        let (resolved, parent) = para_id
            .as_ref()
            .and_then(|p| ext.get(p).cloned())
            .unwrap_or((false, None));
        let (acc, orig) = walk.anchors.get(&id).cloned().unwrap_or_default();
        let anchor = if acc.trim().is_empty() { orig } else { acc };
        flat.push((
            Comment {
                id: id.clone(),
                author: c.attr("w:author").unwrap_or("Unknown").to_string(),
                date: c.attr("w:date").unwrap_or_default().to_string(),
                text,
                resolved,
                para: walk.comment_para.get(&id).copied(),
                anchor: anchor.trim().to_string(),
                replies: vec![],
            },
            para_id,
            parent,
        ));
    }

    // thread replies under their root, in the order Word stored them
    let root_of: HashMap<String, usize> = flat
        .iter()
        .enumerate()
        .filter_map(|(i, (_, pid, _))| pid.clone().map(|p| (p, i)))
        .collect();
    let mut children: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut roots = Vec::new();
    for (i, (_, _, parent)) in flat.iter().enumerate() {
        match parent.as_ref().and_then(|p| root_of.get(p)) {
            Some(&r) if r != i => children.entry(r).or_default().push(i),
            _ => roots.push(i),
        }
    }
    let mut threads = Vec::new();
    for r in roots {
        let mut root = flat[r].0.clone();
        for &k in children.get(&r).map(Vec::as_slice).unwrap_or(&[]) {
            let mut reply = flat[k].0.clone();
            reply.para = reply.para.or(root.para);
            root.replies.push(reply);
        }
        // Word marks a whole thread resolved through its root
        let resolved = root.resolved;
        for reply in &mut root.replies {
            reply.resolved |= resolved;
        }
        threads.push(root);
    }
    threads.sort_by_key(|c| c.para.unwrap_or(usize::MAX));
    Ok(threads)
}
