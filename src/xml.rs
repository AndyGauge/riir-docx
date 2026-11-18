//! A small owned XML tree over quick-xml. Names stay as written, prefix
//! included (`w:p`, `w15:commentEx`), because every docx part uses the
//! same fixed prefixes and matching on them is simpler than resolving
//! namespaces.

use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

#[derive(Debug, Clone)]
pub struct El {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub kids: Vec<Node>,
}

#[derive(Debug, Clone)]
pub enum Node {
    El(El),
    Text(String),
}

impl El {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn children(&self) -> impl Iterator<Item = &El> {
        self.kids.iter().filter_map(|n| match n {
            Node::El(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    pub fn children_mut(&mut self) -> impl Iterator<Item = &mut El> {
        self.kids.iter_mut().filter_map(|n| match n {
            Node::El(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    /// Every descendant element named `name`, mutable, outermost first;
    /// matches aren't searched inside.
    pub fn descendants_mut_named(&mut self, name: &str) -> Vec<&mut El> {
        let mut out = Vec::new();
        for k in self.kids.iter_mut() {
            if let Node::El(e) = k {
                if e.name == name {
                    out.push(e);
                } else {
                    out.extend(e.descendants_mut_named(name));
                }
            }
        }
        out
    }

    pub fn child(&self, name: &str) -> Option<&El> {
        self.children().find(|e| e.name == name)
    }

    /// `a/b/c`: the first match walking down direct children.
    pub fn path(&self, path: &str) -> Option<&El> {
        path.split('/').try_fold(self, |el, step| el.child(step))
    }

    /// Every descendant element, document order, self excluded.
    pub fn descendants(&self) -> Vec<&El> {
        let mut out = Vec::new();
        fn walk<'a>(el: &'a El, out: &mut Vec<&'a El>) {
            for kid in el.children() {
                out.push(kid);
                walk(kid, out);
            }
        }
        walk(self, &mut out);
        out
    }

    pub fn find_all(&self, name: &str) -> Vec<&El> {
        self.descendants()
            .into_iter()
            .filter(|e| e.name == name)
            .collect()
    }

    /// Concatenated text of every `tag` element underneath (`w:t`, `w:delText`).
    pub fn text_of(&self, tag: &str) -> String {
        self.find_all(tag).iter().map(|t| t.inner_text()).collect()
    }

    pub fn inner_text(&self) -> String {
        let mut s = String::new();
        for k in &self.kids {
            match k {
                Node::Text(t) => s.push_str(t),
                Node::El(e) => s.push_str(&e.inner_text()),
            }
        }
        s
    }
}

pub fn parse(xml: &str) -> Result<El, String> {
    let xml = xml.trim_start_matches('\u{feff}');
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    // the root's own children land on a synthetic document node
    let mut stack = vec![El {
        name: String::new(),
        attrs: vec![],
        kids: vec![],
    }];
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("xml at {}: {e}", reader.buffer_position()))?;
        match event {
            Event::Start(e) => stack.push(start(&e)?),
            Event::Empty(e) => {
                let el = start(&e)?;
                stack.last_mut().unwrap().kids.push(Node::El(el));
            }
            Event::End(_) => {
                let el = stack.pop().ok_or("unbalanced end tag")?;
                stack
                    .last_mut()
                    .ok_or("unbalanced end tag")?
                    .kids
                    .push(Node::El(el));
            }
            Event::Text(t) => push_text(&mut stack, &t.xml10_content()),
            Event::CData(t) => push_text(&mut stack, &t.xml10_content()),
            Event::GeneralRef(r) => {
                let resolved = match r.resolve_char_ref().map_err(|e| e.to_string())? {
                    Some(c) => c.to_string(),
                    None => {
                        let name = r.xml10_content();
                        resolve_predefined_entity(&name)
                            .ok_or_else(|| format!("unknown entity &{name};"))?
                            .to_string()
                    }
                };
                push_text(&mut stack, &resolved);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut doc = stack.pop().ok_or("empty document")?;
    doc.kids
        .drain(..)
        .find_map(|n| match n {
            Node::El(e) => Some(e),
            Node::Text(_) => None,
        })
        .ok_or_else(|| "no root element".to_string())
}

fn start(e: &BytesStart) -> Result<El, String> {
    let mut attrs = Vec::new();
    for a in e.attributes() {
        let a = a.map_err(|e| e.to_string())?;
        let value = a
            .normalized_value(XmlVersion::Explicit1_0)
            .map_err(|e| e.to_string())?;
        attrs.push((a.key.as_ref().to_string(), value.into_owned()));
    }
    Ok(El {
        name: e.name().as_ref().to_string(),
        attrs,
        kids: vec![],
    })
}

fn push_text(stack: &mut [El], text: &str) {
    let kids = &mut stack.last_mut().unwrap().kids;
    // entity refs split one text run into pieces; keep it one node
    if let Some(Node::Text(prev)) = kids.last_mut() {
        prev.push_str(text);
    } else {
        kids.push(Node::Text(text.to_string()));
    }
}

impl El {
    pub fn new(name: &str, attrs: &[(&str, &str)]) -> El {
        El {
            name: name.to_string(),
            attrs: attrs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            kids: vec![],
        }
    }

    pub fn with(mut self, kid: Node) -> El {
        self.kids.push(kid);
        self
    }

    /// The element as XML, names and attribute order as parsed. A
    /// childless element is written self-closed.
    pub fn write(&self, out: &mut String) {
        out.push('<');
        out.push_str(&self.name);
        for (k, v) in &self.attrs {
            out.push(' ');
            out.push_str(k);
            out.push_str("=\"");
            escape_into(out, v, true);
            out.push('"');
        }
        if self.kids.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        for k in &self.kids {
            match k {
                Node::El(e) => e.write(out),
                Node::Text(t) => escape_into(out, t, false),
            }
        }
        out.push_str("</");
        out.push_str(&self.name);
        out.push('>');
    }
}

fn escape_into(out: &mut String, s: &str, attr: bool) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            // attribute values normalize raw whitespace, so keep it as a reference
            '\t' if attr => out.push_str("&#9;"),
            '\n' if attr => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
}
