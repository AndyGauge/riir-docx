//! Edits to a returned chapter docx, made the way a reviewer would make
//! them: as tracked changes in the author's name, so the editor sees and
//! accepts them like any other. Only word/document.xml changes; every
//! other part of the package is copied as is.
//!
//! A citation is a tracked insertion of `[n]` inside a Word bookmark named
//! `cite<k>_<source id>` (bookmark names allow only letters, digits, and
//! underscores, so `-` and `.` in the id are written `_`). The bookmark is
//! invisible in Word; it's how `docx sync` knows which source a `[n]` in a
//! docx is, and how `docx renumber` finds it again when a number moves.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::doc::{self, Package};
use crate::xml::{self, El, Node};

#[path = "revise.rs"]
pub mod revise;

/// A URL as `adopt_citations` compares them: no scheme case, no trailing
/// slash, no fragment.
pub fn url_key(url: &str) -> String {
    let u = url.trim();
    let u = u.split('#').next().unwrap_or(u);
    u.trim_end_matches('/').to_lowercase()
}

pub fn normalize_id(id: &str) -> String {
    id.replace(['-', '.'], "_")
}

/// The source id part of a citation bookmark name, normalized.
pub fn bookmark_source(name: &str) -> Option<&str> {
    doc::is_cite_bookmark(name).then(|| name.split_once('_').unwrap().1)
}

/// UTC now as Word writes revision dates.
pub fn now_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // days since 1970-01-01 to a civil date (Howard Hinnant's algorithm)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// One citation to insert: right after `after`, naming `source_id`, linked to `url`.
pub struct Citation<'a> {
    pub after: &'a str,
    pub source_id: &'a str,
    pub url: &'a str,
}

/// A docx opened for editing: its package, and document.xml as a tree.
pub struct Editable {
    pkg: Package,
    prolog: String,
    pub root: El,
    used_ids: HashSet<u64>,
    next_id: u64,
    /// word/_rels/document.xml.rels, where each link's URL lives
    rels: String,
    rels_changed: bool,
    /// the character style a citation link is printed in
    link_style: String,
}

const HYPERLINK_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";

impl Editable {
    pub fn open(path: &Path) -> Result<Editable, String> {
        let pkg = Package::open(path)?;
        let raw = String::from_utf8_lossy(
            pkg.bytes("word/document.xml")
                .ok_or("no word/document.xml")?,
        )
        .into_owned();
        let at = raw
            .find("<w:document")
            .ok_or("document.xml has no <w:document>")?;
        let prolog = raw[..at].to_string();
        let root = xml::parse(&raw)?;
        let used_ids = root
            .descendants()
            .iter()
            .filter_map(|e| e.attr("w:id")?.parse().ok())
            .collect();
        let rels = String::from_utf8_lossy(
            pkg.bytes("word/_rels/document.xml.rels")
                .ok_or("no document relationships")?,
        )
        .into_owned();
        let styles = doc::style_names(&pkg)?;
        let link_style = styles
            .iter()
            .find(|(_, name)| name.as_str() == "Hyperlink")
            .map(|(id, _)| id.clone())
            .unwrap_or_else(|| "Hyperlink".into());
        Ok(Editable {
            pkg,
            prolog,
            root,
            used_ids,
            next_id: 1,
            rels,
            rels_changed: false,
            link_style,
        })
    }

    /// The smallest annotation id not in use. Word's own ids run close to
    /// the 32-bit limit, so counting up from the largest could overflow.
    fn new_id(&mut self) -> String {
        while self.used_ids.contains(&self.next_id) {
            self.next_id += 1;
        }
        self.used_ids.insert(self.next_id);
        self.next_id.to_string()
    }

    pub fn save(&self, out: &Path) -> Result<(), String> {
        let mut xml = self.prolog.clone();
        self.root.write(&mut xml);
        let mut parts = HashMap::from([("word/document.xml", xml.into_bytes())]);
        if self.rels_changed {
            parts.insert(
                "word/_rels/document.xml.rels",
                self.rels.clone().into_bytes(),
            );
        }
        self.pkg.write(out, &parts, &[])
    }

    fn new_rel(&mut self, kind: &str, target: &str, external: bool) -> Result<String, String> {
        let n = (1..)
            .find(|n| !self.rels.contains(&format!("Id=\"rId{n}\"")))
            .unwrap();
        let rid = format!("rId{n}");
        let mut t = String::new();
        El::new("x", &[("Target", target)]).write(&mut t);
        let t = t.trim_start_matches("<x ").trim_end_matches("/>");
        let mode = if external {
            " TargetMode=\"External\""
        } else {
            ""
        };
        let rel = format!("<Relationship Id=\"{rid}\" Type=\"{kind}\" {t}{mode}/>");
        let at = self
            .rels
            .rfind("</Relationships>")
            .ok_or("relationships part has no end")?;
        self.rels.insert_str(at, &rel);
        self.rels_changed = true;
        Ok(rid)
    }

    /// A new external-link relationship to `url`, and its id.
    fn new_link(&mut self, url: &str) -> Result<String, String> {
        self.new_rel(HYPERLINK_REL, url, true)
    }

    fn link_target(&self, rid: &str) -> Option<String> {
        let rels = xml::parse(&self.rels).ok()?;
        rels.children()
            .find(|r| r.attr("Id") == Some(rid))
            .and_then(|r| r.attr("Target"))
            .map(str::to_string)
    }

    /// Point an existing link at `url` (a source's URL changed in book.db).
    fn set_link_target(&mut self, rid: &str, url: &str) -> Result<(), String> {
        let mut rels = xml::parse(&self.rels)?;
        let rel = rels
            .children_mut()
            .find(|r| r.attr("Id") == Some(rid))
            .ok_or_else(|| format!("no relationship {rid}"))?;
        for (k, v) in &mut rel.attrs {
            if k == "Target" {
                *v = url.to_string();
            }
        }
        let decl = self
            .rels
            .find("<Relationships")
            .map(|i| self.rels[..i].to_string())
            .unwrap_or_default();
        let mut out = decl;
        rels.write(&mut out);
        self.rels = out;
        self.rels_changed = true;
        Ok(())
    }

    fn link_run(&self, text: &str) -> Node {
        Node::El(
            El::new("w:r", &[])
                .with(Node::El(El::new("w:rPr", &[]).with(Node::El(El::new(
                    "w:rStyle",
                    &[("w:val", &self.link_style)],
                )))))
                .with(Node::El(El::new("w:t", &[]).with(Node::Text(text.into())))),
        )
    }

