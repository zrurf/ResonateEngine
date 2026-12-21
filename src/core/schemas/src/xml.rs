//! Strict XML subset parser for `.rschema` sources
//!
//! Tokenization is delegated to `quick-xml`. This module enforces the strict
//! schema subset on top of its event stream: UTF-8 without BOM, elements,
//! attributes, whitespace text, and comments are accepted; DTDs, external
//! entities, namespaces, processing instructions, and CDATA are rejected with
//! source positions.

use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

use crate::diagnostic::DiagnosticBag;

/// Maximum accepted element nesting depth (root element is depth 0).
const MAX_DEPTH: usize = 64;

/// Source position with 1-based line and column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub line: u32,
    pub column: u32,
}

/// A parsed attribute.
#[derive(Debug, Clone)]
pub struct XmlAttr {
    pub name: String,
    pub value: String,
    pub pos: Pos,
}

/// A parsed element.
#[derive(Debug, Clone)]
pub struct XmlElement {
    pub name: String,
    pub attrs: Vec<XmlAttr>,
    pub children: Vec<XmlElement>,
    pub pos: Pos,
}

impl XmlElement {
    pub fn attr(&self, name: &str) -> Option<&XmlAttr> {
        self.attrs.iter().find(|attr| attr.name == name)
    }
}

struct Failure {
    pos: Pos,
    code: &'static str,
    message: String,
}

/// Maps byte offsets in the source to 1-based line/column positions.
struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(text: &str) -> Self {
        let mut starts = vec![0];
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(index + 1);
            }
        }
        Self { starts }
    }

    fn pos(&self, text: &str, offset: usize) -> Pos {
        let mut offset = offset.min(text.len());
        while offset > 0 && !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let index = self
            .starts
            .partition_point(|start| *start <= offset)
            .saturating_sub(1);
        let line_start = self.starts[index];
        let column = text[line_start..offset].chars().count() + 1;
        Pos {
            line: index as u32 + 1,
            column: column as u32,
        }
    }
}

/// Parse one `.rschema` document; returns `None` and records diagnostics on failure.
pub fn parse_document(file: &str, text: &str, diags: &mut DiagnosticBag) -> Option<XmlElement> {
    match parse_root(text) {
        Ok(root) => Some(root),
        Err(failure) => {
            diags.error(
                file,
                failure.pos.line,
                failure.pos.column,
                failure.code,
                failure.message,
            );
            None
        }
    }
}

fn parse_root(text: &str) -> Result<XmlElement, Failure> {
    if text.starts_with('\u{feff}') {
        return Err(Failure {
            pos: Pos { line: 1, column: 1 },
            code: "xml.bom",
            message: "UTF-8 BOM is not allowed".to_string(),
        });
    }

    let lines = LineIndex::new(text);
    let mut reader = Reader::from_str(text);
    {
        let config = reader.config_mut();
        config.check_end_names = false;
        config.allow_unmatched_ends = true;
        config.check_comments = true;
    }

    let mut root: Option<XmlElement> = None;
    let mut stack: Vec<XmlElement> = Vec::new();

    loop {
        let event_start = usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX);
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(error) => {
                let error_offset = usize::try_from(reader.error_position()).unwrap_or(0);
                let offset = if error_offset > 0 {
                    error_offset
                } else {
                    event_start
                };
                return Err(Failure {
                    pos: lines.pos(text, offset),
                    code: "xml.syntax",
                    message: error.to_string(),
                });
            }
        };

        match event {
            Event::Start(start) => {
                let pos = lines.pos(text, event_start);
                check_depth(stack.len(), pos)?;
                if stack.is_empty() && root.is_some() {
                    return Err(trailing_error(pos));
                }
                let element = parse_start(text, event_start, &start, pos, &lines)?;
                stack.push(element);
            }
            Event::Empty(start) => {
                let pos = lines.pos(text, event_start);
                check_depth(stack.len(), pos)?;
                let element = parse_start(text, event_start, &start, pos, &lines)?;
                attach_element(&mut stack, &mut root, element, pos)?;
            }
            Event::End(end) => {
                let pos = lines.pos(text, event_start);
                let end_name = end.name();
                let name = end_name.as_ref();
                validate_name(name, pos, "element")?;
                let Some(open) = stack.pop() else {
                    return Err(Failure {
                        pos,
                        code: "xml.syntax",
                        message: "unexpected closing tag".to_string(),
                    });
                };
                if open.name != name {
                    return Err(Failure {
                        pos,
                        code: "xml.mismatched-tag",
                        message: format!("expected </{}> but found </{name}>", open.name),
                    });
                }
                attach_element(&mut stack, &mut root, open, pos)?;
            }
            Event::Text(content) => {
                let pos = lines.pos(text, event_start);
                let content: &str = &content;
                if !content
                    .chars()
                    .all(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n'))
                {
                    return Err(Failure {
                        pos,
                        code: "xml.text",
                        message: "non-whitespace text content is not allowed".to_string(),
                    });
                }
            }
            Event::GeneralRef(_) => {
                return Err(Failure {
                    pos: lines.pos(text, event_start),
                    code: "xml.text",
                    message: "non-whitespace text content is not allowed".to_string(),
                });
            }
            Event::Comment(_) => {}
            Event::CData(_) => {
                return Err(Failure {
                    pos: lines.pos(text, event_start),
                    code: "xml.cdata",
                    message: "CDATA sections are not allowed".to_string(),
                });
            }
            Event::Decl(_) | Event::PI(_) => {
                return Err(Failure {
                    pos: lines.pos(text, event_start),
                    code: "xml.pi",
                    message: "processing instructions are not allowed".to_string(),
                });
            }
            Event::DocType(_) => {
                return Err(Failure {
                    pos: lines.pos(text, event_start),
                    code: "xml.declaration",
                    message: "DTD declarations are not allowed".to_string(),
                });
            }
            Event::Eof => break,
        }
    }

    if let Some(open) = stack.last() {
        return Err(Failure {
            pos: lines.pos(text, text.len()),
            code: "xml.syntax",
            message: format!("unclosed element <{}>", open.name),
        });
    }
    root.ok_or_else(|| Failure {
        pos: Pos { line: 1, column: 1 },
        code: "xml.syntax",
        message: "empty document".to_string(),
    })
}

