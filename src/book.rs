//! The whole book's prose, in reading order, from wherever each chapter
//! currently lives: a docx (Chapters 1 to 5, canonical once they came back
//! hand-edited) or a chapterN/ folder of numbered Markdown files.
//!
//! Docx chapters: accepted text, numbered with the same ¶N as `docx text`
//! and `docx review`, up to the "References" heading after the Summary. Code (C0-*) and headings (HS-*) are kept out of
//! `prose`, and inline-code runs are left out of it.
//!
//! Markdown chapters: ¶N counts the prose blocks of each file, after the
//! "# Section Target" block, HTML comments, fenced code, and heading lines
//! are removed. Inline code and ** are left out of `prose`.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::doc;

pub struct Para {
    pub chapter: u32,
    /// file name for a docx chapter, `chapterN/file.md` for Markdown
    pub source: String,
    pub n: usize,
    pub style: String,
    /// accepted text as written, citation markers included
    pub text: String,
    /// what prose checks read: no code, no inline code, no headings
    pub prose: String,
    pub is_prose: bool,
}

pub enum ChapterSource {
    Docx(PathBuf),
    Markdown(PathBuf),
}

static COMMENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
static FENCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?sm)^```.*?^```[^\n]*$").unwrap());
static HEADING_LINE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^#.*$").unwrap());
static BLANK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\s*\n").unwrap());
static INLINE_CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`[^`]*`").unwrap());
/// A callout marker (`> [!TIP]`, `> [!NOTE]`): builder syntax, not prose.
static CALLOUT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[![A-Z]+\]").unwrap());
static NUMBERED_FILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+)[a-z]?-.*\.md$").unwrap());

/// Numbered Markdown files of a chapter folder, in reading order.
pub fn markdown_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<(u32, String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?.to_string();
            let n = NUMBERED_FILE_RE.captures(&name)?[1].parse().ok()?;
            Some((n, name, p))
        })
        .collect();
    files.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    files.into_iter().map(|f| f.2).collect()
}

/// A docx citation (a bookmarked `[n]`) as the `[@source]` marker the rest
/// of the tool reads. The id is still in its bookmark spelling (`_` for
/// `-` and `.`); sync maps it back to the source.
fn with_markers(text: &str, cites: &[(String, usize)]) -> String {
    let mut text = text.to_string();
    for (name, at) in cites.iter().rev() {
        let Some(id) = crate::edit::bookmark_source(name) else {
            continue;
        };
        let byte = text.char_indices().nth(*at).map_or(text.len(), |(b, _)| b);
        let rest = &text[byte..];
        // a bookmark may also take in the space Word left before the number
        let ws = rest.len() - rest.trim_start_matches(' ').len();
        let len = if rest[ws..].starts_with('[') {
            rest[ws..].find(']').filter(|&j| j <= 6).map_or(0, |j| ws + j + 1)
        } else {
            0
        };
        text.replace_range(byte..byte + len, &format!("[@{id}]"));
    }
    text
}

pub fn read(chapter: u32, source: &ChapterSource) -> Result<Vec<Para>, String> {
    match source {
        ChapterSource::Docx(path) => {
            let ch = doc::read(path)?;
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            // the References after the Summary are the tool's own output, not prose
            Ok(ch
                .paragraphs
                .into_iter()
                .take_while(|p| {
                    !(p.style == "HS - Heading 1" && p.accepted.trim() == crate::cite::REFERENCES)
                })
                .map(|p| {
                    let is_prose =
                        !(p.style_id.starts_with("C0-") || p.style_id.starts_with("HS-"));
                    Para {
                        chapter,
                        source: name.clone(),
                        n: p.n,
                        style: p.style,
                        text: with_markers(&p.accepted, &p.cites).trim().to_string(),
                        prose: if is_prose {
                            p.prose.trim().to_string()
                        } else {
                            String::new()
                        },
                        is_prose,
                    }
                })
                .collect())
        }
        ChapterSource::Markdown(dir) => {
            let folder = dir.file_name().unwrap().to_string_lossy().into_owned();
            let mut out = Vec::new();
            for f in markdown_files(dir) {
                let raw =
                    std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
                let raw = if raw.trim_start().starts_with("# Section Target") {
                    raw.split_once("\n---\n")
                        .map(|(_, b)| b.to_string())
                        .unwrap_or_default()
                } else {
                    raw
                };
                let raw = COMMENT_RE.replace_all(&raw, "");
                let raw = FENCE_RE.replace_all(&raw, "");
                let raw = HEADING_LINE_RE.replace_all(&raw, "");
                let raw = CALLOUT_RE.replace_all(&raw, "");
                let source = format!("{folder}/{}", f.file_name().unwrap().to_string_lossy());
                let mut n = 0;
                for block in BLANK_RE.split(&raw) {
                    let text = block.trim();
                    let prose = INLINE_CODE_RE
                        .replace_all(block, "")
                        .replace("**", "")
                        .replace("__", "")
                        .replace('*', "")
                        .trim()
                        .to_string();
                    if prose.is_empty() {
                        continue;
                    }
                    n += 1;
                    out.push(Para {
                        chapter,
                        source: source.clone(),
                        n,
                        style: "markdown".into(),
                        text: text.to_string(),
                        prose,
                        is_prose: true,
                    });
                }
            }
            Ok(out)
        }
    }
}

/// One code reference: its label, the snippet's full URL, and where it is.
pub struct CodeRef {
    pub chapter: u32,
    pub label: String,
    pub url: String,
    pub source: String,
    pub n: usize,
}

/// A chapter's code references in order: the reference lines in a docx,
/// the errata markers in Markdown. Labels come from that order.
pub fn code_refs(chapter: u32, source: &ChapterSource) -> Result<Vec<CodeRef>, String> {
    let found: Vec<(String, String, usize)> = match source {
        ChapterSource::Docx(path) => {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            doc::read(path)?
                .paragraphs
                .into_iter()
                .filter_map(|p| Some((p.code_ref?, name.clone(), p.n)))
                .collect()
        }
        ChapterSource::Markdown(dir) => crate::build::errata_snippets(dir)?
            .into_iter()
            .map(|(_, url, file)| (url, file, 0))
            .collect(),
    };
    Ok(found
        .into_iter()
        .enumerate()
        .map(|(k, (url, source, n))| CodeRef {
            chapter,
            label: crate::coderef::label(chapter, k),
            url,
            source,
            n,
        })
        .collect())
}