    fn body_mut(&mut self) -> Result<&mut El, String> {
        self.root
            .children_mut()
            .find(|e| e.name == "w:body")
            .ok_or_else(|| "no w:body".to_string())
    }

    fn cite_count(&self) -> usize {
        self.root
            .find_all("w:bookmarkStart")
            .iter()
            .filter(|b| b.attr("w:name").is_some_and(doc::is_cite_bookmark))
            .count()
    }

    /// Insert a citation right after `after` (which must appear exactly
    /// once in the paragraph's accepted text) in body paragraph `index`.
    /// The number is a placeholder until `renumber` runs.
    pub fn insert_citation(
        &mut self,
        index: usize,
        expected_text: &str,
        cite: &Citation,
        author: &str,
        date: &str,
    ) -> Result<(), String> {
        let Citation {
            after,
            source_id,
            url,
        } = *cite;
        if url.is_empty() {
            return Err(format!(
                "{source_id} has no URL to link to; set one with docx source set {source_id} --url ..."
            ));
        }
        let name = format!("cite{}_{}", self.cite_count() + 1, normalize_id(source_id));
        if name.len() > 40 {
            return Err(format!(
                "source id {source_id} is too long for a Word bookmark (40 characters with its prefix)"
            ));
        }
        let (bm, ins) = (self.new_id(), self.new_id());
        let rid = self.new_link(url)?;
        // the link wraps the insertion: Word's schema doesn't allow a
        // hyperlink inside w:ins, and records a tracked link this way itself
        let marker = vec![
            Node::El(El::new(
                "w:bookmarkStart",
                &[("w:id", &bm), ("w:name", &name)],
            )),
            Node::El(
                El::new("w:hyperlink", &[("r:id", &rid), ("w:history", "1")]).with(Node::El(
                    El::new(
                        "w:ins",
                        &[("w:id", &ins), ("w:author", author), ("w:date", date)],
                    )
                    .with(self.link_run("[?]")),
                )),
            ),
            Node::El(El::new("w:bookmarkEnd", &[("w:id", &bm)])),
        ];
        let mut fresh = 0usize;
        let body = self.body_mut()?;
        let paths = paragraph_paths(body);
        let path = paths
            .get(index)
            .ok_or("paragraph index out of range")?
            .clone();
        let p = get_mut(body, &path);
        let units = units(p);
        let text: String = units.iter().map(|u| u.text.as_str()).collect();
        // markers placed earlier in this run show as "[?]" until renumbered
        if text.replace("[?]", "") != expected_text {
            return Err("paragraph text doesn't match what docx text reads; not editing".into());
        }
        let found: Vec<usize> = text.match_indices(after).map(|(i, _)| i).collect();
        let byte_end = match found.as_slice() {
            [i] => i + after.len(),
            [] => return Err(format!("\"{after}\" isn't in that paragraph")),
            _ => {
                return Err(format!(
                    "\"{after}\" appears {} times in that paragraph; give more of the sentence",
                    found.len()
                ));
            }
        };
        let boundary = text[..byte_end].chars().count();
        let unit = units
            .iter()
            .find(|u| u.start < boundary && boundary <= u.start + u.len)
            .ok_or("no text at that position")?;
        let off = (unit.is_text && boundary < unit.start + unit.len).then(|| boundary - unit.start);
        let unit_path = unit.path.clone();
        let i = unit_path[0];
        let Node::El(child) = &p.kids[i] else {
            unreachable!()
        };
        let (left, right) = split(child, &unit_path[1..], off, &mut fresh)?;
        let mut replacement: Vec<Node> = left.into_iter().map(Node::El).collect();
        replacement.extend(marker);
        replacement.extend(right.map(Node::El));
        p.kids.splice(i..=i, replacement);
        // a split revision needs its own id for the second half
        for n in 0..fresh {
            let id = self.new_id();
            let body = self.body_mut()?;
            rename_placeholder(body, n, &id);
        }
        Ok(())
    }

