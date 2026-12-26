//! A minimal XML reader for the responses of the AWS APIs.
use anyhow::{Result, bail};

/// An element with its direct text and child elements. Attributes are skipped.
#[derive(Debug, Default, PartialEq)]
pub struct Element {
    /// The name without the namespace prefix.
    pub name: String,
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The element at `path` below this one.
    pub fn find(&self, path: &[&str]) -> Option<&Element> {
        path.iter().try_fold(self, |e, name| e.child(name))
    }

    /// The text at `path`, or `""`.
    pub fn text_at(&self, path: &[&str]) -> &str {
        self.find(path).map_or("", |e| &e.text)
    }
}

/// Deeper documents are rejected.
const MAX_DEPTH: usize = 100;

fn decode_entities(s: &str, out: &mut String) -> Result<()> {
    let mut rest = s;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let Some((entity, tail)) = after.split_once(';') else { bail!("XML syntax error: unterminated entity") };
        let c = match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let code = entity.strip_prefix("#x").map(|h| u32::from_str_radix(h, 16));
                let code = code.or_else(|| entity.strip_prefix('#').map(str::parse));
                match code.and_then(Result::ok).and_then(char::from_u32) {
                    Some(c) => c,
                    None => bail!("XML syntax error: invalid character entity"),
                }
            }
        };
        out.push(c);
        rest = tail;
    }
    out.push_str(rest);
    Ok(())
}

/// The end of a tag starting at `s`, skipping `>` inside quoted attributes.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '>') => return Some(i),
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            _ => {}
        }
    }
    None
}

/// Parses the root element of a document.
pub fn parse(data: &[u8]) -> Result<Element> {
    // Line ends are normalized, as XML requires.
    let data = String::from_utf8_lossy(data).replace("\r\n", "\n");
    let mut stack: Vec<Element> = Vec::new();
    let mut rest = data.as_str();
    while let Some(start) = rest.find('<') {
        if let Some(open) = stack.last_mut() {
            decode_entities(&rest[..start], &mut open.text)?;
        }
        rest = &rest[start + 1..];
        let skip = |rest: &str, end: &str| -> Result<usize> {
            rest.find(end).map(|i| i + end.len()).ok_or_else(|| anyhow::anyhow!("XML syntax error: unexpected EOF"))
        };
        if rest.starts_with("!--") {
            rest = &rest[skip(rest, "-->")?..];
        } else if let Some(cdata) = rest.strip_prefix("![CDATA[") {
            let n = skip(cdata, "]]>")?;
            if let Some(open) = stack.last_mut() {
                open.text.push_str(&cdata[..n - 3]);
            }
            rest = &cdata[n..];
        } else if rest.starts_with('?') || rest.starts_with('!') {
            rest = &rest[skip(rest, ">")?..];
        } else {
            let Some(end) = tag_end(rest) else { bail!("XML syntax error: unexpected EOF") };
            let tag = &rest[..end];
            rest = &rest[end + 1..];
            let local = |name: &str| name.rsplit(':').next().unwrap_or("").to_owned();
            let element = if let Some(name) = tag.strip_prefix('/') {
                let name = local(name.trim_end());
                let Some(element) = stack.pop().filter(|e| e.name == name) else {
                    bail!("XML syntax error: unexpected closing tag");
                };
                element
            } else {
                let empty = tag.ends_with('/');
                let tag = tag.strip_suffix('/').unwrap_or(tag);
                let name = local(tag.split(char::is_whitespace).next().unwrap_or(""));
                if name.is_empty() {
                    bail!("XML syntax error: expected element name after <");
                }
                let element = Element { name, ..Element::default() };
                if !empty {
                    if stack.len() >= MAX_DEPTH {
                        bail!("XML syntax error: too deeply nested");
                    }
                    stack.push(element);
                    continue;
                }
                element
            };
            match stack.last_mut() {
                Some(parent) => parent.children.push(element),
                None => return Ok(element),
            }
        }
    }
    bail!("EOF")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_elements() {
        let e =
            parse(b"<?xml version=\"1.0\"?><!-- c --><a:r x='>'><b>1 &amp; &#x41;</b><b/><![CDATA[<]]></a:r>").unwrap();
        assert_eq!((e.name.as_str(), e.text.as_str()), ("r", "<"));
        assert_eq!(e.text_at(&["b"]), "1 & A");
        assert_eq!(e.children_named("b").count(), 2);
        for bad in ["", "foobar", "<a>", "<a></b>", "<a>&x;</a>"] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn errors_do_not_quote_the_document() {
        for bad in ["<a>&S3CRET;</a>", "<a></S3CRET>"] {
            let err = parse(bad.as_bytes()).unwrap_err().to_string();
            assert!(!err.contains("S3CRET"), "{err}");
        }
    }
}
