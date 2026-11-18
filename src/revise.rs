//! `docx revise`: a list of edits applied to a returned chapter as tracked
//! changes, the way a reviewer would make them, into a new file. The
//! edits are a JSON file, so a pass over a chapter (a preamble, section
//! references by title, a Summary, figures) can be read and rerun, not a
//! one-off script.
//!
//! Every edit finds its paragraph by a piece of its text (`para`) that
//! must appear in exactly one paragraph, read with tracked changes
//! accepted, as `docx text` prints it. Edits apply in order, so a later
//! edit can find a paragraph an earlier one inserted.
//!
//! ```json
//! [
//!   {"op": "replace", "para": "That is Heading 4.", "old": "Heading 4",
//!    "new": [["Painting the Labels on a Second Canvas", "CS - ChapterReference [PACKT]"]]},
//!   {"op": "insert", "para": "Nothing jumps.", "text": " Figure 4.5 shows it."},
//!   {"op": "insert", "para": "One array read.", "after": "One array",
//!    "text": [" (see ", ["rgba_for", "CS - InlineCode [PACKT]"], ")"]},
//!   {"op": "paragraphs", "after": "Each of those is", "add": [
//!     {"style": "P0 - Paragraph", "text": "This chapter covers the following:"},
//!     {"style": "L1 - Bullet", "text": "The palette"}]},
//!   {"op": "delete", "para": "TL;DR:"},
//!   {"op": "figure", "after": "One array read.", "image": "fig-5-1.png",
//!    "caption": "Figure 5.1: The 256-entry palette", "callout": " Figure 5.1 shows all 256."}
//! ]
//! ```
//!
//! Text is a string, or a list of pieces: a string, or `[text, character
//! style]`. Styles are named as Word shows them (`L1 - Bullet`) or by id
//! (`L1-Bullet`). Replaced and inserted text takes the character
//! formatting of the text around it unless a piece names a style.
//! `paragraphs` takes `after` or `before`. `image` is relative to the
//! edits file. A figure prints 5.5" wide (the text column) unless
//! `width_in` says otherwise; `callout`, if given, is appended to the
//! `after` paragraph first. `caption` does the same for an image already
//! in the docx (the paragraph right after `after`): it restyles that
//! paragraph as a Packt figure, as a tracked formatting change, and adds
//! the caption and callout.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{Editable, get_mut, paragraph_paths, rename_placeholder, split, to_deleted, units};
use crate::doc;
use crate::xml::{El, Node};

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Piece {
    Plain(String),
    Styled(String, String),
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Text {
    One(String),
    Pieces(Vec<Piece>),
}

impl Text {
    fn pieces(&self) -> Vec<(String, Option<String>)> {
        match self {
            Text::One(s) => vec![(s.clone(), None)],
            Text::Pieces(ps) => ps
                .iter()
                .map(|p| match p {
                    Piece::Plain(s) => (s.clone(), None),
                    Piece::Styled(s, st) => (s.clone(), Some(st.clone())),
                })
                .collect(),
        }
    }
}

#[derive(Deserialize)]
pub struct NewPara {
    pub style: String,
    pub text: Text,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Op {
    /// `old` (once in the paragraph) deleted, `new` (if any) in its place
    Replace {
        para: String,
        old: String,
        #[serde(default)]
        new: Option<Text>,
    },
    /// `text` right after `after` (once in the paragraph), or at its end
    Insert {
        para: String,
        #[serde(default)]
        after: Option<String>,
        text: Text,
    },
    /// new paragraphs after (or before) the one `after`/`before` finds
    Paragraphs {
        #[serde(default)]
        after: Option<String>,
        #[serde(default)]
        before: Option<String>,
        add: Vec<NewPara>,
    },
    /// the whole paragraph, mark included
    Delete { para: String },
    Figure {
        after: String,
        image: PathBuf,
        caption: String,
        #[serde(default)]
        callout: Option<String>,
        #[serde(default)]
        alt: Option<String>,
        #[serde(default)]
        width_in: Option<f64>,
    },
    /// An image already in the docx, in the paragraph right after the one
    /// `after` finds: restyled as a Packt figure (tracked), given a
    /// caption, and `callout` appended to `after`
    Caption {
        after: String,
        caption: String,
        #[serde(default)]
        callout: Option<String>,
    },
}

impl Op {
    pub fn describe(&self) -> String {
        let short = |s: &str| s.chars().take(50).collect::<String>();
        match self {
            Op::Replace { para, old, .. } => {
                format!("replace \"{}\" in \"{}\"", short(old), short(para))
            }
            Op::Insert { para, .. } => format!("insert into \"{}\"", short(para)),
            Op::Paragraphs { after, before, add } => format!(
                "{} paragraph(s) {} \"{}\"",
                add.len(),
                if after.is_some() { "after" } else { "before" },
                short(after.as_deref().or(before.as_deref()).unwrap_or(""))
            ),
            Op::Delete { para } => format!("delete \"{}\"", short(para)),
            Op::Figure { caption, .. } => format!("figure \"{}\"", short(caption)),
            Op::Caption { caption, .. } => format!("caption \"{}\"", short(caption)),
        }
    }
}

/// Parts the edits add to the package besides document.xml.
#[derive(Default)]
pub struct Extra {
    media: Vec<(String, Vec<u8>)>,
}

const IMAGE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const EMU_PER_IN: f64 = 914_400.0;

fn para_text(p: &El) -> String {
    units(p).iter().map(|u| u.text.as_str()).collect()
}

impl Editable {
    fn style_id(&self, name: &str) -> Result<String, String> {
        let styles = doc::style_names(&self.pkg)?;
        if styles.contains_key(name) {
            return Ok(name.to_string());
        }
        styles
            .iter()
            .find(|(_, n)| n.as_str() == name)
            .map(|(id, _)| id.clone())
            .ok_or_else(|| format!("no style named \"{name}\" in this docx"))
    }

    /// Path to the one body paragraph whose accepted text contains `needle`.
    fn find_para(&mut self, needle: &str) -> Result<Vec<usize>, String> {
        let body = self.body_mut()?;
        let hits: Vec<Vec<usize>> = paragraph_paths(body)
            .into_iter()
            .filter(|path| para_text(get_mut(body, path)).contains(needle))
            .collect();
        match hits.len() {
            1 => Ok(hits.into_iter().next().unwrap()),
            0 => Err(format!("no paragraph contains \"{needle}\"")),
            n => Err(format!(
                "{n} paragraphs contain \"{needle}\"; give more of the text"
            )),
        }
    }

    fn tracked(&mut self, name: &str, author: &str, date: &str) -> El {
        let id = self.new_id();
        El::new(
            name,
            &[("w:id", &id), ("w:author", author), ("w:date", date)],
        )
    }

    /// Runs for `text`: a piece with a style gets that character style,
    /// one without gets `template` (the formatting of the text around it).
    fn runs(&self, text: &Text, template: Option<&El>) -> Result<Vec<Node>, String> {
        let mut out = Vec::new();
        for (t, style) in text.pieces() {
            let mut r = El::new("w:r", &[]);
            if let Some(s) = &style {
                let id = self.style_id(s)?;
                r.kids.push(Node::El(
                    El::new("w:rPr", &[]).with(Node::El(El::new("w:rStyle", &[("w:val", &id)]))),
                ));
            } else if let Some(rpr) = template {
                r.kids.push(Node::El(rpr.clone()));
            }
            r.kids.push(Node::El(
                El::new("w:t", &[("xml:space", "preserve")]).with(Node::Text(t)),
            ));
            out.push(Node::El(r));
        }
        Ok(out)
    }

    /// Cut the paragraph at `path` so a boundary between its top-level
    /// children falls at character `at` of its accepted text. Returns the
    /// index of the first child after the cut.
    fn cut(&mut self, path: &[usize], at: usize) -> Result<usize, String> {
        let mut fresh = 0usize;
        let idx = {
            let p = get_mut(self.body_mut()?, path);
            let us = units(p);
            let total = us.last().map_or(0, |u| u.start + u.len);
            if us.is_empty() {
                p.kids.len()
            } else if at == 0 {
                us[0].path[0]
            } else if at >= total {
                us.last().unwrap().path[0] + 1
            } else {
                let u = us
                    .iter()
                    .find(|u| u.start < at && at <= u.start + u.len)
                    .ok_or("no text at that position")?;
                let off = (u.is_text && at < u.start + u.len).then(|| at - u.start);
                let i = u.path[0];
                let Node::El(child) = &p.kids[i] else {
                    unreachable!()
                };
                let (l, r) = split(child, &u.path[1..], off, &mut fresh)?;
                let had_left = l.is_some();
                let mut repl: Vec<Node> = l.into_iter().map(Node::El).collect();
                repl.extend(r.map(Node::El));
                p.kids.splice(i..=i, repl);
                if had_left { i + 1 } else { i }
            }
        };
        for n in 0..fresh {
            let id = self.new_id();
            rename_placeholder(self.body_mut()?, n, &id);
        }
        Ok(idx)
    }

    /// Character range of `needle`, which must appear once in the paragraph.
    fn char_range(&mut self, path: &[usize], needle: &str) -> Result<(usize, usize), String> {
        let text = para_text(get_mut(self.body_mut()?, path));
        let found: Vec<usize> = text.match_indices(needle).map(|(i, _)| i).collect();
        match found.as_slice() {
            [i] => {
                let start = text[..*i].chars().count();
                Ok((start, start + needle.chars().count()))
            }
            [] => Err(format!("\"{needle}\" isn't in that paragraph")),
            _ => Err(format!(
                "\"{needle}\" appears {} times in that paragraph",
                found.len()
            )),
        }
    }

    fn del_wrap(&mut self, run: &El, author: &str, date: &str) -> El {
        self.tracked("w:del", author, date)
            .with(Node::El(to_deleted(run)))
    }

    fn replace(
        &mut self,
        para: &str,
        old: &str,
        new: Option<&Text>,
        author: &str,
        date: &str,
    ) -> Result<(), String> {
        let path = self.find_para(para)?;
        let (s, e) = self.char_range(&path, old)?;
        let mut b = self.cut(&path, e)?;
        let before = get_mut(self.body_mut()?, &path).kids.len();
        let a = self.cut(&path, s)?;
        b += get_mut(self.body_mut()?, &path).kids.len() - before;
        let range: Vec<Node> = get_mut(self.body_mut()?, &path).kids[a..b].to_vec();
        let mut template = None;
        let mut out: Vec<Node> = Vec::new();
        for k in &range {
            match k {
                Node::El(r) if r.name == "w:r" => {
                    if template.is_none() {
                        template = r.child("w:rPr").cloned();
                    }
                    if r.find_all("w:t").is_empty() && r.find_all("w:tab").is_empty() {
                        out.push(k.clone());
                    } else {
                        out.push(Node::El(self.del_wrap(r, author, date)));
                    }
                }
                Node::El(ins) if ins.name == "w:ins" => {
                    // a pending insertion: the deletion goes inside it
                    let mut ins = ins.clone();
                    for kid in ins.kids.iter_mut() {
                        if let Node::El(r) = kid
                            && r.name == "w:r"
                        {
                            if template.is_none() {
                                template = r.child("w:rPr").cloned();
                            }
                            let r = r.clone();
                            *kid = Node::El(self.del_wrap(&r, author, date));
                        }
                    }
                    out.push(Node::El(ins));
                }
                Node::El(x) if x.find_all("w:t").is_empty() => out.push(k.clone()),
                Node::El(x) => {
                    return Err(format!(
                        "\"{old}\" runs through a <{}>; replace a smaller piece",
                        x.name
                    ));
                }
                Node::Text(_) => {}
            }
        }
        if let Some(t) = new {
            let mut ins = self.tracked("w:ins", author, date);
            ins.kids = self.runs(t, template.as_ref())?;
            out.push(Node::El(ins));
        }
        get_mut(self.body_mut()?, &path).kids.splice(a..b, out);
        Ok(())
    }

    fn insert(
        &mut self,
        para: &str,
        after: Option<&str>,
        text: &Text,
        author: &str,
        date: &str,
    ) -> Result<(), String> {
        let path = self.find_para(para)?;
        let at = match after {
            Some(a) => self.char_range(&path, a)?.1,
            None => usize::MAX,
        };
        let i = self.cut(&path, at)?;
        // formatting of the last run before the insertion point
        let template = {
            let p = get_mut(self.body_mut()?, &path);
            p.kids[..i].iter().rev().find_map(|k| match k {
                Node::El(e) if e.name == "w:r" && !e.find_all("w:t").is_empty() => {
                    Some(e.child("w:rPr").cloned())
                }
                Node::El(e) => e
                    .find_all("w:r")
                    .into_iter()
                    .rev()
                    .find(|r| !r.find_all("w:t").is_empty())
                    .map(|r| r.child("w:rPr").cloned()),
                _ => None,
            })
        }
        .flatten();
        let mut ins = self.tracked("w:ins", author, date);
        ins.kids = self.runs(text, template.as_ref())?;
        get_mut(self.body_mut()?, &path)
            .kids
            .insert(i, Node::El(ins));
        Ok(())
    }

    /// A new paragraph, its mark and its content tracked as inserted.
    fn new_paragraph(
        &mut self,
        style: &str,
        content: Vec<Node>,
        author: &str,
        date: &str,
    ) -> Result<El, String> {
        let id = self.style_id(style)?;
        let mark = self.tracked("w:ins", author, date);
        let ppr = El::new("w:pPr", &[])
            .with(Node::El(El::new("w:pStyle", &[("w:val", &id)])))
            .with(Node::El(El::new("w:rPr", &[]).with(Node::El(mark))));
        let mut ins = self.tracked("w:ins", author, date);
        ins.kids = content;
        Ok(El::new("w:p", &[]).with(Node::El(ppr)).with(Node::El(ins)))
    }

    fn place(&mut self, anchor: &str, before: bool, paras: Vec<El>) -> Result<(), String> {
        let path = self.find_para(anchor)?;
        let (parent, last) = path.split_at(path.len() - 1);
        let at = if before { last[0] } else { last[0] + 1 };
        get_mut(self.body_mut()?, parent)
            .kids
            .splice(at..at, paras.into_iter().map(Node::El));
        Ok(())
    }

    fn paragraphs(
        &mut self,
        after: Option<&str>,
        before: Option<&str>,
        add: &[NewPara],
        author: &str,
        date: &str,
    ) -> Result<(), String> {
        let (anchor, is_before) = match (after, before) {
            (Some(a), None) => (a, false),
            (None, Some(b)) => (b, true),
            _ => return Err("paragraphs takes exactly one of after or before".into()),
        };
        let mut paras = Vec::new();
        for np in add {
            let runs = self.runs(&np.text, None)?;
            paras.push(self.new_paragraph(&np.style, runs, author, date)?);
        }
        self.place(anchor, is_before, paras)
    }

    fn delete(&mut self, para: &str, author: &str, date: &str) -> Result<(), String> {
        let path = self.find_para(para)?;
        self.delete_at(&path, author, date)
    }

    /// Delete the paragraph at `path`, its text and its mark, as tracked.
    fn delete_at(&mut self, path: &[usize], author: &str, date: &str) -> Result<(), String> {
        let path = path.to_vec();
        let kids = get_mut(self.body_mut()?, &path).kids.clone();
        let mut out = Vec::with_capacity(kids.len());
        for k in kids {
            match &k {
                Node::El(r) if r.name == "w:r" => {
                    let r = r.clone();
                    out.push(Node::El(self.del_wrap(&r, author, date)));
                }
                Node::El(ins) if ins.name == "w:ins" => {
                    let mut ins = ins.clone();
                    for kid in ins.kids.iter_mut() {
                        if let Node::El(r) = kid
                            && r.name == "w:r"
                        {
                            let r = r.clone();
                            *kid = Node::El(self.del_wrap(&r, author, date));
                        }
                    }
                    out.push(Node::El(ins));
                }
                _ => out.push(k),
            }
        }
        let mark = self.tracked("w:del", author, date);
        let p = get_mut(self.body_mut()?, &path);
        p.kids = out;
        if p.child("w:pPr").is_none() {
            p.kids.insert(0, Node::El(El::new("w:pPr", &[])));
        }
        let ppr = p.children_mut().find(|e| e.name == "w:pPr").unwrap();
        if ppr.child("w:rPr").is_none() {
            ppr.kids.push(Node::El(El::new("w:rPr", &[])));
        }
        let rpr = ppr.children_mut().find(|e| e.name == "w:rPr").unwrap();
        // a mark someone inserted and not yet accepted keeps its w:ins;
        // the schema puts w:del right after it
        let at = rpr
            .kids
            .iter()
            .position(|k| matches!(k, Node::El(e) if e.name == "w:ins"))
            .map_or(0, |i| i + 1);
        rpr.kids.insert(at, Node::El(mark));
        Ok(())
    }

    /// Write `refs` as the chapter's References after the Summary: a
    /// "References" heading and one "P0 - Paragraph" entry per source,
    /// `[n] Author. Title. Date. ` then the URL as a link, all tracked as
    /// inserted at the end of the body. A References section already there
    /// (an earlier run's) is left alone if it says the same thing, and
    /// otherwise deleted as a tracked change before the new one goes in.
    /// Returns whether anything changed.
    pub fn write_references(
        &mut self,
        refs: &[crate::cite::Reference],
        author: &str,
        date: &str,
    ) -> Result<bool, String> {
        let heading = self.style_id("HS - Heading 1")?;
        let body = self.body_mut()?;
        // the section already there: its heading to the end of the body
        let top: Vec<Vec<usize>> = paragraph_paths(body)
            .into_iter()
            .filter(|p| p.len() == 1)
            .collect();
        let start = top.iter().position(|path| {
            let p = get_mut(body, path);
            p.path("w:pPr/w:pStyle").and_then(|s| s.attr("w:val")) == Some(heading.as_str())
                && para_text(p).trim() == crate::cite::REFERENCES
        });
        let old: Vec<(Vec<usize>, String)> = match start {
            Some(i) => top[i..]
                .iter()
                .map(|path| (path.clone(), para_text(get_mut(body, path))))
                .filter(|(_, t)| !t.trim().is_empty())
                .collect(),
            None => Vec::new(),
        };
        let mut want: Vec<String> = Vec::new();
        if !refs.is_empty() {
            want.push(crate::cite::REFERENCES.to_string());
            want.extend(refs.iter().map(|r| r.text()));
        }
        let have: Vec<String> = old.iter().map(|(_, t)| t.trim().to_string()).collect();
        if have == want {
            return Ok(false);
        }
        // our own list, never accepted, is simply replaced; anything else
        // (accepted, or someone else's) is deleted as a tracked change
        fn only_ours(e: &El, author: &str, inside: bool) -> bool {
            match e.name.as_str() {
                "w:r" => inside,
                "w:ins" => {
                    let ours = e.attr("w:author") == Some(author);
                    e.children().all(|c| only_ours(c, author, ours))
                }
                "w:pPr" => e
                    .path("w:rPr/w:ins")
                    .is_some_and(|i| i.attr("w:author") == Some(author)),
                _ => e.children().all(|c| only_ours(c, author, inside)),
            }
        }
        let body = self.body_mut()?;
        let ours = old.iter().all(|(path, _)| {
            let p = get_mut(body, path);
            p.child("w:pPr").is_some() && only_ours(p, author, false)
        });
        for (path, _) in old.iter().rev() {
            if ours {
                let (parent, last) = path.split_at(path.len() - 1);
                get_mut(self.body_mut()?, parent).kids.remove(last[0]);
            } else {
                self.delete_at(path, author, date)?;
            }
        }
        if refs.is_empty() {
            return Ok(true);
        }

        let url_style = self.style_id("CS - URL [PACKT]")?;
        let run = |text: &str, style: Option<&str>| {
            let mut r = El::new("w:r", &[]);
            if let Some(s) = style {
                r.kids.push(Node::El(
                    El::new("w:rPr", &[]).with(Node::El(El::new("w:rStyle", &[("w:val", s)]))),
                ));
            }
            r.kids.push(Node::El(
                El::new("w:t", &[("xml:space", "preserve")]).with(Node::Text(text.to_string())),
            ));
            Node::El(r)
        };
        let mut paras = vec![self.new_paragraph(
            "HS - Heading 1",
            vec![run(crate::cite::REFERENCES, None)],
            author,
            date,
        )?];
        for r in refs {
            let mut p = self.new_paragraph("P0 - Paragraph", vec![run(&r.lead(), None)], author, date)?;
            // left-aligned, as docx build writes them: P0 is justified. In
            // pPr, w:jc comes after w:pStyle and before w:rPr
            if let Some(ppr) = p.children_mut().find(|e| e.name == "w:pPr") {
                ppr.kids.insert(1, Node::El(El::new("w:jc", &[("w:val", "left")])));
            }
            if !r.url.is_empty() {
                // the link wraps the insertion; Word's schema has no link inside w:ins
                let rid = self.new_link(&r.url)?;
                let mut ins = self.tracked("w:ins", author, date);
                ins.kids.push(run(&r.url, Some(&url_style)));
                p.kids.push(Node::El(
                    El::new("w:hyperlink", &[("r:id", &rid), ("w:history", "1")]).with(Node::El(ins)),
                ));
            }
            paras.push(p);
        }
        let body = self.body_mut()?;
        let at = body
            .kids
            .iter()
            .rposition(|k| matches!(k, Node::El(e) if e.name == "w:sectPr"))
            .unwrap_or(body.kids.len());
        body.kids.splice(at..at, paras.into_iter().map(Node::El));
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn figure(
        &mut self,
        after: &str,
        image: &Path,
        caption: &str,
        callout: Option<&str>,
        alt: Option<&str>,
        width_in: Option<f64>,
        extra: &mut Extra,
        author: &str,
        date: &str,
    ) -> Result<(), String> {
        let bytes = std::fs::read(image).map_err(|e| format!("{}: {e}", image.display()))?;
        let info = crate::image::info(&bytes)?;
        let file = image
            .file_name()
            .and_then(|f| f.to_str())
            .ok_or("image has no file name")?
            .to_string();
        let media = format!("word/media/{file}");
        if self.pkg.bytes(&media).is_some() || extra.media.iter().any(|(m, _)| *m == media) {
            return Err(format!("{media} is already in this docx; rename the image"));
        }
        // fail on a missing anchor before changing anything
        self.find_para(after)?;
        if let Some(c) = callout {
            self.insert(after, None, &Text::One(c.to_string()), author, date)?;
        }
        extra.media.push((media, bytes));
        let rid = self.new_rel(IMAGE_REL, &format!("media/{file}"), false)?;
        let cx = (width_in.unwrap_or(5.5) * EMU_PER_IN).round() as u64;
        let cy = (cx as f64 * info.px_h as f64 / info.px_w as f64).round() as u64;
        let (cx, cy) = (cx.to_string(), cy.to_string());
        let doc_pr = self.new_id();
        let name = caption.split(':').next().unwrap_or(caption).to_string();
        let descr = alt.map(str::to_string).unwrap_or_else(|| {
            caption
                .split_once(": ")
                .map_or(caption, |(_, d)| d)
                .to_string()
        });
        let a_ns = "http://schemas.openxmlformats.org/drawingml/2006/main";
        let pic_ns = "http://schemas.openxmlformats.org/drawingml/2006/picture";
        let el = |n: &str, at: &[(&str, &str)], kids: Vec<El>| {
            let mut e = El::new(n, at);
            e.kids.extend(kids.into_iter().map(Node::El));
            e
        };
        let size = |n: &str| El::new(n, &[("cx", &cx), ("cy", &cy)]);
        let pic = el(
            "pic:pic",
            &[("xmlns:pic", pic_ns)],
            vec![
                el(
                    "pic:nvPicPr",
                    &[],
                    vec![
                        El::new("pic:cNvPr", &[("id", "0"), ("name", &file)]),
                        El::new("pic:cNvPicPr", &[]),
                    ],
                ),
                el(
                    "pic:blipFill",
                    &[],
                    vec![
                        El::new("a:blip", &[("r:embed", &rid)]),
                        el("a:stretch", &[], vec![El::new("a:fillRect", &[])]),
                    ],
                ),
                el(
                    "pic:spPr",
                    &[],
                    vec![
                        el(
                            "a:xfrm",
                            &[],
                            vec![El::new("a:off", &[("x", "0"), ("y", "0")]), size("a:ext")],
                        ),
                        el(
                            "a:prstGeom",
                            &[("prst", "rect")],
                            vec![El::new("a:avLst", &[])],
                        ),
                    ],
                ),
            ],
        );
        let inline = el(
            "wp:inline",
            &[
                ("distT", "0"),
                ("distB", "0"),
                ("distL", "0"),
                ("distR", "0"),
            ],
            vec![
                size("wp:extent"),
                El::new(
                    "wp:effectExtent",
                    &[("l", "0"), ("t", "0"), ("r", "0"), ("b", "0")],
                ),
                El::new(
                    "wp:docPr",
                    &[("id", &doc_pr), ("name", &name), ("descr", &descr)],
                ),
                el(
                    "wp:cNvGraphicFramePr",
                    &[],
                    vec![El::new(
                        "a:graphicFrameLocks",
                        &[("xmlns:a", a_ns), ("noChangeAspect", "1")],
                    )],
                ),
                el(
                    "a:graphic",
                    &[("xmlns:a", a_ns)],
                    vec![el("a:graphicData", &[("uri", pic_ns)], vec![pic])],
                ),
            ],
        );
        let run = el("w:r", &[], vec![el("w:drawing", &[], vec![inline])]);
        let fig = self.new_paragraph("F0-FigurePACKT", vec![Node::El(run)], author, date)?;
        let cap_runs = self.runs(&Text::One(caption.to_string()), None)?;
        let cap = self.new_paragraph("F0-FigureCaptionPACKT", cap_runs, author, date)?;
        self.place(after, false, vec![fig, cap])
    }

    /// Caption the image in the paragraph after the one `after` finds.
    fn caption(
        &mut self,
        after: &str,
        caption: &str,
        callout: Option<&str>,
        author: &str,
        date: &str,
    ) -> Result<(), String> {
        let path = self.find_para(after)?;
        let (parent, last) = path.split_at(path.len() - 1);
        let img_at = last[0] + 1;
        let fig_style = self.style_id("F0-FigurePACKT")?;
        let change = self.tracked("w:pPrChange", author, date);
        {
            let container = get_mut(self.body_mut()?, parent);
            let Some(Node::El(img)) = container.kids.get_mut(img_at) else {
                return Err("no paragraph follows it".into());
            };
            if img.name != "w:p" || img.find_all("w:drawing").is_empty() {
                return Err("the paragraph after it holds no image".into());
            }
            if img.child("w:pPr").is_none() {
                img.kids.insert(0, Node::El(El::new("w:pPr", &[])));
            }
            let ppr = img.children_mut().find(|e| e.name == "w:pPr").unwrap();
            // what the paragraph's properties were, for the tracked change
            let mut old = El::new("w:pPr", &[]);
            old.kids = ppr
                .kids
                .iter()
                .filter(|k| {
                    !matches!(k, Node::El(e) if matches!(e.name.as_str(), "w:rPr" | "w:sectPr" | "w:pPrChange"))
                })
                .cloned()
                .collect();
            ppr.kids
                .retain(|k| !matches!(k, Node::El(e) if matches!(e.name.as_str(), "w:pStyle" | "w:pPrChange" | "w:jc" | "w:ind")));
            ppr.kids
                .insert(0, Node::El(El::new("w:pStyle", &[("w:val", &fig_style)])));
            // w:pPrChange is the last child of w:pPr, after w:rPr
            ppr.kids.push(Node::El(change.with(Node::El(old))));
        }
        if let Some(c) = callout {
            self.insert(after, None, &Text::One(c.to_string()), author, date)?;
        }
        let cap_runs = self.runs(&Text::One(caption.to_string()), None)?;
        let cap = self.new_paragraph("F0-FigureCaptionPACKT", cap_runs, author, date)?;
        get_mut(self.body_mut()?, parent)
            .kids
            .insert(img_at + 1, Node::El(cap));
        Ok(())
    }

    /// Apply `ops` in order. `base` is where image paths are relative to.
    pub fn revise(
        &mut self,
        ops: &[Op],
        base: &Path,
        author: &str,
        date: &str,
    ) -> Result<Extra, String> {
        let mut extra = Extra::default();
        for (n, op) in ops.iter().enumerate() {
            let r = match op {
                Op::Replace { para, old, new } => {
                    self.replace(para, old, new.as_ref(), author, date)
                }
                Op::Insert { para, after, text } => {
                    self.insert(para, after.as_deref(), text, author, date)
                }
                Op::Paragraphs { after, before, add } => {
                    self.paragraphs(after.as_deref(), before.as_deref(), add, author, date)
                }
                Op::Delete { para } => self.delete(para, author, date),
                Op::Caption {
                    after,
                    caption,
                    callout,
                } => self.caption(after, caption, callout.as_deref(), author, date),
                Op::Figure {
                    after,
                    image,
                    caption,
                    callout,
                    alt,
                    width_in,
                } => self.figure(
                    after,
                    &base.join(image),
                    caption,
                    callout.as_deref(),
                    alt.as_deref(),
                    *width_in,
                    &mut extra,
                    author,
                    date,
                ),
            };
            r.map_err(|e| format!("edit {} ({}): {e}", n + 1, op.describe()))?;
        }
        self.check_ids()?;
        Ok(extra)
    }

    /// Word refuses a file where two revisions share an id.
    fn check_ids(&self) -> Result<(), String> {
        let mut seen = HashSet::new();
        for e in self.root.descendants() {
            if matches!(e.name.as_str(), "w:ins" | "w:del")
                && let Some(id) = e.attr("w:id")
                && !seen.insert(id)
            {
                return Err(format!("revision id {id} is used twice"));
            }
        }
        Ok(())
    }

    /// Save, with any media the edits added and their content types.
    pub fn save_with(&self, out: &Path, extra: &Extra) -> Result<(), String> {
        let mut xml = self.prolog.clone();
        self.root.write(&mut xml);
        let mut parts: HashMap<&str, Vec<u8>> =
            HashMap::from([("word/document.xml", xml.into_bytes())]);
        if self.rels_changed {
            parts.insert(
                "word/_rels/document.xml.rels",
                self.rels.clone().into_bytes(),
            );
        }
        if !extra.media.is_empty() {
            let mut ct = String::from_utf8_lossy(
                self.pkg
                    .bytes("[Content_Types].xml")
                    .ok_or("no [Content_Types].xml")?,
            )
            .into_owned();
            for (m, _) in &extra.media {
                let ext = m.rsplit('.').next().unwrap_or("png").to_lowercase();
                let lower = ct.to_lowercase();
                if !lower.contains(&format!("extension=\"{ext}\"")) {
                    let mime = match ext.as_str() {
                        "jpg" | "jpeg" => "image/jpeg".to_string(),
                        _ => format!("image/{ext}"),
                    };
                    let at = ct
                        .find("<Default ")
                        .or_else(|| ct.find("<Override "))
                        .ok_or("[Content_Types].xml has no entries")?;
                    ct.insert_str(
                        at,
                        &format!("<Default Extension=\"{ext}\" ContentType=\"{mime}\"/>"),
                    );
                }
            }
            parts.insert("[Content_Types].xml", ct.into_bytes());
        }
        self.pkg.write(out, &parts, &extra.media)
    }
}
