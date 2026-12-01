//! Code references: every code snippet that links to the companion code
//! gets a label numbered within its chapter, 3a, 3b, ... (21f is Chapter
//! 21's sixth), printed in a right-aligned line under its code box:
//!
//!     chapter3/viz-core/Cargo.toml#L7
//!
//! The path from the repository root is what prints, and it is a link
//! to the full companion-code URL. The short links
//! (andygauge.github.io/riir/3a) still resolve through the redirect
//! pages `docx site` generates, but are no longer printed.
//!
//! In a docx the line is marked by a Word bookmark named `coderef<k>`
//! (invisible in Word), so `docx sync` finds it and its link again.

use std::fmt::Write as _;

use quick_xml::escape::escape;

/// Where the redirect pages are served from: the printed links are this
/// plus a label.
pub const DEFAULT_SHORT_BASE: &str = "https://andygauge.github.io/riir/";

/// The label for a chapter's `k`th reference (0-based): 3a ... 3z, 3aa, 3ab, ...
pub fn label(chapter: u32, k: usize) -> String {
    let mut letters = String::new();
    let mut n = k + 1;
    while n > 0 {
        n -= 1;
        letters.insert(0, (b'a' + (n % 26) as u8) as char);
        n /= 26;
    }
    format!("{chapter}{letters}")
}

/// The short link as printed: no scheme.
pub fn printed(base: &str, label: &str) -> String {
    format!(
        "{}{label}",
        base.trim_start_matches("https://")
            .trim_start_matches("http://")
    )
}

/// The text printed for a snippet: its path from the repository root,
/// with the line range, e.g. `chapter12/crate/src/lib.rs#L1-L10`. The
/// link behind it is the full companion-code URL.
pub fn repo_path(url: &str) -> String {
    match url.split_once("/blob/") {
        Some((_, rest)) => match rest.split_once('/') {
            Some((_branch, path)) => path.to_string(),
            None => rest.to_string(),
        },
        None => url.to_string(),
    }
}

/// A paragraph that reads as a reference line, the path alone,
/// whether or not it kept its bookmark. Word for the web drops the
/// bookmark and turns the link into a `HYPERLINK` field.
pub fn is_line(text: &str) -> bool {
    let t = text.trim();
    let Some(rest) = t.strip_prefix("chapter") else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with('/') && !t.contains(' ')
}

/// The target of a `HYPERLINK "url"` field instruction.
pub fn field_target(instr: &str) -> Option<String> {
    let rest = instr.trim().strip_prefix("HYPERLINK")?.trim_start();
    let rest = rest.strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_string())
}

pub fn is_bookmark(name: &str) -> bool {
    name.strip_prefix("coderef")
        .is_some_and(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()))
}

/// Style ids the line uses, looked up in the document's own styles.
pub struct Styles {
    pub paragraph: String,
    pub url: String,
}

/// A tracked insertion's identity, when the line goes into a returned docx.
pub struct Tracked<'a> {
    pub author: &'a str,
    pub date: &'a str,
    /// three unused annotation ids: paragraph mark, label run, link run
    pub ids: [String; 3],
}

/// The reference line as a `<w:p>`: "Code 3a · " then the short link,
/// which links to `rid` (the full URL's relationship).
pub fn paragraph_xml(
    short: &str,
    rid: &str,
    bookmark: (&str, &str),
    styles: &Styles,
    tracked: Option<&Tracked>,
) -> String {
    let (bm_id, bm_name) = bookmark;
    let ins = |id: &str, inner: &str| match tracked {
        Some(t) => format!(
            "<w:ins w:id=\"{id}\" w:author=\"{}\" w:date=\"{}\">{inner}</w:ins>",
            escape(t.author),
            t.date
        ),
        None => inner.to_string(),
    };
    let mark = match tracked {
        Some(t) => format!(
            "<w:rPr><w:ins w:id=\"{}\" w:author=\"{}\" w:date=\"{}\"/></w:rPr>",
            t.ids[0],
            escape(t.author),
            t.date
        ),
        None => String::new(),
    };
    let id = |i: usize| tracked.map_or(String::new(), |t| t.ids[i].clone());
    let mut p = String::new();
    write!(
        p,
        "<w:p><w:pPr><w:pStyle w:val=\"{}\"/><w:spacing w:before=\"0\"/><w:jc w:val=\"right\"/>{mark}</w:pPr>\
         <w:bookmarkStart w:id=\"{bm_id}\" w:name=\"{bm_name}\"/>\
         <w:hyperlink r:id=\"{rid}\" w:history=\"1\">{}</w:hyperlink><w:bookmarkEnd w:id=\"{bm_id}\"/></w:p>",
        styles.paragraph,
        ins(&id(2), &format!("<w:r><w:rPr><w:rStyle w:val=\"{}\"/></w:rPr><w:t>{}</w:t></w:r>", styles.url, escape(short))),
    )
    .unwrap();
    p
}

/// A redirect page for one short link.
pub fn redirect_html(label: &str, url: &str) -> String {
    let u = escape(url);
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>Code {label}: Rewrite It in Rust</title>\n\
         <meta http-equiv=\"refresh\" content=\"0; url={u}\">\n<link rel=\"canonical\" href=\"{u}\">\n\
         <script>location.replace({:?});</script>\n</head>\n<body>\n\
         <p>Code {label} from <em>Rewrite It in Rust</em> is at <a href=\"{u}\">{u}</a>.</p>\n</body>\n</html>\n",
        url
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(label(1, 0), "1a");
        assert_eq!(label(21, 5), "21f");
        assert_eq!(label(3, 25), "3z");
        assert_eq!(label(3, 26), "3aa");
        assert_eq!(label(3, 27), "3ab");
    }

    #[test]
    fn repo_paths() {
        assert_eq!(
            repo_path("https://github.com/PacktPublishing/Rewrite-it-in-Rust_Andrew-Gauger/blob/main/chapter12/crate/src/lib.rs#L1-L10"),
            "chapter12/crate/src/lib.rs#L1-L10"
        );
    }

    #[test]
    fn printed_link() {
        assert_eq!(
            printed(DEFAULT_SHORT_BASE, "3a"),
            "andygauge.github.io/riir/3a"
        );
    }

    #[test]
    fn lines_without_bookmarks() {
        assert!(is_line("chapter12/crate/src/lib.rs#L1-L10 "));
        assert!(!is_line("chapter 12 is long"));
        assert!(!is_line("chapter12 covers this"));
        assert_eq!(
            field_target(r#" HYPERLINK "https://x.test/a.rs#L7" "#).as_deref(),
            Some("https://x.test/a.rs#L7")
        );
    }
}
