//! Reads and writes the book's chapter docx files, and keeps book.db (the
//! keywords and citations) in step with the drafts.
//!
//!   docx review <file.docx>    what's pending after review: comment threads,
//!                              tracked changes, captionless figures
//!   docx text <file.docx>      every paragraph as `¶N [style] text`
//!   docx build <chapterN/> "<Title>"
//!                              the chapter's Markdown into chapterN/NN-Title.docx,
//!                              citation markers numbered from book.db
//!   docx sync                  re-read the whole book into book.db and rewrite
//!                              the keyword and citation registries
//!   docx keyword|source|claim|chapter ...
//!                              edit what book.db keeps by hand
//!
//! Run any of them through cargo from the repository root:
//!   cargo run --release --manifest-path scripts/docx/Cargo.toml -- sync

mod book;
mod build;
mod cite;
mod coderef;
mod db;
mod doc;
mod edit;
mod image;
mod keywords;
mod review;
mod xml;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use rusqlite::params;

#[derive(Parser)]
#[command(
    name = "docx",
    about = "Chapter docx files, keywords, and citations for Rewrite It in Rust"
)]
struct Cli {
    /// database to use instead of book.db at the repository root
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// What's pending in a chapter that came back from review
    Review {
        file: PathBuf,
        /// keep one reviewer's comments and changes (substring match)
        #[arg(long)]
        author: Option<String>,
        /// include resolved comment threads
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
        /// Markdown the docx was built from, to find edits made before Track Changes
        #[arg(long)]
        baseline: Option<String>,
        #[arg(long, default_value = "HEAD")]
        rev: String,
    },
    /// Every paragraph as `¶N [style] text`, tracked changes accepted
    Text {
        file: PathBuf,
        /// tracked changes rejected instead
        #[arg(long)]
        original: bool,
        #[arg(long)]
        json: bool,
    },
    /// Build chapterN/NN-Chapter Title.docx from the chapter's Markdown
    Build {
        chapter_dir: PathBuf,
        title: String,
        #[arg(long)]
        number: Option<u32>,
        /// build even with code lines wider than the 70 characters a code
        /// block holds (they wrap in print)
        #[arg(long)]
        allow_wide: bool,
    },
    /// Add citations to a returned docx as tracked changes, into a new file
    Cite {
        file: PathBuf,
        /// where to write the cited copy (the original is never changed)
        #[arg(long)]
        out: PathBuf,
        /// "¶N|text the marker goes right after|source-id", once per citation
        #[arg(long = "add", required = true)]
        adds: Vec<String>,
        /// name the tracked changes are recorded under
        #[arg(long, default_value = "andrewgauger")]
        author: String,
        /// the chapter this file is (default: the chapter book.db reads from FILE)
        #[arg(long)]
        chapter: Option<u32>,
    },
    /// Apply a JSON file of edits (replace, insert, paragraphs, delete,
    /// figure) to a returned docx as tracked changes, into a new file. See
    /// src/revise.rs for the format.
    Revise {
        file: PathBuf,
        /// the edits, a JSON array; image paths are relative to it
        #[arg(long)]
        edits: PathBuf,
        /// where to write the revised copy (the original is never changed)
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = "andrewgauger")]
        author: String,
    },
    /// Number a docx's citations from 1 in their order in the file, and
    /// write its References after the Summary, as tracked changes
    Renumber {
        file: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = "andrewgauger")]
        author: String,
    },
    /// Replace a docx chapter's QR codes with code-reference lines (3a, 3b,
    /// ...) under each linked snippet, from the Markdown it was written from
    CodeRefs {
        file: PathBuf,
        /// the chapter folder with the errata markers
        #[arg(long)]
        from: PathBuf,
        #[arg(long)]
        chapter: u32,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = "andrewgauger")]
        author: String,
    },
    /// Write the short-link redirect pages for every code reference
    Site {
        /// folder to write (the riir GitHub Pages repository's working copy)
        #[arg(long)]
        out: PathBuf,
    },
    /// Re-read the whole book into book.db and rewrite the registries
    Sync {
        /// update the database only, don't rewrite the registry files
        #[arg(long)]
        no_write: bool,
        /// exit 1 if there's a keyword problem or a marker naming no source
        #[arg(long)]
        check: bool,
    },
    /// Abbreviation definitions
    Keyword {
        #[command(subcommand)]
        action: KeywordAction,
    },
    /// Everything the book cites
    Source {
        #[command(subcommand)]
        action: SourceAction,
    },
    /// Sentences that may need a citation
    Claims {
        #[arg(long)]
        chapter: Option<u32>,
        /// include dismissed ones
        #[arg(long)]
        all: bool,
    },
    /// Dismiss or reopen a flagged sentence
    Claim {
        #[command(subcommand)]
        action: ClaimAction,
    },
    /// Which file each chapter is read from
    Chapter {
        #[command(subcommand)]
        action: ChapterAction,
    },
}

