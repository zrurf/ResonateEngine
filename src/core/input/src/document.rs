//! Source `.rinput` XML parsing and compilation into runtime action tables.
//!
//! The XML subset is deliberately small and strict:
//!
//! ```xml
//! <input version="1">
//!   <action id="player.jump" shape="bool"/>
//!   <action id="player.move" shape="axis2d"/>
//!   <context id="gameplay" priority="10" domain="frame">
//!     <bind action="player.jump" key="space"/>
//!     <bind action="player.move" key-axis="a,d" component="0"/>
//!     <bind action="player.move" pointer-button="primary" component="1"/>
//!   </context>
//! </input>
//! ```
//!
//! Action and context `id` attributes are stable qualified names hashed with
//! [`resonate_schemas::stable_type_id`]. All validation errors carry the source
//! position and are returned without producing a partially valid table.

use resonate_schemas::DiagnosticBag;
use resonate_schemas::stable_type_id;
use resonate_schemas::xml::{XmlElement, parse_document};
use thiserror::Error;

use crate::{
    ActionContext, ActionDef, ActionId, ActionMap, ActionShape, Binding, BindingSource, ContextId,
    InputDomain, InputError, PhysicalKey, PointerButton,
};

const DOCUMENT_VERSION: u32 = 1;

/// Errors from parsing or compiling an `.rinput` document.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InputDocumentError {
    #[error("input document xml error: {0}")]
    Xml(String),
    #[error("invalid input document: {0}")]
    InvalidDocument(String),
    #[error(transparent)]
    ActionMap(#[from] InputError),
}

/// One declared action in an input document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionDecl {
    pub name: String,
    pub id: ActionId,
    pub shape: ActionShape,
}

/// One declared context in an input document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextDecl {
    pub name: String,
    pub id: ContextId,
    pub priority: i32,
    pub domain: InputDomain,
    pub pass_through: bool,
    pub active: bool,
}

/// Compiled `.rinput` document: declarations plus the runtime action map.
#[derive(Debug, Clone, PartialEq)]
pub struct InputDocument {
    pub version: u32,
    pub actions: Vec<ActionDecl>,
    pub contexts: Vec<ContextDecl>,
    pub map: ActionMap,
}

impl InputDocument {
    pub fn action(&self, id: ActionId) -> Option<&ActionDecl> {
        self.actions.iter().find(|action| action.id == id)
    }

    pub fn context(&self, id: ContextId) -> Option<&ContextDecl> {
        self.contexts.iter().find(|context| context.id == id)
    }
}

