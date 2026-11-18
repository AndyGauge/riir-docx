//! book.db at the repository root: the book's keywords and citations, kept
//! in step with the drafts.
//!
//! Hand-kept here (edit with `docx keyword ...`, `docx source ...`,
//! `docx claim ...`, `docx chapter ...`):
//!   keywords       the abbreviation definitions (abbr, long_form, kind, note)
//!   sources        everything the book cites, by a short id like `sudo-rs`
//!   claim_reviews  sentences the claim finder flagged that you dismissed
//!   chapters       which file each chapter is read from, in book order
//!
//! Rebuilt by every `docx sync` from the chapters themselves:
//!   paragraphs     the prose of every chapter, with ¶ numbers
//!   keyword_uses   every paragraph each abbreviation appears in
//!   citations      every [@source-id] marker, with its number in its chapter
//!   claims         sentences stating a figure or quote with no citation
//!   source_numbers each source's number in each chapter that cites it, now
//!                  and at the sync before, so a renumbering is reported
//!                  instead of happening silently
//!
//! Citation numbers restart in every chapter: a source's number is the
//! order of its first citation in that chapter, and each chapter's docx
//! lists its sources under "References" after the Summary.
//!
//! Sync also writes the text views kept in git: keywords/registry.md,
//! keywords/occurrences.csv, keywords/abbreviations.csv (generated now;
//! the database is the source), citations/registry.md, and
//! citations/code-refs.md.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::book::{self, ChapterSource, Para};
use crate::cite;
use crate::keywords::{self, Keyword};

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root")
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS chapters (
    number INTEGER PRIMARY KEY,
    path   TEXT NOT NULL,             -- relative to the repository root
    kind   TEXT NOT NULL CHECK (kind IN ('docx', 'markdown'))
);
CREATE TABLE IF NOT EXISTS keywords (
    abbr      TEXT PRIMARY KEY,
    long_form TEXT NOT NULL DEFAULT '',
    kind      TEXT NOT NULL CHECK (kind IN ('acronym', 'abbreviation', 'product', 'unit', 'ignore')),
    note      TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS sources (
    id        TEXT PRIMARY KEY CHECK (id GLOB '[a-z0-9]*' AND id NOT GLOB '*[^a-z0-9._-]*'),
    title     TEXT NOT NULL DEFAULT '',
    author    TEXT NOT NULL DEFAULT '',   -- as IEEE prints it: \"J. Aas\"; empty for an organization
    publisher TEXT NOT NULL DEFAULT '',   -- the organization or site: \"Prossimo\", \"MDN Web Docs\"
    url       TEXT NOT NULL DEFAULT '',
    published TEXT NOT NULL DEFAULT '',
    accessed  TEXT NOT NULL DEFAULT '',
    claim     TEXT NOT NULL DEFAULT '',   -- what the book uses it to support
    note      TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS claim_reviews (
    hash     TEXT PRIMARY KEY,
    status   TEXT NOT NULL CHECK (status IN ('dismissed')),
    reason   TEXT NOT NULL DEFAULT '',
    sentence TEXT NOT NULL,
    at       TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS paragraphs (
    chapter INTEGER NOT NULL, source TEXT NOT NULL, n INTEGER NOT NULL,
    style TEXT NOT NULL, text TEXT NOT NULL,
    PRIMARY KEY (chapter, source, n)
);
CREATE TABLE IF NOT EXISTS keyword_uses (
    abbr TEXT NOT NULL, chapter INTEGER NOT NULL, source TEXT NOT NULL, n INTEGER NOT NULL,
    expanded INTEGER NOT NULL, long_form_seen TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS citations (
    seq INTEGER PRIMARY KEY,           -- book order
    source_id TEXT NOT NULL, number INTEGER,   -- NULL: no such source
    chapter INTEGER NOT NULL, source TEXT NOT NULL, n INTEGER NOT NULL,
    sentence TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS claims (
    hash TEXT NOT NULL, chapter INTEGER NOT NULL, source TEXT NOT NULL, n INTEGER NOT NULL,
    kinds TEXT NOT NULL, sentence TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS source_numbers (
    chapter INTEGER NOT NULL, source_id TEXT NOT NULL,
    number INTEGER NOT NULL, previous INTEGER,
    PRIMARY KEY (chapter, source_id)
);
-- the book-wide numbers used before 2026-11-18, kept so a returned docx
-- still printing them can be tied back to its sources (`docx renumber`)
CREATE TABLE IF NOT EXISTS legacy_numbers (
    number INTEGER PRIMARY KEY, source_id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS code_refs (
    chapter INTEGER NOT NULL, label TEXT NOT NULL, url TEXT NOT NULL,
    source TEXT NOT NULL, n INTEGER NOT NULL,   -- n: the reference line's ¶ in a docx, 0 in Markdown
    previous TEXT,                               -- its label at the sync before, when that differed
    PRIMARY KEY (chapter, label)
);
CREATE TABLE IF NOT EXISTS syncs (at TEXT NOT NULL DEFAULT (datetime('now')), git_rev TEXT, summary TEXT);
";

pub struct Db {
    pub conn: Connection,
    pub root: PathBuf,
}

impl Db {
    pub fn open(path: Option<&Path>) -> Result<Db, String> {
        let root = repo_root();
        let path = path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.join("book.db"));
        let fresh = !path.exists();
        let conn = Connection::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        // numbers used to run through the whole book; that table had no chapter
        let book_wide = conn
            .prepare("SELECT 1 FROM pragma_table_info('source_numbers') WHERE name = 'source_id'")
            .and_then(|mut st| st.exists([]))
            .unwrap_or(false)
            && !conn
                .prepare("SELECT 1 FROM pragma_table_info('source_numbers') WHERE name = 'chapter'")
                .and_then(|mut st| st.exists([]))
                .unwrap_or(false);
        if book_wide {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS legacy_numbers (number INTEGER PRIMARY KEY, source_id TEXT NOT NULL);
                 INSERT OR IGNORE INTO legacy_numbers SELECT number, source_id FROM source_numbers;
                 DROP TABLE source_numbers",
            )
            .map_err(|e| e.to_string())?;
            eprintln!("Citation numbers now restart in every chapter; the next sync numbers them.");
        }
        conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        // IEEE references name the publisher apart from the author
        let has_publisher = conn
            .prepare("SELECT 1 FROM pragma_table_info('sources') WHERE name = 'publisher'")
            .and_then(|mut st| st.exists([]))
            .unwrap_or(false);
        if !has_publisher {
            conn.execute_batch("ALTER TABLE sources ADD COLUMN publisher TEXT NOT NULL DEFAULT ''")
                .map_err(|e| e.to_string())?;
        }
        let db = Db { conn, root };
        if fresh {
            db.seed()?;
            eprintln!("Created {}", path.display());
        }
        Ok(db)
    }

    /// A new database starts from keywords/abbreviations.csv and the
    /// chapter files CLAUDE.md names as canonical.
    fn seed(&self) -> Result<(), String> {
        let csv = self.root.join("keywords/abbreviations.csv");
        if let Ok(text) = std::fs::read_to_string(&csv) {
            for k in keywords::parse_csv(&text)? {
                self.conn
                    .execute("INSERT INTO keywords (abbr, long_form, kind, note) VALUES (?1, ?2, ?3, ?4)", params![k.abbr, k.long_form, k.kind, k.note])
                    .map_err(|e| format!("keyword {}: {e}", k.abbr))?;
            }
        }
        for n in 1..=5u32 {
            let turned_in = format!("turned in/B40915_{n:02}.docx");
            let path = if self.root.join(&turned_in).exists() {
                turned_in
            } else {
                format!("B40915_{n:02}.docx")
            };
            if self.root.join(&path).exists() {
                self.conn
                    .execute(
                        "INSERT OR IGNORE INTO chapters VALUES (?1, ?2, 'docx')",
                        params![n, path],
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// chapterN/ folders of numbered Markdown, past the docx chapters, join
    /// the book as they appear.
    fn discover_chapters(&self) -> Result<(), String> {
        let max_docx: u32 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(number), 0) FROM chapters WHERE kind = 'docx'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(&self.root)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(n) = name
                .strip_prefix("chapter")
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            if n > max_docx
                && entry.path().is_dir()
                && !book::markdown_files(&entry.path()).is_empty()
            {
                self.conn
                    .execute(
                        "INSERT OR IGNORE INTO chapters VALUES (?1, ?2, 'markdown')",
                        params![n, name],
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub fn chapters(&self) -> Result<Vec<(u32, String, String)>, String> {
        let mut st = self
            .conn
            .prepare("SELECT number, path, kind FROM chapters ORDER BY number")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())
    }

    pub fn keywords(&self) -> Result<Vec<Keyword>, String> {
        let mut st = self
            .conn
            .prepare("SELECT abbr, long_form, kind, note FROM keywords ORDER BY rowid")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| {
            Ok(Keyword {
                abbr: r.get(0)?,
                long_form: r.get(1)?,
                kind: r.get(2)?,
                note: r.get(3)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())
    }

    pub fn book(&self) -> Result<Vec<Para>, String> {
        self.discover_chapters()?;
        let mut paras = Vec::new();
        for (n, path, kind) in self.chapters()? {
            let full = self.root.join(&path);
            let source = if kind == "docx" {
                ChapterSource::Docx(full)
            } else {
                ChapterSource::Markdown(full)
            };
            paras.extend(book::read(n, &source).map_err(|e| format!("chapter {n} ({path}): {e}"))?);
        }
        Ok(paras)
    }

    pub fn source_ids(&self) -> Result<std::collections::HashSet<String>, String> {
        let mut st = self
            .conn
            .prepare("SELECT id FROM sources")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| r.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())
    }

    /// Where the short code-reference links resolve (meta key short_base).
    pub fn short_base(&self) -> Result<String, String> {
        let v: Option<String> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'short_base'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(v.unwrap_or_else(|| crate::coderef::DEFAULT_SHORT_BASE.to_string()))
    }

    pub fn source_urls(&self) -> Result<HashMap<String, String>, String> {
        let mut st = self
            .conn
            .prepare("SELECT id, url FROM sources")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())
    }

    /// The number of every source chapter `chapter` cites, in that chapter.
    pub fn numbers(&self, chapter: u32) -> Result<HashMap<String, u32>, String> {
        let mut st = self
            .conn
            .prepare("SELECT source_id, number FROM source_numbers WHERE chapter = ?1")
            .map_err(|e| e.to_string())?;
        st.query_map([chapter], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())
    }

    /// Every chapter's numbers, keyed by (chapter, source id).
    fn all_numbers(&self) -> Result<HashMap<(u32, String), u32>, String> {
        let mut st = self
            .conn
            .prepare("SELECT chapter, source_id, number FROM source_numbers")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())
    }

    /// The book-wide numbers used before numbering restarted per chapter.
    pub fn legacy_numbers(&self) -> Result<HashMap<u32, String>, String> {
        let mut st = self
            .conn
            .prepare("SELECT number, source_id FROM legacy_numbers")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())
    }

    /// The References for one docx, numbered from its own citations: the
    /// order of each source's first citation in the file. A citation whose
    /// source isn't in book.db is an error. Ids are book.db's spelling.
    pub fn file_references(&self, path: &Path) -> Result<Vec<cite::Reference>, String> {
        let paras = book::read(0, &ChapterSource::Docx(path.to_path_buf()))?;
        let spelled: HashMap<String, String> = self
            .source_ids()?
            .into_iter()
            .map(|id| (crate::edit::normalize_id(&id), id))
            .collect();
        let mut order: Vec<String> = Vec::new();
        for m in cite::markers(&paras) {
            let id = spelled
                .get(&m.source_id)
                .cloned()
                .ok_or_else(|| format!("a citation names {}, which isn't in book.db", m.source_id))?;
            if !order.contains(&id) {
                order.push(id);
            }
        }
        order
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                self.conn
                    .query_row(
                        "SELECT title, author, publisher, published, accessed, url FROM sources WHERE id = ?1",
                        [&id],
                        |r| {
                            Ok(cite::Reference {
                                number: i as u32 + 1,
                                id: id.clone(),
                                title: r.get(0)?,
                                author: r.get(1)?,
                                publisher: r.get(2)?,
                                published: r.get(3)?,
                                accessed: r.get(4)?,
                                url: r.get(5)?,
                            })
                        },
                    )
                    .map_err(|e| format!("{id}: {e}"))
            })
            .collect()
    }

    /// Chapter `chapter`'s References, in number order.
    pub fn references(&self, chapter: u32) -> Result<Vec<cite::Reference>, String> {
        let mut st = self
            .conn
            .prepare(
                "SELECT n.number, s.id, s.title, s.author, s.publisher, s.published, s.accessed, s.url
                   FROM source_numbers n JOIN sources s ON s.id = n.source_id
                  WHERE n.chapter = ?1 ORDER BY n.number",
            )
            .map_err(|e| e.to_string())?;
        st.query_map([chapter], |r| {
            Ok(cite::Reference {
                number: r.get(0)?,
                id: r.get(1)?,
                title: r.get(2)?,
                author: r.get(3)?,
                publisher: r.get(4)?,
                published: r.get(5)?,
                accessed: r.get(6)?,
                url: r.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())
    }
}

pub struct SyncReport {
    pub text: String,
    pub problems: usize,
}

fn git_rev(root: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn sync(db: &mut Db, write_files: bool) -> Result<SyncReport, String> {
    let mut paras = db.book()?;
    // a docx citation names its source in bookmark spelling (`_` for `-` and `.`)
    let spelled: HashMap<String, String> = db
        .source_ids()?
        .into_iter()
        .map(|id| (crate::edit::normalize_id(&id), id))
        .collect();
    for p in &mut paras {
        if p.text.contains("[@") {
            p.text = cite::MARKER_RE
                .replace_all(&p.text, |c: &regex::Captures| match spelled.get(&c[1]) {
                    Some(id) if !spelled.values().any(|v| v == &c[1]) => format!("[@{id}]"),
                    _ => c[0].to_string(),
                })
                .into_owned();
        }
    }
    let defs_list = db.keywords()?;
    let defs: BTreeMap<String, Keyword> = defs_list
        .iter()
        .map(|k| (k.abbr.clone(), k.clone()))
        .collect();
    let scan = keywords::scan(&paras, &defs);
    let kw_problems = keywords::problems(&paras, &defs, &scan);
    let markers = cite::markers(&paras);
    let claims = cite::claims(&paras);

    let sources: HashMap<String, (String, String)> = {
        let mut st = db
            .conn
            .prepare("SELECT id, title, url FROM sources")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?
    };
    let dismissed: HashMap<String, String> = {
        let mut st = db
            .conn
            .prepare("SELECT hash, reason FROM claim_reviews WHERE status = 'dismissed'")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?
    };

    // numbers restart in each chapter: order of each source's first
    // citation in that chapter
    let mut numbers: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for m in &markers {
        let list = numbers.entry(paras[m.para].chapter).or_default();
        if sources.contains_key(&m.source_id) && !list.contains(&m.source_id) {
            list.push(m.source_id.clone());
        }
    }
    let number_of = |chapter: u32, id: &str| {
        numbers
            .get(&chapter)
            .and_then(|l| l.iter().position(|s| s == id))
            .map(|i| i as u32 + 1)
    };
    let previous = db.all_numbers()?;

    // code references, chapter by chapter, labelled in order
    let mut code_refs = Vec::new();
    for (n, path, kind) in db.chapters()? {
        let full = db.root.join(&path);
        let source = if kind == "docx" {
            ChapterSource::Docx(full)
        } else {
            ChapterSource::Markdown(full)
        };
        code_refs
            .extend(book::code_refs(n, &source).map_err(|e| format!("chapter {n} ({path}): {e}"))?);
    }
    let old_labels: HashMap<(u32, String), String> = {
        let mut st = db
            .conn
            .prepare("SELECT chapter, url, label FROM code_refs")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?
    };
    // (chapter, source, was, now)
    let renumbered: Vec<(u32, String, u32, u32)> = numbers
        .iter()
        .flat_map(|(&ch, ids)| ids.iter().enumerate().map(move |(i, id)| (ch, id, i as u32 + 1)))
        .filter_map(|(ch, id, now)| {
            previous
                .get(&(ch, id.clone()))
                .filter(|&&p| p != now)
                .map(|&p| (ch, id.clone(), p, now))
        })
        .collect();

    let tx = db.conn.transaction().map_err(|e| e.to_string())?;
    let e = |e: rusqlite::Error| e.to_string();
    tx.execute("DELETE FROM code_refs", []).map_err(e)?;
    {
        let mut ins = tx
            .prepare("INSERT OR REPLACE INTO code_refs VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
            .map_err(e)?;
        for c in &code_refs {
            let prev = old_labels
                .get(&(c.chapter, c.url.clone()))
                .filter(|l| **l != c.label);
            ins.execute(params![
                c.chapter, c.label, c.url, c.source, c.n as i64, prev
            ])
            .map_err(e)?;
        }
    }
    tx.execute_batch("DELETE FROM paragraphs; DELETE FROM keyword_uses; DELETE FROM citations; DELETE FROM claims; DELETE FROM source_numbers;").map_err(e)?;
    {
        let mut ins = tx
            .prepare("INSERT INTO paragraphs VALUES (?1, ?2, ?3, ?4, ?5)")
            .map_err(e)?;
        for p in &paras {
            ins.execute(params![p.chapter, p.source, p.n as i64, p.style, p.text])
                .map_err(e)?;
        }
        let mut ins = tx
            .prepare("INSERT INTO keyword_uses VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
            .map_err(e)?;
        for (abbr, uses) in &scan.uses {
            for u in uses {
                let p = &paras[u.para];
                ins.execute(params![
                    abbr,
                    p.chapter,
                    p.source,
                    p.n as i64,
                    u.expanded,
                    u.long_form_seen
                ])
                .map_err(e)?;
            }
        }
        let mut ins = tx.prepare("INSERT INTO citations (source_id, number, chapter, source, n, sentence) VALUES (?1, ?2, ?3, ?4, ?5, ?6)").map_err(e)?;
        for m in &markers {
            let p = &paras[m.para];
            let number = number_of(p.chapter, &m.source_id);
            ins.execute(params![
                m.source_id,
                number,
                p.chapter,
                p.source,
                p.n as i64,
                m.sentence
            ])
            .map_err(e)?;
        }
        let mut ins = tx
            .prepare("INSERT INTO claims VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
            .map_err(e)?;
        for c in &claims {
            let p = &paras[c.para];
            ins.execute(params![
                c.hash,
                p.chapter,
                p.source,
                p.n as i64,
                c.kinds.join(","),
                c.sentence
            ])
            .map_err(e)?;
        }
        let mut ins = tx
            .prepare("INSERT INTO source_numbers VALUES (?1, ?2, ?3, ?4)")
            .map_err(e)?;
        for (&ch, ids) in &numbers {
            for (i, id) in ids.iter().enumerate() {
                ins.execute(params![ch, id, i as u32 + 1, previous.get(&(ch, id.clone()))])
                    .map_err(e)?;
            }
        }
    }

    let unknown: Vec<&cite::Marker> = markers
        .iter()
        .filter(|m| !sources.contains_key(&m.source_id))
        .collect();
    let open_claims: Vec<&cite::Claim> = claims
        .iter()
        .filter(|c| !dismissed.contains_key(&c.hash))
        .collect();
    let mut summary = format!(
        "{} paragraphs in {} chapters. Keywords: {} problem(s). Citations: {} marker(s) to {} source(s), {} unknown id(s). Claims without a citation: {} open, {} dismissed.",
        paras.len(),
        paras
            .iter()
            .map(|p| p.chapter)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        kw_problems.len(),
        markers.len(),
        numbers.values().flatten().collect::<std::collections::HashSet<_>>().len(),
        unknown.len(),
        open_claims.len(),
        claims.len() - open_claims.len()
    );
    for (ch, id, was, now) in &renumbered {
        write!(summary, "\nRenumbered: Ch. {ch} {id} [{was}] → [{now}]").unwrap();
    }
    let chapters_with_refs = code_refs
        .iter()
        .map(|c| c.chapter)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    write!(
        summary,
        "\nCode references: {} in {chapters_with_refs} chapter(s).",
        code_refs.len()
    )
    .unwrap();
    for c in &code_refs {
        if let Some(old) = old_labels
            .get(&(c.chapter, c.url.clone()))
            .filter(|l| **l != c.label)
        {
            write!(
                summary,
                "\nRelabelled: code {old} → {} ({})",
                c.label, c.source
            )
            .unwrap();
        }
    }
    tx.execute(
        "INSERT INTO syncs (git_rev, summary) VALUES (?1, ?2)",
        params![git_rev(&db.root), summary],
    )
    .map_err(e)?;
    tx.commit().map_err(e)?;

    if write_files {
        let kw = db.root.join("keywords");
        let write = |path: PathBuf, text: String| {
            std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
        };
        write(
            kw.join("registry.md"),
            keywords::registry_md(&paras, &defs, &scan, &kw_problems),
        )?;
        write(
            kw.join("occurrences.csv"),
            keywords::occurrences_csv(&paras, &defs, &scan),
        )?;
        write(
            kw.join("abbreviations.csv"),
            keywords::definitions_csv(&defs_list),
        )?;
        write(
            db.root.join("citations/registry.md"),
            citation_registry(db, &paras, &unknown, &open_claims, &renumbered)?,
        )?;
        write(
            db.root.join("citations/code-refs.md"),
            code_ref_registry(&code_refs, &db.short_base()?),
        )?;
    }

    let mut text = summary;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for p in &kw_problems {
        *counts.entry(p.kind).or_default() += 1;
    }
    for (kind, n) in counts {
        write!(text, "\n{n:4}  {kind}").unwrap();
    }
    for m in &unknown {
        let p = &paras[m.para];
        write!(
            text,
            "\nunknown source [@{}] at {}",
            m.source_id,
            keywords::loc(p)
        )
        .unwrap();
    }
    Ok(SyncReport {
        text,
        problems: kw_problems.len() + unknown.len(),
    })
}

fn citation_registry(
    db: &Db,
    paras: &[Para],
    unknown: &[&cite::Marker],
    open_claims: &[&cite::Claim],
    renumbered: &[(u32, String, u32, u32)],
) -> Result<String, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut out = String::from(
        "# Citations in the book\n\nGenerated by `docx sync` from `book.db`. Don't edit this file: add a source\n\
         with `docx source add`, cite it in the prose as `[@source-id]` right after\n\
         the claim, then run `docx sync`. Numbers restart in every chapter, in\n\
         order of each source's first citation there; a source cited again in the\n\
         same chapter keeps its number. Each chapter's docx lists its sources under\n\
         \"References\" after the Summary.\n",
    );
    if !renumbered.is_empty() {
        out.push_str("\n## Renumbered at the last sync\n\n");
        for (ch, id, was, now) in renumbered {
            writeln!(out, "- Ch. {ch} `{id}`: [{was}] → [{now}]").unwrap();
        }
    }

    out.push_str("\n## References by chapter\n");
    let mut st = db
        .conn
        .prepare(
            "SELECT n.chapter, n.number, s.id, s.title, s.url,
                    (SELECT group_concat(c.source || ' ¶' || c.n, '; ')
                       FROM citations c WHERE c.source_id = s.id AND c.chapter = n.chapter)
               FROM source_numbers n JOIN sources s ON s.id = n.source_id
              ORDER BY n.chapter, n.number",
        )
        .map_err(e)?;
    let rows: Vec<(u32, u32, String, String, String, Option<String>)> = st
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?;
    if rows.is_empty() {
        out.push_str("\nNone cited yet.\n");
    }
    let mut chapter = 0;
    for (ch, n, id, title, url, at) in rows {
        if ch != chapter {
            chapter = ch;
            writeln!(out, "\n### Chapter {ch}\n\n| # | Source | Cited at |\n|---|---|---|").unwrap();
        }
        let name = if title.is_empty() {
            format!("`{id}`")
        } else {
            format!("`{id}` {title}")
        };
        let name = if url.is_empty() {
            format!("{name} **(no URL)**")
        } else {
            format!("[{name}]({url})")
        };
        writeln!(
            out,
            "| {n} | {} | {} |",
            name.replace('|', "\\|"),
            at.unwrap_or_default()
        )
        .unwrap();
    }

    let mut st = db.conn.prepare("SELECT id, claim FROM sources WHERE id NOT IN (SELECT source_id FROM source_numbers) ORDER BY id").map_err(e)?;
    let unused: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?;
    writeln!(out, "\n## Sources not cited anywhere ({})\n", unused.len()).unwrap();
    if unused.is_empty() {
        out.push_str("None.\n");
    }
    for (id, claim) in unused {
        let claim = if claim.is_empty() {
            String::new()
        } else {
            format!(": {claim}")
        };
        writeln!(out, "- `{id}`{claim}").unwrap();
    }

    writeln!(out, "\n## Markers naming no source ({})\n", unknown.len()).unwrap();
    if unknown.is_empty() {
        out.push_str("None.\n");
    }
    for m in unknown {
        writeln!(
            out,
            "- `[@{}]` at {}: {}",
            m.source_id,
            keywords::loc(&paras[m.para]),
            m.sentence
        )
        .unwrap();
    }

    writeln!(
        out,
        "\n## Sentences that may need a citation ({})\n\nA figure, date, or quotation with no `[@...]` after it. Cite it, or\n`docx claim dismiss <id> --reason \"...\"` if it needs none.\n",
        open_claims.len()
    )
    .unwrap();
    let mut chapter = 0;
    for c in open_claims {
        let p = &paras[c.para];
        if p.chapter != chapter {
            chapter = p.chapter;
            writeln!(out, "\n### Chapter {chapter}\n").unwrap();
        }
        writeln!(
            out,
            "- `{}` {} ¶{} ({}): {}",
            c.hash,
            p.source,
            p.n,
            c.kinds.join(", "),
            c.sentence
        )
        .unwrap();
    }
    Ok(out)
}

fn code_ref_registry(refs: &[book::CodeRef], base: &str) -> String {
    let mut out = String::from(
        "# Code references in the book\n\nGenerated by `docx sync` from `book.db`. Each linked snippet's label, the\n\
         short link printed under its code box, and the full URL that link (and the\n\
         redirect page `docx site` generates for it) leads to.\n",
    );
    let mut chapter = 0;
    for c in refs {
        if c.chapter != chapter {
            chapter = c.chapter;
            write!(out, "\n## Chapter {chapter}\n\n| Code | Short link | Full URL | Where |\n|---|---|---|---|\n").unwrap();
        }
        let at = if c.n > 0 {
            format!("{} ¶{}", c.source, c.n)
        } else {
            c.source.clone()
        };
        writeln!(
            out,
            "| {} | {} | {} | {} |",
            c.label,
            crate::coderef::printed(base, &c.label),
            c.url,
            at
        )
        .unwrap();
    }
    if refs.is_empty() {
        out.push_str("\nNone yet.\n");
    }
    out
}

/// One redirect page per code reference, plus an index, for the GitHub
/// Pages repository the short links resolve through.
pub fn write_site(db: &Db, out: &Path) -> Result<usize, String> {
    let mut st = db
        .conn
        .prepare("SELECT chapter, label, url FROM code_refs ORDER BY chapter, length(label), label")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(u32, String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let w = |p: PathBuf, s: String| -> Result<(), String> {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(&p, s).map_err(|e| format!("{}: {e}", p.display()))
    };
    let mut index = String::from(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>Rewrite It in Rust: code references</title>\n</head>\n<body>\n<h1>Rewrite It in Rust: code references</h1>\n<ul>\n",
    );
    for (_, label, url) in &rows {
        w(
            out.join(label).join("index.html"),
            crate::coderef::redirect_html(label, url),
        )?;
        let u = quick_xml::escape::escape(url.as_str());
        writeln!(
            index,
            "<li><a href=\"{label}/\">{label}</a>: <a href=\"{u}\">{u}</a></li>"
        )
        .unwrap();
    }
    index.push_str("</ul>\n</body>\n</html>\n");
    w(out.join("index.html"), index)?;
    // serve the pages as they are, no Jekyll build
    w(out.join(".nojekyll"), String::new())?;
    Ok(rows.len())
}

pub fn dismiss(db: &Db, hash: &str, reason: &str) -> Result<String, String> {
    let row: Option<(String, String)> = db
        .conn
        .query_row(
            "SELECT hash, sentence FROM claims WHERE hash = ?1 LIMIT 1",
            params![hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let (hash, sentence) =
        row.ok_or_else(|| format!("no flagged sentence {hash} (run docx sync?)"))?;
    db.conn
        .execute(
            "INSERT INTO claim_reviews (hash, status, reason, sentence) VALUES (?1, 'dismissed', ?2, ?3)
             ON CONFLICT (hash) DO UPDATE SET status = 'dismissed', reason = excluded.reason, at = datetime('now')",
            params![hash, reason, sentence],
        )
        .map_err(|e| e.to_string())?;
    Ok(sentence)
}
