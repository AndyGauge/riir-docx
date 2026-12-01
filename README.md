# riir-docx

The manuscript tool behind *Rewrite It in Rust* (Packt). It builds the
chapter docx files from Markdown and reads what comes back from the
publisher. It keeps the book's citations, abbreviations, and code
references in a SQLite database, `book.db`.

It is extracted from the book's private repository, and it assumes that
repository's layout. Read it as a working example, not a library:

```
book/
├── book.db                 keywords, sources, citations, chapters
├── chapter6/               one Markdown file per heading
│   ├── 0-preamble.md
│   ├── 1-origin-story.md
│   ├── ...
│   └── 5-summary.md
└── scripts/
    ├── docx/               this crate
    ├── errata/             the errata-link checker `docx build` runs first
    └── packt-template.docx the publisher's author template (not included)
```

The Packt author template is not distributed here. `docx build` copies
every part of whatever template sits at `../packt-template.docx` byte for
byte, and only adds to `document.xml`, its relationships, `numbering.xml`,
and `[Content_Types].xml`. The paragraph and character style names it
writes (`P0 - Paragraph`, `C0 - CodeBlock`, `CS - Keyword`, ...) are
Packt's.

## Commands

```
docx build <chapterN/> "<Title>"   Markdown into chapterN/NN-Title.docx
docx review <file.docx>            comment threads, tracked changes, and
                                   captionless figures in a returned chapter
docx text <file.docx>              every paragraph as `¶N [style] text`
docx revise <file> --edits <json> --out <new>
                                   a JSON list of edits, applied as
                                   tracked changes
docx cite / renumber / code-refs   citations and code references in a
                                   returned docx, as tracked changes
docx sync                          re-read the whole book into book.db
docx keyword|source|claim|chapter  edit what book.db keeps by hand
```

Run from the book's root:

```
cargo run --release --manifest-path scripts/docx/Cargo.toml -- build chapter6 "The File Nobody Could Touch" --number 6
```

The Markdown conventions and the style mapping are documented at the top
of `src/build.rs`; the edit format for `docx revise` at the top of
`src/revise.rs`.

Written up at
[andygauge.github.io](https://andygauge.github.io/2026/12/01/markdown-to-packt-docx.html).