#[derive(Subcommand)]
enum KeywordAction {
    List,
    Add {
        abbr: String,
        #[arg(long, default_value = "")]
        long_form: String,
        #[arg(long, value_parser = keywords::KINDS)]
        kind: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    Set {
        abbr: String,
        #[arg(long)]
        long_form: Option<String>,
        #[arg(long, value_parser = keywords::KINDS)]
        kind: Option<String>,
        #[arg(long)]
        note: Option<String>,
    },
    Rm {
        abbr: String,
    },
}

#[derive(clap::Args)]
struct SourceFields {
    #[arg(long)]
    title: Option<String>,
    /// as IEEE prints it: initials and surname ("J. Aas", "A. Jakubowicz and
    /// T. Pereira"); leave it out for an organization
    #[arg(long)]
    author: Option<String>,
    /// the organization or site ("Prossimo", "MDN Web Docs")
    #[arg(long)]
    publisher: Option<String>,
    #[arg(long)]
    url: Option<String>,
    #[arg(long)]
    published: Option<String>,
    #[arg(long)]
    accessed: Option<String>,
    /// what the book uses it to support
    #[arg(long)]
    claim: Option<String>,
    #[arg(long)]
    note: Option<String>,
}

#[derive(Subcommand)]
enum SourceAction {
    List,
    Show {
        id: String,
    },
    Add {
        /// short lowercase id, cited as [@id]: letters, digits, . _ -
        id: String,
        #[command(flatten)]
        fields: SourceFields,
    },
    Set {
        id: String,
        #[command(flatten)]
        fields: SourceFields,
    },
    Rm {
        id: String,
    },
}

#[derive(Subcommand)]
enum ClaimAction {
    Dismiss {
        id: String,
        #[arg(long)]
        reason: String,
    },
    Reopen {
        id: String,
    },
}

#[derive(Subcommand)]
enum ChapterAction {
    List,
    /// read chapter N from a docx file or a chapterN/ Markdown folder
    Set {
        number: u32,
        path: String,
    },
}

/// Bookmark the citations a Word round trip left unmarked (see
/// `Editable::adopt_citations`). Fails, naming them, if any printed `[n]`
/// in the prose still can't be tied to a source, rather than report a
/// file whose numbers it can't read as already right.
fn adopt(db: &db::Db, ed: &mut edit::Editable) -> Result<Vec<String>, String> {
    let urls = db.source_urls()?;
    let by_url: std::collections::HashMap<String, String> = urls
        .iter()
        .filter(|(_, u)| !u.is_empty())
        .map(|(id, u)| (edit::url_key(u), id.clone()))
        .collect();
    let (adopted, unplaced) = ed.adopt_citations(&by_url, &db.legacy_numbers()?)?;
    if !unplaced.is_empty() {
        return Err(format!(
            "Not renumbering: printed citation numbers with no source:\n  {}",
            unplaced.join("\n  ")
        ));
    }
    // anything still printed as [n] in the prose is a number nobody can read
    let tmp = std::env::temp_dir().join(format!("docx-adopt-{}.docx", std::process::id()));
    ed.save(&tmp)?;
    let paras = book::read(0, &book::ChapterSource::Docx(tmp.clone()));
    let _ = std::fs::remove_file(&tmp);
    let stray: Vec<String> = paras?
        .iter()
        .filter(|p| p.is_prose && NUMBER_RE.is_match(&p.text))
        .map(|p| format!("¶{}: {}", p.n, p.text.chars().take(90).collect::<String>()))
        .collect();
    if !stray.is_empty() {
        return Err(format!(
            "Not renumbering: these paragraphs print a [n] that isn't a citation the tool can find:\n  {}",
            stray.join("\n  ")
        ));
    }
    Ok(adopted)
}

static NUMBER_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\[\d+\]").unwrap());

/// The References for the file being edited, from its in-memory state.
fn refs_of(db: &db::Db, ed: &edit::Editable) -> Result<Vec<cite::Reference>, String> {
    let tmp = std::env::temp_dir().join(format!("docx-refs-{}.docx", std::process::id()));
    ed.save(&tmp)?;
    let refs = db.file_references(&tmp);
    let _ = std::fs::remove_file(&tmp);
    refs
}

/// A file's citation numbers, keyed by the bookmark spelling of each id.
fn numbers_of(refs: &[cite::Reference]) -> std::collections::HashMap<String, u32> {
    refs.iter()
        .map(|r| (edit::normalize_id(&r.id), r.number))
        .collect()
}

fn normalized(
    urls: std::collections::HashMap<String, String>,
) -> std::collections::HashMap<String, String> {
    urls.into_iter()
        .map(|(k, v)| (edit::normalize_id(&k), v))
        .collect()
}

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    let db_path = cli.db.clone();
    let open = || db::Db::open(db_path.as_deref());
    match cli.command {
        Command::Review {
            file,
            author,
            all,
            json,
            baseline,
            rev,
        } => {
            let chapter = doc::read(&file)?;
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let filter = review::Filter {
                author,
                include_resolved: all,
            };
            if json {
                let keep = |a: &str| {
                    filter
                        .author
                        .as_ref()
                        .is_none_or(|f| a.to_lowercase().contains(&f.to_lowercase()))
                };
                let comments: Vec<_> = chapter
                    .comments
                    .iter()
                    .filter(|c| (all || !c.resolved) && keep(&c.author))
                    .collect();
                let changes: Vec<_> = chapter.changes.iter().filter(|c| keep(&c.author)).collect();
                let json =
                    serde_json::json!({ "file": name, "comments": comments, "changes": changes });
                println!("{}", serde_json::to_string_pretty(&json).unwrap());
            } else {
                print!("{}", review::report(&chapter, &name, &filter));
                if let Some(baseline) = baseline {
                    print!("{}", review::untracked(&chapter, &baseline, &rev)?);
                }
            }
        }
        Command::Text {
            file,
            original,
            json,
        } => {
            let chapter = doc::read(&file)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&chapter.paragraphs).unwrap()
                );
            } else {
                for p in &chapter.paragraphs {
                    let t = if original { &p.original } else { &p.accepted };
                    println!("¶{} [{}] {}", p.n, p.style, t.replace('\n', " ⏎ "));
                }
            }
        }
        Command::Build {
            chapter_dir,
            title,
            number,
            allow_wide,
        } => {
            // numbers come from this chapter's drafts, so the database syncs first
            let mut db = open()?;
            let report = db::sync(&mut db, false)?;
            let chapter = match number {
                Some(n) => n,
                None => build::chapter_number(&chapter_dir)?,
            };
            let numbers = db.numbers(chapter)?;
            let references = db.references(chapter)?;
            let sources = db.source_ids()?;
            let urls = db.source_urls()?;
            if report.problems > 0 {
                eprintln!("{}\n", report.text);
            }
            build::build(&build::Options {
                chapter_dir,
                title,
                number,
                short_base: db.short_base()?,
                numbers,
                references,
                sources,
                urls,
                allow_wide,
            })?;
        }
        Command::Revise {
            file,
            edits,
            out,
            author,
        } => {
            if out.exists() {
                return Err(format!(
                    "{} already exists; not overwriting it",
                    out.display()
                ));
            }
            let raw =
                std::fs::read_to_string(&edits).map_err(|e| format!("{}: {e}", edits.display()))?;
            let ops: Vec<edit::revise::Op> =
                serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", edits.display()))?;
            let base = edits
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."))
                .to_path_buf();
            let mut doc = edit::Editable::open(&file)?;
            let extra = doc.revise(&ops, &base, &author, &edit::now_utc())?;
            doc.save_with(&out, &extra)?;
            println!(
                "{} edits applied as tracked changes by {author}: {}",
                ops.len(),
                out.display()
            );
        }
        Command::Cite {
            file,
            out,
            adds,
            author,
            chapter,
        } => {
            let mut db = open()?;
            let sources = db.source_ids()?;
            let urls = db.source_urls()?;
            let rel = |p: &std::path::Path| -> Result<String, String> {
                let full = std::fs::canonicalize(
                    p.parent()
                        .filter(|d| !d.as_os_str().is_empty())
                        .unwrap_or(std::path::Path::new(".")),
                )
                .map_err(|err| format!("{}: {err}", p.display()))?
                .join(p.file_name().ok_or("no file name")?);
                Ok(full
                    .strip_prefix(&db.root)
                    .map_err(|_| format!("{} is outside the repository", p.display()))?
                    .to_string_lossy()
                    .into_owned())
            };
            if out.exists() {
                return Err(format!(
                    "{} already exists; not overwriting it",
                    out.display()
                ));
            }
            let from = rel(&file)?;
            let chapter = match chapter {
                Some(n) => n,
                None => db
                    .chapters()?
                    .into_iter()
                    .find(|(_, p, _)| *p == from)
                    .map(|(n, _, _)| n)
                    .ok_or_else(|| {
                        format!("book.db doesn't read any chapter from {from}; pass --chapter")
                    })?,
            };
            let read = doc::read(&file)?;
            let mut ed = edit::Editable::open(&file)?;
            let date = edit::now_utc();
            for add in &adds {
                let [n, after, id] = <[&str; 3]>::try_from(add.splitn(3, '|').collect::<Vec<_>>())
                    .map_err(|_| format!("--add {add:?}: want \"N|text|source-id\""))?;
                let n: usize = n
                    .trim_start_matches('¶')
                    .parse()
                    .map_err(|_| format!("--add {add:?}: {n} isn't a paragraph number"))?;
                if !sources.contains(id) {
                    return Err(format!("no source {id}; add it with docx source add {id}"));
                }
                let p = read
                    .paragraphs
                    .iter()
                    .find(|p| p.n == n)
                    .ok_or_else(|| format!("no ¶{n} in {}", file.display()))?;
                ed.insert_citation(
                    p.index,
                    &p.accepted,
                    &edit::Citation {
                        after,
                        source_id: id,
                        url: &urls[id],
                    },
                    &author,
                    &date,
                )
                .map_err(|err| format!("¶{n}: {err}"))?;
            }
            if let Some(dir) = out.parent() {
                std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
            }
            ed.save(&out)?;
            // the cited copy is now this chapter's file; number it from its own citations
            let to = rel(&out)?;
            db.conn
                .execute(
                    "UPDATE chapters SET path = ?2 WHERE number = ?1",
                    params![chapter, to],
                )
                .map_err(e)?;
            let mut ed = edit::Editable::open(&out)?;
            adopt(&db, &mut ed)?;
            let refs = refs_of(&db, &ed)?;
            ed.renumber(&numbers_of(&refs), &normalized(db.source_urls()?), &author, &date)?;
            ed.write_references(&refs, &author, &date)?;
            ed.save(&out)?;
            let report = db::sync(&mut db, true)?;
            println!(
                "Wrote {} with {} citation(s); chapter {chapter} is now read from {to}.",
                out.display(),
                adds.len()
            );
            println!("{}", report.text);
        }
        Command::Renumber { file, out, author } => {
            let mut db = open()?;
            db::sync(&mut db, false)?;
            let mut ed = edit::Editable::open(&file)?;
            // citations a Word round trip stripped of their bookmarks
            let adopted = adopt(&db, &mut ed)?;
            for a in &adopted {
                println!("adopted {a}");
            }
            // numbers restart in each chapter: this file's own citation order
            let refs = refs_of(&db, &ed)?;
            let date = edit::now_utc();
            let changes = ed.renumber(&numbers_of(&refs), &normalized(db.source_urls()?), &author, &date)?;
            let listed = ed.write_references(&refs, &author, &date)?;
            // code references are labelled by their order in this chapter
            let rel = std::fs::canonicalize(&file).ok().and_then(|f| {
                f.strip_prefix(&db.root)
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned())
            });
            let chapter = db
                .chapters()?
                .into_iter()
                .find(|(_, p, _)| Some(p) == rel.as_ref())
                .map(|(n, _, _)| n);
            let relabelled = match chapter {
                Some(n) => ed.renumber_code_refs(n, &db.short_base()?, &author, &date)?,
                None => {
                    println!(
                        "(book.db doesn't read a chapter from {}; code references left as they are)",
                        file.display()
                    );
                    Vec::new()
                }
            };
            if changes.is_empty() && relabelled.is_empty() && !listed && adopted.is_empty() {
                println!(
                    "Every citation, code reference and the References list in {} is already right.",
                    file.display()
                );
            } else {
                ed.save(&out)?;
                if listed {
                    println!("References: {} source(s) after the Summary", refs.len());
                }
                for (name, was, now) in changes {
                    println!("{name}: {was} → {now}");
                }
                for (was, now) in relabelled {
                    println!("{was} → {now}");
                }
                println!(
                    "Wrote {}. Point book.db at it with docx chapter set.",
                    out.display()
                );
            }
        }
        Command::CodeRefs {
            file,
            from,
            chapter,
            out,
            author,
        } => {
            if out.exists() {
                return Err(format!(
                    "{} already exists; not overwriting it",
                    out.display()
                ));
            }
            let db = open()?;
            let snippets: Vec<(Vec<String>, String)> = build::errata_snippets(&from)?
                .into_iter()
                .map(|(l, u, _)| (l, u))
                .collect();
            let mut ed = edit::Editable::open(&file)?;
            let removed = ed.remove_qr_codes()?;
            let (refs, unmatched) = ed.add_code_refs(
                chapter,
                &snippets,
                &db.short_base()?,
                &author,
                &edit::now_utc(),
            )?;
            for r in &refs {
                println!(
                    "  {:<5} {:>3.0}%  {}  →  {}",
                    r.label,
                    r.ratio * 100.0,
                    r.first_line.trim(),
                    r.url
                );
            }
            for u in &unmatched {
                println!(
                    "  ----  {}  ** no code box matches; no reference added **",
                    u.trim()
                );
            }
            ed.save(&out)?;
            let qr = if removed > 0 {
                format!("; {removed} QR code(s) removed")
            } else {
                String::new()
            };
            println!(
                "Wrote {} with {} code reference(s){qr}.",
                out.display(),
                refs.len()
            );
        }
        Command::Site { out } => {
            let mut db = open()?;
            db::sync(&mut db, false)?;
            let n = db::write_site(&db, &out)?;
            println!(
                "Wrote {n} redirect page(s) and an index to {}.",
                out.display()
            );
        }
        Command::Sync { no_write, check } => {
            let mut db = open()?;
            let report = db::sync(&mut db, !no_write)?;
            println!("{}", report.text);
            if !no_write {
                println!(
                    "Wrote keywords/registry.md, keywords/occurrences.csv, keywords/abbreviations.csv, citations/registry.md"
                );
            }
            if check && report.problems > 0 {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Keyword { action } => {
            let db = open()?;
            match action {
                KeywordAction::List => {
                    for k in db.keywords()? {
                        let note = if k.note.is_empty() {
                            String::new()
                        } else {
                            format!("  ({})", k.note)
                        };
                        println!("{:<10} {:<12} {}{note}", k.abbr, k.kind, k.long_form);
                    }
                }
                KeywordAction::Add {
                    abbr,
                    long_form,
                    kind,
                    note,
                } => {
                    db.conn
                        .execute(
                            "INSERT INTO keywords (abbr, long_form, kind, note) VALUES (?1, ?2, ?3, ?4)",
                            params![abbr, long_form, kind, note],
                        )
                        .map_err(|err| format!("{abbr}: {err}"))?;
                    println!("Added {abbr}. Run docx sync to recheck the book.");
                }
                KeywordAction::Set {
                    abbr,
                    long_form,
                    kind,
                    note,
                } => {
                    let n = db
                        .conn
                        .execute(
                            "UPDATE keywords SET long_form = COALESCE(?2, long_form), kind = COALESCE(?3, kind),
                                    note = COALESCE(?4, note) WHERE abbr = ?1",
                            params![abbr, long_form, kind, note],
                        )
                        .map_err(e)?;
                    if n == 0 {
                        return Err(format!("no keyword {abbr}"));
                    }
                    println!("Updated {abbr}.");
                }
                KeywordAction::Rm { abbr } => {
                    if db
                        .conn
                        .execute("DELETE FROM keywords WHERE abbr = ?1", params![abbr])
                        .map_err(e)?
                        == 0
                    {
                        return Err(format!("no keyword {abbr}"));
                    }
                    println!("Removed {abbr}.");
                }
            }
        }
        Command::Source { action } => {
            let db = open()?;
            match action {
                SourceAction::List => {
                    let mut st = db
                        .conn
                        .prepare(
                            "SELECT s.id,
                                    (SELECT group_concat(x.label, ' ') FROM
                                       (SELECT n.chapter || ':[' || n.number || ']' AS label FROM source_numbers n
                                         WHERE n.source_id = s.id ORDER BY n.chapter) x),
                                    s.title, s.url, (SELECT count(*) FROM citations c WHERE c.source_id = s.id),
                                    (SELECT min(n.chapter * 1000 + n.number) FROM source_numbers n WHERE n.source_id = s.id) AS first
                               FROM sources s
                              ORDER BY first IS NULL, first, s.id",
                        )
                        .map_err(e)?;
                    let rows = st
                        .query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, Option<String>>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, u32>(4)?,
                            ))
                        })
                        .map_err(e)?;
                    for row in rows {
                        let (id, n, title, url, uses) = row.map_err(e)?;
                        // chapter:[number] for each chapter that cites it
                        let n = n.unwrap_or_default();
                        let url = if url.is_empty() {
                            "(no URL)".to_string()
                        } else {
                            url
                        };
                        println!("{n:<12} {id:<32} {uses:>2}×  {title}  {url}");
                    }
                }
                SourceAction::Show { id } => {
                    let row = db
                        .conn
                        .query_row(
                            "SELECT title, author, publisher, url, published, accessed, claim, note FROM sources WHERE id = ?1",
                            params![id],
                            |r| Ok([r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?]),
                        )
                        .map_err(|_| format!("no source {id}"))?;
                    for (k, v) in [
                        "title",
                        "author",
                        "publisher",
                        "url",
                        "published",
                        "accessed",
                        "claim",
                        "note",
                    ]
                    .iter()
                    .zip(row)
                    {
                        println!("{k:>10}: {v}");
                    }
                    let mut st = db
                        .conn
                        .prepare("SELECT number, chapter, source, n, sentence FROM citations WHERE source_id = ?1 ORDER BY seq")
                        .map_err(e)?;
                    let rows = st
                        .query_map(params![id], |r| {
                            Ok((
                                r.get::<_, Option<u32>>(0)?,
                                r.get::<_, u32>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, u32>(3)?,
                                r.get::<_, String>(4)?,
                            ))
                        })
                        .map_err(e)?;
                    for row in rows {
                        let (n, ch, src, p, sentence) = row.map_err(e)?;
                        println!(
                            "  [{}] Ch. {ch} {src} ¶{p}: {sentence}",
                            n.map_or("?".into(), |n| n.to_string())
                        );
                    }
                }
                SourceAction::Add { id, fields: f } => {
                    db.conn
                        .execute(
                            "INSERT INTO sources (id, title, author, url, published, accessed, claim, note, publisher)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                            params![
                                id,
                                f.title.unwrap_or_default(),
                                f.author.unwrap_or_default(),
                                f.url.unwrap_or_default(),
                                f.published.unwrap_or_default(),
                                f.accessed.unwrap_or_default(),
                                f.claim.unwrap_or_default(),
                                f.note.unwrap_or_default(),
                                f.publisher.unwrap_or_default()
                            ],
                        )
                        .map_err(|err| format!("{id}: {err} (ids are lowercase letters, digits, . _ -)"))?;
                    println!("Added {id}. Cite it as [@{id}].");
                }
                SourceAction::Set { id, fields: f } => {
                    let n = db
                        .conn
                        .execute(
                            "UPDATE sources SET title = COALESCE(?2, title), author = COALESCE(?3, author),
                                    url = COALESCE(?4, url), published = COALESCE(?5, published),
                                    accessed = COALESCE(?6, accessed), claim = COALESCE(?7, claim),
                                    note = COALESCE(?8, note), publisher = COALESCE(?9, publisher) WHERE id = ?1",
                            params![id, f.title, f.author, f.url, f.published, f.accessed, f.claim, f.note, f.publisher],
                        )
                        .map_err(e)?;
                    if n == 0 {
                        return Err(format!("no source {id}"));
                    }
                    println!("Updated {id}.");
                }
                SourceAction::Rm { id } => {
                    let cited: u32 = db
                        .conn
                        .query_row(
                            "SELECT count(*) FROM citations WHERE source_id = ?1",
                            params![id],
                            |r| r.get(0),
                        )
                        .map_err(e)?;
                    if cited > 0 {
                        return Err(format!(
                            "{id} is cited {cited} time(s); remove the markers first (docx source show {id})"
                        ));
                    }
                    if db
                        .conn
                        .execute("DELETE FROM sources WHERE id = ?1", params![id])
                        .map_err(e)?
                        == 0
                    {
                        return Err(format!("no source {id}"));
                    }
                    println!("Removed {id}.");
                }
            }
        }
        Command::Claims { chapter, all } => {
            let db = open()?;
            let mut st = db
                .conn
                .prepare(
                    "SELECT c.hash, c.chapter, c.source, c.n, c.kinds, c.sentence, r.reason
                       FROM claims c LEFT JOIN claim_reviews r ON r.hash = c.hash
                      WHERE (?1 IS NULL OR c.chapter = ?1) AND (?2 OR r.hash IS NULL)
                      ORDER BY c.rowid",
                )
                .map_err(e)?;
            let rows = st
                .query_map(params![chapter, all], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, u32>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, u32>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                    ))
                })
                .map_err(e)?;
            for row in rows {
                let (hash, ch, src, n, kinds, sentence, reason) = row.map_err(e)?;
                let reason = reason.map_or(String::new(), |r| format!("  [dismissed: {r}]"));
                println!("{hash}  Ch. {ch} {src} ¶{n} ({kinds}){reason}\n        {sentence}");
            }
        }
        Command::Claim { action } => {
            let db = open()?;
            match action {
                ClaimAction::Dismiss { id, reason } => {
                    let sentence = db::dismiss(&db, &id, &reason)?;
                    println!("Dismissed: {sentence}");
                }
                ClaimAction::Reopen { id } => {
                    if db
                        .conn
                        .execute("DELETE FROM claim_reviews WHERE hash = ?1", params![id])
                        .map_err(e)?
                        == 0
                    {
                        return Err(format!("{id} isn't dismissed"));
                    }
                    println!("Reopened {id}.");
                }
            }
        }
        Command::Chapter { action } => {
            let db = open()?;
            match action {
                ChapterAction::List => {
                    for (n, path, kind) in db.chapters()? {
                        println!("{n:>3}  {kind:<8}  {path}");
                    }
                }
                ChapterAction::Set { number, path } => {
                    let full = db.root.join(&path);
                    let kind = if path.ends_with(".docx") && full.is_file() {
                        "docx"
                    } else if full.is_dir() {
                        "markdown"
                    } else {
                        return Err(format!(
                            "{path} is neither a docx file nor a chapter folder under the repository root"
                        ));
                    };
                    db.conn
                        .execute(
                            "INSERT OR REPLACE INTO chapters VALUES (?1, ?2, ?3)",
                            params![number, path, kind],
                        )
                        .map_err(e)?;
                    println!("Chapter {number} is read from {path} ({kind}).");
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    /// Opening and saving a returned chapter without edits changes nothing
    /// a reader of the XML could see.
    #[test]
    fn round_trip_keeps_document() {
        let root = crate::db::repo_root();
        let src = root.join("turned in/B40915_01.docx");
        if !src.exists() {
            return;
        }
        let out = std::env::temp_dir().join("docx-round-trip.docx");
        crate::edit::Editable::open(&src)
            .unwrap()
            .save(&out)
            .unwrap();
        let (a, b) = (
            crate::doc::read(&src).unwrap(),
            crate::doc::read(&out).unwrap(),
        );
        assert_eq!(a.paragraphs.len(), b.paragraphs.len());
        for (x, y) in a.paragraphs.iter().zip(&b.paragraphs) {
            assert_eq!(
                (&x.style, &x.accepted, &x.original),
                (&y.style, &y.accepted, &y.original)
            );
        }
        assert_eq!(a.changes.len(), b.changes.len());
        assert_eq!(a.comments.len(), b.comments.len());
    }
}