    /// Put the bookmark back on citations a Word round trip stripped of it,
    /// so `renumber` can find them. A citation is a printed `[n]` in the
    /// prose, however Word split it: one run, a `HYPERLINK` field around
    /// the whole thing, or a typed `[`, a field around the digits, and a
    /// typed `]`. The bookmark goes around the paragraph children that hold
    /// it, widened to take in any field it sits inside; nothing else
    /// changes here. Its source is the one whose URL a link in that range
    /// points at (`by_url`, keyed by `url_key`), or failing that the source
    /// that printed as `[n]` when numbers ran through the whole book
    /// (`legacy`). Code paragraphs are skipped. Returns a note per citation
    /// adopted, and one per printed number it couldn't place.
    pub fn adopt_citations(
        &mut self,
        by_url: &HashMap<String, String>,
        legacy: &HashMap<u32, String>,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        static NUM: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"\[(\d+)\]").unwrap());
        struct Found {
            path: Vec<usize>,
            first: usize,
            last: usize,
            n: u32,
            urls: Vec<String>,
            rids: Vec<String>,
        }
        let text_of = |k: &Node| -> String {
            let span = El {
                name: String::new(),
                attrs: vec![],
                kids: vec![k.clone()],
            };
            units(&span).iter().map(|u| u.text.as_str()).collect()
        };
        let heading: HashSet<String> = doc::style_names(&self.pkg)?
            .into_iter()
            .filter(|(_, n)| n == "HS - Heading 1")
            .map(|(id, _)| id)
            .collect();
        let mut found: Vec<Found> = Vec::new();
        let mut unplaced = Vec::new();
        let body = self.body_mut()?;
        for path in paragraph_paths(body) {
            let p = get_mut(body, &path);
            let style = p
                .path("w:pPr/w:pStyle")
                .and_then(|s| s.attr("w:val"))
                .unwrap_or_default()
                .to_string();
            // the References list after the Summary is the tool's own
            let accepted: String = units(p).iter().map(|u| u.text.as_str()).collect();
            if heading.contains(&style) && accepted.trim() == crate::cite::REFERENCES {
                break;
            }
            if style.starts_with("C0") {
                continue;
            }
            // each child's accepted text, where it starts, whether it's
            // inside a citation bookmark, and the field depth before it
            let (mut texts, mut starts, mut marked, mut depth) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            let (mut pos, mut open, mut d): (usize, Option<String>, i32) = (0, None, 0);
            for k in &p.kids {
                let t = if let Node::El(e) = k { if e.name == "w:del" { String::new() } else { text_of(k) } } else { String::new() };
                if let Node::El(e) = k {
                    if e.name == "w:bookmarkStart" && e.attr("w:name").is_some_and(doc::is_cite_bookmark) {
                        open = e.attr("w:id").map(str::to_string);
                    } else if e.name == "w:bookmarkEnd" && open.is_some() && e.attr("w:id") == open.as_deref() {
                        open = None;
                    }
                }
                starts.push(pos);
                marked.push(open.is_some());
                depth.push(d);
                if let Node::El(e) = k
                    && e.name != "w:del"
                {
                    for f in e.find_all("w:fldChar") {
                        match f.attr("w:fldCharType") {
                            Some("begin") => d += 1,
                            Some("end") => d -= 1,
                            _ => {}
                        }
                    }
                }
                pos += t.chars().count();
                texts.push(t);
            }
            let whole: String = texts.concat();
            for m in NUM.captures_iter(&whole) {
                let all = m.get(0).unwrap();
                let (cs, ce) = (whole[..all.start()].chars().count(), whole[..all.end()].chars().count());
                let kid_at = |c: usize| (0..texts.len()).rfind(|&i| starts[i] <= c && !texts[i].is_empty() && c < starts[i] + texts[i].chars().count());
                let (Some(mut first), Some(mut last)) = (kid_at(cs), kid_at(ce - 1)) else { continue };
                let n: u32 = m[1].parse().unwrap_or(0);
                if marked[first] || marked[last] {
                    continue;
                }
                // the match has to own whole children (give or take spaces)
                let before: String = whole.chars().skip(starts[first]).take(cs - starts[first]).collect();
                let after: String = whole
                    .chars()
                    .skip(ce)
                    .take(starts[last] + texts[last].chars().count() - ce)
                    .collect();
                if !before.trim().is_empty() || !after.trim().is_empty() {
                    unplaced.push(format!("[{n}] shares a run with other text: {}", whole.chars().take(80).collect::<String>()));
                    continue;
                }
                // widen to the field(s) it sits in
                while first > 0 && depth[first] > 0 {
                    first -= 1;
                }
                let end_depth = |i: usize| depth.get(i + 1).copied().unwrap_or(0);
                while last + 1 < p.kids.len() && end_depth(last) > 0 {
                    last += 1;
                }
                let mut urls = Vec::new();
                let mut rids = Vec::new();
                for k in &p.kids[first..=last] {
                    if let Node::El(e) = k {
                        let instr = e.text_of("w:instrText");
                        if let Some(rest) = instr.trim_start().strip_prefix("HYPERLINK")
                            && let Some(u) = rest.split('"').nth(1)
                        {
                            urls.push(u.to_string());
                        }
                        if e.name == "w:hyperlink" {
                            rids.extend(e.attr("r:id").map(str::to_string));
                        }
                        for h in e.find_all("w:hyperlink") {
                            rids.extend(h.attr("r:id").map(str::to_string));
                        }
                    }
                }
                found.push(Found { path: path.clone(), first, last, n, urls, rids });
            }
        }

        let mut adopted = Vec::new();
        // later ones first, so splicing never shifts one still to visit
        for f in found.into_iter().rev() {
            let mut urls = f.urls.clone();
            urls.extend(f.rids.iter().filter_map(|r| self.link_target(r)));
            let by_link = urls.iter().find_map(|u| by_url.get(&url_key(u)));
            let source = match (by_link, legacy.get(&f.n)) {
                (Some(id), Some(old)) if id != old => {
                    adopted.push(format!("[{}]: links to {id}, though [{}] was {old} before; taking the link", f.n, f.n));
                    id.clone()
                }
                (Some(id), _) => id.clone(),
                (None, Some(old)) => old.clone(),
                (None, None) => {
                    unplaced.push(format!(
                        "[{}] links to {}, which no source in book.db has",
                        f.n,
                        urls.first().map_or("nothing", String::as_str)
                    ));
                    continue;
                }
            };
            let name = format!("cite{}_{}", self.cite_count() + 1, normalize_id(&source));
            let bm = self.new_id();
            let body = self.body_mut()?;
            let p = get_mut(body, &f.path);
            p.kids.insert(f.last + 1, Node::El(El::new("w:bookmarkEnd", &[("w:id", &bm)])));
            p.kids.insert(f.first, Node::El(El::new("w:bookmarkStart", &[("w:id", &bm), ("w:name", &name)])));
            adopted.push(format!("[{}] → {source}", f.n));
        }
        adopted.reverse();
        unplaced.reverse();
        Ok((adopted, unplaced))
    }

    /// Bring every citation in line with book.db: its printed number from
    /// `numbers` and its link from `urls` (both keyed by normalized source
    /// id). A number still inside its own pending insertion is rewritten in
    /// place; one already accepted is replaced as a tracked change. A
    /// citation with no link gets one. Returns (bookmark, was, now) per
    /// citation that changed.
    pub fn renumber(
        &mut self,
        numbers: &HashMap<String, u32>,
        urls: &HashMap<String, String>,
        author: &str,
        date: &str,
    ) -> Result<Vec<(String, String, String)>, String> {
        // where each citation sits: paragraph path, bookmark name, span
        let mut spans = Vec::new();
        let body = self.body_mut()?;
        for path in paragraph_paths(body) {
            let p = get_mut(body, &path);
            for (i, k) in p.kids.iter().enumerate() {
                let Node::El(start) = k else { continue };
                let Some(name) = (start.name == "w:bookmarkStart")
                    .then(|| start.attr("w:name"))
                    .flatten()
                    .filter(|n| doc::is_cite_bookmark(n))
                else {
                    continue;
                };
                let id = start.attr("w:id").unwrap_or_default();
                let end = p.kids[i + 1..]
                    .iter()
                    .position(|k| matches!(k, Node::El(e) if e.name == "w:bookmarkEnd" && e.attr("w:id") == Some(id)))
                    .map(|j| i + 1 + j)
                    .ok_or_else(|| format!("bookmark {name} has no end in the same paragraph"))?;
                spans.push((path.clone(), name.to_string(), i, end));
            }
        }
        let mut changes = Vec::new();
        // later spans first, so splicing never shifts one still to visit
        for (path, name, start, end) in spans.into_iter().rev() {
            let source = bookmark_source(&name).unwrap().to_string();
            let want = format!(
                "[{}]",
                numbers.get(&source).ok_or_else(|| format!(
                    "{name}: no number for {source} (is the source in book.db?)"
                ))?
            );
            let url = urls
                .get(&source)
                .filter(|u| !u.is_empty())
                .ok_or_else(|| format!("{name}: {source} has no URL in book.db"))?
                .clone();

            let body = self.body_mut()?;
            let p = get_mut(body, &path);
            let mut between: Vec<Node> = p.kids[start + 1..end].to_vec();
            let span = El {
                name: String::new(),
                attrs: vec![],
                kids: between.clone(),
            };
            let have: String = units(&span).iter().map(|u| u.text.as_str()).collect();

            // a span still holding a live field (a citation Word turned into
            // a HYPERLINK field, adopted by `adopt_citations`) is replaced
            // whole: its content deleted as tracked, then the citation as
            // `insert_citation` writes it
            fn live_field(e: &El) -> bool {
                e.name == "w:fldChar"
                    || (e.name != "w:del" && e.children().any(live_field))
            }
            let live_field = between
                .iter()
                .any(|k| matches!(k, Node::El(e) if live_field(e)));
            if live_field {
                let mut kids = Vec::new();
                for k in std::mem::take(&mut between) {
                    kids.extend(self.deleted(k, author, date));
                }
                let rid = self.new_link(&url)?;
                let ins = El {
                    name: "w:ins".into(),
                    attrs: vec![
                        ("w:id".into(), self.new_id()),
                        ("w:author".into(), author.into()),
                        ("w:date".into(), date.into()),
                    ],
                    kids: vec![self.link_run(&want)],
                };
                kids.push(Node::El(
                    El::new("w:hyperlink", &[("r:id", &rid), ("w:history", "1")]).with(Node::El(ins)),
                ));
                let body = self.body_mut()?;
                let p = get_mut(body, &path);
                p.kids.splice(start + 1..end, kids);
                changes.push((name, have, format!("{want} (link field replaced)")));
                continue;
            }

            // the link: add one, or point the existing one at the current URL
            let link = between
                .iter()
                .position(|k| matches!(k, Node::El(e) if e.name == "w:hyperlink"));
            let mut relinked = false;
            match link {
                Some(li) => {
                    let Node::El(h) = &between[li] else {
                        unreachable!()
                    };
                    if let Some(rid) = h.attr("r:id").map(str::to_string)
                        && self.link_target(&rid).as_deref() != Some(url.as_str())
                    {
                        self.set_link_target(&rid, &url)?;
                        relinked = true;
                    }
                }
                None => {
                    let rid = self.new_link(&url)?;
                    let mut h = El::new("w:hyperlink", &[("r:id", &rid), ("w:history", "1")]);
                    h.kids = std::mem::take(&mut between);
                    for r in h.descendants_mut_named("w:r") {
                        set_run_style(r, &self.link_style);
                    }
                    between = vec![Node::El(h)];
                    relinked = true;
                }
            }

            if have != want {
                let li = between
                    .iter()
                    .position(|k| matches!(k, Node::El(e) if e.name == "w:hyperlink"))
                    .unwrap();
                let Node::El(h) = &mut between[li] else {
                    unreachable!()
                };
                let pending = h
                    .kids
                    .iter()
                    .all(|k| matches!(k, Node::El(e) if e.name == "w:ins" || e.name == "w:del"));
                // someone else's unaccepted insertion is theirs: delete
                // inside it, as a tracked change, instead of rewriting it
                let others = h.kids.iter().any(|k| {
                    matches!(k, Node::El(e) if e.name == "w:ins" && e.attr("w:author") != Some(author))
                });
                if pending && others {
                    let old: Vec<Node> = std::mem::take(&mut h.kids);
                    let mut kids = Vec::new();
                    for k in old {
                        match k {
                            Node::El(mut ins) if ins.name == "w:ins" => {
                                let runs = std::mem::take(&mut ins.kids);
                                for r in runs {
                                    match r {
                                        Node::El(e) if e.name == "w:r" => ins.kids.push(Node::El(El {
                                            name: "w:del".into(),
                                            attrs: vec![
                                                ("w:id".into(), self.new_id()),
                                                ("w:author".into(), author.into()),
                                                ("w:date".into(), date.into()),
                                            ],
                                            kids: vec![Node::El(to_deleted(&e))],
                                        })),
                                        other => ins.kids.push(other),
                                    }
                                }
                                kids.push(Node::El(ins));
                            }
                            other => kids.push(other),
                        }
                    }
                    kids.push(Node::El(El {
                        name: "w:ins".into(),
                        attrs: vec![
                            ("w:id".into(), self.new_id()),
                            ("w:author".into(), author.into()),
                            ("w:date".into(), date.into()),
                        ],
                        kids: vec![self.link_run(&want)],
                    }));
                    let Node::El(h) = &mut between[li] else {
                        unreachable!()
                    };
                    h.kids = kids;
                } else if pending {
                    // still an unaccepted insertion: rewrite it in place
                    let first = h
                        .kids
                        .iter()
                        .position(|k| matches!(k, Node::El(e) if e.name == "w:ins"));
                    let attrs = first.map(|f| match &h.kids[f] {
                        Node::El(e) => e.attrs.clone(),
                        _ => unreachable!(),
                    });
                    h.kids
                        .retain(|k| matches!(k, Node::El(e) if e.name == "w:del"));
                    let attrs = match attrs {
                        Some(a) => a,
                        None => vec![
                            ("w:id".into(), self.new_id()),
                            ("w:author".into(), author.into()),
                            ("w:date".into(), date.into()),
                        ],
                    };
                    let Node::El(h) = &mut between[li] else {
                        unreachable!()
                    };
                    h.kids.push(Node::El(El {
                        name: "w:ins".into(),
                        attrs,
                        kids: vec![self.link_run(&want)],
                    }));
                } else {
                    // accepted text: delete the old number, insert the new one
                    let old: Vec<Node> = std::mem::take(&mut h.kids);
                    let mut kids = Vec::new();
                    for k in old {
                        match k {
                            Node::El(e) if e.name == "w:r" => kids.push(Node::El(El {
                                name: "w:del".into(),
                                attrs: vec![
                                    ("w:id".into(), self.new_id()),
                                    ("w:author".into(), author.into()),
                                    ("w:date".into(), date.into()),
                                ],
                                kids: vec![Node::El(to_deleted(&e))],
                            })),
                            // an insertion nobody accepted yet just goes
                            Node::El(e) if e.name == "w:ins" => {}
                            other => kids.push(other),
                        }
                    }
                    kids.push(Node::El(El {
                        name: "w:ins".into(),
                        attrs: vec![
                            ("w:id".into(), self.new_id()),
                            ("w:author".into(), author.into()),
                            ("w:date".into(), date.into()),
                        ],
                        kids: vec![self.link_run(&want)],
                    }));
                    let Node::El(h) = &mut between[li] else {
                        unreachable!()
                    };
                    h.kids = kids;
                }
            }
            if have != want || relinked {
                let body = self.body_mut()?;
                let p = get_mut(body, &path);
                p.kids.splice(start + 1..end, between);
                changes.push((
                    name,
                    have,
                    if relinked {
                        format!("{want} linked to {url}")
                    } else {
                        want
                    },
                ));
            }
        }
        changes.reverse();
        Ok(changes)
    }
}

