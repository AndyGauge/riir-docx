//! Code references: every code snippet that links to the companion code
//! gets a label numbered within its chapter, 3a, 3b, ... (21f is Chapter
//! 21's sixth), printed in a right-aligned line under its code box:
//!
//!     Code 3a · andygauge.github.io/riir/3a
//!
//! The short link is what prints. In the ebook the same text is a link
//! whose target is the full companion-code URL; the short link itself
//! resolves through a redirect page `docx site` generates for the riir
//! GitHub Pages repository.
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
    label: &str,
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
         <w:bookmarkStart w:id=\"{bm_id}\" w:name=\"{bm_name}\"/>{}\
         <w:hyperlink r:id=\"{rid}\" w:history=\"1\">{}</w:hyperlink><w:bookmarkEnd w:id=\"{bm_id}\"/></w:p>",
        styles.paragraph,
        ins(&id(1), &format!("<w:r><w:t xml:space=\"preserve\">Code {label} · </w:t></w:r>")),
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
    fn printed_link() {
        assert_eq!(
            printed(DEFAULT_SHORT_BASE, "3a"),
            "andygauge.github.io/riir/3a"
        );
    }
}
