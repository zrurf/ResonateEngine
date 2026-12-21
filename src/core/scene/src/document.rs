//! Minimal source `.rscene` XML document representation and parser

use resonate_schemas::DiagnosticBag;
use resonate_schemas::xml::parse_document;
use thiserror::Error;

/// Errors returned by scene document parsing and loading.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SceneError {
    #[error("scene xml error: {0}")]
    Xml(String),
    #[error("invalid scene document: {0}")]
    InvalidDocument(String),
    #[error("duplicate node key '{0}'")]
    DuplicateKey(String),
    #[error("unknown document {0}")]
    UnknownDocument(u64),
    #[error("commit failed: {0}")]
    CommitFailed(String),
}

/// One authored scene node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneNode {
    pub key: String,
    pub node_type: String,
    pub children: Vec<SceneNode>,
}

/// Minimal source scene document with a single root node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneDocument {
    pub root: SceneNode,
}

/// Parse source XML into a minimal scene document.
pub fn parse_scene_document(file: &str, text: &str) -> Result<SceneDocument, SceneError> {
    let mut diagnostics = DiagnosticBag::new();
    let Some(root) = parse_document(file, text, &mut diagnostics) else {
        let message = diagnostics
            .into_sorted_vec()
            .first()
            .map(ToString::to_string)
            .unwrap_or_else(|| "invalid XML".to_string());
        return Err(SceneError::Xml(message));
    };
    if root.name != "scene" {
        return Err(SceneError::InvalidDocument(format!(
            "expected <scene> root element, found <{}>",
            root.name
        )));
    }
    if let Some(attr) = root.attrs.first() {
        return Err(SceneError::InvalidDocument(format!(
            "unsupported <scene> attribute '{}' at {}:{}:{}",
            attr.name, file, attr.pos.line, attr.pos.column
        )));
    }
    if root.children.len() != 1 {
        return Err(SceneError::InvalidDocument(
            "<scene> must contain exactly one top-level <node>".to_string(),
        ));
    }
    let node = parse_node(file, &root.children[0])?;
    Ok(SceneDocument { root: node })
}

impl SceneDocument {
    pub fn from_xml(file: &str, text: &str) -> Result<Self, SceneError> {
        parse_scene_document(file, text)
    }
}

fn parse_node(
    file: &str,
    element: &resonate_schemas::xml::XmlElement,
) -> Result<SceneNode, SceneError> {
    if element.name != "node" {
        return Err(SceneError::InvalidDocument(format!(
            "expected <node>, found <{}> at {}:{}:{}",
            element.name, file, element.pos.line, element.pos.column
        )));
    }
    for attr in &element.attrs {
        if !matches!(attr.name.as_str(), "key" | "type") {
            return Err(SceneError::InvalidDocument(format!(
                "unsupported <node> attribute '{}' at {}:{}:{}",
                attr.name, file, attr.pos.line, attr.pos.column
            )));
        }
    }
    let key = element
        .attr("key")
        .map(|attr| attr.value.clone())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            SceneError::InvalidDocument(format!(
                "<node> requires a non-empty key at {}:{}:{}",
                file, element.pos.line, element.pos.column
            ))
        })?;
    let node_type = element
        .attr("type")
        .map(|attr| attr.value.clone())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            SceneError::InvalidDocument(format!(
                "<node> requires a non-empty type at {}:{}:{}",
                file, element.pos.line, element.pos.column
            ))
        })?;
    let mut children = Vec::with_capacity(element.children.len());
    for child in &element.children {
        children.push(parse_node(file, child)?);
    }
    Ok(SceneNode {
        key,
        node_type,
        children,
    })
}