/// Parse and compile a `.rinput` XML document.
pub fn parse_input_document(file: &str, text: &str) -> Result<InputDocument, InputDocumentError> {
    let mut xml_diagnostics = DiagnosticBag::new();
    let Some(root) = parse_document(file, text, &mut xml_diagnostics) else {
        let message = xml_diagnostics
            .into_sorted_vec()
            .first()
            .map(ToString::to_string)
            .unwrap_or_else(|| "invalid XML".to_string());
        return Err(InputDocumentError::Xml(message));
    };

    let mut diagnostics = DiagnosticBag::new();
    if root.name != "input" {
        diagnostics.error(
            file,
            root.pos.line,
            root.pos.column,
            "input.root",
            format!("expected <input> root element, found <{}>", root.name),
        );
        return Err(invalid(diagnostics));
    }
    let mut version = None;
    for attr in &root.attrs {
        if attr.name == "version" {
            match attr.value.parse::<u32>() {
                Ok(value) if value == DOCUMENT_VERSION => version = Some(value),
                Ok(value) => diagnostics.error(
                    file,
                    attr.pos.line,
                    attr.pos.column,
                    "input.version",
                    format!("unsupported input document version {value}"),
                ),
                Err(_) => diagnostics.error(
                    file,
                    attr.pos.line,
                    attr.pos.column,
                    "input.version",
                    format!("invalid version '{}'", attr.value),
                ),
            }
        } else {
            diagnostics.error(
                file,
                attr.pos.line,
                attr.pos.column,
                "input.attr",
                format!("unsupported <input> attribute '{}'", attr.name),
            );
        }
    }
    if version.is_none() && !diagnostics.has_errors() {
        diagnostics.error(
            file,
            root.pos.line,
            root.pos.column,
            "input.version",
            "<input> requires version=\"1\"",
        );
    }

    let mut actions = Vec::new();
    let mut action_names = Vec::new();
    let mut action_ids = Vec::new();
    let mut context_elements = Vec::new();
    for child in &root.children {
        match child.name.as_str() {
            "action" => {
                if let Some((decl, shape)) = parse_action(file, child, &mut diagnostics) {
                    if action_names.iter().any(|name| name == &decl.name) {
                        diagnostics.error(
                            file,
                            child.pos.line,
                            child.pos.column,
                            "input.action.duplicate",
                            format!("duplicate action '{}'", decl.name),
                        );
                    } else if let Some(existing) = action_ids.iter().find(|id| **id == decl.id) {
                        diagnostics.error(
                            file,
                            child.pos.line,
                            child.pos.column,
                            "input.action.id-collision",
                            format!(
                                "action '{}' collides with another action id {existing:?}",
                                decl.name
                            ),
                        );
                    } else {
                        action_names.push(decl.name.clone());
                        action_ids.push(decl.id);
                        actions.push((decl, shape));
                    }
                }
            }
            "context" => context_elements.push(child),
            other => diagnostics.error(
                file,
                child.pos.line,
                child.pos.column,
                "input.element",
                format!("unsupported <input> child element <{other}>"),
            ),
        }
    }

    let mut action_shapes = std::collections::BTreeMap::new();
    for (decl, shape) in &actions {
        action_shapes.insert(decl.id, *shape);
    }

    let mut map = ActionMap::new();
    let mut contexts = Vec::new();
    let mut context_names = Vec::new();
    let mut context_ids = Vec::new();
    for element in context_elements {
        let Some((decl, context)) = parse_context(file, element, &action_shapes, &mut diagnostics)
        else {
            continue;
        };
        if context_names.iter().any(|name| name == &decl.name) {
            diagnostics.error(
                file,
                element.pos.line,
                element.pos.column,
                "input.context.duplicate",
                format!("duplicate context '{}'", decl.name),
            );
            continue;
        }
        if let Some(existing) = context_ids.iter().find(|id| **id == decl.id) {
            diagnostics.error(
                file,
                element.pos.line,
                element.pos.column,
                "input.context.id-collision",
                format!(
                    "context '{}' collides with another context id {existing:?}",
                    decl.name
                ),
            );
            continue;
        }
        match map.add_context(context) {
            Ok(()) => {
                context_names.push(decl.name.clone());
                context_ids.push(decl.id);
                contexts.push(decl);
            }
            Err(error) => {
                diagnostics.error(
                    file,
                    element.pos.line,
                    element.pos.column,
                    "input.context.invalid",
                    error.to_string(),
                );
            }
        }
    }

    if diagnostics.has_errors() {
        return Err(invalid(diagnostics));
    }
    Ok(InputDocument {
        version: version.unwrap_or(DOCUMENT_VERSION),
        actions: actions.into_iter().map(|(decl, _)| decl).collect(),
        contexts,
        map,
    })
}

fn invalid(diagnostics: DiagnosticBag) -> InputDocumentError {
    let message = diagnostics
        .into_sorted_vec()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    InputDocumentError::InvalidDocument(message)
}

fn parse_action(
    file: &str,
    element: &XmlElement,
    diagnostics: &mut DiagnosticBag,
) -> Option<(ActionDecl, ActionShape)> {
    let mut name = None;
    let mut shape = None;
    for attr in &element.attrs {
        match attr.name.as_str() {
            "id" => {
                if let Some(value) = parse_name(file, attr, "action", diagnostics) {
                    name = Some(value);
                }
            }
            "shape" => match parse_shape(&attr.value) {
                Some(value) => shape = Some(value),
                None => diagnostics.error(
                    file,
                    attr.pos.line,
                    attr.pos.column,
                    "input.action.shape",
                    format!(
                        "unknown action shape '{}', expected bool, axis1d, axis2d, or axis3d",
                        attr.value
                    ),
                ),
            },
            other => diagnostics.error(
                file,
                attr.pos.line,
                attr.pos.column,
                "input.attr",
                format!("unsupported <action> attribute '{other}'"),
            ),
        }
    }
    if name.is_none() {
        diagnostics.error(
            file,
            element.pos.line,
            element.pos.column,
            "input.action.id",
            "<action> requires a non-empty id",
        );
    }
    let shape = match shape {
        Some(shape) => shape,
        None => {
            diagnostics.error(
                file,
                element.pos.line,
                element.pos.column,
                "input.action.shape",
                "<action> requires a shape",
            );
            return None;
        }
    };
    if !element.children.is_empty() {
        diagnostics.error(
            file,
            element.children[0].pos.line,
            element.children[0].pos.column,
            "input.element",
            "<action> cannot contain child elements",
        );
    }
    Some((
        ActionDecl {
            id: ActionId(stable_type_id(name.as_deref()?)),
            name: name?,
            shape,
        },
        shape,
    ))
}

