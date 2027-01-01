//! Minimal source `.rscene` XML document representation and parser

use std::collections::BTreeMap;

use resonate_math::{Quat, Transform, Vec3};
use resonate_schemas::xml::{XmlElement, parse_document};
use resonate_schemas::{DiagnosticBag, SchemaRegistry};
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
    #[error("invalid transform: {0}")]
    InvalidTransform(String),
    #[error("unknown component type '{0}'")]
    UnknownComponent(String),
    #[error("component '{component}' has unknown field '{field}'")]
    UnknownComponentField { component: String, field: String },
    #[error("component '{component}' is missing required field '{field}'")]
    MissingComponentField { component: String, field: String },
    #[error("component '{component}' field '{field}' has invalid value: {reason}")]
    InvalidComponentValue {
        component: String,
        field: String,
        reason: String,
    },
    #[error("component '{component}' field '{field}' uses unsupported type '{type_name}'")]
    UnsupportedComponentField {
        component: String,
        field: String,
        type_name: String,
    },
}

/// One authored generic component payload on a scene node.
///
/// Fields are stored as canonical text values keyed by field name. Components
/// whose schema descriptor declares fields reject unknown names during
/// [`SceneDocument::validate_components`]; descriptors without field metadata
/// are treated as opaque and accept arbitrary fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneComponent {
    pub type_name: String,
    pub fields: BTreeMap<String, String>,
}

/// One authored scene node.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneNode {
    pub key: String,
    pub node_type: String,
    pub transform: Transform,
    pub components: Vec<SceneComponent>,
    pub children: Vec<SceneNode>,
}

/// Minimal source scene document with a single root node.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneDocument {
    pub root: SceneNode,
}

impl SceneDocument {
    /// Serialize the document into canonical `.rscene` XML.
    ///
    /// Identity transforms are omitted, component fields are written in sorted
    /// order, and attribute values are escaped so parse/serialize round-trips
    /// preserve every field.
    pub fn to_xml(&self) -> String {
        let mut output = String::from("<scene>\n");
        write_node(&self.root, 1, &mut output);
        output.push_str("</scene>\n");
        output
    }

    /// Validate generic components against `registry`.
    ///
    /// Every component type must be registered. When the registered descriptor
    /// declares fields, each authored field must exist on the descriptor;
    /// descriptors without field metadata accept arbitrary fields.
    pub fn validate_components(&self, registry: &SchemaRegistry) -> Result<(), SceneError> {
        validate_node_components(&self.root, registry)
    }
}

fn validate_node_components(node: &SceneNode, registry: &SchemaRegistry) -> Result<(), SceneError> {
    for component in &node.components {
        let descriptor = registry
            .component_by_name(&component.type_name)
            .ok_or_else(|| SceneError::UnknownComponent(component.type_name.clone()))?;
        if !descriptor.fields.is_empty() {
            for field in component.fields.keys() {
                if !descriptor.fields.iter().any(|known| &known.name == field) {
                    return Err(SceneError::UnknownComponentField {
                        component: component.type_name.clone(),
                        field: field.clone(),
                    });
                }
            }
        }
    }
    for child in &node.children {
        validate_node_components(child, registry)?;
    }
    Ok(())
}

fn write_node(node: &SceneNode, depth: usize, output: &mut String) {
    let indent = "  ".repeat(depth);
    output.push_str(&indent);
    output.push_str("<node key=\"");
    escape_attr(&node.key, output);
    output.push_str("\" type=\"");
    escape_attr(&node.node_type, output);
    output.push('"');
    let identity = Transform::IDENTITY;
    if node.transform.translation.x != identity.translation.x
        || node.transform.translation.y != identity.translation.y
        || node.transform.translation.z != identity.translation.z
    {
        output.push_str(&format!(
            " position=\"{} {} {}\"",
            node.transform.translation.x,
            node.transform.translation.y,
            node.transform.translation.z
        ));
    }
    if node.transform.rotation.x != identity.rotation.x
        || node.transform.rotation.y != identity.rotation.y
        || node.transform.rotation.z != identity.rotation.z
        || node.transform.rotation.w != identity.rotation.w
    {
        output.push_str(&format!(
            " rotation=\"{} {} {} {}\"",
            node.transform.rotation.x,
            node.transform.rotation.y,
            node.transform.rotation.z,
            node.transform.rotation.w
        ));
    }
    if node.transform.scale.x != identity.scale.x
        || node.transform.scale.y != identity.scale.y
        || node.transform.scale.z != identity.scale.z
    {
        output.push_str(&format!(
            " scale=\"{} {} {}\"",
            node.transform.scale.x, node.transform.scale.y, node.transform.scale.z
        ));
    }
    if node.components.is_empty() && node.children.is_empty() {
        output.push_str("/>\n");
        return;
    }
    output.push_str(">\n");
    for component in &node.components {
        let component_indent = "  ".repeat(depth + 1);
        output.push_str(&component_indent);
        output.push_str("<component type=\"");
        escape_attr(&component.type_name, output);
        output.push('"');
        for (name, value) in &component.fields {
            output.push(' ');
            escape_attr(name, output);
            output.push_str("=\"");
            escape_attr(value, output);
            output.push('"');
        }
        output.push_str("/>\n");
    }
    for child in &node.children {
        write_node(child, depth + 1, output);
    }
    output.push_str(&indent);
    output.push_str("</node>\n");
}