impl Editable {
    /// `node` as a tracked deletion: runs wrapped in `w:del`, inside
    /// someone else's pending insertion too; our own pending insertion just
    /// goes; links and other containers keep their shape with their runs
    /// deleted; an existing deletion stays.
    fn deleted(&mut self, node: Node, author: &str, date: &str) -> Vec<Node> {
        let Node::El(e) = node else { return vec![node] };
        match e.name.as_str() {
            "w:r" => vec![Node::El(El {
                name: "w:del".into(),
                attrs: vec![
                    ("w:id".into(), self.new_id()),
                    ("w:author".into(), author.into()),
                    ("w:date".into(), date.into()),
                ],
                kids: vec![Node::El(to_deleted(&e))],
            })],
            "w:del" => vec![Node::El(e)],
            "w:ins" if e.attr("w:author") == Some(author) => Vec::new(),
            "w:ins" | "w:hyperlink" | "w:smartTag" | "w:customXml" => {
                let mut c = e.clone();
                c.kids = Vec::new();
                for k in e.kids {
                    c.kids.extend(self.deleted(k, author, date));
                }
                vec![Node::El(c)]
            }
            _ => vec![Node::El(e)],
        }
    }
}

fn set_run_style(run: &mut El, style: &str) {
    let rpr_at = run
        .kids
        .iter()
        .position(|k| matches!(k, Node::El(e) if e.name == "w:rPr"));
    let rpr = match rpr_at {
        Some(i) => match &mut run.kids[i] {
            Node::El(e) => e,
            _ => unreachable!(),
        },
        None => {
            run.kids.insert(0, Node::El(El::new("w:rPr", &[])));
            let Node::El(e) = &mut run.kids[0] else {
                unreachable!()
            };
            e
        }
    };
    rpr.kids
        .retain(|k| !matches!(k, Node::El(e) if e.name == "w:rStyle"));
    rpr.kids
        .insert(0, Node::El(El::new("w:rStyle", &[("w:val", style)])));
}