fn parse_context(
    file: &str,
    element: &XmlElement,
    action_shapes: &std::collections::BTreeMap<ActionId, ActionShape>,
    diagnostics: &mut DiagnosticBag,
) -> Option<(ContextDecl, ActionContext)> {
    let mut name = None;
    let mut priority = 0i32;
    let mut domain = InputDomain::Frame;
    let mut pass_through = false;
    let mut active = true;
    for attr in &element.attrs {
        match attr.name.as_str() {
            "id" => name = parse_name(file, attr, "context", diagnostics),
            "priority" => match attr.value.parse::<i32>() {
                Ok(value) => priority = value,
                Err(_) => diagnostics.error(
                    file,
                    attr.pos.line,
                    attr.pos.column,
                    "input.attr",
                    format!("invalid priority '{}'", attr.value),
                ),
            },
            "domain" => match attr.value.as_str() {
                "frame" => domain = InputDomain::Frame,
                "fixed" => domain = InputDomain::Fixed,
                other => diagnostics.error(
                    file,
                    attr.pos.line,
                    attr.pos.column,
                    "input.context.domain",
                    format!("unknown input domain '{other}', expected frame or fixed"),
                ),
            },
            "pass-through" => {
                if let Some(value) = parse_bool(file, attr, diagnostics) {
                    pass_through = value;
                }
            }
            "active" => {
                if let Some(value) = parse_bool(file, attr, diagnostics) {
                    active = value;
                }
            }
            other => diagnostics.error(
                file,
                attr.pos.line,
                attr.pos.column,
                "input.attr",
                format!("unsupported <context> attribute '{other}'"),
            ),
        }
    }
    let Some(name) = name else {
        diagnostics.error(
            file,
            element.pos.line,
            element.pos.column,
            "input.context.id",
            "<context> requires a non-empty id",
        );
        return None;
    };

    let mut definitions: Vec<ActionDef> = Vec::new();
    for child in &element.children {
        if child.name != "bind" {
            diagnostics.error(
                file,
                child.pos.line,
                child.pos.column,
                "input.element",
                format!("unsupported <context> child element <{}>", child.name),
            );
            continue;
        }
        if !child.children.is_empty() {
            diagnostics.error(
                file,
                child.children[0].pos.line,
                child.children[0].pos.column,
                "input.element",
                "<bind> cannot contain child elements",
            );
        }
        if let Some((action_id, binding)) = parse_bind(file, child, action_shapes, diagnostics) {
            if let Some(existing) = definitions
                .iter_mut()
                .find(|definition| definition.id == action_id)
            {
                existing.bindings.push(binding);
            } else {
                definitions.push(ActionDef {
                    id: action_id,
                    shape: action_shapes[&action_id],
                    bindings: vec![binding],
                });
            }
        }
    }

    let context = ActionContext {
        id: ContextId(stable_type_id(&name)),
        priority,
        domain,
        pass_through,
        active,
        actions: definitions,
    };
    let decl = ContextDecl {
        name,
        id: context.id,
        priority,
        domain,
        pass_through,
        active,
    };
    Some((decl, context))
}