fn escape_attr(value: &str, output: &mut String) {
    for character in value.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&apos;"),
            other => output.push(other),
        }
    }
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
        if !matches!(
            attr.name.as_str(),
            "key" | "type" | "position" | "rotation" | "scale"
        ) {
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
    let position = parse_vec3_attr(file, element, "position")?.unwrap_or(Vec3::ZERO);
    let rotation = parse_quat_attr(file, element, "rotation")?.unwrap_or(Quat::IDENTITY);
    let scale = parse_vec3_attr(file, element, "scale")?.unwrap_or(Vec3::ONE);
    let transform = Transform::new(position, rotation, scale);
    if let Err(error) = transform.to_matrix() {
        return Err(SceneError::InvalidDocument(format!(
            "invalid <node> transform at {}:{}:{}: {error}",
            file, element.pos.line, element.pos.column
        )));
    }
    let mut components = Vec::new();
    let mut children = Vec::new();
    for child in &element.children {
        match child.name.as_str() {
            "node" => children.push(parse_node(file, child)?),
            "component" => {
                let component = parse_component(file, child)?;
                if components
                    .iter()
                    .any(|existing: &SceneComponent| existing.type_name == component.type_name)
                {
                    return Err(SceneError::InvalidDocument(format!(
                        "duplicate <component type=\"{}\"> on node '{key}' at {}:{}:{}",
                        component.type_name, file, child.pos.line, child.pos.column
                    )));
                }
                components.push(component);
            }
            other => {
                return Err(SceneError::InvalidDocument(format!(
                    "expected <node> or <component> under <node>, found <{other}> at {}:{}:{}",
                    file, child.pos.line, child.pos.column
                )));
            }
        }
    }
    Ok(SceneNode {
        key,
        node_type,
        transform,
        components,
        children,
    })
}

fn parse_component(file: &str, element: &XmlElement) -> Result<SceneComponent, SceneError> {
    if !element.children.is_empty() {
        return Err(SceneError::InvalidDocument(format!(
            "<component> must be empty at {}:{}:{}",
            file, element.pos.line, element.pos.column
        )));
    }
    let type_name = element
        .attr("type")
        .map(|attr| attr.value.trim())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            SceneError::InvalidDocument(format!(
                "<component> requires non-empty 'type' at {}:{}:{}",
                file, element.pos.line, element.pos.column
            ))
        })?
        .to_string();
    let mut fields = BTreeMap::new();
    for attr in &element.attrs {
        if attr.name == "type" {
            continue;
        }
        if attr.name.is_empty() {
            return Err(SceneError::InvalidDocument(format!(
                "<component type=\"{type_name}\"> has an empty field name at {}:{}:{}",
                file, element.pos.line, element.pos.column
            )));
        }
        fields.insert(attr.name.clone(), attr.value.clone());
    }
    Ok(SceneComponent { type_name, fields })
}

fn parse_vec3_attr(
    file: &str,
    element: &resonate_schemas::xml::XmlElement,
    name: &str,
) -> Result<Option<Vec3>, SceneError> {
    let Some(values) = parse_float_attr(file, element, name)? else {
        return Ok(None);
    };
    if values.len() != 3 {
        return Err(SceneError::InvalidDocument(format!(
            "<node> attribute '{name}' requires 3 floats at {}:{}:{}",
            file, element.pos.line, element.pos.column
        )));
    }
    Ok(Some(Vec3::new(values[0], values[1], values[2])))
}

fn parse_quat_attr(
    file: &str,
    element: &resonate_schemas::xml::XmlElement,
    name: &str,
) -> Result<Option<Quat>, SceneError> {
    let Some(values) = parse_float_attr(file, element, name)? else {
        return Ok(None);
    };
    if values.len() != 4 {
        return Err(SceneError::InvalidDocument(format!(
            "<node> attribute '{name}' requires 4 floats at {}:{}:{}",
            file, element.pos.line, element.pos.column
        )));
    }
    Ok(Some(Quat::new(values[0], values[1], values[2], values[3])))
}

fn parse_float_attr(
    file: &str,
    element: &resonate_schemas::xml::XmlElement,
    name: &str,
) -> Result<Option<Vec<f32>>, SceneError> {
    let Some(attr) = element.attr(name) else {
        return Ok(None);
    };
    let mut values = Vec::new();
    for token in attr.value.split_whitespace() {
        let parsed = token.parse::<f32>().map_err(|_| {
            SceneError::InvalidDocument(format!(
                "<node> attribute '{name}' has invalid float '{token}' at {}:{}:{}",
                file, element.pos.line, element.pos.column
            ))
        })?;
        if !parsed.is_finite() {
            return Err(SceneError::InvalidDocument(format!(
                "<node> attribute '{name}' must be finite at {}:{}:{}",
                file, element.pos.line, element.pos.column
            )));
        }
        values.push(parsed);
    }
    Ok(Some(values))
}