fn check_depth(depth: usize, pos: Pos) -> Result<(), Failure> {
    if depth > MAX_DEPTH {
        return Err(Failure {
            pos,
            code: "xml.depth",
            message: "element nesting is too deep".to_string(),
        });
    }
    Ok(())
}

fn trailing_error(pos: Pos) -> Failure {
    Failure {
        pos,
        code: "xml.trailing",
        message: "trailing content after root element".to_string(),
    }
}

fn attach_element(
    stack: &mut [XmlElement],
    root: &mut Option<XmlElement>,
    element: XmlElement,
    pos: Pos,
) -> Result<(), Failure> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(element);
        Ok(())
    } else if root.is_none() {
        *root = Some(element);
        Ok(())
    } else {
        Err(trailing_error(pos))
    }
}

fn parse_start(
    text: &str,
    event_start: usize,
    start: &BytesStart<'_>,
    pos: Pos,
    lines: &LineIndex,
) -> Result<XmlElement, Failure> {
    let name = start.name();
    let name = name.as_ref();
    validate_name(name, pos, "element")?;
    let attrs = parse_attributes(text, event_start, name.len(), start, pos, lines)?;
    Ok(XmlElement {
        name: name.to_string(),
        attrs,
        children: Vec::new(),
        pos,
    })
}

fn parse_attributes(
    text: &str,
    event_start: usize,
    name_len: usize,
    start: &BytesStart<'_>,
    element_pos: Pos,
    lines: &LineIndex,
) -> Result<Vec<XmlAttr>, Failure> {
    let raw_attrs = start.attributes_raw();
    let raw_start = event_start + 1 + name_len;
    let offsets = attribute_key_offsets(raw_attrs);
    let mut attrs: Vec<XmlAttr> = Vec::new();

    for (index, item) in start.attributes().with_checks(false).enumerate() {
        let attr = match item {
            Ok(attr) => attr,
            Err(error) => {
                return Err(Failure {
                    pos: element_pos,
                    code: "xml.syntax",
                    message: error.to_string(),
                });
            }
        };
        let relative = offsets.get(index).copied().unwrap_or(0);
        let pos = lines.pos(text, raw_start + relative);
        let key = attr.key.as_ref();
        validate_name(key, pos, "attribute")?;
        if key == "xmlns" {
            return Err(Failure {
                pos,
                code: "xml.namespace",
                message: "namespace declarations are not allowed".to_string(),
            });
        }
        if attrs.iter().any(|existing| existing.name == key) {
            return Err(Failure {
                pos,
                code: "xml.duplicate-attr",
                message: format!("duplicate attribute '{key}'"),
            });
        }
        if attr.value.contains('<') {
            return Err(Failure {
                pos,
                code: "xml.syntax",
                message: "'<' is not allowed in attribute values".to_string(),
            });
        }
        let value = match attr.normalized_value(XmlVersion::Implicit1_0) {
            Ok(value) => value.into_owned(),
            Err(error) => {
                return Err(Failure {
                    pos,
                    code: "xml.entity",
                    message: format!("unsupported entity reference: {error}"),
                });
            }
        };
        attrs.push(XmlAttr {
            name: key.to_string(),
            value,
            pos,
        });
    }
    Ok(attrs)
}