fn to_deleted(run: &El) -> El {
    let mut r = run.clone();
    for k in &mut r.kids {
        if let Node::El(e) = k {
            match e.name.as_str() {
                "w:t" => e.name = "w:delText".into(),
                "w:instrText" => e.name = "w:delInstrText".into(),
                _ => {}
            }
        }
    }
    r
}

/// Placeholder ids (`\0<n>`) handed out while the tree was borrowed are
/// replaced with real unused ones afterwards.
fn rename_placeholder(el: &mut El, n: usize, id: &str) {
    let placeholder = format!("\u{0}{n}");
    for (k, v) in &mut el.attrs {
        if k == "w:id" && *v == placeholder {
            *v = id.to_string();
        }
    }
    for k in el.children_mut() {
        rename_placeholder(k, n, id);
    }
}

/// Paths (child indices from w:body) to every body paragraph, in the order
/// `doc::read` numbers them: document order, text-box Fallback copies left out.
pub fn paragraph_paths(body: &El) -> Vec<Vec<usize>> {
    fn walk(el: &El, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        for (i, k) in el.kids.iter().enumerate() {
            let Node::El(e) = k else { continue };
            if e.name == "mc:Fallback" {
                continue;
            }
            path.push(i);
            if e.name == "w:p" {
                out.push(path.clone());
            }
            walk(e, path, out);
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(body, &mut Vec::new(), &mut out);
    out
}

fn get_mut<'a>(el: &'a mut El, path: &[usize]) -> &'a mut El {
    path.iter().fold(el, |el, &i| match &mut el.kids[i] {
        Node::El(e) => e,
        Node::Text(_) => panic!("path through a text node"),
    })
}

/// A piece of a paragraph's accepted text and where it lives.
struct Unit {
    path: Vec<usize>,
    start: usize,
    len: usize,
    is_text: bool,
    text: String,
}