fn parse_bind(
    file: &str,
    element: &XmlElement,
    action_shapes: &std::collections::BTreeMap<ActionId, ActionShape>,
    diagnostics: &mut DiagnosticBag,
) -> Option<(ActionId, Binding)> {
    let mut action_name = None;
    let mut source = None;
    let mut component = 0u8;
    let mut scale = 1.0f32;
    let mut invert = false;
    let mut source_count = 0u32;
    for attr in &element.attrs {
        match attr.name.as_str() {
            "action" => action_name = parse_name(file, attr, "action", diagnostics),
            "key" => {
                source_count += 1;
                if let Some(key) = parse_key(&attr.value) {
                    source = Some(BindingSource::Key(key));
                } else {
                    diagnostics.error(
                        file,
                        attr.pos.line,
                        attr.pos.column,
                        "input.bind.key",
                        format!("unknown key '{}'", attr.value),
                    );
                }
            }
            "key-axis" => {
                source_count += 1;
                let mut parts = attr.value.split(',');
                let negative = parts.next().and_then(|part| parse_key(part.trim()));
                let positive = parts.next().and_then(|part| parse_key(part.trim()));
                match (negative, positive, parts.next()) {
                    (Some(negative), Some(positive), None) => {
                        source = Some(BindingSource::KeyAxis { negative, positive });
                    }
                    _ => diagnostics.error(
                        file,
                        attr.pos.line,
                        attr.pos.column,
                        "input.bind.key-axis",
                        format!(
                            "invalid key-axis '{}', expected '<negative-key>,<positive-key>'",
                            attr.value
                        ),
                    ),
                }
            }
            "pointer-button" => {
                source_count += 1;
                if let Some(button) = parse_pointer_button(&attr.value) {
                    source = Some(BindingSource::PointerButton(button));
                } else {
                    diagnostics.error(
                        file,
                        attr.pos.line,
                        attr.pos.column,
                        "input.bind.pointer",
                        format!(
                            "unknown pointer button '{}', expected primary, secondary, middle, or 0..31",
                            attr.value
                        ),
                    );
                }
            }
            "component" => match attr.value.parse::<u8>() {
                Ok(value) => component = value,
                Err(_) => diagnostics.error(
                    file,
                    attr.pos.line,
                    attr.pos.column,
                    "input.attr",
                    format!("invalid component '{}'", attr.value),
                ),
            },
            "scale" => match attr.value.parse::<f32>() {
                Ok(value) => scale = value,
                Err(_) => diagnostics.error(
                    file,
                    attr.pos.line,
                    attr.pos.column,
                    "input.attr",
                    format!("invalid scale '{}'", attr.value),
                ),
            },
            "invert" => {
                if let Some(value) = parse_bool(file, attr, diagnostics) {
                    invert = value;
                }
            }
            other => diagnostics.error(
                file,
                attr.pos.line,
                attr.pos.column,
                "input.attr",
                format!("unsupported <bind> attribute '{other}'"),
            ),
        }
    }
    let Some(action_name) = action_name else {
        diagnostics.error(
            file,
            element.pos.line,
            element.pos.column,
            "input.bind.action",
            "<bind> requires a non-empty action attribute",
        );
        return None;
    };
    if source_count != 1 {
        diagnostics.error(
            file,
            element.pos.line,
            element.pos.column,
            "input.bind.source",
            "<bind> requires exactly one of key, key-axis, or pointer-button",
        );
        return None;
    }
    let action_id = ActionId(stable_type_id(&action_name));
    if !action_shapes.contains_key(&action_id) {
        diagnostics.error(
            file,
            element.pos.line,
            element.pos.column,
            "input.bind.action",
            format!("<bind> references unknown action '{action_name}'"),
        );
        return None;
    }
    let source = source?;
    if !scale.is_finite() {
        diagnostics.error(
            file,
            element.pos.line,
            element.pos.column,
            "input.bind.scale",
            "binding scale must be finite",
        );
        return None;
    }
    Some((
        action_id,
        Binding {
            source,
            component,
            scale,
            invert,
        },
    ))
}

fn parse_name(
    file: &str,
    attr: &resonate_schemas::xml::XmlAttr,
    kind: &str,
    diagnostics: &mut DiagnosticBag,
) -> Option<String> {
    let value = attr.value.trim();
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        diagnostics.error(
            file,
            attr.pos.line,
            attr.pos.column,
            "input.id",
            format!("invalid {kind} id '{}'", attr.value),
        );
        return None;
    }
    if value != attr.value {
        diagnostics.error(
            file,
            attr.pos.line,
            attr.pos.column,
            "input.id",
            format!(
                "{kind} id '{}' must not have surrounding whitespace",
                attr.value
            ),
        );
        return None;
    }
    Some(value.to_string())
}

fn parse_bool(
    file: &str,
    attr: &resonate_schemas::xml::XmlAttr,
    diagnostics: &mut DiagnosticBag,
) -> Option<bool> {
    match attr.value.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        other => {
            diagnostics.error(
                file,
                attr.pos.line,
                attr.pos.column,
                "input.attr",
                format!("invalid boolean '{}', expected true or false", other),
            );
            None
        }
    }
}

fn parse_shape(value: &str) -> Option<ActionShape> {
    match value {
        "bool" => Some(ActionShape::Bool),
        "axis1d" => Some(ActionShape::Axis1D),
        "axis2d" => Some(ActionShape::Axis2D),
        "axis3d" => Some(ActionShape::Axis3D),
        _ => None,
    }
}

fn parse_key(value: &str) -> Option<PhysicalKey> {
    match value.trim().to_ascii_lowercase().as_str() {
        "a" => Some(PhysicalKey::A),
        "b" => Some(PhysicalKey::B),
        "c" => Some(PhysicalKey::C),
        "d" => Some(PhysicalKey::D),
        "e" => Some(PhysicalKey::E),
        "s" => Some(PhysicalKey::S),
        "w" => Some(PhysicalKey::W),
        "space" => Some(PhysicalKey::SPACE),
        "enter" => Some(PhysicalKey::ENTER),
        "escape" => Some(PhysicalKey::ESCAPE),
        "left-shift" => Some(PhysicalKey::LEFT_SHIFT),
        "left-ctrl" => Some(PhysicalKey::LEFT_CTRL),
        "up" => Some(PhysicalKey::UP),
        "down" => Some(PhysicalKey::DOWN),
        "left" => Some(PhysicalKey::LEFT),
        "right" => Some(PhysicalKey::RIGHT),
        _ => None,
    }
}