/// Locate the byte offset of each attribute key inside a raw start-tag suffix.
///
/// `quick-xml` exposes parsed attribute values but not their source offsets.
/// This scanner only tracks key starts (skipping quoted values) so diagnostics
/// can point at the attribute itself.
fn attribute_key_offsets(raw: &str) -> Vec<usize> {
    let bytes = raw.as_bytes();
    let mut offsets = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        offsets.push(index);
        while index < bytes.len() && !bytes[index].is_ascii_whitespace() && bytes[index] != b'=' {
            index += 1;
        }
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'=' {
            index += 1;
        }
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index < bytes.len() && (bytes[index] == b'"' || bytes[index] == b'\'') {
            let quote = bytes[index];
            index += 1;
            while index < bytes.len() && bytes[index] != quote {
                index += 1;
            }
            if index < bytes.len() {
                index += 1;
            }
        }
    }
    offsets
}

fn validate_name(name: &str, pos: Pos, what: &'static str) -> Result<(), Failure> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(Failure {
            pos,
            code: "xml.syntax",
            message: format!("expected {what} name"),
        });
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(Failure {
            pos,
            code: "xml.syntax",
            message: format!("invalid {what} name"),
        });
    }
    for ch in chars {
        if ch == ':' {
            return Err(Failure {
                pos,
                code: "xml.namespace",
                message: "namespaces are not allowed".to_string(),
            });
        }
        if !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.')) {
            return Err(Failure {
                pos,
                code: "xml.syntax",
                message: format!("invalid {what} name"),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<XmlElement, String> {
        let mut diags = DiagnosticBag::new();
        let result = parse_document("test.rschema", text, &mut diags);
        if let Some(root) = result {
            return Ok(root);
        }
        Err(diags
            .into_sorted_vec()
            .first()
            .map(ToString::to_string)
            .unwrap_or_default())
    }

    #[test]
    fn parses_elements_and_entities() {
        let root = parse(
            "<schema module=\"game.test\"><component name=\"A\" default=\"a &amp; b\"/></schema>",
        )
        .unwrap();
        assert_eq!(root.name, "schema");
        assert_eq!(root.attr("module").unwrap().value, "game.test");
        assert_eq!(root.children.len(), 1);
        assert_eq!(root.children[0].name, "component");
        assert_eq!(root.children[0].attr("default").unwrap().value, "a & b");
    }

    #[test]
    fn records_positions() {
        let error =
            parse("<schema module=\"x\">\n  <component name=\"A\"/>\n</wrong>").unwrap_err();
        assert!(error.contains("test.rschema:3:1"), "{error}");
    }

    #[test]
    fn records_attribute_positions() {
        let root =
            parse("<schema\n  module=\"game.test\"><component name=\"A\"/></schema>").unwrap();
        let module = root.attr("module").unwrap();
        assert_eq!((module.pos.line, module.pos.column), (2, 3));
        let child = &root.children[0];
        let name = child.attr("name").unwrap();
        assert_eq!((name.pos.line, name.pos.column), (2, 33));
    }

    #[test]
    fn rejects_forbidden_constructs() {
        assert!(parse("<!DOCTYPE schema><schema/>").is_err());
        assert!(parse("<schema a:b=\"1\"/>").is_err());
        assert!(parse("<schema xmlns=\"urn:x\"/>").is_err());
        assert!(parse("<?xml version=\"1.0\"?><schema/>").is_err());
        assert!(parse("<schema><![CDATA[x]]></schema>").is_err());
        assert!(parse("<schema><!-- ok --><component/></schema>").is_ok());
        assert!(parse("<schema>text</schema>").is_err());
    }

    #[test]
    fn reports_strict_subset_errors() {
        assert!(
            parse("<schema module=\"x\" module=\"y\"/>")
                .unwrap_err()
                .contains("xml.duplicate-attr")
        );
        assert!(
            parse("<schema module=\"&unknown;\"/>")
                .unwrap_err()
                .contains("xml.entity")
        );
        assert!(
            parse("<schema module=\"x\"/>trailing")
                .unwrap_err()
                .contains("xml.text")
        );
        assert!(
            parse("<schema module=\"x\"/><schema/>")
                .unwrap_err()
                .contains("xml.trailing")
        );
        assert!(
            parse("<schema module=\"x\">")
                .unwrap_err()
                .contains("unclosed element")
        );
        assert!(parse("\u{feff}<schema/>").unwrap_err().contains("xml.bom"));
        assert!(parse("").unwrap_err().contains("empty document"));
    }
}