/// The paragraph's accepted text, piece by piece, read the same way
/// `doc::read` reads it.
fn units(p: &El) -> Vec<Unit> {
    fn walk(el: &El, path: &mut Vec<usize>, deleted: bool, top: bool, out: &mut Vec<Unit>) {
        for (i, k) in el.kids.iter().enumerate() {
            let Node::El(e) = k else { continue };
            path.push(i);
            let push = |text: String, is_text: bool, out: &mut Vec<Unit>| {
                if !deleted {
                    let start = out.last().map_or(0, |u: &Unit| u.start + u.len);
                    out.push(Unit {
                        path: path.clone(),
                        start,
                        len: text.chars().count(),
                        is_text,
                        text,
                    });
                }
            };
            match e.name.as_str() {
                "w:pPr" if top => {}
                "w:p" | "w:rPr" | "w:instrText" | "w:delInstrText" | "w:delText" | "w:drawing"
                | "w:pict" | "w:object" => {}
                "w:ins" | "w:moveTo" => walk(e, path, false, false, out),
                "w:del" | "w:moveFrom" => walk(e, path, true, false, out),
                "w:t" => push(e.inner_text(), true, out),
                "w:tab" => push("\t".into(), false, out),
                "w:br" | "w:cr" => push("\n".into(), false, out),
                "w:noBreakHyphen" => push("\u{2011}".into(), false, out),
                "mc:AlternateContent" => {
                    if let Some(ci) = e
                        .kids
                        .iter()
                        .position(|k| matches!(k, Node::El(c) if c.name == "mc:Choice"))
                    {
                        let Node::El(choice) = &e.kids[ci] else {
                            unreachable!()
                        };
                        path.push(ci);
                        walk(choice, path, deleted, false, out);
                        path.pop();
                    }
                }
                _ => walk(e, path, deleted, false, out),
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(p, &mut Vec::new(), false, true, &mut out);
    out
}

/// Elements whose properties a split half has to carry over.
fn property_child(container: &str, child: &str) -> bool {
    matches!(
        (container, child),
        ("w:r", "w:rPr") | ("w:smartTag", "w:smartTagPr") | ("w:customXml", "w:customXmlPr")
    )
}

fn has_content(e: &El) -> bool {
    e.kids.iter().any(|k| match k {
        Node::El(c) => {
            !property_child(&e.name, &c.name) && !(c.name == "w:t" && c.inner_text().is_empty())
        }
        Node::Text(t) => !t.trim().is_empty(),
    })
}

/// `el` split in two at the text position `path`/`off` points to (`off`
/// None: right after the element `path` names). A half with nothing in it
/// is dropped. A revision split in two gives its second half a placeholder
/// id, renamed once the tree is free.
fn split(
    el: &El,
    path: &[usize],
    off: Option<usize>,
    fresh: &mut usize,
) -> Result<(Option<El>, Option<El>), String> {
    if path.is_empty() {
        return Ok(match off {
            Some(o) => {
                let text = el.inner_text();
                let cut = text.char_indices().nth(o).map_or(text.len(), |(b, _)| b);
                let half = |t: &str| {
                    let mut e = El::new("w:t", &[("xml:space", "preserve")]);
                    e.kids.push(Node::Text(t.to_string()));
                    e
                };
                (Some(half(&text[..cut])), Some(half(&text[cut..])))
            }
            None => (Some(el.clone()), None),
        });
    }
    if !matches!(
        el.name.as_str(),
        "w:r" | "w:ins" | "w:hyperlink" | "w:smartTag" | "w:customXml"
    ) {
        return Err(format!(
            "can't place a citation inside <{}>; pick text just outside it",
            el.name
        ));
    }
    let i = path[0];
    let Node::El(child) = &el.kids[i] else {
        return Err("path through text".into());
    };
    let (l, r) = split(child, &path[1..], off, fresh)?;
    let mut left = El {
        name: el.name.clone(),
        attrs: el.attrs.clone(),
        kids: el.kids[..i].to_vec(),
    };
    left.kids.extend(l.map(Node::El));
    let mut attrs = el.attrs.clone();
    if el.attr("w:id").is_some() {
        let n = *fresh;
        *fresh += 1;
        for (k, v) in &mut attrs {
            if k == "w:id" {
                *v = format!("\u{0}{n}");
            }
        }
    }
    let mut right = El {
        name: el.name.clone(),
        attrs,
        kids: vec![],
    };
    right.kids.extend(
        el.kids
            .iter()
            .filter(|k| matches!(k, Node::El(c) if property_child(&el.name, &c.name)))
            .cloned(),
    );
    right.kids.extend(r.map(Node::El));
    right.kids.extend(el.kids[i + 1..].iter().cloned());
    Ok((
        Some(left).filter(has_content),
        Some(right).filter(has_content),
    ))
}

fn set_keep_next(p: &mut El, keep: bool) {
    let has_ppr = p
        .kids
        .iter()
        .any(|k| matches!(k, Node::El(e) if e.name == "w:pPr"));
    if !has_ppr {
        if !keep {
            return;
        }
        p.kids.insert(0, Node::El(El::new("w:pPr", &[])));
    }
    let ppr = p.children_mut().find(|e| e.name == "w:pPr").unwrap();
    ppr.kids
        .retain(|k| !matches!(k, Node::El(e) if e.name == "w:keepNext"));
    if keep {
        // keepNext follows pStyle in the schema's order
        let at = ppr
            .kids
            .iter()
            .position(|k| matches!(k, Node::El(e) if e.name == "w:pStyle"))
            .map_or(0, |i| i + 1);
        ppr.kids.insert(at, Node::El(El::new("w:keepNext", &[])));
    }
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Drop namespace declarations the document root already makes.
fn strip_ns(el: &mut El) {
    el.attrs
        .retain(|(k, _)| !matches!(k.as_str(), "xmlns:w" | "xmlns:wp" | "xmlns:r"));
    for k in el.children_mut() {
        strip_ns(k);
    }
}

/// A code block in the body: [start, end) indices, its text squashed, its first line.
fn code_blocks(body: &El) -> Vec<(usize, usize, String, String)> {
    let is_code = |k: &Node| matches!(k, Node::El(e) if e.name == "w:p" && doc::style_of(e) == "C0-CodeBlock");
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < body.kids.len() {
        if !is_code(&body.kids[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < body.kids.len() && is_code(&body.kids[i]) {
            i += 1;
        }
        let lines: Vec<String> = body.kids[start..i]
            .iter()
            .map(|k| match k {
                Node::El(p) => units(p).iter().map(|u| u.text.as_str()).collect(),
                _ => String::new(),
            })
            .collect();
        blocks.push((
            start,
            i,
            squash(&lines.join("\n")),
            lines.first().cloned().unwrap_or_default(),
        ));
    }
    blocks
}

/// Which block each snippet's code is in: the closest match by text, at
/// least 85% alike, each block once. A run of consecutive snippets that
/// only matches a block together (one box in the docx, several in the
/// Markdown) goes to that block; the run's later snippets report `Shared`.
pub enum Match {
    Block(usize, f32),
    Shared,
    None,
}

fn match_snippets(
    blocks: &[(usize, usize, String, String)],
    snippets: &[Vec<String>],
) -> Vec<Match> {
    let ratio = |a: &str, b: &str| similar::TextDiff::from_chars(a, b).ratio();
    let joined = |from: usize, n: usize| {
        squash(
            &snippets[from..from + n]
                .iter()
                .map(|s| s.join("\n"))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    };
    let mut used = HashSet::new();
    let mut out: Vec<Match> = Vec::new();
    let mut k = 0;
    while k < snippets.len() {
        let mut n = 1;
        if !blocks.iter().any(|b| ratio(&joined(k, 1), &b.2) >= 0.85) {
            n = (2..=snippets.len() - k)
                .find(|&n| blocks.iter().any(|b| ratio(&joined(k, n), &b.2) >= 0.85))
                .unwrap_or(1);
        }
        let want = joined(k, n);
        let best = blocks
            .iter()
            .enumerate()
            .filter(|(b, _)| !used.contains(b))
            .map(|(b, blk)| (b, ratio(&want, &blk.2)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, r)| *r >= 0.85);
        match best {
            Some((b, r)) => {
                used.insert(b);
                out.push(Match::Block(b, r));
                out.extend((1..n).map(|_| Match::Shared));
            }
            None => out.extend((0..n).map(|_| Match::None)),
        }
        k += n;
    }
    out
}

/// One code reference placed in a docx.
pub struct CodeRef {
    pub label: String,
    pub url: String,
    pub first_line: String,
    /// how alike the snippet and its code box were
    pub ratio: f32,
}

fn is_qr(e: &El) -> bool {
    e.find_all("asvg:svgBlip").len() == 1
        || e.find_all("wp:docPr")
            .iter()
            .any(|d| d.attr("name") == Some("Errata QR"))
}

impl Editable {
    /// Take out every errata QR code: its picture, the empty paragraph that
    /// held it, and the empty code lines added to make room for it.
    /// Returns how many came out.
    pub fn remove_qr_codes(&mut self) -> Result<usize, String> {
        let body = self.body_mut()?;
        let mut removed = 0;
        let mut i = 0;
        while i < body.kids.len() {
            let Node::El(p) = &mut body.kids[i] else {
                i += 1;
                continue;
            };
            let before = p.kids.len();
            p.kids
                .retain(|k| !matches!(k, Node::El(r) if r.name == "w:r" && is_qr(r)));
            let took = before - p.kids.len();
            if took == 0 {
                i += 1;
                continue;
            }
            removed += took;
            let style = doc::style_of(p);
            let empty = !p
                .kids
                .iter()
                .any(|k| matches!(k, Node::El(e) if e.name != "w:pPr"));
            if style.starts_with("F0-Figure") && empty {
                body.kids.remove(i);
                continue;
            }
            if style == "C0-CodeBlock" {
                // the block this QR sat in: drop the empty lines at its end
                let mut end = i;
                while end + 1 < body.kids.len()
                    && matches!(&body.kids[end + 1], Node::El(e) if e.name == "w:p" && doc::style_of(e) == "C0-CodeBlock")
                {
                    end += 1;
                }
                while end > i {
                    let blank = matches!(&body.kids[end], Node::El(e) if units(e).iter().all(|u| u.text.trim().is_empty()) && e.find_all("w:drawing").is_empty());
                    if !blank {
                        break;
                    }
                    body.kids.remove(end);
                    end -= 1;
                }
            }
            i += 1;
        }
        Ok(removed)
    }

    /// Put a code-reference line under the code box each snippet's code is
    /// in, as a tracked insertion: "Code 3a · <short link>", the short link
    /// linked to the snippet's full URL. Labels run in page order. Returns
    /// the references placed, and the snippets (first lines) no box matched.
    pub fn add_code_refs(
        &mut self,
        chapter: u32,
        snippets: &[(Vec<String>, String)],
        short_base: &str,
        author: &str,
        date: &str,
    ) -> Result<(Vec<CodeRef>, Vec<String>), String> {
        let styles = doc::style_names(&self.pkg)?;
        let id_of = |name: &str| {
            styles
                .iter()
                .find(|(_, n)| n.as_str() == name)
                .map(|(id, _)| id.clone())
                .ok_or(format!("no \"{name}\" style"))
        };
        let line_styles = crate::coderef::Styles {
            paragraph: id_of("P0 - Paragraph")?,
            url: id_of("CS - URL [PACKT]")?,
        };
        let existing = self
            .root
            .find_all("w:bookmarkStart")
            .iter()
            .filter(|b| b.attr("w:name").is_some_and(crate::coderef::is_bookmark))
            .count();
        if existing > 0 {
            return Err(format!(
                "this docx already has {existing} code reference(s); use docx renumber to update them"
            ));
        }
        let body = self.body_mut()?;
        let blocks = code_blocks(body);
        let lines: Vec<Vec<String>> = snippets.iter().map(|s| s.0.clone()).collect();
        let matches = match_snippets(&blocks, &lines);
        let mut unmatched = Vec::new();
        // (block, url) in page order
        let mut placed: Vec<(usize, String, f32)> = Vec::new();
        for (m, (snip, url)) in matches.iter().zip(snippets) {
            match m {
                Match::Block(b, r) => placed.push((*b, url.clone(), *r)),
                Match::Shared => {}
                Match::None => unmatched.push(snip.first().cloned().unwrap_or_default()),
            }
        }
        placed.sort_by_key(|(b, _, _)| blocks[*b].0);
        let mut refs = Vec::new();
        let mut paras: Vec<(usize, Node)> = Vec::new();
        for (k, (b, url, ratio)) in placed.iter().enumerate() {
            let label = crate::coderef::label(chapter, k);
            let rid = self.new_link(url)?;
            let bm = self.new_id();
            let tracked = crate::coderef::Tracked {
                author,
                date,
                ids: [self.new_id(), self.new_id(), self.new_id()],
            };
            let short = crate::coderef::repo_path(url);
            let xml = crate::coderef::paragraph_xml(
                &short,
                &rid,
                (&bm, &format!("coderef{}", k + 1)),
                &line_styles,
                Some(&tracked),
            );
            let wrapper = format!(
                "<x xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">{xml}</x>"
            );
            let mut p = xml::parse(&wrapper)?
                .kids
                .into_iter()
                .find_map(|k| match k {
                    Node::El(e) => Some(e),
                    _ => None,
                })
                .unwrap();
            strip_ns(&mut p);
            paras.push((blocks[*b].1, Node::El(p)));
            refs.push(CodeRef {
                label,
                url: url.clone(),
                first_line: blocks[*b].3.clone(),
                ratio: *ratio,
            });
        }
        let body = self.body_mut()?;
        for (at, node) in paras.into_iter().rev() {
            // the box's last line keeps with its reference
            if let Node::El(last) = &mut body.kids[at - 1] {
                set_keep_next(last, true);
            }
            body.kids.insert(at, node);
        }
        Ok((refs, unmatched))
    }

    /// Relabel every code reference by its order in the chapter: its label
    /// and short-link text (the link's target, the snippet's URL, stays).
    /// A line still inside its own pending insertion is rewritten in place;
    /// an accepted one is replaced as a tracked change. Returns (was, now).
    pub fn renumber_code_refs(
        &mut self,
        chapter: u32,
        short_base: &str,
        author: &str,
        date: &str,
    ) -> Result<Vec<(String, String)>, String> {
        let mut changes = Vec::new();
        let mut k = 0;
        let targets: Vec<(String, String)> = xml::parse(&self.rels)?
            .children()
            .filter_map(|r| Some((r.attr("Id")?.to_string(), r.attr("Target")?.to_string())))
            .collect();
        let body = self.body_mut()?;
        let paths = paragraph_paths(body);
        let mut todo = Vec::new();
        for path in paths {
            let p = get_mut(body, &path);
            if !p
                .find_all("w:bookmarkStart")
                .iter()
                .any(|b| b.attr("w:name").is_some_and(crate::coderef::is_bookmark))
            {
                continue;
            }
            let label = crate::coderef::label(chapter, k);
            k += 1;
            let url = p
                .find_all("w:hyperlink")
                .first()
                .and_then(|h| h.attr("r:id"))
                .and_then(|id| targets.iter().find(|(i, _)| i == id))
                .map(|(_, t)| t.clone())
                .unwrap_or_default();
            let want = crate::coderef::repo_path(&url);
            let have: String = units(p).iter().map(|u| u.text.as_str()).collect();
            if have != want {
                todo.push((path, label, have, want, url));
            }
        }
        for (path, label, have, want, url) in todo {
            let short = crate::coderef::repo_path(&url);
            let pending = {
                let body = self.body_mut()?;
                let p = get_mut(body, &path);
                p.path("w:pPr/w:rPr/w:ins").is_some()
            };
            let b = self.new_id();
            let ins = |id: &str, inner: Node| El {
                name: "w:ins".into(),
                attrs: vec![
                    ("w:id".into(), id.into()),
                    ("w:author".into(), author.into()),
                    ("w:date".into(), date.into()),
                ],
                kids: vec![inner],
            };
            let url_style = {
                let body = self.body_mut()?;
                let p = get_mut(body, &path);
                p.find_all("w:rStyle")
                    .first()
                    .and_then(|s| s.attr("w:val"))
                    .unwrap_or("CS-URLPACKT")
                    .to_string()
            };
            let link_run = El::new("w:r", &[])
                .with(Node::El(El::new("w:rPr", &[]).with(Node::El(El::new(
                    "w:rStyle",
                    &[("w:val", &url_style)],
                )))))
                .with(Node::El(
                    El::new("w:t", &[]).with(Node::Text(short.clone())),
                ));
            let body = self.body_mut()?;
            let p = get_mut(body, &path);
            // the old text goes: dropped if never accepted, else marked deleted
            let mut kids = Vec::new();
            for k in std::mem::take(&mut p.kids) {
                match k {
                    Node::El(e) if e.name == "w:hyperlink" => {
                        let mut h = e;
                        let old = std::mem::take(&mut h.kids);
                        for hk in old {
                            match hk {
                                Node::El(r) if r.name == "w:r" && !pending => {
                                    h.kids.push(Node::El(El {
                                        name: "w:del".into(),
                                        attrs: vec![
                                            ("w:id".into(), format!("\u{0}{}", 0)),
                                            ("w:author".into(), author.into()),
                                            ("w:date".into(), date.into()),
                                        ],
                                        kids: vec![Node::El(to_deleted(&r))],
                                    }))
                                }
                                Node::El(r) if r.name == "w:ins" || r.name == "w:r" => {}
                                other => h.kids.push(other),
                            }
                        }
                        h.kids.push(Node::El(if pending {
                            El::new("w:ins", &[]).with(Node::El(link_run.clone()))
                        } else {
                            ins(&b, Node::El(link_run.clone()))
                        }));
                        kids.push(Node::El(h));
                    }
                    Node::El(r) if r.name == "w:r" && !pending => kids.push(Node::El(El {
                        name: "w:del".into(),
                        attrs: vec![
                            ("w:id".into(), format!("\u{0}{}", 1)),
                            ("w:author".into(), author.into()),
                            ("w:date".into(), date.into()),
                        ],
                        kids: vec![Node::El(to_deleted(&r))],
                    })),
                    Node::El(r) if r.name == "w:ins" || r.name == "w:r" => {}
                    Node::El(e) if e.name == "w:bookmarkStart" => kids.push(Node::El(e)),
                    other => kids.push(other),
                }
            }
            p.kids = kids;
            // ids for the pending case's new insertions and the deletions
            let fill = |el: &mut El| {
                for e in el.descendants_mut_named("w:ins") {
                    if e.attr("w:id").is_none() {
                        e.attrs = vec![
                            ("w:id".into(), String::new()),
                            ("w:author".into(), author.into()),
                            ("w:date".into(), date.into()),
                        ];
                    }
                }
            };
            fill(p);
            changes.push((have, want));
        }
        // every new revision gets an unused id
        self.fix_blank_ids()?;
        Ok(changes)
    }

    /// Revision ids left empty or as placeholders get unused numbers.
    fn fix_blank_ids(&mut self) -> Result<(), String> {
        let mut need = 0;
        {
            let body = self.body_mut()?;
            fn count(el: &El, n: &mut usize) {
                if matches!(el.name.as_str(), "w:ins" | "w:del")
                    && el
                        .attr("w:id")
                        .is_some_and(|v| v.is_empty() || v.starts_with('\u{0}'))
                {
                    *n += 1;
                }
                for k in el.children() {
                    count(k, n);
                }
            }
            count(body, &mut need);
        }
        let ids: Vec<String> = (0..need).map(|_| self.new_id()).collect();
        let body = self.body_mut()?;
        fn assign(el: &mut El, ids: &mut std::vec::IntoIter<String>) {
            if matches!(el.name.as_str(), "w:ins" | "w:del")
                && el
                    .attr("w:id")
                    .is_some_and(|v| v.is_empty() || v.starts_with('\u{0}'))
                && let Some(id) = ids.next()
            {
                for (k, v) in &mut el.attrs {
                    if k == "w:id" {
                        *v = id.clone();
                    }
                }
            }
            for k in el.children_mut() {
                assign(k, ids);
            }
        }
        assign(body, &mut ids.into_iter());
        Ok(())
    }
}