fn parse_pointer_button(value: &str) -> Option<PointerButton> {
    match value.trim().to_ascii_lowercase().as_str() {
        "primary" => Some(PointerButton::PRIMARY),
        "secondary" => Some(PointerButton::SECONDARY),
        "middle" => Some(PointerButton::MIDDLE),
        other => other
            .parse::<u8>()
            .ok()
            .filter(|button| *button < 32)
            .map(PointerButton),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = r#"
<input version="1">
  <action id="player.jump" shape="bool"/>
  <action id="player.move" shape="axis2d"/>
  <context id="gameplay" priority="10" domain="frame" pass-through="false">
    <bind action="player.jump" key="space"/>
    <bind action="player.move" key-axis="a,d" component="0"/>
    <bind action="player.move" pointer-button="primary" component="1" scale="2.0" invert="true"/>
  </context>
  <context id="simulation" priority="-1" domain="fixed">
    <bind action="player.jump" key="enter"/>
  </context>
</input>
"#;

    #[test]
    fn parses_and_compiles_actions_contexts_and_bindings() {
        let document = parse_input_document("input.rinput", DOCUMENT).unwrap();
        assert_eq!(document.version, 1);
        assert_eq!(document.actions.len(), 2);
        let jump = document
            .action(ActionId(stable_type_id("player.jump")))
            .unwrap();
        assert_eq!(jump.shape, ActionShape::Bool);
        let contexts = document.map.contexts();
        assert_eq!(contexts.len(), 2);
        assert_eq!(contexts[0].priority, 10);
        assert_eq!(contexts[0].domain, InputDomain::Frame);
        assert_eq!(contexts[1].domain, InputDomain::Fixed);
        assert_eq!(contexts[0].actions.len(), 2);
        assert_eq!(contexts[0].actions[1].bindings.len(), 2);
        assert_eq!(contexts[0].actions[1].bindings[1].component, 1);
        assert_eq!(contexts[0].actions[1].bindings[1].scale, 2.0);
        assert!(contexts[0].actions[1].bindings[1].invert);
    }

    #[test]
    fn rejects_unknown_key_duplicate_actions_and_missing_contexts() {
        let duplicate = DOCUMENT.replace(
            "<action id=\"player.move\" shape=\"axis2d\"/>",
            "<action id=\"player.move\" shape=\"axis2d\"/>\n  <action id=\"player.move\" shape=\"bool\"/>",
        );
        let error = parse_input_document("input.rinput", &duplicate).unwrap_err();
        assert!(error.to_string().contains("duplicate action 'player.move'"));

        let unknown_key = DOCUMENT.replace("key=\"space\"", "key=\"hyper\"");
        let error = parse_input_document("input.rinput", &unknown_key).unwrap_err();
        assert!(error.to_string().contains("unknown key 'hyper'"));

        let unknown_action = DOCUMENT.replace(
            "action=\"player.jump\" key=\"enter\"",
            "action=\"missing\" key=\"enter\"",
        );
        let error = parse_input_document("input.rinput", &unknown_action).unwrap_err();
        assert!(error.to_string().contains("unknown action 'missing'"));
    }

    #[test]
    fn rejects_bad_document_version_and_invalid_bind_sources() {
        let bad_version = DOCUMENT.replace("version=\"1\"", "version=\"2\"");
        let error = parse_input_document("input.rinput", &bad_version).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported input document version 2")
        );

        let no_source = DOCUMENT.replace("key=\"space\"", "scale=\"2.0\"");
        let error = parse_input_document("input.rinput", &no_source).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("exactly one of key, key-axis, or pointer-button")
        );

        let negative_scale = DOCUMENT.replace("scale=\"2.0\"", "scale=\"NaN\"");
        let error = parse_input_document("input.rinput", &negative_scale).unwrap_err();
        assert!(
            error.to_string().contains("scale must be finite")
                || error.to_string().contains("invalid scale")
        );
    }

    #[test]
    fn malformed_xml_reports_source_error() {
        let error = parse_input_document("input.rinput", "<input version=\"1\">").unwrap_err();
        assert!(matches!(error, InputDocumentError::Xml(_)));
    }
}
